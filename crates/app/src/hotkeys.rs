//! Global hotkeys, on a thread of their own.

use crate::outputs::Command;
use anyhow::{Result, anyhow};
use glaze_settings::{Hotkey, Hotkeys};
use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};
use windows::Win32::UI::{
    Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey},
    WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY},
};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT},
};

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

/// Registers the hotkeys and returns what they trigger, plus a message for each one that another
/// program already uses. The thread runs until the app exits.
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

    pub fn rebind(&mut self, hotkeys: &Hotkeys) -> Result<()> {
        // SAFETY: at worst the thread is gone already. Ending it frees its hotkeys.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        thread::sleep(std::time::Duration::from_millis(60));
        *self = Self::start(hotkeys, self.commands.clone())?;
        Ok(())
    }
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
        let mut problems = Vec::new();
        for (action, (key, name)) in parsed.iter().zip(&names).enumerate() {
            let register = |modifiers: u32, id: usize| {
                let modifiers = HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT;
                // SAFETY: no window is passed, so presses are posted to this thread's queue.
                unsafe { RegisterHotKey(None, id as i32, modifiers, key.key) }
            };
            if let Err(e) = register(key.modifiers, action) {
                problems.push(format!(
                    "{name} doesn't work, another program probably uses it ({})",
                    e.message()
                ));
                continue;
            }
            for (n, modifiers) in with_held_keys(*key, &parsed).into_iter().enumerate() {
                // Taken by another program: then only the plain combination works.
                if let Err(e) = register(modifiers, action + (n + 1) * ACTIONS) {
                    tracing::info!(name, modifiers, "not usable with held keys: {e}");
                }
            }
        }
        // SAFETY: no preconditions.
        let thread = unsafe { GetCurrentThreadId() };
        if ready.send((problems, thread)).is_err() {
            return;
        }
        let mut message = MSG::default();
        // SAFETY: the pointer is valid; 0 means quit and -1 means error, and both end the loop.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if message.message == WM_HOTKEY
                && let Some(action) = actions.get(message.wParam.0 % ACTIONS)
                && commands.send(*action).is_err()
            {
                return;
            }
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
