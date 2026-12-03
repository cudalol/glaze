//! Glaze-Setup.exe: one click puts Glaze on the PC. Without its files it is the uninstaller.

#![windows_subsystem = "windows"]

mod install;
mod pack;
mod window;

use anyhow::{Context, Result};
use std::{env, fs, path::Path, process::ExitCode};
use windows::{
    Win32::UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        WindowsAndMessaging::*,
    },
    core::{HSTRING, w},
};

fn ask(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    // SAFETY: the strings outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Glaze"), style) }
}

fn run(args: &[String]) -> Result<()> {
    let me = env::current_exe()?;
    match args.first().map(String::as_str) {
        // Used by make-release.py.
        Some("--pack") => {
            let usage = "--pack needs a folder and an output file";
            let (folder, out) = (args.get(1).context(usage)?, args.get(2).context(usage)?);
            return pack::create(&fs::read(me)?, Path::new(folder), Path::new(out));
        }
        Some("--picture") => {
            return window::picture(Path::new(args.get(1).context("a file is needed")?));
        }
        _ => {}
    }
    let quiet = args.iter().any(|a| a == "--quiet");
    if pack::start(&me)?.is_none() && me.with_file_name(install::LIST).is_file() {
        let question = "Remove Glaze from this PC?\n\nYour videos and settings stay.";
        if quiet || ask(question, MB_YESNO | MB_ICONQUESTION) == IDYES {
            install::remove()?;
            if !quiet {
                ask("Glaze is removed.", MB_OK | MB_ICONINFORMATION);
            }
        }
        return Ok(());
    }
    if quiet {
        install::install(false, |_| {})?;
        return Ok(());
    }
    window::run()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    // SAFETY: called before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if args.is_empty() {
                ask(&format!("{e:#}"), MB_OK | MB_ICONERROR);
            }
            ExitCode::FAILURE
        }
    }
}
