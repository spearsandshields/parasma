//! Icon sets (§18.3.1.49): in each cell with a number an icon, by the group that the number is
//! in. A set has three to five groups, and each but the lowest begins at a point.
//!
//! The standard has seventeen sets (§18.18.42). Excel 2010 added three to the format, and that a
//! rule can choose the icon of each group by itself, or none for it.
//!
//! The icons are drawn here from a few plain shapes, each in one colour. They mean what those in
//! the pictures of the standard mean, and any two that have other shapes there have other shapes
//! here. They are no copies: those of Excel have shades and an outline.

use std::cmp::Ordering;
use std::f64::consts::FRAC_PI_2;

use crate::cull::Rect;
use crate::engine::paint::Painter;
use crate::engine::units::pt_to_px;

use super::formula::compare_numbers;
use super::grid::PageCell;
use super::index::{attr_bool, attr_bool_on, attr_val};
use super::model::HAlign;
use super::render::{stack_lines, GRIDLINE_PX};

// How large an icon is, where it stands and its colours. Chosen from memory and from the pictures
// of the standard, and compared with the window of Excel for Mac since: size, place and order are
// as there. The shapes and colours are ours, and close. `5Arrows` to `5Rating` were not looked at.

/// How wide and high an icon is, in parts of the size of the cell's font: 16 pixels in 11 points.
const SIZE: f64 = 12.0 / 11.0;
/// What stays free between an icon and the edges of its cell, and the gridlines at the left of
/// the cell and at its top besides. An icon that has no room in there is smaller.
const GAP_PX: f64 = 1.0;
/// One that would be smaller than this does not show.
const LEAST_PX: f64 = 6.0;

/// So dark that they show on white and differ in how light they are, for a reader who cannot tell
/// red from green or prints without colours. The lightest is for what is empty, as in Excel for
/// Mac, where it is lighter still.
pub(super) const COLORS: &[(u8, &str)] = &[
    (b'r', "#D13438"),
    (b'y', "#F5B400"),
    (b'g', "#42AD60"),
    (b'e', "#7F7F7F"),
    (b's', "#C8C8C8"),
    (b'n', "#DEDEDE"),
    (b'k', "#262626"),
    (b'w', "#FFFFFF"),
    (b'b', "#2B5787"),
    (b'p', "#FF8F8F"),
];

/// Each letter in a shape is a place on the 16 pixels across an icon or down it, from `a` at the
/// left or upper edge to `q` at the other. Two letters are a disc in the middle: its radius, and
/// how many of its quarters there are, clockwise from the top. Four are a box, by its upper left
/// corner and its lower right one. More are the corners of a shape with straight sides, each
/// first across and then down.
pub(super) const SHAPES: &[(u8, &str)] = &[
    // Arrows: up, to the side, down, and between these rising and falling.
    (b'u', "ibpililpfpfibi"),
    (b's', "piipilblbfifib"),
    (b'd', "ippililbfbfibi"),
    (b'r', "ocollifocliffc"),
    (b'f', "oooflifccfilfo"),
    // Whole discs, the inside of the first one, and one with room around it.
    (b'o', "he"),
    (b'i', "ge"),
    (b'l', "fe"),
    // One, two and three quarters of a disc.
    (b'Q', "hb"),
    (b'H', "hc"),
    (b'T', "hd"),
    // A sign with three corners and one with four.
    (b'a', "ibpobo"),
    (b'q', "ibpiipbi"),
    // Smaller triangles up and down, and a dash.
    (b'h', "ieolcl"),
    (b'n', "imofcf"),
    (b'-', "bgpk"),
    // The case of a light.
    (b'#', "bbpp"),
    // A check mark, a cross and the two parts of an exclamation mark, and all of them again
    // for the inside of a disc.
    (b'v', "bjeggjmcpeho"),
    (b'x', "ceecigmcoekiommoikeocmgi"),
    (b'!', "gbkk"),
    (b'.', "gmkp"),
    (b'V', "difghjlenghm"),
    (b'X', "fggfihkflgjilkklijglfkhi"),
    (b'I', "hdjj"),
    (b',', "hljn"),
    // The cloth of a flag and its pole.
    (b'b', "ebpfej"),
    (b'p', "cbep"),
    // The bars of a rating.
    (b'1', "blep"),
    (b'2', "fiip"),
    (b'3', "jfmp"),
    (b'4', "nbqp"),
    // Four boxes: the lower ones, then the upper ones.
    (b'5', "bjhp"),
    (b'6', "jjpp"),
    (b'7', "bbhh"),
    (b'8', "jbph"),
    // A star and its inside, and the right half of each.
    (b'*', "ibkgpglknpimdpfkbggg"),
    (b'+', "iejhmhkjlmikfmgjehhh"),
    (b'/', "ibkgpglknpim"),
    (b':', "iejhmhkjlmik"),
];

/// The icons of each set, the one of the lowest group first: "The first icon in the set must be
/// shown if the cell's value is less than the 33rd percentile" (§18.3.1.49).
///
/// Read, not measured in Excel: the pictures of the standard have them in the other order, the
/// highest first, but for `4Rating`. The three sets of Excel 2010 are from memory. Declared: the
/// standard has faces for `5Rating`, and Excel has bars, which the reader is used to.
pub(super) const SETS: &[(&str, &str)] = &[
    ("3Arrows", "rd ys gu"),
    ("3ArrowsGray", "ed es eu"),
    ("3Flags", "kprb kpyb kpgb"),
    ("3TrafficLights1", "ro yo go"),
    ("3TrafficLights2", "k#rl k#yl k#gl"),
    ("3Signs", "rq ya go"),
    ("3Symbols", "rowX yokIk, gowV"),
    ("3Symbols2", "rx y!y. gv"),
    ("4Arrows", "rd yf yr gu"),
    ("4ArrowsGray", "ed ef er eu"),
    ("4RedToBlack", "ko eo po ro"),
    ("4Rating", "b1s2s3s4 b1b2s3s4 b1b2b3s4 b1b2b3b4"),
    ("4TrafficLights", "ko ro yo go"),
    ("5Arrows", "rd yf ys yr gu"),
    ("5ArrowsGray", "ed ef es er eu"),
    ("5Quarters", "kowi kowikQ kowikH kowikT ko"),
    ("5Rating", "s1s2s3s4 b1s2s3s4 b1b2s3s4 b1b2b3s4 b1b2b3b4"),
    ("3Stars", "e*n+ y*e/n: y*"),
    ("3Triangles", "rn y- gh"),
    ("5Boxes", "n5n6n7n8 b5n6n7n8 b5b6n7n8 b5b6b7n8 b5b6b7b8"),
];

/// What a rule can name in the place of an icon of its own.
const NO_ICON: &str = "NoIcons";

/// What `letter` stands for in a table.
fn named(table: &'static [(u8, &'static str)], letter: u8) -> &'static str {
    table.iter().find(|(name, _)| *name == letter).map_or("", |(_, meant)| meant)
}

fn set(name: &str) -> Option<impl DoubleEndedIterator<Item = Icon>> {
    let (_, icons) = SETS.iter().find(|(set, _)| *set == name)?;
    Some(icons.split(' ').map(Icon))
}

/// An icon: its layers from the lowest up, each a letter of [`COLORS`] and one of [`SHAPES`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Icon(pub(super) &'static str);

/// What a rule shows for the groups of its numbers.
#[derive(Debug, PartialEq)]
pub(super) struct Icons {
    /// The lowest group first, each with its icon and whether a number at the point where the
    /// group begins is in it. Declared, not measured in Excel: where a rule has no icon for a
    /// group, no weaker rule shows one either.
    groups: Vec<(Option<Icon>, bool)>,
    pub(super) shows_value: bool,
}

impl Icons {
    /// The ones of `tag`, an `<iconSet>`, whose groups begin at `points`, each a tag and a value.
    /// `own` are the tags of the icons that it chooses by itself, for its groups from the lowest
    /// on.
    ///
    /// `None` if it names a set or an icon that is not known, or has not as many points as icons.
    /// Declared, not measured in Excel: such a rule shows nothing and harms nothing. `@reverse`
    /// says nothing of icons that a rule chooses by itself, as they have no order but its own.
    /// Nor does anything go by `@percent`, as each point has a type that says it.
    pub(super) fn read(tag: &str, points: &[(&str, String)], own: &[&str]) -> Option<Self> {
        let icons: Vec<Option<Icon>> = if attr_bool_on(tag, "custom") {
            let chosen = |tag: &&str| match attr_val(tag, "iconSet")? {
                NO_ICON => Some(None),
                name => set(name)?.nth(attr_val(tag, "iconId")?.parse().ok()?).map(Some),
            };
            own.iter().map(chosen).collect::<Option<_>>()?
        } else {
            let icons = set(attr_val(tag, "iconSet").unwrap_or("3TrafficLights1"))?.map(Some);
            if attr_bool_on(tag, "reverse") { icons.rev().collect() } else { icons.collect() }
        };
        let is_full = !points.is_empty() && icons.len() == points.len();
        let groups = icons.into_iter().zip(points).map(|(icon, (point, _))| (icon, attr_bool(point, "gte", true)));
        is_full.then(|| Icons { groups: groups.collect(), shows_value: attr_bool(tag, "showValue", true) })
    }

    /// The icon of `number`, if the groups above the lowest one begin at `points`.
    ///
    /// Declared, not measured in Excel: a number is in the highest group whose point it has
    /// passed, also where the points are not in their order. It is at a point if the two are the
    /// same in the 15 digits that Excel goes by, as for the rules that compare.
    pub(super) fn of(&self, points: &[f64], number: f64) -> Option<Icon> {
        let begins = |(point, (_, holds_point)): (&f64, &(Option<Icon>, bool))| match compare_numbers(number, *point) {
            Ordering::Less => false,
            Ordering::Equal => *holds_point,
            Ordering::Greater => true,
        };
        let passed = points.iter().zip(&self.groups[1..]).rposition(begins);
        self.groups[passed.map_or(0, |point| point + 1)].0
    }
}

/// Where the icon of `cell` stands on its page: its left and upper edge and its size, in whole
/// pixels, so that its edges are sharp.
///
/// Declared, not measured in Excel: it stands at the left of its cell, wherever the text is, and
/// as high as the cell has its text. If the value does not show, it goes by the alignment of the
/// cell, and is at the left for `general`. An indent does not move it.
pub(super) fn place(cell: &PageCell) -> Option<(f64, f64, f64)> {
    let visual = cell.visual.as_ref().filter(|visual| visual.icon.is_some())?;
    let [w, h] = [cell.w, cell.h].map(|size| size - GRIDLINE_PX - 2.0 * GAP_PX);
    let size = (pt_to_px(cell.look.font.face.size_pt) * SIZE).min(w).min(h).round();
    if size < LEAST_PX {
        return None;
    }
    let across = match cell.look.side(HAlign::Left) {
        HAlign::Center if visual.hides_value => (w - size) / 2.0,
        HAlign::Right if visual.hides_value => w - size,
        _ => 0.0,
    };
    let (down, _) = stack_lines(h, size, size, 1, cell.look.v_align);
    let [x, y] = [cell.x + across, cell.y + down].map(|from| (from + GRIDLINE_PX + GAP_PX).round());
    Some((x, y, size))
}

/// Draws the icons that `view` shows of a page whose corner is at `(ox, oy)`. `cells` are those
/// that the page has there.
pub(super) fn paint_icons(p: &dyn Painter, cells: &[&PageCell], view: Rect, (ox, oy): (f64, f64)) {
    let shown = cells.iter().filter(|cell| cell.is_within(view));
    let icons: Vec<_> = shown.filter_map(|cell| Some((cell.visual.as_ref()?.icon?, place(cell)?))).collect();
    // Those that look alike together, so that each layer of theirs is one drawing. There are no
    // more kinds than the sets have.
    let mut kinds = Vec::new();
    for (icon, _) in &icons {
        if !kinds.contains(icon) {
            kinds.push(*icon);
        }
    }
    for kind in kinds {
        for layer in kind.0.as_bytes().chunks(2) {
            p.set_fill_style_str(named(COLORS, layer[0]));
            let shape = named(SHAPES, layer[1]).as_bytes();
            p.begin_path();
            for (_, (x, y, size)) in icons.iter().filter(|(icon, _)| *icon == kind) {
                draw(p, shape, (ox + x, oy + y), *size);
            }
            p.fill();
        }
    }
}

/// Adds one of the [`SHAPES`] to the path, with its left and upper edge at `(x, y)`. A box is
/// filled by itself, on whole device pixels.
fn draw(p: &dyn Painter, shape: &[u8], (x, y): (f64, f64), size: f64) {
    let at = |letter: u8| f64::from(letter - b'a') / 16.0 * size;
    match *shape {
        [radius, quarters] => {
            let (x, y, radius) = (x + size / 2.0, y + size / 2.0, at(radius));
            let is_whole = quarters == b'e';
            p.move_to(x, if is_whole { y - radius } else { y });
            let _ = p.arc(x, y, radius, -FRAC_PI_2, f64::from(quarters - b'b') * FRAC_PI_2);
        }
        [left, top, right, bottom] => p.fill_on_pixels(x + at(left), y + at(top), x + at(right), y + at(bottom), 0.0, 0.0),
        _ => {
            for (n, corner) in shape.chunks(2).enumerate() {
                let (x, y) = (x + at(corner[0]), y + at(corner[1]));
                if n == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
            }
        }
    }
}
