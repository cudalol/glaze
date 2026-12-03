//! Audio for a session: captures the chosen sources, mixes them into tracks and encodes those.

use anyhow::{Context, Result, anyhow};
use glaze_audio::{Capture, Input, Kind, Sample, now, position};
use glaze_encode::{AUDIO_BLOCK, AudioEncoder, Packet, StreamInfo};
use glaze_settings::{self as settings, AudioKind};
use std::{
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering::Relaxed},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// How long after a moment its audio is mixed, in 100 ns units. Windows delivers audio late,
/// programs more so than devices.
const DELAY: i64 = 1_500_000;

pub struct Sound {
    packets: Receiver<Packet>,
    origin: Sender<i64>,
    end: End,
    thread: JoinHandle<Result<()>>,
}

/// When the recording ended, in 100 ns units. Dropping it ends the audio thread after an error.
struct End(Arc<AtomicI64>);

impl Drop for End {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(i64::MAX, 0, Relaxed, Relaxed);
    }
}

pub fn label(source: &settings::AudioSource) -> String {
    match (source.kind, source.name.as_str()) {
        (AudioKind::System, _) => "System".into(),
        (AudioKind::Input, "") => "Microphone (default)".into(),
        (_, name) => name.into(),
    }
}

pub fn inputs(sources: &[settings::AudioSource]) -> Vec<Input> {
    sources
        .iter()
        .map(|s| Input {
            kind: match s.kind {
                AudioKind::System => Kind::System,
                AudioKind::Input => Kind::Input(s.name.clone()),
                AudioKind::App => Kind::App(s.name.clone()),
            },
            gain: if s.muted {
                0.0
            } else {
                s.volume as f32 / 100.0
            },
        })
        .collect()
}

/// Which source each track after the mix contains: tracks 2-6 in order, without gaps.
fn isolated(sources: &[settings::AudioSource]) -> Vec<usize> {
    let mut list: Vec<usize> = (0..sources.len())
        .filter(|i| sources[*i].track > 1)
        .collect();
    list.sort_by_key(|i| sources[*i].track);
    list
}

impl Sound {
    /// Starts capturing. `None` if audio is off. The streams are the tracks, in file order.
    pub fn start(audio: &settings::Audio) -> Result<Option<(Self, Vec<StreamInfo>)>> {
        if !audio.enabled || audio.sources.is_empty() {
            return Ok(None);
        }
        let alone = isolated(&audio.sources);
        let owners: Vec<Option<usize>> = [None]
            .into_iter()
            .chain(alone.iter().copied().map(Some))
            .collect();
        let mut encoders = Vec::new();
        let mut streams = Vec::new();
        for (i, owner) in owners.iter().enumerate() {
            let encoder = AudioEncoder::open(i64::from(audio.bitrate_kbps) * 1000, i + 1)?;
            let title = owner.map_or("Mix".into(), |o| label(&audio.sources[o]));
            streams.push(StreamInfo::audio(&encoder, &title)?);
            encoders.push(encoder);
        }
        let capture = Capture::start(&inputs(&audio.sources));
        let (origin, start) = channel();
        let (sender, packets) = channel();
        let end = Arc::new(AtomicI64::new(i64::MAX));
        let until = end.clone();
        let thread = thread::Builder::new()
            .name("audio".into())
            .spawn(move || run(&capture, encoders, &owners, &start, &until, &sender))
            .context("start the audio thread")?;
        Ok(Some((
            Self {
                packets,
                origin,
                end: End(end),
                thread,
            },
            streams,
        )))
    }

    /// Sets the moment of the first video frame, which is where all tracks start.
    pub fn begin(&self, first_frame: i64) {
        let _ = self.origin.send(first_frame);
    }

    pub fn packet(&self) -> Option<Packet> {
        self.packets.try_recv().ok()
    }

    /// True if the audio thread ended by itself, which is always an error. `finish` returns it.
    pub fn stopped(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits for the audio up to `end` and returns what hasn't been collected yet.
    pub fn finish(self, end: i64) -> (Vec<Packet>, Result<()>) {
        self.end.0.store(end, Relaxed);
        drop(self.origin);
        let packets = self.packets.iter().collect();
        let result = self
            .thread
            .join()
            .map_err(|_| anyhow!("the audio thread crashed"))
            .and_then(|r| r);
        (packets, result)
    }
}

fn run(
    capture: &Capture,
    mut encoders: Vec<AudioEncoder>,
    owners: &[Option<usize>],
    start: &Receiver<i64>,
    end: &AtomicI64,
    packets: &Sender<Packet>,
) -> Result<()> {
    let Ok(origin) = start.recv() else {
        return Ok(()); // the session ended before the first picture
    };
    let first = position(origin);
    let mut mixes: Vec<Vec<Sample>> = vec![vec![[0.0; 2]; AUDIO_BLOCK]; owners.len()];
    let mut pts = 0;
    loop {
        let from = first + pts;
        if from >= position(end.load(Relaxed)) {
            break;
        }
        let ready = from + AUDIO_BLOCK as i64;
        while position(now() - DELAY) < ready {
            thread::sleep(Duration::from_millis(5));
        }
        capture.mix(from, owners, &mut mixes);
        for (encoder, mix) in encoders.iter_mut().zip(&mixes) {
            encoder.send(mix, pts)?;
            collect(encoder, packets)?;
        }
        pts += AUDIO_BLOCK as i64;
    }
    for encoder in &mut encoders {
        encoder.finish()?;
        collect(encoder, packets)?;
    }
    Ok(())
}

fn collect(encoder: &mut AudioEncoder, packets: &Sender<Packet>) -> Result<()> {
    while let Some(packet) = encoder.receive()? {
        // The receiver only goes away when the session failed; there is nobody to tell.
        let _ = packets.send(packet);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaze_settings::AudioSource;

    #[test]
    fn isolated_tracks_follow_their_numbers() {
        let source = |track| AudioSource {
            track,
            ..AudioSource::default()
        };
        assert_eq!(isolated(&[source(1), source(5), source(2)]), [2, 1]);
        assert!(isolated(&[source(1)]).is_empty());
    }
}
