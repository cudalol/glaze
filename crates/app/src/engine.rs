//! Keeps the recorder running behind the window and tells the window what is going on.

use crate::{
    hotkeys, names,
    outputs::{Command, Start},
    recorder::{self, Stats},
    sources,
};
use anyhow::Result;
use glaze_settings::Settings;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Message {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

/// What the window shows. Written by the recorder, read by the window.
#[derive(Default)]
pub struct Status {
    pub replay: bool,
    pub recording: Option<(PathBuf, Instant)>,
    pub starting: bool,
    /// Bytes of each second in the replay buffer, oldest first.
    pub seconds: Vec<u32>,
    pub delivered: u64,
    pub dropped: u64,
    pub duplicated: u64,
    pub encoder: String,
    pub source: String,
    pub messages: VecDeque<Message>,
    /// Finished files, which the window hands to the blur queue if that is wanted.
    pub saved: Vec<(PathBuf, bool)>,
    /// Goes up whenever a file was saved, so the library reloads.
    pub files: u64,
}

static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();

pub fn status() -> MutexGuard<'static, Status> {
    STATUS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub fn say(text: impl Into<String>, error: bool) {
    let mut status = status();
    status.messages.push_back(Message {
        text: text.into(),
        error,
        at: Instant::now(),
    });
    while status.messages.len() > 20 {
        status.messages.pop_front();
    }
}

pub fn file_saved(path: PathBuf, clip: bool) {
    let mut status = status();
    status.files += 1;
    status.saved.push((path, clip));
}

pub struct Engine {
    commands: Sender<Command>,
    settings: Arc<Mutex<Settings>>,
    quit: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    pub hotkeys: hotkeys::Listener,
}

impl Engine {
    pub fn start(settings: &Settings) -> Result<Self> {
        let (commands, received) = channel();
        let hotkeys = hotkeys::Listener::start(&settings.hotkeys, commands.clone())?;
        let shared = Arc::new(Mutex::new(settings.clone()));
        let quit = Arc::new(AtomicBool::new(false));
        let (for_thread, stop) = (shared.clone(), quit.clone());
        let thread = thread::Builder::new()
            .name("engine".into())
            .spawn(move || run(&for_thread, &received, &stop))?;
        Ok(Self {
            commands,
            settings: shared,
            quit,
            thread: Some(thread),
            hotkeys,
        })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Takes over new settings. A running replay buffer starts again with them; a running
    /// recording keeps the old ones until it ends.
    pub fn apply(&self, settings: &Settings, restart: bool) {
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner) = settings.clone();
        if restart {
            self.send(Command::Reload);
        }
    }
}

impl Drop for Engine {
    /// Finishes running files.
    fn drop(&mut self) {
        self.quit.store(true, Relaxed);
        self.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Mutex<Settings>, commands: &Receiver<Command>, quit: &AtomicBool) {
    let current = || {
        shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    };
    let mut replay = current().clip.enabled;
    let mut record = false;
    while !quit.load(Relaxed) {
        if !replay && !record {
            match commands.recv_timeout(Duration::from_millis(300)) {
                Ok(Command::ToggleReplay) => replay = true,
                Ok(Command::ToggleRecording) => record = true,
                Ok(Command::SaveClip) => crate::outputs::no_clip(&current()),
                _ => {}
            }
            continue;
        }
        let settings = current();
        status().starting = true;
        let session = (|| -> Result<(bool, bool)> {
            let source = sources::resolve(&settings.source)?;
            let config = crate::encoder_config(&settings, &source)?;
            let start = Start {
                replay,
                record: if record {
                    Some(names::new_recording(&settings)?)
                } else {
                    None
                },
            };
            status().source = source.label();
            let (stats, done) = (Stats::default(), AtomicBool::new(false));
            thread::scope(|scope| {
                scope.spawn(|| watch(&stats, &done, quit));
                recorder::run(
                    &source,
                    &config,
                    &settings,
                    start,
                    Some(commands),
                    &stats,
                    &done,
                )
            })?;
            let s = status();
            Ok((s.replay, s.recording.is_some()))
        })();
        let reload = std::mem::take(&mut *RELOAD.lock().unwrap_or_else(PoisonError::into_inner));
        {
            let mut s = status();
            (s.starting, s.recording) = (false, None);
            s.seconds.clear();
            (s.delivered, s.encoder) = (0, String::new());
            if !reload {
                s.replay = false;
            }
        }
        match session {
            Ok(_) => (replay, record) = (reload, false),
            Err(e) => {
                tracing::error!("{e:#}");
                say(format!("{e:#}"), true);
                crate::toast::show_error("recording stopped", format!("{e:#}"));
                (replay, record) = (false, false);
                status().replay = false;
            }
        }
    }
}

/// Set by the recorder when it ended only to start again with new settings.
pub static RELOAD: Mutex<bool> = Mutex::new(false);

fn watch(stats: &Stats, done: &AtomicBool, quit: &AtomicBool) {
    let (mut last, mut next) = (0, Instant::now() + Duration::from_secs(1));
    while !done.load(Relaxed) {
        thread::sleep(Duration::from_millis(50));
        if quit.load(Relaxed) {
            done.store(true, Relaxed);
        }
        let new = stats.new.load(Relaxed);
        if new > 0 {
            status().starting = false;
        }
        if Instant::now() >= next {
            next += Duration::from_secs(1);
            let mut s = status();
            s.delivered = new - last;
            s.dropped = stats.dropped();
            s.duplicated = stats.repeated.load(Relaxed);
            last = new;
        }
    }
}
