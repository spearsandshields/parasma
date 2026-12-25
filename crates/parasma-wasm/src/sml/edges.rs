//! Which lines the borders of the cells come to (§18.8.4), and how they are drawn. Two
//! cells next to each other share an edge, and each can ask for a line there.
//!
//! Measured in Excel for Mac: one line shows, whichever of the two asks for it. It is
//! the heavier one, where a double line counts as much as a thick one, and of two that
//! are as heavy the one of the cell at the right. That the lower cell wins in the same
//! way over the one above it is inferred from that.
//!
//! So the lines of a view are settled first. One stroke then goes along all cells that
//! have the same line, the light ones first and the heavy ones over them. Declared: a
//! page settles its edges among its own cells, not with those of the next page.
//!
//! The lines of a table's style are settled among themselves and show where no cell has a
//! border ([`Edges::over`]). Declared, not seen in Excel: a border goes before a heavier
//! line of the table, also that of the cell beside it, as a cell's own fill goes before the
//! table's.
//!
//! A line down does not show where a text goes over it ([`Edges::open`]).

use crate::engine::border::{Edge, LineStyle};
use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

/// Two places closer to each other than this are one, in pixels.
const NEAR: f64 = 0.01;

/// How heavy a line is: as wide as it is drawn, with the gap in a double one.
fn weight(edge: Option<&Edge>) -> f64 {
    edge.map_or(0.0, |edge| if edge.style == LineStyle::Double { 3.0 } else { edge.width_px })
}

/// The first of some `rails` that is not before the place `at`.
fn place(rails: &[f64], at: f64) -> usize {
    rails.partition_point(|rail| *rail < at - NEAR)
}

/// The heavier one of two edges, or `one` of two that are as heavy.
fn heavier<'a>(one: Option<&'a Edge>, other: Option<&'a Edge>) -> Option<&'a Edge> {
    if weight(other) > weight(one) { other } else { one }
}

/// The borders of the cells between some places from left to right and some from top to
/// bottom.
pub(super) struct Edges<'a> {
    /// Those places, where a line can go down and where one can go across.
    rails: [Vec<f64>; 2],
    /// Of each line down and each across, the edge from one place that it crosses to
    /// the next, and none after the last. Empty as long as there is no edge.
    lines: [Vec<Option<&'a Edge>>; 2],
    /// Whether one of them is double.
    double: bool,
}

/// A line along cells that have the same edge.
pub(super) struct Stroke<'a> {
    edge: &'a Edge,
    down: bool,
    /// Where it stands, and how far beside that it is drawn: a double line is two.
    at: f64,
    offset: f64,
    from: f64,
    to: f64,
}

impl<'a> Edges<'a> {
    pub(super) fn new(xs: &[f64], ys: &[f64]) -> Self {
        let rails = [xs, ys].map(|all| {
            let mut rails = all.to_vec();
            // What is hidden has no width: the cells beside it share an edge.
            rails.dedup_by(|next, last| *next - *last < NEAR);
            rails
        });
        Edges { rails, lines: [vec![], vec![]], double: false }
    }

    /// The left, right, top and bottom edge of the cells in a box.
    pub(super) fn add_box(&mut self, (x, y, w, h): Xywh, [left, right, top, bottom]: [&'a Option<Edge>; 4]) {
        if w > 0.0 && h > 0.0 {
            self.add(0, x, (y, y + h), left);
            self.add(1, x + w, (y, y + h), right);
            self.add(2, y, (x, x + w), top);
            self.add(3, y + h, (x, x + w), bottom);
        }
    }

    /// The edge at one side (left, right, top, bottom) of the cells that lie between
    /// two places along it.
    pub(super) fn add(&mut self, side: usize, at: f64, (from, to): (f64, f64), edge: &'a Option<Edge>) {
        let Some(edge) = edge else { return };
        let (rails, along) = (&self.rails[side / 2], &self.rails[1 - side / 2]);
        let line = place(rails, at);
        if rails.get(line).is_none_or(|rail| *rail > at + NEAR) {
            return;
        }
        self.double |= edge.style == LineStyle::Double;
        let to = place(along, to).min(along.len().saturating_sub(1));
        let lines = &mut self.lines[side / 2];
        lines.resize(rails.len() * along.len(), None);
        for held in lines[line * along.len()..][..to].iter_mut().skip(place(along, from)) {
            // Of the two cells at an edge, the later one has it at its left or its top.
            *held = if matches!(side, 0 | 2) { heavier(Some(edge), *held) } else { heavier(*held, Some(edge)) };
        }
    }

    /// These, and the lines of `below` where there are none. Both are between the same
    /// places.
    pub(super) fn over(mut self, below: Self) -> Self {
        for (lines, below) in self.lines.iter_mut().zip(below.lines) {
            lines.resize(lines.len().max(below.len()), None);
            for (line, below) in lines.iter_mut().zip(below) {
                *line = line.or(below);
            }
        }
        self.double |= below.double;
        self
    }

    /// No line down shows between two places from left to right where a text goes from one
    /// to the other, in the cells between two places from top to bottom.
    ///
    /// Seen in Excel for Mac, for the right border of a cell whose text runs over it to
    /// the right. The borders above and below the text stay. Declared, not seen: that it
    /// is so for a text that runs to the left, for the borders of the empty cells that a
    /// text goes over, for all styles of a border, and between cells that share a text
    /// (§18.18.40 `centerContinuous` and `fill`).
    pub(super) fn open(&mut self, (x0, x1): (f64, f64), (y0, y1): (f64, f64)) {
        let [xs, ys] = &self.rails;
        let to = place(ys, y1).min(ys.len().saturating_sub(1));
        let rows = place(ys, y0).min(to)..to;
        for line in place(xs, x0 + 2.0 * NEAR)..place(xs, x1) {
            let first = line * ys.len();
            // There are none in a view without borders.
            if let Some(held) = self.lines[0].get_mut(first + rows.start..first + rows.end) {
                held.fill(None);
            }
        }
    }

    /// The edge on line `line` down (0) or across (1) after the place `after` along it.
    fn edge(&self, axis: usize, line: usize, after: usize) -> Option<&'a Edge> {
        let along = self.rails[1 - axis].len();
        if after < along { *self.lines[axis].get(line * along + after)? } else { None }
    }

    /// All lines. A double line is two, a pixel before its place and one after it.
    /// Where others meet it they stop, so that a box in a box shows, and a lone line
    /// that ends at a corner of one goes on to its outer line.
    pub(super) fn strokes(&self) -> Vec<Stroke<'a>> {
        let double = |edge: &Edge| edge.style == LineStyle::Double;
        let offsets: &[f64] = if self.double { &[0.0, -1.0, 1.0] } else { &[0.0] };
        let mut strokes = Vec::new();
        for (axis, rails) in self.rails.iter().enumerate().filter(|(axis, _)| !self.lines[*axis].is_empty()) {
            let lines = rails.iter().enumerate().flat_map(|line| offsets.iter().map(move |offset| (line, *offset)));
            for ((line, &at), offset) in lines {
                let mut open: Option<(&Edge, f64)> = None;
                for (n, &place) in self.rails[1 - axis].iter().enumerate() {
                    let (last, next) = (self.edge(axis, line, n.wrapping_sub(1)), self.edge(axis, line, n));
                    let meets = |side| self.double && self.edge(1 - axis, n, side).is_some_and(double);
                    let (before, after) = (meets(line.wrapping_sub(1)), meets(line));
                    let (stops, turns) = match offset {
                        0.0 => (before && after, before != after),
                        _ if offset < 0.0 => (before, after),
                        _ => (after, before),
                    };
                    if last == next && !stops {
                        continue;
                    }
                    let bend = |ends: bool| if stops { 1.0 } else if turns && ends { -1.0 } else { 0.0 };
                    if let Some((edge, from)) = open.take() {
                        let to = place - bend(next.is_none());
                        if to >= from {
                            strokes.push(Stroke { edge, down: axis == 0, at, offset, from, to });
                        }
                    }
                    let drawn = next.filter(|edge| double(edge) == (offset != 0.0));
                    open = drawn.map(|edge| (edge, place + bend(last.is_none())));
                }
            }
        }
        strokes
    }

    /// Paints the `strokes` of these edges, with the first place at `origin`, and
    /// closes the corners.
    pub(super) fn paint(&self, p: &dyn Painter, strokes: &[Stroke], (ox, oy): (f64, f64)) {
        let mut color = "";
        // From half a pixel to three, in halves.
        let ordered = (1..=6).flat_map(|halves| strokes.iter().filter(move |s| weight(Some(s.edge)) * 2.0 == f64::from(halves)));
        for stroke in ordered {
            let (edge, start) = (stroke.edge, if stroke.down { oy } else { ox });
            let ((x0, y0), (x1, y1)) = stroke.ends((ox, oy), stroke.offset);
            if let Some(dash) = &edge.dash {
                p.set_stroke_style_str(&edge.color);
                p.dash_on_pixels(x0, y0, x1, y1, edge.width_px, start, dash);
                continue;
            }
            if color != edge.color {
                color = &edge.color;
                p.set_fill_style_str(color);
            }
            p.fill_on_pixels(x0, y0, x1, y1, edge.width_px, 1.0);
        }
        for (i, x) in self.rails[0].iter().enumerate() {
            for (j, y) in self.rails[1].iter().enumerate() {
                let down = [self.edge(0, i, j.wrapping_sub(1)), self.edge(0, i, j)];
                let across = [self.edge(1, j, i.wrapping_sub(1)), self.edge(1, j, i)];
                let (one, other) = (heavier(down[0], down[1]), heavier(across[0], across[1]));
                // A line that goes on leaves no notch, nor does a thin one, nor do the
                // ends of two double ones.
                let double = [one, other].iter().flatten().all(|edge| edge.style == LineStyle::Double);
                let closed = double || down[0] == down[1] || across[0] == across[1];
                let (Some(edge), false) = (heavier(other, one), closed) else { continue };
                if weight(one).min(weight(other)) > 1.0 {
                    p.set_fill_style_str(&edge.color);
                    p.fill_on_pixels(ox + x, oy + y, ox + x, oy + y, weight(one), weight(other));
                }
            }
        }
    }
}

impl Stroke<'_> {
    /// Whether something shows between its parts.
    pub(super) fn is_open(&self) -> bool {
        self.edge.dash.is_some() || self.offset != 0.0
    }

    /// Where it begins and ends, `offset` beside its place.
    pub(super) fn ends(&self, (ox, oy): (f64, f64), offset: f64) -> ((f64, f64), (f64, f64)) {
        let at = self.at + offset;
        match self.down {
            true => ((ox + at, oy + self.from), (ox + at, oy + self.to)),
            false => ((ox + self.from, oy + at), (ox + self.to, oy + at)),
        }
    }
}
