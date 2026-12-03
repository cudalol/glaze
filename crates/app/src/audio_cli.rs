//! The `audio` command: choosing sound sources and watching their levels.

use crate::{STOP, sound, stop_on_ctrl_c};
use anyhow::{Context, Result, bail};
use glaze_audio::{Capture, inputs};
use glaze_settings::{AudioKind, AudioSource, Settings};
use std::{
    io::{Write, stdout},
    sync::atomic::Ordering::Relaxed,
    thread,
    time::{Duration, Instant},
};

pub const USAGE: &str = "\
Usage:
  glaze audio                          what is recorded, and which inputs exist
  glaze audio add system               everything you hear
  glaze audio add mic [NAME]           the default microphone, or part of an input's name
  glaze audio add app PROGRAM.EXE      one program, also if it starts later
        options: --volume 0-200, --track 2-6 (also on a track of its own)
  glaze audio mute N | unmute N
  glaze audio remove N
  glaze audio meter [SECONDS]          live levels; nothing is recorded";

/// Returns true if the settings changed.
pub fn run(settings: &mut Settings, args: &[String]) -> Result<bool> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => {
            list(settings)?;
            Ok(false)
        }
        ["help"] => {
            println!("{USAGE}");
            Ok(false)
        }
        ["meter", rest @ ..] => {
            let seconds = match rest {
                [] => None,
                [text] => Some(text.parse::<u64>().context("SECONDS has to be a number")?),
                _ => bail!("{USAGE}"),
            };
            meter(settings, seconds)?;
            Ok(false)
        }
        ["add", rest @ ..] => {
            let source = parse(rest)?;
            println!("Added {}", sound::label(&source));
            settings.audio.sources.push(source);
            settings.validate().map_err(anyhow::Error::msg)?;
            warn(settings);
            Ok(true)
        }
        [action @ ("mute" | "unmute" | "remove"), number] => {
            let index = number
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|i| *i < settings.audio.sources.len())
                .with_context(|| format!("there is no audio source {number}"))?;
            if *action == "remove" {
                let gone = settings.audio.sources.remove(index);
                println!("Removed {}", sound::label(&gone));
            } else {
                settings.audio.sources[index].muted = *action == "mute";
                println!(
                    "{} is {action}d",
                    sound::label(&settings.audio.sources[index])
                );
            }
            Ok(true)
        }
        _ => bail!("{USAGE}"),
    }
}

fn parse(words: &[&str]) -> Result<AudioSource> {
    let mut source = AudioSource::default();
    let mut rest = match words {
        ["system", rest @ ..] => rest,
        ["mic", rest @ ..] => {
            source.kind = AudioKind::Input;
            match rest {
                [name, rest @ ..] if !name.starts_with("--") => {
                    let all = inputs().context("list the inputs")?;
                    let wanted = name.to_lowercase();
                    source.name = all
                        .into_iter()
                        .find(|i| i.to_lowercase().contains(&wanted))
                        .with_context(|| format!("no connected input matches \"{name}\""))?;
                    rest
                }
                _ => rest,
            }
        }
        ["app", name, rest @ ..] => {
            source.kind = AudioKind::App;
            source.name = (*name).into();
            if !name.to_lowercase().ends_with(".exe") {
                source.name.push_str(".exe");
            }
            rest
        }
        _ => bail!("{USAGE}"),
    };
    while let [option, value, next @ ..] = rest {
        let number = value
            .parse::<u32>()
            .with_context(|| format!("{option} needs a number"))?;
        match *option {
            "--volume" => source.volume = number,
            "--track" => source.track = number,
            _ => bail!("{USAGE}"),
        }
        rest = next;
    }
    if !rest.is_empty() {
        bail!("{USAGE}");
    }
    Ok(source)
}

/// Explains settings that record the same sound twice.
pub fn warn(settings: &Settings) {
    let active = |kind| {
        settings
            .audio
            .sources
            .iter()
            .any(|s| s.kind == kind && !s.muted)
    };
    if settings.audio.enabled && active(AudioKind::System) && active(AudioKind::App) {
        eprintln!(
            "NOTE: THE MIX CONTAINS THE SYSTEM AND A PROGRAM, so that program is in it twice and \
             too loud. Remove or mute one of them"
        );
    }
}

fn list(settings: &Settings) -> Result<()> {
    println!(
        "RECORDED{}",
        if settings.audio.enabled {
            ""
        } else {
            " (audio is off)"
        }
    );
    if settings.audio.sources.is_empty() {
        println!("  nothing, videos have no sound");
    }
    for (i, s) in settings.audio.sources.iter().enumerate() {
        println!(
            "{:>3}  [{}] {:<32} {:>3}%  {}",
            i + 1,
            if s.muted { " " } else { "x" },
            sound::label(s),
            s.volume,
            if s.track > 1 {
                format!("mix and track {}", s.track)
            } else {
                "mix".into()
            }
        );
    }
    println!("INPUTS");
    for name in inputs().context("list the inputs")? {
        println!("     {name}");
    }
    warn(settings);
    Ok(())
}

/// A bar of 20 cells covering -60 to 0 dB.
fn bar(peak: f32) -> String {
    let decibels = 20.0 * peak.max(1e-6).log10();
    let filled = ((decibels + 60.0) / 3.0).round().clamp(0.0, 20.0) as usize;
    format!(
        "{}{}",
        "\u{2593}".repeat(filled),
        "\u{2591}".repeat(20 - filled)
    )
}

fn meter(settings: &Settings, seconds: Option<u64>) -> Result<()> {
    let sources = &settings.audio.sources;
    if sources.is_empty() {
        bail!("there is no audio source; run `glaze audio add system`");
    }
    stop_on_ctrl_c()?;
    let capture = Capture::start(&sound::inputs(sources));
    let started = Instant::now();
    println!("Ctrl+C stops. Nothing is recorded.");
    let mut lines = 0;
    while !STOP.load(Relaxed) && seconds.is_none_or(|s| started.elapsed() < Duration::from_secs(s))
    {
        thread::sleep(Duration::from_millis(100));
        if lines > 0 {
            print!("\x1b[{lines}A");
        }
        for (source, peak) in sources.iter().zip(capture.peaks()) {
            let level = match peak {
                Some(peak) => format!("{}  {:>5.1} dB", bar(peak), 20.0 * peak.max(1e-6).log10()),
                None => "not running".into(),
            };
            println!("{:<32} {level}\x1b[K", sound::label(source));
        }
        stdout().flush()?;
        lines = sources.len();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_parsed() {
        let app = parse(&["app", "javaw", "--volume", "80", "--track", "2"]).unwrap();
        assert_eq!(
            (app.kind, &*app.name, app.volume, app.track),
            (AudioKind::App, "javaw.exe", 80, 2)
        );
        assert_eq!(parse(&["system"]).unwrap(), AudioSource::default());
        for bad in [
            &["app"][..],
            &["system", "--volume"],
            &["radio"],
            &["system", "--x", "1"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn bars_cover_sixty_decibels() {
        assert_eq!(bar(1.0).matches('\u{2593}').count(), 20);
        assert_eq!(bar(0.001).matches('\u{2593}').count(), 0);
        assert_eq!(bar(0.0).chars().count(), 20);
    }
}
