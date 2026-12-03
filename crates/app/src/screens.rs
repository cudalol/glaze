//! What the window shows. Everything here only draws and changes `Ui`; the window carries it out.

use crate::{
    engine, hotkeys,
    jobs::{Kind, Queue, State, free_name},
    outputs::Command,
    sources, system,
};
use glaze_audio::{Capture, Input as Sound, Kind as SoundKind};
use glaze_blur::Config;
use glaze_settings::{
    AfterClip, AudioKind, AudioSource, Codec, Encoder, Format, Hotkey, Method, RateControl,
    Settings, Theme,
};
use glaze_ui::{
    glass::{Align, Area, Panel},
    kit::{Kit, Memory, Palette, RED},
};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Clips,
    Recorder,
    Blur,
    Export,
    Settings,
}

pub const PAGES: [(Page, &str, char); 5] = [
    (Page::Clips, "Clips", '\u{E8B2}'),
    (Page::Recorder, "Recorder", '\u{E7C8}'),
    (Page::Blur, "Blur", '\u{E7AD}'),
    (Page::Export, "Export", '\u{E898}'),
    (Page::Settings, "Settings", '\u{E713}'),
];

pub const SECTIONS: [(&str, char); 12] = [
    ("General", '\u{E713}'),
    ("Appearance", '\u{E790}'),
    ("Video", '\u{E714}'),
    ("Source", '\u{E7F4}'),
    ("Clips", '\u{E8C6}'),
    ("Audio", '\u{E767}'),
    ("Microphone", '\u{E720}'),
    ("Sounds", '\u{EA8F}'),
    ("Hotkeys", '\u{E765}'),
    ("Storage", '\u{E8B7}'),
    ("Blur and export", '\u{E7AD}'),
    ("About", '\u{E946}'),
];

/// What the window has to do after a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    Send(Command),
    Close,
    Minimize,
    Maximize,
    PickFolder,
    ImportBlur,
}

type Pictures = Arc<Mutex<HashMap<PathBuf, Option<system::Thumbnail>>>>;

#[derive(Default)]
pub struct MicTest {
    pub levels: Arc<Mutex<Vec<f32>>>,
    running: Arc<Mutex<&'static str>>,
}

pub struct Ui {
    pub settings: Settings,
    pub page: Page,
    pub section: usize,
    pub memory: Memory,
    pub queue: Queue,
    search: String,
    game: String,
    pub wishes: Vec<Wish>,
    pub blur: Config,
    pub presets: Vec<String>,
    pub hotkey_problems: Vec<String>,
    files: Vec<system::File>,
    files_seen: Option<u64>,
    chosen: Option<PathBuf>,
    name: String,
    cut: (u32, u32),
    cut_exact: bool,
    length: Arc<Mutex<(PathBuf, f64)>>,
    pictures: Pictures,
    targets: Vec<(String, sources::Choice)>,
    playing: Vec<String>,
    inputs: Vec<String>,
    refreshed: Option<Instant>,
    meters: Option<(Vec<AudioSource>, Capture)>,
    levels: Vec<f32>,
    mic: MicTest,
    heights: HashMap<&'static str, f32>,
    preset_name: String,
}

pub fn preset_folder() -> PathBuf {
    glaze_settings::data_dir().join("presets")
}

pub fn palette(theme: Theme) -> Palette {
    let white = |a| [1.0, 1.0, 1.0, a];
    let ink = |a| [0.07, 0.10, 0.16, a];
    match theme {
        Theme::Light => Palette {
            text: ink(1.0),
            soft: ink(0.72),
            strong: [0.12, 0.45, 0.95, 1.0],
            on_strong: white(1.0),
            track: ink(0.12),
            hover: ink(0.20),
            line: ink(0.12),
            menu: [0.97, 0.98, 1.0, 0.98],
            focus: [0.12, 0.45, 0.95, 1.0],
        },
        Theme::Dark | Theme::Glaze => Palette {
            text: white(1.0),
            soft: white(0.86),
            strong: white(0.96),
            on_strong: [0.05, 0.08, 0.14, 1.0],
            track: white(0.22),
            hover: white(0.32),
            line: white(0.18),
            menu: if theme == Theme::Dark {
                [0.10, 0.11, 0.13, 0.98]
            } else {
                [0.10, 0.30, 0.66, 0.98]
            },
            focus: [1.0, 0.86, 0.36, 1.0],
        },
    }
}

/// The picture behind the glass where no video is shown: BGRA of 320x200.
pub fn backdrop(theme: Theme) -> (u32, u32, Vec<u8>) {
    let (w, h) = (320_u32, 200_u32);
    let (top, bottom, drops): ([f32; 3], [f32; 3], [[f32; 3]; 3]) = match theme {
        // Taken from the logo.
        Theme::Glaze => (
            [142.0, 194.0, 254.0],
            [28.0, 122.0, 255.0],
            [
                [214.0, 234.0, 255.0],
                [24.0, 96.0, 214.0],
                [170.0, 214.0, 255.0],
            ],
        ),
        Theme::Light => (
            [240.0, 246.0, 255.0],
            [206.0, 224.0, 248.0],
            [[255.0; 3], [160.0, 200.0, 250.0], [226.0, 214.0, 250.0]],
        ),
        Theme::Dark => (
            [16.0, 18.0, 24.0],
            [6.0, 7.0, 10.0],
            [[26.0, 58.0, 116.0], [40.0, 30.0, 74.0], [12.0, 52.0, 74.0]],
        ),
    };
    let places = [(0.18, 0.26, 0.30), (0.80, 0.78, 0.36), (0.66, 0.14, 0.24)];
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let mut c: [f32; 3] = std::array::from_fn(|i| top[i] + (bottom[i] - top[i]) * v);
            for ((px, py, size), color) in places.iter().zip(drops) {
                let d = ((u - px) * 1.6).hypot(v - py) / size;
                let part = (-d * d * 1.6).exp() * 0.8;
                c = std::array::from_fn(|i| c[i] + (color[i] - c[i]) * part);
            }
            out.extend([c[2] as u8, c[1] as u8, c[0] as u8, 255]);
        }
    }
    (w, h, out)
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).into()).collect()
}

fn size_text(bytes: u64) -> String {
    let b = bytes as f64;
    match b {
        b if b >= 1e9 => format!("{:.2} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.1} MB", b / 1e6),
        b => format!("{:.0} KB", b / 1e3),
    }
}

fn clock(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Rows of a settings page, from top to bottom.
struct Rows<'k, 'a> {
    k: &'k mut Kit<'a>,
    x: f32,
    y: f32,
    w: f32,
}

impl Rows<'_, '_> {
    fn head(&mut self, text: &str) {
        self.y += 14.0;
        self.k.text(
            Area::new(self.x, self.y, self.w, 30.0),
            text,
            17.0,
            700,
            Align::Left,
        );
        self.y += 38.0;
    }

    /// Title and description on the left; returns the space for a control on the right.
    fn row(&mut self, title: &str, about: &str, control: f32) -> Area {
        let tall = if about.is_empty() { 44.0 } else { 60.0 };
        let w = self.w - control - 24.0;
        let first = if about.is_empty() { 44.0 } else { 24.0 };
        let top = if about.is_empty() {
            self.y
        } else {
            self.y + 8.0
        };
        self.k.text(
            Area::new(self.x, top, w, first),
            title,
            14.0,
            600,
            Align::Left,
        );
        self.k.soft(
            Area::new(self.x, self.y + 30.0, w, 22.0),
            about,
            12.5,
            Align::Left,
        );
        self.k.p.fill(
            Area::new(self.x, self.y + tall, self.w, 1.0),
            0.0,
            self.k.c.line,
        );
        let area = Area::new(self.x + self.w - control, self.y, control, tall);
        self.y += tall + 1.0;
        area
    }

    fn switch(&mut self, title: &str, about: &str, on: &mut bool) -> bool {
        let a = self.row(title, about, 44.0);
        self.k.switch(
            title,
            Area::new(a.x, a.y + a.h / 2.0 - 12.0, 44.0, 24.0),
            on,
        )
    }

    fn slide(
        &mut self,
        title: &str,
        about: &str,
        v: &mut u32,
        range: (u32, u32),
        step: u32,
        unit: &str,
    ) -> bool {
        let a = self.row(title, about, 280.0);
        let number = Area::new(a.x + 200.0, a.y, 80.0, a.h);
        let text = format!("{v}{unit}");
        self.k.text(number, &text, 13.0, 600, Align::Right);
        self.k
            .slider(title, Area::new(a.x, a.y, 190.0, a.h), v, range, step)
    }

    fn pick(&mut self, title: &str, about: &str, items: &[String], now: usize) -> Option<usize> {
        let a = self.row(title, about, 240.0);
        self.k.choice(
            title,
            Area::new(a.x, a.y + a.h / 2.0 - 17.0, 240.0, 34.0),
            items,
            now,
        )
    }

    /// `pick` for half a page.
    fn narrow(&mut self, title: &str, items: &[String], now: usize) -> Option<usize> {
        let a = self.row(title, "", 170.0);
        let place = Area::new(a.x, a.y + 5.0, 170.0, 34.0);
        self.k.choice(title, place, items, now)
    }

    /// A list of numbers that always contains the current one.
    fn numbers(&mut self, title: &str, list: &[u32], now: u32, unit: &str) -> Option<u32> {
        let mut list = list.to_vec();
        if !list.contains(&now) {
            list.push(now);
            list.sort_unstable();
        }
        let labels: Vec<String> = list.iter().map(|n| format!("{n} {unit}")).collect();
        let at = list.iter().position(|n| *n == now).unwrap_or(0);
        self.narrow(title, &labels, at).map(|i| list[i])
    }

    fn field(&mut self, title: &str, about: &str, value: &mut String, w: f32) -> bool {
        let a = self.row(title, about, w);
        self.k.field(
            title,
            Area::new(a.x, a.y + a.h / 2.0 - 17.0, w, 34.0),
            value,
        )
    }

    fn button(&mut self, title: &str, about: &str, label: &str) -> bool {
        let a = self.row(title, about, 130.0);
        self.k.button(
            title,
            Area::new(a.x, a.y + a.h / 2.0 - 17.0, 130.0, 34.0),
            label,
        )
    }

    fn number(&mut self, title: &str, about: &str, value: &mut f64) {
        let mut text = value.to_string();
        if self.field(title, about, &mut text, 110.0)
            && let Ok(new) = text.trim().replace(',', ".").parse()
        {
            *value = new;
        }
    }

    fn note(&mut self, text: &str) {
        let style = glaze_ui::glass::Type {
            color: self.k.c.soft,
            ..self.k.style(12.5, 400, Align::Left)
        };
        let h = self
            .k
            .p
            .paragraph(Area::new(self.x, self.y + 8.0, self.w, 400.0), text, style);
        self.y += h + 20.0;
    }
}

impl Ui {
    pub fn new(settings: Settings, queue: Queue) -> Self {
        let mut ui = Self {
            page: Page::Clips,
            section: 0,
            memory: Memory::default(),
            queue,
            search: String::new(),
            game: String::new(),
            wishes: Vec::new(),
            blur: Config::default(),
            presets: Vec::new(),
            hotkey_problems: Vec::new(),
            files: Vec::new(),
            files_seen: None,
            chosen: None,
            name: String::new(),
            cut: (0, 100),
            cut_exact: false,
            length: Arc::default(),
            pictures: Arc::default(),
            targets: Vec::new(),
            playing: Vec::new(),
            inputs: Vec::new(),
            refreshed: None,
            meters: None,
            levels: Vec::new(),
            mic: MicTest::default(),
            heights: HashMap::new(),
            preset_name: String::new(),
            settings,
        };
        ui.load_presets();
        ui
    }

    pub fn load_presets(&mut self) {
        let folder = preset_folder();
        self.presets = fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                (path.extension()? == "cfg").then_some(())?;
                Some(path.file_stem()?.to_string_lossy().into_owned())
            })
            .filter(|n| n != "DEFAULT")
            .collect();
        self.presets.sort();
        self.presets.insert(0, "DEFAULT".into());
        let name = &self.settings.blur.preset;
        self.blur = fs::read_to_string(folder.join(format!("{name}.cfg")))
            .ok()
            .and_then(|t| Config::import(&t).ok())
            .map_or_else(Config::default, |(c, _)| c);
        self.preset_name = self.settings.blur.preset.clone();
    }

    pub fn save_preset(&mut self) {
        let path = preset_folder().join(format!("{}.cfg", self.settings.blur.preset));
        let saved = fs::create_dir_all(preset_folder())
            .and_then(|()| fs::write(&path, self.blur.to_text()));
        if let Err(e) = saved {
            engine::say(format!("The preset isn't saved: {e}"), true);
        }
    }

    pub fn import(&mut self, path: &std::path::Path) {
        let read = fs::read(path).map_err(|e| e.to_string());
        match read.and_then(|b| Config::import(&String::from_utf8_lossy(&b))) {
            Ok((config, notes)) => {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let name = if stem.is_empty() { "Imported" } else { &*stem };
                self.settings.blur.preset = format!("{name} (imported)");
                self.blur = config;
                self.save_preset();
                self.load_presets();
                engine::say(format!("Imported as preset \"{name} (imported)\""), false);
                for note in notes {
                    engine::say(note, false);
                }
            }
            Err(e) => engine::say(format!("Not imported. {e}"), true),
        }
    }

    /// Gathers what changes outside: windows, programs with sound, files. At most every 2 s.
    fn refresh(&mut self) {
        if self
            .refreshed
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.refreshed = Some(Instant::now());
        self.targets = sources::choices();
        // Pictures for the website don't show what runs on this computer.
        if std::env::var_os("GLAZE_PICTURE_FOLDER").is_some() {
            self.targets
                .retain(|(_, c)| matches!(c, sources::Choice::Monitor(_)));
            self.playing = names(&["Discord.exe", "javaw.exe", "Spotify.exe"]);
            return;
        }
        if self.page == Page::Settings {
            self.playing = glaze_audio::playing_apps().unwrap_or_default();
            // Programs that are quiet so far can be chosen too.
            for (_, choice) in &self.targets {
                if let sources::Choice::Window(w) = choice
                    && w.exe != "unknown"
                    && !self.playing.iter().any(|p| p.eq_ignore_ascii_case(&w.exe))
                {
                    self.playing.push(w.exe.clone());
                }
            }
            self.playing.sort_by_key(|p| p.to_lowercase());
            self.inputs = glaze_audio::inputs().unwrap_or_default();
        }
    }

    fn folder(&self) -> PathBuf {
        self.settings.recording.resolved_output_dir()
    }

    fn refresh_files(&mut self) {
        let now = engine::status().files;
        if self.files_seen == Some(now) {
            return;
        }
        self.files_seen = Some(now);
        self.files = system::videos(&self.folder());
        let wanted: Vec<PathBuf> = {
            let known = locked(&self.pictures);
            let new = self.files.iter().filter(|f| !known.contains_key(&f.path));
            new.take(200).map(|f| f.path.clone()).collect()
        };
        let pictures = self.pictures.clone();
        thread::spawn(move || {
            system::start_com();
            for path in wanted {
                let picture = system::thumbnail(&path);
                locked(&pictures).insert(path, picture);
            }
        });
    }

    pub fn panels(&self, w: f32, h: f32) -> Vec<Panel> {
        let a = &self.settings.app;
        let light = a.theme == Theme::Light;
        let glass = |area, radius| Panel {
            frost: a.frost as f32 / 100.0,
            smoke: if light { 0.0 } else { a.smoke as f32 / 100.0 },
            bend: a.bend as f32 / 100.0,
            tint: if light {
                [1.0, 1.0, 1.0, 0.45 + a.smoke as f32 / 400.0]
            } else {
                match a.theme {
                    Theme::Glaze => [0.10, 0.36, 0.86, 0.34],
                    _ => [1.0, 1.0, 1.0, 0.02],
                }
            },
            ..Panel::new(area, radius)
        };
        let solid = |area, radius| Panel {
            frost: 1.0,
            smoke: 0.0,
            bend: 0.0,
            tint: match a.theme {
                Theme::Glaze => [0.07, 0.28, 0.66, 1.0],
                Theme::Light => [0.98, 0.985, 1.0, 1.0],
                Theme::Dark => [0.085, 0.092, 0.11, 1.0],
            },
            ..Panel::new(area, radius)
        };
        let glass = |area, radius| {
            if a.see_through {
                glass(area, radius)
            } else {
                solid(area, radius)
            }
        };
        let mut list = vec![glass(side(h), 28.0), glass(top(w), 22.0)];
        let all = body(w, h);
        match self.page {
            Page::Clips if self.chosen.is_none() => list.push(glass(all, 28.0)),
            Page::Recorder => {
                let (strip, left, right) = recorder_areas(w, h);
                list.extend([strip, left, right].map(|a| glass(a, 28.0)));
            }
            Page::Settings => {
                list.push(glass(Area { w: 204.0, ..all }, 28.0));
                let x = all.x + 220.0;
                list.push(glass(Area::new(x, all.y, all.w - 220.0, all.h), 28.0));
            }
            _ => {
                list.push(glass(left(w, h), 28.0));
                list.push(glass(right(w, h), 28.0));
            }
        }
        list
    }

    pub fn draw(&mut self, k: &mut Kit, w: f32, h: f32) {
        self.refresh();
        self.sidebar(k, h);
        let bar = top(w);
        let title = Area::new(bar.x + 22.0, bar.y, 120.0, bar.h);
        let name = PAGES.iter().find(|p| p.0 == self.page).map_or("", |p| p.1);
        k.text(title, name, 16.0, 700, Align::Left);
        for (i, (icon, wish)) in [
            ('\u{E921}', Wish::Minimize),
            ('\u{E922}', Wish::Maximize),
            ('\u{E8BB}', Wish::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let a = Area::new(w - 138.0 + i as f32 * 36.0, 24.0, 36.0, 36.0);
            let color = k.c.text;
            if k.icon_button(["Minimize", "Maximize", "Close"][i], a, icon, color) {
                self.wishes.push(wish);
            }
        }
        match self.page {
            Page::Clips => self.library(k, w, h),
            Page::Recorder => self.recorder(k, w, h),
            Page::Blur => self.blur_page(k, w, h),
            Page::Export => self.export_page(k, w, h),
            Page::Settings => self.settings_page(k, w, h),
        }
        // The newest message, for a few seconds.
        let message = engine::status().messages.back().cloned();
        if let Some(m) =
            message.filter(|m| m.at.elapsed() < Duration::from_secs(if m.error { 12 } else { 5 }))
        {
            let a = Area::new(w / 2.0 - 260.0, 76.0, 520.0, 44.0);
            k.p.fill(a, 22.0, k.c.menu);
            let text = if m.error {
                format!("Error: {}", m.text)
            } else {
                m.text
            };
            k.p.stroke(a, 22.0, 1.0, if m.error { RED } else { k.c.line });
            k.text(
                Area::new(a.x + 24.0, a.y, a.w - 48.0, a.h),
                &text,
                13.0,
                600,
                Align::Center,
            );
        }
        k.finish(Area::new(0.0, 0.0, w, h));
    }

    fn sidebar(&mut self, k: &mut Kit, h: f32) {
        let a = side(h);
        let logo = Area::new(a.x + 18.0, a.y + 18.0, 32.0, 32.0);
        let icon = include_bytes!("../../../assets/glaze-64.bgra");
        k.p.image(1, logo, 9.0, (64, 64), icon);
        let text = Area::new(a.x + 60.0, a.y + 18.0, 100.0, 32.0);
        k.text(text, "Glaze", 18.0, 700, Align::Left);
        for (i, (page, name, icon)) in PAGES.iter().enumerate() {
            let a = Area::new(a.x + 12.0, a.y + 70.0 + i as f32 * 44.0, a.w - 24.0, 40.0);
            if k.click(&format!("page {name}"), a, 14.0) {
                self.page = *page;
                self.files_seen = None;
            }
            let chosen = *page == self.page;
            if chosen || k.over(a) {
                k.p.fill(a, 14.0, if chosen { k.c.hover } else { k.c.track });
            }
            let place = Area::new(a.x + 12.0, a.y, 24.0, a.h);
            k.p.icon(place, *icon, k.style(16.0, 400, Align::Center));
            let text = Area::new(a.x + 48.0, a.y, a.w - 56.0, a.h);
            let weight = if chosen { 700 } else { 400 };
            k.text(text, name, 14.0, weight, Align::Left);
        }

        // Recording stays in reach on every page.
        let (replay, recording, starting) = {
            let s = engine::status();
            let time = s.recording.as_ref().map(|(_, t)| t.elapsed().as_secs());
            (s.replay, time, s.starting)
        };
        let (x, wide) = (a.x + 16.0, a.w - 32.0);
        let mut y = a.y + a.h - 212.0;
        k.p.fill(Area::new(x, y - 12.0, wide, 1.0), 0.0, k.c.line);
        let (state, color) = match (recording, replay, starting) {
            (Some(_), ..) => ("Recording", RED),
            (_, _, true) => ("Starting", k.c.soft),
            (_, true, _) => ("Replay is on", k.c.strong),
            _ => ("Replay is off", k.c.track),
        };
        k.p.fill(Area::new(x + 2.0, y + 8.0, 10.0, 10.0), 5.0, color);
        let line = Area::new(x + 20.0, y, wide - 20.0, 26.0);
        k.text(line, state, 13.0, 600, Align::Left);
        if let Some(seconds) = recording {
            k.text(line, &clock(seconds), 13.0, 600, Align::Right);
        }
        y += 34.0;
        self.source_row(k, Area::new(x, y, wide, 34.0));
        y += 44.0;
        let keys = self.settings.hotkeys.clone();
        let area = Area::new(x, y, wide, 46.0);
        if k.main_button("save", area, "Save clip", &hotkeys::shown(&keys.save_clip)) {
            self.wishes.push(Wish::Send(Command::SaveClip));
        }
        y += 56.0;
        let half = (wide - 8.0) / 2.0;
        let record = if recording.is_some() {
            "Stop"
        } else {
            "Record"
        };
        let buffer = if replay { "Replay off" } else { "Replay on" };
        for (i, (name, text, key, command)) in [
            ("record", record, &keys.record, Command::ToggleRecording),
            ("replay", buffer, &keys.replay, Command::ToggleReplay),
        ]
        .into_iter()
        .enumerate()
        {
            let a = Area::new(x + i as f32 * (half + 8.0), y, half, 34.0);
            if k.button(name, a, text) {
                self.wishes.push(Wish::Send(command));
            }
            let below = Area::new(a.x, y + 36.0, half, 22.0);
            k.soft(below, &hotkeys::shown(key), 12.0, Align::Center);
        }
    }

    fn source_row(&mut self, k: &mut Kit, a: Area) {
        let wanted = &self.settings.source;
        let mut items: Vec<String> = self.targets.iter().map(|(n, _)| n.clone()).collect();
        let find = |test: &dyn Fn(&sources::Choice) -> bool| {
            self.targets.iter().position(|(_, c)| test(c))
        };
        // Titles change while a program runs.
        let now = find(&|c| c.is(wanted)).or_else(|| find(&|c| c.same_program(wanted)));
        let now = now.unwrap_or_else(|| {
            items.push(if wanted.window_exe.is_empty() {
                format!("Monitor {} (not found)", wanted.monitor + 1)
            } else {
                format!("{} (not open)", wanted.window_exe)
            });
            items.len() - 1
        });
        if let Some(i) = k.choice("source", a, &items, now)
            && let Some((_, choice)) = self.targets.get(i)
        {
            choice.apply(&mut self.settings.source);
        }
    }

    fn recorder(&mut self, k: &mut Kit, w: f32, h: f32) {
        let (recording, replay, seconds, numbers) = {
            let s = engine::status();
            let numbers = (s.delivered, s.dropped, s.duplicated);
            let time = s.recording.as_ref().map(|(_, t)| t.elapsed().as_secs());
            (time, s.replay, s.seconds.clone(), numbers)
        };
        let (d, left, audio) = recorder_areas(w, h);
        let x = d.x + 24.0;
        let line = Area::new(x, d.y + 17.0, 150.0, 24.0);
        k.soft(line, "Recording", 13.0, Align::Left);
        let time = Area::new(x - 1.0, d.y + 42.0, 170.0, 46.0);
        k.text(time, &clock(recording.unwrap_or(0)), 34.0, 600, Align::Left);
        let strip = Area::new(d.x + 206.0, d.y + 44.0, d.w - 466.0, 40.0);
        let total: u64 = seconds.iter().map(|s| u64::from(*s)).sum();
        let title = format!("Last {} seconds", self.settings.clip.seconds);
        k.soft(
            Area::new(strip.x, d.y + 17.0, 200.0, 24.0),
            &title,
            13.0,
            Align::Left,
        );
        let right = Area::new(strip.x + strip.w - 200.0, d.y + 17.0, 200.0, 24.0);
        k.soft(
            right,
            &format!("{} in memory", size_text(total)),
            13.0,
            Align::Right,
        );
        let most = seconds.iter().copied().max().unwrap_or(1).max(1) as f32;
        let columns = (strip.w / 7.0) as usize;
        let length = self.settings.clip.seconds.max(1) as usize;
        for i in 0..columns {
            // The newest second is on the right.
            let back = (columns - 1 - i) * length / columns;
            let part = seconds
                .len()
                .checked_sub(back + 1)
                .map_or(0.0, |n| seconds[n] as f32 / most);
            let tall = (strip.h * part).max(4.0);
            let mut color = k.c.strong;
            color[3] = if part > 0.0 { 0.45 + 0.55 * part } else { 0.22 };
            let bar = Area::new(
                strip.x + i as f32 * 7.0,
                strip.y + strip.h - tall,
                4.0,
                tall,
            );
            k.p.fill(bar, 2.0, color);
        }
        let running = replay || recording.is_some();
        let show = |n: u64| if running { n.to_string() } else { "-".into() };
        for (i, (name, value)) in [
            ("FPS", show(numbers.0)),
            ("Dropped", show(numbers.1)),
            ("Repeated", show(numbers.2)),
        ]
        .iter()
        .enumerate()
        {
            let x = d.x + d.w - 238.0 + i as f32 * 74.0;
            k.soft(
                Area::new(x, d.y + 17.0, 74.0, 24.0),
                name,
                13.0,
                Align::Left,
            );
            k.text(
                Area::new(x, d.y + 46.0, 74.0, 36.0),
                value,
                20.0,
                600,
                Align::Left,
            );
        }

        let mut r = Rows {
            k,
            x: left.x + 22.0,
            y: left.y + 6.0,
            w: left.w - 44.0,
        };
        r.head("Video");
        let s = &mut self.settings;
        let sizes = ["source", "720p", "1080p", "1440p", "2160p"];
        let mut labels = names(&["Source size", "720p", "1080p", "1440p", "4K"]);
        let mut now = sizes.iter().position(|r| *r == s.recording.resolution);
        if now.is_none() {
            labels.push(s.recording.resolution.clone());
            now = Some(labels.len() - 1);
        }
        if let Some(i) = r.narrow("Size", &labels, now.unwrap_or(0))
            && let Some(size) = sizes.get(i)
        {
            s.recording.resolution = (*size).into();
        }
        if let Some(new) = r.numbers(
            "Frame rate",
            &[30, 60, 120, 144, 165, 240],
            s.recording.fps,
            "FPS",
        ) {
            s.recording.fps = new;
        }
        if let Some(new) = r.numbers(
            "Clip length",
            &[15, 30, 60, 120, 180, 300, 600],
            s.clip.seconds,
            "seconds",
        ) {
            s.clip.seconds = new;
        }
        let a = r.row("Bitrate", "", r.w - 110.0);
        let rate = &mut s.recording.bitrate_mbps;
        r.k.text(a, &format!("{rate} Mbps"), 13.0, 600, Align::Right);
        let bar = Area { w: a.w - 90.0, ..a };
        r.k.slider("bitrate", bar, rate, (5, 300), 5);
        r.y += 14.0;
        let more = Area::new(r.x, r.y, 160.0, 34.0);
        if r.k.button("all video", more, "All video settings") {
            (self.page, self.section) = (Page::Settings, 2);
        }

        self.meter();
        let mut r = Rows {
            k,
            x: audio.x + 22.0,
            y: audio.y + 6.0,
            w: audio.w - 44.0,
        };
        r.head("Audio");
        let bottom = audio.y + audio.h - 60.0;
        for (i, source) in self.settings.audio.sources.iter_mut().enumerate() {
            if r.y + 45.0 > bottom {
                break;
            }
            let a = r.row("", "", r.w / 2.0 - 20.0);
            let name = Area::new(r.x + 32.0, a.y, r.w / 2.0 - 20.0, a.h);
            r.k.text(name, &label(source), 14.0, 600, Align::Left);
            let mut on = !source.muted;
            let tick = Area::new(r.x, a.y + 12.0, 20.0, 20.0);
            if r.k.checkbox(&format!("mix{i}"), tick, &mut on) {
                source.muted = !on;
            }
            let bar = Area::new(a.x, a.y + 20.0, a.w, 4.0);
            r.k.p.fill(bar, 2.0, r.k.c.track);
            let level = self.levels.get(i).copied().unwrap_or(0.0);
            let part = ((20.0 * level.max(1e-4).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
            let full = Area {
                w: bar.w * part,
                ..bar
            };
            r.k.p.fill(full, 2.0, r.k.c.strong);
        }
        r.y += 14.0;
        let more = Area::new(r.x, r.y, 160.0, 34.0);
        if r.k.button("all audio", more, "Add apps or a mic") {
            (self.page, self.section) = (Page::Settings, 5);
        }
    }

    /// Listens to the chosen sources while the window shows levels. Nothing is stored.
    fn meter(&mut self) {
        let wanted = &self.settings.audio.sources;
        if self.meters.as_ref().is_none_or(|(s, _)| s != wanted) {
            let inputs = crate::sound::inputs(wanted);
            self.meters = Some((wanted.clone(), Capture::start(&inputs)));
            self.levels = vec![0.0; wanted.len()];
        }
        if let Some((_, capture)) = &self.meters {
            for (level, peak) in self.levels.iter_mut().zip(capture.peaks()) {
                *level = peak.unwrap_or(0.0).max(*level * 0.8);
            }
        }
    }

    pub fn stop_meters(&mut self) {
        self.meters = None;
    }

    fn library(&mut self, k: &mut Kit, w: f32, h: f32) {
        self.refresh_files();
        if self.chosen.as_ref().is_some_and(|c| !c.exists()) {
            self.chosen = None;
        }
        let files = self.filtered(k, w);
        let open = self.chosen.is_some();
        let all = if open { left(w, h) } else { body(w, h) };
        let list = Area::new(all.x + 14.0, all.y + 12.0, all.w - 24.0, all.h - 24.0);
        if files.is_empty() {
            let a = Area::new(list.x, h / 2.0 - 30.0, list.w, 30.0);
            let (head, text) = if self.files.is_empty() {
                (
                    "No clips yet",
                    "Turn the replay on and save your first clip.",
                )
            } else {
                ("Nothing found", "Try another word or game.")
            };
            k.text(a, head, 20.0, 600, Align::Center);
            k.soft(Area { y: a.y + 34.0, ..a }, text, 13.0, Align::Center);
        }
        let columns = ((list.w / 225.0) as usize).max(1);
        let cell = (list.w - 12.0) / columns as f32;
        let tall = (cell - 16.0) * 9.0 / 16.0 + 64.0;
        // Where each video goes, below a line for each day.
        let (mut y, mut column, mut day) = (0.0, 0, "");
        let mut heads = Vec::new();
        let mut places = Vec::new();
        for file in &files {
            let new = system::day(file.modified);
            if new != day {
                if column > 0 {
                    y += tall;
                }
                heads.push((y, new));
                (y, column, day) = (y + 38.0, 0, new);
            }
            if column == columns {
                (y, column) = (y + tall, 0);
            }
            places.push((column as f32 * cell, y));
            column += 1;
        }
        let height = if files.is_empty() { 0.0 } else { y + tall };
        let top = k.scroll("library", list, height);
        for (y, text) in heads {
            let a = Area::new(list.x + 6.0, top + y + 4.0, list.w, 28.0);
            k.text(a, text, 15.0, 700, Align::Left);
        }
        for (file, (x, y)) in files.iter().zip(places) {
            let (x, y) = (list.x + x, top + y);
            if y > list.y + list.h || y + tall < list.y {
                continue;
            }
            let picture = Area::new(x + 6.0, y + 4.0, cell - 16.0, (cell - 16.0) * 9.0 / 16.0);
            k.p.fill(picture, 14.0, k.c.track);
            if let Some(Some(t)) = locked(&self.pictures).get(&file.path) {
                let id = glaze_ui::kit::id_of(&file.path.to_string_lossy());
                k.p.image(id, picture, 14.0, t.size, &t.pixels);
            }
            if self.chosen.as_ref() == Some(&file.path) {
                k.p.stroke(picture, 14.0, 3.0, k.c.focus);
            } else if k.over(picture) {
                k.p.stroke(picture, 14.0, 2.0, k.c.strong);
            }
            let y = picture.y + picture.h + 5.0;
            let (game, rest) = system::game(&file.name);
            let line = Area::new(x + 10.0, y, cell - 24.0, 22.0);
            k.text(line, &format!("{game}{rest}"), 13.0, 600, Align::Left);
            let text = format!("{}, {}", system::ago(file.modified), size_text(file.bytes));
            let line = Area {
                y: y + 20.0,
                ..line
            };
            k.soft(line, &text, 12.0, Align::Left);
            if k.click(&file.path.to_string_lossy(), picture, 14.0) {
                self.choose(file);
            }
        }
        k.end_scroll();
        if !open {
            return;
        }

        let a = right(w, h);
        let (x, wide) = (a.x + 20.0, a.w - 40.0);
        let Some(path) = self.chosen.clone() else {
            return;
        };
        let mut y = a.y + 22.0;
        k.text(
            Area::new(x, y, wide, 26.0),
            "Selected clip",
            15.0,
            700,
            Align::Left,
        );
        let color = k.c.text;
        let close = Area::new(x + wide - 28.0, y - 1.0, 28.0, 28.0);
        if k.icon_button("close clip", close, '\u{E711}', color) {
            self.chosen = None;
            return;
        }
        y += 34.0;
        if k.field("rename", Area::new(x, y, wide, 34.0), &mut self.name) {
            let kind = path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let new = path.with_file_name(format!("{}.{kind}", self.name.trim()));
            let bad = self
                .name
                .contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']);
            if bad || self.name.trim().is_empty() || new.exists() {
                engine::say("This name can't be used or is taken", true);
            } else if let Err(e) = fs::rename(&path, &new) {
                engine::say(format!("Not renamed: {e}"), true);
            } else {
                self.chosen = Some(new);
                self.files_seen = None;
                return;
            }
        }
        y += 46.0;
        let half = (wide - 10.0) / 2.0;
        let pair = |row: f32, right: bool| {
            let x = if right { x + half + 10.0 } else { x };
            Area::new(x, y + row * 42.0, half, 34.0)
        };
        if k.button("play", pair(0.0, false), "Play") {
            system::open(&path.to_string_lossy(), "");
        }
        if k.button("show", pair(0.0, true), "Show in folder") {
            system::reveal(&path);
        }
        if k.button("lib blur", pair(1.0, false), "Blur") {
            self.queue_blur(&path);
        }
        if k.button("lib export", pair(1.0, true), "Export") {
            self.queue_export(&path, self.settings.export.blur);
        }
        if k.button("delete", pair(2.0, false), "Delete") {
            match system::recycle(&path) {
                Ok(()) => engine::say("Moved to the Recycle Bin", false),
                Err(e) => engine::say(format!("{e:#}"), true),
            }
            self.chosen = None;
            self.files_seen = None;
        }
        y += 138.0;
        let known = locked(&self.length).clone();
        if known.0 != path || known.1 <= 0.0 {
            return;
        }
        k.text(Area::new(x, y, wide, 26.0), "Trim", 15.0, 700, Align::Left);
        let at = |part: u32| f64::from(part) / 1000.0 * known.1;
        if self.cut == (0, 100) {
            self.cut = (0, 1000);
        }
        for (i, (name, value)) in [("From", &mut self.cut.0), ("To", &mut self.cut.1)]
            .into_iter()
            .enumerate()
        {
            let y = y + 32.0 + i as f32 * 48.0;
            k.soft(Area::new(x, y, 80.0, 22.0), name, 13.0, Align::Left);
            let text = format!("{:.1} s", at(*value));
            k.text(
                Area::new(x + 80.0, y, wide - 80.0, 22.0),
                &text,
                13.0,
                600,
                Align::Right,
            );
            k.slider(
                name,
                Area::new(x, y + 20.0, wide, 22.0),
                value,
                (0, 1000),
                1,
            );
        }
        y += 134.0;
        k.checkbox(
            "exact",
            Area::new(x, y + 2.0, 20.0, 20.0),
            &mut self.cut_exact,
        );
        let text = "Exact (encodes again)";
        k.text(
            Area::new(x + 30.0, y, wide - 30.0, 24.0),
            text,
            13.0,
            400,
            Align::Left,
        );
        if k.button(
            "trim",
            Area::new(x, y + 34.0, wide, 34.0),
            "Save the cut as a new file",
        ) {
            let (from, to) = (at(self.cut.0), at(self.cut.1));
            if to - from < 0.1 {
                engine::say("\"To\" has to be after \"From\"", true);
            } else {
                let kind = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let exact = self.cut_exact;
                let output = free_name(&path, " - cut", &kind);
                self.queue
                    .add(&path, output, Kind::Trim { from, to, exact });
                engine::say("Added to the queue", false);
            }
        }
    }

    /// Search and game in the top bar, and the videos that fit them.
    fn filtered(&mut self, k: &mut Kit, w: f32) -> Vec<system::File> {
        let bar = top(w);
        let place = Area::new(bar.x + SEARCH.0, bar.y + 5.0, 210.0, 34.0);
        k.field("search", place, &mut self.search);
        let typed = k.typing("search").map(String::from);
        if self.search.is_empty() && typed.is_none() {
            let text = Area::new(place.x + 14.0, place.y, 150.0, place.h);
            k.soft(text, "Search", 13.0, Align::Left);
        }
        let wanted = typed.unwrap_or_else(|| self.search.clone()).to_lowercase();
        let mut games: Vec<String> = self.files.iter().map(|f| system::game(&f.name).0).collect();
        games.sort();
        games.dedup();
        games.insert(0, "All videos".into());
        let now = games.iter().skip(1).position(|g| *g == self.game);
        if now.is_none() {
            self.game.clear();
        }
        let place = Area::new(place.x + 220.0, place.y, 170.0, 34.0);
        if let Some(i) = k.choice("game", place, &games, now.map_or(0, |n| n + 1)) {
            self.game = if i == 0 {
                String::new()
            } else {
                games[i].clone()
            };
        }
        self.files
            .iter()
            .filter(|f| {
                let game = system::game(&f.name).0.to_lowercase();
                f.name.to_lowercase().contains(&wanted) || game.contains(&wanted)
            })
            .filter(|f| self.game.is_empty() || system::game(&f.name).0 == self.game)
            .cloned()
            .collect()
    }

    /// For pictures of the window.
    pub fn choose_newest(&mut self) {
        self.refresh_files();
        if let Some(file) = self.files.first().cloned() {
            self.choose(&file);
        }
    }

    /// The first click selects a video, the second one plays it.
    fn choose(&mut self, file: &system::File) {
        if self.chosen.as_ref() == Some(&file.path) {
            system::open(&file.path.to_string_lossy(), "");
            return;
        }
        self.chosen = Some(file.path.clone());
        self.name = file
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into();
        self.cut = (0, 100);
        if let Some(tools) = self.queue.tools.clone() {
            let (length, path) = (self.length.clone(), file.path.clone());
            thread::spawn(move || {
                let seconds = tools.probe(&path).map_or(0.0, |i| i.seconds);
                *locked(&length) = (path, seconds);
            });
        }
    }

    pub fn queue_blur(&self, path: &std::path::Path) {
        let kind = if self.blur.container == "mkv" {
            "mkv"
        } else {
            "mp4"
        };
        let output = free_name(path, &self.settings.blur.suffix, kind);
        self.queue.add(path, output, Kind::Blur(self.blur.clone()));
        let s = engine::status();
        let busy = s.replay || s.recording.is_some();
        drop(s);
        engine::say(
            if busy && self.settings.blur.warn_while_recording {
                "Added to the queue. Blurring while recording can drop frames"
            } else {
                "Added to the queue"
            },
            false,
        );
    }

    pub fn queue_export(&self, path: &std::path::Path, blur: bool) {
        let e = &self.settings.export;
        let kind = Kind::Tiktok {
            blur: blur.then(|| self.blur.clone()),
            step: e.bitrate_step,
            patch: e.tiktok_patch,
        };
        self.queue
            .add(path, free_name(path, &e.suffix, "mp4"), kind);
        engine::say("Added to the queue", false);
    }

    fn jobs(&mut self, k: &mut Kit, a: Area) {
        let (x, wide) = (a.x + 22.0, a.w - 44.0);
        k.text(
            Area::new(x, a.y + 18.0, 100.0, 30.0),
            "Queue",
            15.0,
            700,
            Align::Left,
        );
        let paused = self.queue.paused.load(Relaxed);
        let text = if paused { "Resume" } else { "Pause" };
        if k.button(
            "pause",
            Area::new(x + wide - 90.0, a.y + 18.0, 90.0, 30.0),
            text,
        ) {
            self.queue.paused.store(!paused, Relaxed);
        }
        let jobs = self.queue.list();
        if jobs.is_empty() {
            let text = "Nothing to do. Add videos from Clips.";
            k.soft(
                Area::new(x, a.y + 58.0, wide, 24.0),
                text,
                12.5,
                Align::Left,
            );
        }
        let list = Area::new(x, a.y + 58.0, wide, a.h - 76.0);
        let top = k.scroll("jobs", list, jobs.len() as f32 * 92.0);
        for (i, job) in jobs.iter().enumerate() {
            let y = top + i as f32 * 92.0;
            let name = job.output.file_name().unwrap_or_default().to_string_lossy();
            k.text(
                Area::new(x, y, wide - 70.0, 24.0),
                &name,
                13.0,
                600,
                Align::Left,
            );
            let (text, done) = match &job.state {
                State::Waiting => ("Waiting".into(), 0.0),
                State::Running { done, fps } => (
                    format!("{:.0}%, {fps:.0} frames per second", done * 100.0),
                    *done,
                ),
                State::Done(notes) => {
                    (notes.first().cloned().unwrap_or_else(|| "Done".into()), 1.0)
                }
                State::Failed(e) => (format!("Failed: {e}"), 0.0),
            };
            k.soft(Area::new(x, y + 24.0, wide, 22.0), &text, 12.0, Align::Left);
            let bar = Area::new(x, y + 52.0, wide, 5.0);
            k.p.fill(bar, 2.5, k.c.track);
            k.p.fill(
                Area {
                    w: bar.w * done as f32,
                    ..bar
                },
                2.5,
                k.c.strong,
            );
            let color = k.c.text;
            let place = |n: f32| Area::new(x + wide - n * 30.0, y - 2.0, 28.0, 28.0);
            if k.icon_button(&format!("remove{}", job.id), place(1.0), '\u{E711}', color) {
                self.queue.remove(job.id);
            }
            match job.state {
                State::Failed(_) => {
                    if k.icon_button(&format!("retry{}", job.id), place(2.0), '\u{E72C}', color) {
                        self.queue.retry(job.id);
                    }
                }
                State::Done(_) => {
                    if k.icon_button(&format!("show{}", job.id), place(2.0), '\u{E8B7}', color) {
                        system::reveal(&job.output);
                    }
                }
                State::Waiting
                    if i > 0
                        && k.icon_button(
                            &format!("up{}", job.id),
                            place(2.0),
                            '\u{E70E}',
                            color,
                        ) =>
                {
                    self.queue.move_up(job.id);
                }
                _ => {}
            }
        }
        k.end_scroll();
    }

    fn blur_page(&mut self, k: &mut Kit, w: f32, h: f32) {
        self.jobs(k, right(w, h));
        let a = inner(left(w, h));
        let height = self.heights.get("blur").copied().unwrap_or(0.0);
        let top = k.scroll("blur page", a, height);
        let before = self.blur.clone();
        let mut r = Rows {
            k,
            x: a.x,
            y: top,
            w: a.w - 20.0,
        };
        r.head("Preset");
        let now = self
            .presets
            .iter()
            .position(|p| *p == self.settings.blur.preset);
        if let Some(i) = r.pick(
            "Preset",
            "Changes below are saved in it.",
            &self.presets,
            now.unwrap_or(0),
        ) {
            self.settings.blur.preset = self.presets[i].clone();
            r.k.end_scroll();
            self.load_presets();
            return;
        }
        if r.button(
            "Import",
            "A config of f0e's blur or a Smoothie recipe.",
            "Choose file",
        ) {
            self.wishes.push(Wish::ImportBlur);
        }
        if r.field(
            "Save as new preset",
            "Type a name and press Enter.",
            &mut self.preset_name,
            220.0,
        ) {
            let name: String = self
                .preset_name
                .chars()
                .filter(|c| c.is_alphanumeric() || " -_()".contains(*c))
                .collect();
            if !name.trim().is_empty() {
                self.settings.blur.preset = name.trim().into();
                self.save_preset();
                r.k.end_scroll();
                self.load_presets();
                return;
            }
        }
        if r.button(
            "Export",
            "Writes the preset as a blur config into your capture folder.",
            "Export",
        ) {
            let path = self
                .folder()
                .join(format!("{}.cfg", self.settings.blur.preset));
            match fs::create_dir_all(self.folder())
                .and_then(|()| fs::write(&path, self.blur.to_text()))
            {
                Ok(()) => engine::say(format!("Saved {}", path.display()), false),
                Err(e) => engine::say(format!("Not exported: {e}"), true),
            }
        }
        if self.settings.blur.preset == "DEFAULT" {
            if r.button(
                "Reset",
                "Back to the preset Glaze came with.",
                "Reset to default",
            ) {
                self.blur = Config::default();
            }
        } else if r.button("Delete preset", "Moves it to the Recycle Bin.", "Delete") {
            let path = preset_folder().join(format!("{}.cfg", self.settings.blur.preset));
            if let Err(e) = system::recycle(&path) {
                engine::say(format!("{e:#}"), true);
            }
            self.settings.blur.preset = "DEFAULT".into();
            r.k.end_scroll();
            self.load_presets();
            return;
        }
        let c = &mut self.blur;
        r.head("Blur");
        r.switch("Blur", "Blends neighbouring frames.", &mut c.blur);
        r.number(
            "Amount",
            "1 blends everything between two output frames.",
            &mut c.amount,
        );
        let mut fps = c.output_fps;
        if r.slide("Output FPS", "", &mut fps, (24, 240), 1, "") {
            c.output_fps = fps;
        }
        let modes = glaze_blur::weights::MODES;
        let now = modes.iter().position(|m| *m == c.weighting).unwrap_or(9);
        if let Some(i) = r.pick(
            "Weighting",
            "How much each frame counts.",
            &names(&modes),
            now,
        ) {
            c.weighting = modes[i].into();
        }
        r.field(
            "Own weights",
            "A list such as 1,2,3 or the name of a mode.",
            &mut c.weighting,
            220.0,
        );
        let count = glaze_blur::weights::window(720.0, c).clamp(1, 61);
        if let Ok(list) = glaze_blur::weights::weights(c, count) {
            let area = r.row("Curve", "Oldest frame on the left.", 260.0);
            let most = list.iter().copied().fold(0.0, f64::max);
            let step = 260.0 / list.len() as f32;
            for (i, weight) in list.iter().enumerate() {
                let tall = (weight / most * 44.0).max(2.0) as f32;
                let bar = Area::new(
                    area.x + i as f32 * step,
                    area.y + 52.0 - tall,
                    (step - 2.0).max(1.0),
                    tall,
                );
                r.k.p.fill(bar, 2.0, r.k.c.strong);
            }
        }
        r.number(
            "Gamma",
            "Above 1 keeps bright things bright. 1 is off.",
            &mut c.gamma,
        );
        r.number("Gaussian deviation", "", &mut c.gauss_deviation);
        r.number("Gaussian mean", "", &mut c.gauss_mean);
        r.field("Gaussian bound", "", &mut c.gauss_bound, 110.0);
        r.head("Interpolation");
        r.switch(
            "Interpolate",
            "Makes extra frames first. Slow; record at 240 FPS instead if you can.",
            &mut c.interpolate,
        );
        r.field(
            "Interpolated FPS",
            "A number such as 720, or a factor such as 5x.",
            &mut c.interpolated_fps,
            110.0,
        );
        r.switch(
            "Deduplicate",
            "Removes repeated frames before interpolating.",
            &mut c.deduplicate,
        );
        r.note("Glaze uses FFmpeg's motion interpolation. RIFE and SVP from imported configs are kept in the preset, but not used.");
        r.head("Timescale");
        r.switch("Timescale", "Changes the speed.", &mut c.timescale);
        r.number(
            "Input timescale",
            "Above 1 makes the source slower.",
            &mut c.input_timescale,
        );
        r.number(
            "Output timescale",
            "Above 1 makes the result faster.",
            &mut c.output_timescale,
        );
        r.switch(
            "Keep pitch",
            "Voices sound normal at another speed.",
            &mut c.keep_pitch,
        );
        r.head("Colours");
        r.switch("Change colours", "", &mut c.filters);
        r.number("Brightness", "1 is unchanged.", &mut c.brightness);
        r.number("Contrast", "1 is unchanged.", &mut c.contrast);
        r.number("Saturation", "1 is unchanged.", &mut c.saturation);
        r.head("Encoding");
        let own = !c.ffmpeg_args.is_empty();
        let codecs = ["h264", "h265", "av1"];
        let now = codecs
            .iter()
            .position(|p| *p == c.encode_preset)
            .unwrap_or(0);
        let about = if own {
            "Overridden by the FFmpeg arguments."
        } else {
            ""
        };
        if let Some(i) = r.pick("Codec", about, &names(&codecs), now) {
            c.encode_preset = codecs[i].into();
        }
        r.slide(
            "Quality",
            if own {
                about
            } else {
                "Lower is better and larger."
            },
            &mut c.quality,
            (1, 51),
            1,
            "",
        );
        let boxes = ["mp4", "mkv"];
        let now = usize::from(c.container == "mkv");
        if let Some(i) = r.pick("Container", "", &names(&boxes), now) {
            c.container = boxes[i].into();
        }
        r.field(
            "FFmpeg arguments",
            "Replace codec and quality. Empty means off.",
            &mut c.ffmpeg_args,
            280.0,
        );
        r.switch("Decode on the GPU", "", &mut c.gpu_decoding);
        r.switch("Encode on the GPU", "", &mut c.gpu_encoding);
        let used = r.y - top + 20.0;
        self.heights.insert("blur", used);
        k.end_scroll();
        if self.blur != before {
            match self.blur.check() {
                Ok(()) => self.save_preset(),
                Err(e) => {
                    engine::say(e, true);
                    self.blur = before;
                }
            }
        }
    }

    fn export_page(&mut self, k: &mut Kit, w: f32, h: f32) {
        self.jobs(k, right(w, h));
        self.refresh_files();
        let a = inner(left(w, h));
        let mut r = Rows {
            k,
            x: a.x,
            y: a.y,
            w: a.w - 20.0,
        };
        r.head("TikTok export");
        export_rows(&mut r, &mut self.settings);
        r.head("Newest videos");
        let files: Vec<system::File> = self.files.iter().take(5).cloned().collect();
        if files.is_empty() {
            r.note("No videos yet.");
        }
        for file in files {
            if r.button(&file.name, &size_text(file.bytes), "Export") {
                self.queue_export(&file.path, self.settings.export.blur);
            }
        }
    }

    fn settings_page(&mut self, k: &mut Kit, w: f32, h: f32) {
        let all = body(w, h);
        for (i, (name, icon)) in SECTIONS.iter().enumerate() {
            let a = Area::new(all.x + 10.0, all.y + 12.0 + i as f32 * 42.0, 184.0, 38.0);
            if k.click(name, a, 14.0) {
                self.section = i;
            }
            let chosen = i == self.section;
            if chosen || k.over(a) {
                k.p.fill(a, 14.0, if chosen { k.c.hover } else { k.c.track });
            }
            k.p.icon(
                Area::new(a.x + 12.0, a.y, 24.0, a.h),
                *icon,
                k.style(15.0, 400, Align::Center),
            );
            let weight = if chosen { 700 } else { 400 };
            k.text(
                Area::new(a.x + 44.0, a.y, 138.0, a.h),
                name,
                13.5,
                weight,
                Align::Left,
            );
        }
        let a = inner(Area::new(all.x + 220.0, all.y, all.w - 220.0, all.h));
        let name = SECTIONS[self.section].0;
        let height = self.heights.get(name).copied().unwrap_or(0.0);
        let top = k.scroll(name, a, height);
        let mut r = Rows {
            k,
            x: a.x,
            y: top,
            w: a.w - 20.0,
        };
        match self.section {
            0 => self.general(&mut r),
            1 => appearance(&mut r, &mut self.settings),
            2 => video(&mut r, &mut self.settings),
            3 => self.source(&mut r),
            4 => self.clips(&mut r),
            5 => self.audio(&mut r),
            6 => self.microphone(&mut r),
            7 => sounds(&mut r, &mut self.settings),
            8 => self.hotkeys(&mut r),
            9 => self.storage(&mut r),
            10 => self.after(&mut r),
            _ => about(&mut r),
        }
        let used = r.y - top + 20.0;
        self.heights.insert(name, used);
        k.end_scroll();
    }

    fn general(&mut self, r: &mut Rows) {
        let a = &mut self.settings.app;
        r.head("Application");
        r.switch(
            "Automatic startup",
            "Start Glaze when your computer starts.",
            &mut a.autostart,
        );
        r.switch(
            "Start minimized",
            "Start in the tray without opening the window.",
            &mut a.start_minimized,
        );
        r.switch(
            "Show Glaze after a game",
            "Opens the window when a fullscreen game closes.",
            &mut a.focus_after_game,
        );
        r.switch(
            "Quit on close",
            "Otherwise the X keeps Glaze running in the tray.",
            &mut a.quit_on_close,
        );
        r.switch("Keep the window on top", "", &mut a.keep_on_top);
        r.head("Reset");
        if r.button(
            "All settings",
            "Back to how Glaze came. Presets and videos stay.",
            "Reset",
        ) {
            self.settings = Settings::default();
        }
    }

    fn source(&mut self, r: &mut Rows) {
        r.head("What is recorded");
        let a = r.row(
            "Source",
            "A monitor or a window. Windows are found again after a restart.",
            280.0,
        );
        self.source_row(r.k, Area::new(a.x, a.y + 13.0, 280.0, 34.0));
        let s = &mut self.settings.source;
        let now = s.method as usize;
        let list = names(&["Automatic", "Windows Graphics Capture", "DXGI duplication"]);
        if let Some(i) = r.pick(
            "Capture method",
            "For monitors. DXGI records no mouse cursor.",
            &list,
            now,
        ) {
            s.method = [Method::Auto, Method::Wgc, Method::Dxgi][i];
        }
        let mut shown = !s.hide_cursor;
        if r.switch("Record the mouse cursor", "", &mut shown) {
            s.hide_cursor = !shown;
        }
        r.note("Glaze never injects anything into games. If an exclusive fullscreen game stays black, use borderless mode.");
    }

    fn clips(&mut self, r: &mut Rows) {
        let c = &mut self.settings.clip;
        r.head("Replay buffer");
        r.switch(
            "Start with Glaze",
            "Turns the replay buffer on at launch.",
            &mut c.enabled,
        );
        r.slide("Clip length", "", &mut c.seconds, (15, 600), 15, " s");
        r.slide(
            "Memory limit",
            "Clips get shorter when it is reached.",
            &mut c.memory_mb,
            (256, 8192),
            256,
            " MB",
        );
        let rate = u64::from(self.settings.recording.bitrate_mbps);
        let need = (u64::from(c.seconds) + 1) * rate / 8;
        r.note(&format!(
            "With {rate} Mbps the buffer needs about {need} MB."
        ));
        formats(r, "Clip format", &mut c.format);
        r.switch(
            "Message on screen",
            "A small box in the corner. It is never recorded.",
            &mut c.toast,
        );
        r.head("After a clip");
        let now = self.settings.blur.after_clip as usize;
        let list = names(&["Do nothing", "Blur it", "Blur and export for TikTok"]);
        if let Some(i) = r.pick("Then", "Runs in the queue.", &list, now) {
            self.settings.blur.after_clip =
                [AfterClip::Nothing, AfterClip::Blur, AfterClip::Tiktok][i];
        }
    }

    fn audio(&mut self, r: &mut Rows) {
        r.head("Recording audio");
        let a = &mut self.settings.audio;
        r.switch("Record audio", "", &mut a.enabled);
        let everything = a.sources.iter().any(|s| s.kind == AudioKind::System);
        let list = names(&["Everything you hear", "Specific apps"]);
        if let Some(i) = r.pick("Audio processes", "", &list, usize::from(!everything)) {
            let clip = clip_sound();
            a.sources
                .retain(|s| s.kind == AudioKind::Input || s.name.eq_ignore_ascii_case(&clip));
            if i == 0 {
                a.sources.insert(0, AudioSource::default());
            } else if !self.settings.source.window_exe.is_empty() {
                a.sources
                    .insert(0, app_source(&self.settings.source.window_exe));
            }
        }
        // Chosen sources first, then everything that could be added.
        let mut rows: Vec<(AudioSource, bool)> =
            a.sources.iter().map(|s| (s.clone(), true)).collect();
        let mut offer = |source: AudioSource| {
            let same = |s: &AudioSource| {
                s.kind == source.kind && s.name.eq_ignore_ascii_case(&source.name)
            };
            if !rows.iter().any(|(s, _)| same(s)) {
                rows.push((source, false));
            }
        };
        offer(AudioSource {
            kind: AudioKind::Input,
            ..AudioSource::default()
        });
        offer(app_source(&clip_sound()));
        for name in &self.playing {
            offer(app_source(name));
        }
        let (mut changed, separate) = (false, a.sources.iter().any(|s| s.track > 1));
        for (source, on) in &mut rows {
            let name = label(source);
            let area = r.row(&format!("         {name}"), "", 280.0);
            let tick = Area::new(r.x, area.y + 12.0, 20.0, 20.0);
            changed |= r.k.checkbox(&format!("use {name}"), tick, on);
            let text = format!("{}%", source.volume);
            r.k.text(
                Area::new(area.x + 200.0, area.y, 80.0, area.h),
                &text,
                13.0,
                600,
                Align::Right,
            );
            let bar = Area::new(area.x, area.y, 190.0, area.h);
            changed |= r.k.slider(
                &format!("volume {name}"),
                bar,
                &mut source.volume,
                (0, 200),
                5,
            );
        }
        r.note("Tick apps to record only those. Start the app if yours is missing.");
        let mut split = separate;
        let flipped = r.switch(
            "Separate audio tracks",
            "Besides the mix, up to 5 sources get a track of their own.",
            &mut split,
        );
        if changed || flipped {
            // One app and everything together would record that app twice.
            let picked = rows.iter().any(|(s, on)| {
                *on && s.kind == AudioKind::App
                    && !s.name.eq_ignore_ascii_case(&clip_sound())
                    && !a
                        .sources
                        .iter()
                        .any(|old| old.kind == s.kind && old.name == s.name)
            });
            if picked {
                rows.retain(|(s, _)| s.kind != AudioKind::System);
            }
            a.sources = rows
                .into_iter()
                .filter(|(_, on)| *on)
                .map(|(s, _)| s)
                .collect();
            for (i, source) in a.sources.iter_mut().enumerate() {
                source.track = if split && i < 5 { i as u32 + 2 } else { 1 };
            }
        }
        r.slide(
            "Audio bitrate",
            "For each track.",
            &mut a.bitrate_kbps,
            (64, 320),
            32,
            " kbps",
        );
    }

    fn microphone(&mut self, r: &mut Rows) {
        r.head("Microphone");
        let list: Vec<String> = std::iter::once("Off".into())
            .chain(std::iter::once("Windows default".into()))
            .chain(self.inputs.iter().cloned())
            .collect();
        let sources = &mut self.settings.audio.sources;
        let at = sources.iter().position(|s| s.kind == AudioKind::Input);
        let now = at.map_or(0, |i| {
            let name = &sources[i].name;
            if name.is_empty() {
                1
            } else {
                list.iter().position(|n| n == name).unwrap_or(1)
            }
        });
        if let Some(i) = r.pick("Microphone", "Which one Glaze records.", &list, now) {
            let name = if i < 2 {
                String::new()
            } else {
                list[i].clone()
            };
            match (i, at) {
                (0, Some(at)) => drop(sources.remove(at)),
                (0, None) => {}
                (_, Some(at)) => sources[at].name = name,
                (_, None) => sources.push(AudioSource {
                    kind: AudioKind::Input,
                    name,
                    ..AudioSource::default()
                }),
            }
        }
        let source = sources
            .iter()
            .find(|s| s.kind == AudioKind::Input)
            .cloned()
            .unwrap_or(AudioSource {
                kind: AudioKind::Input,
                ..AudioSource::default()
            });
        let state = *locked(&self.mic.running);
        let text = if state.is_empty() {
            "Start test"
        } else {
            state
        };
        if r.button(
            "Mic test",
            "Records 4 seconds and plays them back. Nothing is saved.",
            text,
        ) && state.is_empty()
        {
            self.test_microphone(source);
        }
        let levels = locked(&self.mic.levels).clone();
        for i in 0..80 {
            let level = levels.get(i).copied().unwrap_or(0.0);
            let tall = (level.sqrt() * 44.0).clamp(3.0, 44.0);
            let step = r.w / 80.0;
            let bar = Area::new(r.x + i as f32 * step, r.y + 58.0 - tall, step - 4.0, tall);
            let color = if level > 0.0 {
                r.k.c.strong
            } else {
                r.k.c.track
            };
            r.k.p.fill(bar, 2.0, color);
        }
        r.y += 74.0;
    }

    fn test_microphone(&self, source: AudioSource) {
        let (levels, running) = (self.mic.levels.clone(), self.mic.running.clone());
        *locked(&running) = "Listening";
        locked(&levels).clear();
        thread::spawn(move || {
            let gain = source.volume as f32 / 100.0;
            let input = Sound {
                kind: SoundKind::Input(source.name),
                gain,
            };
            let capture = Capture::start(&[input]);
            thread::sleep(Duration::from_millis(400));
            let mut at = glaze_audio::position(glaze_audio::now());
            let mut all: Vec<[f32; 2]> = Vec::new();
            let mut part = vec![vec![[0.0; 2]; 2400]];
            for _ in 0..80 {
                thread::sleep(Duration::from_millis(50));
                // A little behind, so that everything has arrived.
                capture.mix(at - 7200, &[None], &mut part);
                at += 2400;
                let peak = part[0].iter().fold(0.0_f32, |p, s| p.max(s[0].abs()));
                locked(&levels).push(peak);
                all.extend_from_slice(&part[0]);
            }
            drop(capture);
            *locked(&running) = "Playing";
            crate::alert::play_samples(&all);
            *locked(&running) = "";
        });
    }

    fn hotkeys(&mut self, r: &mut Rows) {
        r.head("Hotkeys");
        let keys = &mut self.settings.hotkeys;
        for (title, about, key) in [
            ("Save clip", "Saves the replay buffer.", &mut keys.save_clip),
            ("Record", "Starts and stops a recording.", &mut keys.record),
            ("Replay buffer", "Turns it on and off.", &mut keys.replay),
        ] {
            let a = r.row(title, about, 200.0);
            let area = Area::new(a.x, a.y + 13.0, 200.0, 34.0);
            let name = format!("key {title}");
            let new =
                r.k.hotkey(&name, area, &hotkeys::shown(key), Hotkey::usable);
            if let Some((modifiers, code)) = new {
                let new = Hotkey {
                    modifiers,
                    key: code,
                };
                *key = new.to_string();
            }
        }
        r.note("Any key or mouse button works, except Esc and the left and right button. They also work while Shift or Ctrl is held.");
        r.note("A letter without Ctrl, Alt or Win also fires while you type in a chat.");
        for problem in &self.hotkey_problems {
            r.note(problem);
        }
    }

    fn storage(&mut self, r: &mut Rows) {
        self.refresh_files();
        r.head("Storage");
        let folder = self.folder();
        let a = r.row("Capture folder", &folder.to_string_lossy(), 220.0);
        if r.k
            .button("browse", Area::new(a.x, a.y + 13.0, 105.0, 34.0), "Browse")
        {
            self.wishes.push(Wish::PickFolder);
        }
        if r.k.button(
            "open folder",
            Area::new(a.x + 115.0, a.y + 13.0, 105.0, 34.0),
            "Open",
        ) {
            let _ = fs::create_dir_all(&folder);
            system::open(&folder.to_string_lossy(), "");
        }
        let limits = [0, 5, 10, 25, 50, 100, 250, 500];
        let list: Vec<String> = limits
            .iter()
            .map(|g| {
                if *g == 0 {
                    "No limit".into()
                } else {
                    format!("{g} GB")
                }
            })
            .collect();
        let now = limits
            .iter()
            .position(|g| *g == self.settings.storage.limit_gb)
            .unwrap_or(0);
        if let Some(i) = r.pick(
            "Local storage limit",
            "Above it, the oldest videos go to the Recycle Bin.",
            &list,
            now,
        ) {
            self.settings.storage.limit_gb = limits[i];
        }
        r.note("Only videos that Glaze named itself are ever removed, and never the newest.");
        if let Some((free, total)) = system::drive(&folder) {
            let ours: u64 = self.files.iter().map(|f| f.bytes).sum();
            let other = total.saturating_sub(free + ours);
            r.head("Drive");
            let text = format!("{} of {} available", size_text(free), size_text(total));
            r.k.soft(Area::new(r.x, r.y, r.w, 22.0), &text, 13.0, Align::Left);
            let bar = Area::new(r.x, r.y + 30.0, r.w, 18.0);
            r.k.p.fill(bar, 9.0, r.k.c.track);
            let part = |b: u64| (b as f64 / total.max(1) as f64) as f32 * bar.w;
            let mut grey = r.k.c.soft;
            grey[3] = 0.5;
            r.k.p.fill(
                Area {
                    w: part(other + ours).max(18.0),
                    ..bar
                },
                9.0,
                grey,
            );
            r.k.p.fill(
                Area {
                    w: part(ours).max(6.0),
                    ..bar
                },
                6.0,
                r.k.c.strong,
            );
            let text = format!(
                "Videos {}    Other {}    Free {}",
                size_text(ours),
                size_text(other),
                size_text(free)
            );
            r.k.soft(
                Area::new(r.x, r.y + 54.0, r.w, 24.0),
                &text,
                13.0,
                Align::Left,
            );
            r.y += 88.0;
        }
        formats(r, "Recording format", &mut self.settings.recording.format);
    }

    fn after(&mut self, r: &mut Rows) {
        r.head("Blur");
        let now = self
            .presets
            .iter()
            .position(|p| *p == self.settings.blur.preset)
            .unwrap_or(0);
        if let Some(i) = r.pick("Preset", "Edit it on the Blur screen.", &self.presets, now) {
            self.settings.blur.preset = self.presets[i].clone();
            self.load_presets();
        }
        r.field(
            "Name ending",
            "Added to blurred videos.",
            &mut self.settings.blur.suffix,
            160.0,
        );
        r.switch(
            "Warn while recording",
            "Blurring at the same time can drop frames.",
            &mut self.settings.blur.warn_while_recording,
        );
        r.head("TikTok export");
        export_rows(r, &mut self.settings);
    }
}

fn export_rows(r: &mut Rows, s: &mut Settings) {
    let e = &mut s.export;
    let text = format!(
        "{:.1} Mbps",
        f64::from(glaze_export::STEP_KBPS * e.bitrate_step) / 1000.0
    );
    r.slide(
        "Bitrate step",
        &text,
        &mut e.bitrate_step,
        (1, glaze_export::STEPS),
        1,
        "",
    );
    r.switch(
        "Blur first",
        "Uses the blur preset, in the same single encode.",
        &mut e.blur,
    );
    r.switch(
        "Audio patch for TikTok",
        "Changes the last four audio packets. Undocumented, may stop working.",
        &mut e.tiktok_patch,
    );
    r.field("Export name ending", "", &mut e.suffix, 160.0);
}

fn formats(r: &mut Rows, title: &str, format: &mut Format) {
    let list = names(&["MP4", "MKV", "MOV"]);
    if let Some(i) = r.pick(title, "", &list, *format as usize) {
        *format = [Format::Mp4, Format::Mkv, Format::Mov][i];
    }
}

fn appearance(r: &mut Rows, s: &mut Settings) {
    let a = &mut s.app;
    r.head("Theme");
    let wide = (r.w - 32.0) / 3.0;
    for (i, (name, theme)) in [
        ("Glaze", Theme::Glaze),
        ("Light", Theme::Light),
        ("Dark", Theme::Dark),
    ]
    .into_iter()
    .enumerate()
    {
        let area = Area::new(r.x + i as f32 * (wide + 16.0), r.y, wide, 110.0);
        let (w, h, pixels) = backdrop(theme);
        r.k.p.image(100 + i as u64, area, 18.0, (w, h), &pixels);
        let ink = if theme == Theme::Light {
            [0.07, 0.1, 0.16, 1.0]
        } else {
            [1.0; 4]
        };
        let style = glaze_ui::glass::Type {
            color: ink,
            ..r.k.style(16.0, 700, Align::Center)
        };
        r.k.p.text(area, name, style);
        if a.theme == theme {
            r.k.p.stroke(area, 18.0, 3.0, r.k.c.focus);
        }
        if r.k.click(&format!("theme {name}"), area, 18.0) {
            a.theme = theme;
        }
    }
    r.y += 126.0;
    r.head("Glass");
    r.switch(
        "See-through",
        "Off makes all panels solid.",
        &mut a.see_through,
    );
    if !a.see_through {
        return;
    }
    r.slide(
        "Frost",
        "How blurred things behind the glass are.",
        &mut a.frost,
        (0, 100),
        5,
        "%",
    );
    r.slide(
        "Tint",
        "More makes text easier to read, less is more see-through.",
        &mut a.smoke,
        (0, 100),
        2,
        "%",
    );
    r.slide(
        "Bending",
        "How strongly the edges refract.",
        &mut a.bend,
        (0, 200),
        10,
        "%",
    );
}

fn video(r: &mut Rows, s: &mut Settings) {
    let v = &mut s.recording;
    r.head("Quality");
    r.field(
        "Resolution",
        "source, 720p to 4320p, or a size such as 1280x720.",
        &mut v.resolution,
        140.0,
    );
    r.slide(
        "Frame rate",
        "Up to your screen's refresh rate makes sense.",
        &mut v.fps,
        (10, 240),
        1,
        " FPS",
    );
    let list = names(&["Constant bitrate", "Variable bitrate", "Constant quality"]);
    if let Some(i) = r.pick("Rate control", "", &list, v.rate_control as usize) {
        v.rate_control = [RateControl::Cbr, RateControl::Vbr, RateControl::Quality][i];
    }
    if v.rate_control == RateControl::Quality {
        r.slide(
            "Quality",
            "Lower is better and larger.",
            &mut v.quality,
            (1, 51),
            1,
            "",
        );
    } else {
        let about = format!("About {} MB per minute.", v.bitrate_mbps * 60 / 8);
        r.slide("Bitrate", &about, &mut v.bitrate_mbps, (2, 300), 1, " Mbps");
    }
    r.head("Encoder");
    let list = names(&["H.264", "HEVC", "AV1"]);
    if let Some(i) = r.pick(
        "Codec",
        "H.264 plays everywhere, HEVC and AV1 are smaller.",
        &list,
        v.codec as usize,
    ) {
        v.codec = [Codec::H264, Codec::Hevc, Codec::Av1][i];
    }
    let list = names(&[
        "Automatic",
        "NVIDIA NVENC",
        "AMD AMF",
        "Intel Quick Sync",
        "Software",
    ]);
    if let Some(i) = r.pick(
        "Encoder",
        "Automatic uses the graphics card of your screen.",
        &list,
        v.encoder as usize,
    ) {
        v.encoder = [
            Encoder::Auto,
            Encoder::Nvenc,
            Encoder::Amf,
            Encoder::Qsv,
            Encoder::Software,
        ][i];
    }
    r.note("Changes restart the replay buffer, which empties it. A running recording keeps its settings until it ends.");
}

fn sounds(r: &mut Rows, s: &mut Settings) {
    r.head("Sound alerts");
    let before = s.sounds.clone();
    r.switch(
        "Allow sounds",
        "Short sounds from Glaze. They are not recorded unless you want it.",
        &mut s.sounds.enabled,
    );
    r.slide(
        "Sound alert volume",
        "",
        &mut s.sounds.volume,
        (0, 150),
        5,
        "%",
    );
    r.switch("When a clip is saved", "", &mut s.sounds.on_clip);
    r.switch(
        "When a recording starts or stops",
        "",
        &mut s.sounds.on_record,
    );
    r.switch("When something fails", "", &mut s.sounds.on_error);
    if r.button("Listen", "", "Play") || (before.on_clip != s.sounds.on_clip) {
        crate::alert::play(&s.sounds, crate::alert::Kind::Clip);
    }
}

fn about(r: &mut Rows) {
    r.head("Glaze");
    r.note(&format!("Version {}. Free software under the GPL-3.0-or-later. No accounts, no uploads, no tracking.", env!("CARGO_PKG_VERSION")));
    r.note(&format!("Built on FFmpeg {} (GPL). Recording ideas from OBS Studio, blur from f0e's blur, export from upflow, glass refraction from liquid-glass-js. NOTICE.md has the details.", glaze_encode::ffmpeg_version()));
    if r.button("Log file", "Useful when something goes wrong.", "Open") {
        system::open(
            &glaze_settings::data_dir()
                .join("glaze.log")
                .to_string_lossy(),
            "",
        );
    }
    if r.button("Settings folder", "Settings, presets and the log.", "Open") {
        system::open(&glaze_settings::data_dir().to_string_lossy(), "");
    }
}

fn clip_sound() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "glaze.exe".into())
}

fn app_source(name: &str) -> AudioSource {
    AudioSource {
        kind: AudioKind::App,
        name: name.into(),
        ..AudioSource::default()
    }
}

fn label(source: &AudioSource) -> String {
    match source.kind {
        AudioKind::System => "Everything you hear".into(),
        AudioKind::Input if source.name.is_empty() => "Microphone".into(),
        AudioKind::App if source.name.eq_ignore_ascii_case(&clip_sound()) => {
            "Glaze clip sound".into()
        }
        AudioKind::App if source.name.eq_ignore_ascii_case("javaw.exe") => {
            "Minecraft (Java)".into()
        }
        AudioKind::App => {
            let stem = source.name.trim_end_matches(".exe");
            let mut letters = stem.chars();
            letters
                .next()
                .map_or_else(String::new, |c| c.to_uppercase().chain(letters).collect())
        }
        AudioKind::Input => source.name.clone(),
    }
}

/// Where the search field starts in the top bar, and where the list of games ends.
pub const SEARCH: (f32, f32) = (110.0, 510.0);

fn side(h: f32) -> Area {
    Area::new(20.0, 20.0, 220.0, h - 40.0)
}

pub fn top(w: f32) -> Area {
    Area::new(256.0, 20.0, w - 276.0, 44.0)
}

/// Everything below the top bar.
fn body(w: f32, h: f32) -> Area {
    Area::new(256.0, 80.0, w - 276.0, h - 100.0)
}

fn left(w: f32, h: f32) -> Area {
    let a = body(w, h);
    Area {
        w: a.w - 306.0,
        ..a
    }
}

fn right(w: f32, h: f32) -> Area {
    let a = body(w, h);
    Area::new(a.x + a.w - 290.0, a.y, 290.0, a.h)
}

fn inner(a: Area) -> Area {
    Area::new(a.x + 24.0, a.y + 12.0, a.w - 36.0, a.h - 24.0)
}

/// The strip, video and audio.
fn recorder_areas(w: f32, h: f32) -> (Area, Area, Area) {
    let a = body(w, h);
    let half = (a.w - 16.0) / 2.0;
    let below = Area::new(a.x, a.y + 124.0, half, a.h - 124.0);
    let next = Area {
        x: a.x + half + 16.0,
        ..below
    };
    (Area { h: 108.0, ..a }, below, next)
}
