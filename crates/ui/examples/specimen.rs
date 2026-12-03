//! Draws a specimen of the type, frames and blocks into a raw BGRA file.
//! Arguments: output path, scale.

use glaze_ui::{
    Grid, Rect, Renderer, Scene, Style,
    grid::{ALERT, FOCUS, LABEL, STRONG, TEXT},
    ink,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("output path");
    let scale: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let mut grid = Grid::new(64, 16);
    grid.frame(Rect::new(0, 0, 64, 16), "GLAZE");
    grid.row(0, 63, 4);
    grid.column(40, 4, 15);
    grid.text(2, 2, 60, "Hamburgefonstiv 0123456789 il1I O0 {}[]<>", TEXT);
    grid.text(2, 5, 30, "Labels are dim", LABEL);
    grid.text(2, 6, 30, "Values are bone", TEXT);
    grid.text(2, 7, 30, "Titles are bold", STRONG);
    grid.text(2, 8, 30, "\u{25CF} REC 00:12:41", ALERT);
    grid.text(2, 9, 30, "> focus is gold <", FOCUS);
    let gray = Style {
        ink: ink::BONE,
        bold: false,
    };
    let blocks = "\u{2591}\u{2591}\u{2591}\u{2592}\u{2592}\u{2592}\u{2593}\u{2593}\u{2593}\u{2588}\u{2588}\u{2588}";
    grid.text(2, 11, 30, blocks, gray);
    grid.text(
        2,
        12,
        38,
        "[\u{2588}\u{2588}\u{2588}\u{2588}\u{2591}\u{2591}\u{2591}] 60 Mbps",
        TEXT,
    );
    grid.text(
        2,
        13,
        38,
        "\u{6F22}\u{5B57} \u{0416}\u{0439} \u{00E9}\u{00DF} \u{2026} from other fonts",
        TEXT,
    );
    grid.text(42, 6, 20, " .:-=+*#%@", TEXT);
    grid.fill(Rect::new(42, 8, 20, 6), ink::PANEL);
    grid.fill(Rect::new(44, 12, 7, 1), ink::CONTROL);
    grid.fill(Rect::new(53, 12, 7, 1), ink::HOVER);
    grid.text(45, 12, 6, "1440p", TEXT);
    grid.text(54, 12, 6, "hover", TEXT);
    grid.headline(44, 9, "00:12:41", STRONG);
    let mut renderer = {
        let probe = glaze_ui::Metrics::new(scale);
        Renderer::in_memory(((64 * probe.w) as u32, (16 * probe.h) as u32), scale)
            .expect("renderer")
    };
    let scene = Scene {
        grid: Some(&grid),
        ..Scene::default()
    };
    renderer.draw(&scene, false).expect("draw");
    let cell = renderer.cell();
    std::fs::write(path, renderer.read().expect("read")).expect("write");
    println!("{}x{}", 64 * cell.w, 16 * cell.h);
}
