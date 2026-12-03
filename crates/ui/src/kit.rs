//! Widgets for glass screens. They are drawn anew for every frame and only remember what they have
//! to, in `Memory`. Everything works with the mouse and with Tab, Space, Enter and the arrow keys.

use crate::glass::{Align, Area, Painter, Type};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub text: [f32; 4],
    pub soft: [f32; 4],
    /// Switches that are on, filled parts of sliders, the main button.
    pub strong: [f32; 4],
    /// What is written on `strong`.
    pub on_strong: [f32; 4],
    pub track: [f32; 4],
    pub hover: [f32; 4],
    pub line: [f32; 4],
    pub menu: [f32; 4],
    pub focus: [f32; 4],
}

pub const RED: [f32; 4] = [1.0, 0.27, 0.23, 1.0];

pub mod key {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const ENTER: u16 = 0x0D;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
}

/// What happened since the last frame, in design units.
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub at: (f32, f32),
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub wheel: f32,
    pub keys: Vec<u16>,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
    pub typed: String,
}

struct Menu {
    id: u64,
    area: Area,
    items: Vec<String>,
    chosen: usize,
    scroll: f32,
}

#[derive(Default)]
pub struct Memory {
    focus: u64,
    /// The focus ring only shows after the keyboard was used.
    keyboard: bool,
    active: u64,
    order: Vec<u64>,
    menu: Option<Menu>,
    picked: Option<(u64, usize)>,
    edit: Option<(u64, String)>,
    /// Waits for a hotkey to be pressed.
    listening: u64,
    scroll: HashMap<u64, f32>,
}

impl Memory {
    pub fn busy(&self) -> bool {
        self.active != 0 || self.menu.is_some() || self.edit.is_some() || self.listening != 0
    }

    /// True while a hotkey box waits for a key.
    pub fn listening(&self) -> bool {
        self.listening != 0
    }

    pub fn stop_listening(&mut self) {
        self.listening = 0;
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
    }
}

pub struct Kit<'a> {
    pub p: &'a Painter,
    pub input: Input,
    pub m: &'a mut Memory,
    pub c: Palette,
    clip: Option<Area>,
    /// The real input while a menu covers the screen.
    under_menu: Option<Input>,
}

fn inside(a: Area, (x, y): (f32, f32)) -> bool {
    x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h
}

pub fn id_of(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish() | 1
}

impl<'a> Kit<'a> {
    pub fn new(p: &'a Painter, input: Input, m: &'a mut Memory, c: Palette) -> Self {
        if input.pressed {
            m.keyboard = false;
        }
        if input.keys.contains(&key::TAB) && m.menu.is_none() && !m.order.is_empty() {
            let now = m.order.iter().position(|i| *i == m.focus);
            let count = m.order.len();
            m.focus = m.order[match (now, input.shift) {
                (None, _) => 0,
                (Some(i), false) => (i + 1) % count,
                (Some(i), true) => (i + count - 1) % count,
            }];
            m.keyboard = true;
        }
        m.order.clear();
        // While a menu is open, nothing below it reacts.
        let (input, under_menu) = if m.menu.is_some() {
            let blind = Input {
                at: (-1e6, -1e6),
                ..Input::default()
            };
            (blind, Some(input))
        } else {
            (input, None)
        };
        Self {
            p,
            input,
            m,
            c,
            clip: None,
            under_menu,
        }
    }

    pub fn style(&self, size: f32, weight: i32, align: Align) -> Type {
        Type {
            size,
            weight,
            color: self.c.text,
            align,
        }
    }

    pub fn text(&self, a: Area, text: &str, size: f32, weight: i32, align: Align) {
        self.p.text(a, text, self.style(size, weight, align));
    }

    pub fn soft(&self, a: Area, text: &str, size: f32, align: Align) {
        let style = Type {
            color: self.c.soft,
            ..self.style(size, 400, align)
        };
        self.p.text(a, text, style);
    }

    pub fn over(&self, a: Area) -> bool {
        inside(a, self.input.at) && self.clip.is_none_or(|c| inside(c, self.input.at))
    }

    /// Makes an area clickable. Returns true when it was clicked or chosen with the keyboard.
    pub fn click(&mut self, name: &str, a: Area, radius: f32) -> bool {
        let id = id_of(name);
        let visible = self.clip.is_none_or(|c| a.y + a.h > c.y && a.y < c.y + c.h);
        if visible {
            self.m.order.push(id);
        }
        let over = self.over(a);
        if over && self.input.pressed {
            (self.m.active, self.m.focus) = (id, id);
        }
        let mut hit = false;
        if self.m.active == id && self.input.released {
            hit = over;
            self.m.active = 0;
        }
        if self.m.focus == id && self.m.keyboard && self.m.edit.is_none() {
            hit |= self
                .input
                .keys
                .iter()
                .any(|k| [key::SPACE, key::ENTER].contains(k));
            let ring = Area::new(a.x - 2.0, a.y - 2.0, a.w + 4.0, a.h + 4.0);
            self.p.stroke(ring, radius + 2.0, 2.0, self.c.focus);
        }
        hit
    }

    fn focused(&self, name: &str) -> bool {
        self.m.focus == id_of(name) && self.m.keyboard
    }

    pub fn button(&mut self, name: &str, a: Area, label: &str) -> bool {
        let hit = self.click(name, a, a.h / 2.0);
        let color = if self.over(a) {
            self.c.hover
        } else {
            self.c.track
        };
        self.p.fill(a, a.h / 2.0, color);
        self.text(a, label, 13.0, 600, Align::Center);
        hit
    }

    pub fn main_button(&mut self, name: &str, a: Area, label: &str, side: &str) -> bool {
        let hit = self.click(name, a, a.h / 2.0);
        let mut color = self.c.strong;
        if self.over(a) {
            color[3] *= 0.88;
        }
        self.p.fill(a, a.h / 2.0, color);
        let style = |size, weight, align| Type {
            size,
            weight,
            color: self.c.on_strong,
            align,
        };
        let part = Area::new(a.x + 22.0, a.y, a.w - 44.0, a.h);
        if side.is_empty() {
            self.p.text(part, label, style(14.0, 700, Align::Center));
        } else {
            self.p.text(part, label, style(15.0, 700, Align::Left));
            self.p.text(part, side, style(12.0, 600, Align::Right));
        }
        hit
    }

    pub fn icon_button(&mut self, name: &str, a: Area, icon: char, color: [f32; 4]) -> bool {
        let hit = self.click(name, a, a.h / 2.0);
        if self.over(a) {
            self.p.fill(a, a.h / 2.0, self.c.hover);
        }
        let style = Type {
            color,
            ..self.style(14.0, 400, Align::Center)
        };
        self.p.icon(a, icon, style);
        hit
    }

    /// `a` is 44x24.
    pub fn switch(&mut self, name: &str, a: Area, on: &mut bool) -> bool {
        let hit = self.click(name, a, 12.0);
        if hit {
            *on = !*on;
        }
        self.p
            .fill(a, 12.0, if *on { self.c.strong } else { self.c.track });
        let x = if *on { a.x + a.w - 21.0 } else { a.x + 3.0 };
        let knob = if *on { self.c.on_strong } else { self.c.text };
        self.p.fill(Area::new(x, a.y + 3.0, 18.0, 18.0), 9.0, knob);
        hit
    }

    pub fn checkbox(&mut self, name: &str, a: Area, on: &mut bool) -> bool {
        let hit = self.click(name, a, 6.0);
        if hit {
            *on = !*on;
        }
        self.p
            .fill(a, 6.0, if *on { self.c.strong } else { self.c.track });
        if *on {
            let style = Type {
                color: self.c.on_strong,
                ..self.style(a.h * 0.6, 400, Align::Center)
            };
            self.p.icon(a, '\u{E73E}', style);
        }
        hit
    }

    /// Whole numbers from `from` to `to` in steps. Returns true while it changes.
    pub fn slider(
        &mut self,
        name: &str,
        a: Area,
        value: &mut u32,
        (from, to): (u32, u32),
        step: u32,
    ) -> bool {
        let id = id_of(name);
        self.click(name, a, 8.0);
        let before = *value;
        if self.m.active == id && self.input.down {
            let part = ((self.input.at.0 - a.x - 8.0) / (a.w - 16.0)).clamp(0.0, 1.0);
            let exact = from as f32 + part * (to - from) as f32;
            *value = ((exact / step as f32).round() as u32 * step).clamp(from, to);
        }
        if self.focused(name) {
            for k in &self.input.keys {
                match *k {
                    key::LEFT | key::DOWN => *value = value.saturating_sub(step).max(from),
                    key::RIGHT | key::UP => *value = (*value + step).min(to),
                    _ => {}
                }
            }
        }
        let part = (*value - from.min(*value)) as f32 / (to - from).max(1) as f32;
        let y = a.y + a.h / 2.0;
        self.p
            .fill(Area::new(a.x, y - 3.0, a.w, 6.0), 3.0, self.c.track);
        let x = a.x + 8.0 + (a.w - 16.0) * part;
        self.p
            .fill(Area::new(a.x, y - 3.0, x - a.x, 6.0), 3.0, self.c.strong);
        self.p
            .fill(Area::new(x - 9.0, y - 9.0, 18.0, 18.0), 9.0, self.c.strong);
        *value != before
    }

    /// Shows the current choice and opens a list. Returns the newly chosen index.
    pub fn choice(
        &mut self,
        name: &str,
        a: Area,
        items: &[String],
        chosen: usize,
    ) -> Option<usize> {
        let id = id_of(name);
        let mut result = None;
        if let Some((from, index)) = self.m.picked
            && from == id
        {
            self.m.picked = None;
            result = Some(index);
        }
        if self.focused(name) && !items.is_empty() {
            for k in &self.input.keys {
                match *k {
                    key::LEFT | key::UP if chosen > 0 => result = Some(chosen - 1),
                    key::RIGHT | key::DOWN if chosen + 1 < items.len() => result = Some(chosen + 1),
                    _ => {}
                }
            }
        }
        if self.click(name, a, 10.0) && !items.is_empty() {
            let area = Area::new(a.x, a.y + a.h + 6.0, a.w.max(220.0), 0.0);
            let area = Area::new(area.x + a.w - area.w, area.y, area.w, 0.0);
            self.m.menu = Some(Menu {
                id,
                area,
                items: items.to_vec(),
                chosen,
                scroll: 0.0,
            });
        }
        self.p.fill(
            a,
            10.0,
            if self.over(a) {
                self.c.hover
            } else {
                self.c.track
            },
        );
        let text = items.get(chosen).map_or("", String::as_str);
        self.text(
            Area::new(a.x + 14.0, a.y, a.w - 42.0, a.h),
            text,
            13.0,
            600,
            Align::Left,
        );
        let arrow = Area::new(a.x + a.w - 30.0, a.y, 18.0, a.h);
        self.p
            .icon(arrow, '\u{E70D}', self.style(9.0, 400, Align::Center));
        result
    }

    /// A line of text. Returns true when a new value was confirmed with Enter or by leaving it.
    pub fn field(&mut self, name: &str, a: Area, value: &mut String) -> bool {
        let id = id_of(name);
        let editing = self.m.edit.as_ref().is_some_and(|(e, _)| *e == id);
        if self.click(name, a, 10.0) && !editing {
            self.m.edit = Some((id, value.clone()));
        }
        self.p.fill(a, 10.0, self.c.track);
        let inner = Area::new(a.x + 14.0, a.y, a.w - 28.0, a.h);
        if !editing {
            self.text(inner, value, 13.0, 400, Align::Left);
            return false;
        }
        let leave = self.input.pressed && !self.over(a);
        let keys = self.input.keys.clone();
        let typed = std::mem::take(&mut self.input.typed);
        let Some((_, text)) = &mut self.m.edit else {
            return false;
        };
        text.extend(typed.chars().filter(|c| !c.is_control()));
        if keys.contains(&key::BACK) {
            text.pop();
        }
        self.p.stroke(a, 10.0, 2.0, self.c.focus);
        let shown = format!("{text}|");
        let style = Type {
            size: 13.0,
            weight: 400,
            color: self.c.text,
            align: Align::Left,
        };
        self.p.text(inner, &shown, style);
        if keys.contains(&key::ESCAPE) {
            self.m.edit = None;
        } else if leave || keys.contains(&key::ENTER) || keys.contains(&key::TAB) {
            let new = std::mem::take(text);
            self.m.edit = None;
            let changed = new != *value;
            *value = new;
            return changed;
        }
        false
    }

    /// Waits for a key combination and returns it, such as `Alt+F10`.
    pub fn hotkey(
        &mut self,
        name: &str,
        a: Area,
        value: &str,
        usable: fn(u32) -> bool,
    ) -> Option<(u32, u32)> {
        let id = id_of(name);
        let waiting = self.m.listening == id;
        if waiting {
            self.p.fill(a, 10.0, self.c.hover);
            self.p.stroke(a, 10.0, 2.0, self.c.focus);
            self.text(a, "Press a key, Esc cancels", 12.0, 400, Align::Center);
            if self.input.keys.contains(&key::ESCAPE) || (self.input.pressed && !self.over(a)) {
                self.m.listening = 0;
                return None;
            }
            let code = u32::from(*self.input.keys.iter().find(|k| usable(u32::from(**k)))?);
            self.m.listening = 0;
            // The flags of Windows hotkeys.
            let i = &self.input;
            let held = [(i.alt, 1), (i.ctrl, 2), (i.shift, 4), (i.win, 8)];
            let modifiers = held.iter().filter(|h| h.0).map(|h| h.1).sum();
            return Some((modifiers, code));
        }
        if self.button(name, a, value) {
            self.m.listening = id;
        }
        None
    }

    /// What is being typed into a field that isn't confirmed yet.
    pub fn typing(&self, name: &str) -> Option<&str> {
        let (id, text) = self.m.edit.as_ref()?;
        (*id == id_of(name)).then_some(text)
    }

    /// Starts an area that scrolls. `height` is what its content needed last time.
    pub fn scroll(&mut self, name: &str, a: Area, height: f32) -> f32 {
        let most = (height - a.h).max(0.0);
        let over = inside(a, self.input.at);
        let offset = self.m.scroll.entry(id_of(name)).or_insert(0.0);
        if over {
            *offset -= self.input.wheel * 90.0;
        }
        *offset = offset.clamp(0.0, most);
        let offset = *offset;
        self.p.clip(Some(a));
        self.clip = Some(a);
        if most > 1.0 {
            let part = a.h * a.h / height;
            let y = a.y + (a.h - part) * offset / most;
            let bar = Area::new(a.x + a.w - 5.0, y, 4.0, part);
            self.p.fill(bar, 2.0, self.c.track);
        }
        a.y - offset
    }

    pub fn end_scroll(&mut self) {
        self.p.clip(None);
        self.clip = None;
    }

    /// Draws an open menu on top of everything. Has to come last.
    pub fn finish(&mut self, screen: Area) {
        let (Some(input), Some(menu)) = (self.under_menu.take(), self.m.menu.as_mut()) else {
            if self.input.released {
                self.m.active = 0;
            }
            return;
        };
        const ROW: f32 = 36.0;
        let full = menu.items.len() as f32 * ROW + 12.0;
        let mut a = menu.area;
        a.h = full.min(screen.h - 40.0).min(380.0);
        a.y = a.y.min(screen.y + screen.h - a.h - 12.0).max(12.0);
        a.x = a.x.clamp(12.0, screen.w - a.w - 12.0);
        menu.scroll = (menu.scroll - input.wheel * 72.0).clamp(0.0, full - a.h);
        self.p.fill(a, 16.0, self.c.menu);
        self.p.stroke(a, 16.0, 1.0, self.c.line);
        self.p.clip(Some(a));
        let mut close =
            input.keys.contains(&key::ESCAPE) || (input.pressed && !inside(a, input.at));
        for (i, item) in menu.items.iter().enumerate() {
            let y = a.y + 6.0 + i as f32 * ROW - menu.scroll;
            let row = Area::new(a.x + 6.0, y, a.w - 12.0, ROW);
            let over = inside(row, input.at) && inside(a, input.at);
            if over {
                self.p.fill(row, 10.0, self.c.hover);
                if input.released {
                    self.m.picked = Some((menu.id, i));
                    close = true;
                }
            }
            let style = Type {
                size: 13.0,
                weight: if i == menu.chosen { 700 } else { 400 },
                color: self.c.text,
                align: Align::Left,
            };
            self.p
                .text(Area::new(row.x + 12.0, y, row.w - 24.0, ROW), item, style);
        }
        self.p.clip(None);
        if close {
            self.m.menu = None;
        }
    }
}
