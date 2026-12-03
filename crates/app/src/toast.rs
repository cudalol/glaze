//! A small message in the corner of the screen, for feedback while a game is in front.
//!
//! It takes no clicks and no focus, and Windows leaves it out of every capture. There is no
//! animation: clips are saved often, and motion would pull the eye away each time.

use glaze_settings::APP_NAME;
use std::{
    cell::RefCell,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
            Gdi::*,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, PCWSTR, Result, w},
};

/// Longest row of text, in characters.
const WIDTH: usize = 44;
/// The message's width, the space around its text, and the height of a row, at 100% scale.
const BOX: (i32, i32, i32) = (380, 16, 23);
// 0x00BBGGRR
const BLUE: COLORREF = COLORREF(0x00B4_4C14);
const RED: COLORREF = COLORREF(0x0034_24A0);
const TEXT: COLORREF = COLORREF(0x00FF_FFFF);

/// How long each kind stays. Errors take longer to read, and can't be dismissed by hand.
const SHOWN: Duration = Duration::from_millis(3_000);
const SHOWN_ERROR: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub title: String,
    pub detail: String,
    pub error: bool,
}

static SENDER: OnceLock<Sender<Toast>> = OnceLock::new();
static OFF: AtomicBool = AtomicBool::new(false);

/// Turns the messages off and on again.
pub fn enable(on: bool) {
    OFF.store(!on, Relaxed);
}

thread_local! {
    static CONTENT: RefCell<(Vec<String>, usize, bool)> =
        const { RefCell::new((Vec::new(), 0, false)) };
}

/// Turns the messages on. Without this, `show` does nothing.
pub fn start() {
    let (sender, messages) = channel();
    if SENDER.get().is_none() && SENDER.set(sender).is_ok() {
        thread::spawn(move || run(&messages));
    }
}

/// Shows a message, replacing the current one.
pub fn show(title: impl Into<String>, detail: impl Into<String>) {
    send(title.into(), detail.into(), false);
}

pub fn show_error(title: impl Into<String>, detail: impl Into<String>) {
    send(title.into(), detail.into(), true);
}

fn send(title: String, detail: String, error: bool) {
    if let Some(sender) = SENDER.get()
        && !OFF.load(Relaxed)
    {
        let _ = sender.send(Toast {
            title,
            detail,
            error,
        });
    }
}

/// The message as rows, and how many of them belong to the title.
fn layout(toast: &Toast) -> (Vec<String>, usize) {
    // Red alone isn't enough to mark an error, so the word is there too.
    let title = if toast.error {
        format!("Error: {}", toast.title)
    } else {
        toast.title.clone()
    };
    let mut rows = wrap(&title, 2);
    let titles = rows.len();
    // Errors get room for the reason; file names are cut in the middle.
    rows.extend(if toast.error {
        wrap(&toast.detail, 4)
    } else {
        vec![shorten(&toast.detail)]
    });
    rows.retain(|r| !r.is_empty());
    (rows, titles)
}

/// Keeps the start and the end, which is where names differ.
fn shorten(text: &str) -> String {
    let all: Vec<char> = text.chars().collect();
    if all.len() <= WIDTH {
        return text.into();
    }
    let end = WIDTH / 2;
    let start = WIDTH - end - 1;
    all[..start]
        .iter()
        .chain(&['\u{2026}'])
        .chain(&all[all.len() - end..])
        .collect()
}

/// Breaks at spaces into at most `limit` rows; the last one is cut if the text is longer.
fn wrap(text: &str, limit: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    for word in text.split_whitespace() {
        let used = rows.last().map_or(0, |r| r.chars().count());
        let length = word.chars().count();
        if used > 0 && used + 1 + length > WIDTH {
            rows.push(String::new());
        }
        if let Some(row) = rows.last_mut() {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(&shorten(word));
        }
    }
    if rows.len() > limit {
        rows.truncate(limit);
        if let Some(last) = rows.last_mut() {
            *last = last.chars().take(WIDTH - 1).chain(['\u{2026}']).collect();
        }
    }
    rows
}

fn run(messages: &Receiver<Toast>) {
    let mut next = messages.recv().ok();
    while let Some(toast) = next.take() {
        next = match display(&toast, messages) {
            Ok(Some(newer)) => Some(newer),
            Ok(None) => messages.recv().ok(),
            Err(e) => {
                tracing::warn!("message not shown: {e}");
                messages.recv().ok()
            }
        };
    }
}

/// Shows `toast` until its time is up, or until a newer one arrives, which is returned.
fn display(toast: &Toast, messages: &Receiver<Toast>) -> Result<Option<Toast>> {
    // SAFETY: plain query. Windows on top of exclusive fullscreen could disturb the game.
    if unsafe { SHQueryUserNotificationState() }? == QUNS_RUNNING_D3D_FULL_SCREEN {
        tracing::info!("message not shown over an exclusive fullscreen game");
        return Ok(None);
    }
    let (rows, titles) = layout(toast);
    CONTENT.set((rows, titles, toast.error));
    let window = open(toast)?;
    let until = Instant::now() + if toast.error { SHOWN_ERROR } else { SHOWN };
    let mut newer = None;
    while Instant::now() < until {
        match messages.recv_timeout(Duration::from_millis(30)) {
            Ok(toast) => {
                newer = Some(toast);
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // SAFETY: the window belongs to this thread and the message outlives the calls.
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }
    // SAFETY: created by this thread and destroyed once.
    unsafe { DestroyWindow(window)? };
    Ok(newer)
}

fn open(toast: &Toast) -> Result<HWND> {
    // SAFETY: standard window setup on one thread; strings and structs outlive their calls.
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(PCWSTR::null())?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: w!("GlazeToast"),
            ..Default::default()
        };
        // Fails harmlessly from the second time on.
        RegisterClassW(&class);
        // Screen readers read the window's name.
        let name = HSTRING::from(format!("{APP_NAME}: {} {}", toast.title, toast.detail));
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            class.lpszClassName,
            &name,
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance),
            None,
        )?;
        let ready = place(window);
        if ready.is_err() {
            let _ = DestroyWindow(window);
        }
        ready.map(|()| window)
    }
}

fn place(window: HWND) -> Result<()> {
    // SAFETY: the window is live and belongs to this thread; every pointer outlives its call.
    unsafe {
        // Never shown if it can't be kept out of recordings (Windows before build 19041).
        SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE)?;
        SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA)?;
        // Only exists on Windows 11; older versions have square corners anyway.
        let corners = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        );
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let area: RECT = info.rcMonitor;
        // Moving it there first gives it that monitor's scale.
        SetWindowPos(window, None, area.left, area.top, 1, 1, SWP_NOACTIVATE)?;
        let dpi = GetDpiForWindow(window).max(96) as i32;
        let rows = CONTENT.with_borrow(|c| c.0.len()) as i32;
        let scaled = |v: i32| v * dpi / 96;
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            area.right - scaled(BOX.0 + 24),
            area.top + scaled(24),
            scaled(BOX.0),
            scaled(BOX.1 * 2 + BOX.2 * rows),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    }
}

unsafe fn font(dpi: u32, bold: bool) -> HFONT {
    // SAFETY: the name is a static string.
    unsafe {
        CreateFontW(
            -(16 * dpi.max(96) as i32 / 96),
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

unsafe fn paint(window: HWND) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: BeginPaint and EndPaint are paired on the window's own thread.
    unsafe {
        let context = BeginPaint(window, &mut paint);
        let mut area = RECT::default();
        let _ = GetClientRect(window, &mut area);
        CONTENT.with_borrow(|(rows, titles, error)| {
            draw(
                context,
                &area,
                GetDpiForWindow(window),
                rows,
                *titles,
                *error,
            );
        });
        let _ = EndPaint(window, &paint);
    }
}

unsafe fn draw(context: HDC, area: &RECT, dpi: u32, rows: &[String], titles: usize, error: bool) {
    let scaled = |v: i32| v * dpi.max(96) as i32 / 96;
    // SAFETY: the caller passes a live context; GDI objects are unselected before deletion.
    unsafe {
        let brush = CreateSolidBrush(if error { RED } else { BLUE });
        FillRect(context, area, brush);
        let _ = DeleteObject(brush.into());
        SetBkMode(context, TRANSPARENT);
        SetTextColor(context, TEXT);
        for (y, row) in (0..).zip(rows) {
            let font = font(dpi, (y as usize) < titles);
            let old = SelectObject(context, font.into());
            let text: Vec<u16> = row.encode_utf16().collect();
            let _ = TextOutW(context, scaled(BOX.1), scaled(BOX.1 + y * BOX.2), &text);
            SelectObject(context, old);
            let _ = DeleteObject(font.into());
        }
    }
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_PAINT {
        // SAFETY: Windows asked this window's thread to paint it.
        unsafe { paint(window) };
        return LRESULT(0);
    }
    // SAFETY: forwards the arguments Windows passed.
    unsafe { DefWindowProcW(window, message, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(title: &str, detail: &str, error: bool) -> Toast {
        Toast {
            title: title.into(),
            detail: detail.into(),
            error,
        }
    }

    #[test]
    fn rows_stay_short_enough() {
        let long = "a very long reason ".repeat(30);
        for t in [
            toast("Clip saved, 60.0 s", "javaw_2026-12-02_20-49-43.mp4", false),
            toast("Clip saved", &"x".repeat(200), false),
            toast("Clip not saved", &long, true),
            toast("Replay buffer off", "", false),
        ] {
            let (rows, titles) = layout(&t);
            assert!((1..=6).contains(&rows.len()) && titles >= 1, "{rows:#?}");
            assert!(rows.iter().all(|r| r.chars().count() <= WIDTH), "{rows:#?}");
        }
    }

    /// Windows hides the real message from screenshots. This draws the same thing into a file:
    /// `GLAZE_TOAST=folder cargo test -p glaze toast_picture -- --ignored`.
    #[test]
    #[ignore = "only for looking at the result"]
    fn toast_picture() {
        let folder = std::path::PathBuf::from(std::env::var("GLAZE_TOAST").unwrap());
        let reason = "There is not enough space on the disk. Free some space on C: and save again.";
        for (name, t) in [
            (
                "saved",
                toast("Clip saved, 60 s", "javaw_2026-12-02_20-49-43.mp4", false),
            ),
            ("error", toast("clip not saved", reason, true)),
            ("off", toast("Replay buffer off", "", false)),
        ] {
            let (rows, titles) = layout(&t);
            // SAFETY: the bitmap is live while its pixels are read, and everything is freed.
            unsafe {
                let context = CreateCompatibleDC(None);
                let (width, height) = (BOX.0, BOX.1 * 2 + BOX.2 * rows.len() as i32);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut pixels = std::ptr::null_mut();
                let bitmap =
                    CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0).unwrap();
                let old = SelectObject(context, bitmap.into());
                let area = RECT {
                    right: width,
                    bottom: height,
                    ..Default::default()
                };
                draw(context, &area, 96, &rows, titles, t.error);
                let _ = GdiFlush();
                let data =
                    std::slice::from_raw_parts(pixels.cast::<u8>(), (width * height * 4) as usize);
                let path = folder.join(format!("{name}_{width}x{height}.bgra"));
                std::fs::write(path, data).unwrap();
                SelectObject(context, old);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(context);
            }
        }
    }

    #[test]
    fn errors_say_so_in_words() {
        assert!(layout(&toast("Clip not saved", "disk full", true)).0[0].starts_with("Error"));
    }

    #[test]
    fn long_names_keep_both_ends() {
        let name = format!("start{}end.mp4", "-".repeat(90));
        let short = shorten(&name);
        assert!(short.starts_with("start") && short.ends_with("end.mp4"));
        assert_eq!(short.chars().count(), WIDTH);
    }
}
