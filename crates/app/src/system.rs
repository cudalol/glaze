//! Windows itself: folders, drives, autostart, the Recycle Bin, thumbnails.

use anyhow::{Context, Result, bail};
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::SystemTime,
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, HWND, SIZE},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
            GetDIBits, GetObjectW, ReleaseDC,
        },
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree,
            },
            Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
            SystemInformation::GetLocalTime,
        },
        UI::{
            Shell::{
                FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
                FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItemImageFactory,
                SHCreateItemFromParsingName, SHFILEOPSTRUCTW, SHFileOperationW, SIGDN_FILESYSPATH,
                SIIGBF_BIGGERSIZEOK, ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

pub fn start_com() {
    // SAFETY: no preconditions; a second call only returns a code.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
}

/// Opens a file, folder or address with the program Windows uses for it.
pub fn open(what: &str, arguments: &str) {
    let (what, arguments) = (HSTRING::from(what), HSTRING::from(arguments));
    // SAFETY: both strings outlive the call.
    unsafe {
        ShellExecuteW(None, w!("open"), &what, &arguments, None, SW_SHOWNORMAL);
    }
}

pub fn reveal(path: &Path) {
    open("explorer.exe", &format!("/select,\"{}\"", path.display()));
}

/// Lets the user pick a folder or a file. `None` if they cancelled.
pub fn pick(window: HWND, folder: bool) -> Option<PathBuf> {
    // SAFETY: COM is running on this thread, and the returned string is freed once.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if folder {
            dialog
                .SetOptions(dialog.GetOptions().ok()? | FOS_PICKFOLDERS)
                .ok()?;
        }
        dialog.Show(Some(window)).ok()?;
        let name = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast()));
        path
    }
}

/// Free and total bytes of the drive that holds `path`.
pub fn drive(path: &Path) -> Option<(u64, u64)> {
    let root = path.ancestors().find(|p| p.exists())?;
    let (mut free, mut total) = (0, 0);
    // SAFETY: the string and out-pointers outlive the call.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(root),
            Some(&mut free),
            Some(&mut total),
            None,
        )
        .ok()?;
    }
    Some((free, total))
}

/// Starts Glaze with Windows, or stops doing so.
pub fn autostart(on: bool) -> Result<()> {
    const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let command = HSTRING::from(format!(
        "\"{}\" --autostart",
        std::env::current_exe()?.display()
    ));
    // SAFETY: the value is NUL-terminated, and its size includes the NUL.
    let code = unsafe {
        if on {
            let size = (command.len() + 1) * 2;
            let data = Some(command.as_ptr().cast());
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                w!("Glaze"),
                REG_SZ.0,
                data,
                size as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, w!("Glaze")) {
                ERROR_FILE_NOT_FOUND => return Ok(()),
                code => code,
            }
        }
    };
    code.ok().context("change the autostart entry")
}

pub fn recycle(path: &Path) -> Result<()> {
    // A list that ends with two NULs.
    let names: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(names.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    // SAFETY: the list outlives the call.
    match unsafe { SHFileOperationW(&mut operation) } {
        0 => Ok(()),
        code => bail!("{} can't be deleted (code {code})", path.display()),
    }
}

pub struct Thumbnail {
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
}

/// The picture Explorer shows for a file. Needs COM on this thread.
pub fn thumbnail(path: &Path) -> Option<Thumbnail> {
    // SAFETY: the buffer has the size GetDIBits is told, and the GDI objects are released once.
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let bitmap = item
            .GetImage(SIZE { cx: 480, cy: 270 }, SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let mut info = BITMAP::default();
        let size = size_of::<BITMAP>() as i32;
        GetObjectW(bitmap.into(), size, Some((&raw mut info).cast()));
        let (w, h) = (info.bmWidth.max(0) as u32, info.bmHeight.max(0) as u32);
        let mut pixels = vec![0; (w * h * 4) as usize];
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let context = GetDC(None);
        let data = Some(pixels.as_mut_ptr().cast());
        let rows = GetDIBits(context, bitmap, 0, h, data, &mut header, DIB_RGB_COLORS);
        ReleaseDC(None, context);
        let _ = DeleteObject(bitmap.into());
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        (rows > 0).then_some(Thumbnail {
            size: (w, h),
            pixels,
        })
    }
}

#[derive(Clone, Debug)]
pub struct File {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub modified: SystemTime,
}

pub fn videos(folder: &Path) -> Vec<File> {
    // The shell finds no thumbnails for paths with forward slashes.
    let folder = folder.to_string_lossy().replace('/', "\\");
    let mut list: Vec<File> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let kind = path.extension()?.to_string_lossy().to_lowercase();
            let meta = entry.metadata().ok()?;
            (meta.is_file() && ["mp4", "mkv", "mov", "webm"].contains(&&*kind)).then_some(())?;
            Some(File {
                name: path.file_name()?.to_string_lossy().into_owned(),
                bytes: meta.len(),
                modified: meta.modified().ok()?,
                path,
            })
        })
        .collect();
    list.sort_by_key(|f| std::cmp::Reverse(f.modified));
    list
}

/// Where the date starts in a name Glaze gave: `game_2026-12-03_18-20-05`.
fn stamp(stem: &str) -> Option<usize> {
    let shape = b"_0000-00-00_00-00-00";
    stem.as_bytes().windows(shape.len()).position(|part| {
        let fits = |(b, s): (&u8, &u8)| {
            if *s == b'0' {
                b.is_ascii_digit()
            } else {
                b == s
            }
        };
        part.iter().zip(shape).all(fits)
    })
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// True for names Glaze gives, which end in a date and time. Others are never deleted.
fn ours(name: &str) -> bool {
    stamp(stem(name)).is_some()
}

/// The game in a file name and what follows its date. Other names stay whole.
pub fn game(name: &str) -> (String, &str) {
    let stem = stem(name);
    let (game, rest) = stamp(stem).map_or((stem, ""), |at| (&stem[..at], &stem[at + 20..]));
    if game.eq_ignore_ascii_case("javaw") {
        return ("Minecraft".into(), rest);
    }
    let mut letters = game.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    (first.chain(letters).collect(), rest)
}

/// The heading a video belongs under.
pub fn day(time: SystemTime) -> &'static str {
    // SAFETY: no preconditions.
    let t = unsafe { GetLocalTime() };
    let today = u64::from(t.wHour) * 3600 + u64::from(t.wMinute) * 60 + u64::from(t.wSecond);
    let age = time.elapsed().map_or(0, |d| d.as_secs());
    match age.checked_sub(today).map(|s| s / 86_400) {
        None => "Today",
        Some(0) => "Yesterday",
        Some(1..=6) => "Last 7 days",
        Some(7..=30) => "Last 30 days",
        Some(_) => "Older",
    }
}

pub fn ago(time: SystemTime) -> String {
    match time.elapsed().map_or(0, |d| d.as_secs()) / 60 {
        0 => "Just now".into(),
        m @ 1..60 => format!("{m} min ago"),
        m @ 60..1440 => format!("{} h ago", m / 60),
        1440..2880 => "1 day ago".into(),
        m => format!("{} days ago", m / 1440),
    }
}

/// Which files have to go so that the folder fits the limit: the oldest ones, never the newest.
pub fn over_limit(files: &[File], limit: u64) -> Vec<PathBuf> {
    let mut total: u64 = files.iter().map(|f| f.bytes).sum();
    let mut gone = Vec::new();
    if limit == 0 {
        return gone;
    }
    for file in files.iter().skip(1).rev().filter(|f| ours(&f.name)) {
        if total <= limit {
            break;
        }
        total -= file.bytes;
        gone.push(file.path.clone());
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_takes_the_oldest_of_our_own_files() {
        let file = |name: &str, bytes| File {
            path: name.into(),
            name: name.into(),
            bytes,
            modified: SystemTime::UNIX_EPOCH,
        };
        let a = "javaw_2026-12-02_20-49-43.mp4";
        let b = "javaw_2026-12-01_20-49-43 - blur.mp4";
        let files = [file(a, 10), file("holiday.mp4", 50), file(b, 10)];
        assert!(over_limit(&files, 0).is_empty() && over_limit(&files, 70).is_empty());
        assert_eq!(over_limit(&files, 65), [PathBuf::from(b)]);
        assert_eq!(over_limit(&files, 5), [PathBuf::from(b)]);
    }
}
