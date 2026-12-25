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
//!
//! Cells that slant alike have edges of their own, all but that at their foot. They are
//! settled as if the cells were upright, and lean when they are drawn ([`Edges::leaning`]).

use crate::engine::border::{stroke_styled, wave_span, Edge, EdgeSide, LineStyle};
use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

use super::format::{CellBorders, CellFormat};
use super::merges::Outline;
use super::slant::{trace, Lean};

/// Two places closer to each other than this are one, in pixels.
pub(super) const NEAR: f64 = 0.01;

/// How many pixels of slanted lines are drawn in dashes. The others go through. A view of long
/// ones that stand close could have a hundred million dashes.
const MOST_DASHED: f64 = 1_000_000.0;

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
    /// How the lines down stand, if they are not upright.
    lean: Option<Lean>,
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
    /// [`Edges::leaning`].
    lean: Option<Lean>,
}

/// Whether a cell or a region has diagonals.
pub(super) fn has_diagonals(borders: &CellBorders) -> bool {
    borders[4..].iter().any(Option::is_some)
}

/// The borders of cells, and the lines that the styles of tables give them.
pub(super) struct CellEdges<'a> {
    pub(super) own: Edges<'a>,
    pub(super) of_tables: Edges<'a>,
}

impl<'a> CellEdges<'a> {
    pub(super) fn new(xs: &[f64], ys: &[f64]) -> Self {
        CellEdges { own: Edges::new(xs, ys), of_tables: Edges::new(xs, ys) }
    }

    /// The sides that `shows` names (left, right, top, bottom) of a cell, or of a region with
    /// an outline.
    pub(super) fn add(&mut self, (x, y, w, h): Xywh, look: &'a CellFormat, merged: Option<&'a Outline>, shows: [bool; 4]) {
        let side = |side: usize, edge: &'a Option<Edge>| if shows[side] { edge } else { &None };
        if let Some(Outline { down, across }) = merged {
            for part in down {
                let at = (x, part.from, w, part.to - part.from);
                self.own.add_box(at, [side(0, part.edge(0)), side(1, part.edge(1)), &None, &None]);
            }
            for part in across {
                let at = (part.from, y, part.to - part.from, h);
                self.own.add_box(at, [&None, &None, side(2, part.edge(2)), side(3, part.edge(3))]);
            }
            return;
        }
        for (borders, edges) in [(&look.borders, &mut self.own), (&look.table_lines, &mut self.of_tables)] {
            if let Some([left, right, top, bottom, ..]) = borders.as_deref() {
                edges.add_box((x, y, w, h), [side(0, left), side(1, right), side(2, top), side(3, bottom)]);
            }
        }
    }

    /// The one that shows of each.
    pub(super) fn settled(self) -> Edges<'a> {
        self.own.over(self.of_tables)
    }
}

impl<'a> Edges<'a> {
    pub(super) fn new(xs: &[f64], ys: &[f64]) -> Self {
        let rails = [xs, ys].map(|all| {
            let mut rails = all.to_vec();
            // What is hidden has no width: the cells beside it share an edge.
            rails.dedup_by(|next, last| *next - *last < NEAR);
            rails
        });
        Edges { rails, lines: [vec![], vec![]], double: false, lean: None }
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

    /// These, for cells that slant so, whose foot is the last place from top to bottom. The line
    /// at the foot is upright and among the edges of the other cells.
    pub(super) fn leaning(self, lean: Lean) -> Self {
        Edges { lean: Some(lean), ..self }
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

    /// The heavier of the edges across that meet the line `line` down at its place `n`.
    fn heaviest_across(&self, line: usize, n: usize) -> Option<&'a Edge> {
        heavier(self.edge(1, n, line.wrapping_sub(1)), self.edge(1, n, line))
    }

    /// All lines. A double line is two, a pixel before its place and one after it.
    /// Where others meet it they stop, so that a box in a box shows, and a lone line
    /// that ends at a corner of one goes on to its outer line.
    pub(super) fn strokes(&self) -> Vec<Stroke<'a>> {
        let double = |edge: &Edge| edge.style == LineStyle::Double;
        let offsets: &[f64] = if self.double { &[0.0, -1.0, 1.0] } else { &[0.0] };
        let mut strokes = Vec::new();
        for (axis, rails) in self.rails.iter().enumerate().filter(|(axis, _)| !self.lines[*axis].is_empty()) {
            let drawn = if axis == 1 && self.lean.is_some() { rails.len() - 1 } else { rails.len() };
            let lines = rails[..drawn].iter().enumerate().flat_map(|line| offsets.iter().map(move |offset| (line, *offset)));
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
                    // Upright lines have their corners closed later. A slanted one goes through
                    // the line that it meets.
                    let met = if axis == 0 && offset == 0.0 { self.lean.and_then(|_| self.heaviest_across(line, n)) } else { None };
                    let (above, below) = met.filter(|edge| edge.width_px > 1.0 && !double(edge)).map_or((0.0, 0.0), |edge| {
                        let half = edge.width_px / 2.0;
                        (half.floor(), half.ceil() - 1.0)
                    });
                    if let Some((edge, from)) = open.take() {
                        let to = place - bend(next.is_none()) + below;
                        if to >= from {
                            strokes.push(Stroke { edge, down: axis == 0, at, offset, from, to, lean: self.lean });
                        }
                    }
                    let drawn = next.filter(|edge| double(edge) == (offset != 0.0));
                    open = drawn.map(|edge| (edge, place + bend(last.is_none()) - above));
                }
            }
        }
        strokes
    }

    /// Paints the `strokes` of these edges, with the first place at `origin`, and
    /// closes the corners.
    pub(super) fn paint(&self, p: &dyn Painter, strokes: &[Stroke], (ox, oy): (f64, f64)) {
        let mut color = "";
        let mut dashed = MOST_DASHED;
        // From half a pixel to three, in halves.
        let ordered = (1..=6).flat_map(|halves| strokes.iter().filter(move |s| weight(Some(s.edge)) * 2.0 == f64::from(halves)));
        for stroke in ordered {
            let (edge, start) = (stroke.edge, if stroke.down { oy } else { ox });
            let ((x0, y0), (x1, y1)) = stroke.ends((ox, oy), stroke.offset);
            let slanted = stroke.lean.filter(|_| stroke.down);
            if let Some(dash) = &edge.dash {
                if slanted.is_none() {
                    p.set_stroke_style_str(&edge.color);
                    p.dash_on_pixels(x0, y0, x1, y1, edge.width_px, start, dash);
                    continue;
                }
                let (a, b) = dashed_part((x0, y0), (x1, y1), dash);
                dashed -= (b.0 - a.0).hypot(b.1 - a.1);
                if dashed > 0.0 {
                    stroke_styled(p, edge, EdgeSide::Left, a, b);
                    continue;
                }
            }
            if color != edge.color {
                color = &edge.color;
                p.set_fill_style_str(color);
            }
            if let Some(lean) = slanted {
                stroke.fill_slanted(p, lean, (ox, oy));
            } else {
                p.fill_on_pixels(x0, y0, x1, y1, edge.width_px, 1.0);
            }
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
    /// Whether a gridline could show between its parts. None is under a slanted one.
    pub(super) fn is_open(&self) -> bool {
        (self.edge.dash.is_some() || self.offset != 0.0) && !(self.down && self.lean.is_some())
    }

    /// The middle of a slanted line at the height `y`. As with upright ones, the middle of one
    /// that is two pixels wide is at its place.
    fn middle(&self, lean: Lean, y: f64) -> f64 {
        lean.middle(self.at, y) + self.offset * lean.stretch() + (self.edge.width_px.max(1.0) / 2.0).fract() - 0.5
    }

    /// Where it begins and ends, `offset` beside its place. A slanted one is where it is drawn.
    pub(super) fn ends(&self, (ox, oy): (f64, f64), offset: f64) -> ((f64, f64), (f64, f64)) {
        let at = self.at + offset;
        match (self.down, self.lean) {
            (true, Some(lean)) => {
                let end = |y: f64| (ox + self.middle(lean, y), oy + y);
                (end(self.from), end(self.to + 1.0))
            }
            (true, None) => ((ox + at, oy + self.from), (ox + at, oy + self.to)),
            (false, lean) => {
                let shift = lean.map_or(0.0, |lean| lean.shift(at));
                ((ox + shift + self.from, oy + at), (ox + shift + self.to, oy + at))
            }
        }
    }

    /// Fills a slanted line, which is cut level at both ends, for as much of it as shows.
    fn fill_slanted(&self, p: &dyn Painter, lean: Lean, (ox, oy): (f64, f64)) {
        let (top, foot) = (self.from.max(lean.shown.0), (self.to + 1.0).min(lean.shown.1));
        if top >= foot {
            return;
        }
        let half = self.edge.width_px / 2.0 * lean.stretch();
        let at = |y: f64, half: f64| (ox + self.middle(lean, y) + half, oy + y);
        trace(p, [at(foot, -half), at(top, -half), at(top, half), at(foot, half)]);
        p.fill();
    }
}

/// The part of a dashed line that is drawn, with its dashes where they are in all of it. A
/// merged region can be as long as the sheet.
pub(super) fn dashed_part((x0, y0): (f64, f64), (x1, y1): (f64, f64), dash: &[f64]) -> ((f64, f64), (f64, f64)) {
    let len = (x1 - x0).hypot(y1 - y0);
    let way = ((x1 - x0) / len, (y1 - y0) / len);
    let (start, len) = wave_span((x0, y0), way, len, dash.iter().sum::<f64>() / 2.0);
    (start, (start.0 + way.0 * len, start.1 + way.1 * len))
}
