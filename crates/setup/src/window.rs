//! The installer's window.

use crate::install;
use anyhow::Result;
use glaze_ui::{
    glass::{Align, Area, Glass, Panel},
    kit::{Input, Kit, Memory, Palette},
};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, PoisonError},
    thread,
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
            Gdi::{ScreenToClient, ValidateRect},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForSystem, GetDpiForWindow},
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

const W: f32 = 440.0;
const H: f32 = 420.0;

#[derive(Clone)]
enum Step {
    Ready,
    Busy(f32),
    Done(PathBuf),
    Failed(String),
}

struct Screen {
    step: Arc<Mutex<Step>>,
    desktop: bool,
    memory: Memory,
    close: bool,
}

struct State {
    window: HWND,
    glass: Glass,
    scale: f32,
    input: Input,
    screen: Screen,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn colors() -> Palette {
    let white = |a| [1.0, 1.0, 1.0, a];
    Palette {
        text: white(1.0),
        soft: white(0.88),
        strong: white(0.96),
        on_strong: [0.05, 0.08, 0.14, 1.0],
        track: white(0.24),
        hover: white(0.34),
        line: white(0.18),
        menu: [0.10, 0.30, 0.66, 0.98],
        focus: [1.0, 0.86, 0.36, 1.0],
    }
}

/// The blue of the logo, from light to dark.
fn backdrop(glass: &mut Glass) -> windows::core::Result<()> {
    let (w, h) = (88_u32, 84_u32);
    let mut pixels = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let light = (-((u - 0.2).powi(2) + (v - 0.1).powi(2)) * 5.0).exp() * 40.0;
            let [r, g, b] = [(84.0, 14.0), (150.0, 78.0), (250.0, 210.0)]
                .map(|(top, low): (f32, f32)| (top + (low - top) * v + light).min(255.0) as u8);
            pixels.extend([b, g, r, 255]);
        }
    }
    glass.set_picture(w, h, &pixels)
}

impl Screen {
    fn new() -> Self {
        Self {
            step: Arc::new(Mutex::new(Step::Ready)),
            desktop: true,
            memory: Memory::default(),
            close: false,
        }
    }

    fn step(&self) -> Step {
        self.step
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn busy(&self) -> bool {
        matches!(self.step(), Step::Busy(_))
    }

    fn start(&self) {
        let (step, desktop) = (self.step.clone(), self.desktop);
        let set = move |s| *step.lock().unwrap_or_else(PoisonError::into_inner) = s;
        set(Step::Busy(0.0));
        thread::spawn(move || {
            let end = install::install(desktop, |p| set(Step::Busy(p)));
            set(match end {
                Ok(exe) => Step::Done(exe),
                Err(e) => Step::Failed(format!("{e:#}")),
            });
        });
    }

    fn draw(&mut self, k: &mut Kit) {
        let logo = include_bytes!("../../../assets/glaze-192.bgra");
        let tile = Area::new(W / 2.0 - 48.0, 36.0, 96.0, 96.0);
        k.p.image(1, tile, 22.0, (192, 192), logo);
        let name = Area::new(0.0, 138.0, W, 44.0);
        k.text(name, "Glaze", 30.0, 700, Align::Center);
        let line = Area::new(40.0, 216.0, W - 80.0, 28.0);
        let main = Area::new(48.0, 326.0, W - 96.0, 52.0);
        let corner = Area::new(W - 52.0, 12.0, 40.0, 40.0);
        if !self.busy() && k.icon_button("close", corner, '\u{E8BB}', k.c.text) {
            self.close = true;
        }
        match self.step() {
            Step::Ready => {
                let about = "For your account only, no admin needed.";
                k.text(line, about, 15.0, 400, Align::Center);
                let tick = Area::new(142.0, 271.0, 22.0, 22.0);
                let label = Area::new(174.0, 268.0, 130.0, 28.0);
                k.checkbox("desktop", tick, &mut self.desktop);
                k.text(label, "Desktop shortcut", 15.0, 600, Align::Left);
                if k.click("desktop label", label, 8.0) {
                    self.desktop = !self.desktop;
                }
                if k.main_button("install", main, "Install", "") {
                    self.start();
                }
            }
            Step::Busy(part) => {
                let text = format!("Installing, {:.0}%", part * 100.0);
                k.text(line, &text, 15.0, 600, Align::Center);
                let bar = Area::new(48.0, 274.0, W - 96.0, 10.0);
                let full = Area::new(bar.x, bar.y, (bar.w * part).max(10.0), bar.h);
                k.p.fill(bar, 5.0, k.c.track);
                k.p.fill(full, 5.0, k.c.strong);
            }
            Step::Done(exe) => {
                k.text(line, "Glaze is installed.", 15.0, 600, Align::Center);
                if k.main_button("open", main, "Open Glaze", "") {
                    let _ = Command::new(exe).spawn();
                    self.close = true;
                }
            }
            Step::Failed(reason) => {
                let style = k.style(15.0, 600, Align::Center);
                let place = Area::new(40.0, 214.0, W - 80.0, 100.0);
                k.p.paragraph(place, &reason, style);
                if k.main_button("again", main, "Try again", "") {
                    self.start();
                }
            }
        }
    }
}

fn frame(glass: &mut Glass, screen: &mut Screen, input: Input) -> windows::core::Result<()> {
    let panels = [Panel {
        frost: 0.6,
        smoke: 0.5,
        tint: [0.07, 0.28, 0.70, 0.45],
        ..Panel::new(Area::new(16.0, 196.0, W - 32.0, H - 212.0), 26.0)
    }];
    let mut memory = std::mem::take(&mut screen.memory);
    let done = glass.draw(&panels, |painter| {
        let mut kit = Kit::new(painter, input, &mut memory, colors());
        screen.draw(&mut kit);
        kit.finish(Area::new(0.0, 0.0, W, H));
    });
    screen.memory = memory;
    done
}

/// Draws the window into a file, to look at it: raw BGRA of 440x420.
pub fn picture(to: &Path) -> Result<()> {
    let mut glass = Glass::in_memory((W as u32, H as u32), 1.0)?;
    backdrop(&mut glass)?;
    frame(&mut glass, &mut Screen::new(), Input::default())?;
    Ok(std::fs::write(to, glass.read()?)?)
}

pub fn run() -> Result<()> {
    // SAFETY: standard window setup on one thread; strings and structs outlive their calls.
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(PCWSTR::null())?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: LoadIconW(Some(instance), PCWSTR(std::ptr::without_provenance(1)))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))?,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("GlazeSetup"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let scale = GetDpiForSystem().max(96) as f32 / 96.0;
        let (w, h) = ((W * scale) as i32, (H * scale) as i32);
        let window = CreateWindowExW(
            WS_EX_APPWINDOW,
            class.lpszClassName,
            w!("Install Glaze"),
            WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU,
            (GetSystemMetrics(SM_CXSCREEN) - w) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - h) / 2,
            w,
            h,
            None,
            None,
            Some(instance),
            None,
        )?;
        let corners = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        );
        let mut glass = Glass::for_window(window, (w as u32, h as u32), scale)?;
        backdrop(&mut glass)?;
        STATE.set(Some(State {
            window,
            glass,
            scale,
            input: Input::default(),
            screen: Screen::new(),
        }));
        tick();
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        SetTimer(Some(window), 1, 16, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    STATE.set(None);
    Ok(())
}

fn note(change: impl FnOnce(&mut State)) {
    STATE.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut()
            && let Some(s) = s.as_mut()
        {
            change(s);
        }
    });
}

fn tick() {
    let mut close = None;
    note(|s| {
        let input = std::mem::take(&mut s.input);
        (s.input.at, s.input.down) = (input.at, input.down);
        if frame(&mut s.glass, &mut s.screen, input).is_ok() {
            let _ = s.glass.show();
        }
        close = s.screen.close.then_some(s.window);
    });
    if let Some(window) = close {
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { DestroyWindow(window) };
    }
}

extern "system" fn procedure(window: HWND, message: u32, wide: WPARAM, long: LPARAM) -> LRESULT {
    let (x, y) = (long.0 as i16, (long.0 >> 16) as i16);
    match message {
        WM_NCHITTEST => {
            let mut p = POINT {
                x: x.into(),
                y: y.into(),
            };
            let mut area = RECT::default();
            // SAFETY: the pointers outlive the calls.
            let scale = unsafe {
                let _ = ScreenToClient(window, &mut p);
                let _ = GetClientRect(window, &mut area);
                GetDpiForWindow(window).max(96) as f32 / 96.0
            };
            let close = p.x > area.right - (60.0 * scale) as i32 && p.y < (60.0 * scale) as i32;
            let drag = p.y < (190.0 * scale) as i32 && !close;
            return LRESULT(if drag { HTCAPTION } else { HTCLIENT } as isize);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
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
        WM_KEYDOWN => note(|s| s.input.keys.push(wide.0 as u16)),
        WM_TIMER => tick(),
        WM_PAINT => {
            // SAFETY: the next timer tick draws everything.
            let _ = unsafe { ValidateRect(Some(window), None) };
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => {
            // Half an installation is worse than waiting a few seconds.
            note(|s| s.screen.close |= !s.screen.busy());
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
