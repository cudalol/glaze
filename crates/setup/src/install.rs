//! Putting Glaze on the PC, for this user only and without administrator rights, and taking it off again.

use crate::pack;
use anyhow::{Context, Result, bail};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process, thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, IPersistFile,
            },
            Registry::*,
        },
        UI::Shell::*,
    },
    core::{GUID, HSTRING, Interface, PCWSTR, w},
};

const ENTRY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Glaze");
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// What was installed, one name per line.
pub const LIST: &str = "files.txt";
const REMOVER: &str = "uninstall.exe";

fn folder() -> Result<PathBuf> {
    Ok(known(&FOLDERID_LocalAppData)?
        .join("Programs")
        .join("Glaze"))
}

fn known(id: &GUID) -> Result<PathBuf> {
    // SAFETY: Windows returns a string that is freed once.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let path = text.to_string();
        CoTaskMemFree(Some(text.0.cast()));
        Ok(path?.into())
    }
}

fn text(name: PCWSTR, value: &str) -> Result<()> {
    let value = HSTRING::from(value);
    let size = (value.len() as u32 + 1) * 2;
    let data = Some(value.as_ptr().cast());
    // SAFETY: the value is NUL-terminated, and its size includes the NUL.
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, ENTRY, name, REG_SZ.0, data, size) }
        .ok()
        .context("Windows' list of apps can't be changed.")
}

fn flag(name: PCWSTR, value: u32) -> Result<()> {
    let data = Some((&raw const value).cast());
    // SAFETY: the pointer is to four bytes that outlive the call.
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, ENTRY, name, REG_DWORD.0, data, 4) }
        .ok()
        .context("Windows' list of apps can't be changed.")
}

/// Start menu and desktop.
fn shortcuts() -> Result<[PathBuf; 2]> {
    Ok([
        known(&FOLDERID_Programs)?.join("Glaze.lnk"),
        known(&FOLDERID_Desktop)?.join("Glaze.lnk"),
    ])
}

fn shortcut(at: &Path, exe: &Path) -> Result<()> {
    // SAFETY: COM is running on this thread and the strings outlive the calls.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        if let Some(folder) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(folder))?;
        }
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(at), true)
            .with_context(|| format!("{} can't be created.", at.display()))
    }
}

/// Stops if a running Glaze keeps Windows from replacing its files.
fn check_closed(folder: &Path) -> Result<()> {
    for name in ["glaze.exe", "glaze-cli.exe", "ffmpeg.exe"] {
        let file = folder.join(name);
        if file.exists() && fs::OpenOptions::new().write(true).open(file).is_err() {
            bail!("Glaze is still running. Quit it from the tray, then try again.");
        }
    }
    Ok(())
}

/// Returns the installed glaze.exe.
pub fn install(desktop: bool, progress: impl FnMut(f32)) -> Result<PathBuf> {
    let me = env::current_exe()?;
    let start = pack::start(&me)?.context("The installer is incomplete. Download it again.")?;
    let folder = folder()?;
    fs::create_dir_all(&folder)?;
    check_closed(&folder)?;
    let (names, total) = pack::unpack(&me, start, &folder, progress)?;
    // The program without its files is the uninstaller.
    let mut program = fs::read(&me)?;
    program.truncate(usize::try_from(start)?);
    fs::write(folder.join(REMOVER), program)?;
    fs::write(folder.join(LIST), names.join("\n"))?;

    let exe = folder.join("glaze.exe");
    let [menu, desk] = shortcuts()?;
    shortcut(&menu, &exe)?;
    if desktop {
        shortcut(&desk, &exe)?;
    }
    let remover = folder.join(REMOVER).display().to_string();
    text(w!("DisplayName"), "Glaze")?;
    text(w!("DisplayVersion"), env!("CARGO_PKG_VERSION"))?;
    text(w!("Publisher"), "Glaze")?;
    text(w!("DisplayIcon"), &exe.display().to_string())?;
    text(w!("InstallLocation"), &folder.display().to_string())?;
    text(w!("UninstallString"), &format!("\"{remover}\""))?;
    let quiet = format!("\"{remover}\" --quiet");
    text(w!("QuietUninstallString"), &quiet)?;
    flag(w!("EstimatedSize"), (total / 1024) as u32)?;
    flag(w!("NoModify"), 1)?;
    flag(w!("NoRepair"), 1)?;
    Ok(exe)
}

/// Deletes what `install` made, and nothing else. Settings and videos stay.
pub fn remove() -> Result<()> {
    let me = env::current_exe()?;
    let folder = me.parent().context("no folder")?.to_path_buf();
    let names = fs::read_to_string(folder.join(LIST))?;
    check_closed(&folder)?;
    let mut folders = vec![folder.clone()];
    for name in names.lines() {
        let path = folder.join(name);
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("{name} can't be deleted."))?;
        }
        if let Some(parent) = path.parent()
            && !folders.iter().any(|f| f == parent)
        {
            folders.push(parent.into());
        }
    }
    for link in shortcuts()? {
        let _ = fs::remove_file(link);
    }
    // SAFETY: the strings and the buffer outlive the calls.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, ENTRY);
        let mut value = [0_u16; 600];
        let mut size = size_of_val(&value) as u32;
        let got = RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            w!("Glaze"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        );
        // Another copy of Glaze may be the one that starts with Windows.
        let ours = folder.join("glaze.exe").display().to_string();
        if got == ERROR_SUCCESS && String::from_utf16_lossy(&value).contains(&ours) {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Glaze"));
        }
    }
    let _ = fs::remove_file(folder.join(LIST));
    // A running program can't be deleted, but it can be moved out of the way.
    let away = env::temp_dir().join(format!("glaze-uninstall-{}.exe", process::id()));
    let _ = env::set_current_dir(env::temp_dir());
    let _ = fs::rename(&me, away);
    for folder in folders.iter().rev() {
        for _ in 0..10 {
            // Only works on empty folders, so other files are safe.
            if fs::remove_dir(folder).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}
