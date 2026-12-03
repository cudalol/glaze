//! Videos for TikTok, with the sizes, bitrates and audio patch of upflow (GPL-3.0).

#[allow(dead_code, clippy::all)] // upstream code, kept as it is
mod mp4;

use glaze_blur::{Config, Job, Progress, Tools, render};
use std::{path::Path, sync::atomic::AtomicBool};

/// One step of upflow's bitrate scale.
pub const STEP_KBPS: u32 = 16_617;
pub const STEPS: u32 = 7;

/// Fits the video into 1920x1080, 1080x1920 or 1080x1080, whichever has its shape, without
/// enlarging or stretching it.
pub fn size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let (box_w, box_h) = match w / h {
        r if r > 1.05 => (1920.0, 1080.0),
        r if r < 0.95 => (1080.0, 1920.0),
        _ => (1080.0, 1080.0),
    };
    let scale = (box_w / w).min(box_h / h).min(1.0);
    let even = |n: f64| ((n * scale / 2.0).round() as u32 * 2).max(2);
    (even(w), even(h))
}

pub struct Export<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    /// Blurs on the way, in the same single encode.
    pub blur: Option<&'a Config>,
    /// 1 to 7 times `STEP_KBPS`.
    pub step: u32,
    pub patch: bool,
}

/// Returns notes for the user.
pub fn export(
    tools: &Tools,
    job: &Export,
    stop: &AtomicBool,
    progress: impl FnMut(Progress),
) -> Result<Vec<String>, String> {
    let info = tools.probe(job.input)?;
    let mut config = job.blur.cloned().unwrap_or_else(|| Config {
        blur: false,
        interpolate: false,
        timescale: false,
        filters: false,
        ..Config::default()
    });
    config.container = "mp4".into();
    let rate = format!("{}k", STEP_KBPS * job.step.clamp(1, STEPS));
    let encoder = ["h264_nvenc", "h264_qsv", "h264_amf"]
        .into_iter()
        .find(|e| config.gpu_encoding && tools.works(e))
        .unwrap_or("libx264");
    let mut args = vec![
        "-c:v",
        encoder,
        "-profile:v",
        "high",
        "-pix_fmt",
        "yuv420p",
        "-g",
        "250",
    ];
    match encoder {
        "h264_nvenc" => args.extend(["-preset", "p7", "-tune", "hq", "-multipass", "fullres"]),
        "libx264" => args.extend(["-preset", "faster"]),
        _ => {}
    }
    args.extend([
        "-b:v",
        &rate,
        "-c:a",
        "aac",
        "-profile:a",
        "aac_low",
        "-b:a",
        "160k",
    ]);
    args.extend([
        "-ar",
        "48000",
        "-ac",
        "2",
        "-movflags",
        "+faststart",
        "-map_chapters",
        "-1",
    ]);
    let work = Job {
        input: job.input,
        output: job.output,
        config: &config,
        encode: Some(args.into_iter().map(Into::into).collect()),
        size: Some(size(info.width, info.height)),
        first_audio_only: true,
    };
    let mut notes = render(tools, &work, stop, progress)?;
    if job.patch {
        notes.push(match mp4::patch_audio_tail(job.output) {
            Ok(true) => "The TikTok audio patch was applied.".into(),
            Ok(false) => "No TikTok audio patch: there is too little or no sound.".into(),
            Err(e) => format!("The video is fine, but the TikTok audio patch failed: {e}"),
        });
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_the_shape_and_never_grow() {
        assert_eq!(size(2560, 1440), (1920, 1080));
        assert_eq!(size(1080, 2340), (886, 1920));
        assert_eq!(size(1440, 1440), (1080, 1080));
        assert_eq!(size(1280, 720), (1280, 720));
    }
}
