//! Blur settings, and reading and writing the formats of f0e's blur and of Smoothie.

use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub blur: bool,
    pub amount: f64,
    pub output_fps: u32,
    pub weighting: String,
    pub gamma: f64,
    pub interpolate: bool,
    /// A frame rate such as `720`, or a factor such as `5x`.
    pub interpolated_fps: String,
    pub method: String,
    pub deduplicate: bool,
    pub encode_preset: String,
    pub quality: u32,
    pub gpu_decoding: bool,
    pub gpu_encoding: bool,
    pub timescale: bool,
    pub input_timescale: f64,
    pub output_timescale: f64,
    pub keep_pitch: bool,
    pub filters: bool,
    pub brightness: f64,
    pub saturation: f64,
    pub contrast: f64,
    pub container: String,
    pub ffmpeg_args: String,
    pub gauss_deviation: f64,
    pub gauss_mean: f64,
    pub gauss_bound: String,
    /// Everything else that was in an imported file, so nothing is lost when it is exported.
    pub other: Vec<(String, String)>,
}

/// The preset from PROMPT.md section 5.3, word for word.
pub const DEFAULT: &str = include_str!("default.cfg");

impl Default for Config {
    fn default() -> Self {
        Self::parse_blur(DEFAULT)
    }
}

fn plain() -> Config {
    Config {
        blur: true,
        amount: 1.0,
        output_fps: 60,
        weighting: "equal".into(),
        gamma: 1.0,
        interpolate: false,
        interpolated_fps: "1200".into(),
        method: "svp".into(),
        deduplicate: false,
        encode_preset: "h264".into(),
        quality: 16,
        gpu_decoding: true,
        gpu_encoding: true,
        timescale: false,
        input_timescale: 1.0,
        output_timescale: 1.0,
        keep_pitch: true,
        filters: false,
        brightness: 1.0,
        saturation: 1.0,
        contrast: 1.0,
        container: "mp4".into(),
        ffmpeg_args: String::new(),
        gauss_deviation: 1.0,
        gauss_mean: 2.0,
        gauss_bound: "[0,2]".into(),
        other: Vec::new(),
    }
}

fn flag(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "y" | "1" => Some(true),
        "false" | "no" | "off" | "n" | "0" => Some(false),
        _ => None,
    }
}

fn put<T: std::str::FromStr>(to: &mut T, value: &str) {
    if let Ok(value) = value.parse() {
        *to = value;
    }
}

fn put_flag(to: &mut bool, value: &str) {
    if let Some(value) = flag(value) {
        *to = value;
    }
}

impl Config {
    /// Recognises the format by its content. Returns the settings and what couldn't be taken over.
    pub fn import(text: &str) -> Result<(Self, Vec<String>), String> {
        let has = |section: &str| text.lines().any(|l| l.trim().eq_ignore_ascii_case(section));
        let (config, mut notes) = if has("[frame blending]") || has("[interpolation]") {
            Self::parse_smoothie(text)
        } else if text.lines().any(|l| {
            let key = l.split(':').next().unwrap_or_default().trim();
            ["blur", "blur amount", "interpolate", "blur output fps"].contains(&key)
                && l.contains(':')
        }) {
            (Self::parse_blur(text), Vec::new())
        } else {
            return Err("This is neither a blur config nor a Smoothie recipe.".into());
        };
        config.check()?;
        if config.interpolate && config.method != "built-in" {
            notes.push(format!(
                "Interpolation with {} isn't available; the built-in one is used, which is slower \
                 and less clean.",
                config.method
            ));
        }
        Ok((config, notes))
    }

    pub fn check(&self) -> Result<(), String> {
        if !(1..=1000).contains(&self.output_fps) {
            return Err(format!("Output FPS {} is outside 1-1000.", self.output_fps));
        }
        if !(0.0..=10.0).contains(&self.amount) {
            return Err(format!("Blur amount {} is outside 0-10.", self.amount));
        }
        if !(0.1..=10.0).contains(&self.gamma) {
            return Err(format!("Gamma {} is outside 0.1-10.", self.gamma));
        }
        if !(0.01..=100.0).contains(&self.input_timescale)
            || !(0.01..=100.0).contains(&self.output_timescale)
        {
            return Err("A timescale is outside 0.01-100.".into());
        }
        crate::weights::weights(self, 3).map(|_| ())
    }

    fn parse_blur(text: &str) -> Self {
        let mut c = plain();
        // A concise export leaves out `deduplicate` only when it is off.
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match key {
                "blur" => put_flag(&mut c.blur, value),
                "blur amount" => put(&mut c.amount, value),
                "blur output fps" => put(&mut c.output_fps, value),
                "blur weighting" => c.weighting = value.replace(' ', ""),
                "blur gamma" => put(&mut c.gamma, value),
                "interpolate" => put_flag(&mut c.interpolate, value),
                "interpolated fps" => c.interpolated_fps = value.into(),
                "interpolation method" => c.method = value.into(),
                "deduplicate" => put_flag(&mut c.deduplicate, value),
                "encode preset" => c.encode_preset = value.into(),
                "quality" => put(&mut c.quality, value),
                "gpu decoding" => put_flag(&mut c.gpu_decoding, value),
                "gpu encoding" => put_flag(&mut c.gpu_encoding, value),
                "timescale" => put_flag(&mut c.timescale, value),
                "input timescale" => put(&mut c.input_timescale, value),
                "output timescale" => put(&mut c.output_timescale, value),
                "adjust timescaled audio pitch" => {
                    let mut changes = !c.keep_pitch;
                    put_flag(&mut changes, value);
                    c.keep_pitch = !changes;
                }
                "filters" => put_flag(&mut c.filters, value),
                "brightness" => put(&mut c.brightness, value),
                "saturation" => put(&mut c.saturation, value),
                "contrast" => put(&mut c.contrast, value),
                "video container" => c.container = value.into(),
                "custom ffmpeg filters" => c.ffmpeg_args = value.into(),
                "blur weighting gaussian std dev" => put(&mut c.gauss_deviation, value),
                "blur weighting gaussian mean" => put(&mut c.gauss_mean, value),
                "blur weighting gaussian bound" => c.gauss_bound = value.replace(' ', ""),
                "" => {}
                _ => c.other.push((key.into(), value.into())),
            }
        }
        c
    }

    fn parse_smoothie(text: &str) -> (Self, Vec<String>) {
        let mut c = Self {
            blur: false,
            ..plain()
        };
        let (mut section, mut notes) = (String::new(), Vec::new());
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.to_ascii_lowercase();
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            match (section.as_str(), key.as_str()) {
                ("frame blending", "enabled") => put_flag(&mut c.blur, value),
                ("frame blending", "fps") => put(&mut c.output_fps, value),
                ("frame blending", "intensity") => put(&mut c.amount, value),
                ("frame blending", "weighting") => c.weighting = value.replace(' ', ""),
                ("frame blending", "bright blend") => {
                    if flag(value) == Some(true) {
                        c.gamma = 2.0;
                    }
                }
                ("interpolation", "enabled") => put_flag(&mut c.interpolate, value),
                ("interpolation", "fps") => c.interpolated_fps = value.into(),
                ("output", "enc args") => c.ffmpeg_args = value.into(),
                ("output", "container") => {
                    c.container = value.trim_start_matches('.').to_ascii_lowercase();
                }
                ("timescale", "in") => put(&mut c.input_timescale, value),
                ("timescale", "out") => put(&mut c.output_timescale, value),
                ("color grading", "enabled") => put_flag(&mut c.filters, value),
                ("color grading", "brightness") => put(&mut c.brightness, value),
                ("color grading", "saturation") => put(&mut c.saturation, value),
                ("color grading", "contrast") => put(&mut c.contrast, value),
                ("miscellaneous", "dedup threshold") => {
                    c.deduplicate = value.parse::<f64>().is_ok_and(|v| v > 0.0);
                }
                ("flowblur" | "artifact masking" | "lut" | "pre-interp", "enabled") => {
                    if flag(value) == Some(true) {
                        notes.push(format!(
                            "Smoothie's {section} isn't supported and is skipped."
                        ));
                    }
                }
                _ => c
                    .other
                    .push((format!("smoothie {section} {key}"), value.into())),
            }
        }
        c.timescale = c.input_timescale != 1.0 || c.output_timescale != 1.0;
        (c, notes)
    }

    /// In the format of f0e's blur.
    pub fn to_text(&self) -> String {
        let mut s = String::from("[blur v2.45]\n");
        let mut section = |name: &str, rows: &[(&str, String)]| {
            let _ = write!(s, "\n- {name}\n");
            for (key, value) in rows {
                let _ = writeln!(s, "{key}: {value}");
            }
        };
        section(
            "blur",
            &[
                ("blur", self.blur.to_string()),
                ("blur amount", self.amount.to_string()),
                ("blur output fps", self.output_fps.to_string()),
                ("blur weighting", self.weighting.clone()),
                ("blur gamma", self.gamma.to_string()),
            ],
        );
        section(
            "interpolation",
            &[
                ("interpolate", self.interpolate.to_string()),
                ("interpolated fps", self.interpolated_fps.clone()),
                ("interpolation method", self.method.clone()),
            ],
        );
        section(
            "deduplication",
            &[("deduplicate", self.deduplicate.to_string())],
        );
        section(
            "rendering",
            &[
                ("encode preset", self.encode_preset.clone()),
                ("quality", self.quality.to_string()),
            ],
        );
        section(
            "gpu acceleration",
            &[
                ("gpu decoding", self.gpu_decoding.to_string()),
                ("gpu encoding", self.gpu_encoding.to_string()),
            ],
        );
        section(
            "timescale",
            &[
                ("timescale", self.timescale.to_string()),
                ("input timescale", self.input_timescale.to_string()),
                ("output timescale", self.output_timescale.to_string()),
                (
                    "adjust timescaled audio pitch",
                    (!self.keep_pitch).to_string(),
                ),
            ],
        );
        section(
            "filters",
            &[
                ("filters", self.filters.to_string()),
                ("brightness", self.brightness.to_string()),
                ("saturation", self.saturation.to_string()),
                ("contrast", self.contrast.to_string()),
            ],
        );
        let mut rows = vec![
            ("video container", self.container.clone()),
            ("custom ffmpeg filters", self.ffmpeg_args.clone()),
            (
                "blur weighting gaussian std dev",
                self.gauss_deviation.to_string(),
            ),
            ("blur weighting gaussian mean", self.gauss_mean.to_string()),
            ("blur weighting gaussian bound", self.gauss_bound.clone()),
        ];
        // blur only reads the advanced values when this is on.
        if !self.other.iter().any(|(k, _)| k == "advanced") {
            rows.insert(0, ("advanced", "true".into()));
        }
        rows.extend(self.other.iter().map(|(k, v)| (k.as_str(), v.clone())));
        section("advanced", &rows);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_preset_is_read_as_the_spec_says() {
        let c = Config::default();
        assert!(c.blur && c.interpolate && !c.deduplicate);
        assert_eq!(
            (c.output_fps, c.gamma, &*c.weighting),
            (60, 2.0, "ascending")
        );
        assert_eq!(&*c.interpolated_fps, "720");
        assert!(c.ffmpeg_args.starts_with("-c:v hevc_nvenc") && c.ffmpeg_args.ends_with("hvc1"));
        assert!(c.other.iter().any(|(k, _)| k == "rife model"));
    }

    #[test]
    fn blur_text_survives_a_round_trip() {
        let c = Config::default();
        let (again, _) = Config::import(&c.to_text()).unwrap();
        assert_eq!(again, c);
    }

    #[test]
    fn smoothie_recipes_are_translated() {
        let text = "[interpolation]\nenabled: yes\nfps: 1920\n[frame blending]\nenabled: yes\n\
                    fps: 60\nintensity: 1.5\nweighting: gaussian_sym\nbright blend: yes\n\
                    [flowblur]\nenabled: yes\n[output]\nenc args: -c:v hevc_nvenc -qp 0\n\
                    container: .MP4\n[timescale]\nin: 1.0\nout: 0.5\n";
        let (c, notes) = Config::import(text).unwrap();
        assert_eq!(
            (c.blur, c.output_fps, c.amount, c.gamma),
            (true, 60, 1.5, 2.0)
        );
        assert_eq!(
            (&*c.container, &*c.ffmpeg_args),
            ("mp4", "-c:v hevc_nvenc -qp 0")
        );
        assert!(c.timescale && c.interpolate);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(Config::import("hello: world").is_err());
    }
}
