//! Command-line front end. The window arrives in milestone 6.

// Rust's own versions panic when the output is closed, for example by a pipe. That must never end
// a recording, so these ignore it. They are used by every module below.
macro_rules! println {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = std::writeln!(std::io::stdout(), $($text)*);
    }};
}
macro_rules! print {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = std::write!(std::io::stdout(), $($text)*);
    }};
}
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = std::writeln!(std::io::stderr(), $($text)*);
    }};
}
macro_rules! eprint {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = std::write!(std::io::stderr(), $($text)*);
    }};
}

mod alert;
mod audio_cli;
mod capability;
mod engine;
mod hotkeys;
mod jobs;
mod names;
mod outputs;
mod preview;
mod recorder;
mod screens;
mod sound;
mod sources;
mod system;
mod toast;
mod viewer;
mod window;

use anyhow::{Context, Result, bail};
use glaze_capture::Source;
use glaze_encode::{Codec, EncoderConfig, RateControl};
use glaze_settings::{self as settings, APP_NAME, Format, Resolution, Settings, data_dir};
use outputs::{Command, Start};
use recorder::Stats;
use std::{
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::FILETIME,
        System::{
            Console::SetConsoleCtrlHandler,
            Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
    },
    core::BOOL,
};

const USAGE: &str = "\
Usage:
  glaze info
  glaze sources               monitors and windows that can be recorded
  glaze pick                  choose one of them and remember it
  glaze blur FILE [CONFIG]         blur a video; CONFIG is a blur config or Smoothie recipe
  glaze export FILE [CONFIG]       export for TikTok
  glaze trim FILE FROM TO [exact]  cut a video; times in seconds
  glaze probe [--force]       codecs and sizes your encoders accept
  glaze audio [...]           choose sound sources; `audio help` explains it
  glaze test                  how fast your encoders are right now
  glaze replay [OPTIONS]
  glaze library               window with your clips, recordings and images
  glaze settings
  glaze set NAME VALUE        for example: set clip.format mkv
  glaze record [--seconds N] [--output FILE] [OPTIONS]

Options for replay and record, for this run only:
  --monitor N                      0 is the first one
  --window TEXT                    part of a window's title or program name
  --resolution source|1080p|1280x720
  --fps N                          1-240
  --rate cbr|vbr|quality           constant, variable, or constant quality
  --bitrate MBPS                   2-300
  --quality N                      1 (best) to 51, for --rate quality
  --codec h264|hevc|av1
  --encoder auto|nvenc|amf|qsv|software
  --capture auto|wgc|dxgi          for monitors
  --cursor on|off
  --audio on|off

replay keeps the last seconds of your screen in memory and waits for the hotkeys.
record stops after --seconds. Both stop when you press Ctrl+C.
Video formats: mp4, mkv, mov.";

static STOP: AtomicBool = AtomicBool::new(false);

fn main() {
    if let Err(e) = run() {
        tracing::error!("{e:#}");
        eprintln!("ERROR: {e:#}");
        std::process::exit(1);
    }
}

/// The app was called Glyphbloom until December 2026. Its settings are copied once, on the first
/// start under the new name; the old folder and all recordings stay as they are.
fn take_over_settings(data: &Path) -> std::io::Result<()> {
    let (new, old) = (
        data.join("settings.toml"),
        data.with_file_name("Glyphbloom").join("settings.toml"),
    );
    if !data.exists() && old.exists() {
        fs::create_dir_all(data)?;
        fs::copy(old, new)?;
    }
    Ok(())
}

fn run() -> Result<()> {
    let data = data_dir();
    let renamed = take_over_settings(&data);
    fs::create_dir_all(&data).with_context(|| format!("create {}", data.display()))?;
    if let Err(e) = renamed {
        eprintln!("NOTE: settings of the old version weren't copied: {e}");
    }
    let log_path = data.join("glaze.log");
    // Keep earlier sessions, so a crash isn't wiped by the next start.
    let full = fs::metadata(&log_path).is_ok_and(|m| m.len() > 1_000_000);
    let log = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!full)
        .truncate(full)
        .open(&log_path)
        .context("open log file")?;
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(Mutex::new(log))
        .init();
    // SAFETY: the filter is a plain function that lives as long as the program.
    unsafe { SetUnhandledExceptionFilter(Some(on_crash)) };

    let settings_path = data.join("settings.toml");
    let mut settings = Settings::load(&settings_path).context("load settings")?;
    if !settings_path.exists() {
        settings.save(&settings_path).context("save settings")?;
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_none_or(|a| a != "library") {
        // Without this, Windows reports scaled sizes. It fails if it was already set, which is
        // fine. The library window isn't drawn for it yet.
        // SAFETY: no pointers; called before any window exists.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    }
    match args.first().map(String::as_str) {
        None => window::run(settings, settings_path, false),
        Some("--autostart") => {
            let hidden = settings.app.start_minimized;
            window::run(settings, settings_path, hidden)
        }
        Some(what @ ("blur" | "export")) => {
            let file = args.get(1).context("a video file is needed")?;
            convert(&settings, what == "blur", Path::new(file), args.get(2))
        }
        Some("trim") => {
            let usage = "trim needs a file, a start and an end in seconds";
            let file = Path::new(args.get(1).context(usage)?);
            let time = |i: usize| args.get(i).and_then(|t| t.parse().ok()).context(usage);
            let exact = args.get(4).is_some_and(|a| a == "exact");
            let (from, to) = (time(2)?, time(3)?);
            let queue = jobs::Queue::start();
            let output = jobs::free_name(file, " - trim", "mp4");
            queue.add(file, output, jobs::Kind::Trim { from, to, exact });
            wait(&queue)
        }
        Some("picture") => {
            let get = |i: usize| args.get(i).map_or("", String::as_str);
            let section = get(3).parse().unwrap_or(0);
            window::picture(get(1), get(2), section, Path::new(get(4)))
        }
        Some("info") => info(),
        Some("record") => record(settings, &args[1..]),
        Some("replay") => replay(settings, &args[1..]),
        Some("sources") => sources::list().map(|_| ()),
        Some("pick") => {
            if sources::pick(&mut settings)? {
                settings.save(&settings_path).context("save settings")?;
            }
            Ok(())
        }
        Some("audio") => {
            if audio_cli::run(&mut settings, &args[1..])? {
                settings.save(&settings_path).context("save settings")?;
            }
            Ok(())
        }
        Some("probe") => {
            let force = args.get(1).is_some_and(|a| a == "--force");
            let source = sources::resolve(&settings.source)?;
            let monitor = source.monitor()?.context("no monitor found")?;
            capability::probe(&monitor, &data.join("encoders.toml"), force)
        }
        Some("test") => {
            let source = sources::resolve(&settings.source)?;
            capability::speed_test(&source.monitor()?.context("no monitor found")?)
        }
        Some("library") => viewer::run(settings.recording.resolved_output_dir()),
        Some("settings") => show(&settings, &settings_path),
        Some("set") => {
            let [_, name, value] = args.as_slice() else {
                bail!("set needs a name and a value\n\n{USAGE}");
            };
            settings.set(name, value).map_err(anyhow::Error::msg)?;
            settings.save(&settings_path).context("save settings")?;
            println!("{name} is now {value}");
            Ok(())
        }
        _ => {
            println!("{APP_NAME} {}\n\n{USAGE}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}

/// Blurs or exports one file with the settings, or with a blur config given as a file.
fn convert(
    settings: &Settings,
    only_blur: bool,
    input: &Path,
    config: Option<&String>,
) -> Result<()> {
    let queue = jobs::Queue::start();
    let mut ui = screens::Ui::new(settings.clone(), queue.clone());
    if let Some(config) = config {
        let text = String::from_utf8_lossy(&fs::read(config)?).into_owned();
        let (read, notes) = glaze_blur::Config::import(&text).map_err(anyhow::Error::msg)?;
        notes.iter().for_each(|n| println!("NOTE: {n}"));
        ui.blur = read;
    }
    if only_blur {
        ui.queue_blur(input);
    } else {
        ui.queue_export(input, settings.export.blur || config.is_some());
    }
    wait(&queue)
}

/// Shows the progress of the queue's only job until it ends.
fn wait(queue: &jobs::Queue) -> Result<()> {
    loop {
        thread::sleep(Duration::from_millis(200));
        match queue
            .list()
            .first()
            .map(|j| (j.state.clone(), j.output.clone()))
        {
            Some((jobs::State::Running { done, fps }, _)) => {
                eprint!("\r{:>3.0}%  {fps:.0} frames per second   ", done * 100.0);
            }
            Some((jobs::State::Done(notes), output)) => {
                eprintln!();
                println!("{}", output.display());
                notes.iter().for_each(|n| println!("{n}"));
                return Ok(());
            }
            Some((jobs::State::Failed(e), _)) => bail!(e),
            _ => {}
        }
    }
}

fn info() -> Result<()> {
    println!("FFmpeg {}", glaze_encode::ffmpeg_version());
    for (i, m) in glaze_capture::monitors()?.iter().enumerate() {
        println!(
            "monitor {i}: {} {}x{} on {}",
            m.name, m.width, m.height, m.adapter_name
        );
    }
    Ok(())
}

fn show(settings: &Settings, path: &Path) -> Result<()> {
    println!(
        "{}\n\n{}",
        path.display(),
        toml::to_string_pretty(settings)?
    );
    Ok(())
}

fn parse<T: FromStr>(name: &str, value: &str) -> Result<T> {
    value
        .parse()
        .ok()
        .with_context(|| format!("{name} has an invalid value: {value}"))
}

pub(crate) fn encoder_config(settings: &Settings, source: &Source) -> Result<EncoderConfig> {
    let options = &settings.recording;
    let from = source.size();
    let (width, height) = Resolution::parse(&options.resolution)
        .map_err(anyhow::Error::msg)?
        .apply(from.0, from.1);
    Ok(EncoderConfig {
        codec: match options.codec {
            glaze_settings::Codec::H264 => Codec::H264,
            glaze_settings::Codec::Hevc => Codec::Hevc,
            glaze_settings::Codec::Av1 => Codec::Av1,
        },
        width,
        height,
        fps: options.fps,
        bitrate: i64::from(options.bitrate_mbps) * 1_000_000,
        rate_control: match options.rate_control {
            settings::RateControl::Cbr => RateControl::Cbr,
            settings::RateControl::Vbr => RateControl::Vbr,
            settings::RateControl::Quality => RateControl::Quality(options.quality),
        },
    })
}

/// Applies one command-line option to this run's settings. False if it isn't a shared option.
fn apply_option(settings: &mut Settings, name: &str, value: &str) -> Result<bool> {
    let setting = match name {
        "--monitor" => {
            sources::choose_monitor(&mut settings.source, parse(name, value)?);
            return Ok(true);
        }
        "--window" => {
            sources::choose_window(&mut settings.source, value)?;
            return Ok(true);
        }
        "--cursor" => {
            settings.source.hide_cursor = match value {
                "on" => false,
                "off" => true,
                _ => bail!("--cursor must be on or off"),
            };
            return Ok(true);
        }
        "--audio" => {
            settings.audio.enabled = match value {
                "on" => true,
                "off" => false,
                _ => bail!("--audio must be on or off"),
            };
            return Ok(true);
        }
        "--resolution" => "recording.resolution",
        "--fps" => "recording.fps",
        "--rate" => "recording.rate_control",
        "--bitrate" => "recording.bitrate_mbps",
        "--quality" => "recording.quality",
        "--codec" => "recording.codec",
        "--encoder" => "recording.encoder",
        "--capture" => "source.method",
        _ => return Ok(false),
    };
    settings.set(setting, value).map_err(anyhow::Error::msg)?;
    Ok(true)
}

/// Describes the recording, including what it costs.
fn describe(settings: &Settings, source: &Source, config: &EncoderConfig) -> String {
    let options = &settings.recording;
    let (from, to) = (source.size(), (config.width, config.height));
    // The picture keeps its shape, so the tighter side decides.
    let scale = (f64::from(to.0) / f64::from(from.0.max(1)))
        .min(f64::from(to.1) / f64::from(from.1.max(1)));
    let scaled = match scale {
        s if s > 1.005 => " UPSCALED, adds no detail",
        s if s < 0.995 => " scaled down",
        _ => "",
    };
    let rate = match config.rate_control {
        RateControl::Quality(q) => format!("quality {q}, size depends on the picture"),
        _ => format!(
            "{} Mbps, about {} MB per minute",
            options.bitrate_mbps,
            u64::from(options.bitrate_mbps) * 60 / 8
        ),
    };
    let audio = match settings.audio.sources.as_slice() {
        sources if settings.audio.enabled && !sources.is_empty() => {
            let names: Vec<_> = sources
                .iter()
                .filter(|s| !s.muted)
                .map(sound::label)
                .collect();
            let tracks = 1 + sources.iter().filter(|s| s.track > 1).count();
            format!("{} ({tracks} track(s))", names.join(" + "))
        }
        _ => "off".into(),
    };
    format!(
        "{}x{}{scaled}, {} FPS, {:?}, {rate}\nAudio: {audio}",
        to.0, to.1, config.fps, config.codec
    )
}

fn warn_about(source: &Source, settings: &Settings) -> Result<()> {
    audio_cli::warn(settings);
    if matches!(source, Source::Window(_)) && settings.source.method == settings::Method::Dxgi {
        bail!("DXGI can only capture monitors; use --capture auto for windows");
    }
    if source.monitor()?.is_some_and(|m| m.hdr) {
        eprintln!("NOTE: THIS MONITOR USES HDR. Windows converts it to SDR; this is untested");
    }
    Ok(())
}

fn replay(mut settings: Settings, args: &[String]) -> Result<()> {
    for pair in args.chunks(2) {
        let [name, value] = pair else {
            bail!("{} needs a value\n\n{USAGE}", pair[0]);
        };
        if !apply_option(&mut settings, name, value)? {
            bail!("unknown option {name}\n\n{USAGE}");
        }
    }
    let settings = &settings;
    let mut source = sources::resolve(&settings.source)?;
    warn_about(&source, settings)?;
    let mut config = encoder_config(settings, &source)?;
    let (commands, problems) = hotkeys::listen(&settings.hotkeys)?;
    stop_on_ctrl_c()?;

    let (clip, keys) = (&settings.clip, &settings.hotkeys);
    println!(
        "REPLAY BUFFER ON: last {} s of {}, {} clips, {} of memory\n{}\n\
         {}  save clip\n{}  start or stop recording ({})\n{}  replay buffer on or off\n\
         Ctrl+C  quit. Files go to {}",
        clip.seconds,
        source.label(),
        clip.format.extension(),
        match config.rate_control {
            RateControl::Quality(_) => format!("at most {} MB", clip.memory_mb),
            _ => format!(
                "about {} MB",
                ((u64::from(clip.seconds) + 1) * u64::from(settings.recording.bitrate_mbps) / 8)
                    .min(u64::from(clip.memory_mb))
            ),
        },
        describe(settings, &source, &config),
        keys.save_clip,
        keys.record,
        settings.recording.format.extension(),
        keys.replay,
        settings.recording.resolved_output_dir().display(),
    );
    for problem in problems {
        tracing::warn!("{problem}");
        eprintln!("WARNING: {problem}");
    }

    if clip.toast {
        toast::start();
    }
    let mut start = Start {
        replay: true,
        record: None,
    };
    while !STOP.load(Relaxed) {
        let (stats, done) = (Stats::default(), AtomicBool::new(false));
        thread::scope(|scope| {
            scope.spawn(|| report_loop(&stats, config.fps, None, &done));
            recorder::run(
                &source,
                &config,
                settings,
                start,
                Some(&commands),
                &stats,
                &done,
            )
        })?;
        // Everything is off: nothing is captured until a hotkey turns something on.
        start = loop {
            if STOP.load(Relaxed) {
                return Ok(());
            }
            match commands.recv_timeout(Duration::from_millis(200)) {
                Ok(Command::ToggleReplay) => {
                    println!("\nREPLAY BUFFER ON");
                    toast::show("Replay buffer on", "");
                    break Start {
                        replay: true,
                        record: None,
                    };
                }
                Ok(Command::ToggleRecording) => {
                    let file = names::new_recording(settings)?;
                    println!("\n● REC {}", file.0.display());
                    break Start {
                        replay: false,
                        record: Some(file),
                    };
                }
                Ok(Command::SaveClip) => {
                    outputs::no_clip(settings);
                }
                Ok(Command::Reload | Command::Quit) | Err(_) => {}
            }
        };
        // The window may have been closed, moved or resized while nothing was captured.
        source = sources::resolve(&settings.source)?;
        config = encoder_config(settings, &source)?;
    }
    Ok(())
}

fn record(mut settings: Settings, args: &[String]) -> Result<()> {
    let (mut seconds, mut output) = (None::<u64>, None::<PathBuf>);
    for pair in args.chunks(2) {
        let [name, value] = pair else {
            bail!("{} needs a value\n\n{USAGE}", pair[0]);
        };
        match name.as_str() {
            "--seconds" => seconds = Some(parse(name, value)?),
            "--output" => output = Some(value.into()),
            _ if apply_option(&mut settings, name, value)? => {}
            _ => bail!("unknown option {name}\n\n{USAGE}"),
        }
    }
    let source = sources::resolve(&settings.source)?;
    warn_about(&source, &settings)?;
    let (path, format) = match output {
        Some(path) => {
            let format = match path.extension().and_then(|e| e.to_str()) {
                Some("mp4") => Format::Mp4,
                Some("mkv") => Format::Mkv,
                Some("mov") => Format::Mov,
                _ => bail!("--output must end in .mp4, .mkv or .mov"),
            };
            (path, format)
        }
        None => names::new_recording(&settings)?,
    };
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    if format == Format::Mov && settings.recording.codec == settings::Codec::Av1 {
        bail!("AV1 can't be stored in mov; use mp4 or mkv");
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let config = encoder_config(&settings, &source)?;

    stop_on_ctrl_c()?;
    println!(
        "Recording {} to {}\n{}",
        source.label(),
        path.display(),
        describe(&settings, &source, &config)
    );

    let (stats, done) = (Stats::default(), AtomicBool::new(false));
    let start = Start {
        replay: false,
        record: Some((path, format)),
    };
    let (result, cpu) = thread::scope(|scope| {
        let reporter = scope.spawn(|| report_loop(&stats, config.fps, seconds, &done));
        let result = recorder::run(&source, &config, &settings, start, None, &stats, &done);
        done.store(true, Relaxed);
        (result, reporter.join())
    });
    let written = result?.context("the recording is incomplete")?;
    let cpu = cpu.map_err(|_| anyhow::anyhow!("the status thread crashed"))??;

    let threads = thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let new = stats.new.load(Relaxed);
    let repeated = stats.repeated.load(Relaxed);
    let lost = stats.lost.load(Relaxed);
    let video_seconds = (new + repeated + lost) as f64 / f64::from(config.fps);
    let summary = format!(
        "REQUESTED {} FPS / DELIVERED {:.1} FPS / DROPPED {} / DUPLICATED {repeated}\n\
         {} frames from Windows, {} skipped (screen faster than recording)\n\
         {}\n\
         {} packets, {:.1} MB, {video_seconds:.1} s of video\n\
         CPU {:.1}% of the whole processor ({:.1}% of one core), this process only",
        config.fps,
        new as f64 / video_seconds.max(f64::MIN_POSITIVE),
        stats.dropped(),
        stats.captured.load(Relaxed),
        stats.skipped.load(Relaxed),
        stats.intervals,
        written.packets,
        written.bytes as f64 / 1e6,
        cpu / threads * 100.0,
        cpu * 100.0,
    );
    tracing::info!("{summary}");
    println!("{summary}");
    Ok(())
}

/// Prints live counters and ends the recording when its time is up. Time starts at the first
/// frame, so encoder startup isn't counted. Returns the average number of CPU cores in use.
fn report_loop(stats: &Stats, fps: u32, seconds: Option<u64>, done: &AtomicBool) -> Result<f64> {
    while stats.new.load(Relaxed) == 0 {
        if STOP.load(Relaxed) {
            done.store(true, Relaxed);
        }
        if done.load(Relaxed) {
            return Ok(0.0);
        }
        thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    let cpu_before = cpu_time()?;
    let mut last_new = 0;
    let mut next = started + Duration::from_secs(1);
    while !done.load(Relaxed) {
        thread::sleep(Duration::from_millis(50));
        if STOP.load(Relaxed)
            || seconds.is_some_and(|s| started.elapsed() >= Duration::from_secs(s))
        {
            done.store(true, Relaxed);
        }
        if Instant::now() >= next {
            next += Duration::from_secs(1);
            let new = stats.new.load(Relaxed);
            eprint!(
                "\r{:>5} s  REQUESTED {fps} / DELIVERED {} / DROPPED {} / DUPLICATED {}   ",
                started.elapsed().as_secs(),
                new - last_new,
                stats.dropped(),
                stats.repeated.load(Relaxed)
            );
            last_new = new;
        }
    }
    Ok((cpu_time()? - cpu_before) / started.elapsed().as_secs_f64())
}

/// CPU seconds used by this process, over all threads.
fn cpu_time() -> Result<f64> {
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    // SAFETY: the pseudo-handle is always valid and all four pointers are live.
    unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user)? };
    let seconds = |f: &FILETIME| {
        ((u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)) as f64 / 1e7
    };
    Ok(seconds(kernel) + seconds(user))
}

/// Leaves a trace of a native crash, for example inside the graphics driver.
unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows passes valid pointers; null is checked anyway.
    let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
    if let Some(r) = record {
        let text = format!(
            "crashed: code {:#010X} at {:?}",
            r.ExceptionCode.0, r.ExceptionAddress
        );
        tracing::error!("{text}");
        eprintln!("\nERROR: {text}");
    }
    0 // EXCEPTION_CONTINUE_SEARCH: let Windows end the process as usual
}

fn stop_on_ctrl_c() -> Result<()> {
    // SAFETY: the handler is a plain function that only sets an atomic. The first call clears an
    // "ignore Ctrl+C" flag, which a program can inherit from whatever started it.
    unsafe {
        SetConsoleCtrlHandler(None, false)?;
        SetConsoleCtrlHandler(Some(on_ctrl_c), true)?;
    }
    Ok(())
}

extern "system" fn on_ctrl_c(_event: u32) -> BOOL {
    STOP.store(true, Relaxed);
    true.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_are_copied_once() {
        let dir = std::env::temp_dir().join(format!("glaze-rename-{}", std::process::id()));
        let (old, new) = (dir.join("Glyphbloom"), dir.join("Glaze"));
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.toml"), "old").unwrap();
        take_over_settings(&new).unwrap();
        let copied = fs::read_to_string(new.join("settings.toml")).unwrap();
        fs::write(new.join("settings.toml"), "changed").unwrap();
        take_over_settings(&new).unwrap();
        let kept = fs::read_to_string(new.join("settings.toml")).unwrap();
        let untouched = fs::read_to_string(old.join("settings.toml")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!((&*copied, &*kept, &*untouched), ("old", "changed", "old"));
    }
}
