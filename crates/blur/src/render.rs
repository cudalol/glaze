//! Decodes with FFmpeg, blends here, and encodes once with FFmpeg.

use crate::{Config, weights};
use std::{
    collections::VecDeque,
    fs, io,
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{channel, sync_channel},
    },
    thread,
    time::Instant,
};

const NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL: u32 = 0x0000_4000;

/// Kills the process when an error or a cancel leaves it running.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub fps: (u32, u32),
    pub seconds: f64,
    pub audio_tracks: u32,
    pub codec: String,
}

impl Info {
    pub fn rate(&self) -> f64 {
        f64::from(self.fps.0) / f64::from(self.fps.1.max(1))
    }
}

/// Where FFmpeg's programs are.
#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Tools {
    pub fn command(&self, probe: bool) -> Command {
        let mut command = Command::new(if probe { &self.ffprobe } else { &self.ffmpeg });
        command.creation_flags(NO_WINDOW | BELOW_NORMAL);
        command
    }

    pub fn probe(&self, file: &Path) -> Result<Info, String> {
        let out = self
            .command(true)
            .args(["-v", "error", "-show_entries"])
            .arg("format=duration:stream=codec_type,codec_name,width,height,avg_frame_rate")
            .args(["-of", "default=nw=1"])
            .arg(file)
            .output()
            .map_err(|e| format!("ffprobe can't be started: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut info = Info {
            width: 0,
            height: 0,
            fps: (0, 1),
            seconds: 0.0,
            audio_tracks: 0,
            codec: String::new(),
        };
        let mut name = "";
        let mut video = false;
        for (key, value) in text.lines().filter_map(|l| l.trim().split_once('=')) {
            match key {
                "codec_name" => name = value,
                "codec_type" => {
                    video = value == "video" && info.width == 0;
                    info.audio_tracks += u32::from(value == "audio");
                    if video {
                        info.codec = name.into();
                    }
                }
                "width" if video => info.width = value.parse().unwrap_or(0),
                "height" if video => info.height = value.parse().unwrap_or(0),
                "avg_frame_rate" if video => {
                    let (a, b) = value.split_once('/').unwrap_or((value, "1"));
                    info.fps = (a.parse().unwrap_or(0), b.parse().unwrap_or(1));
                }
                "duration" => info.seconds = value.parse().unwrap_or(0.0),
                _ => {}
            }
        }
        if info.width == 0 || info.height == 0 || info.fps.0 == 0 || info.fps.1 == 0 {
            let error = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "{} is not a readable video. {error}",
                file.display()
            ));
        }
        Ok(info)
    }

    /// True if this encoder really works on this PC.
    pub fn works(&self, encoder: &str) -> bool {
        self.command(false)
            .args([
                "-v",
                "quiet",
                "-f",
                "lavfi",
                "-i",
                "color=s=256x256:r=30:d=0.1",
            ])
            .args([
                "-frames:v",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                encoder,
                "-f",
                "null",
                "-",
            ])
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// Splits like a shell, so that quotes group words, but never runs one.
pub fn split(text: &str) -> Vec<String> {
    let (mut list, mut word, mut quote, mut open) = (Vec::new(), String::new(), None, false);
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => (quote, open) = (Some(c), true),
            (None, c) if c.is_whitespace() => {
                if open || !word.is_empty() {
                    list.push(std::mem::take(&mut word));
                }
                open = false;
            }
            _ => word.push(c),
        }
    }
    if open || !word.is_empty() {
        list.push(word);
    }
    list
}

const ENCODERS: [[&str; 4]; 3] = [
    ["h264_nvenc", "h264_qsv", "h264_amf", "libx264"],
    ["hevc_nvenc", "hevc_qsv", "hevc_amf", "libx265"],
    ["av1_nvenc", "av1_qsv", "av1_amf", "libsvtav1"],
];

/// Replaces an encoder this PC doesn't have by the closest one that works, keeping bitrates,
/// keyframes and tags. Returns a note if it had to.
fn translate(args: Vec<String>, works: impl Fn(&str) -> bool) -> (Vec<String>, Option<String>) {
    let at = args.iter().position(|a| a == "-c:v" || a == "-vcodec");
    let Some(wanted) = at.and_then(|i| args.get(i + 1)).cloned() else {
        return (args, None);
    };
    let Some(family) = ENCODERS.iter().find(|f| f.contains(&wanted.as_str())) else {
        return (args, None);
    };
    if works(&wanted) {
        return (args, None);
    }
    let found = family
        .iter()
        .find(|e| **e != wanted && works(e))
        .unwrap_or(&family[3]);
    const KEEP: [&str; 8] = [
        "-b:v", "-maxrate", "-bufsize", "-g", "-tag:v", "-pix_fmt", "-c:a", "-b:a",
    ];
    let mut out = vec!["-c:v".to_owned(), (*found).to_owned()];
    for pair in args.windows(2).filter(|p| KEEP.contains(&p[0].as_str())) {
        out.extend_from_slice(pair);
    }
    (
        out,
        Some(format!("{wanted} isn't available here, using {found}")),
    )
}

fn encoder_args(c: &Config, tools: &Tools) -> (Vec<String>, Option<String>) {
    let args = if c.ffmpeg_args.is_empty() {
        let (codec, tag) = match c.encode_preset.as_str() {
            "h265" | "hevc" => (1, true),
            "av1" => (2, false),
            _ => (0, false),
        };
        let family = ENCODERS[codec];
        let encoder = family
            .iter()
            .find(|e| (c.gpu_encoding || e.starts_with("lib")) && tools.works(e))
            .unwrap_or(&family[3]);
        let q = c.quality.to_string();
        let mut args: Vec<&str> = vec!["-c:v", encoder];
        if encoder.ends_with("nvenc") {
            args.extend(["-preset", "p5", "-rc", "vbr", "-b:v", "0", "-cq", &q]);
        } else if encoder.ends_with("amf") {
            args.extend(["-rc", "cqp", "-qp_i", &q, "-qp_p", &q]);
        } else if encoder.ends_with("qsv") {
            args.extend(["-preset", "veryfast", "-global_quality", &q]);
        } else {
            args.extend(["-crf", &q]);
        }
        args.extend(["-pix_fmt", "yuv420p"]);
        if tag {
            args.extend(["-tag:v", "hvc1"]);
        }
        args.into_iter().map(Into::into).collect()
    } else {
        split(&c.ffmpeg_args)
    };
    let (mut args, note) = translate(args, |e| tools.works(e));
    let has = |args: &[String], names: &[&str]| args.iter().any(|a| names.contains(&a.as_str()));
    if !has(&args, &["-c:a", "-acodec", "-an"]) {
        args.extend(["-c:a", "aac", "-b:a", "320k"].map(Into::into));
    }
    if !has(&args, &["-movflags"]) && c.container != "mkv" {
        args.extend(["-movflags", "+faststart"].map(Into::into));
    }
    (args, note)
}

pub struct Progress {
    pub done: f64,
    pub fps: f64,
}

pub struct Job<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    pub config: &'a Config,
    /// Replaces the config's encoder settings, for exports that need particular ones.
    pub encode: Option<Vec<String>>,
    pub size: Option<(u32, u32)>,
    pub first_audio_only: bool,
}

/// Renders a job. The output only gets its name when it is complete, and never replaces a file.
/// Returns notes for the user.
pub fn render(
    tools: &Tools,
    job: &Job,
    stop: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Vec<String>, String> {
    let c = job.config;
    c.check()?;
    if job.output.exists() {
        return Err(format!("{} already exists.", job.output.display()));
    }
    let info = tools.probe(job.input)?;
    let mut notes = Vec::new();
    let (slow_in, slow_out) = if c.timescale {
        (c.input_timescale, c.output_timescale)
    } else {
        (1.0, 1.0)
    };
    let mut fps = info.rate() / slow_in;
    let mut filters = Vec::new();
    if slow_in != 1.0 {
        filters.push(format!("setpts=PTS*{slow_in}"));
        filters.push(format!("fps={fps}"));
    }
    if c.interpolate {
        let text = c.interpolated_fps.trim();
        let target = match text.strip_suffix('x') {
            Some(factor) => factor.trim().parse::<f64>().map(|f| f * fps),
            None => text.parse::<f64>(),
        }
        .map_err(|_| format!("Interpolated FPS \"{text}\" is not a number or a factor like 5x."))?;
        if fps < target {
            if c.deduplicate {
                filters.push("mpdecimate=max=2".into());
            }
            filters.push(format!(
                "minterpolate=fps={target}:mi_mode=mci:mc_mode=aobmc:vsbmc=1"
            ));
            notes.push("Interpolated with the built-in method.".into());
            fps = target;
        }
    }
    fps *= slow_out;
    if slow_out != 1.0 {
        filters.push(format!("setpts=PTS/{slow_out}"));
    }
    let count = weights::window(fps, c);
    let output_fps = if c.blur { f64::from(c.output_fps) } else { fps };
    let weights = weights::weights(c, count.max(1))?;
    let gamma = count > 1 && (c.gamma - 1.0).abs() > 1e-9;
    let (w, h) = (info.width as usize & !1, info.height as usize & !1);
    let (format, size) = if gamma {
        ("rgb24", w * h * 3)
    } else {
        ("yuv420p", w * h * 3 / 2)
    };
    filters.push(format!("crop={w}:{h}:0:0"));
    let rgb = "scale=in_color_matrix=bt709:in_range=tv:out_range=pc,format=rgb24";
    filters.push(if gamma { rgb } else { "format=yuv420p" }.into());

    let mut decoder = tools.command(false);
    decoder.args(["-v", "error"]);
    if c.gpu_decoding {
        decoder.args(["-hwaccel", "auto"]);
    }
    decoder
        .arg("-i")
        .arg(job.input)
        .args([
            "-map",
            "0:v:0",
            "-vf",
            &filters.join(","),
            "-fps_mode",
            "passthrough",
        ])
        .args(["-f", "rawvideo", "-pix_fmt", format, "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let partial = job.output.with_extension("part");
    let (args, note) = match &job.encode {
        Some(args) => (args.clone(), None),
        None => encoder_args(c, tools),
    };
    notes.extend(note);
    let mut encoder = tools.command(false);
    encoder
        .args([
            "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", format, "-s",
        ])
        .arg(format!("{w}x{h}"))
        .args([
            "-color_range",
            if gamma { "pc" } else { "tv" },
            "-r",
            &output_fps.to_string(),
        ])
        .args(["-i", "-"])
        .arg("-i")
        .arg(job.input)
        .args([
            "-map",
            "0:v",
            "-map",
            if job.first_audio_only {
                "1:a:0?"
            } else {
                "1:a?"
            },
        ]);
    let mut last = vec!["setsar=1".to_owned()];
    if let Some((w, h)) = job.size {
        last.push(format!("scale={w}:{h}:flags=lanczos"));
    }
    if c.filters {
        let (b, s, k) = (c.brightness - 1.0, c.saturation, c.contrast);
        last.push(format!("eq=brightness={b}:saturation={s}:contrast={k}"));
    }
    if gamma {
        last.push("scale=out_color_matrix=bt709:in_range=pc:out_range=tv,format=yuv420p".into());
    }
    encoder.args(["-vf", &last.join(",")]);
    let speed = slow_out / slow_in;
    if info.audio_tracks > 0 && (speed - 1.0).abs() > 1e-9 {
        encoder.args(["-af", &tempo(speed, c.keep_pitch)]);
    }
    encoder
        .args([
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
        ])
        .args(&args)
        .args([
            "-f",
            if c.container == "mkv" {
                "matroska"
            } else {
                "mp4"
            },
        ])
        .arg(&partial)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let missing = |e: io::Error| format!("FFmpeg can't be started: {e}");
    let mut decoder = Running(decoder.spawn().map_err(missing)?);
    let mut encoder = Running(encoder.spawn().map_err(missing)?);
    let mut frames = decoder.0.stdout.take().ok_or("no decoder output")?;
    let mut sink = encoder.0.stdin.take().ok_or("no encoder input")?;
    // Read on the side, so a talkative encoder can't block.
    let errors = encoder.0.stderr.take().map(|mut e| {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = e.read_to_string(&mut text);
            text
        })
    });
    let total = (info.seconds * slow_in / slow_out * output_fps).max(1.0);
    let result = blend(
        &mut frames,
        &mut sink,
        size,
        fps,
        output_fps,
        &weights,
        count,
        gamma,
        c.gamma,
        stop,
        |done, speed| {
            progress(Progress {
                done: (done / total).min(0.999),
                fps: speed,
            });
        },
    );
    drop(sink);
    let status = encoder.0.wait().map_err(|e| e.to_string())?;
    let said = errors.and_then(|e| e.join().ok()).unwrap_or_default();
    let outcome = match result {
        Ok(written) if status.success() && written > 0 => fs::rename(&partial, job.output)
            .map_err(|e| format!("The finished video can't be renamed: {e}")),
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Err("Cancelled.".into()),
        _ => Err(format!(
            "FFmpeg stopped: {}",
            said.lines().last().unwrap_or("no reason given")
        )),
    };
    if outcome.is_err() {
        let _ = fs::remove_file(&partial);
    }
    outcome.map(|()| notes)
}

fn tempo(speed: f64, keep_pitch: bool) -> String {
    if !keep_pitch {
        return format!("asetrate=48000*{speed},aresample=48000");
    }
    // One atempo only covers 0.5 to 2 cleanly.
    let (mut left, mut list) = (speed, Vec::new());
    while !(0.5..=2.0).contains(&left) {
        let step = if left > 2.0 { 2.0 } else { 0.5 };
        list.push(format!("atempo={step}"));
        left /= step;
    }
    list.push(format!("atempo={left}"));
    list.join(",")
}

/// Fills `frame`; false at the end of the video. An incomplete last frame is dropped.
fn read_frame(from: &mut impl Read, frame: &mut [u8]) -> io::Result<bool> {
    match from.read_exact(frame) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

#[allow(clippy::too_many_arguments)] // the plain numbers of one render
fn blend(
    from: &mut (impl Read + Send),
    to: &mut impl Write,
    size: usize,
    fps: f64,
    output_fps: f64,
    weights: &[f64],
    count: usize,
    use_gamma: bool,
    gamma: f64,
    stop: &AtomicBool,
    mut progress: impl FnMut(f64, f64),
) -> io::Result<u64> {
    let radius = count as i64 / 2;
    let mixer = Mixer::new(weights, use_gamma.then_some(gamma));
    let mut held: VecDeque<Vec<u8>> = VecDeque::new();
    let (mut first, mut ended) = (0_i64, false);
    let (started, mut written) = (Instant::now(), 0_u64);
    let mut mixed = vec![0_u8; size];
    // Frames are read ahead on their own thread, and their memory goes back to it.
    let (send, read) = sync_channel::<io::Result<Vec<u8>>>(6);
    let (give_back, spare) = channel::<Vec<u8>>();
    thread::scope(move |scope| {
        scope.spawn(move || {
            loop {
                let mut frame = spare.try_recv().unwrap_or_else(|_| vec![0; size]);
                let got = match read_frame(from, &mut frame) {
                    Ok(true) => Ok(frame),
                    Ok(false) => return,
                    Err(e) => Err(e),
                };
                if send.send(got).is_err() {
                    return;
                }
            }
        });
        loop {
            if stop.load(Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let centre = (written as f64 * fps / output_fps + 1e-6).floor() as i64;
            while !ended && first + (held.len() as i64) <= centre + radius {
                match read.recv() {
                    Ok(frame) => held.push_back(frame?),
                    Err(_) => ended = true,
                }
                while first < centre - radius && held.len() > 1 {
                    if let Some(frame) = held.pop_front() {
                        let _ = give_back.send(frame);
                    }
                    first += 1;
                }
            }
            let last = first + held.len() as i64 - 1;
            if held.is_empty() || centre > last {
                return Ok(written);
            }
            if count == 0 {
                to.write_all(&held[(centre - first) as usize])?;
            } else {
                let frames: Vec<&[u8]> = (centre - radius..=centre + radius)
                    .map(|i| &*held[(i.clamp(first, last) - first) as usize])
                    .collect();
                mixer.mix(&frames, &mut mixed);
                to.write_all(&mixed)?;
            }
            written += 1;
            if written.is_multiple_of(8) {
                progress(
                    written as f64,
                    written as f64 / started.elapsed().as_secs_f64(),
                );
            }
        }
    })
}

struct Mixer {
    /// Per frame and byte value: its weighted light, scaled so that everything sums to 2^32.
    tables: Vec<[u32; 256]>,
    /// From the sum's upper bits back to a byte.
    back: Vec<u8>,
}

const BACK_BITS: u32 = 16;

impl Mixer {
    fn new(weights: &[f64], gamma: Option<f64>) -> Self {
        let full = f64::from(u32::MAX) - 4096.0;
        let tables = weights
            .iter()
            .map(|w| {
                std::array::from_fn(|v| {
                    let light = (v as f64 / 255.0).powf(gamma.unwrap_or(1.0));
                    (light * w * full) as u32
                })
            })
            .collect();
        let steps = 1_usize << BACK_BITS;
        let back = (0..steps)
            .map(|i| {
                let light = (i as f64 + 0.5) / steps as f64;
                (light.powf(1.0 / gamma.unwrap_or(1.0)) * 255.0).round() as u8
            })
            .collect();
        Self { tables, back }
    }

    fn mix(&self, frames: &[&[u8]], out: &mut [u8]) {
        let size = out.len();
        let threads = thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2));
        let part = size.div_ceil(threads).max(4096);
        thread::scope(|scope| {
            for (n, out) in out.chunks_mut(part).enumerate() {
                scope.spawn(move || {
                    // Small blocks, so that the sums stay in the fastest cache.
                    let mut sums = [0_u32; 4096];
                    for (m, out) in out.chunks_mut(sums.len()).enumerate() {
                        let (at, sums) = (n * part + m * sums.len(), &mut sums[..out.len()]);
                        sums.fill(0);
                        for (frame, table) in frames.iter().zip(&self.tables) {
                            for (sum, value) in sums.iter_mut().zip(&frame[at..]) {
                                *sum = sum.wrapping_add(table[*value as usize]);
                            }
                        }
                        for (out, sum) in out.iter_mut().zip(sums) {
                            *out = self.back[(*sum >> (32 - BACK_BITS)) as usize];
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending_matches_the_formula() {
        for gamma in [None, Some(2.0)] {
            let weights = [1.0 / 6.0, 2.0 / 6.0, 3.0 / 6.0];
            let mixer = Mixer::new(&weights, gamma);
            let g = gamma.unwrap_or(1.0);
            for values in [[0_u8, 0, 0], [255, 255, 255], [10, 120, 250], [255, 0, 0]] {
                let light: f64 = values
                    .iter()
                    .zip(weights)
                    .map(|(v, w)| (f64::from(*v) / 255.0).powf(g) * w)
                    .sum();
                let expected = light.powf(1.0 / g) * 255.0;
                let frames = values.map(|v| vec![v; 5000]);
                let mut got = vec![0; 5000];
                mixer.mix(&[&frames[0], &frames[1], &frames[2]], &mut got);
                assert!(got.iter().all(|o| (f64::from(*o) - expected).abs() <= 1.0));
            }
        }
    }

    #[test]
    fn edges_are_clamped_and_frames_picked_like_blur() {
        // 8 grey frames at 4 FPS become 4 at 2 FPS, each the average of 3 around 0, 2, 4, 6.
        let input: Vec<u8> = (0..8_u8).flat_map(|i| [i * 30; 6]).collect();
        let mut out = Vec::new();
        let stop = AtomicBool::new(false);
        let w = [1.0 / 3.0; 3];
        let n = blend(
            &mut &input[..],
            &mut out,
            6,
            4.0,
            2.0,
            &w,
            3,
            false,
            1.0,
            &stop,
            |_, _| {},
        )
        .unwrap();
        let picked: Vec<u8> = out.chunks(6).map(|f| f[0]).collect();
        assert_eq!((n, picked), (4, vec![10, 60, 120, 180]));
    }

    #[test]
    fn arguments_split_and_translate() {
        assert_eq!(split("-a \"b c\"  -d '' e"), ["-a", "b c", "-d", "", "e"]);
        let args = split("-c:v hevc_nvenc -preset p7 -b:v 28M -g 120 -tag:v hvc1");
        let (same, note) = translate(args.clone(), |_| true);
        assert!(same == args && note.is_none());
        let (other, note) = translate(args, |e| e == "libx265");
        assert_eq!(other, split("-c:v libx265 -b:v 28M -g 120 -tag:v hvc1"));
        assert!(note.is_some());
    }
}
