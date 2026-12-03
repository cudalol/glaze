//! Global hotkeys, on a thread of their own.
//!
//! Windows' own hotkeys are used where they fit, because they also work over programs that run as
//! administrator. Everything else is read as raw input: mouse buttons, keys without a modifier
//! (which would otherwise be taken away from every program) and what Windows refuses. A combination
//! that another program registered reaches nobody else, not even as raw input. Nothing is hooked or
//! injected.

use crate::outputs::Command;
use anyhow::{Result, anyhow};
use glaze_settings::{Hotkey, Hotkeys};
use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::{
            GetRawInputData, HRAWINPUT,
            KeyboardAndMouse::{
                GetAsyncKeyState, HOT_KEY_MODIFIERS, MAPVK_VK_TO_CHAR, MOD_NOREPEAT,
                MapVirtualKeyW, RegisterHotKey,
            },
            RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIM_TYPEKEYBOARD,
            RIM_TYPEMOUSE, RegisterRawInputDevices,
        },
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
            HWND_MESSAGE, MSG, PostThreadMessageW, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1,
            RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_MIDDLE_BUTTON_DOWN,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_HOTKEY, WM_INPUT, WM_QUIT,
        },
    },
};
use windows::core::w;

const ACTIONS: usize = 3;

/// The same key with Shift, Ctrl or both added. Windows only reports exact combinations, and in
/// games those two are often held down. Combinations of another hotkey are left out.
fn with_held_keys(key: Hotkey, all: &[Hotkey]) -> Vec<u32> {
    let (ctrl, shift) = (2, 4);
    let mut list: Vec<u32> = Vec::new();
    for extra in [shift, ctrl, ctrl | shift] {
        let modifiers = key.modifiers | extra;
        let taken = all.iter().any(|other| {
            *other
                == Hotkey {
                    modifiers,
                    key: key.key,
                }
        });
        if modifiers != key.modifiers && !taken && !list.contains(&modifiers) {
            list.push(modifiers);
        }
    }
    list
}

/// Registers the hotkeys and returns what they trigger, plus a message for each one that doesn't
/// work. The thread runs until the app exits.
pub fn listen(hotkeys: &Hotkeys) -> Result<(Receiver<Command>, Vec<String>)> {
    let (commands, receiver) = channel();
    let listener = Listener::start(hotkeys, commands)?;
    Ok((receiver, listener.problems))
}

/// Registered hotkeys. `rebind` replaces them.
pub struct Listener {
    pub problems: Vec<String>,
    thread: u32,
    commands: Sender<Command>,
}

impl Listener {
    pub fn start(hotkeys: &Hotkeys, commands: Sender<Command>) -> Result<Self> {
        let (problems, thread) = register(hotkeys, commands.clone())?;
        Ok(Self {
            problems,
            thread,
            commands,
        })
    }

    /// Frees all hotkeys, so that the window can read a new combination.
    pub fn pause(&self) {
        // SAFETY: at worst the thread is gone already. Ending it frees its hotkeys.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }

    pub fn rebind(&mut self, hotkeys: &Hotkeys) -> Result<()> {
        self.pause();
        thread::sleep(std::time::Duration::from_millis(60));
        *self = Self::start(hotkeys, self.commands.clone())?;
        Ok(())
    }
}

/// The name people know: what the keyboard layout prints on the key instead of `KeyBA`.
pub fn shown(text: &str) -> String {
    let Ok(hotkey) = Hotkey::parse(text) else {
        return text.into();
    };
    let Some((rest, _)) = text.rsplit_once("Key") else {
        return text.into();
    };
    // SAFETY: no preconditions. The top bit marks dead keys such as the accent.
    let letter = unsafe { MapVirtualKeyW(hotkey.key, MAPVK_VK_TO_CHAR) } & 0xFFFF;
    match char::from_u32(letter).filter(|c| !c.is_control() && *c != ' ') {
        Some(c) => format!("{rest}{c}"),
        None => text.into(),
    }
}

/// Raw input reports the number pad like the arrow block, only without the E0 mark.
pub fn number_pad(key: u32, e0: bool) -> u32 {
    match key {
        _ if e0 => key,
        0x2D => 0x60,
        0x23 => 0x61,
        0x28 => 0x62,
        0x22 => 0x63,
        0x25 => 0x64,
        0x0C => 0x65,
        0x27 => 0x66,
        0x24 => 0x67,
        0x26 => 0x68,
        0x21 => 0x69,
        0x2E => 0x6E,
        _ => key,
    }
}

/// Which key or mouse button a raw input message is about, and whether it went down.
fn raw_key(message: &MSG) -> Option<(u32, bool)> {
    let mut input = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: the buffer is as large as `size` says, and the union is read as its type tells.
    unsafe {
        let handle = HRAWINPUT(message.lParam.0 as *mut _);
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let to = Some((&raw mut input).cast());
        if GetRawInputData(handle, RID_INPUT, to, &mut size, header) == u32::MAX {
            return None;
        }
        if input.header.dwType == RIM_TYPEKEYBOARD.0 {
            let k = input.data.keyboard;
            let flags = u32::from(k.Flags);
            let has = |flag: u32| flags & flag != 0;
            // Pause sends a fake Ctrl first.
            let key = match u32::from(k.VKey) {
                0x11 if has(RI_KEY_E1) => 0x13,
                key => number_pad(key, has(RI_KEY_E0)),
            };
            return (key < 0xFF).then_some((key, !has(RI_KEY_BREAK)));
        }
        if input.header.dwType == RIM_TYPEMOUSE.0 {
            let buttons = u32::from(input.data.mouse.Anonymous.Anonymous.usButtonFlags);
            let pressed = [
                (RI_MOUSE_MIDDLE_BUTTON_DOWN, 4),
                (RI_MOUSE_BUTTON_4_DOWN, 5),
                (RI_MOUSE_BUTTON_5_DOWN, 6),
            ];
            let found = pressed.iter().find(|(flag, _)| buttons & *flag != 0);
            return found.map(|(_, key)| (*key, true));
        }
    }
    None
}

fn held_modifiers() -> u32 {
    // SAFETY: no preconditions.
    let held = |key| unsafe { GetAsyncKeyState(key) } < 0;
    u32::from(held(0x12))
        | u32::from(held(0x11)) << 1
        | u32::from(held(0x10)) << 2
        | u32::from(held(0x5B) || held(0x5C)) << 3
}

/// Receives raw input even while another program is in front.
fn raw_window() -> windows::core::Result<HWND> {
    // SAFETY: the class is one of Windows' own, and the list outlives the call.
    unsafe {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Glaze hotkeys"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?;
        // 2 is the mouse, 6 the keyboard.
        let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: usage,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: window,
        });
        RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32)?;
        Ok(window)
    }
}

/// Keys that Windows may take away from other programs.
fn exclusive(key: Hotkey) -> bool {
    let function = (0x70..=0x87).contains(&key.key);
    let typing = matches!(key.key, 0x30..=0x39 | 0x41..=0x5A);
    function || (typing && key.modifiers & !4 != 0)
}

fn register(hotkeys: &Hotkeys, commands: Sender<Command>) -> Result<(Vec<String>, u32)> {
    let parsed = hotkeys.parse().map_err(anyhow::Error::msg)?;
    let names = [&hotkeys.save_clip, &hotkeys.record, &hotkeys.replay].map(String::clone);
    let actions = [
        Command::SaveClip,
        Command::ToggleRecording,
        Command::ToggleReplay,
    ];
    let (ready, registered) = channel();
    thread::spawn(move || {
        let mut raw: Vec<(usize, u32, Vec<u32>)> = Vec::new();
        let mut problems = Vec::new();
        for (action, (key, name)) in parsed.iter().zip(&names).enumerate() {
            let mut modifiers = with_held_keys(*key, &parsed);
            modifiers.insert(0, key.modifiers);
            let register = |modifiers: u32, id: usize| {
                let modifiers = HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT;
                // SAFETY: no window is passed, so presses are posted to this thread's queue.
                unsafe { RegisterHotKey(None, id as i32, modifiers, key.key) }
            };
            modifiers.retain(|m| {
                let id = action + (*m as usize) * ACTIONS;
                !exclusive(*key) || register(*m, id).is_err()
            });
            if exclusive(*key) && modifiers.first() == Some(&key.modifiers) {
                problems.push(format!(
                    "Another program uses {name}. Choose a different key"
                ));
            }
            if !modifiers.is_empty() {
                tracing::info!(name, ?modifiers, "hotkey read as raw input");
                raw.push((action, key.key, modifiers));
            }
        }
        let window = if raw.is_empty() {
            None
        } else {
            match raw_window() {
                Ok(window) => Some(window),
                Err(e) => {
                    let list: Vec<&str> = raw.iter().map(|r| &*names[r.0]).collect();
                    problems.push(format!("{} doesn't work ({e})", list.join(", ")));
                    None
                }
            }
        };
        // SAFETY: no preconditions.
        let thread = unsafe { GetCurrentThreadId() };
        if ready.send((problems, thread)).is_err() {
            return;
        }
        let mut down = [false; 256];
        let mut message = MSG::default();
        // SAFETY: the pointer is valid; 0 means quit and -1 means error, and both end the loop.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            let mut hit = None;
            if message.message == WM_HOTKEY {
                hit = Some(message.wParam.0 % ACTIONS);
            } else if message.message == WM_INPUT {
                if let Some((key, pressed)) = raw_key(&message) {
                    let mouse = key < 7;
                    let repeat = std::mem::replace(&mut down[key as usize], pressed && !mouse);
                    if pressed && !repeat {
                        let held = held_modifiers();
                        hit = raw
                            .iter()
                            .find(|(_, k, modifiers)| *k == key && modifiers.contains(&held))
                            .map(|r| r.0);
                    }
                }
                // SAFETY: Windows frees the input with this call.
                unsafe { DefWindowProcW(message.hwnd, WM_INPUT, message.wParam, message.lParam) };
            } else {
                // SAFETY: the message came from this thread's queue.
                unsafe { DispatchMessageW(&message) };
            }
            if let Some(action) = hit.and_then(|h| actions.get(h))
                && commands.send(*action).is_err()
            {
                break;
            }
        }
        if let Some(window) = window {
            // SAFETY: created on this thread and destroyed once.
            let _ = unsafe { DestroyWindow(window) };
        }
    });
    registered
        .recv()
        .map_err(|_| anyhow!("the hotkey thread crashed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_keys_never_take_another_hotkey() {
        let key = |text| Hotkey::parse(text).unwrap();
        let all = [key("Alt+F10"), key("Alt+Shift+F10"), key("Alt+F8")];
        assert_eq!(with_held_keys(all[0], &all), [1 | 2, 1 | 2 | 4]);
        assert_eq!(with_held_keys(all[1], &all), [1 | 2 | 4]);
        assert_eq!(with_held_keys(all[2], &all), [1 | 4, 1 | 2, 1 | 2 | 4]);
    }
}
