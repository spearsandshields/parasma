//! The outlines of DrawingML shapes: the presets of `a:prstGeom` (§20.1.9.18)
//! and the custom shapes of `a:custGeom` (§20.1.9.8).
//!
//! Both are defined the same way. Adjust values and formulas over the size of
//! the shape give a list of guides ([`OPERATORS`], [`BUILT_INS`]), and paths
//! are drawn between points that name them ([`Pen`]). A preset's definition is
//! a record of a generated table ([`presets`]), run by [`preset_outline`]; a
//! custom shape's is its markup, read by [`custom_outline`]. Either gives an
//! [`Outline`] in SHAPE-LOCAL px (origin = the box's top-left corner): where
//! the shape's text stands, and a list of [`ShapePath`]s that knows nothing of
//! a canvas. [`trace_path`] walks one onto a painter's current path for its
//! caller to fill, stroke or clip to.
//!
//! Holes: a path is filled by the canvas's nonzero rule, and an inner outline
//! runs against its outer one in every preset that has a hole.
//!
//! Angles: DrawingML and the canvas agree that 0° is 3 o'clock and that they
//! grow clockwise. In a file they are 60000ths of a degree.

mod presets;

use std::borrow::Cow;
use std::collections::HashMap;

use crate::engine::transform::Mat;
use crate::engine::units::{emu_to_px, EMU_PER_PX};
use PathCmd::*;

/// How far the points of `paths` lie out of a frame `w` by `h` px, px. The ones that bend a
/// curve count as well, which it may not reach.
pub(crate) fn outside<'a>(paths: impl IntoIterator<Item = &'a [PathCmd]>, (w, h): (f64, f64)) -> f64 {
    let out = |x: f64, y: f64| (-x).max(x - w).max(-y).max(y - h);
    let each = |cmd: &PathCmd| match *cmd {
        PathCmd::MoveTo { x, y } | PathCmd::LineTo { x, y } => out(x, y),
        PathCmd::Cubic { x1, y1, x2, y2, x, y } => out(x1, y1).max(out(x2, y2)).max(out(x, y)),
        PathCmd::Quad { x1, y1, x, y } => out(x1, y1).max(out(x, y)),
        PathCmd::Arc { cx, cy, rx, ry, .. } => out(cx - rx, cy - ry).max(out(cx + rx, cy + ry)),
        PathCmd::Close => 0.0,
    };
    paths.into_iter().flatten().map(each).fold(0.0, f64::max)
}

/// One path command in shape-local px. The painter maps these 1:1 onto canvas
/// `moveTo/lineTo/bezierCurveTo/quadraticCurveTo/ellipse/closePath`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PathCmd {
    MoveTo { x: f64, y: f64 },
    LineTo { x: f64, y: f64 },
    Cubic { x1: f64, y1: f64, x2: f64, y2: f64, x: f64, y: f64 },
    Quad { x1: f64, y1: f64, x: f64, y: f64 },
    /// Elliptical arc: centre + radii + start angle (deg, 0° = 3 o'clock,
    /// y-down) + sweep (deg, positive = clockwise). The canvas draws an
    /// implicit line from the current point to the arc's start.
    Arc {
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        start_deg: f64,
        sweep_deg: f64,
    },
    Close,
}

/// One path of a shape (`a:path`, §20.1.9.15), in shape-local px, with its own
/// share of the shape's fill and line: a `cube` fills three faces and strokes
/// a fourth path round them.
///
/// Deviation, declared: a shape is filled along all its paths before its line
/// is drawn along any, so the fill of a later path does not hide the line of
/// an earlier one. Of the presets it shows in `cloudCallout`, where a bubble
/// lies over the edge of the cloud.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShapePath {
    pub cmds: Vec<PathCmd>,
    /// The shade of the shape's fill it is filled with (`a:path@fill`): its
    /// luminance as a multiple of the fill's; `None` for no fill.
    pub fill: Option<f64>,
    /// Whether the shape's line is drawn along it (`a:path@stroke`).
    pub stroke: bool,
}

/// A path with the shape's own fill and line.
impl From<Vec<PathCmd>> for ShapePath {
    fn from(cmds: Vec<PathCmd>) -> Self {
        ShapePath { cmds, fill: Some(1.0), stroke: true }
    }
}

/// What the definition of a shape gives in a box of one size.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outline {
    pub paths: Vec<ShapePath>,
    /// The rectangle its text stands in (`a:rect`, §20.1.9.22): how far in it
    /// is from each side of the box.
    pub text: Insets,
}

/// How far a text stands in from each side of a box, px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Insets {
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
}

impl Insets {
    /// Those of a text that names none: 0.1 inch at the left and the right, 0.05 inch at
    /// the top and the bottom, in DrawingML (`bodyPr@lIns`, `@tIns`, `@rIns`, `@bIns`,
    /// §21.1.2.1.1) and in VML (`v:textbox@inset`, Part 4 §19.1.2.22).
    pub(crate) fn text_default() -> Self {
        let (across, down) = (emu_to_px(91_440), emu_to_px(45_720));
        Insets { left: across, top: down, right: across, bottom: down }
    }

    /// Those of the text rectangle with the edges `[left, top, right, bottom]`
    /// in a box of the size `(w, h)`, both in units of `px`.
    ///
    /// Deviations, declared: what lies outside of the box is not used, where
    /// the standard lets a rectangle "extend the text bounding box"; and one
    /// that is not a pixel wide or high, or is inside out, is the whole box.
    fn of_text_rect([left, top, right, bottom]: [f64; 4], (w, h): (f64, f64), px: f64) -> Self {
        let [left, top, right, bottom] = [left, top, w - right, h - bottom].map(|side| side.max(0.0) * px);
        if w * px - left - right >= 1.0 && h * px - top - bottom >= 1.0 {
            Insets { left, top, right, bottom }
        } else {
            Insets::default()
        }
    }

    /// Those of the text rectangle of a shape that `shape` places, for its
    /// text, which `text` places in the same frame: it does not mirror with the
    /// shape, and may turn in another way ([`Transform::text`]). The rectangle
    /// keeps its size, its two sides exchanged if `on_end`, and its middle
    /// stays where the shape has it, so the text is still in the outline.
    ///
    /// Declared: it does not leave the frame for that, as it would in a few
    /// outlines, and only for a text a quarter turn off its shape.
    ///
    /// [`Transform::text`]: crate::engine::transform::Transform::text
    pub(crate) fn for_text(self, shape: &Mat, text: &Mat, on_end: bool) -> Self {
        if self == Insets::default() || shape == text {
            return self;
        }
        let turn = text.inverse().compose(shape);
        let (mut across, mut down) = ((self.left + self.right) / 2.0, (self.top + self.bottom) / 2.0);
        if on_end {
            (across, down) = (down, across);
        }
        let (x, y) = ((self.left - self.right) / 2.0, (self.top - self.bottom) / 2.0);
        let x_off = (turn.a * x + turn.c * y).clamp(-across, across);
        let y_off = (turn.b * x + turn.d * y).clamp(-down, down);
        Insets { left: across + x_off, top: down + y_off, right: across - x_off, bottom: down - y_off }
    }

    /// These insets of a box, as a text in it has them that is turned by a
    /// quarter to the right: its lines start at the top of the box.
    pub(crate) fn turned_right(self) -> Self {
        Insets { left: self.top, top: self.right, right: self.bottom, bottom: self.left }
    }

    /// [`Self::turned_right`] for a quarter to the left: they start at its foot.
    pub(crate) fn turned_left(self) -> Self {
        Insets { left: self.bottom, top: self.left, right: self.top, bottom: self.right }
    }

    /// These insets of a text, from the sides of a box `width` px wide in which
    /// the rectangle for it is `room` in ([`Insets::for_text`]).
    ///
    /// Declared: where a rectangle that is not the whole box is as narrow as
    /// they are, they get narrower and leave a pixel in the middle of it. Text
    /// in no width at all is not wrapped, and would run far out of the outline.
    pub(crate) fn inside(self, room: Insets, width: f64) -> Self {
        let mut all = Insets {
            left: self.left + room.left,
            top: self.top + room.top,
            right: self.right + room.right,
            bottom: self.bottom + room.bottom,
        };
        let over = all.left + all.right + 1.0 - width;
        if over > 0.0 && room != Insets::default() {
            all.left -= over / 2.0;
            all.right -= over / 2.0;
        }
        all
    }
}

// ─── painting the IR ────────────────────────────────────────────────────────

/// Walk a [`PathCmd`] list onto `p`'s current path, with the shape's origin at
/// `at` — `(0, 0)` for a caller that has already translated the context to the
/// shape, the frame's top-left corner for one drawing in page coordinates.
/// The caller opens the path (`begin_path`) and decides what the path is for
/// (`fill`, `stroke`, `clip`).
///
/// `Arc` maps to `ellipse()` (start/sweep degrees → start/end radians,
/// negative sweep = anticlockwise).
pub(crate) fn trace_path(p: &dyn crate::engine::paint::Painter, cmds: &[PathCmd], at: (f64, f64)) {
    let (dx, dy) = at;
    for c in cmds {
        match *c {
            MoveTo { x, y } => p.move_to(dx + x, dy + y),
            LineTo { x, y } => p.line_to(dx + x, dy + y),
            Cubic { x1, y1, x2, y2, x, y } => p.bezier_curve_to(dx + x1, dy + y1, dx + x2, dy + y2, dx + x, dy + y),
            Quad { x1, y1, x, y } => p.quadratic_curve_to(dx + x1, dy + y1, dx + x, dy + y),
            Arc { cx, cy, rx, ry, start_deg, sweep_deg } => {
                let _ = p.ellipse_with_anticlockwise(
                    dx + cx,
                    dy + cy,
                    rx.max(0.0),
                    ry.max(0.0),
                    0.0,
                    start_deg.to_radians(),
                    (start_deg + sweep_deg).to_radians(),
                    sweep_deg < 0.0,
                );
            }
            Close => p.close_path(),
        }
    }
}

/// Walk the paths of a shape that are filled onto `p`'s current path, as one:
/// its silhouette.
pub(crate) fn trace_filled(p: &dyn crate::engine::paint::Painter, paths: &[ShapePath], at: (f64, f64)) {
    paths.iter().filter(|path| path.fill.is_some()).for_each(|path| trace_path(p, &path.cmds, at));
}

/// Walk the paths of a shape that its line is drawn along onto `p`'s current
/// path.
pub(crate) fn trace_stroked(p: &dyn crate::engine::paint::Painter, paths: &[ShapePath], at: (f64, f64)) {
    paths.iter().filter(|path| path.stroke).for_each(|path| trace_path(p, &path.cmds, at));
}

// ─── the shape a picture is cropped to ──────────────────────────────────────

/// The presets whose outline is the shape's whole box, so that
/// [`PictureShape::of`] can tell that such a geometry is the frame a picture
/// already fills, and skip the path altogether.
const RECT_PRESETS: [&str; 3] = ["rect", "flowChartProcess", "actionButtonBlank"];

/// The shape a picture is cropped to: the preset geometry in its shape
/// properties (`a:prstGeom`, §20.1.9.18) and that preset's adjust guides
/// (`a:avLst/a:gd`, §20.1.9.5). Word writes one for "Crop to Shape", and
/// every format can carry one.
///
/// The preset is kept by name, not as a built path, because the path needs
/// the frame's px size and a spreadsheet picture's frame is only sized at
/// paint, by its anchor.
///
/// A picture set to the plain rectangle has no `PictureShape` at all: that
/// rectangle IS the frame, so there is nothing to crop to. Which matters —
/// Word, PowerPoint and Excel write `prst="rect"` on an ordinary picture, so
/// that is nearly every picture there is (measured over a 3,438-file corpus
/// of docx/pptx/xlsx: of its 1,848 pictures, 1,844 are `rect`, one is a
/// `roundRect` and three carry no geometry at all), and every one of them
/// must keep drawing exactly the ops it drew before pictures had a
/// silhouette.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PictureShape {
    preset: String,
    adjs: Vec<(String, f64)>,
}

impl PictureShape {
    /// The shape a picture whose `a:prstGeom@prst` is `preset` crops to,
    /// adjusted by each `(a:gd@name, a:gd@fmla)` pair of `guides`. `None` for
    /// a picture with no preset geometry, or one set to the plain rectangle.
    ///
    /// Deviation, declared: a picture's `a:custGeom` (a silhouette Word draws
    /// by hand, §20.1.9.8) is not read, and such a picture draws as its whole
    /// rectangle. No picture in that corpus carried one, 0 of 1,848.
    pub(crate) fn of<'a>(preset: Option<&str>, guides: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<Self> {
        let preset = preset.map(str::trim).filter(|p| !RECT_PRESETS.contains(p))?;
        let adjs = guides
            .into_iter()
            .filter_map(|(name, fmla)| adjust_value(fmla).map(|v| (name.to_owned(), v)))
            .collect();
        Some(PictureShape { preset: preset.to_owned(), adjs })
    }

    /// This shape's paths in a `w × h` px frame, shape-local. `None` for a
    /// name that is no preset and for a line, which has no inside: the picture
    /// then draws as its whole rectangle.
    pub(crate) fn paths(&self, w: f64, h: f64) -> Option<Vec<ShapePath>> {
        preset_paths(&self.preset, w, h, &self.adjs).filter(|paths| paths.iter().any(|path| path.fill.is_some()))
    }
}

// ─── numbers ───────────────────────────────────────────────────────────────────

/// The value of one adjust guide: `a:gd@fmla` of the literal form `val N`
/// (§20.1.9.11 — the only guide form Word, PowerPoint and Excel write into an
/// `a:avLst`, §20.1.9.5). Anything else (`*/ 2 1`, `+- a b c`, …) is `None`,
/// so the preset's own default applies ([`preset_paths`]).
pub(crate) fn adjust_value(fmla: &str) -> Option<f64> {
    let rest = fmla.trim().strip_prefix("val")?.trim();
    if rest.is_empty() {
        return None;
    }
    rest.parse::<f64>().ok()
}

/// Point on an axis-aligned ellipse at `deg` degrees (0° = 3 o'clock, y-down
/// clockwise) — where `Arc` starts/ends, for exact `MoveTo`/`LineTo` joins.
fn ell_pt(cx: f64, cy: f64, rx: f64, ry: f64, deg: f64) -> (f64, f64) {
    let (sin, cos) = sin_cos(deg);
    (cx + rx * cos, cy + ry * sin)
}

/// The sine and cosine of `deg` degrees, exact at each quarter turn, where
/// most arcs of a shape begin and end.
fn sin_cos(deg: f64) -> (f64, f64) {
    match quarter(deg) {
        Some(0) => (0.0, 1.0),
        Some(1) => (1.0, 0.0),
        Some(2) => (0.0, -1.0),
        Some(_) => (-1.0, 0.0),
        None => deg.to_radians().sin_cos(),
    }
}

/// Which quarter turn `deg` degrees is, 0 to 3, if it is one.
fn quarter(deg: f64) -> Option<i64> {
    let turns = deg / 90.0;
    (turns == turns.trunc()).then(|| (turns as i64).rem_euclid(4))
}

// ─── guide formulas (§20.1.9.11 `a:gd@fmla`) ────────────────────────────────

/// An operator of a guide formula: its name, the number of operands it takes
/// and what it makes of them. An angle is in 60000ths of a degree
/// (`ST_Angle`, §20.1.10.3).
type Operator = (&'static str, usize, fn(f64, f64, f64) -> f64);

/// Every operator of a guide formula. The table of presets counts them, the
/// guides of [`BUILT_INS`], and the names of [`COMMANDS`], [`FILL_MODES`] and
/// [`ADJUSTS`] in the order they stand here: after a change to one, run
/// `scripts/generate-preset-shapes.py`.
const OPERATORS: [Operator; 17] = [
    ("*/", 3, |x, y, z| x * y / z),
    ("+-", 3, |x, y, z| x + y - z),
    ("+/", 3, |x, y, z| (x + y) / z),
    ("?:", 3, |x, y, z| if x > 0.0 { y } else { z }),
    ("abs", 1, |x, _, _| x.abs()),
    ("at2", 2, |x, y, _| y.atan2(x).to_degrees() * 60_000.0),
    ("cat2", 3, |x, y, z| x * z.atan2(y).cos()),
    ("cos", 2, |x, y, _| x * sin_cos(y / 60_000.0).1),
    ("max", 2, |x, y, _| x.max(y)),
    ("min", 2, |x, y, _| x.min(y)),
    ("mod", 3, |x, y, z| (x * x + y * y + z * z).sqrt()),
    ("pin", 3, |x, y, z| if y < x { x } else if y > z { z } else { y }),
    ("sat2", 3, |x, y, z| x * z.atan2(y).sin()),
    ("sin", 2, |x, y, _| x * sin_cos(y / 60_000.0).0),
    ("sqrt", 1, |x, _, _| x.sqrt()),
    ("tan", 2, |x, y, _| x * (y / 60_000.0).to_radians().tan()),
    ("val", 1, |x, _, _| x),
];

/// The value of the operator `op` of [`OPERATORS`] on `x`, `y` and `z`.
/// Always a number: a division by zero, the root of a negative and an
/// overflow are 0.
fn apply(op: usize, [x, y, z]: [f64; 3]) -> f64 {
    let value = OPERATORS[op].2(x, y, z);
    if value.is_finite() { value } else { 0.0 }
}

/// A guide every shape has: its name and its value in a `w` by `h` box.
type BuiltIn = (&'static str, fn(f64, f64) -> f64);

/// The guides every shape has without defining them (§20.1.10.56).
///
/// Beyond the standard's list: `ssd3` to `ssd12`, `wd12`, `wd32`, `hd10`,
/// `hd12` and `hd32`, some of which its own preset definitions use.
const BUILT_INS: [BuiltIn; 43] = [
    ("w", |w, _| w), ("h", |_, h| h), ("ss", f64::min), ("ls", f64::max),
    ("l", |_, _| 0.0), ("t", |_, _| 0.0), ("r", |w, _| w), ("b", |_, h| h),
    ("hc", |w, _| w / 2.0), ("vc", |_, h| h / 2.0),
    ("wd2", |w, _| w / 2.0), ("wd3", |w, _| w / 3.0), ("wd4", |w, _| w / 4.0),
    ("wd5", |w, _| w / 5.0), ("wd6", |w, _| w / 6.0), ("wd8", |w, _| w / 8.0),
    ("wd10", |w, _| w / 10.0), ("wd12", |w, _| w / 12.0), ("wd32", |w, _| w / 32.0),
    ("hd2", |_, h| h / 2.0), ("hd3", |_, h| h / 3.0), ("hd4", |_, h| h / 4.0),
    ("hd5", |_, h| h / 5.0), ("hd6", |_, h| h / 6.0), ("hd8", |_, h| h / 8.0),
    ("hd10", |_, h| h / 10.0), ("hd12", |_, h| h / 12.0), ("hd32", |_, h| h / 32.0),
    ("ssd2", |w, h| w.min(h) / 2.0), ("ssd3", |w, h| w.min(h) / 3.0),
    ("ssd4", |w, h| w.min(h) / 4.0), ("ssd5", |w, h| w.min(h) / 5.0),
    ("ssd6", |w, h| w.min(h) / 6.0), ("ssd8", |w, h| w.min(h) / 8.0),
    ("ssd16", |w, h| w.min(h) / 16.0), ("ssd32", |w, h| w.min(h) / 32.0),
    ("cd2", |_, _| 10_800_000.0), ("cd4", |_, _| 5_400_000.0),
    ("cd8", |_, _| 2_700_000.0), ("3cd4", |_, _| 16_200_000.0),
    ("3cd8", |_, _| 8_100_000.0), ("5cd8", |_, _| 13_500_000.0),
    ("7cd8", |_, _| 18_900_000.0),
];

// ─── drawing the paths of a shape (§20.1.9.15 `a:path`) ─────────────────────

/// What a command of a path draws.
#[derive(Clone, Copy)]
enum Command {
    Move,
    Line,
    Cubic,
    Quad,
    Arc,
    Close,
}

/// The commands of a path, each with the number of operands it takes: the
/// coordinates of its points, or an arc's radii, start angle and sweep.
const COMMANDS: [(&str, Command, usize); 6] = [
    ("moveTo", Command::Move, 2),
    ("lnTo", Command::Line, 2),
    ("cubicBezTo", Command::Cubic, 6),
    ("quadBezTo", Command::Quad, 4),
    ("arcTo", Command::Arc, 4),
    ("close", Command::Close, 0),
];

/// How a path is filled (`ST_PathFillMode`, §20.1.10.37), as [`ShapePath::fill`].
///
/// The standard gives no amounts. These are calibrated to PowerPoint's
/// rendering of a cube, a can and a bevel, where a lit face has about 1.25
/// times the luminance of the fill and a shaded one about 0.75. The standard's
/// own pictures (§20.1.10.56) differ, most for `lighten` and `darken`: they
/// mix the fill with white or black, 20 % of it for the `Less` modes and 40 %
/// for the others.
const FILL_MODES: [(&str, Option<f64>); 6] = [
    ("norm", Some(1.0)),
    ("none", None),
    ("lighten", Some(1.2)),
    ("lightenLess", Some(1.25)),
    ("darken", Some(0.8)),
    ("darkenLess", Some(0.75)),
];

/// The farthest a path may reach from its shape's box, px. It keeps every sum
/// a path is drawn with finite, whatever its file says.
const FARTHEST_PX: f64 = 1e7;

/// Draws a shape's paths, command by command, from their own units into the
/// shape's box in px.
#[derive(Default)]
struct Pen {
    paths: Vec<ShapePath>,
    /// Px to a unit of the open path, across and down.
    scale: (f64, f64),
    /// The current point and the start of its sub-path, px.
    at: (f64, f64),
    start: (f64, f64),
}

impl Pen {
    /// Begin a path whose units are `scale` px.
    fn open(&mut self, scale: (f64, f64), fill: Option<f64>, stroke: bool) {
        self.paths.push(ShapePath { cmds: Vec::with_capacity(8), fill, stroke });
        self.scale = scale;
        (self.at, self.start) = Default::default();
    }

    /// Draw `command` with its operands. `None` for a wrong number of them or
    /// no open path.
    fn draw(&mut self, command: Command, operands: &[f64]) -> Option<()> {
        let px = |v: f64, scale: f64| {
            let v = v * scale;
            if v.is_nan() { 0.0 } else { v.clamp(-FARTHEST_PX, FARTHEST_PX) }
        };
        let (sx, sy) = self.scale;
        let cmds = &mut self.paths.last_mut()?.cmds;
        let cmd = match (command, operands) {
            (Command::Move, &[x, y]) => MoveTo { x: px(x, sx), y: px(y, sy) },
            (Command::Line, &[x, y]) => LineTo { x: px(x, sx), y: px(y, sy) },
            (Command::Cubic, &[x1, y1, x2, y2, x, y]) => {
                Cubic { x1: px(x1, sx), y1: px(y1, sy), x2: px(x2, sx), y2: px(y2, sy), x: px(x, sx), y: px(y, sy) }
            }
            (Command::Quad, &[x1, y1, x, y]) => Quad { x1: px(x1, sx), y1: px(y1, sy), x: px(x, sx), y: px(y, sy) },
            (Command::Close, []) => Close,
            (Command::Arc, &[wr, hr, start, sweep]) => {
                let (rx, ry) = (px(wr, sx).max(0.0), px(hr, sy).max(0.0));
                let from = ellipse_parameter(start / 60_000.0, wr, hr);
                let to = ellipse_parameter(start / 60_000.0 + (sweep / 60_000.0).clamp(-360.0, 360.0), wr, hr);
                let (dx, dy) = ell_pt(0.0, 0.0, rx, ry, from);
                let (cx, cy) = (self.at.0 - dx, self.at.1 - dy);
                self.at = ell_pt(cx, cy, rx, ry, to);
                // One ellipse drawn in arcs that follow on is one arc.
                if let Some(Arc { rx: last_rx, ry: last_ry, start_deg, sweep_deg, .. }) = cmds.last_mut() {
                    let whole = *sweep_deg + to - from;
                    if (*last_rx, *last_ry) == (rx, ry)
                        && quarter(from - *start_deg - *sweep_deg) == Some(0)
                        && whole.abs() <= 360.0
                        && whole.abs() > sweep_deg.abs()
                    {
                        *sweep_deg = whole;
                        return Some(());
                    }
                }
                cmds.push(Arc { cx, cy, rx, ry, start_deg: from, sweep_deg: to - from });
                return Some(());
            }
            _ => return None,
        };
        match cmd {
            MoveTo { x, y } => (self.at, self.start) = ((x, y), (x, y)),
            LineTo { x, y } | Cubic { x, y, .. } | Quad { x, y, .. } => self.at = (x, y),
            _ => self.at = self.start,
        }
        cmds.push(cmd);
        Some(())
    }

    /// The outline of the paths that draw something, `None` when none does.
    fn finish(mut self, text: Insets) -> Option<Outline> {
        self.paths.retain(|p| p.cmds.iter().any(|c| !matches!(c, MoveTo { .. } | Close)));
        (!self.paths.is_empty()).then_some(Outline { paths: self.paths, text })
    }
}

/// Where the point that lies in direction `deg` from the centre of an ellipse
/// of radii `rx` and `ry` sits on it, as the angle [`Arc`] counts in: the
/// ellipse's parameter, turning with `deg` through every full turn. The
/// `stAng` and `swAng` of an `a:arcTo` (§20.1.9.4) are directions: only so do
/// the standard's own outlines close (`cloud`, `moon`, `gear6`).
fn ellipse_parameter(deg: f64, rx: f64, ry: f64) -> f64 {
    if rx == ry || quarter(deg).is_some() {
        return deg;
    }
    let (sin, cos) = sin_cos(deg);
    let t = (rx * sin).atan2(ry * cos).to_degrees();
    t + ((deg - t) / 360.0).round() * 360.0
}

// ─── presets (§20.1.9.18 `a:prstGeom`) ──────────────────────────────────────

/// The adjust values the presets have between them.
const ADJUSTS: [&str; 11] = ["adj", "adj1", "adj2", "adj3", "adj4", "adj5", "adj6", "adj7", "adj8", "hf", "vf"];

/// The paths of the preset `name`, of which [`preset_outline`] has the rest.
pub(crate) fn preset_paths(name: &str, w: f64, h: f64, adjs: &[(String, f64)]) -> Option<Vec<ShapePath>> {
    preset_outline(name, w, h, adjs).map(|outline| outline.paths)
}

/// The outline of the preset `name` (`ST_ShapeType`, §20.1.10.56) in a `w` by
/// `h` px box, with the adjust values `adjs` (`a:avLst`, §20.1.9.5) in place
/// of its own where they name one. `None` for a name that is no preset.
///
/// Its record in the table is run once from start to end, and no other is
/// looked at. No preset uses an absolute length, so it is drawn in px.
pub(crate) fn preset_outline(name: &str, w: f64, h: f64, adjs: &[(String, f64)]) -> Option<Outline> {
    const COMMAND: usize = OPERATORS.len();
    const PATH: usize = COMMAND + COMMANDS.len();
    const ADJUST: usize = PATH + 1;

    let at = presets::PRESETS.binary_search_by_key(&name, |(preset, _)| preset).ok()?;
    let mut record = presets::PRESETS[at].1.iter();
    // Its own guides, whose places follow those of the built-in ones.
    let mut guides: Vec<f64> = Vec::new();
    let mut pen = Pen::default();
    let mut text = Insets::default();
    while let Some(&code) = record.next() {
        let code = usize::from(code);
        let count = match code {
            0..COMMAND => OPERATORS[code].1,
            COMMAND..PATH => COMMANDS[code - COMMAND].2,
            PATH => 3,
            ADJUST => 2,
            _ => 4,
        };
        // An operand is a number of 7 bits to the byte, the lowest first: twice
        // the place of a guide, or one more than twice a literal, whose sign is
        // its lowest bit.
        let mut operands = [0.0; 6];
        for operand in &mut operands[..count] {
            let (mut coded, mut shift) = (0usize, 0);
            for &byte in record.by_ref() {
                coded |= usize::from(byte & 0x7F) << shift;
                shift += 7;
                if byte < 0x80 {
                    break;
                }
            }
            *operand = match (coded & 1, (coded >> 2) as f64) {
                (0, _) => match BUILT_INS.get(coded >> 1) {
                    Some((_, value)) => value(w, h),
                    None => guides[(coded >> 1) - BUILT_INS.len()],
                },
                (_, literal) if coded & 2 == 0 => literal,
                (_, literal) => -literal - 1.0,
            };
        }
        let [x, y, z, last, ..] = operands;
        match code {
            0..COMMAND => guides.push(apply(code, [x, y, z])),
            COMMAND..PATH => pen.draw(COMMANDS[code - COMMAND].1, &operands[..count])?,
            PATH => {
                let scale = |own: f64, px: f64| if own > 0.0 { px / own } else { 1.0 };
                let paint = z as usize;
                pen.open((scale(x, w), scale(y, h)), FILL_MODES[paint / 2].1, paint % 2 == 1);
            }
            ADJUST => guides.push(adjust(ADJUSTS[x as usize], adjs).unwrap_or(y)),
            _ => text = Insets::of_text_rect([x, y, z, last], (w, h), 1.0),
        }
    }
    pen.finish(text)
}

/// The value `adjs` gives the adjust value `name`. The first one is `adj` in
/// a preset that has no other and `adj1` in the rest, and a file may use
/// either name for either.
fn adjust(name: &str, adjs: &[(String, f64)]) -> Option<f64> {
    let named = |name| adjs.iter().find(|(own, _)| own == name).map(|(_, value)| *value);
    named(name).or_else(|| match name {
        "adj" => named("adj1"),
        "adj1" => named("adj"),
        _ => None,
    })
}

// ─── custom geometry (§20.1.9.8 `a:custGeom`) ────────────────────────────────

/// The outline of the `<a:custGeom>` markup `xml` in a `w_px` by `h_px` box.
/// Its guides (`a:avLst`, `a:gdLst`) are evaluated once each, in the order of
/// the file, in EMU, and so is its text rectangle (`a:rect`, §20.1.9.22), the
/// whole box where it has none; a path is drawn from its own units
/// (`a:path@w`, `@h`), or in EMU where it names none. `None` when it draws
/// nothing or a command is malformed: the caller then draws the shape's
/// rectangle.
///
/// An operand is a number or the name of a guide defined before it; any other
/// is 0, as is a guide with no readable formula, so a formula never waits on
/// another. Not read: `a:path@extrusionOk`, which only a 3-D extrusion needs,
/// and the handles and connection sites.
///
/// Deviation, declared: a path with no size of its own, and a number that is
/// an edge of the text rectangle, in a group that scales its shapes, are drawn
/// at their unscaled size.
pub(crate) fn custom_outline(xml: &str, w_px: f64, h_px: f64) -> Option<Outline> {
    use quick_xml::events::Event;

    let mut guides = Guides { size: (w_px * EMU_PER_PX, h_px * EMU_PER_PX), named: HashMap::new() };
    let mut pen = Pen::default();
    let mut text = Insets::default();
    let mut operands: Vec<f64> = Vec::new();
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(e) => {
                let coordinates: &[&str] = match e.local_name().as_ref() {
                    b"pt" => &["x", "y"],
                    b"arcTo" => &["wR", "hR", "stAng", "swAng"],
                    b"gd" => {
                        guides.define(attr(&e, "name"), attr(&e, "fmla"));
                        &[]
                    }
                    b"rect" => {
                        let edges = ["l", "t", "r", "b"].map(|edge| guides.value(attr(&e, edge)));
                        text = Insets::of_text_rect(edges, guides.size, 1.0 / EMU_PER_PX);
                        &[]
                    }
                    b"path" => {
                        let scale = |size, px| number(attr(&e, size)).filter(|own| *own > 0.0).map_or(1.0 / EMU_PER_PX, |own| px / own);
                        let fill = FILL_MODES.iter().find(|(mode, _)| *mode == attr(&e, "fill")).map_or(Some(1.0), |(_, fill)| *fill);
                        pen.open((scale("w", w_px), scale("h", h_px)), fill, !matches!(attr(&e, "stroke"), "0" | "false"));
                        &[]
                    }
                    _ => &[],
                };
                if e.local_name().as_ref() != b"pt" {
                    operands.clear();
                }
                operands.extend(coordinates.iter().map(|name| guides.value(attr(&e, name))));
            }
            Event::End(e) => {
                if let Some((_, command, _)) = COMMANDS.iter().find(|(name, ..)| name.as_bytes() == e.local_name().as_ref()) {
                    pen.draw(*command, &operands)?;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    pen.finish(text)
}

/// The guides of a custom shape by name: its own as far as they are defined,
/// and those every shape of its `size` has.
struct Guides {
    size: (f64, f64),
    named: HashMap<String, f64>,
}

impl Guides {
    /// The value of an operand: a number, or the guide of that name, or 0.
    fn value(&self, operand: &str) -> f64 {
        let built_in = || BUILT_INS.iter().find(|(name, _)| *name == operand).map(|(_, value)| value(self.size.0, self.size.1));
        number(operand).or_else(|| self.named.get(operand).copied()).or_else(built_in).unwrap_or(0.0)
    }

    /// Evaluate the guide `name` from its formula (`a:gd`, §20.1.9.11), 0
    /// for one with an unknown operator.
    fn define(&mut self, name: &str, formula: &str) {
        let mut words = formula.split_ascii_whitespace();
        let op = words.next().and_then(|word| OPERATORS.iter().position(|(name, ..)| *name == word));
        let mut operands = [0.0; 3];
        operands.iter_mut().zip(words).for_each(|(slot, word)| *slot = self.value(word));
        self.named.insert(name.to_owned(), op.map_or(0.0, |op| apply(op, operands)));
    }
}

/// The attribute `name` of `e` as its file spells it, empty when it has none.
fn attr<'e>(e: &'e quick_xml::events::BytesStart<'_>, name: &str) -> &'e str {
    match e.try_get_attribute(name).ok().flatten().map(|a| a.value) {
        Some(Cow::Borrowed(value)) => std::str::from_utf8(value).unwrap_or_default(),
        _ => "",
    }
}

/// `text` as a finite number.
fn number(text: &str) -> Option<f64> {
    text.trim().parse().ok().filter(|v: &f64| v.is_finite())
}

// ─── connectors and line ends ───────────────────────────────────────────────

/// One end of an open path: the point it ends at, and the unit direction
/// pointing OUT of the path there, along which an arrowhead at that end
/// points ([`arrowhead_path`]).
pub(crate) type PathEnd = ((f64, f64), (f64, f64));

/// The two ends of an open path, where a line's end decorations sit: its
/// start (`a:headEnd`, §20.1.8.38) and its end (`a:tailEnd`, §20.1.8.57),
/// each pointing out of the path along its tangent there, which for a curve
/// is the line to its nearest control point. `None` for a path that closes or
/// has no segment.
///
/// Deviation, declared: `None` too for a path that starts or ends in an arc
/// (`arc`, `leftBracket`), which so has no end decorations.
pub(crate) fn open_path_ends(path: &[PathCmd]) -> Option<(PathEnd, PathEnd)> {
    if path.iter().any(|c| matches!(c, Close)) {
        return None;
    }
    let end_of = |c: &PathCmd| match *c {
        MoveTo { x, y } | LineTo { x, y } | Cubic { x, y, .. } | Quad { x, y, .. } => Some((x, y)),
        Arc { .. } | Close => None,
    };
    let start = match *path.first()? {
        MoveTo { x, y } => (x, y),
        _ => return None,
    };
    let after_start = match *path.get(1)? {
        Cubic { x1, y1, .. } | Quad { x1, y1, .. } => (x1, y1),
        ref c => end_of(c)?,
    };
    let last = path.last()?;
    let before_end = match *last {
        Cubic { x2, y2, .. } => (x2, y2),
        Quad { x1, y1, .. } => (x1, y1),
        _ => end_of(path.get(path.len().checked_sub(2)?)?)?,
    };
    let end = end_of(last)?;
    Some(((start, unit(after_start, start)), (end, unit(before_end, end))))
}

/// The path of a connector (`p:cxnSp`, §19.3.1.19) of the preset `name` in a
/// `w` by `h` px box: that along which its line is drawn, mirrored by the
/// `flip_h` and `flip_v` of its `a:xfrm` (§20.1.7.6), which so decide where it
/// starts and ends. A name that is no preset is the straight line.
pub(crate) fn connector_path(
    name: &str,
    adjs: &[(String, f64)],
    (w, h): (f64, f64),
    (flip_h, flip_v): (bool, bool),
) -> Vec<PathCmd> {
    let paths = preset_paths(name, w, h, adjs).or_else(|| preset_paths("line", w, h, &[])).unwrap_or_default();
    let mut cmds: Vec<PathCmd> = paths.into_iter().filter(|path| path.stroke).flat_map(|path| path.cmds).collect();
    let mirror = |x: &mut f64, y: &mut f64| {
        if flip_h {
            *x = w - *x;
        }
        if flip_v {
            *y = h - *y;
        }
    };
    for cmd in &mut cmds {
        match cmd {
            MoveTo { x, y } | LineTo { x, y } => mirror(x, y),
            Cubic { x1, y1, x2, y2, x, y } => {
                mirror(x1, y1);
                mirror(x2, y2);
                mirror(x, y);
            }
            Quad { x1, y1, x, y } => {
                mirror(x1, y1);
                mirror(x, y);
            }
            Arc { cx, cy, start_deg, sweep_deg, .. } => {
                mirror(cx, cy);
                if flip_h {
                    (*start_deg, *sweep_deg) = (180.0 - *start_deg, -*sweep_deg);
                }
                if flip_v {
                    (*start_deg, *sweep_deg) = (-*start_deg, -*sweep_deg);
                }
            }
            Close => {}
        }
    }
    cmds
}

/// Unit vector from `a` to `b` (the outward arrow direction at `b`). Zero-length
/// → points right (a degenerate connector still draws a sane head).
fn unit(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-9 {
        (1.0, 0.0)
    } else {
        (dx / len, dy / len)
    }
}

/// A filled arrowhead at `tip`, pointing along the unit direction `dir`,
/// `len` long and `w` wide, in the px of the line it stands on.
pub(crate) fn arrowhead_path((x, y): (f64, f64), (dx, dy): (f64, f64), len: f64, w: f64) -> Vec<PathCmd> {
    let (back_x, back_y) = (x - dx * len, y - dy * len);
    let (across_x, across_y) = (-dy * w / 2.0, dx * w / 2.0);
    vec![
        MoveTo { x, y },
        LineTo { x: back_x + across_x, y: back_y + across_y },
        LineTo { x: back_x - across_x, y: back_y - across_y },
        Close,
    ]
}

// ─── tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
pub(crate) mod testutil {
    //! Native pixel-proxy: flatten a PathCmd list to polylines and answer
    //! point-in-fill queries with the NONZERO winding rule — the native twin
    //! of what the canvas painter does, so geometry tests need no browser.
    use super::{PathCmd, ShapePath};

    /// Every filled path of a shape as one.
    pub(crate) fn filled(paths: &[ShapePath]) -> Vec<PathCmd> {
        paths.iter().filter(|p| p.fill.is_some()).flat_map(|p| p.cmds.clone()).collect()
    }

    /// Flatten to closed polylines (one per subpath). Arcs sample every 3°,
    /// curves at 24 segments.
    pub(crate) fn flatten(cmds: &[PathCmd]) -> Vec<Vec<(f64, f64)>> {
        let mut subs: Vec<Vec<(f64, f64)>> = Vec::new();
        let mut cur: Vec<(f64, f64)> = Vec::new();
        for c in cmds {
            match *c {
                PathCmd::MoveTo { x, y } => {
                    if cur.len() > 1 {
                        subs.push(std::mem::take(&mut cur));
                    } else {
                        cur.clear();
                    }
                    cur.push((x, y));
                }
                PathCmd::LineTo { x, y } => cur.push((x, y)),
                PathCmd::Cubic { x1, y1, x2, y2, x, y } => {
                    let (sx, sy) = *cur.last().unwrap_or(&(0.0, 0.0));
                    for i in 1..=24 {
                        let t = i as f64 / 24.0;
                        let mt = 1.0 - t;
                        cur.push((
                            mt * mt * mt * sx + 3.0 * mt * mt * t * x1 + 3.0 * mt * t * t * x2 + t * t * t * x,
                            mt * mt * mt * sy + 3.0 * mt * mt * t * y1 + 3.0 * mt * t * t * y2 + t * t * t * y,
                        ));
                    }
                }
                PathCmd::Quad { x1, y1, x, y } => {
                    let (sx, sy) = *cur.last().unwrap_or(&(0.0, 0.0));
                    for i in 1..=24 {
                        let t = i as f64 / 24.0;
                        let mt = 1.0 - t;
                        cur.push((
                            mt * mt * sx + 2.0 * mt * t * x1 + t * t * x,
                            mt * mt * sy + 2.0 * mt * t * y1 + t * t * y,
                        ));
                    }
                }
                PathCmd::Arc { cx, cy, rx, ry, start_deg, sweep_deg } => {
                    let steps = ((sweep_deg.abs() / 3.0).ceil() as usize).max(2);
                    for i in 0..=steps {
                        let d = start_deg + sweep_deg * i as f64 / steps as f64;
                        let r = d.to_radians();
                        cur.push((cx + rx * r.cos(), cy + ry * r.sin()));
                    }
                }
                PathCmd::Close => {
                    if cur.len() > 1 {
                        subs.push(std::mem::take(&mut cur));
                    } else {
                        cur.clear();
                    }
                }
            }
        }
        if cur.len() > 1 {
            subs.push(cur);
        }
        subs
    }

    /// Nonzero-winding point-in-fill over the flattened subpaths (canvas
    /// `fill()` semantics, including reversed-winding holes).
    pub(crate) fn point_in_path(cmds: &[PathCmd], px: f64, py: f64) -> bool {
        let mut winding = 0i32;
        for sub in flatten(cmds) {
            let n = sub.len();
            for i in 0..n {
                let (x1, y1) = sub[i];
                let (x2, y2) = sub[(i + 1) % n];
                if y1 <= py {
                    if y2 > py && cross(x1, y1, x2, y2, px, py) > 0.0 {
                        winding += 1;
                    }
                } else if y2 <= py && cross(x1, y1, x2, y2, px, py) < 0.0 {
                    winding -= 1;
                }
            }
        }
        winding != 0
    }

    fn cross(x1: f64, y1: f64, x2: f64, y2: f64, px: f64, py: f64) -> f64 {
        (x2 - x1) * (py - y1) - (px - x1) * (y2 - y1)
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::point_in_path;
    use super::*;

    fn av(pairs: &[(&str, f64)]) -> Vec<(String, f64)> {
        pairs.iter().map(|(n, v)| (n.to_string(), *v)).collect()
    }

    /// The one path of `preset` in a 200 by 100 box.
    fn path(preset: &str, adjs: &[(&str, f64)]) -> Vec<PathCmd> {
        let [path] = &preset_paths(preset, 200.0, 100.0, &av(adjs)).unwrap()[..] else { panic!("{preset} has one path") };
        path.cmds.clone()
    }

    /// The table has a record for each name of `ST_ShapeType` (§20.1.10.56),
    /// each decodes to its end, and its outline is finite and its text inside
    /// the box in every box and with every adjust value.
    #[test]
    fn every_preset_of_the_schema_has_a_finite_outline() {
        for (name, _) in presets::PRESETS {
            assert!(name.parse::<ooxml_dml::types::STShapeType>().is_ok(), "{name}");
            for (w, h) in [(200.0, 120.0), (37.0, 410.0), (1.0, 0.0), (0.0, 0.0), (1e6, 0.5)] {
                for adjusted in [None, Some(0.0), Some(-1e9), Some(1e9), Some(1e300)] {
                    let adjs: Vec<_> = adjusted.iter().flat_map(|v| ADJUSTS.map(|name| (name.to_owned(), *v))).collect();
                    let Outline { paths, text } = preset_outline(name, w, h, &adjs).unwrap_or_else(|| panic!("{name}"));
                    assert!([text.left, text.top, text.right, text.bottom].iter().all(|side| *side >= 0.0), "{name}: {text:?}");
                    assert!(text.left + text.right <= w && text.top + text.bottom <= h, "{name} in {w} by {h}, {adjusted:?}: {text:?}");
                    let mut points = paths.iter().flat_map(|path| testutil::flatten(&path.cmds)).flatten();
                    assert!(points.all(|(x, y)| x.is_finite() && y.is_finite()), "{name} in {w} by {h}, {adjusted:?}");
                }
            }
        }
        assert!(presets::PRESETS.windows(2).all(|two| two[0].0 < two[1].0), "each once, in the order of the names");
        assert_eq!(preset_paths("nonesuch", 10.0, 10.0, &[]), None);
    }

    #[test]
    fn rect_is_a_plain_closed_rectangle() {
        let corner = |x, y| LineTo { x, y };
        assert_eq!(path("rect", &[]), [MoveTo { x: 0.0, y: 0.0 }, corner(200.0, 0.0), corner(200.0, 100.0), corner(0.0, 100.0), Close]);
        for preset in RECT_PRESETS {
            assert_eq!(path(preset, &[]), path("rect", &[]), "{preset} is its box");
        }
    }

    #[test]
    fn round_rect_has_four_quarter_arcs_with_spec_default_radius() {
        let radii = |adjs: &[(&str, f64)]| -> Vec<_> {
            path("roundRect", adjs)
                .iter()
                .filter_map(|c| match c {
                    Arc { rx, ry, sweep_deg: 90.0, .. } => Some((*rx, *ry)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(radii(&[]), [(16.667, 16.667); 4], "the short side times adj / 100000");
        assert_eq!(radii(&[("adj", 8_000.0)]), [(8.0, 8.0); 4]);
        assert_eq!(radii(&[("adj1", 8_000.0)]), [(8.0, 8.0); 4], "a first adjust value under its other name");
        assert_eq!(radii(&[("adj2", 8_000.0)]), radii(&[]), "one it does not have");
    }

    #[test]
    fn right_arrow_polygon_matches_spec_defaults_and_adj() {
        let corner = |x, y| LineTo { x, y };
        // Half the height the shaft, half the short side the head.
        assert_eq!(
            path("rightArrow", &[]),
            [
                MoveTo { x: 0.0, y: 25.0 },
                corner(150.0, 25.0),
                corner(150.0, 0.0),
                corner(200.0, 50.0),
                corner(150.0, 100.0),
                corner(150.0, 75.0),
                corner(0.0, 75.0),
                Close,
            ]
        );
        assert_eq!(path("rightArrow", &[("adj1", 100_000.0)])[0], MoveTo { x: 0.0, y: 0.0 }, "a shaft of the full height");
    }

    #[test]
    fn ellipse_is_one_full_arc() {
        assert_eq!(path("ellipse", &[])[1..], [Arc { cx: 100.0, cy: 50.0, rx: 100.0, ry: 50.0, start_deg: 180.0, sweep_deg: 360.0 }, Close]);
    }

    /// Points each shape covers, and points it leaves empty, in a 100 by 100
    /// box.
    #[test]
    fn each_shape_covers_what_it_should() {
        type Points<'a> = &'a [(f64, f64)];
        let shapes: &[(&str, &[(&str, f64)], Points, Points)] = &[
            ("ellipse", &[], &[(50.0, 50.0)], &[(1.0, 1.0), (99.0, 1.0), (99.0, 99.0), (1.0, 99.0)]),
            ("snip1Rect", &[], &[(1.0, 1.0), (50.0, 50.0)], &[(99.0, 1.0)]),
            ("pie", &[], &[(30.0, 70.0), (30.0, 30.0), (70.0, 70.0)], &[(70.0, 30.0)]),
            ("pie", &[("adj1", 0.0), ("adj2", 5_400_000.0)], &[(70.0, 70.0)], &[(30.0, 30.0)]),
            ("rightArrow", &[], &[(95.0, 50.0), (10.0, 50.0)], &[(10.0, 10.0), (95.0, 10.0)]),
            ("upArrow", &[], &[(50.0, 5.0), (50.0, 95.0)], &[(5.0, 95.0), (5.0, 5.0)]),
            ("donut", &[], &[(50.0, 95.0)], &[(50.0, 50.0), (2.0, 2.0)]),
            ("frame", &[], &[(5.0, 50.0)], &[(50.0, 50.0)]),
            ("blockArc", &[], &[(50.0, 5.0)], &[(50.0, 45.0), (50.0, 75.0)]),
            ("heptagon", &[], &[(50.0, 50.0), (50.0, 2.0)], &[(2.0, 2.0), (2.0, 98.0)]),
            ("star5", &[], &[(50.0, 4.0)], &[(8.0, 8.0), (50.0, 95.0)]),
            ("corner", &[], &[(25.0, 25.0), (75.0, 90.0)], &[(75.0, 25.0)]),
            ("halfFrame", &[], &[(60.0, 5.0), (5.0, 60.0)], &[(98.0, 98.0)]),
            ("diagStripe", &[], &[(20.0, 50.0), (50.0, 20.0)], &[(2.0, 2.0), (98.0, 98.0)]),
            ("mathPlus", &[], &[(50.0, 50.0), (50.0, 20.0)], &[(20.0, 20.0), (80.0, 80.0)]),
            ("chevron", &[], &[(97.0, 50.0)], &[(97.0, 5.0), (5.0, 50.0)]),
            ("homePlate", &[], &[(97.0, 50.0), (5.0, 50.0)], &[(97.0, 5.0)]),
            ("quadArrow", &[], &[(50.0, 2.0), (50.0, 98.0), (2.0, 50.0), (98.0, 50.0)], &[(5.0, 5.0), (95.0, 95.0)]),
            ("curvedRightArrow", &[], &[(97.0, 75.0)], &[(97.0, 40.0), (50.0, 50.0)]),
            ("curvedLeftArrow", &[], &[(3.0, 75.0)], &[(3.0, 40.0), (50.0, 50.0)]),
            ("curvedDownArrow", &[], &[(75.0, 97.0)], &[(40.0, 97.0), (50.0, 50.0)]),
            ("curvedUpArrow", &[], &[(75.0, 3.0)], &[(40.0, 3.0), (50.0, 50.0)]),
            ("rightArrowCallout", &[], &[(30.0, 10.0), (98.0, 50.0)], &[(98.0, 5.0)]),
            ("foldedCorner", &[], &[(50.0, 50.0)], &[(99.0, 99.0)]),
        ];
        for (preset, adjs, covered, empty) in shapes {
            let filled = testutil::filled(&preset_paths(preset, 100.0, 100.0, &av(adjs)).unwrap());
            for (points, want) in [(covered, true), (empty, false)] {
                for &(x, y) in *points {
                    assert_eq!(point_in_path(&filled, x, y), want, "{preset} {adjs:?} at {x}, {y}");
                }
            }
        }
    }

    /// The text rectangle of `outline` in a `w` by `h` box: its left, top, right
    /// and bottom edge, whole px.
    fn text_rect(outline: &Outline, (w, h): (f64, f64)) -> [i64; 4] {
        let Insets { left, top, right, bottom } = outline.text;
        [left, top, w - right, h - bottom].map(|edge| edge.round() as i64)
    }

    /// The text of a preset stands in the rectangle its definition names, which
    /// follows the adjust values and the size.
    #[test]
    fn the_text_of_a_preset_has_a_rectangle_of_its_own() {
        for (preset, adjs, size, want) in [
            ("rect", &[][..], (200.0, 100.0), [0, 0, 200, 100]),
            ("wedgeRectCallout", &[], (200.0, 100.0), [0, 0, 200, 100]),
            ("ellipse", &[], (200.0, 100.0), [29, 15, 171, 85]),
            ("roundRect", &[], (200.0, 100.0), [5, 5, 195, 95]),
            ("roundRect", &[("adj", 50_000.0)], (200.0, 100.0), [15, 15, 185, 85]),
            ("triangle", &[], (200.0, 120.0), [50, 60, 150, 120]),
            ("triangle", &[("adj", 0.0)], (200.0, 120.0), [0, 60, 100, 120]),
            ("rightArrow", &[], (200.0, 100.0), [0, 25, 175, 75]),
            ("rightArrow", &[("adj1", 80_000.0)], (200.0, 100.0), [0, 10, 160, 90]),
            // Three rectangles that the published definitions have wrong or not at all.
            ("upArrow", &[], (100.0, 200.0), [25, 25, 75, 200]),
            ("pie", &[], (100.0, 200.0), [15, 29, 85, 171]),
            ("line", &[], (200.0, 100.0), [0, 0, 200, 100]),
        ] {
            assert_eq!(text_rect(&preset_outline(preset, size.0, size.1, &av(adjs)).unwrap(), size), want, "{preset} {adjs:?}");
        }
        let shaftless = preset_outline("rightArrow", 200.0, 100.0, &av(&[("adj1", 0.0)])).unwrap();
        assert_eq!(text_rect(&shaftless, (200.0, 100.0)), [0, 0, 200, 100], "no room at all is the whole box");
    }

    /// All corners of the text rectangle lie in the outline, or on it. Not so in
    /// every preset: the standard has them a little outside of a trapezoid, a
    /// parallelogram, a ribbon, a chevron and the point of a `homePlate`.
    #[test]
    fn the_text_rectangle_lies_in_the_outline() {
        for preset in [
            "ellipse", "roundRect", "triangle", "rtTriangle", "diamond", "hexagon", "octagon", "plus", "star5",
            "star12", "sun", "heart", "rightArrow", "leftRightArrow", "upArrow", "downArrow", "quadArrow", "can", "cube",
            "teardrop", "wedgeEllipseCallout", "rightArrowCallout", "flowChartDecision", "flowChartMerge", "mathPlus",
        ] {
            for (w, h) in [(200.0, 100.0), (90.0, 240.0)] {
                let outline = preset_outline(preset, w, h, &[]).unwrap();
                let (Insets { left, top, right, bottom }, filled) = (outline.text, testutil::filled(&outline.paths));
                for (x, y) in [(left + 1.0, top + 1.0), (w - right - 1.0, top + 1.0), (w - right - 1.0, h - bottom - 1.0), (left + 1.0, h - bottom - 1.0)] {
                    assert!(point_in_path(&filled, x, y), "{preset} in {w} by {h}: {x}, {y}");
                }
            }
        }
    }

    /// Each path of `preset` in a 100 by 100 box: its shade, whether it is
    /// stroked, and whether it covers each of `at`.
    fn faces(preset: &str, at: &[(f64, f64)]) -> Vec<(Option<f64>, bool, Vec<bool>)> {
        let paths = preset_paths(preset, 100.0, 100.0, &[]).unwrap();
        paths.iter().map(|p| (p.fill, p.stroke, at.iter().map(|&(x, y)| point_in_path(&p.cmds, x, y)).collect())).collect()
    }

    #[test]
    fn a_solid_fills_its_faces_in_shades_and_strokes_their_outline() {
        let cube = faces("cube", &[(10.0, 90.0), (50.0, 5.0), (95.0, 50.0)]);
        assert_eq!(cube[0], (Some(1.0), false, vec![true, false, false]), "the front");
        assert_eq!(cube[1], (Some(0.75), false, vec![false, false, true]), "the side, darker");
        assert_eq!(cube[2], (Some(1.25), false, vec![false, true, false]), "the top, lighter");
        assert_eq!((cube[3].0, cube[3].1), (None, true), "the line round them");
        let can = faces("can", &[(50.0, 12.0), (50.0, 90.0)]);
        assert_eq!(can[0], (Some(1.0), false, vec![false, true]), "the body");
        assert_eq!(can[1], (Some(1.2), false, vec![true, false]), "the lid, lighter");
        assert_eq!((can[2].0, can[2].1), (None, true), "the line round both");
    }

    /// The paths of a custom shape with these guides and paths, in a 200 by
    /// 100 box.
    fn custom(guides: &str, paths: &str) -> Option<Vec<ShapePath>> {
        custom_outline(&format!("<a:custGeom><a:gdLst>{guides}</a:gdLst><a:pathLst>{paths}</a:pathLst></a:custGeom>"), 200.0, 100.0)
            .map(|outline| outline.paths)
    }

    /// The value of `formula` in a 200 by 100 box, in EMU, read where a point
    /// of a path in EMU takes it.
    fn value(formula: &str) -> f64 {
        let guide = format!(r#"<a:gd name="g" fmla="{formula}"/>"#);
        let paths = custom(&guide, r#"<a:path><a:lnTo><a:pt x="g" y="0"/></a:lnTo></a:path>"#).unwrap();
        match paths[0].cmds[..] {
            [LineTo { x, .. }] => x * EMU_PER_PX,
            ref other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_formula_applies_each_operator_of_the_standard() {
        for (formula, want) in [
            ("*/ 7 6 3", 14.0),
            ("+- 7 6 3", 10.0),
            ("+/ 7 5 3", 4.0),
            ("?: 1 6 3", 6.0),
            ("?: 0 6 3", 3.0),
            ("abs -7", 7.0),
            ("at2 5 5", 2_700_000.0),
            ("cat2 10 3 4", 6.0),
            ("cos 10 3600000", 5.0),
            ("max 7 6", 7.0),
            ("min 7 6", 6.0),
            ("mod 2 3 6", 7.0),
            ("pin 1 0 3", 1.0),
            ("pin 1 2 3", 2.0),
            ("pin 1 9 3", 3.0),
            ("sat2 10 3 4", 8.0),
            ("sin 10 1800000", 5.0),
            ("sqrt 49", 7.0),
            ("tan 7 2700000", 7.0),
            ("val 7", 7.0),
        ] {
            assert!((value(formula) - want).abs() < 1e-6, "{formula}: {}, not {want}", value(formula));
        }
        let tested = "*/ +- +/ ?: abs at2 cat2 cos max min mod pin sat2 sin sqrt tan val";
        assert!(OPERATORS.iter().map(|(name, ..)| *name).eq(tested.split(' ')), "each operator is tested");
    }

    #[test]
    fn a_formula_reads_the_guides_every_shape_has() {
        for (name, px) in [("w", 200.0), ("h", 100.0), ("ss", 100.0), ("ls", 200.0), ("r", 200.0), ("b", 100.0), ("t", 0.0), ("hc", 100.0), ("vc", 50.0), ("wd4", 50.0), ("hd5", 20.0), ("ssd8", 12.5)] {
            assert!((value(&format!("val {name}")) - px * EMU_PER_PX).abs() < 1e-6, "{name}");
        }
        for (name, degrees) in [("cd2", 180.0), ("cd4", 90.0), ("cd8", 45.0), ("3cd4", 270.0), ("3cd8", 135.0), ("5cd8", 225.0), ("7cd8", 315.0)] {
            assert!((value(&format!("val {name}")) - degrees * 60_000.0).abs() < 1e-6, "{name}");
        }
        assert!(BUILT_INS.iter().enumerate().all(|(i, a)| BUILT_INS[..i].iter().all(|b| a.0 != b.0)), "each name once");
    }

    /// A guide that divides by zero, takes a root that does not exist, runs
    /// past the largest number, or names a guide that comes later, is missing
    /// or is itself, is 0.
    #[test]
    fn a_guide_without_a_value_is_zero() {
        for formula in ["*/ w h 0", "+/ 1 1 0", "sqrt -1", "*/ 1e308 1e308 1", "val inf", "val NaN", "val g", "val later", "+- nowhere 0 0", "tan inf 1", "", "frob 1 2 3", "*/"] {
            assert_eq!(value(formula), 0.0, "{formula:?}");
        }
        let later = custom(r#"<a:gd name="x1" fmla="val x2"/><a:gd name="x2" fmla="val w"/><a:gd name="x3" fmla="+- x2 0 x1"/>"#, r#"<a:path><a:lnTo><a:pt x="x1" y="x3"/></a:lnTo></a:path>"#);
        assert_eq!(later.unwrap()[0].cmds, [LineTo { x: 0.0, y: 200.0 }], "evaluated once each, in the order of the file");
    }

    #[test]
    fn a_hundred_thousand_guides_are_evaluated_once_each() {
        let mut guides = String::from(r#"<a:gd name="g0" fmla="val 0"/>"#);
        for i in 1..=100_000 {
            guides += &format!(r#"<a:gd name="g{i}" fmla="+- g{} 1 0"/>"#, i - 1);
        }
        let paths = custom(&guides, r#"<a:path w="200000" h="1"><a:lnTo><a:pt x="g100000" y="0"/></a:lnTo></a:path>"#);
        assert_eq!(paths.unwrap()[0].cmds, [LineTo { x: 100.0, y: 0.0 }]);
    }

    /// However far a file sends a point or an arc, the path stays finite and
    /// near enough to draw.
    #[test]
    fn a_huge_point_or_arc_is_bounded() {
        let huge = r#"<a:path w="1e-300" h="1">
            <a:moveTo><a:pt x="1e300" y="-1e300"/></a:moveTo>
            <a:arcTo wR="1e300" hR="1" stAng="1e300" swAng="1e300"/>
            <a:arcTo wR="-5" hR="1e300" stAng="77" swAng="-99999999999999"/>
            <a:cubicBezTo><a:pt x="1e300" y="0"/><a:pt x="0" y="1e300"/><a:pt x="inf" y="nan"/></a:cubicBezTo>
        </a:path>"#;
        for sub in testutil::flatten(&custom("", huge).unwrap()[0].cmds) {
            assert!(sub.iter().all(|(x, y)| x.abs() < 1e9 && y.abs() < 1e9), "{sub:?}");
        }
        let turns = custom("", r#"<a:path w="2" h="1"><a:arcTo wR="1" hR="1" stAng="0" swAng="99999999999999"/></a:path>"#).unwrap();
        assert!(matches!(turns[0].cmds[..], [Arc { sweep_deg: 360.0, .. }]), "one turn at most: {turns:?}");
    }

    /// A box with one round corner, its radius worked out from an adjust value
    /// and the size of the box.
    #[test]
    fn a_custom_shape_draws_from_its_formulas() {
        let xml = r#"<a:custGeom><a:avLst><a:gd name="adj" fmla="val 25000"/></a:avLst>
            <a:gdLst><a:gd name="a" fmla="pin 0 adj 50000"/><a:gd name="x1" fmla="*/ ss a 100000"/><a:gd name="x2" fmla="+- r 0 x1"/></a:gdLst>
            <a:pathLst><a:path><a:moveTo><a:pt x="l" y="x1"/></a:moveTo><a:arcTo wR="x1" hR="x1" stAng="cd2" swAng="cd4"/>
            <a:lnTo><a:pt x="x2" y="t"/></a:lnTo><a:lnTo><a:pt x="r" y="b"/></a:lnTo><a:close/></a:path></a:pathLst></a:custGeom>"#;
        let paths = custom_outline(xml, 200.0, 100.0).unwrap().paths;
        assert_eq!(
            paths[0].cmds,
            [
                MoveTo { x: 0.0, y: 25.0 },
                Arc { cx: 25.0, cy: 25.0, rx: 25.0, ry: 25.0, start_deg: 180.0, sweep_deg: 90.0 },
                LineTo { x: 175.0, y: 0.0 },
                LineTo { x: 200.0, y: 100.0 },
                Close,
            ]
        );
    }

    /// A path is scaled from its own size to the box, across and down, and
    /// each path has its own fill and line.
    #[test]
    fn a_custom_path_has_its_own_size_fill_and_line() {
        let square = |attrs: &str| {
            format!(r#"<a:path w="100" h="50"{attrs}><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:quadBezTo><a:pt x="100" y="0"/><a:pt x="100" y="50"/></a:quadBezTo><a:close/></a:path>"#)
        };
        let paths = custom("", &(square("") + &square(r#" fill="none""#) + &square(r#" fill="darkenLess" stroke="0""#) + &square(r#" fill="lighten" stroke="false" extrusionOk="0""#))).unwrap();
        assert_eq!(paths[0].cmds, [MoveTo { x: 0.0, y: 0.0 }, Quad { x1: 200.0, y1: 0.0, x: 200.0, y: 100.0 }, Close]);
        let wears: Vec<_> = paths.iter().map(|p| (p.fill, p.stroke)).collect();
        assert_eq!(wears, [(Some(1.0), true), (None, true), (Some(0.75), false), (Some(1.2), false)]);
    }

    /// An arc's angles are directions from the centre of its ellipse
    /// (§20.1.9.4), so on an ellipse twice as wide as high the point at 45°
    /// is as far across from the centre as it is down. After a `close` the
    /// path goes on from where it began.
    #[test]
    fn an_arc_runs_between_directions_and_a_close_goes_back() {
        let arc = r#"<a:path w="200" h="100"><a:moveTo><a:pt x="200" y="50"/></a:moveTo><a:arcTo wR="100" hR="50" stAng="0" swAng="cd8"/><a:close/><a:arcTo wR="10" hR="10" stAng="0" swAng="cd2"/></a:path>"#;
        let cmds = &custom("", arc).unwrap()[0].cmds;
        let outline = testutil::flatten(cmds);
        let (x, y) = *outline[0].last().unwrap();
        assert!((x - 100.0 - (y - 50.0)).abs() < 1e-9 && x > 120.0, "{x}, {y}");
        assert!(matches!(cmds[3], Arc { cx: 190.0, cy: 50.0, .. }), "{:?}", cmds[3]);
    }

    /// An ellipse drawn in quarters is one arc.
    #[test]
    fn arcs_that_follow_on_round_one_ellipse_are_one() {
        let quarter = |start: &str| format!(r#"<a:arcTo wR="wd2" hR="hd2" stAng="{start}" swAng="cd4"/>"#);
        let oval = format!(r#"<a:path><a:moveTo><a:pt x="l" y="vc"/></a:moveTo>{}{}{}{}<a:close/></a:path>"#, quarter("cd2"), quarter("3cd4"), quarter("0"), quarter("cd4"));
        let cmds = &custom("", &oval).unwrap()[0].cmds;
        assert_eq!(cmds[1..], [Arc { cx: 100.0, cy: 50.0, rx: 100.0, ry: 50.0, start_deg: 180.0, sweep_deg: 360.0 }, Close]);
    }

    /// The text rectangle of a custom shape (§20.1.9.22) is worked out from its
    /// guides, in EMU. What of it lies outside of the box is not used, and one
    /// with no room in it, or none, is the box.
    #[test]
    fn a_custom_shape_names_the_rectangle_of_its_text() {
        let rect = |guides: &str, edges: &str| {
            let rect = if edges.is_empty() { String::new() } else { format!("<a:rect {edges}/>") };
            let path = r#"<a:path><a:moveTo><a:pt x="l" y="t"/></a:moveTo><a:lnTo><a:pt x="r" y="b"/></a:lnTo></a:path>"#;
            let xml = format!("<a:custGeom><a:gdLst>{guides}</a:gdLst>{rect}<a:pathLst>{path}</a:pathLst></a:custGeom>");
            text_rect(&custom_outline(&xml, 200.0, 100.0).unwrap(), (200.0, 100.0))
        };
        let whole = [0, 0, 200, 100];
        assert_eq!(rect("", ""), whole);
        assert_eq!(rect("", r#"l="l" t="t" r="r" b="b""#), whole);
        let guide = r#"<a:gd name="x" fmla="*/ w 1 4"/><a:gd name="y" fmla="+- b 0 95250"/>"#;
        assert_eq!(rect(guide, r#"l="x" t="190500" r="r" b="y""#), [50, 20, 200, 90]);
        assert_eq!(rect("", r#"l="-95250" t="190500" r="9999999" b="b""#), [0, 20, 200, 100], "past the box");
        let nothing = r#"<a:gd name="n" fmla="*/ w h 0"/><a:gd name="far" fmla="val 1e300"/>"#;
        for edges in [
            r#"l="r" t="t" r="l" b="b""#,
            r#"l="hc" t="t" r="hc" b="b""#,
            r#"l="l" t="t" r="n" b="b""#,
            r#"l="l" t="t" r="r" b="missing""#,
            r#"l="far" t="t" r="r" b="b""#,
            r#"l="l" t="t" r="4000" b="b""#,
            r#"l="nan" t="inf" r="-inf" b="b b""#,
            r#"t="t" b="b""#,
        ] {
            assert_eq!(rect(nothing, edges), whole, "{edges}");
        }
    }

    #[test]
    fn a_custom_shape_that_draws_nothing_or_is_malformed_has_no_paths() {
        assert!(custom("", r#"<a:path><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:close/></a:path>"#).is_none());
        assert!(custom("", "").is_none());
        assert!(custom("", r#"<a:path><a:cubicBezTo><a:pt x="1" y="1"/></a:cubicBezTo></a:path>"#).is_none(), "a curve short of points");
    }

    // ── connectors ─────────────────────────────────────────────────────────

    /// The two ends of a connector in a 100 by 60 box.
    fn ends(preset: &str, flips: (bool, bool)) -> (PathEnd, PathEnd) {
        open_path_ends(&connector_path(preset, &[], (100.0, 60.0), flips)).expect("an open path")
    }

    /// A connector runs from the top left to the bottom right, or between the
    /// corners its flips say, and its ends point out of it.
    #[test]
    fn a_connector_runs_as_its_flips_say() {
        let level = connector_path("straightConnector1", &[], (100.0, 0.0), (false, false));
        assert_eq!(open_path_ends(&level), Some((((0.0, 0.0), (-1.0, 0.0)), ((100.0, 0.0), (1.0, 0.0)))));
        for (flips, start, end) in [
            ((false, false), (0.0, 0.0), (100.0, 60.0)),
            ((true, false), (100.0, 0.0), (0.0, 60.0)),
            ((false, true), (0.0, 60.0), (100.0, 0.0)),
            ((true, true), (100.0, 60.0), (0.0, 0.0)),
        ] {
            for preset in ["line", "bentConnector3", "curvedConnector3", "curvedConnector5"] {
                let (head, tail) = ends(preset, flips);
                assert_eq!((head.0, tail.0), (start, end), "{preset} {flips:?}");
            }
        }
        assert_eq!(connector_path("nonesuch", &[], (9.0, 9.0), (false, false)), connector_path("line", &[], (9.0, 9.0), (false, false)));
    }

    /// An elbow turns half way across, or where its adjust value says.
    #[test]
    fn a_bent_connector_turns_at_its_adjust_value() {
        let bend = |adjs: &[(&str, f64)]| connector_path("bentConnector3", &av(adjs), (100.0, 60.0), (false, false));
        assert_eq!(bend(&[])[1..3], [LineTo { x: 50.0, y: 0.0 }, LineTo { x: 50.0, y: 60.0 }]);
        assert_eq!(bend(&[("adj1", 20_000.0)])[1..3], [LineTo { x: 20.0, y: 0.0 }, LineTo { x: 20.0, y: 60.0 }]);
    }

    /// Mirroring a path mirrors its arcs with it.
    #[test]
    fn a_mirrored_path_keeps_its_arcs_joined() {
        let covers = |flips, x, y| point_in_path(&connector_path("pie", &[], (100.0, 60.0), flips), x, y);
        for (flips, open) in [
            ((false, false), (80.0, 20.0)),
            ((true, false), (20.0, 20.0)),
            ((false, true), (80.0, 40.0)),
            ((true, true), (20.0, 40.0)),
        ] {
            for (x, y) in [(80.0, 20.0), (20.0, 20.0), (80.0, 40.0), (20.0, 40.0)] {
                assert_eq!(covers(flips, x, y), (x, y) != open, "{flips:?} at {x}, {y}");
            }
        }
    }

    /// A curved line's ends point out of it along its tangent there, which
    /// runs to its nearest control point, not along the chord.
    #[test]
    fn a_curved_connector_ends_point_along_its_tangent() {
        let (head, tail) = ends("curvedConnector3", (false, false));
        assert_eq!(head, ((0.0, 0.0), (-1.0, 0.0)), "the start leaves level, to the right");
        assert_eq!(tail, ((100.0, 60.0), (1.0, 0.0)), "the end arrives level, from the left");
    }

    /// Only an open path has ends.
    #[test]
    fn a_closed_path_or_one_ending_in_an_arc_has_no_ends() {
        assert_eq!(open_path_ends(&path("rect", &[])), None, "closed");
        let arc = [MoveTo { x: 0.0, y: 0.0 }, Arc { cx: 5.0, cy: 0.0, rx: 5.0, ry: 5.0, start_deg: 180.0, sweep_deg: 90.0 }];
        assert_eq!(open_path_ends(&arc), None, "an arc's end");
        assert_eq!(open_path_ends(&[MoveTo { x: 0.0, y: 0.0 }]), None, "no segment");
    }

    #[test]
    fn arrowhead_is_a_triangle_at_the_tip_pointing_along_dir() {
        // Tip at (100,0) pointing right; len 10, width 8.
        let head = arrowhead_path((100.0, 0.0), (1.0, 0.0), 10.0, 8.0);
        // The tip is in the path; the base sits 10px back at x=90, ±4 in y.
        assert!(head.contains(&MoveTo { x: 100.0, y: 0.0 }));
        // The triangle fills just behind the tip but not far ahead of it.
        assert!(point_in_path(&head, 95.0, 0.0), "filled just behind the tip");
        assert!(!point_in_path(&head, 100.0, 6.0), "nothing across the tip apex");
    }
}
