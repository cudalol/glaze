//! What can be captured: monitors and windows.
//!
//! The window filter and matching follow OBS Studio's `libobs/util/windows/window-helpers.c`
//! (GPL-2.0-or-later).

use crate::{Monitor, monitors};
use std::path::Path;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{
                ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
                MonitorFromWindow,
            },
        },
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        System::Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowExW, GWL_EXSTYLE, GetClassNameW, GetClientRect,
            GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, PCWSTR, PWSTR, Result},
};

/// Windows' own helper windows, which can't be captured usefully. From OBS.
const INTERNAL: [&str; 11] = [
    "startmenuexperiencehost.exe",
    "applicationframehost.exe",
    "peopleexperiencehost.exe",
    "shellexperiencehost.exe",
    "textinputhost.exe",
    "searchapp.exe",
    "searchui.exe",
    "lockapp.exe",
    "cortana.exe",
    "gamebar.exe",
    "tabtip.exe",
];

/// A window as it looks from the outside. Copies of the handle go stale when the window closes;
/// Windows rejects those with an error.
#[derive(Clone, Debug)]
pub struct Window {
    pub exe: String,
    pub class: String,
    pub title: String,
    /// Size of the content, without title bar and borders. 0 while minimised.
    pub width: u32,
    pub height: u32,
    pub minimised: bool,
    handle: isize,
}

#[derive(Clone)]
pub enum Source {
    Monitor(Monitor),
    Window(Window),
}

impl Source {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Monitor(m) => (m.width, m.height),
            Self::Window(w) => (w.width, w.height),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Monitor(m) => m.name.clone(),
            Self::Window(w) => format!("{} ({})", w.title, w.exe),
        }
    }

    /// The monitor it is on, which decides the GPU.
    pub fn monitor(&self) -> Result<Option<Monitor>> {
        match self {
            Self::Monitor(m) => Ok(Some(m.clone())),
            Self::Window(w) => {
                // SAFETY: a stale handle gives the nearest monitor, never an invalid access.
                let on = unsafe { MonitorFromWindow(w.hwnd(), MONITOR_DEFAULTTONEAREST) };
                let mut all = monitors()?;
                let index = all.iter().position(|m| m.handle == on).unwrap_or(0);
                Ok((index < all.len()).then(|| all.swap_remove(index)))
            }
        }
    }
}

impl Window {
    pub(crate) fn hwnd(&self) -> HWND {
        HWND(self.handle as *mut _)
    }

    /// How well this window fits a remembered one; `None` if it belongs to another program.
    fn score(&self, exe: &str, class: &str, title: &str) -> Option<u32> {
        self.exe.eq_ignore_ascii_case(exe).then_some(
            u32::from(self.class == class) * 2
                + u32::from(self.title == title) * 4
                // Splash screens and helper windows are usually the small ones.
                + u32::from(self.width >= 320 && self.height >= 200),
        )
    }
}

/// The best match among `windows` for a remembered window. Titles change (a game adds the server
/// name), so the program has to match and the class and title only decide between candidates.
pub fn best_match<'a>(
    windows: &'a [Window],
    exe: &str,
    class: &str,
    title: &str,
) -> Option<&'a Window> {
    let mut best: Option<(u32, &Window)> = None;
    for window in windows {
        if let Some(score) = window.score(exe, class, title)
            && best.is_none_or(|(top, _)| score > top)
        {
            best = Some((score, window));
        }
    }
    best.map(|(_, window)| window)
}

/// Windows that can be captured, front to back.
pub fn windows() -> Result<Vec<Window>> {
    unsafe extern "system" fn add(handle: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector passed to EnumWindows below, which outlives the call.
        let list = unsafe { &mut *(list.0 as *mut Vec<Window>) };
        if let Some(window) = describe(handle) {
            list.push(window);
        }
        true.into()
    }
    let mut found: Vec<Window> = Vec::new();
    // SAFETY: the callback only runs during this call, so the pointer stays valid.
    unsafe { EnumWindows(Some(add), LPARAM(&raw mut found as isize))? };
    Ok(found)
}

fn describe(handle: HWND) -> Option<Window> {
    // SAFETY: every call takes a window handle that Windows validates, and buffers and
    // out-pointers that outlive the call.
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_EXSTYLE) as u32;
        let tool = style & WS_EX_TOOLWINDOW.0 != 0 && style & WS_EX_APPWINDOW.0 == 0;
        if !IsWindowVisible(handle).as_bool() || tool {
            return None;
        }
        let mut cloaked = 0_u32;
        let size = size_of::<u32>() as u32;
        if DwmGetWindowAttribute(handle, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size).is_ok()
            && cloaked != 0
        {
            return None;
        }
        let minimised = IsIconic(handle).as_bool();
        let mut client = RECT::default();
        GetClientRect(handle, &mut client).ok()?;
        if !minimised && (client.right <= 0 || client.bottom <= 0) {
            return None;
        }
        let mut text = [0_u16; 512];
        let length = GetWindowTextW(handle, &mut text) as usize;
        let title = String::from_utf16_lossy(&text[..length]);
        let length = GetClassNameW(handle, &mut text) as usize;
        let class = String::from_utf16_lossy(&text[..length]);
        let mut process = 0;
        GetWindowThreadProcessId(handle, Some(&mut process));
        // Store apps live in a child window that belongs to the real program.
        if class == "ApplicationFrameWindow" {
            let mut child = None;
            while let Ok(next) = FindWindowExW(Some(handle), child, PCWSTR::null(), PCWSTR::null())
            {
                let mut owner = 0;
                GetWindowThreadProcessId(next, Some(&mut owner));
                if owner != process {
                    process = owner;
                    break;
                }
                child = Some(next);
            }
        }
        if process == GetCurrentProcessId() {
            return None;
        }
        let exe = exe_name(process)
            .or_else(|| listed_name(process))
            .unwrap_or_else(|| "unknown".into());
        let lower = exe.to_ascii_lowercase();
        if INTERNAL.contains(&lower.as_str())
            || lower.starts_with("windowsinternal")
            || class == "Progman"
        {
            return None;
        }
        // Some games have no title. Small windows without one are helpers.
        let title = if !title.is_empty() {
            title
        } else if !minimised && client.right >= 320 && client.bottom >= 200 {
            exe.trim_end_matches(".exe").into()
        } else {
            return None;
        };
        Some(Window {
            exe,
            class,
            title,
            width: client.right.max(0) as u32,
            height: client.bottom.max(0) as u32,
            minimised,
            handle: handle.0 as isize,
        })
    }
}

fn exe_name(process: u32) -> Option<String> {
    let mut buffer = [0_u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer outlives the call and its length is passed; the handle is closed once.
    unsafe {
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
    let path = String::from_utf16_lossy(buffer.get(..length as usize)?);
    Some(Path::new(&path).file_name()?.to_string_lossy().into_owned())
}

/// The name of a program that can't be opened, such as a protected game.
fn listed_name(process: u32) -> Option<String> {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the entry is sized and outlives the calls; the snapshot is closed once.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut more = Process32FirstW(list, &mut entry).is_ok();
        while more && entry.th32ProcessID != process {
            more = Process32NextW(list, &mut entry).is_ok();
        }
        let _ = CloseHandle(list);
        let name = entry.szExeFile.split(|c| *c == 0).next()?;
        more.then(|| String::from_utf16_lossy(name))
    }
}

/// The process of the program that covers a whole monitor and is in front, if there is one.
pub fn fullscreen() -> Option<u32> {
    // SAFETY: every pointer is live and sized; Windows rejects stale handles.
    unsafe {
        let front = GetForegroundWindow();
        let mut r = RECT::default();
        GetWindowRect(front, &mut r).ok()?;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).ok().ok()?;
        let m = info.rcMonitor;
        let covers =
            r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
        let mut class = [0; 64];
        let length = GetClassNameW(front, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        let desktop = ["Progman", "WorkerW", "Shell_TrayWnd"].contains(&&*class);
        let mut process = 0;
        GetWindowThreadProcessId(front, Some(&mut process));
        (covers && !desktop && process != 0).then_some(process)
    }
}

/// The part of a captured window texture that is content rather than title bar and borders.
/// Follows `get_client_box` in OBS. `None` while the window is minimised or changing.
pub(crate) fn client_box(window: HWND, width: u32, height: u32) -> Option<RECT> {
    let (mut client, mut frame, mut corner) = (RECT::default(), RECT::default(), POINT::default());
    // SAFETY: Windows validates the handle; every pointer is live and has the passed size.
    unsafe {
        // Checked twice: the window can be minimised in between.
        if IsIconic(window).as_bool()
            || GetClientRect(window, &mut client).is_err()
            || IsIconic(window).as_bool()
            || client.right <= 0
            || client.bottom <= 0
        {
            return None;
        }
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut frame).cast(),
            size_of::<RECT>() as u32,
        )
        .ok()?;
        if !ClientToScreen(window, &mut corner).as_bool() {
            return None;
        }
    }
    let (width, height) = (width as i32, height as i32);
    let left = (corner.x - frame.left).max(0);
    let top = (corner.y - frame.top).max(0);
    let right = width.min(left + client.right);
    let bottom = height.min(top + client.bottom);
    (right > left && bottom > top).then_some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(exe: &str, class: &str, title: &str, width: u32) -> Window {
        Window {
            exe: exe.into(),
            class: class.into(),
            title: title.into(),
            width,
            height: 600,
            minimised: false,
            handle: 0,
        }
    }

    #[test]
    fn a_restarted_app_is_found_again() {
        let all = [
            window("brave.exe", "Chrome", "Minecraft wiki", 800),
            window("javaw.exe", "Splash", "Loading", 100),
            window(
                "javaw.exe",
                "GLFW30",
                "Minecraft 1.21.11 - Multiplayer",
                800,
            ),
        ];
        let find = |exe, class, title| best_match(&all, exe, class, title).map(|w| &*w.class);
        assert_eq!(
            find("JAVAW.EXE", "GLFW30", "Minecraft 1.21.11"),
            Some("GLFW30")
        );
        assert_eq!(find("javaw.exe", "gone", "gone"), Some("GLFW30"));
        assert_eq!(find("javaw.exe", "Splash", "Loading"), Some("Splash"));
        assert_eq!(find("other.exe", "Chrome", "Minecraft wiki"), None);
    }
}
