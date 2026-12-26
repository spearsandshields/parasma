//! The texts of a metafile: which characters and faces they are drawn with, and where.

use wasm_bindgen::JsValue;

use crate::engine::fonts::{font_metrics, resolve_font_with_fallbacks, FontCache};
use crate::engine::paint::Painter;
use crate::engine::transform::Mat;
use crate::wml::symbol_font::SymbolFont;

use super::dc::{BkMode, Dc, HAlign, VBaseline};
use super::records::{EmrText, LogFont, PointL, ETO_GLYPH_INDEX, ETO_OPAQUE};

/// The face for those characters of a symbol font that any text face has: its letters are Greek
/// ones, with serifs.
const SERIF: &str = "Tinos";

/// Points in a pixel, the unit that the size of a font is given in and the one that is drawn in.
const PT_PER_PX: f64 = 0.75;

/// The characters that `font` draws for `text`, and for a symbol font the loaded face that has
/// them. Where such a font has nothing there is a space.
pub(super) fn characters<'a>(font: &LogFont, text: &'a str) -> impl Iterator<Item = (char, Option<&'static str>)> + 'a {
    // The equation editor has a font of its own that is Symbol but for its name.
    let symbol = SymbolFont::from_family(font.face.trim_start_matches("MT "));
    text.chars().map(move |c| match symbol.map(|font| font.map(c)) {
        Some(Some((c, face))) => (c, Some(face.family().unwrap_or(SERIF))),
        Some(None) => (' ', Some(SERIF)),
        None => (c, None),
    })
}

/// The font of the file where the browser has it, as the glyphs are placed for that one, and else
/// the loaded one that stands for it in the rest of the document (Carlito for Calibri). A `face`
/// that stands for a symbol font is loaded, and the font of the file has other characters.
fn css(font: &LogFont, face: Option<&str>, px: f64, fonts: &FontCache) -> String {
    let loaded = |face: &str| resolve_font_with_fallbacks(face, fonts);
    let families = match face {
        Some(face) => format!("\"{}\", serif", loaded(face)),
        None if font.face.is_empty() => "sans-serif".to_owned(),
        None => format!("\"{}\", \"{}\", sans-serif", font.face, loaded(&font.face)),
    };
    let italic = if font.italic { "italic " } else { "" };
    let bold = if font.weight >= 700 { "bold " } else { "" };
    format!("{italic}{bold}{px}px {families}")
}

/// Draws `t` in the state `dc`, whose units `m` maps to those of `p`, and moves the point that it
/// ends at if the state asks for that. The letters are `stretch` times as wide as their font has
/// them, as a picture is that a document makes wider and not higher.
///
/// Declared: a line under or through the text is left out, and so is the ground of a text that
/// asks for one and has no rectangle. A text is not cut off at its rectangle.
pub(super) fn paint(p: &dyn Painter, fonts: &FontCache, dc: &mut Dc, m: &Mat, stretch: f64, t: &EmrText) -> Result<(), JsValue> {
    let (left, top) = m.apply(t.bounds.left.into(), t.bounds.top.into());
    let (right, bottom) = m.apply(t.bounds.right.into(), t.bounds.bottom.into());
    let is_opaque = t.options & ETO_OPAQUE != 0 || dc.bk_mode == BkMode::Opaque;
    if is_opaque && right > left && bottom > top {
        p.set_fill_style_str(&dc.bk_color);
        p.fill_rect(left, top, right - left, bottom - top);
    }
    // The numbers of glyphs in the font of the file say nothing without that font.
    if t.text.is_empty() || t.options & ETO_GLYPH_INDEX != 0 {
        return Ok(());
    }

    let font = &dc.font;
    // Declared: a height above zero, which is that of a line and not of the letters, is taken for
    // the latter too.
    let px = (f64::from(font.height.unsigned_abs()) * m.c.hypot(m.d)).max(1.0);
    p.set_fill_style_str(&dc.text_color);
    p.set_text_align("left");
    p.set_text_baseline("alphabetic");

    // Each glyph stands where the file says (MS-EMF §2.2.5), a character past the first 65536
    // being two of the file's, each with its step. Without steps the font says how wide they are.
    let mut steps = t.dx.iter().map(|&step| f64::from(step) * m.x_scale() / stretch);
    let mut pieces: Vec<(String, Option<&'static str>, f64)> = Vec::new();
    for ((c, face), of_file) in characters(font, &t.text).zip(t.text.chars()) {
        match pieces.last_mut() {
            Some((text, last, _)) if t.dx.is_empty() && *last == face => text.push(c),
            _ => pieces.push((c.into(), face, steps.by_ref().take(of_file.len_utf16()).sum())),
        }
    }
    let mut last = None;
    let mut set_face = |face| {
        if last != Some(face) {
            p.set_font(&css(font, face, px, fonts));
            last = Some(face);
        }
    };
    if t.dx.is_empty() {
        for (text, face, width) in &mut pieces {
            set_face(*face);
            *width = p.measure_text_width(text);
        }
    }
    let width: f64 = pieces.iter().map(|(.., width)| width).sum();
    let before = match dc.h_align {
        HAlign::Left => 0.0,
        HAlign::Center => width / 2.0,
        HAlign::Right => width,
    };
    let below = match (dc.v_baseline, fonts.resolve(&font.face, font.weight.clamp(1, 1000) as u16, font.italic)) {
        (VBaseline::Base, _) | (_, None) => 0.0,
        (VBaseline::Top, Some(font)) => font_metrics(font, px * PT_PER_PX).ascent,
        (VBaseline::Bottom, Some(font)) => -font_metrics(font, px * PT_PER_PX).descent,
    };

    let at = if dc.update_cp { dc.cur_pt } else { t.reference };
    let (x, y) = m.apply(at.x.into(), at.y.into());
    let turn = -f64::from(font.escapement % 3600).to_radians() / 10.0;
    // Less than the rounding of a canvas to whole pixels makes is none.
    let is_plain = turn == 0.0 && (stretch - 1.0).abs() < 0.01;
    // The place of the text on its line is that before the turn, which goes round its point.
    let (mut x_on_line, y_on_line) = if is_plain { (x - before, y + below) } else { (-before, below) };
    if !is_plain {
        p.save();
        p.translate(x, y)?;
        p.scale(stretch, 1.0)?;
        p.rotate(turn)?;
    }
    for (text, face, width) in &pieces {
        set_face(*face);
        p.fill_text(text, x_on_line, y_on_line)?;
        x_on_line += width;
    }
    if !is_plain {
        p.restore();
    }

    if dc.update_cp {
        let along = match dc.h_align {
            HAlign::Left => width,
            HAlign::Center => 0.0,
            HAlign::Right => -width,
        };
        let moved = |at: i32, by: f64, scale: f64| at.saturating_add((by / scale).round() as i32);
        dc.cur_pt = PointL { x: moved(at.x, along * turn.cos() * stretch, m.a), y: moved(at.y, along * turn.sin(), m.d) };
    }
    Ok(())
}
