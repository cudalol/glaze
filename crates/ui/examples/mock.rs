//! Draws the CAPTURE screen with made-up data, to judge the look before building it.
//! Arguments: output path, scale.

use glaze_ui::{
    Grid, Metrics, Rect, Renderer, Scene, Sprite, Style,
    grid::{ALERT, FOCUS, LABEL, STRONG, TEXT},
    ink,
};

const W: i32 = 128;
const H: i32 = 40;
/// Where the settings column starts.
const SIDE: i32 = 90;

fn control(grid: &mut Grid, y: i32, label: &str, value: &str, focused: bool) {
    let (x, w) = (SIDE + 13, W - SIDE - 16);
    grid.text(SIDE + 3, y, 10, label, LABEL);
    grid.fill(Rect::new(x, y, w, 1), ink::CONTROL);
    let style = if focused { FOCUS } else { TEXT };
    grid.text(x + 1, y, 1, "<", if focused { FOCUS } else { LABEL });
    grid.text(x + 3, y, w - 6, value, style);
    grid.text_right(x + w - 1, y, ">", if focused { FOCUS } else { LABEL });
}

fn source(grid: &mut Grid, y: i32, on: bool, name: &str, level: usize, volume: &str) {
    grid.text(SIDE + 3, y, 3, if on { "[x]" } else { "[ ]" }, TEXT);
    grid.text(SIDE + 7, y, 12, name, if on { TEXT } else { LABEL });
    let bar: String = (0..10)
        .map(|i| if i < level { '\u{2593}' } else { '\u{2591}' })
        .collect();
    let quiet = Style {
        ink: ink::FRAME,
        bold: false,
    };
    grid.text(SIDE + 20, y, 10, &bar, if on { TEXT } else { quiet });
    grid.text_right(W - 3, y, volume, LABEL);
}

/// A made-up landscape: sky, sun, hills and a tower. Returns brightness 0-1.
fn landscape(x: f32, y: f32) -> f32 {
    let noise = |x: f32, y: f32| ((x * 127.1 + y * 311.7).sin() * 43_758.547).fract().abs();
    let hill = 0.62 + (x * 5.0).sin() * 0.05 + (x * 13.0 + 1.0).sin() * 0.025;
    let near = 0.80 + (x * 7.0 + 2.0).sin() * 0.04;
    if (0.60..0.645).contains(&x) && y > 0.30 && y < near {
        return if ((y * 26.0) as i32 + (x * 160.0) as i32) % 3 == 0 {
            0.25
        } else {
            0.55
        };
    }
    if y > near {
        return 0.30 + noise((x * 168.0).floor(), (y * 52.0).floor()) * 0.35;
    }
    if y > hill {
        return 0.16 + (y - hill) * 0.7 + noise((x * 84.0).floor(), (y * 52.0).floor()) * 0.08;
    }
    let sun = ((x - 0.30) * 1.75).hypot(y - 0.30);
    if sun < 0.11 {
        return 0.98;
    }
    let cloud = ((x * 9.0 + y * 22.0).sin() + (x * 21.0 - y * 9.0).sin()) * 0.5;
    (0.05 + (0.34 - sun).max(0.0) * 0.8 + (cloud - 0.45).max(0.0) * 0.5).min(0.8)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("output path");
    let scale: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let mut g = Grid::new(W, H);

    // Title bar: name, screens, window buttons.
    g.text(3, 1, 12, "GLAZE", STRONG);
    let mut x = 20;
    for (i, name) in ["CAPTURE", "LIBRARY", "BLUR", "EXPORT", "SETTINGS"]
        .iter()
        .enumerate()
    {
        let width = name.chars().count() as i32;
        g.text(x, 1, width, name, if i == 0 { FOCUS } else { LABEL });
        if i == 0 {
            g.text(x, 2, width, &"\u{2500}".repeat(width as usize), FOCUS);
        }
        x += width + 4;
    }
    for (i, button) in ["_", "\u{25A1}", "\u{00D7}"].iter().enumerate() {
        g.text(W - 13 + i as i32 * 4, 1, 1, button, LABEL);
    }

    g.fill(Rect::new(2, 3, SIDE - 4, 26), ink::WELL);

    // Settings column, one tone up, no frames.
    g.fill(Rect::new(SIDE, 3, W - SIDE, H - 3), ink::PANEL);
    g.text(SIDE + 3, 4, 20, "VIDEO", STRONG);
    control(&mut g, 6, "Source", "Minecraft 1.21.11", false);
    control(&mut g, 8, "Size", "Source 2560x1440", false);
    control(&mut g, 10, "FPS", "240", true);
    control(&mut g, 12, "Codec", "HEVC", false);
    control(&mut g, 14, "Encoder", "Auto (NVENC)", false);
    g.text(SIDE + 3, 16, 10, "Bitrate", LABEL);
    let x = SIDE + 13;
    g.text(x, 16, 13, &"\u{2588}".repeat(7), TEXT);
    let rest = Style {
        ink: ink::FRAME,
        bold: false,
    };
    g.text(x + 7, 16, 8, &"\u{2588}".repeat(8), rest);
    g.text_right(W - 3, 16, "60 Mbps", TEXT);
    g.text(SIDE + 13, 17, 24, "450 MB a minute", LABEL);

    g.text(SIDE + 3, 20, 20, "AUDIO", STRONG);
    source(&mut g, 22, true, "javaw.exe", 7, "100%");
    source(&mut g, 24, true, "Discord.exe", 3, "80%");
    source(&mut g, 26, false, "Spotify.exe", 0, "100%");
    g.text(SIDE + 3, 28, 24, "+ Add a source", LABEL);

    // One filled action.
    let button = Rect::new(SIDE + 3, 33, W - SIDE - 6, 3);
    g.fill(button, ink::BONE);
    let dark = Style {
        ink: ink::VOID,
        bold: true,
    };
    g.text(button.x + 3, 34, 20, "Save clip", dark);
    g.text_right(button.x + button.w - 3, 34, "Alt+F10", dark);
    g.text(SIDE + 3, 37, 18, "Stop recording", TEXT);
    g.text_right(W - 3, 37, "Alt+F9", LABEL);

    // Replay strip: one column per second, brightness by how much happened.
    g.text(3, 30, 30, "Last 60 seconds", LABEL);
    g.text_right(SIDE - 3, 30, "450 MB in memory", LABEL);
    let shades = ['\u{2591}', '\u{2592}', '\u{2593}', '\u{2588}'];
    let strip = SIDE - 6;
    for column in 0..strip {
        let second = column as f32 / strip as f32 * 60.0;
        let fight =
            (-(second - 22.0).powi(2) / 26.0).exp() + (-(second - 49.0).powi(2) / 14.0).exp();
        let activity = 0.12 + fight * 0.85 + (second.floor() * 2.3).sin() * 0.08;
        let shade = shades[((activity * 4.0) as usize).min(3)];
        for y in [31, 32] {
            g.text(3 + column, y, 1, &shade.to_string(), TEXT);
        }
    }

    // Status: large numbers, small labels.
    g.text(3, 35, 20, "\u{25CF} RECORDING", ALERT);
    g.headline(3, 36, "00:12:41", STRONG);
    for (x, label, value) in [
        (30, "FPS", "240"),
        (46, "DROPPED", "0"),
        (60, "CPU", "0.6%"),
    ] {
        g.text(x, 35, 12, label, LABEL);
        g.headline(x, 36, value, STRONG);
    }
    g.text(3, 38, 70, "javaw_2026-12-02_21-14-07.mp4", LABEL);

    let mut renderer = {
        let m = Metrics::new(scale);
        Renderer::in_memory(((W * m.w) as u32, (H * m.h) as u32), scale).expect("renderer")
    };
    let (cell, small) = (renderer.cell(), renderer.small_cell());
    let ramp: Vec<char> = " .:-=+*#%@".chars().collect();
    let (left, top) = (3 * cell.w, 4 * cell.h);
    let (wide, high) = ((SIDE - 6) * cell.w / small.w, 25 * cell.h / small.h);
    let mut sprites = Vec::new();
    for y in 0..high {
        for x in 0..wide {
            let light = landscape(x as f32 / wide as f32, y as f32 / high as f32).clamp(0.0, 1.0);
            let glyph = ramp[((light * 10.0) as usize).min(9)];
            if glyph != ' ' {
                sprites.push(Sprite {
                    x: (left + x * small.w) as f32,
                    y: (top + y * small.h) as f32,
                    glyph,
                    ink: if light > 0.5 { ink::BONE } else { ink::DIM },
                });
            }
        }
    }
    let scene = Scene {
        grid: Some(&g),
        sprites: &sprites,
        small_sprites: true,
        glass: std::env::args().nth(3).and_then(|a| a.parse().ok()),
        ..Scene::default()
    };
    renderer.draw(&scene, false).expect("draw");
    std::fs::write(path, renderer.read().expect("read")).expect("write");
    println!("{}x{}", W * cell.w, H * cell.h);
}
