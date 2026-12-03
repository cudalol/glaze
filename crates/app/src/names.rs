//! File names for recordings and clips: `{app}_{date}_{time}`.

use anyhow::{Context, Result};
use glaze_settings::{Format, Settings};
use std::{
    fs,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::CloseHandle,
        System::{
            SystemInformation::GetLocalTime,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
    core::PWSTR,
};

pub fn new_recording(settings: &Settings) -> Result<(PathBuf, Format)> {
    let format = settings.recording.format;
    Ok((new_file(settings, format)?, format))
}

/// A path that doesn't exist yet, in the output folder, which is created if needed.
pub fn new_file(settings: &Settings, format: Format) -> Result<PathBuf> {
    let dir = settings.recording.resolved_output_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    // SAFETY: no preconditions.
    let t = unsafe { GetLocalTime() };
    let stem = format!(
        "{}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        recorded_app(settings)
            .or_else(foreground_app)
            .unwrap_or_else(|| "Desktop".into()),
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond
    );
    Ok(unused(&dir, &stem, format.extension()))
}

fn unused(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.{extension}"));
    let mut n = 2;
    // A clip that is still being saved has the extra extension.
    while path.exists() || path.with_extension(format!("{extension}.part")).exists() {
        path = dir.join(format!("{stem}_{n}.{extension}"));
        n += 1;
    }
    path
}

/// The program whose window is recorded; `None` when a monitor is.
fn recorded_app(settings: &Settings) -> Option<String> {
    let stem = Path::new(&settings.source.window_exe).file_stem()?;
    Some(stem.to_string_lossy().into_owned())
}

/// Executable name of the window in front, without `.exe`.
fn foreground_app() -> Option<String> {
    let mut buffer = [0_u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer outlives the call and its length is passed; the handle is closed once.
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process));
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(handle);
        result.ok()?;
    }
    let path = PathBuf::from(String::from_utf16_lossy(buffer.get(..length as usize)?));
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_window_names_the_file() {
        let mut settings = Settings::default();
        assert_eq!(recorded_app(&settings), None);
        settings.source.window_exe = "javaw.exe".into();
        assert_eq!(recorded_app(&settings).as_deref(), Some("javaw"));
    }

    #[test]
    fn never_reuses_a_name() {
        let dir = std::env::temp_dir().join(format!("glaze-names-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = unused(&dir, "a", "mp4");
        fs::write(&first, "").unwrap();
        let second = unused(&dir, "a", "mp4");
        fs::write(&second, "").unwrap();
        let third = unused(&dir, "a", "mp4");
        fs::write(dir.join("b.mp4.part"), "").unwrap();
        let while_saving = unused(&dir, "b", "mp4");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(second, dir.join("a_2.mp4"));
        assert_eq!(third, dir.join("a_3.mp4"));
        assert_eq!(while_saving, dir.join("b_2.mp4"));
    }
}
