//! Draws the CAPTURE screen in liquid glass with made-up data, to judge the look before building it.
//! Arguments: backdrop as raw BGRA of 1280x800, output path, scale.

use glaze_ui::glass::{Align, Area, Glass, Painter, Panel, Type};

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const SOFT: [f32; 4] = [1.0, 1.0, 1.0, 0.86];
const RED: [f32; 4] = [1.0, 0.27, 0.23, 1.0];

const fn style(size: f32, weight: i32, color: [f32; 4], align: Align) -> Type {
    Type {
        size,
        weight,
        color,
        align,
    }
}

const BODY: Type = style(14.0, 400, WHITE, Align::Left);
const VALUE: Type = style(14.0, 600, WHITE, Align::Right);
const LABEL: Type = style(13.0, 400, SOFT, Align::Left);
const TITLE: Type = style(15.0, 700, WHITE, Align::Left);

const SIDE: Area = Area::new(944.0, 84.0, 312.0, 560.0);
const DOCK: Area = Area::new(24.0, 668.0, 896.0, 108.0);
const CLIP: Area = Area::new(944.0, 668.0, 312.0, 52.0);
const STOP: Area = Area::new(944.0, 732.0, 312.0, 44.0);
const NAV: Area = Area::new(390.0, 20.0, 500.0, 44.0);
const NAME: Area = Area::new(24.0, 20.0, 108.0, 44.0);
const BUTTONS: Area = Area::new(1136.0, 20.0, 120.0, 44.0);

fn row(p: &Painter, y: f32, label: &str, value: &str) {
    let (x, w) = (SIDE.x + 22.0, SIDE.w - 44.0);
    p.text(Area::new(x, y, 80.0, 36.0), label, LABEL);
    p.text(Area::new(x + 80.0, y, w - 100.0, 36.0), value, VALUE);
    let chevron = style(10.0, 400, SOFT, Align::Right);
    p.icon(Area::new(x + w - 14.0, y, 14.0, 36.0), '\u{E76C}', chevron)
}

fn source(p: &Painter, y: f32, icon: char, name: &str, level: f32, on: bool) {
    let x = SIDE.x + 22.0;
    let color = if on { WHITE } else { [1.0, 1.0, 1.0, 0.62] };
    p.icon(
        Area::new(x, y, 20.0, 36.0),
        icon,
        style(15.0, 400, color, Align::Left),
    );
    let name_style = Type { color, ..BODY };
    p.text(Area::new(x + 30.0, y, 116.0, 36.0), name, name_style);
    if on {
        let bar = Area::new(x + 154.0, y + 16.0, 114.0, 4.0);
        p.fill(bar, 2.0, [1.0, 1.0, 1.0, 0.28]);
        p.fill(
            Area {
                w: bar.w * level,
                ..bar
            },
            2.0,
            WHITE,
        );
    } else {
        let muted = style(13.0, 400, SOFT, Align::Right);
        p.text(Area::new(x + 154.0, y, 114.0, 36.0), "Muted", muted);
    }
}

fn paint(p: &Painter) {
    p.text(NAME, "Glaze", style(17.0, 700, WHITE, Align::Center));
    for (i, name) in ["Capture", "Library", "Blur", "Export", "Settings"]
        .iter()
        .enumerate()
    {
        let area = Area::new(NAV.x + 10.0 + i as f32 * 96.0, NAV.y, 96.0, NAV.h);
        let chosen = i == 0;
        let (weight, color) = if chosen { (700, WHITE) } else { (400, SOFT) };
        p.text(area, name, style(14.0, weight, color, Align::Center));
        if chosen {
            p.fill(
                Area::new(area.x + 38.0, area.y + 35.0, 20.0, 3.0),
                1.5,
                WHITE,
            );
        }
    }
    for (i, icon) in ['\u{E921}', '\u{E922}', '\u{E8BB}'].iter().enumerate() {
        let area = Area::new(
            BUTTONS.x + 6.0 + i as f32 * 36.0,
            BUTTONS.y,
            36.0,
            BUTTONS.h,
        );
        p.icon(area, *icon, style(10.0, 400, WHITE, Align::Center));
    }

    let x = SIDE.x + 22.0;
    p.text(Area::new(x, SIDE.y + 16.0, 200.0, 28.0), "Video", TITLE);
    for (i, (label, value)) in [
        ("Source", "Minecraft 1.21.11"),
        ("Size", "2560 x 1440"),
        ("Frame rate", "240 FPS"),
        ("Codec", "HEVC, NVENC"),
        ("Bitrate", "60 Mbps"),
    ]
    .iter()
    .enumerate()
    {
        row(p, SIDE.y + 50.0 + i as f32 * 38.0, label, value);
    }
    let bar = Area::new(x, SIDE.y + 246.0, SIDE.w - 44.0, 6.0);
    p.fill(bar, 3.0, [1.0, 1.0, 1.0, 0.28]);
    p.fill(Area { w: 78.0, ..bar }, 3.0, WHITE);
    p.fill(Area::new(x + 70.0, bar.y - 6.0, 18.0, 18.0), 9.0, WHITE);
    p.text(
        Area::new(x, bar.y + 14.0, 260.0, 24.0),
        "About 450 MB per minute",
        LABEL,
    );

    let y = SIDE.y + 316.0;
    p.text(Area::new(x, y, 200.0, 28.0), "Audio", TITLE);
    source(p, y + 34.0, '\u{E7FC}', "Minecraft", 0.72, true);
    source(p, y + 74.0, '\u{E8BD}', "Discord", 0.34, true);
    source(p, y + 114.0, '\u{E720}', "Microphone", 0.12, true);
    source(p, y + 154.0, '\u{E74F}', "Spotify", 0.0, false);
    p.icon(
        Area::new(x, y + 196.0, 20.0, 32.0),
        '\u{E710}',
        style(13.0, 400, WHITE, Align::Left),
    );
    p.text(
        Area::new(x + 30.0, y + 196.0, 160.0, 32.0),
        "Add source",
        BODY,
    );

    let dark = [0.05, 0.06, 0.08, 1.0];
    p.text(
        Area::new(CLIP.x + 24.0, CLIP.y, 160.0, CLIP.h),
        "Save clip",
        style(16.0, 700, dark, Align::Left),
    );
    p.text(
        Area::new(CLIP.x + 160.0, CLIP.y, CLIP.w - 184.0, CLIP.h),
        "Alt+F10",
        style(13.0, 600, [0.05, 0.06, 0.08, 0.78], Align::Right),
    );
    p.fill(
        Area::new(STOP.x + 24.0, STOP.y + 16.0, 12.0, 12.0),
        3.0,
        RED,
    );
    p.text(
        Area::new(STOP.x + 46.0, STOP.y, 160.0, STOP.h),
        "Stop recording",
        BODY,
    );
    let key = style(13.0, 400, SOFT, Align::Right);
    p.text(
        Area::new(STOP.x + 160.0, STOP.y, STOP.w - 184.0, STOP.h),
        "Alt+F9",
        key,
    );

    // Dock: recording, the last minute, and the numbers that show all is well.
    let x = DOCK.x + 26.0;
    p.fill(Area::new(x, DOCK.y + 24.0, 10.0, 10.0), 5.0, RED);
    p.text(
        Area::new(x + 18.0, DOCK.y + 17.0, 120.0, 24.0),
        "Recording",
        LABEL,
    );
    let big = style(34.0, 600, WHITE, Align::Left);
    p.text(
        Area::new(x - 1.0, DOCK.y + 42.0, 180.0, 46.0),
        "00:12:41",
        big,
    );
    let strip = Area::new(DOCK.x + 216.0, DOCK.y + 44.0, 420.0, 40.0);
    p.text(
        Area::new(strip.x, DOCK.y + 17.0, 200.0, 24.0),
        "Last 60 seconds",
        LABEL,
    );
    let right = style(13.0, 400, SOFT, Align::Right);
    p.text(
        Area::new(strip.x + 220.0, DOCK.y + 17.0, 200.0, 24.0),
        "450 MB in memory",
        right,
    );
    for i in 0..60 {
        let t = i as f32;
        let fight = (-(t - 22.0).powi(2) / 26.0).exp() + (-(t - 49.0).powi(2) / 14.0).exp();
        let busy = (0.14 + fight * 0.8 + (t * 2.3).sin() * 0.07).clamp(0.08, 1.0);
        let h = (strip.h * busy).round();
        let color = [1.0, 1.0, 1.0, 0.45 + 0.55 * busy];
        p.fill(
            Area::new(strip.x + t * 7.0, strip.y + strip.h - h, 4.0, h),
            2.0,
            color,
        );
    }
    for (i, (label, value)) in [("FPS", "240"), ("Dropped", "0"), ("CPU", "0.6%")]
        .iter()
        .enumerate()
    {
        let x = DOCK.x + 672.0 + i as f32 * 72.0;
        p.text(Area::new(x, DOCK.y + 17.0, 72.0, 24.0), label, LABEL);
        p.text(
            Area::new(x, DOCK.y + 46.0, 72.0, 36.0),
            value,
            style(22.0, 600, WHITE, Align::Left),
        );
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let picture = std::fs::read(args.next().expect("backdrop")).expect("read backdrop");
    let path = args.next().expect("output path");
    let scale: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let size = ((1280.0 * scale) as u32, (800.0 * scale) as u32);
    let mut glass = Glass::in_memory(size, scale).expect("renderer");
    glass.set_picture(1280, 800, &picture).expect("picture");
    // The main action is the only panel with a colour of its own.
    let clip = Panel {
        tint: [1.0, 1.0, 1.0, 0.82],
        smoke: 0.0,
        ..Panel::new(CLIP, 26.0)
    };
    let panels = [
        Panel::new(NAME, 22.0),
        Panel::new(NAV, 22.0),
        Panel::new(BUTTONS, 22.0),
        Panel::new(SIDE, 28.0),
        Panel::new(DOCK, 30.0),
        clip,
        Panel::new(STOP, 22.0),
    ];
    // `bare` leaves the text out, for measuring contrast.
    let bare = std::env::args().nth(4).is_some();
    let draw = |p: &Painter| {
        if !bare {
            paint(p);
        }
    };
    glass.draw(&panels, draw).expect("draw");
    std::fs::write(path, glass.read().expect("read")).expect("write");
    println!("{}x{}", size.0, size.1);
}
