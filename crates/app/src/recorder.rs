//! Wires capture, conversion and encoding together on dedicated threads.

use crate::{
    capability::open_encoder,
    outputs::{Command, Outputs, Start},
    sound::Sound,
};
use anyhow::{Context, Result, anyhow};
use glaze_capture::{
    Capture, Converter, Deadline, Gpu, Method, Options, Source, best_match, now_100ns, windows,
};
use glaze_encode::{EncoderConfig, FramePool, HwFrame, Pacer, Pick, StreamInfo, VideoEncoder};
use glaze_mux::Written;
use glaze_settings::{self as settings, Settings};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::Duration,
};

/// Converted frames waiting for the encoder. Enough for a stall of a third of a second at 60 FPS;
/// textures are only created when they are needed.
const FRAME_QUEUE: usize = 24;
/// How long after a slot ends to wait for its frame to arrive from Windows, in 100 ns units.
const ARRIVAL_GRACE: i64 = 150_000;
/// The encoder may fall behind by this part of a second before the recording skips ahead. Encoders
/// are faster than real time, so they catch up after a short stall of the GPU.
const MAX_BEHIND_PART: i64 = 3;

/// Live counters. Every output slot is exactly one of new, repeated or lost.
#[derive(Default)]
pub struct Stats {
    /// Frames Windows delivered to the app.
    pub captured: AtomicU64,
    /// Output slots holding a newly captured frame.
    pub new: AtomicU64,
    /// Output slots that repeat the previous frame because nothing new was captured.
    pub repeated: AtomicU64,
    /// Output slots left out because encoding fell behind.
    pub lost: AtomicU64,
    /// Captured frames thrown away because the encoder queue was full.
    pub discarded: AtomicU64,
    /// Captured frames left out because the screen updates faster than the recording.
    pub skipped: AtomicU64,
    /// Time between the frames Windows delivered.
    pub intervals: Intervals,
}

/// Counts in steps of half a millisecond; the last step is everything longer.
pub struct Intervals {
    counts: [AtomicU64; 100],
    /// In 100 ns units.
    longest: AtomicU64,
}

impl Default for Intervals {
    fn default() -> Self {
        Self {
            counts: std::array::from_fn(|_| AtomicU64::new(0)),
            longest: AtomicU64::new(0),
        }
    }
}

impl Intervals {
    fn add(&self, time: i64) {
        let time = time.max(0) as u64;
        let step = (time / 5_000) as usize;
        self.counts[step.min(self.counts.len() - 1)].fetch_add(1, Relaxed);
        self.longest.fetch_max(time, Relaxed);
    }

    /// The time in milliseconds that `share` of all intervals stay below.
    fn within(&self, share: f64) -> f64 {
        let total: u64 = self.counts.iter().map(|c| c.load(Relaxed)).sum();
        let mut seen = 0;
        for (step, count) in self.counts.iter().enumerate() {
            seen += count.load(Relaxed);
            if seen as f64 >= total as f64 * share {
                return (step + 1) as f64 / 2.0;
            }
        }
        0.0
    }
}

impl std::fmt::Display for Intervals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "half of the frames came within {:.1} ms of the last one, 99% within {:.1} ms, \
             the longest wait was {:.1} ms",
            self.within(0.5),
            self.within(0.99),
            self.longest.load(Relaxed) as f64 / 10_000.0
        )
    }
}

impl Stats {
    pub fn dropped(&self) -> u64 {
        self.lost.load(Relaxed) + self.discarded.load(Relaxed)
    }
}

type TimedFrame = (i64, HwFrame);

/// Sets the flag on every way out, including early errors and panics. The status thread waits for
/// it, so missing it once made the app hang instead of reporting the error.
struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// Captures until `stop` is set, nothing needs the video any more, or something fails. Sets `stop`
/// in every case. `None` means a file wasn't saved, which was already reported.
pub fn run(
    source: &Source,
    config: &EncoderConfig,
    settings: &Settings,
    start: Start,
    commands: Option<&Receiver<Command>>,
    stats: &Stats,
    stop: &AtomicBool,
) -> Result<Option<Written>> {
    let _stop = StopOnDrop(stop);
    let monitor = source.monitor()?.context("no monitor found")?;
    let gpu = Gpu::for_monitor(&monitor).context("open the GPU that drives this monitor")?;
    let (encoder, pool) = open_encoder(
        settings.recording.encoder,
        &gpu,
        &monitor.adapter_name,
        config,
    )?;
    crate::engine::status().encoder = encoder.name().into();
    tracing::info!(encoder = encoder.name(), ?config, ?start, "session started");
    let mut streams = vec![StreamInfo::of(&encoder)?];
    let sound = match Sound::start(&settings.audio).context("start audio")? {
        Some((sound, tracks)) => {
            streams.extend(tracks);
            Some(sound)
        }
        None => None,
    };
    let mut outputs = Outputs::new(streams, settings, start);
    let (frames, queue) = sync_channel(FRAME_QUEUE);

    let (captured, encoded) = thread::scope(|scope| {
        let capture = scope.spawn(|| {
            let result = capture_loop(&gpu, source, config, settings, pool, frames, stats, stop);
            stop.store(true, Relaxed);
            result
        });
        // Runs here rather than on a thread of its own: the caller only waits anyway.
        let encoded = encode_loop(
            encoder,
            config.fps,
            queue,
            &mut outputs,
            sound,
            commands,
            stats,
            stop,
        );
        stop.store(true, Relaxed);
        (capture.join(), encoded)
    });
    // Finish the files before reporting errors, so nothing already captured is lost.
    let written = outputs.finish();
    encoded?;
    captured.map_err(|_| anyhow!("the capture thread crashed"))??;
    Ok(written)
}

/// Waits for the captured program to open a window again. `None` if recording stops first.
fn reattach(
    gpu: &Gpu,
    source: &Source,
    options: Options,
    stop: &AtomicBool,
) -> Result<Option<Capture>> {
    let Source::Window(lost) = source else {
        anyhow::bail!("the monitor was disconnected");
    };
    tracing::warn!(exe = lost.exe, "captured window closed");
    println!(
        "\nWINDOW CLOSED. Repeating the last picture until {} opens one",
        lost.exe
    );
    while !stop.load(Relaxed) {
        thread::sleep(Duration::from_millis(250));
        let open = windows()?;
        if let Some(window) = best_match(&open, &lost.exe, &lost.class, &lost.title)
            && !window.minimised
        {
            // The window may be gone again already, so an error here only means "try again".
            match Capture::start(gpu, &Source::Window(window.clone()), options) {
                Ok(capture) => {
                    tracing::info!(title = window.title, "captured window is back");
                    println!("\nRECORDING {}", window.title);
                    return Ok(Some(capture));
                }
                Err(e) => tracing::warn!("window can't be captured yet: {e}"),
            }
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)] // called once; a struct would only move the list
fn capture_loop(
    gpu: &Gpu,
    source: &Source,
    config: &EncoderConfig,
    settings: &Settings,
    pool: FramePool,
    frames: SyncSender<TimedFrame>,
    stats: &Stats,
    stop: &AtomicBool,
) -> Result<()> {
    let mut converter = Converter::new(gpu, config.width, config.height, config.fps)?;
    let options = Options {
        fps: config.fps,
        cursor: !settings.source.hide_cursor,
        method: match settings.source.method {
            settings::Method::Auto => Method::Auto,
            settings::Method::Wgc => Method::Wgc,
            settings::Method::Dxgi => Method::Dxgi,
        },
    };
    let mut capture = Capture::start(gpu, source, options).context("start capture")?;
    tracing::info!(
        border_shown = capture.border_shown(),
        method = capture.method(),
        source = source.label(),
        "capture started"
    );
    if capture.method() == "DXGI" && options.cursor {
        eprintln!("\nNOTE: DXGI CAPTURE DOESN'T RECORD THE MOUSE CURSOR");
    }
    if capture.border_shown() {
        eprintln!("\nNOTE: THIS WINDOWS VERSION DRAWS A YELLOW BORDER AROUND WHAT IS CAPTURED");
    }
    let mut last = None;
    while !stop.load(Relaxed) {
        if capture.closed() {
            match reattach(gpu, source, options, stop)? {
                Some(again) => (capture, last) = (again, None),
                None => break,
            }
        }
        let Some(frame) = capture.next(Duration::from_millis(100))? else {
            continue;
        };
        stats.captured.fetch_add(1, Relaxed);
        if let Some(last) = last.replace(frame.time) {
            stats.intervals.add(frame.time - last);
        }
        let target = pool.get()?;
        let texture = target.texture().context("pool frame has no texture")?;
        converter
            .convert(&frame.texture, frame.crop, texture)
            .context("convert frame to NV12")?;
        match frames.try_send((frame.time, target)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                stats.discarded.fetch_add(1, Relaxed);
                tracing::warn!("frame discarded: the encoder queue is full");
            }
            Err(TrySendError::Disconnected(_)) => break,
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // called once; a struct would only move the list
fn encode_loop(
    mut encoder: VideoEncoder,
    fps: u32,
    frames: Receiver<TimedFrame>,
    outputs: &mut Outputs,
    sound: Option<Sound>,
    commands: Option<&Receiver<Command>>,
    stats: &Stats,
    stop: &AtomicBool,
) -> Result<()> {
    let timer = Deadline::new()?;
    let max_behind = (i64::from(fps) / MAX_BEHIND_PART).max(8);
    let (first_time, mut current) = frames
        .recv_timeout(Duration::from_secs(5))
        .context("no picture arrived within 5 seconds. Minimised windows send none. If you use DXGI capture, try --capture wgc")?;
    let mut pacer = Pacer::new(fps, first_time);
    if let Some(sound) = &sound {
        sound.begin(first_time);
    }
    // The first slot always has a frame.
    encoder.send(&current, pacer.slot())?;
    pacer.take();
    stats.new.fetch_add(1, Relaxed);

    while !stop.load(Relaxed) && outputs.active() && !sound.as_ref().is_some_and(Sound::stopped) {
        while let Some(command) = commands.and_then(|c| c.try_recv().ok()) {
            outputs.command(command)?;
        }
        timer.wait_until(pacer.slot_end() + ARRIVAL_GRACE)?;
        while let Ok((time, frame)) = frames.try_recv() {
            pacer.push(time, frame);
        }
        let lost = pacer.catch_up(now_100ns(), max_behind);
        if lost > 0 {
            stats.lost.fetch_add(lost, Relaxed);
            tracing::warn!(lost, slot = pacer.slot(), "encoding fell behind");
        }
        let pts = pacer.slot();
        match pacer.take() {
            Pick::New { frame, skipped } => {
                current = frame;
                stats.new.fetch_add(1, Relaxed);
                stats.skipped.fetch_add(skipped, Relaxed);
            }
            Pick::Repeat => {
                stats.repeated.fetch_add(1, Relaxed);
            }
        }
        encoder.send(&current, pts)?;
        forward(&mut encoder, outputs)?;
        if let Some(sound) = &sound {
            while let Some(packet) = sound.packet() {
                outputs.audio(packet)?;
            }
        }
        outputs.tick()?;
    }
    encoder.finish()?;
    forward(&mut encoder, outputs)?;
    if let Some(sound) = sound {
        let end = first_time + pacer.slot() * 10_000_000 / i64::from(fps);
        let early = sound.stopped();
        let (packets, result) = sound.finish(end);
        for packet in packets {
            outputs.audio(packet)?;
        }
        result.context("audio is incomplete")?;
        if early {
            anyhow::bail!("audio stopped by itself");
        }
    }
    Ok(())
}

fn forward(encoder: &mut VideoEncoder, outputs: &mut Outputs) -> Result<()> {
    while let Some(packet) = encoder.receive()? {
        outputs.packet(packet)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaze_encode::{Codec, RateControl};

    #[test]
    fn intervals_are_summarised() {
        let intervals = Intervals::default();
        (0..98).for_each(|_| intervals.add(41_000));
        (0..2).for_each(|_| intervals.add(900_000));
        assert_eq!(intervals.within(0.5), 4.5);
        assert_eq!(intervals.within(0.99), 50.0);
        assert!(intervals.to_string().contains("90.0 ms"));
    }

    #[test]
    fn failing_to_start_still_sets_stop() {
        let monitors = glaze_capture::monitors().unwrap();
        let Some(monitor) = monitors.first() else {
            eprintln!("SKIPPED: no monitor is attached to the desktop");
            return;
        };
        let config = EncoderConfig {
            codec: Codec::H264,
            width: 0, // no encoder accepts this
            height: 0,
            fps: 60,
            bitrate: 1_000_000,
            rate_control: RateControl::Vbr,
        };
        let (stats, stop) = (Stats::default(), AtomicBool::new(false));
        let start = Start {
            replay: true,
            record: None,
        };
        let settings = Settings::default();
        let source = Source::Monitor(monitor.clone());
        let result = run(&source, &config, &settings, start, None, &stats, &stop);
        assert!(result.is_err());
        assert!(stop.load(Relaxed));
    }
}
