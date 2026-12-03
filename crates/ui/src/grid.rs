//! The character grid everything is drawn on.

/// 0xRRGGBB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

/// The colours of PROMPT.md section 7, named for what they mean.
pub mod ink {
    use super::Color;

    /// Background of everything.
    pub const VOID: Color = Color(0x0008_0808);
    /// Panels. One step above the background, so they need no frame.
    pub const PANEL: Color = Color(0x0011_1110);
    /// Where pictures go. On glass this is a smoked pane, so they stay readable.
    pub const WELL: Color = Color(0x0005_0505);
    /// Controls, and what the pointer is on.
    pub const CONTROL: Color = Color(0x001C_1B1A);
    pub const HOVER: Color = Color(0x002A_2927);
    /// Text to read.
    pub const BONE: Color = Color(0x00D6_D3CB);
    /// Labels and hints.
    pub const DIM: Color = Color(0x0085_827B);
    /// Frames. Structure should be found when looked for, not seen first.
    pub const FRAME: Color = Color(0x004A_4844);
    /// Only recording and errors, always together with a word.
    pub const RED: Color = Color(0x00E5_231B);
    /// Only focus and selection.
    pub const GOLD: Color = Color(0x00F2_B632);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub glyph: char,
    pub ink: Color,
    pub paper: Color,
    pub bold: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            glyph: ' ',
            ink: ink::BONE,
            paper: ink::VOID,
            bold: false,
        }
    }
}

/// A rectangle in cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    /// The part inside a frame, with one column of air on both sides.
    pub fn inner(&self) -> Self {
        Self::new(self.x + 2, self.y + 1, self.w - 4, self.h - 2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub ink: Color,
    pub bold: bool,
}

pub const TEXT: Style = Style {
    ink: ink::BONE,
    bold: false,
};
pub const STRONG: Style = Style {
    ink: ink::BONE,
    bold: true,
};
pub const LABEL: Style = Style {
    ink: ink::DIM,
    bold: false,
};
pub const LINE: Style = Style {
    ink: ink::FRAME,
    bold: false,
};
pub const ALERT: Style = Style {
    ink: ink::RED,
    bold: true,
};
pub const FOCUS: Style = Style {
    ink: ink::GOLD,
    bold: true,
};

/// Text of double size: each character covers two by two cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Big {
    pub x: i32,
    pub y: i32,
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub w: i32,
    pub h: i32,
    cells: Vec<Cell>,
    big: Vec<Big>,
}

impl Grid {
    pub fn new(w: i32, h: i32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        Self {
            w,
            h,
            cells: vec![Cell::default(); (w * h) as usize],
            big: Vec::new(),
        }
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    pub fn big(&self) -> &[Big] {
        &self.big
    }

    /// Double-sized text on top of the cells. Returns how many columns it covers.
    pub fn headline(&mut self, x: i32, y: i32, text: &str, style: Style) -> i32 {
        self.big.push(Big {
            x,
            y,
            text: text.into(),
            style,
        });
        text.chars().count() as i32 * 2
    }

    /// Gives an area another background. What is written there stays.
    pub fn fill(&mut self, r: Rect, paper: Color) {
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                if let Some(cell) = self.cell(x, y) {
                    cell.paper = paper;
                }
            }
        }
    }

    pub fn cell(&mut self, x: i32, y: i32) -> Option<&mut Cell> {
        let inside = (0..self.w).contains(&x) && (0..self.h).contains(&y);
        inside.then(|| &mut self.cells[(y * self.w + x) as usize])
    }

    /// Writes `text` into at most `width` cells and returns how many it used. Text that doesn't fit
    /// ends in an ellipsis.
    pub fn text(&mut self, x: i32, y: i32, width: i32, text: &str, style: Style) -> i32 {
        let length = text.chars().count() as i32;
        let cut = length > width;
        for (i, glyph) in (0..width.min(length)).zip(text.chars()) {
            if let Some(cell) = self.cell(x + i, y) {
                cell.glyph = if cut && i + 1 == width {
                    '\u{2026}'
                } else {
                    glyph
                };
                (cell.ink, cell.bold) = (style.ink, style.bold);
            }
        }
        width.min(length).max(0)
    }

    /// Like `text`, ending at the column before `right`.
    pub fn text_right(&mut self, right: i32, y: i32, text: &str, style: Style) {
        let length = text.chars().count() as i32;
        self.text(right - length, y, length, text, style);
    }

    /// Several rows, broken at spaces. Returns the number of rows.
    pub fn paragraph(&mut self, area: Rect, text: &str, style: Style) -> i32 {
        let rows = wrap(text, area.w);
        for (y, row) in (0..area.h).zip(&rows) {
            self.text(area.x, area.y + y, area.w, row, style);
        }
        (rows.len() as i32).min(area.h)
    }

    /// A frame. Lines that meet other lines become crossings.
    pub fn frame(&mut self, r: Rect, title: &str) {
        let (right, bottom) = (r.x + r.w - 1, r.y + r.h - 1);
        self.row(r.x, right, r.y);
        self.row(r.x, right, bottom);
        self.column(r.x, r.y, bottom);
        self.column(right, r.y, bottom);
        if !title.is_empty() {
            let room = r.w - 6;
            let used = title.chars().count() as i32;
            self.text(r.x + 2, r.y, 1, " ", LABEL);
            let used = self.text(r.x + 3, r.y, room, title, LABEL).min(used);
            self.text(r.x + 3 + used, r.y, 1, " ", LABEL);
        }
    }

    /// A horizontal line from `from` to `to`, both included.
    pub fn row(&mut self, from: i32, to: i32, y: i32) {
        for x in from..=to {
            let arms = if x > from { LEFT } else { 0 } | if x < to { RIGHT } else { 0 };
            self.line(x, y, arms);
        }
    }

    pub fn column(&mut self, x: i32, from: i32, to: i32) {
        for y in from..=to {
            let arms = if y > from { UP } else { 0 } | if y < to { DOWN } else { 0 };
            self.line(x, y, arms);
        }
    }

    fn line(&mut self, x: i32, y: i32, arms: u8) {
        if let Some(cell) = self.cell(x, y) {
            cell.glyph = join(arms_of(cell.glyph) | arms);
            (cell.ink, cell.bold) = (LINE.ink, false);
        }
    }
}

const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;
const LINES: [(char, u8); 15] = [
    ('\u{2574}', LEFT),
    ('\u{2575}', UP),
    ('\u{2576}', RIGHT),
    ('\u{2577}', DOWN),
    ('\u{2500}', LEFT | RIGHT),
    ('\u{2502}', UP | DOWN),
    ('\u{250C}', DOWN | RIGHT),
    ('\u{2510}', DOWN | LEFT),
    ('\u{2514}', UP | RIGHT),
    ('\u{2518}', UP | LEFT),
    ('\u{251C}', UP | DOWN | RIGHT),
    ('\u{2524}', UP | DOWN | LEFT),
    ('\u{252C}', LEFT | RIGHT | DOWN),
    ('\u{2534}', LEFT | RIGHT | UP),
    ('\u{253C}', UP | DOWN | LEFT | RIGHT),
];

/// Which sides of the cell a line character reaches: up 1, down 2, left 4, right 8.
pub(crate) fn arms_of(glyph: char) -> u8 {
    LINES
        .iter()
        .find(|(c, _)| *c == glyph)
        .map_or(0, |(_, arms)| *arms)
}

fn join(arms: u8) -> char {
    // Every combination is in the list except "nothing".
    LINES
        .iter()
        .find(|(_, a)| *a == arms)
        .map_or(' ', |(glyph, _)| *glyph)
}

/// Breaks at spaces; words longer than a row are split.
pub fn wrap(text: &str, width: i32) -> Vec<String> {
    let width = width.max(1) as usize;
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0;
        for word in line.split(' ') {
            let mut word: Vec<char> = word.chars().collect();
            if used > 0 && used + 1 + word.len() > width {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            while word.len() > width {
                let rest = word.split_off(width);
                rows.push(word.into_iter().collect());
                word = rest;
            }
            if used > 0 {
                row.push(' ');
                used += 1;
            }
            used += word.len();
            row.extend(word);
        }
        rows.push(row);
    }
    rows
}

/// Shortens in the middle, for names that differ at the end.
pub fn middle(text: &str, width: i32) -> String {
    let all: Vec<char> = text.chars().collect();
    let width = width.max(1) as usize;
    if all.len() <= width {
        return text.into();
    }
    let end = width / 2;
    let start = width - end - 1;
    all[..start]
        .iter()
        .chain(&['\u{2026}'])
        .chain(&all[all.len() - end..])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(grid: &Grid) -> Vec<String> {
        grid.cells()
            .chunks(grid.w as usize)
            .map(|row| row.iter().map(|c| c.glyph).collect())
            .collect()
    }

    #[test]
    fn frames_that_share_a_line_join() {
        let mut grid = Grid::new(7, 5);
        grid.frame(Rect::new(0, 0, 7, 3), "");
        grid.frame(Rect::new(0, 2, 7, 3), "");
        grid.column(3, 2, 4);
        assert_eq!(
            rows(&grid),
            [
                "\u{250C}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2510}",
                "\u{2502}     \u{2502}",
                "\u{251C}\u{2500}\u{2500}\u{252C}\u{2500}\u{2500}\u{2524}",
                "\u{2502}  \u{2502}  \u{2502}",
                "\u{2514}\u{2500}\u{2500}\u{2534}\u{2500}\u{2500}\u{2518}",
            ]
        );
    }

    #[test]
    fn drawing_outside_is_ignored() {
        let mut grid = Grid::new(3, 2);
        grid.text(-2, 0, 9, "abcdef", TEXT);
        grid.frame(Rect::new(-4, -4, 20, 20), "title");
        grid.text(0, 7, 3, "x", TEXT);
        assert_eq!(rows(&grid)[0], "cde");
    }

    #[test]
    fn long_text_is_marked_and_wrapped() {
        let mut grid = Grid::new(6, 1);
        assert_eq!(grid.text(0, 0, 4, "abcdef", TEXT), 4);
        assert_eq!(rows(&grid)[0], "abc\u{2026}  ");
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefgh i", 3), ["abc", "def", "gh", "i"]);
        assert_eq!(middle("abcdefghij", 5), "ab\u{2026}ij");
    }
}
