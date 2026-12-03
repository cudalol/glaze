//! Typed settings, stored as TOML in `%APPDATA%\<APP_NAME>\settings.toml`.

use serde::{Deserialize, Serialize};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// The product name. Change it here only.
pub const APP_NAME: &str = "Glaze";

const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Schema version, so later releases can migrate old files.
    pub version: u32,
    pub source: Source,
    pub recording: Recording,
    pub audio: Audio,
    pub clip: Clip,
    pub app: App,
    pub sounds: Sounds,
    pub storage: Storage,
    pub blur: Blur,
    pub export: Export,
    pub hotkeys: Hotkeys,
}

/// What is captured. A window is remembered by what stays the same when its app restarts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    /// Used when `window_exe` is empty. 0 is the first monitor.
    pub monitor: u32,
    pub window_exe: String,
    pub window_class: String,
    pub window_title: String,
    pub method: Method,
    /// Windows has to support hiding it; DXGI capture never includes it.
    pub hide_cursor: bool,
}

/// How monitors are captured. Windows always use WGC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    #[default]
    Auto,
    Wgc,
    Dxgi,
}

/// `source`, a height such as `1080p`, or an exact size such as `1280x720`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Resolution {
    #[default]
    Source,
    Height(u32),
    Custom(u32, u32),
}

impl Resolution {
    pub fn parse(text: &str) -> Result<Self, String> {
        let invalid =
            || format!("resolution \"{text}\" is not source, 720p-4320p or a size like 1280x720");
        let ok = |n: &u32| (128..=8192).contains(n) && n.is_multiple_of(2);
        let number = |t: &str| t.parse::<u32>().ok().filter(ok).ok_or_else(invalid);
        if text == "source" {
            Ok(Self::Source)
        } else if let Some(height) = text.strip_suffix('p') {
            Ok(Self::Height(number(height)?))
        } else {
            let (w, h) = text.split_once('x').ok_or_else(invalid)?;
            Ok(Self::Custom(number(w)?, number(h)?))
        }
    }

    /// The video size for a source, always even because 4:2:0 video needs that.
    pub fn apply(self, width: u32, height: u32) -> (u32, u32) {
        let even = |n: u32| (n & !1).max(2);
        match self {
            Self::Source => (even(width), even(height)),
            Self::Height(h) => {
                let w = (u64::from(width) * u64::from(h) + u64::from(height) / 2)
                    / u64::from(height.max(1));
                (even(w as u32), h)
            }
            Self::Custom(w, h) => (w, h),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RateControl {
    /// Constant bitrate.
    Cbr,
    /// Variable bitrate with a peak of 1.5 times the target.
    Vbr,
    /// Constant quality; `quality` decides and the bitrate is ignored.
    Quality,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoder {
    /// The encoder of the GPU that captures, or software when that can't be used.
    Auto,
    Nvenc,
    Amf,
    Qsv,
    Software,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recording {
    /// See [`Resolution`].
    pub resolution: String,
    pub fps: u32,
    pub rate_control: RateControl,
    pub bitrate_mbps: u32,
    /// For `rate_control = "quality"`: 1 (best) to 51.
    pub quality: u32,
    pub encoder: Encoder,
    /// Clips use the same codec, frame rate and bitrate, because both share one encoder.
    pub codec: Codec,
    pub format: Format,
    /// Empty means `Videos\<APP_NAME>` in the user profile.
    pub output_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
    #[default]
    Glaze,
}

/// The window itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct App {
    pub theme: Theme,
    /// Off makes every panel solid.
    pub see_through: bool,
    /// In percent: how blurred, how dark and how strongly bent the glass is.
    pub frost: u32,
    pub smoke: u32,
    pub bend: u32,
    pub autostart: bool,
    pub start_minimized: bool,
    pub focus_after_game: bool,
    pub quit_on_close: bool,
    pub keep_on_top: bool,
}

impl Default for App {
    fn default() -> Self {
        Self {
            theme: Theme::Glaze,
            see_through: true,
            frost: 55,
            smoke: 62,
            bend: 100,
            autostart: false,
            start_minimized: false,
            focus_after_game: false,
            quit_on_close: false,
            keep_on_top: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sounds {
    pub enabled: bool,
    /// In percent, 0-150.
    pub volume: u32,
    pub on_clip: bool,
    pub on_record: bool,
    pub on_error: bool,
}

impl Default for Sounds {
    fn default() -> Self {
        Self {
            enabled: true,
            volume: 100,
            on_clip: true,
            on_record: true,
            on_error: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    /// 0 means no limit. Above it, the oldest clips go to the Recycle Bin.
    pub limit_gb: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AfterClip {
    #[default]
    Nothing,
    Blur,
    Tiktok,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blur {
    /// Name of the chosen preset in `%APPDATA%\\Glaze\\presets`.
    pub preset: String,
    pub after_clip: AfterClip,
    pub suffix: String,
    pub warn_while_recording: bool,
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            preset: "DEFAULT".into(),
            after_clip: AfterClip::Nothing,
            suffix: " - blur".into(),
            warn_while_recording: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Export {
    /// 1-7 times 16,617 kbps.
    pub bitrate_step: u32,
    pub tiktok_patch: bool,
    pub blur: bool,
    pub suffix: String,
}

impl Default for Export {
    fn default() -> Self {
        Self {
            bitrate_step: 1,
            tiktok_patch: true,
            blur: false,
            suffix: " - TikTok".into(),
        }
    }
}

/// Sound in recordings and clips. Changed with `glaze audio`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Audio {
    pub enabled: bool,
    /// For each track.
    pub bitrate_kbps: u32,
    pub sources: Vec<AudioSource>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioKind {
    System,
    Input,
    App,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSource {
    pub kind: AudioKind,
    /// The input's name (empty for the default one) or the program's file name.
    pub name: String,
    /// In percent, 0-200.
    pub volume: u32,
    pub muted: bool,
    /// Every source is in the mix on track 1. With 2-6 it also gets that track for itself.
    pub track: u32,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            enabled: true,
            bitrate_kbps: 192,
            sources: vec![AudioSource::default()],
        }
    }
}

impl Default for AudioSource {
    fn default() -> Self {
        Self {
            kind: AudioKind::System,
            name: String::new(),
            volume: 100,
            muted: false,
            track: 1,
        }
    }
}

impl Audio {
    pub fn validate(&self) -> Result<(), String> {
        if !(64..=320).contains(&self.bitrate_kbps) {
            return Err(format!(
                "audio bitrate {} kbps is outside 64-320",
                self.bitrate_kbps
            ));
        }
        for (i, source) in self.sources.iter().enumerate() {
            if source.volume > 200 {
                return Err(format!("volume {} is above 200%", source.volume));
            }
            if !(1..=6).contains(&source.track) {
                return Err(format!("audio track {} is outside 1-6", source.track));
            }
            if source.kind == AudioKind::App && source.name.is_empty() {
                return Err("an audio source needs a program name".into());
            }
            if source.track > 1 && self.sources[..i].iter().any(|s| s.track == source.track) {
                return Err(format!("two sources use audio track {}", source.track));
            }
            if self.sources[..i]
                .iter()
                .any(|s| s.kind == source.kind && s.name.eq_ignore_ascii_case(&source.name))
            {
                return Err("this audio source is already there".into());
            }
        }
        Ok(())
    }
}

/// The replay buffer and the clips saved from it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clip {
    /// Turn the replay buffer on when the window app starts.
    pub enabled: bool,
    pub seconds: u32,
    pub format: Format,
    /// The buffer never grows past this, even if that makes clips shorter.
    pub memory_mb: u32,
    /// Show a message on screen when something is saved, started or stopped. Never recorded.
    pub toast: bool,
}

/// Global hotkeys, such as `Alt+F10` or `Ctrl+Shift+C`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub save_clip: String,
    pub record: String,
    pub replay: String,
}

/// File format of finished videos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Mp4,
    Mkv,
    Mov,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Mov => "mov",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            source: Source::default(),
            recording: Recording::default(),
            audio: Audio::default(),
            clip: Clip::default(),
            app: App::default(),
            sounds: Sounds::default(),
            storage: Storage::default(),
            blur: Blur::default(),
            export: Export::default(),
            hotkeys: Hotkeys::default(),
        }
    }
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            enabled: false,
            seconds: 60,
            format: Format::Mp4,
            memory_mb: 1024,
            toast: true,
        }
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            save_clip: "Alt+F10".into(),
            record: "Alt+F9".into(),
            replay: "Alt+F8".into(),
        }
    }
}

/// A hotkey as Windows wants it: `MOD_*` flags and a virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub key: u32,
}

impl Hotkey {
    /// Takes modifiers plus any key or mouse button except Esc and the two main buttons.
    pub fn parse(text: &str) -> Result<Self, String> {
        let invalid = || format!("\"{text}\" is not a hotkey; use something like Alt+F10");
        let (mut modifiers, mut key) = (0, None);
        for part in text.split('+').map(|p| p.trim().to_ascii_uppercase()) {
            match part.as_str() {
                "ALT" => modifiers |= 1,
                "CTRL" => modifiers |= 2,
                "SHIFT" => modifiers |= 4,
                "WIN" => modifiers |= 8,
                _ if key.is_some() => return Err(invalid()),
                other => {
                    let code = (0..=255)
                        .find(|c| Self::usable(*c) && Self::name(*c).eq_ignore_ascii_case(other));
                    key = Some(code.ok_or_else(invalid)?);
                }
            }
        }
        let key = key.ok_or_else(invalid)?;
        Ok(Self { modifiers, key })
    }

    /// False for codes without a key, modifiers, Esc and the left and right mouse button.
    pub fn usable(code: u32) -> bool {
        !matches!(code, 0..=3 | 7 | 0x10..=0x12 | 0x1B | 0x5B | 0x5C | 0xA0..=0xA5 | 0xE7 | 0xFF..)
    }

    fn name(code: u32) -> String {
        if let Some((_, name)) = KEYS.iter().find(|(c, _)| *c == code) {
            return (*name).into();
        }
        match code {
            0x30..=0x39 | 0x41..=0x5A => char::from(code as u8).into(),
            0x60..=0x69 => format!("Num{}", code - 0x60),
            0x70..=0x87 => format!("F{}", code - 0x6F),
            // Keys that differ between keyboard layouts, media keys and rare ones.
            _ => format!("Key{code:02X}"),
        }
    }
}

const KEYS: [(u32, &str); 29] = [
    (0x04, "Mouse3"),
    (0x05, "Mouse4"),
    (0x06, "Mouse5"),
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x0C, "Clear"),
    (0x0D, "Enter"),
    (0x13, "Pause"),
    (0x14, "CapsLock"),
    (0x20, "Space"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2C, "PrintScreen"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x5D, "Menu"),
    (0x6A, "NumMultiply"),
    (0x6B, "NumPlus"),
    (0x6D, "NumMinus"),
    (0x6E, "NumComma"),
    (0x6F, "NumDivide"),
    (0x90, "NumLock"),
    (0x91, "ScrollLock"),
];

/// The text the settings file uses; `parse` reads it.
impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (flag, name) in [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+"), (8, "Win+")] {
            if self.modifiers & flag != 0 {
                f.write_str(name)?;
            }
        }
        f.write_str(&Self::name(self.key))
    }
}

impl Hotkeys {
    /// Save clip, record, replay.
    pub fn parse(&self) -> Result<[Hotkey; 3], String> {
        let keys = [
            Hotkey::parse(&self.save_clip)?,
            Hotkey::parse(&self.record)?,
            Hotkey::parse(&self.replay)?,
        ];
        if keys[0] == keys[1] || keys[0] == keys[2] || keys[1] == keys[2] {
            return Err("two actions use the same hotkey".into());
        }
        Ok(keys)
    }
}

impl Default for Recording {
    fn default() -> Self {
        Self {
            resolution: "source".into(),
            fps: 60,
            rate_control: RateControl::Vbr,
            bitrate_mbps: 20,
            quality: 23,
            encoder: Encoder::Auto,
            codec: Codec::H264,
            format: Format::Mp4,
            output_dir: PathBuf::new(),
        }
    }
}

impl Recording {
    /// Checks the ranges from PROMPT.md section 4.1.
    pub fn validate(&self) -> Result<(), String> {
        Resolution::parse(&self.resolution)?;
        if !(1..=51).contains(&self.quality) {
            return Err(format!("quality {} is outside 1-51", self.quality));
        }
        if self.codec == Codec::Av1 && self.format == Format::Mov {
            return Err("AV1 can't be stored in mov; use mp4 or mkv".into());
        }
        if !(1..=240).contains(&self.fps) {
            return Err(format!("frame rate {} is outside 1-240", self.fps));
        }
        if !(2..=300).contains(&self.bitrate_mbps) {
            return Err(format!(
                "bitrate {} Mbps is outside 2-300",
                self.bitrate_mbps
            ));
        }
        Ok(())
    }

    pub fn resolved_output_dir(&self) -> PathBuf {
        if self.output_dir.as_os_str().is_empty() {
            PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                .join("Videos")
                .join(APP_NAME)
        } else {
            self.output_dir.clone()
        }
    }
}

/// `%APPDATA%\<APP_NAME>`: settings and logs.
pub fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(APP_NAME)
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        self.recording.validate()?;
        self.audio.validate()?;
        let a = &self.app;
        if a.frost > 100 || a.smoke > 100 || a.bend > 200 {
            return Err("a glass setting is out of range".into());
        }
        if self.sounds.volume > 150 {
            return Err(format!("sound volume {} is above 150%", self.sounds.volume));
        }
        if !(1..=7).contains(&self.export.bitrate_step) {
            return Err("the export bitrate step is outside 1-7".into());
        }
        if self.recording.codec == Codec::Av1 && self.clip.format == Format::Mov {
            return Err("AV1 clips can't be stored in mov; set clip.format to mp4 or mkv".into());
        }
        if !(15..=600).contains(&self.clip.seconds) {
            return Err(format!(
                "clip length {} s is outside 15-600",
                self.clip.seconds
            ));
        }
        if !(64..=16_384).contains(&self.clip.memory_mb) {
            return Err(format!(
                "clip memory {} MB is outside 64-16384",
                self.clip.memory_mb
            ));
        }
        self.hotkeys.parse().map(|_| ())
    }

    /// Changes one value by name, such as `clip.format` to `mkv`, and checks the result.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let unknown = || format!("there is no setting called {name}");
        let mut table = toml::Table::try_from(&*self).map_err(|e| e.to_string())?;
        let (section, key) = name.split_once('.').ok_or_else(unknown)?;
        let slot = table
            .get_mut(section)
            .and_then(|s| s.get_mut(key))
            .ok_or_else(unknown)?;
        let bad = || format!("{name} can't be \"{value}\"");
        *slot = match slot {
            toml::Value::Integer(_) => value.parse::<i64>().map_err(|_| bad())?.into(),
            toml::Value::Boolean(_) => value.parse::<bool>().map_err(|_| bad())?.into(),
            _ => value.into(),
        };
        let changed: Self = table.try_into().map_err(|e| format!("{}: {e}", bad()))?;
        changed.validate()?;
        *self = changed;
        Ok(())
    }

    /// Missing file gives defaults. An unusable one is kept as `.bad`, never overwritten.
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let reason = match toml::from_str::<Self>(&text) {
            Ok(s) if s.version > VERSION => format!("version {} is newer than this app", s.version),
            Ok(s) => match s.validate() {
                Ok(()) => return Ok(s),
                Err(e) => e,
            },
            Err(e) => e.to_string(),
        };
        let backup = path.with_extension("toml.bad");
        fs::rename(path, &backup)?;
        tracing::warn!(%reason, backup = %backup.display(), "settings rejected, using defaults");
        Ok(Self::default())
    }

    /// Writes to a temporary file and renames, so a crash can't leave half a file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{APP_NAME}-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn round_trip_and_partial_file() {
        let path = temp("ok.toml");
        let mut s = Settings::default();
        s.recording.fps = 144;
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);

        fs::write(&path, "[recording]\nfps = 30\n").unwrap();
        let partial = Settings::load(&path).unwrap();
        assert_eq!(
            (partial.recording.fps, partial.recording.bitrate_mbps),
            (30, 20)
        );
    }

    #[test]
    fn set_changes_one_value_and_rejects_bad_ones() {
        let mut s = Settings::default();
        assert_eq!(
            (s.recording.format, s.clip.format),
            (Format::Mp4, Format::Mp4)
        );
        s.set("clip.format", "mkv").unwrap();
        s.set("clip.seconds", "30").unwrap();
        s.set("hotkeys.save_clip", "Ctrl+Shift+C").unwrap();
        assert_eq!(
            (s.recording.format, s.clip.format, s.clip.seconds),
            (Format::Mp4, Format::Mkv, 30)
        );
        let before = s.clone();
        for (name, value) in [
            ("clip.format", "avi"),
            ("clip.seconds", "5"),
            ("clip.nothing", "1"),
            ("version", "2"),
            ("hotkeys.record", "Alt+F8"),
            ("hotkeys.record", "Esc"),
        ] {
            assert!(s.set(name, value).is_err(), "{name} = {value}");
        }
        assert_eq!(s, before);
    }

    #[test]
    fn resolutions_keep_the_aspect_ratio_and_stay_even() {
        let size = |text: &str, w, h| Resolution::parse(text).map(|r| r.apply(w, h));
        assert_eq!(size("source", 1921, 1081), Ok((1920, 1080)));
        assert_eq!(size("1080p", 2560, 1440), Ok((1920, 1080)));
        assert_eq!(size("2160p", 2560, 1440), Ok((3840, 2160)));
        assert_eq!(size("720p", 3440, 1440), Ok((1720, 720)));
        assert_eq!(size("1080p", 854, 480), Ok((1922, 1080)));
        assert_eq!(size("1280x720", 500, 900), Ok((1280, 720)));
        for bad in [
            "", "p", "1080", "1081p", "0p", "9000p", "1280x", "x720", "-2p",
        ] {
            assert!(size(bad, 1920, 1080).is_err(), "{bad}");
        }
    }

    #[test]
    fn audio_sources_are_checked_and_kept() {
        let mut s = Settings::default();
        let app = |name: &str, track| AudioSource {
            kind: AudioKind::App,
            name: name.into(),
            track,
            ..AudioSource::default()
        };
        s.audio.sources.push(app("javaw.exe", 2));
        s.validate().unwrap();
        let path = temp("audio.toml");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        s.set("audio.enabled", "false").unwrap();
        for bad in [
            app("JAVAW.exe", 1),
            app("a.exe", 2),
            app("a.exe", 7),
            app("", 1),
        ] {
            let mut s = s.clone();
            s.audio.sources.push(bad);
            assert!(s.validate().is_err());
        }
    }

    #[test]
    fn av1_is_rejected_in_mov() {
        let mut s = Settings::default();
        s.set("recording.codec", "av1").unwrap();
        assert!(s.set("recording.format", "mov").is_err());
        assert!(s.set("clip.format", "mov").is_err());
        assert!(s.set("recording.resolution", "big").is_err());
        s.set("source.method", "dxgi").unwrap();
        s.set("source.hide_cursor", "true").unwrap();
        s.set("recording.rate_control", "quality").unwrap();
    }

    #[test]
    fn hotkeys_map_to_windows_codes() {
        let key = |text| Hotkey::parse(text).map(|k| (k.modifiers, k.key));
        assert_eq!(key("Alt+F10"), Ok((1, 0x79)));
        assert_eq!(key("ctrl + shift + c"), Ok((6, 0x43)));
        assert_eq!(key("F8"), Ok((0, 0x77)));
        for bad in [
            "", "Alt", "Alt+F25", "Esc", "Alt+A+B", "Alt+?", "Key01", "Key1B",
        ] {
            assert!(key(bad).is_err(), "{bad}");
        }
        for code in 0..=255 {
            let hotkey = Hotkey {
                modifiers: 3,
                key: code,
            };
            let fine = Hotkey::usable(code);
            assert_eq!(
                Hotkey::parse(&hotkey.to_string()).ok(),
                fine.then_some(hotkey)
            );
        }
    }

    #[test]
    fn rejected_file_is_kept_as_backup() {
        for (name, text) in [
            ("broken.toml", "not = [toml"),
            ("range.toml", "[recording]\nfps = 999\n"),
            ("newer.toml", "version = 99\n"),
        ] {
            let path = temp(name);
            fs::write(&path, text).unwrap();
            assert_eq!(Settings::load(&path).unwrap(), Settings::default());
            let backup = fs::read_to_string(path.with_extension("toml.bad")).unwrap();
            assert_eq!(backup, text);
        }
    }
}
