//! Turns characters into coverage bitmaps of exactly one cell.
//!
//! Text comes from the bundled IBM Plex Mono through DirectWrite. Lines and blocks are drawn here,
//! pixel by pixel, so that neighbouring cells always join.

use crate::grid::arms_of;
use std::mem::ManuallyDrop;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::DirectWrite::{
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FACE_TYPE_TRUETYPE, DWRITE_FONT_METRICS,
            DWRITE_FONT_SIMULATIONS_NONE, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_WEIGHT_NORMAL, DWRITE_GLYPH_METRICS, DWRITE_GLYPH_RUN,
            DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_MEASURING_MODE_NATURAL,
            DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            DWRITE_TEXTURE_ALIASED_1x1, DWriteCreateFactory, IDWriteFactory2, IDWriteFactory5,
            IDWriteFontFace, IDWriteFontFileLoader,
        },
    },
    core::{Error, Interface, PCWSTR, Result, w},
};

static REGULAR: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf");
static BOLD: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexMono-Bold.ttf");
/// For window titles in scripts Plex Mono doesn't have.
const FALLBACKS: [PCWSTR; 4] = [
    w!("Segoe UI"),
    w!("Segoe UI Symbol"),
    w!("Yu Gothic"),
    w!("Malgun Gothic"),
];

pub struct Fonts {
    factory: IDWriteFactory5,
    regular: IDWriteFontFace,
    bold: IDWriteFontFace,
    fallbacks: Vec<IDWriteFontFace>,
}

impl Fonts {
    pub fn load() -> Result<Self> {
        // SAFETY: the font data is static, so it outlives every reference DirectWrite keeps. The
        // loader stays registered until the process ends.
        unsafe {
            let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let loader = factory.CreateInMemoryFontFileLoader()?;
            factory.RegisterFontFileLoader(&loader.cast::<IDWriteFontFileLoader>()?)?;
            let face = |data: &'static [u8]| -> Result<IDWriteFontFace> {
                let file = loader.CreateInMemoryFontFileReference(
                    &factory,
                    data.as_ptr().cast(),
                    data.len() as u32,
                    None,
                )?;
                factory.CreateFontFace(
                    DWRITE_FONT_FACE_TYPE_TRUETYPE,
                    &[Some(file)],
                    0,
                    DWRITE_FONT_SIMULATIONS_NONE,
                )
            };
            Ok(Self {
                regular: face(REGULAR)?,
                bold: face(BOLD)?,
                fallbacks: Vec::new(),
                factory,
            })
        }
    }

    /// System fonts are only looked up when a character needs them, to keep the start fast.
    fn load_fallbacks(&mut self) -> Result<()> {
        // SAFETY: plain lookups with static names and live out-pointers.
        unsafe {
            let mut system = None;
            self.factory
                .GetSystemFontCollection(false, &mut system, false)?;
            let system = system.ok_or_else(Error::empty)?;
            for name in FALLBACKS {
                let (mut index, mut exists) = (0, Default::default());
                system.FindFamilyName(name, &mut index, &mut exists)?;
                if exists.as_bool() {
                    let font = system.GetFontFamily(index)?.GetFirstMatchingFont(
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                    )?;
                    self.fallbacks.push(font.CreateFontFace()?);
                }
            }
        }
        Ok(())
    }
}

/// Size of a cell in pixels, and everything that depends on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub w: i32,
    pub h: i32,
    em: f32,
    /// Side of a dither dot and thickness of lines.
    dot: i32,
}

impl Metrics {
    /// 10x20 pixels at 100%. Both are multiples of the dither pattern, so it never breaks.
    pub fn new(scale: f32) -> Self {
        let dot = (scale.round() as i32).max(1);
        let even = |n: f32| ((n / (2 * dot) as f32).round() as i32).max(2) * 2 * dot;
        Self {
            w: even(10.0 * scale),
            h: even(20.0 * scale),
            em: 16.0 * scale,
            dot,
        }
    }

    /// Exactly two by two cells.
    pub(crate) fn doubled(self) -> Self {
        Self {
            w: self.w * 2,
            h: self.h * 2,
            em: self.em * 2.0,
            dot: self.dot,
        }
    }
}

/// Coverage (0-255) of one character, `w * h` bytes.
pub fn draw(fonts: &mut Fonts, m: Metrics, glyph: char, bold: bool) -> Vec<u8> {
    if let Some(bitmap) = drawn_by_hand(m, glyph) {
        return bitmap;
    }
    rasterize(fonts, m, glyph, bold).unwrap_or_else(|_| vec![0; (m.w * m.h) as usize])
}

fn drawn_by_hand(m: Metrics, glyph: char) -> Option<Vec<u8>> {
    let mut out = vec![0_u8; (m.w * m.h) as usize];
    let mut fill = |x0: i32, y0: i32, x1: i32, y1: i32| {
        for y in y0.max(0)..y1.min(m.h) {
            for x in x0.max(0)..x1.min(m.w) {
                out[(y * m.w + x) as usize] = 255;
            }
        }
    };
    let arms = arms_of(glyph);
    if arms != 0 {
        let (x, y) = ((m.w - m.dot) / 2, (m.h - m.dot) / 2);
        if arms & 1 != 0 {
            fill(x, 0, x + m.dot, y + m.dot);
        }
        if arms & 2 != 0 {
            fill(x, y, x + m.dot, m.h);
        }
        if arms & 4 != 0 {
            fill(0, y, x + m.dot, y + m.dot);
        }
        if arms & 8 != 0 {
            fill(x, y, m.w, y + m.dot);
        }
        return Some(out);
    }
    let dither: fn(i32, i32) -> bool = match glyph {
        '\u{2588}' => |_, _| true,
        '\u{2593}' => |x, y| x % 2 != 0 || y % 2 != 0,
        '\u{2592}' => |x, y| (x + y) % 2 == 0,
        '\u{2591}' => |x, y| x % 2 == 0 && y % 2 == 0,
        _ => return None,
    };
    for y in 0..m.h {
        for x in 0..m.w {
            if dither(x / m.dot, y / m.dot) {
                out[(y * m.w + x) as usize] = 255;
            }
        }
    }
    Some(out)
}

fn rasterize(fonts: &mut Fonts, m: Metrics, glyph: char, bold: bool) -> Result<Vec<u8>> {
    let index = |face: &IDWriteFontFace| {
        let mut index = 0_u16;
        // SAFETY: one code point in, one index out.
        let found = unsafe { face.GetGlyphIndices(&u32::from(glyph), 1, &mut index) };
        (found.is_ok() && index != 0).then_some(index)
    };
    let main = if bold { &fonts.bold } else { &fonts.regular }.clone();
    let baseline_face = main.clone();
    let (face, number) = match index(&main) {
        Some(number) => (main, number),
        None => {
            if fonts.fallbacks.is_empty() {
                fonts.load_fallbacks()?;
            }
            fonts
                .fallbacks
                .iter()
                .find_map(|f| Some((f.clone(), index(f)?)))
                .ok_or_else(Error::empty)?
        }
    };
    let mut out = vec![0_u8; (m.w * m.h) as usize];
    // SAFETY: every pointer is live for the calls, and the buffer has the size of `bounds`.
    unsafe {
        let (mut font, mut own, mut shape) = (
            DWRITE_FONT_METRICS::default(),
            DWRITE_FONT_METRICS::default(),
            DWRITE_GLYPH_METRICS::default(),
        );
        baseline_face.GetMetrics(&mut font);
        face.GetMetrics(&mut own);
        face.GetDesignGlyphMetrics(&number, 1, &mut shape, false)?;
        let units = f32::from(font.designUnitsPerEm.max(1));
        let (up, down) = (
            f32::from(font.ascent) / units * m.em,
            f32::from(font.descent) / units * m.em,
        );
        let baseline = ((m.h as f32 - up - down) / 2.0 + up).round();
        // Wide characters of other fonts are made to fit the cell.
        let full = shape.advanceWidth as f32 / f32::from(own.designUnitsPerEm.max(1)) * m.em;
        let size = m.em * (m.w as f32 * 1.02 / full.max(1.0)).min(1.0);
        let advance = full * size / m.em;
        let mut run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(face)),
            fontEmSize: size,
            glyphCount: 1,
            glyphIndices: &number,
            ..Default::default()
        };
        let analysis = fonts
            .factory
            .cast::<IDWriteFactory2>()?
            .CreateGlyphRunAnalysis(
                &run,
                None,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_ENABLED,
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                ((m.w as f32 - advance) / 2.0).round(),
                baseline,
            );
        ManuallyDrop::drop(&mut run.fontFace);
        let analysis = analysis?;
        let bounds: RECT = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1)?;
        let (w, h) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        if w <= 0 || h <= 0 {
            return Ok(out);
        }
        let mut alpha = vec![0_u8; (w * h) as usize];
        analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &bounds, &mut alpha)?;
        for y in 0..h {
            for x in 0..w {
                let (to_x, to_y) = (bounds.left + x, bounds.top + y);
                if (0..m.w).contains(&to_x) && (0..m.h).contains(&to_y) {
                    out[(to_y * m.w + to_x) as usize] = alpha[(y * w + x) as usize];
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_blocks_reach_the_edges_at_every_scale() {
        for scale in [0.5, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let m = Metrics::new(scale);
            assert_eq!((m.w % (2 * m.dot), m.h % (2 * m.dot)), (0, 0), "{scale}");
            let line = drawn_by_hand(m, '\u{2500}').unwrap();
            let middle = ((m.h / 2 - 1) * m.w) as usize..((m.h / 2 + 1) * m.w) as usize;
            assert!(
                line[middle]
                    .chunks(m.w as usize)
                    .any(|row| row.iter().all(|a| *a == 255))
            );
            let block = drawn_by_hand(m, '\u{2588}').unwrap();
            assert!(block.iter().all(|a| *a == 255));
        }
    }

    #[test]
    fn letters_have_ink_and_spaces_do_not() {
        let mut fonts = Fonts::load().unwrap();
        let m = Metrics::new(1.0);
        let ink = |fonts: &mut Fonts, c, bold| -> u32 {
            draw(fonts, m, c, bold).iter().map(|a| u32::from(*a)).sum()
        };
        assert_eq!(ink(&mut fonts, ' ', false), 0);
        let regular = ink(&mut fonts, 'M', false);
        assert!(regular > 1_000 && ink(&mut fonts, 'M', true) > regular);
        // Not in Plex Mono, so these come from a system font.
        assert!(ink(&mut fonts, '\u{6F22}', false) > 0);
    }
}
