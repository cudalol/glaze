//! The window, the tray icon, and carrying out what the screens ask for.

use crate::{
    engine::{self, Engine},
    hotkeys,
    jobs::{Kind, Queue, free_name},
    outputs::Command,
    preview::{self, Preview},
    screens::{Page, Ui, Wish, backdrop, palette},
    sources, system, toast,
};
use anyhow::{Context, Result};
use glaze_capture::Source;
use glaze_settings::{AfterClip, Settings, Theme};
use glaze_ui::{
    glass::Glass,
    kit::{Input, Kit},
};
use std::{
    cell::RefCell,
    path::PathBuf,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::{
                GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
                MonitorFromWindow, ScreenToClient, ValidateRect,
            },
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::*},
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_LWIN, VK_MENU, VK_SHIFT,
            },
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

const TRAY: u32 = WM_APP + 1;
/// Sent by a second start of Glaze.
const SHOW: u32 = WM_APP + 2;
const CLASS: PCWSTR = w!("GlazeWindow");

struct State {
    window: HWND,
    glass: Glass,
    ui: Ui,
    engine: Engine,
    input: Input,
    saved: Settings,
    /// When changed settings are written; waits for sliders to come to rest.
    save_at: Option<Instant>,
    picture: Option<Theme>,
    /// The monitor the live preview shows, and whether this window is kept out of captures for it.
    watching: Option<HMONITOR>,
    hidden: bool,
    tracking: Option<(u32, Instant)>,
    visible: bool,
    /// The last input; the window draws at full speed for a moment after it.
    touched: Instant,
    pace: u32,
    scale: f32,
    size: (u32, u32),
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub fn run(settings: Settings, path: PathBuf, hidden: bool) -> Result<()> {
    // A second instance is only for tests.
    if std::env::var_os("GLAZE_SECOND").is_none()
        // SAFETY: the class name is a static string.
        && let Ok(other) = unsafe { FindWindowW(CLASS, PCWSTR::null()) }
    {
        // SAFETY: posting to a window of another process is always allowed.
        let _ = unsafe { PostMessageW(Some(other), SHOW, WPARAM(0), LPARAM(0)) };
        return Ok(());
    }
    system::start_com();
    if settings.clip.toast {
        toast::start();
    }
    let engine = Engine::start(&settings)?;
    // SAFETY: standard window setup on one thread; strings and structs outlive their calls.
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(PCWSTR::null())?.0);
        let icon = LoadIconW(Some(instance), PCWSTR(std::ptr::without_provenance(1)))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Glaze"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            None,
            None,
            Some(instance),
            None,
        )?;
        let scale = GetDpiForWindow(window) as f32 / 96.0;
        let (w, h) = ((1280.0 * scale) as i32, (800.0 * scale) as i32);
        SetWindowPos(
            window,
            None,
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED,
        )?;
        let dark = windows::core::BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            4,
        );
        let size = client(window);
        let mut ui = Ui::new(settings.clone(), Queue::start());
        ui.hotkey_problems.clone_from(&engine.hotkeys.problems);
        let state = State {
            glass: Glass::for_window(window, size, scale).context("start the glass renderer")?,
            window,
            ui,
            engine,
            input: Input::default(),
            saved: settings,
            save_at: None,
            picture: None,
            watching: None,
            hidden: false,
            tracking: None,
            visible: !hidden,
            touched: Instant::now(),
            pace: 33,
            scale,
            size,
        };
        STATE.set(Some(state));
        tray(window, icon, true);
        if !hidden {
            let _ = ShowWindow(window, SW_SHOW);
        }
        SetTimer(Some(window), 1, 33, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        tray(window, icon, false);
    }
    // Finishes running files.
    if let Some(mut state) = STATE.take() {
        if let Err(e) = state.ui.settings.save(&path) {
            tracing::error!("settings not saved: {e}");
        }
        state.ui.stop_meters();
        state.ui.preview = None;
        drop(state);
    }
    Ok(())
}

fn client(window: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    // SAFETY: the rectangle outlives the call.
    let _ = unsafe { GetClientRect(window, &mut r) };
    (r.right.max(1) as u32, r.bottom.max(1) as u32)
}

fn tray(window: HWND, icon: HICON, add: bool) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: TRAY,
        hIcon: icon,
        ..Default::default()
    };
    for (to, from) in data.szTip.iter_mut().zip("Glaze".encode_utf16()) {
        *to = from;
    }
    // SAFETY: the data outlives the call.
    let _ = unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &data) };
}

fn menu(window: HWND) {
    // SAFETY: the menu is destroyed after it closed.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (id, text) in [
            (1, w!("Open Glaze")),
            (2, w!("Save clip")),
            (3, w!("Start or stop recording")),
            (4, w!("Replay buffer on or off")),
            (5, w!("Quit")),
        ] {
            let _ = AppendMenuW(menu, MF_STRING, id, text);
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            at.x,
            at.y,
            None,
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        let send = |command| {
            STATE.with_borrow(|s| {
                if let Some(s) = s {
                    s.engine.send(command);
                }
            });
        };
        match chosen.0 {
            1 => show(window),
            2 => send(Command::SaveClip),
            3 => send(Command::ToggleRecording),
            4 => send(Command::ToggleReplay),
            5 => {
                let _ = DestroyWindow(window);
            }
            _ => {}
        }
    }
}

fn show(window: HWND) {
    STATE.with_borrow_mut(|s| {
        if let Some(s) = s {
            s.visible = true;
        }
    });
    // SAFETY: the window belongs to this thread.
    unsafe {
        let minimised = IsIconic(window).as_bool();
        let _ = ShowWindow(window, if minimised { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(window);
    }
}

impl State {
    fn frame(&mut self) -> Result<()> {
        // SAFETY: the window belongs to this thread.
        let minimised = unsafe { IsIconic(self.window) }.as_bool();
        self.follow_game();
        self.after_saving();
        if !self.visible || minimised {
            // Nothing is drawn and nothing captured while nobody looks.
            self.ui.preview = None;
            self.hide(false);
            self.ui.stop_meters();
            self.save();
            self.pace(500);
            return Ok(());
        }
        let size = client(self.window);
        // SAFETY: as above.
        let scale = unsafe { GetDpiForWindow(self.window) }.max(96) as f32 / 96.0;
        if size != self.size || scale != self.scale {
            self.glass.resize(size, scale)?;
            (self.size, self.scale, self.picture) = (size, scale, None);
        }
        self.backdrop()?;
        let (w, h) = (size.0 as f32 / scale, size.1 as f32 / scale);
        let panels = self.ui.panels(w, h);
        let input = std::mem::take(&mut self.input);
        (self.input.at, self.input.down) = (input.at, input.down);
        let colors = palette(self.ui.settings.app.theme);
        let mut memory = std::mem::take(&mut self.ui.memory);
        let ui = &mut self.ui;
        self.glass.draw(&panels, |painter| {
            let mut kit = Kit::new(painter, input, &mut memory, colors);
            ui.draw(&mut kit, w, h);
        })?;
        self.ui.memory = memory;
        if self.ui.page != Page::Capture {
            self.ui.stop_meters();
        }
        self.glass.show()?;
        self.changes();
        self.save();
        let busy = self.touched.elapsed() < Duration::from_secs(1) || self.ui.memory.busy();
        self.pace(if busy {
            10
        } else if self.ui.page == Page::Capture {
            1000 / self.saved.app.preview_fps.max(10)
        } else {
            250
        });
        Ok(())
    }

    fn pace(&mut self, milliseconds: u32) {
        if self.pace != milliseconds {
            self.pace = milliseconds;
            // SAFETY: the window belongs to this thread; this replaces timer 1.
            unsafe { SetTimer(Some(self.window), 1, milliseconds, None) };
        }
    }

    /// Keeps the window out of every capture, or lets it back in.
    fn hide(&mut self, on: bool) {
        if self.hidden != on {
            let how = if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
            // SAFETY: the window belongs to this thread.
            let done = unsafe { SetWindowDisplayAffinity(self.window, how) };
            self.hidden = on && done.is_ok();
        }
    }

    /// The live picture on the Capture screen, the theme's colours everywhere else.
    fn backdrop(&mut self) -> Result<()> {
        let app = self.ui.settings.app.clone();
        // SAFETY: the window belongs to this thread.
        let here = unsafe { MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST) };
        let mirror = |state: &Self| state.watching == Some(here) && !state.hidden;
        if self.ui.page != Page::Capture || !app.live_preview {
            self.ui.preview = None;
            self.watching = None;
        } else if self.watching.is_some() && self.hidden != app.hide_in_preview {
            // The setting changed, or the window was minimised.
            self.hide(app.hide_in_preview);
        } else if !mirror(self)
            && self.ui.preview.as_ref().is_none_or(Preview::ended)
            && let Ok(source) = sources::resolve(&self.ui.settings.source)
        {
            self.watching = match &source {
                Source::Monitor(m) => Some(m.handle()),
                Source::Window(_) => None,
            };
            self.hide(self.watching.is_some() && app.hide_in_preview);
            self.ui.preview = Some(Preview::start(source, app.preview_fps));
        }
        if self.watching.is_none() {
            self.hide(false);
        }
        // Better no preview than one that films itself over and over.
        if mirror(self) {
            self.ui.preview = None;
        }
        if let Some(pixels) = self.ui.preview.as_ref().and_then(Preview::take) {
            self.glass
                .set_picture(preview::WIDTH, preview::HEIGHT, &pixels)?;
            self.picture = None;
        } else if self.ui.preview.is_none() && self.picture != Some(app.theme) {
            let (w, h, pixels) = backdrop(app.theme);
            self.glass.set_picture(w, h, &pixels)?;
            self.picture = Some(app.theme);
        }
        Ok(())
    }

    /// Carries out changed settings and wishes.
    fn changes(&mut self) {
        let new = self.ui.settings.clone();
        if new != self.saved {
            if let Err(e) = new.validate() {
                engine::say(e, true);
                self.ui.settings = self.saved.clone();
            } else {
                let old = &self.saved;
                let mut clip = new.clip.clone();
                (clip.enabled, clip.toast) = (old.clip.enabled, old.clip.toast);
                let restart = new.source != old.source
                    || new.recording != old.recording
                    || new.audio != old.audio
                    || clip != old.clip
                    || new.sounds != old.sounds;
                if new.source != old.source || new.app.preview_fps != old.app.preview_fps {
                    self.ui.preview = None;
                    self.watching = None;
                }
                if new.hotkeys != old.hotkeys {
                    match self.engine.hotkeys.rebind(&new.hotkeys) {
                        Ok(()) => self
                            .ui
                            .hotkey_problems
                            .clone_from(&self.engine.hotkeys.problems),
                        Err(e) => engine::say(format!("{e:#}"), true),
                    }
                }
                if new.app.autostart != old.app.autostart
                    && let Err(e) = system::autostart(new.app.autostart)
                {
                    engine::say(format!("{e:#}"), true);
                }
                if new.app.keep_on_top != old.app.keep_on_top {
                    let place = if new.app.keep_on_top {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    };
                    // SAFETY: the window belongs to this thread.
                    let _ = unsafe {
                        SetWindowPos(
                            self.window,
                            Some(place),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE,
                        )
                    };
                }
                if new.clip.toast {
                    toast::start();
                }
                toast::enable(new.clip.toast);
                let late = self.save_at.is_some_and(|_| restart);
                self.engine.apply(&new, false);
                // A slider being dragged must not restart the recorder for every step.
                self.save_at = Some(Instant::now() + Duration::from_millis(700));
                RESTART.set(RESTART.get() || restart || late);
                self.saved = new;
            }
        }
        for wish in std::mem::take(&mut self.ui.wishes) {
            match wish {
                Wish::Send(command) => self.engine.send(command),
                Wish::Close => post(self.window, WM_CLOSE),
                // SAFETY: the window belongs to this thread.
                Wish::Minimize => drop(unsafe { ShowWindow(self.window, SW_MINIMIZE) }),
                Wish::Maximize => {
                    // SAFETY: as above.
                    unsafe {
                        let zoomed = IsZoomed(self.window).as_bool();
                        let _ =
                            ShowWindow(self.window, if zoomed { SW_RESTORE } else { SW_MAXIMIZE });
                    }
                }
                Wish::PickFolder => post(self.window, WM_APP + 3),
                Wish::ImportBlur => post(self.window, WM_APP + 4),
            }
        }
    }

    fn save(&mut self) {
        if self.save_at.is_some_and(|t| Instant::now() >= t) && !self.input.down {
            self.save_at = None;
            let path = glaze_settings::data_dir().join("settings.toml");
            if let Err(e) = self.saved.save(&path) {
                engine::say(format!("Settings aren't saved: {e}"), true);
            }
            if RESTART.replace(false) {
                let running = {
                    let s = engine::status();
                    s.replay || s.recording.is_some()
                };
                if running {
                    self.engine.apply(&self.saved, true);
                }
            }
        }
    }

    /// Queues what is wanted after a clip, and keeps the folder within its limit.
    fn after_saving(&mut self) {
        let saved = std::mem::take(&mut engine::status().saved);
        for (path, clip) in saved {
            match self.saved.blur.after_clip {
                AfterClip::Blur if clip => self.ui.queue_blur(&path),
                AfterClip::Tiktok if clip => {
                    let e = &self.saved.export;
                    let kind = Kind::Tiktok {
                        blur: Some(self.ui.blur.clone()),
                        step: e.bitrate_step,
                        patch: e.tiktok_patch,
                    };
                    self.ui
                        .queue
                        .add(&path, free_name(&path, &e.suffix, "mp4"), kind);
                }
                _ => {}
            }
            let files = system::videos(&self.saved.recording.resolved_output_dir());
            let limit = u64::from(self.saved.storage.limit_gb) * 1_000_000_000;
            for old in system::over_limit(&files, limit) {
                match system::recycle(&old) {
                    Ok(()) => engine::say(
                        format!(
                            "Storage limit: {} went to the Recycle Bin",
                            old.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        false,
                    ),
                    Err(e) => engine::say(format!("{e:#}"), true),
                }
            }
        }
    }

    /// Remembers a fullscreen program and opens the window when it ends.
    fn follow_game(&mut self) {
        if !self.saved.app.focus_after_game {
            self.tracking = None;
            return;
        }
        if self
            .tracking
            .is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        // SAFETY: plain queries; the handle is closed once.
        unsafe {
            if let Some((id, _)) = self.tracking
                && id != 0
            {
                let ended = match OpenProcess(PROCESS_SYNCHRONIZE, false, id) {
                    Ok(handle) => {
                        let ended = WaitForSingleObject(handle, 0).0 == 0;
                        let _ = CloseHandle(handle);
                        ended
                    }
                    Err(_) => true,
                };
                if ended {
                    self.tracking = None;
                    post(self.window, SHOW);
                    return;
                }
                self.tracking = Some((id, Instant::now()));
                return;
            }
            let front = GetForegroundWindow();
            let (mut r, mut process) = (RECT::default(), 0);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mut class = [0; 64];
            let length = GetClassNameW(front, &mut class) as usize;
            let class = String::from_utf16_lossy(&class[..length]);
            let full = GetWindowRect(front, &mut r).is_ok()
                && GetMonitorInfoW(
                    MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST),
                    &mut info,
                )
                .as_bool()
                && r == info.rcMonitor
                && front != self.window
                && !["Progman", "WorkerW", "Shell_TrayWnd"].contains(&&*class);
            if full {
                GetWindowThreadProcessId(front, Some(&mut process));
            }
            self.tracking = Some((process, Instant::now()));
        }
    }
}

thread_local! {
    static RESTART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn post(window: HWND, message: u32) {
    // SAFETY: posting is always allowed.
    let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
}

/// Changes the input, if the state isn't in use.
fn note(change: impl FnOnce(&mut State)) {
    STATE.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut()
            && let Some(s) = s.as_mut()
        {
            change(s);
        }
    });
}

extern "system" fn procedure(window: HWND, message: u32, wide: WPARAM, long: LPARAM) -> LRESULT {
    if matches!(message, WM_MOUSEFIRST..=WM_MOUSELAST | WM_KEYFIRST..=WM_KEYLAST | WM_SIZE | SHOW) {
        note(|s| {
            s.touched = Instant::now();
            s.pace(10);
        });
    }
    let place = || (long.0 as i16, (long.0 >> 16) as i16);
    match message {
        // The whole window is ours; Windows still resizes, snaps and rounds it.
        WM_NCCALCSIZE if wide.0 != 0 => {
            // SAFETY: Windows passes this structure, and the window belongs to this thread.
            unsafe {
                if IsZoomed(window).as_bool() {
                    let area = &mut *(long.0 as *mut NCCALCSIZE_PARAMS);
                    let border =
                        GetSystemMetrics(SM_CXSIZEFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
                    let r = &mut area.rgrc[0];
                    (r.left, r.top) = (r.left + border, r.top + border);
                    (r.right, r.bottom) = (r.right - border, r.bottom - border);
                }
            }
            return LRESULT(0);
        }
        WM_NCHITTEST => {
            let (x, y) = place();
            let mut p = POINT {
                x: x.into(),
                y: y.into(),
            };
            // SAFETY: the point outlives the call.
            let _ = unsafe { ScreenToClient(window, &mut p) };
            let (w, h) = client(window);
            let (w, h) = (w as i32, h as i32);
            // SAFETY: as above.
            let scale = unsafe { GetDpiForWindow(window) }.max(96) as f32 / 96.0;
            let edge = (7.0 * scale) as i32;
            let part = (p.x < edge, p.x >= w - edge, p.y < edge, p.y >= h - edge);
            let hit = match part {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, true, ..) => HTRIGHT,
                (_, _, true, _) => HTTOP,
                (_, _, _, true) => HTBOTTOM,
                _ => {
                    let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
                    let wide = w as f32 / scale;
                    let nav = (x - wide / 2.0).abs() < 252.0;
                    if y < 72.0 && !nav && x < wide - 146.0 {
                        HTCAPTION
                    } else {
                        HTCLIENT
                    }
                }
            };
            return LRESULT(hit as isize);
        }
        WM_GETMINMAXINFO => {
            // SAFETY: Windows passes this structure.
            unsafe {
                let scale = GetDpiForWindow(window).max(96) as f32 / 96.0;
                let info = &mut *(long.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: (1100.0 * scale) as i32,
                    y: (720.0 * scale) as i32,
                };
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = place();
            note(|s| {
                s.input.at = (f32::from(x) / s.scale, f32::from(y) / s.scale);
                if message == WM_LBUTTONDOWN {
                    (s.input.down, s.input.pressed) = (true, true);
                } else if message == WM_LBUTTONUP {
                    (s.input.down, s.input.released) = (false, true);
                }
            });
            // SAFETY: the window belongs to this thread.
            unsafe {
                if message == WM_LBUTTONDOWN {
                    SetCapture(window);
                } else if message == WM_LBUTTONUP {
                    let _ = ReleaseCapture();
                }
            }
        }
        WM_MOUSEWHEEL => note(|s| s.input.wheel += f32::from((wide.0 >> 16) as i16) / 120.0),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            // SAFETY: no preconditions.
            let held = |k: u16| unsafe { GetKeyState(i32::from(k)) } < 0;
            let (shift, ctrl, alt, win) = (
                held(VK_SHIFT.0),
                held(VK_CONTROL.0),
                held(VK_MENU.0),
                held(VK_LWIN.0),
            );
            note(|s| {
                s.input.keys.push(wide.0 as u16);
                (s.input.shift, s.input.ctrl, s.input.alt, s.input.win) = (shift, ctrl, alt, win);
            });
            // Alt+F4 stays what it is.
            if message == WM_KEYDOWN || wide.0 != 0x73 {
                return LRESULT(0);
            }
        }
        WM_CHAR => note(|s| s.input.typed.extend(char::from_u32(wide.0 as u32))),
        WM_TIMER => note(|s| {
            if let Err(e) = s.frame() {
                tracing::error!("window: {e:#}");
                // The graphics device may have been reset; a new renderer starts over.
                if let Ok(glass) = Glass::for_window(s.window, client(s.window), s.scale) {
                    (s.glass, s.picture) = (glass, None);
                }
            }
        }),
        WM_PAINT => {
            // SAFETY: the next timer tick draws everything.
            let _ = unsafe { ValidateRect(Some(window), None) };
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_APP_PICK_FOLDER => {
            if let Some(folder) = system::pick(window, true) {
                note(|s| s.ui.settings.recording.output_dir = folder);
            }
        }
        WM_APP_IMPORT => {
            if let Some(file) = system::pick(window, false) {
                note(|s| s.ui.import(&file));
            }
        }
        TRAY => match long.0 as u32 & 0xFFFF {
            WM_LBUTTONUP => show(window),
            WM_RBUTTONUP => menu(window),
            _ => {}
        },
        SHOW => show(window),
        WM_CLOSE => {
            let quit = STATE.with_borrow(|s| {
                s.as_ref()
                    .is_none_or(|s| s.saved.app.quit_on_close && !s.ui.queue.active())
            });
            // SAFETY: the window belongs to this thread.
            unsafe {
                if quit {
                    let _ = DestroyWindow(window);
                } else {
                    let _ = ShowWindow(window, SW_HIDE);
                }
            }
            note(|s| s.visible = false);
            return LRESULT(0);
        }
        WM_DESTROY => {
            // SAFETY: no preconditions.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: forwards the arguments Windows passed.
    unsafe { DefWindowProcW(window, message, wide, long) }
}

const WM_APP_PICK_FOLDER: u32 = WM_APP + 3;
const WM_APP_IMPORT: u32 = WM_APP + 4;

/// Draws a screen into a file, to check it without opening a window: raw BGRA of 1280x800.
pub fn picture(page: &str, theme: &str, section: usize, to: &std::path::Path) -> Result<()> {
    system::start_com();
    let mut settings = Settings::default();
    if let Ok(folder) = std::env::var("GLAZE_PICTURE_FOLDER") {
        settings.recording.output_dir = folder.into();
    }
    settings.app.see_through = !theme.ends_with("-solid");
    settings.app.theme = match theme.trim_end_matches("-solid") {
        "light" => Theme::Light,
        "dark" => Theme::Dark,
        _ => Theme::Glaze,
    };
    let colors = palette(settings.app.theme);
    let mut glass = Glass::in_memory((1280, 800), 1.0)?;
    let (w, h, pixels) = backdrop(settings.app.theme);
    glass.set_picture(w, h, &pixels)?;
    let mut ui = Ui::new(settings, Queue::start());
    ui.section = section;
    // A raw BGRA picture that stands in for the live preview.
    if let Some(file) = std::env::var_os("GLAZE_PICTURE_BACK") {
        glass.set_picture(preview::WIDTH, preview::HEIGHT, &std::fs::read(file)?)?;
        ui.preview = Some(preview::Preview::still());
    }
    for (p, name) in crate::screens::PAGES {
        if name.eq_ignore_ascii_case(page) {
            ui.page = p;
        }
    }
    // The second frame knows how long scrolling areas are.
    for _ in 0..2 {
        // Thumbnails arrive from another thread.
        std::thread::sleep(std::time::Duration::from_millis(900));
        let panels = ui.panels(1280.0, 800.0);
        let mut memory = std::mem::take(&mut ui.memory);
        let screen = &mut ui;
        glass.draw(&panels, |painter| {
            let mut kit = Kit::new(painter, Input::default(), &mut memory, colors);
            screen.draw(&mut kit, 1280.0, 800.0);
        })?;
        ui.memory = memory;
    }
    std::fs::write(to, glass.read()?)?;
    let _ = hotkeys::listen;
    Ok(())
}
