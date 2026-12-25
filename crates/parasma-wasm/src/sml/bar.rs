//! Data bars (§18.3.1.28): in each cell with a number a bar, by where that stands between two
//! points.
//!
//! The main part of a file has what Excel 2007 drew: one colour, which fades ("a gradated data
//! bar", §18.18.12), and the least and the greatest length. Excel 2010 added a part of its own
//! to the format, which the standard does not have. There a bar can have one plain colour, a
//! border, other colours for numbers below 0, a side to begin at, and an axis at 0 from which
//! the bars go to both sides.

use crate::cull::Rect;
use crate::engine::color::mix_hex;
use crate::engine::paint::Painter;

use super::grid::{PageCell, SheetPage};
use super::index::{attr_bool, attr_val};
use super::points::way;
use super::render::{frame_box, GRIDLINE_PX};

// How a bar looks. Chosen from memory and compared with the window of Excel for Mac since: lengths,
// axis, dashes and the light end are as there.

/// What stays free between a bar and the edges of its cell. The gridlines at the left of the
/// cell and at its top are free besides.
const GAP_PX: f64 = 1.0;
/// Seen in Excel for Mac: below a bar a pixel more is free than above it.
const GAP_BELOW_PX: f64 = 2.0;
/// How much white is in the light end of a bar that fades, the one where the bar ends. It has
/// its whole colour where it begins, and is as light as this over any fill. That is how light it
/// is in a picture of the list of rules in Excel 2007, and about what a cell has in Excel for Mac.
const LIGHT_END: f64 = 0.87;
/// The axis goes down the whole cell in dashes, each as long as the gap after it.
const AXIS_PX: f64 = 1.0;
const AXIS_DASH: [f64; 2] = [2.0, 2.0];

/// Where the bars of a rule begin.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Axis {
    /// At a side of the cell, those of numbers below 0 as well.
    None,
    /// At 0, which has its place between the two points.
    AtZero,
    /// In the middle of the cell, wherever 0 is.
    Middle,
}

/// What the bars of a rule look like. Colours are `#RRGGBB`, and of two the second one is for
/// numbers below 0.
#[derive(Debug, PartialEq)]
pub(super) struct Bar {
    fills: [String; 2],
    borders: Option<[String; 2]>,
    fades: bool,
    axis: Axis,
    axis_color: String,
    /// The least and the greatest, in parts of the room that there is.
    lengths: [f64; 2],
    /// Whether they begin at the right.
    from_right: bool,
    pub(super) shows_value: bool,
}

/// Where a bar lies in its cell, in parts of the width from the side at which the bars begin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Span {
    /// The place of its rule among those of the sheet.
    rule: u16,
    is_negative: bool,
    from: f64,
    to: f64,
    /// Where the axis is, if it shows.
    axis: Option<f64>,
}

impl Bar {
    /// The one of `tag`, a `<dataBar>`, with the `colors` in it by the names of their elements.
    /// `is_newer` says in which part of the file it stands, and `older` is the bar of the main
    /// part that it belongs to. `is_right_to_left` says where the columns of the sheet begin,
    /// which the bars go by if they have no direction. `None` if there is no colour for it.
    ///
    /// Excel leaves out of the newer part what the main one says already, the colour and that
    /// the value does not show. Declared, not measured: a colour that neither names is that of
    /// the numbers from 0 on, a border's that of the bar, and an axis is black.
    pub(super) fn read(tag: &str, colors: &[(&[u8], String)], is_newer: bool, older: Option<&Bar>, is_right_to_left: impl Fn() -> bool) -> Option<Self> {
        let length = |name: &str, unless: u32| f64::from(attr_val(tag, name).and_then(|percent| percent.parse().ok()).unwrap_or(unless).min(100)) / 100.0;
        let color = |name: &[u8]| colors.iter().find(|(of, _)| *of == name).map(|(_, color)| color.clone());
        let both = |color: String, negative: Option<String>| [color.clone(), negative.unwrap_or(color)];
        let fill = color(b"fillColor").or_else(|| color(b"color")).or_else(|| Some(older?.fills[0].clone()))?;
        let border = attr_bool(tag, "border", false).then(|| color(b"borderColor").unwrap_or_else(|| fill.clone()));
        let other = |name: &[u8], same: &str, unless: bool| if attr_bool(tag, same, unless) { None } else { color(name) };
        Some(Bar {
            fills: both(fill, other(b"negativeFillColor", "negativeBarColorSameAsPositive", false)),
            borders: border.map(|border| both(border, other(b"negativeBorderColor", "negativeBarBorderColorSameAsPositive", true))),
            fades: attr_bool(tag, "gradient", true),
            axis: match attr_val(tag, "axisPosition") {
                Some("middle") => Axis::Middle,
                Some("none") => Axis::None,
                _ if is_newer => Axis::AtZero,
                _ => Axis::None,
            },
            axis_color: color(b"axisColor").unwrap_or_else(|| "#000000".into()),
            lengths: [length("minLength", 10), length("maxLength", 90)],
            from_right: match attr_val(tag, "direction") {
                Some("leftToRight") => false,
                Some("rightToLeft") => true,
                _ => is_right_to_left(),
            },
            shows_value: attr_bool(tag, "showValue", true) && older.is_none_or(|older| older.shows_value),
        })
    }

    /// Where the bar of `number` lies, one of the rule at the place `rule` whose points are at
    /// `points`.
    ///
    /// "Data bar length = minLength + (cell value - minimum value in the range) / (maximum
    /// value in the range - minimum value in the range) * (maxLength - minLength)"
    /// (§18.3.1.28). A number past a point has the bar of one at it. With an axis that holds
    /// for each side of it: the numbers from 0 on have the room from there to the end, and
    /// those below 0 the other way.
    ///
    /// Declared, not measured in Excel: numbers that are all equal have the greatest length,
    /// as they have the last colour of a scale there, but a 0 beside an axis has the least. No
    /// axis shows at a side of the cell. With one in the middle the greatest number and the
    /// least one have bars of one length, whatever they are.
    pub(super) fn span(&self, rule: u16, points: &[f64], number: f64) -> Span {
        let (least, most) = (points[0], points[points.len() - 1]);
        let is_negative = number < 0.0;
        let length = |way: f64| self.lengths[0] + (self.lengths[1] - self.lengths[0]) * way;
        let (at, shows) = match self.axis {
            Axis::None => return Span { rule, is_negative, from: 0.0, to: length(way(least, most, number)), axis: None },
            Axis::Middle => (0.5, true),
            Axis::AtZero => (way(least, most, 0.0), least < 0.0 && most > 0.0),
        };
        let to = if is_negative {
            at - at * length(way(-most.min(0.0), -least, -number))
        } else {
            at + (1.0 - at) * length(if number > 0.0 { way(least.max(0.0), most, number) } else { 0.0 })
        };
        Span { rule, is_negative, from: at, to, axis: shows.then_some(at) }
    }
}

/// Draws the bars that `view` shows of a page whose corner is at `(ox, oy)`. `cells` are those
/// that the page has there.
pub(super) fn paint_bars(p: &dyn Painter, page: &SheetPage, cells: &[&PageCell], view: Rect, (ox, oy): (f64, f64)) {
    let shown = cells.iter().filter(|cell| cell.is_within(view));
    let bars = shown.filter_map(|cell| {
        let span = cell.visual.as_ref()?.bar.as_ref()?;
        let bar = page.rules.bar(span.rule)?;
        let room = (cell.w - GRIDLINE_PX - 2.0 * GAP_PX).max(0.0);
        let place = |part: f64| ox + cell.x + GRIDLINE_PX + GAP_PX + room * if bar.from_right { 1.0 - part } else { part };
        Some(((span.rule, span.is_negative, place(span.from).to_bits(), place(span.to).to_bits()), span.axis.map(place), *cell))
    });
    // Those that look alike one after the other, and of these the ones of one place and length,
    // which share what they fade by.
    let mut bars: Vec<_> = bars.collect();
    bars.sort_unstable_by_key(|(key, ..)| *key);
    for alike in bars.chunk_by(|((rule, sign, ..), ..), ((other, other_sign, ..), ..)| (rule, sign) == (other, other_sign)) {
        let (rule, is_negative, ..) = alike[0].0;
        let Some(bar) = page.rules.bar(rule) else { continue };
        let boxes = alike.iter().filter_map(|((.., from, to), _, cell)| {
            let (from, to) = (f64::from_bits(*from), f64::from_bits(*to));
            let (y0, y1) = (oy + cell.y + GRIDLINE_PX + GAP_PX, oy + cell.y + cell.h - GAP_BELOW_PX);
            (from != to && y0 < y1).then_some((from, to, y0, y1))
        });

        let color = &bar.fills[usize::from(is_negative)];
        p.set_fill_style_str(color);
        let stops = [(0.0, color.clone()), (1.0, mix_hex(color, "#FFFFFF", LIGHT_END))];
        let mut faded = None;
        for (from, to, y0, y1) in boxes.clone() {
            if bar.fades && faded != Some((from, to)) {
                faded = Some((from, to));
                // Without it the plain colour is set.
                let _ = p.set_linear_gradient(from, 0.0, to, 0.0, &stops);
            }
            p.fill_on_pixels(from.min(to), y0, from.max(to), y1, 0.0, 0.0);
        }
        if let Some(borders) = &bar.borders {
            p.set_fill_style_str(&borders[usize::from(is_negative)]);
            boxes.for_each(|(from, to, y0, y1)| frame_box(p, (from.min(to), y0, from.max(to), y1)));
        }
        p.set_stroke_style_str(&bar.axis_color);
        for (_, axis, cell) in alike {
            let (Some(x), y) = (*axis, oy + cell.y) else { continue };
            // Counted from the top of the sheet, so that the dashes of one cell go on in the next.
            p.dash_on_pixels(x, y, x, y + cell.h, AXIS_PX, oy, &AXIS_DASH);
        }
    }
}
