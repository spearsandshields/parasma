//! What a form control draws besides its caption (`x:ClientData@ObjectType`, Part 4 §19.4.2.12):
//! the box of a check box, the arrow of a drop-down, the thumb of a scroll bar. It is a picture
//! of the state that the file has. None of it can be changed, and no macro runs.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use wasm_bindgen::JsValue;

use super::render::{fill_box, frame_box};
use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

// ─── Sizes and colours ───────────────────────────────────────────────────────
//
// Declared: none of these is measured in Excel. They are guesses at its flat controls, whether
// the file asks for those (`x:NoThreeD`) or not. All but the last ones are px.

/// The side of a check box and the width of an option button, and how far from the left edge of
/// the control both are.
const BOX: f64 = 12.0;
const BOX_AT: f64 = 2.0;
/// The corners of a tick as shares of its box, and how wide its line is.
const TICK: [(f64, f64); 3] = [(0.2, 0.5), (0.42, 0.72), (0.82, 0.26)];
const TICK_LINE: f64 = 1.75;
/// How far below the top of a group box its line is, and how far that ends before the caption.
const GROUP_TOP: f64 = 7.0;
const GROUP_GAP: f64 = 3.0;
/// How wide a scroll bar is where the file does not say, and how wide it can be.
const BAR: f64 = 16.0;
const BARS: RangeInclusive<f64> = 4.0..=64.0;
/// How long the thumb of a scroll bar is at least.
const THUMB_LEN: f64 = 8.0;

/// How far from the left and from the right edge a caption keeps.
pub(super) fn caption_sides(kind: &str) -> (f64, f64) {
    match kind {
        "Checkbox" | "Radio" => (18.0, 0.0),
        "GBox" => (8.0, 8.0),
        _ => (2.0, 2.0),
    }
}
/// How far from the left edge the lines of a list keep.
pub(super) const LINE_AT: f64 = 3.0;
/// The font of those lines, which the file does not have, and of a caption that names none, and
/// its size in points.
pub(super) const FACE: &str = "Tahoma";
pub(super) const SIZE_PT: f64 = 8.0;

/// The dot of an option button, as a share of its circle.
const DOT: f64 = 0.5;
/// How wide the foot of an arrow is and how high the arrow, as shares of the smaller side of its
/// button.
const ARROW: (f64, f64) = (0.5, 1.0 / 3.0);

pub(super) const LINE: &str = "#767676";
pub(super) const SIGN: &str = "#404040";
pub(super) const PAPER: &str = "#ffffff";
pub(super) const BUTTON: &str = "#f0f0f0";
pub(super) const THUMB: &str = "#c4c4c4";
pub(super) const CHOSEN: &str = "#cce4f7";

// ─── What there is ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Control {
    /// Whether it is checked, `None` if it is neither (`x:Checked` 2, Part 4 §19.4.2.11).
    Check(Option<bool>),
    Radio(bool),
    /// A frame that its caption interrupts.
    Group,
    /// With an arrow as wide as `bar` at its right edge.
    Drop { bar: f64 },
    /// With a scroll bar as wide as `bar` at its right edge, and which of its lines are chosen.
    List { bar: f64, slider: Slider, chosen: BTreeSet<usize> },
    Spin { across: bool },
    Scroll { across: bool, slider: Slider },
}

/// Where the thumb of a scroll bar is: what is before it and its length, as shares of the way
/// that it has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Slider {
    before: f64,
    len: f64,
}

impl Slider {
    /// Of `x:Val`, `x:Min`, `x:Max` and `x:Page` (Part 4 §19.4.2.63, .41, .40, .47).
    pub(super) fn of(value: f64, min: f64, max: f64, page: f64) -> Self {
        let (range, page) = ((max - min).max(0.0), page.max(1.0));
        Slider { before: (value - min).clamp(0.0, range) / (range + page), len: page / (range + page) }
    }
}

/// The width of a scroll bar that the file says is `dx` px wide (`x:Dx`, Part 4 §19.4.2.23).
pub(super) fn bar(dx: Option<f64>) -> f64 {
    dx.filter(|dx| BARS.contains(dx)).unwrap_or(BAR)
}

impl Control {
    /// Whether the fill and the line of its shape are drawn. The others have their own.
    pub(super) fn has_shape(&self) -> bool {
        matches!(self, Control::Check(_) | Control::Radio(_))
    }

    /// Draw what is below its text in the frame of its shape. `text` is what the lines of that
    /// cover, and how high each is.
    pub(super) fn paint_ground(&self, p: &dyn Painter, (x, y, w, h): Xywh, text: Option<(Xywh, f64)>) {
        if let Control::Drop { .. } | Control::List { .. } = self {
            fill(p, PAPER, (x, y, w, h));
        }
        let (Control::List { chosen, .. }, Some(((_, first, ..), line))) = (self, text) else { return };
        for &row in chosen {
            let top = first + row as f64 * line;
            if top < y + h {
                fill(p, CHOSEN, (x, top, w, line.min(y + h - top)));
            }
        }
    }

    /// Draw the rest of it, above its text, which covers `text`.
    pub(super) fn paint(&self, p: &dyn Painter, (x, y, w, h): Xywh, text: Option<Xywh>) -> Result<(), JsValue> {
        match self {
            Control::Check(state) => {
                let side = BOX.min(w).min(h);
                let (left, top) = (x + BOX_AT, y + ((h - side) / 2.0).round());
                fill(p, if state.is_none() { THUMB } else { PAPER }, (left, top, side, side));
                frame(p, (left, top, side, side));
                if *state != Some(false) {
                    trace(p, &TICK.map(|(across, down)| (left + across * side, top + down * side)));
                    p.set_stroke_style_str(SIGN);
                    p.set_line_width(TICK_LINE);
                    p.stroke();
                }
            }
            Control::Radio(is_on) => {
                let half = BOX.min(w).min(h) / 2.0;
                let round = |radius: f64| {
                    p.begin_path();
                    p.arc(x + BOX_AT + half, y + h / 2.0, radius.max(0.0), 0.0, std::f64::consts::TAU)
                };
                // Its line lies inside.
                round(half - 0.5)?;
                p.set_fill_style_str(PAPER);
                p.fill();
                p.set_stroke_style_str(LINE);
                p.set_line_width(1.0);
                p.stroke();
                if *is_on {
                    round(half * DOT)?;
                    p.set_fill_style_str(SIGN);
                    p.fill();
                }
            }
            Control::Group => {
                let (right, foot, top) = (x + w, y + h, y + GROUP_TOP.min(h / 2.0));
                p.set_fill_style_str(LINE);
                let line = |x0: f64, y0: f64, x1: f64, y1: f64| p.fill_on_pixels(x0, y0, x1, y1, 1.0, 0.0);
                let (from, to) = text.map_or((x, x), |(left, _, w, _)| (left - GROUP_GAP, left + w + GROUP_GAP));
                line(x, top, from.clamp(x, right), top);
                line(to.clamp(x, right), top, right, top);
                line(x, foot, right, foot);
                line(x, top, x, foot);
                line(right, top, right, foot);
            }
            Control::Drop { bar } => {
                button(p, (x + (w - bar).max(0.0), y, bar.min(w), h), (0.0, 1.0));
                frame(p, (x, y, w, h));
            }
            Control::List { bar, slider, .. } => {
                scroll(p, (x + (w - bar).max(0.0), y, bar.min(w), h), false, *slider);
                frame(p, (x, y, w, h));
            }
            Control::Spin { across: true } => {
                button(p, (x, y, w / 2.0, h), (-1.0, 0.0));
                button(p, (x + w / 2.0, y, w / 2.0, h), (1.0, 0.0));
            }
            Control::Spin { across: false } => {
                button(p, (x, y, w, h / 2.0), (0.0, -1.0));
                button(p, (x, y + h / 2.0, w, h / 2.0), (0.0, 1.0));
            }
            Control::Scroll { across, slider } => scroll(p, (x, y, w, h), *across, *slider),
        }
        Ok(())
    }
}

fn fill(p: &dyn Painter, color: &str, area: Xywh) {
    p.set_fill_style_str(color);
    fill_box(p, area);
}

fn frame(p: &dyn Painter, (x, y, w, h): Xywh) {
    p.set_fill_style_str(LINE);
    frame_box(p, (x, y, x + w, y + h));
}

/// Make a path through `corners`.
fn trace(p: &dyn Painter, corners: &[(f64, f64)]) {
    p.begin_path();
    p.move_to(corners[0].0, corners[0].1);
    corners[1..].iter().for_each(|&(x, y)| p.line_to(x, y));
}

/// A button with an arrow that points `to` one side.
fn button(p: &dyn Painter, area: Xywh, to: (f64, f64)) {
    fill(p, BUTTON, area);
    frame(p, area);
    let (x, y, w, h) = area;
    let side = w.min(h).min(BAR);
    let (half, long) = (ARROW.0 * side / 2.0, ARROW.1 * side / 2.0);
    let (tip, foot) = ((x + w / 2.0 + to.0 * long, y + h / 2.0 + to.1 * long), (x + w / 2.0 - to.0 * long, y + h / 2.0 - to.1 * long));
    trace(p, &[tip, (foot.0 - to.1 * half, foot.1 - to.0 * half), (foot.0 + to.1 * half, foot.1 + to.0 * half)]);
    p.close_path();
    p.set_fill_style_str(SIGN);
    p.fill();
}

/// A scroll bar with its arrows and its thumb.
fn scroll(p: &dyn Painter, (x, y, w, h): Xywh, across: bool, slider: Slider) {
    // Along the bar and across it.
    let (long, wide) = if across { (w, h) } else { (h, w) };
    let part = |from: f64, len: f64| if across { (x + from, y, len, h) } else { (x, y + from, w, len) };
    let to = if across { (1.0, 0.0) } else { (0.0, 1.0) };
    let arrow = wide.min(BAR).min(long / 2.0);
    fill(p, PAPER, (x, y, w, h));
    let way = long - 2.0 * arrow;
    if way > 0.0 {
        let len = (slider.len * way).max(THUMB_LEN).min(way);
        let before = if slider.len < 1.0 { slider.before / (1.0 - slider.len) * (way - len) } else { 0.0 };
        fill(p, THUMB, part(arrow + before, len));
    }
    frame(p, (x, y, w, h));
    button(p, part(0.0, arrow), (-to.0, -to.1));
    button(p, part(long - arrow, arrow), to);
}
