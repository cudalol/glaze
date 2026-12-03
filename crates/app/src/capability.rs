//! What this PC's encoders can do: measured, never assumed.

use anyhow::{Context, Result, bail};
use glaze_capture::{Gpu, Monitor};
use glaze_encode::{
    Backend, Codec, EncoderConfig, FramePool, RateControl, VideoEncoder, throughput, try_encoder,
};
use glaze_settings as settings;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, time::Duration};

const CODECS: [(Codec, &str); 3] = [
    (Codec::H264, "H.264"),
    (Codec::Hevc, "HEVC"),
    (Codec::Av1, "AV1"),
];
const SIZES: [(u32, u32); 4] = [(1920, 1080), (2560, 1440), (3840, 2160), (7680, 4320)];
/// How much faster than needed an encoder has to be, because games use the GPU too.
const HEADROOM: f64 = 1.25;

#[derive(Serialize, Deserialize)]
struct Cache {
    /// GPU, driver and FFmpeg version. Anything else means the results are stale.
    key: String,
    encoders: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    encoder: String,
    codec: String,
    /// The largest tested size that worked; 0 if none did.
    width: u32,
    height: u32,
    error: String,
}

fn config(codec: Codec, (width, height): (u32, u32)) -> EncoderConfig {
    EncoderConfig {
        codec,
        width,
        height,
        fps: 60,
        bitrate: 20_000_000,
        rate_control: RateControl::Cbr,
    }
}

/// The encoders that can be used with the GPU behind `gpu`.
fn backends(gpu: &Gpu) -> Result<Vec<Backend>> {
    let hardware = Backend::for_device(&gpu.device).context("identify the GPU")?;
    Ok(hardware.into_iter().chain([Backend::Software]).collect())
}

/// Prints which codecs and sizes each encoder accepts. The answer is cached in `file` until the
/// GPU, its driver or FFmpeg changes.
pub fn probe(monitor: &Monitor, file: &Path, force: bool) -> Result<()> {
    let key = format!(
        "{} / FFmpeg {}",
        monitor.driver,
        glaze_encode::ffmpeg_version()
    );
    let cached = fs::read_to_string(file)
        .ok()
        .and_then(|text| toml::from_str::<Cache>(&text).ok())
        .filter(|cache| cache.key == key && !force);
    let cache = match cached {
        Some(cache) => cache,
        None => {
            println!("Testing the encoders, this takes a few seconds");
            let cache = Cache {
                key,
                encoders: run_probe(&Gpu::for_monitor(monitor)?)?,
            };
            fs::write(file, toml::to_string(&cache)?)
                .with_context(|| format!("save {}", file.display()))?;
            cache
        }
    };
    println!("{}", cache.key);
    for e in &cache.encoders {
        if e.width == 0 {
            println!(
                "  {:<18} {:<6} UNSUPPORTED ({})",
                e.encoder, e.codec, e.error
            );
        } else {
            println!(
                "  {:<18} {:<6} works up to {}x{} (largest tested size: 7680x4320)",
                e.encoder, e.codec, e.width, e.height
            );
        }
    }
    println!("This is about size, not speed. Run `glaze test` for speed.");
    Ok(())
}

fn run_probe(gpu: &Gpu) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for backend in backends(gpu)? {
        for (codec, name) in CODECS {
            let mut entry = Entry {
                encoder: backend.label().into(),
                codec: name.into(),
                width: 0,
                height: 0,
                error: String::new(),
            };
            for size in SIZES {
                match try_encoder(backend, &gpu.device, &config(codec, size)) {
                    Ok(()) => (entry.width, entry.height) = size,
                    Err(e) => {
                        entry.error = e.to_string();
                        break;
                    }
                }
            }
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// How an encoder that reaches `speed` FPS will cope with recording at `fps`.
fn verdict(speed: f64, fps: u32) -> &'static str {
    if speed >= f64::from(fps) * HEADROOM {
        "OK"
    } else {
        "MAY DROP FRAMES"
    }
}

/// Measures encoding speed now, with whatever else is using the GPU.
pub fn speed_test(monitor: &Monitor) -> Result<()> {
    let gpu = Gpu::for_monitor(monitor)?;
    println!("Measuring with everything that is running now. Close games to see the best case.");
    println!(
        "{:<18} {:<6} {:<10} {:>7}   60 FPS           120 FPS          240 FPS",
        "ENCODER", "CODEC", "SIZE", "SPEED"
    );
    for backend in backends(&gpu)? {
        for (codec, name) in CODECS {
            for size in &SIZES[..3] {
                let speed = throughput(
                    backend,
                    &gpu.device,
                    &config(codec, *size),
                    Duration::from_millis(1000),
                );
                let size = format!("{}x{}", size.0, size.1);
                match speed {
                    Ok(speed) => println!(
                        "{:<18} {name:<6} {size:<10} {speed:>7.0}   {:<16} {:<16} {}",
                        backend.label(),
                        verdict(speed, 60),
                        verdict(speed, 120),
                        verdict(speed, 240)
                    ),
                    Err(e) => println!(
                        "{:<18} {name:<6} {size:<10}       -   UNSUPPORTED ({e})",
                        backend.label()
                    ),
                }
            }
        }
    }
    println!("OK means at least {HEADROOM} times the speed needed. Capture is not included.");
    Ok(())
}

/// Opens the encoder the settings ask for. `Auto` falls back to software and says so.
pub fn open_encoder(
    wanted: settings::Encoder,
    gpu: &Gpu,
    adapter: &str,
    config: &EncoderConfig,
) -> Result<(VideoEncoder, FramePool)> {
    let hardware = Backend::for_device(&gpu.device).context("identify the GPU")?;
    let backend = match wanted {
        settings::Encoder::Software => Backend::Software,
        settings::Encoder::Auto => hardware.unwrap_or(Backend::Software),
        other => {
            let backend = match other {
                settings::Encoder::Nvenc => Backend::Nvenc,
                settings::Encoder::Amf => Backend::Amf,
                _ => Backend::QuickSync,
            };
            if hardware != Some(backend) {
                bail!(
                    "{} can't be used: the recorded screen is driven by {adapter}. \
                     Set recording.encoder to auto",
                    backend.label()
                );
            }
            backend
        }
    };
    let open = |backend: Backend| {
        VideoEncoder::open(backend, &gpu.device, config).with_context(|| {
            format!(
                "{} can't record {}x{} at {} FPS with these settings; `glaze probe` shows \
                 what works",
                backend.label(),
                config.width,
                config.height,
                config.fps
            )
        })
    };
    let (opened, used) = match open(backend) {
        Err(e) if wanted == settings::Encoder::Auto && backend != Backend::Software => {
            note(&format!(
                "{e:#}. USING SOFTWARE ENCODING, which needs much more CPU"
            ));
            (open(Backend::Software)?, Backend::Software)
        }
        result => (result?, backend),
    };
    if used == Backend::Software && hardware.is_none() {
        note(&format!(
            "NO HARDWARE ENCODER FOR {adapter}: USING SOFTWARE ENCODING"
        ));
    }
    if used == Backend::Software
        && config.codec == Codec::Av1
        && config.rate_control == RateControl::Vbr
    {
        note("SOFTWARE AV1 HAS NO VARIABLE BITRATE HERE: USING CONSTANT BITRATE");
    }
    Ok(opened)
}

fn note(text: &str) {
    tracing::warn!("{text}");
    eprintln!("\nNOTE: {text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts_need_headroom() {
        assert_eq!(verdict(75.0, 60), "OK");
        assert_eq!(verdict(74.0, 60), "MAY DROP FRAMES");
        assert_eq!(verdict(299.0, 240), "MAY DROP FRAMES");
    }
}
