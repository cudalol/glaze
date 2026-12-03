//! Choosing what to record.

use anyhow::{Context, Result, bail};
use glaze_capture::{Monitor, Source, Window, best_match, monitors, windows};
use glaze_settings::{self as settings, Settings};
use std::io::{Write, stdin, stdout};

/// The source the settings ask for, as it exists right now.
pub fn resolve(wanted: &settings::Source) -> Result<Source> {
    if wanted.window_exe.is_empty() {
        let mut all = monitors()?;
        let index = wanted.monitor as usize;
        if index >= all.len() {
            bail!("monitor {index} not found; run `glaze sources`");
        }
        return Ok(Source::Monitor(all.swap_remove(index)));
    }
    let open = windows()?;
    let window = best_match(
        &open,
        &wanted.window_exe,
        &wanted.window_class,
        &wanted.window_title,
    )
    .with_context(|| {
        format!(
            "{} has no open window. Start it, or run `glaze pick`",
            wanted.window_exe
        )
    })?;
    if window.minimised {
        bail!("{} is minimised. Open its window first", window.title);
    }
    Ok(Source::Window(window.clone()))
}

/// Remembers a window in a way that survives its app restarting.
fn remember(settings: &mut settings::Source, window: &Window) {
    settings.window_exe = window.exe.clone();
    settings.window_class = window.class.clone();
    settings.window_title = window.title.clone();
}

/// Picks the window whose program or title contains `text`.
pub fn choose_window(settings: &mut settings::Source, text: &str) -> Result<()> {
    let needle = text.to_lowercase();
    let open = windows()?;
    let window = open
        .iter()
        .find(|w| {
            w.exe.to_lowercase().contains(&needle) || w.title.to_lowercase().contains(&needle)
        })
        .with_context(|| format!("no open window matches \"{text}\"; run `glaze sources`"))?;
    remember(settings, window);
    Ok(())
}

pub fn choose_monitor(settings: &mut settings::Source, index: u32) {
    settings.monitor = index;
    settings.window_exe.clear();
    settings.window_class.clear();
    settings.window_title.clear();
}

/// Prints every source with the number `pick` uses.
pub fn list() -> Result<(Vec<Monitor>, Vec<Window>)> {
    let (monitors, windows) = (monitors()?, windows()?);
    println!("MONITORS");
    for (i, m) in monitors.iter().enumerate() {
        let hdr = if m.hdr { ", HDR" } else { "" };
        println!(
            "{:>4}  {}  {}x{}{hdr}  {}",
            i + 1,
            m.name,
            m.width,
            m.height,
            m.adapter_name
        );
    }
    println!("WINDOWS");
    for (i, w) in windows.iter().enumerate() {
        let size = if w.minimised {
            "minimised".into()
        } else {
            format!("{}x{}", w.width, w.height)
        };
        let title: String = w.title.chars().take(60).collect();
        println!("{:>4}  {}  {size}  {title}", i + 1 + monitors.len(), w.exe);
    }
    Ok((monitors, windows))
}

/// Lists the sources and lets the user type a number. Returns false if nothing was chosen.
pub fn pick(settings: &mut Settings) -> Result<bool> {
    let (monitors, windows) = list()?;
    print!("Number to record (Enter keeps the current source): ");
    stdout().flush()?;
    let mut line = String::new();
    stdin().read_line(&mut line)?;
    if line.trim().is_empty() {
        return Ok(false);
    }
    let number: usize = line.trim().parse().context("that is not a number")?;
    let index = number.checked_sub(1).context("the list starts at 1")?;
    if index < monitors.len() {
        choose_monitor(&mut settings.source, index as u32);
        println!("Recording {} from now on", monitors[index].name);
    } else {
        let window = windows
            .get(index - monitors.len())
            .context("that number is not in the list")?;
        remember(&mut settings.source, window);
        println!("Recording {} ({}) from now on", window.title, window.exe);
    }
    Ok(true)
}

/// A source the window offers.
pub enum Choice {
    Monitor(u32),
    Window(Window),
}

impl Choice {
    pub fn is(&self, now: &settings::Source) -> bool {
        match self {
            Self::Monitor(i) => now.window_exe.is_empty() && now.monitor == *i,
            Self::Window(w) => {
                w.exe.eq_ignore_ascii_case(&now.window_exe) && w.title == now.window_title
            }
        }
    }

    /// True for another window of the wanted program, or the same one under a new title.
    pub fn same_program(&self, now: &settings::Source) -> bool {
        matches!(self, Self::Window(w) if w.exe.eq_ignore_ascii_case(&now.window_exe))
    }

    pub fn apply(&self, to: &mut settings::Source) {
        match self {
            Self::Monitor(i) => choose_monitor(to, *i),
            Self::Window(w) => remember(to, w),
        }
    }
}

pub fn choices() -> Vec<(String, Choice)> {
    let monitors = monitors().unwrap_or_default();
    let mut list: Vec<_> = (0_u32..)
        .zip(&monitors)
        .map(|(i, m)| {
            let name = format!("Monitor {}, {}x{}", i + 1, m.width, m.height);
            (name, Choice::Monitor(i))
        })
        .collect();
    // The same program and title twice helps nobody.
    let mut seen = std::collections::HashSet::new();
    let mut open = windows().unwrap_or_default();
    open.retain(|w| seen.insert((w.exe.clone(), w.title.clone())));
    open.sort_by_key(|w| (w.minimised, w.exe.to_lowercase()));
    list.extend(open.into_iter().map(|w| {
        let program = w.exe.trim_end_matches(".exe");
        let end = if w.minimised { " (minimised)" } else { "" };
        (format!("{program}{end}: {}", w.title), Choice::Window(w))
    }));
    list
}
