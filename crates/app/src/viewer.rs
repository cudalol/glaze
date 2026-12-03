//! A small native window listing clips, recordings and screenshots, newest first.
//!
//! shortcut: a plain Win32 list, replaced by the LIBRARY screen of the ASCII interface (M6, M8).

use anyhow::{Context, Result};
use glaze_settings::APP_NAME;
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_F5, VK_RETURN},
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

const LIST_WIDTH: i32 = 620;
const BACKGROUND: COLORREF = COLORREF(0x0008_0808);
const TEXT: COLORREF = COLORREF(0x00CB_D3D6);

#[derive(Default)]
struct State {
    dir: PathBuf,
    files: Vec<PathBuf>,
    list: HWND,
    brush: HBRUSH,
    preview: Option<HBITMAP>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn kind(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "mov" => Some("VIDEO"),
        "png" | "jpg" | "jpeg" | "bmp" => Some("IMAGE"),
        _ => None,
    }
}

/// Videos and images in `dir`, newest first, with their list text.
fn scan(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found: Vec<(SystemTime, PathBuf, String)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let (path, meta) = (entry.path(), entry.metadata().ok()?);
            let kind = kind(&path)?;
            let name = path.file_name()?.to_string_lossy();
            let text = format!("{kind} {:>8.1} MB  {name}", meta.len() as f64 / 1e6);
            Some((meta.modified().ok()?, path, text))
        })
        .collect();
    found.sort_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
    found
        .into_iter()
        .map(|(_, path, text)| (path, text))
        .collect()
}

pub fn run(dir: PathBuf) -> Result<()> {
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    // SAFETY: standard window setup on one thread; strings and structs outlive their calls.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let instance = HINSTANCE(GetModuleHandleW(PCWSTR::null())?.0);
        let brush = CreateSolidBrush(BACKGROUND);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: brush,
            lpszClassName: w!("GlazeViewer"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let title = HSTRING::from(format!(
            "{APP_NAME} - Enter: open, F5: refresh, Esc: close - {}",
            dir.display()
        ));
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class.lpszClassName,
            &title,
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1180,
            640,
            None,
            None,
            Some(instance),
            None,
        )?;
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("LISTBOX"),
            w!("Clips, recordings and screenshots"),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
            0,
            0,
            LIST_WIDTH,
            600,
            Some(window),
            None,
            Some(instance),
            None,
        )?;
        let font = CreateFontW(
            -15,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Consolas"),
        );
        SendMessageW(
            list,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        STATE.with_borrow_mut(|s| {
            s.dir = dir;
            s.list = list;
            s.brush = brush;
        });
        refresh(window);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetFocus(Some(list));

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == WM_KEYDOWN {
                match message.wParam.0 as u16 {
                    k if k == VK_RETURN.0 => open_selected(),
                    k if k == VK_F5.0 => refresh(window),
                    k if k == VK_ESCAPE.0 => PostQuitMessage(0),
                    _ => {}
                }
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn selected() -> Option<PathBuf> {
    let list = STATE.with_borrow(|s| s.list);
    // SAFETY: the list is a live child window on this thread.
    let index = unsafe { SendMessageW(list, LB_GETCURSEL, None, None) }.0;
    STATE.with_borrow(|s| s.files.get(usize::try_from(index).ok()?).cloned())
}

fn refresh(window: HWND) {
    let (dir, list) = STATE.with_borrow(|s| (s.dir.clone(), s.list));
    let found = scan(&dir);
    // SAFETY: the list copies each string during the call.
    unsafe {
        SendMessageW(list, LB_RESETCONTENT, None, None);
        for (_, text) in &found {
            let text = HSTRING::from(text);
            SendMessageW(
                list,
                LB_ADDSTRING,
                None,
                Some(LPARAM(text.as_ptr() as isize)),
            );
        }
        SendMessageW(list, LB_SETCURSEL, Some(WPARAM(0)), None);
    }
    STATE.with_borrow_mut(|s| s.files = found.into_iter().map(|(path, _)| path).collect());
    show_preview(window);
}

/// Uses Windows' own thumbnails, so formats it can't read show a file icon.
fn show_preview(window: HWND) {
    let bitmap = selected().and_then(|path| {
        // SAFETY: the path outlives the call, and COM is initialised on this thread.
        unsafe {
            let item: IShellItemImageFactory =
                SHCreateItemFromParsingName(&HSTRING::from(path.as_path()), None).ok()?;
            item.GetImage(SIZE { cx: 520, cy: 520 }, SIIGBF_RESIZETOFIT)
                .ok()
        }
    });
    let old = STATE.with_borrow_mut(|s| std::mem::replace(&mut s.preview, bitmap));
    // SAFETY: the old bitmap is owned here and no longer selected into any device context.
    unsafe {
        if let Some(old) = old {
            let _ = DeleteObject(old.into());
        }
        let _ = InvalidateRect(Some(window), None, true);
    }
}

fn open_selected() {
    if let Some(path) = selected() {
        // SAFETY: the strings outlive the call. Windows opens the file in its default app.
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(path.as_path()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Windows passes valid arguments, and every GDI object used here is live.
    unsafe {
        match message {
            WM_COMMAND if lparam.0 != 0 => match (wparam.0 >> 16) as u32 {
                LBN_SELCHANGE => show_preview(window),
                LBN_DBLCLK => open_selected(),
                _ => {}
            },
            WM_CTLCOLORLISTBOX => {
                let dc = HDC(wparam.0 as _);
                SetBkColor(dc, BACKGROUND);
                SetTextColor(dc, TEXT);
                return LRESULT(STATE.with_borrow(|s| s.brush).0 as isize);
            }
            WM_SIZE => {
                let list = STATE.with_borrow(|s| s.list);
                let height = (lparam.0 >> 16) as i32 & 0xFFFF;
                let _ = MoveWindow(list, 0, 0, LIST_WIDTH, height, true);
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                if let Some(bitmap) = STATE.with_borrow(|s| s.preview) {
                    let mut info = BITMAP::default();
                    GetObjectW(
                        bitmap.into(),
                        size_of::<BITMAP>() as i32,
                        Some((&raw mut info).cast()),
                    );
                    let memory = CreateCompatibleDC(Some(dc));
                    let previous = SelectObject(memory, bitmap.into());
                    let _ = BitBlt(
                        dc,
                        LIST_WIDTH + 20,
                        20,
                        info.bmWidth,
                        info.bmHeight,
                        Some(memory),
                        0,
                        0,
                        SRCCOPY,
                    );
                    SelectObject(memory, previous);
                    let _ = DeleteDC(memory);
                }
                let _ = EndPaint(window, &paint);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_videos_and_images() {
        let dir = std::env::temp_dir().join(format!("glaze-viewer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["a.mp4", "b.PNG", "c.txt", "d.mp4.part"] {
            fs::write(dir.join(name), "x").unwrap();
        }
        let mut names: Vec<_> = scan(&dir)
            .into_iter()
            .map(|(path, _)| path.file_name().unwrap().to_owned())
            .collect();
        fs::remove_dir_all(&dir).unwrap();
        names.sort();
        assert_eq!(names, ["a.mp4", "b.PNG"]);
    }
}
