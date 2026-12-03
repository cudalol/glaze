//! Sends one encoder's packets to the replay buffer and the recording.

use crate::{alert, engine, names, toast};
use anyhow::{Result, anyhow};
use glaze_encode::{AUDIO_BLOCK, Container, Packet, StreamInfo, Streams, frames_to_samples};
use glaze_mux::Written;
use glaze_replay::Ring;
use glaze_settings::{Format, Settings};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    SaveClip,
    ToggleRecording,
    ToggleReplay,
    /// Start again with new settings, as soon as nothing is being recorded.
    Reload,
    Quit,
}

/// What a session starts with.
#[derive(Clone, Debug, Default)]
pub struct Start {
    pub replay: bool,
    pub record: Option<(PathBuf, Format)>,
}

struct Recording {
    packets: SyncSender<Packet>,
    writer: JoinHandle<glaze_encode::Result<Written>>,
    path: PathBuf,
}

/// Audio arrives a little later than video, so files wait for their last part of it. If it doesn't
/// come within this time, they are finished without it.
const AUDIO_WAIT: Duration = Duration::from_secs(2);
/// How much audio is kept without a replay buffer, in samples. Covers encoders that deliver video
/// later than audio.
const AUDIO_KEPT: i64 = 48_000 * 5;

/// Something that is complete once audio up to `until` (in samples) is there.
struct Waiting<T> {
    what: T,
    until: i64,
    since: Instant,
}

impl<T> Waiting<T> {
    fn ready(&self, audio_end: i64) -> bool {
        audio_end >= self.until || self.since.elapsed() > AUDIO_WAIT
    }
}

struct Clip {
    video: Vec<Packet>,
    path: PathBuf,
    format: Format,
}

impl Clip {
    /// Timestamp of the first frame.
    fn start(&self) -> Option<i64> {
        self.video.first().map(Packet::pts)
    }
}

pub struct Outputs<'a> {
    streams: Streams,
    settings: &'a Settings,
    ring: Option<Ring<Packet>>,
    /// Waits for the next keyframe, which is at most a second away.
    pending: Option<(PathBuf, Format)>,
    recording: Option<Recording>,
    /// Recordings that only need their last audio.
    closing: Vec<Waiting<Recording>>,
    clips: Vec<Waiting<Clip>>,
    /// Recent audio of all tracks, for clips and for recordings that start now.
    audio: VecDeque<Packet>,
    /// Where the encoded audio ends, in samples.
    audio_end: i64,
    /// One past the newest video packet, in frames.
    video_end: i64,
    /// Recordings being finished and clips being saved. `None` means it failed.
    jobs: Vec<JoinHandle<Option<Written>>>,
    failed: bool,
    reload: bool,
}

fn container(format: Format) -> Container {
    match format {
        Format::Mp4 => Container::Mp4,
        Format::Mkv => Container::Mkv,
        Format::Mov => Container::Mov,
    }
}

impl<'a> Outputs<'a> {
    /// `streams` starts with the video; the rest are audio tracks.
    pub fn new(streams: Vec<StreamInfo>, settings: &'a Settings, start: Start) -> Self {
        let mut outputs = Self {
            streams: Arc::new(streams),
            settings,
            ring: None,
            pending: start.record,
            recording: None,
            closing: Vec::new(),
            clips: Vec::new(),
            audio: VecDeque::new(),
            audio_end: 0,
            video_end: 0,
            jobs: Vec::new(),
            failed: false,
            reload: false,
        };
        if start.replay {
            outputs.ring = Some(outputs.new_ring());
        }
        engine::status().replay = start.replay;
        outputs
    }

    fn new_ring(&self) -> Ring<Packet> {
        let clip = &self.settings.clip;
        // The limit covers the audio of all tracks too. It has a constant bitrate.
        let audio =
            (self.streams.len() - 1) as u64 * u64::from(self.settings.audio.bitrate_kbps) * 1000
                / 8
                * u64::from(clip.seconds + 1);
        let limit = (u64::from(clip.memory_mb) * 1_000_000).saturating_sub(audio);
        Ring::new(clip.seconds, self.settings.recording.fps, limit as usize)
    }

    /// False once there is nothing to capture for.
    pub fn active(&self) -> bool {
        if self.reload && self.pending.is_none() && self.recording.is_none() {
            return false;
        }
        self.ring.is_some() || self.pending.is_some() || self.recording.is_some()
    }

    fn samples(&self, frame: i64) -> i64 {
        frames_to_samples(frame, i64::from(self.settings.recording.fps))
    }

    fn has_audio(&self) -> bool {
        self.streams.len() > 1
    }

    /// Takes an encoded audio packet of any track.
    pub fn audio(&mut self, packet: Packet) -> Result<()> {
        self.audio_end = self.audio_end.max(packet.pts() + AUDIO_BLOCK as i64);
        if let Some(recording) = &self.recording {
            // A stopped writer is noticed with the next video packet.
            let _ = recording.packets.send(packet.try_clone()?);
        }
        for waiting in &self.closing {
            if packet.pts() < waiting.until {
                let _ = waiting.what.packets.send(packet.try_clone()?);
            }
        }
        self.audio.push_back(packet);
        // A clip that still waits for its end needs its start too, even if the replay buffer has
        // moved on in the meantime.
        let keep = self
            .ring
            .as_ref()
            .and_then(Ring::first)
            .into_iter()
            .chain(self.clips.iter().filter_map(|c| c.what.start()))
            .map(|frame| self.samples(frame))
            .chain([self.samples(self.video_end) - AUDIO_KEPT])
            .min()
            .unwrap_or_default();
        while self.audio.front().is_some_and(|p| p.pts() < keep) {
            self.audio.pop_front();
        }
        Ok(())
    }

    /// Finishes recordings and clips whose audio has arrived.
    pub fn tick(&mut self) -> Result<()> {
        let end = self.audio_end;
        for waiting in self.closing.extract_if(.., |w| w.ready(end)) {
            self.jobs.push(finish_recording(waiting.what));
        }
        let ready: Vec<_> = self.clips.extract_if(.., |w| w.ready(end)).collect();
        for waiting in ready {
            self.write_clip(waiting)?;
        }
        Ok(())
    }

    fn write_clip(&mut self, waiting: Waiting<Clip>) -> Result<()> {
        let Waiting {
            what: clip,
            until,
            since,
        } = waiting;
        let seconds = clip.video.len() as f64 / f64::from(self.settings.recording.fps);
        let start = self.samples(clip.start().unwrap_or_default());
        let mut audio = Vec::new();
        for packet in &self.audio {
            if (start..until).contains(&packet.pts()) {
                audio.push(packet.try_clone()?);
            }
        }
        let fps = i64::from(self.settings.recording.fps);
        let packets = merge(clip.video, audio, fps);
        let (streams, sounds) = (self.streams.clone(), self.settings.sounds.clone());
        let (path, format) = (clip.path, clip.format);
        self.jobs.push(thread::spawn(move || {
            match glaze_replay::save(&path, packets, streams, container(format)) {
                Ok(()) => {
                    let took = since.elapsed().as_millis();
                    tracing::info!(path = %path.display(), seconds, took, "clip saved");
                    println!(
                        "\nCLIP {seconds:.1} s saved in {took} ms: {}",
                        path.display()
                    );
                    toast::show(format!("Clip saved, {seconds:.0} s"), file_name(&path));
                    engine::say(format!("Clip saved, {seconds:.0} s"), false);
                    engine::file_saved(path.clone(), true);
                    alert::play(&sounds, alert::Kind::Clip);
                    Some(Written::default())
                }
                Err(e) => {
                    tracing::error!(path = %path.display(), "clip not saved: {e}");
                    eprintln!("\nERROR: clip not saved to {}: {e}", path.display());
                    toast::show_error("clip not saved", e.to_string());
                    None
                }
            }
        }));
        Ok(())
    }

    pub fn packet(&mut self, packet: Packet) -> Result<()> {
        self.video_end = packet.pts() + 1;
        let mut started = false;
        if packet.is_key()
            && let Some((path, format)) = self.pending.take()
        {
            match glaze_mux::spawn(&path, self.streams.clone(), container(format)) {
                Ok((packets, writer)) => {
                    started = true;
                    engine::status().recording = Some((path.clone(), Instant::now()));
                    alert::play(&self.settings.sounds, alert::Kind::Start);
                    toast::show("Recording started", file_name(&path));
                    self.recording = Some(Recording {
                        packets,
                        writer,
                        path,
                    });
                }
                Err(e) => self.fail(&anyhow!("start recording to {}: {e}", path.display())),
            }
        }
        if let Some(recording) = &self.recording
            && recording.packets.send(packet.try_clone()?).is_err()
        {
            // The writer stopped; finishing the recording reports why.
            self.stop_recording();
        }
        // Audio of this moment may have been encoded before the picture.
        if started && let Some(recording) = &self.recording {
            let start = self.samples(packet.pts());
            for audio in self.audio.iter().filter(|a| a.pts() >= start) {
                let _ = recording.packets.send(audio.try_clone()?);
            }
        }
        if let Some(ring) = &mut self.ring {
            let (pts, size, key) = (packet.pts(), packet.size(), packet.is_key());
            ring.push(packet, pts, size, key);
            if key {
                engine::status().seconds = ring.group_sizes();
            }
        }
        Ok(())
    }

    pub fn command(&mut self, command: Command) -> Result<()> {
        tracing::info!(?command, "hotkey");
        match command {
            Command::Reload => {
                self.reload = true;
                *engine::RELOAD
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = self.ring.is_some();
            }
            Command::Quit => {}
            Command::SaveClip => self.save_clip()?,
            Command::ToggleRecording if self.recording.is_some() => self.stop_recording(),
            Command::ToggleRecording if self.pending.is_some() => self.pending = None,
            Command::ToggleRecording => match names::new_recording(self.settings) {
                Ok((path, format)) => {
                    println!("\n● REC {}", path.display());
                    self.pending = Some((path, format));
                }
                Err(e) => self.fail(&e),
            },
            Command::ToggleReplay => {
                self.ring = match self.ring {
                    Some(_) => None,
                    None => Some(self.new_ring()),
                };
                let state = if self.ring.is_some() { "ON" } else { "OFF" };
                engine::status().replay = self.ring.is_some();
                engine::say(format!("Replay buffer {}", state.to_lowercase()), false);
                println!("\nREPLAY BUFFER {state}");
                toast::show(format!("Replay buffer {}", state.to_lowercase()), "");
            }
        }
        Ok(())
    }

    fn save_clip(&mut self) -> Result<()> {
        let Some(ring) = &self.ring else {
            no_clip(self.settings);
            return Ok(());
        };
        if ring.span() == 0 {
            println!("\nNo clip saved: the replay buffer is still empty.");
            toast::show("No clip saved", "The replay buffer is still empty.");
            return Ok(());
        }
        let video: Vec<Packet> = ring
            .iter()
            .map(Packet::try_clone)
            .collect::<glaze_encode::Result<_>>()?;
        let format = self.settings.clip.format;
        let path = match names::new_file(self.settings, format) {
            Ok(path) => path,
            Err(e) => {
                self.fail(&e);
                return Ok(());
            }
        };
        let until = self.wait_until();
        self.clips.push(Waiting {
            what: Clip {
                video,
                path,
                format,
            },
            until,
            since: Instant::now(),
        });
        self.tick()
    }

    /// The audio position that belongs to the newest video packet.
    fn wait_until(&self) -> i64 {
        if self.has_audio() {
            self.samples(self.video_end)
        } else {
            0
        }
    }

    fn stop_recording(&mut self) {
        if let Some(what) = self.recording.take() {
            engine::status().recording = None;
            alert::play(&self.settings.sounds, alert::Kind::Stop);
            self.closing.push(Waiting {
                what,
                until: self.wait_until(),
                since: Instant::now(),
            });
        }
    }

    fn fail(&mut self, error: &anyhow::Error) {
        self.failed = true;
        tracing::error!("{error:#}");
        eprintln!("\nERROR: {error:#}");
        toast::show_error("not saved", format!("{error:#}"));
        engine::say(format!("{error:#}"), true);
        alert::play(&self.settings.sounds, alert::Kind::Error);
    }

    /// Finishes every file. `None` means something wasn't saved, which was already reported.
    /// All audio has to be handed over before.
    pub fn finish(mut self) -> Option<Written> {
        self.stop_recording();
        for waiting in std::mem::take(&mut self.closing) {
            self.jobs.push(finish_recording(waiting.what));
        }
        for waiting in std::mem::take(&mut self.clips) {
            if let Err(e) = self.write_clip(waiting) {
                self.fail(&e);
            }
        }
        let mut total = (!self.failed).then(Written::default);
        for job in self.jobs {
            total = match (total, job.join().ok().flatten()) {
                (Some(a), Some(b)) => Some(Written {
                    packets: a.packets + b.packets,
                    bytes: a.bytes + b.bytes,
                }),
                _ => None,
            };
        }
        total
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Says that there is nothing to save, and how to change that.
pub fn no_clip(settings: &Settings) {
    println!("\nNo clip saved: the replay buffer is off.");
    engine::say("No clip saved: the replay buffer is off", false);
    let key = &settings.hotkeys.replay;
    toast::show(
        "No clip saved",
        format!("Turn the replay buffer on with {key}."),
    );
}

/// Finishing writes the file's index, so it happens on a thread of its own.
fn finish_recording(recording: Recording) -> JoinHandle<Option<Written>> {
    thread::spawn(move || {
        drop(recording.packets);
        let path = recording.path.display();
        match recording.writer.join() {
            Ok(Ok(written)) => {
                tracing::info!(%path, ?written, "recording saved");
                println!("\nSaved {path}");
                toast::show("Recording saved", file_name(&recording.path));
                engine::say("Recording saved", false);
                engine::file_saved(recording.path.clone(), false);
                Some(written)
            }
            Ok(Err(e)) => {
                tracing::error!(%path, "recording failed: {e}");
                eprintln!("\nERROR: recording {path} is incomplete: {e}");
                toast::show_error("recording is incomplete", e.to_string());
                None
            }
            Err(_) => {
                tracing::error!(%path, "file writer crashed");
                eprintln!("\nERROR: recording {path} is incomplete: the file writer crashed");
                toast::show_error("recording is incomplete", "The file writer crashed.");
                None
            }
        }
    })
}

/// Orders packets by time, video first when both are equal.
fn merge(video: Vec<Packet>, audio: Vec<Packet>, fps: i64) -> Vec<Packet> {
    let mut all: Vec<Packet> = video.into_iter().chain(audio).collect();
    all.sort_by_key(|p| {
        let time = match p.track() {
            0 => frames_to_samples(p.pts(), fps),
            _ => p.pts(),
        };
        (time, p.track())
    });
    all
}
