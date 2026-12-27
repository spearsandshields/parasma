//! The texts of a metafile: which characters and faces they are drawn with, and where.

use wasm_bindgen::JsValue;

use crate::engine::fonts::{font_metrics, resolve_font_with_fallbacks, FontCache, MATH_FAMILY};
use crate::engine::paint::Painter;
use crate::engine::symbol_font::SymbolFont;
use crate::engine::transform::Mat;

use super::dc::{Dc, HAlign, VBaseline};
use super::records::{EmrText, LogFont, PointL, ETO_CLIPPED, ETO_GLYPH_INDEX, ETO_OPAQUE};

/// The face for those characters of a symbol font that any text face has: its letters are Greek
/// ones, with serifs.
const SERIF: &str = "Tinos";

/// Points in a pixel, the unit that the size of a font is given in and the one that is drawn in.
const PT_PER_PX: f64 = 0.75;

/// The symbol font that `font` is, if it is one: its text is codes of that and not characters. The
/// equation editor has a font of its own that is Symbol but for its name.
pub(super) fn symbol_font(font: &LogFont) -> Option<SymbolFont> {
    SymbolFont::from_family(font.face.trim_start_matches("MT "))
}

/// A character as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sign {
    pub c: char,
    /// The loaded face that has it, where that of the file has other characters.
    pub face: Option<&'static str>,
    /// Its size as a part of that of the text.
    pub size: f64,
}

impl Sign {
    fn is_set_as(&self, other: &Sign) -> bool {
        (self.face, self.size) == (other.face, other.size)
    }

    /// Whether it is one of the equation editor's brackets, which end where their step does. An
    /// integral goes beyond its own.
    fn is_bracket(&self) -> bool {
        self.size != 1.0 && self.c != '∫'
    }
}

/// What the equation editor has in two more fonts of its own: signs that go with letters, and
/// brackets, whole or as the parts of tall ones. No table of them is at hand. They are read off
/// the equations that are set in them, but for the dots of `L` and `O`, which are a guess.
/// Declared: any other sign of these fonts is drawn as the letter that it is stored as.
fn equation_sign(face: &str, c: char) -> Option<Sign> {
    let (c, size) = match (face, c) {
        ("MT Extra", '$') => ('ˆ', 1.0),
        ("MT Extra", 'K') => ('…', 1.0),
        ("MT Extra", 'L') => ('⋯', 1.0),
        ("MT Extra", 'M') => ('⋮', 1.0),
        ("MT Extra", 'O') => ('⋱', 1.0),
        // These are smaller and narrower in their font than in ours.
        ("Fences", 'a' | 'c') => ('(', 0.8),
        ("Fences", 'f' | 'h') => (')', 0.8),
        ("Fences", 'n') => ('{', 0.8),
        ("Fences", 's') => ('}', 0.8),
        ("Fences", 'z') => ('∫', 0.5),
        ("Fences", 'L') => ('⎡', 0.5),
        ("Fences", 'M') => ('⎢', 0.5),
        ("Fences", 'N') => ('⎣', 0.5),
        ("Fences", 'O') => ('⎤', 0.5),
        ("Fences", 'P') => ('⎥', 0.5),
        ("Fences", 'Q') => ('⎦', 0.5),
        _ => return None,
    };
    Some(Sign { c, face: Some(MATH_FAMILY), size })
}

/// Signs of one face and size, and how wide they are together.
struct Piece {
    text: String,
    of: Sign,
    width: f64,
}

/// What `font` draws for each character of `text`. Where a symbol font has nothing there is a
/// space.
pub(super) fn signs<'a>(font: &'a LogFont, text: &'a str) -> impl Iterator<Item = Sign> + 'a {
    let symbol = symbol_font(font);
    text.chars().map(move |c| match symbol {
        Some(symbol) => {
            let (c, face) = symbol.map(c).map_or((' ', None), |(c, face)| (c, face.family()));
            Sign { c, face: Some(face.unwrap_or(SERIF)), size: 1.0 }
        }
        None => equation_sign(&font.face, c).unwrap_or(Sign { c, face: None, size: 1.0 }),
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
/// Declared: a line under or through the text is left out, and so is the ground that the mode of
/// the background (MS-EMF §2.1.4) gives the text itself and not its rectangle.
pub(super) fn paint(p: &dyn Painter, fonts: &FontCache, dc: &mut Dc, m: &Mat, stretch: f64, t: &EmrText) -> Result<(), JsValue> {
    let (left, top) = m.apply(t.bounds.left.into(), t.bounds.top.into());
    let (right, bottom) = m.apply(t.bounds.right.into(), t.bounds.bottom.into());
    let has_rect = right > left && bottom > top;
    if has_rect && t.options & ETO_OPAQUE != 0 {
        p.set_fill_style_str(&dc.bk_color);
        p.fill_rect(left, top, right - left, bottom - top);
    }
    // The numbers of glyphs in the font of the file say nothing without that font.
    if t.text.is_empty() || t.options & ETO_GLYPH_INDEX != 0 {
        return Ok(());
    }

    let font = &dc.font;
    // The ascent and the descent of its letters, as parts of their size.
    let (ascent, descent) = fonts.resolve(&font.face, font.weight.clamp(1, 1000) as u16, font.italic).map_or((0.0, 0.0), |font| {
        let line = font_metrics(font, PT_PER_PX);
        (line.ascent, line.descent)
    });
    // A height above zero is that of a line, and one below it that of the letters (MS-EMF §2.2.13).
    let line = if font.height > 0 && ascent + descent > 0.0 { ascent + descent } else { 1.0 };
    let px = (f64::from(font.height.unsigned_abs()) / line * m.c.hypot(m.d)).max(1.0);
    p.set_fill_style_str(&dc.text_color);
    p.set_text_align("left");
    p.set_text_baseline("alphabetic");

    // Each glyph stands where the file says (MS-EMF §2.2.5), a character past the first 65536
    // being two of the file's, each with its step. Without steps the font says how wide they are.
    let mut steps = t.dx.iter().map(|&step| f64::from(step) * m.x_scale() / stretch);
    let mut pieces: Vec<Piece> = Vec::new();
    for (sign, of_file) in signs(font, &t.text).zip(t.text.chars()) {
        match pieces.last_mut() {
            Some(piece) if t.dx.is_empty() && piece.of.is_set_as(&sign) => piece.text.push(sign.c),
            _ => pieces.push(Piece { text: sign.c.into(), of: sign, width: steps.by_ref().take(of_file.len_utf16()).sum() }),
        }
    }
    let mut last: Option<Sign> = None;
    let mut set_font = |of: Sign| {
        if !last.is_some_and(|last| last.is_set_as(&of)) {
            p.set_font(&css(font, of.face, px * of.size, fonts));
            last = Some(of);
        }
    };
    if t.dx.is_empty() {
        for piece in &mut pieces {
            set_font(piece.of);
            piece.width = p.measure_text_width(&piece.text);
        }
    }
    let width: f64 = pieces.iter().map(|piece| piece.width).sum();
    let before = match dc.h_align {
        HAlign::Left => 0.0,
        HAlign::Center => width / 2.0,
        HAlign::Right => width,
    };
    let below = match dc.v_baseline {
        VBaseline::Base => 0.0,
        VBaseline::Top => ascent * px,
        VBaseline::Bottom => -descent * px,
    };

    let at = if dc.update_cp { dc.cur_pt } else { t.reference };
    let (x, y) = m.apply(at.x.into(), at.y.into());
    // Where y goes up it is not clear which way Windows turns a text: in the one such picture at
    // hand the bounds of the texts have it the other way, but the WMF that Windows made of the same
    // picture has it this way, and only so do the texts line up with what they name.
    let turn = -f64::from(font.escapement % 3600).to_radians() / 10.0;
    // Less than the rounding of a canvas to whole pixels makes is none.
    let is_plain = turn == 0.0 && (stretch - 1.0).abs() < 0.01;
    // The place of the text on its line is that before the turn, which goes round its point.
    let (mut x_on_line, y_on_line) = if is_plain { (x - before, y + below) } else { (-before, below) };
    let is_cut = has_rect && t.options & ETO_CLIPPED != 0;
    if is_cut || !is_plain {
        p.save();
    }
    if is_cut {
        p.begin_path();
        p.rect(left, top, right - left, bottom - top);
        p.clip();
    }
    if !is_plain {
        p.translate(x, y)?;
        p.scale(stretch, 1.0)?;
        p.rotate(turn)?;
    }
    for piece in &pieces {
        set_font(piece.of);
        let ours = if piece.of.is_bracket() { p.measure_text_width(&piece.text) } else { 0.0 };
        if ours > piece.width && piece.width > 0.0 {
            p.save();
            p.translate(x_on_line, y_on_line)?;
            p.scale(piece.width / ours, 1.0)?;
            p.fill_text(&piece.text, 0.0, 0.0)?;
            p.restore();
        } else {
            p.fill_text(&piece.text, x_on_line, y_on_line)?;
        }
        x_on_line += piece.width;
    }
    if is_cut || !is_plain {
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
