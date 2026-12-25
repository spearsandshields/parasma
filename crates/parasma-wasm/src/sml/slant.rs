//! Cells that stand slanted, as their text does (§18.8.1 `@textRotation`).
//!
//! The standard does not say what becomes of the border and the fill of a cell whose text is
//! slanted. Seen in Excel for Mac: with a border the cell slants with the text. Its foot stays.
//! Its left and right line go up from there by the angle of the text, over the cells beside it,
//! its upper line goes from where the one ends to where the other does, and its fill is between
//! them. No gridlines are under it. With a fill alone the cell stays upright, and so it does
//! with a text that is not slanted. This follows Excel: headings are slanted for that, so that
//! each stands in a box of its own over a narrow column.
//!
//! That was seen of cells with the same thin line on all four sides, at 45 and 60 degrees up and
//! at 45 down. The rest is declared:
//! - Which cells slant is said by the format that the file gives a cell ([`lean`]).
//! - Then all lines at its sides do, and any fill: also those that a rule or the style of a table
//!   gives it. Its diagonals go from corner to corner of it. A gradient spreads over the upright
//!   box around it. Bars and icons stay in the upright cell, and that is what is selected, clicked
//!   and marked by a search.
//! - Cells next to each other that slant alike share the line between them, as upright ones do.
//!   At any other cell each has its own. The line at the foot is upright and settled with the
//!   cells below. The upper one lies over the lines of the cells above, unless theirs is heavier.
//! - The fill of a slanted cell covers those of the cells that it leans over. Without one theirs
//!   show in it, as they do under a slanted text. Lines come after all fills, and texts after
//!   all lines, so those of an upright cell show over it.
//! - A page has the slanted cells of its own columns. They go on past the last of them as far as
//!   the paper does, and are cut at the first one. A merged region has a foot on each page.
//! - Slanted lines are not on whole pixels. Their edges are smooth, and they are as wide as
//!   upright ones, measured across them.

use std::iter::{empty, once};

use crate::cull::Rect;
use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

use super::blank::Alike;
use super::edges::{has_diagonals, CellEdges, Edges, NEAR};
use super::fill::{paint_fills, CellFill};
use super::format::{CellBorders, CellFormat};
use super::grid::{visible_bands, PageCell, SheetPage};
use super::merges::Outline;
use super::render::{fill_box, paint_grid_lines, visible_blanks, Diagonals, BORDER_REACH, PAGE_BG};
use super::turn::Turn;

/// How far the sides of a cell go to the right for each pixel up, or to the left if that is
/// negative, by the `turn` and the `borders` of its format. `None` if it stands upright.
///
/// Declared: a line at any of the four sides makes it slant. One that a neighbour, a rule or a
/// table's style has there does not, and nor does a diagonal.
pub(super) fn lean(turn: Option<Turn>, borders: Option<&CellBorders>) -> Option<f64> {
    turn?.run().filter(|_| borders.is_some_and(|borders| borders[..4].iter().any(Option::is_some)))
}

/// How many slanted cells of a view are drawn. A row of them that is seen from far away, or
/// that leans far, can have many more in it.
const MOST_CELLS: usize = 10_000;

/// How the sides of cells next to each other stand that slant alike.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Lean {
    foot: f64,
    /// [`lean`].
    run: f64,
    /// Between which heights they show. One at a small angle can be longer than a canvas can
    /// tell.
    pub(super) shown: (f64, f64),
}

impl Lean {
    /// How far a side is beside its foot at the height `y`.
    pub(super) fn shift(&self, y: f64) -> f64 {
        (self.foot - y) * self.run
    }

    /// The middle of the line there that stands at `at` at the foot. The middle of an upright
    /// one is half a pixel after its place ([`Painter::fill_on_pixels`]).
    pub(super) fn middle(&self, at: f64, y: f64) -> f64 {
        at + 0.5 + self.shift(y - 0.5)
    }

    /// How wide what is a pixel wide across the sides is from left to right.
    pub(super) fn stretch(&self) -> f64 {
        self.run.hypot(1.0)
    }
}

struct Cell<'a> {
    x: f64,
    w: f64,
    look: &'a CellFormat,
    merged: Option<&'a Outline>,
}

impl Cell<'_> {
    fn end(&self) -> f64 {
        self.x + self.w
    }

    /// Whether `next` begins where it ends.
    fn meets(&self, next: &Self) -> bool {
        (self.end() - next.x).abs() < NEAR
    }
}

/// Begins a path around the shape with these corners.
pub(super) fn trace(p: &dyn Painter, [(x, y), corners @ ..]: [(f64, f64); 4]) {
    p.begin_path();
    p.move_to(x, y);
    corners.iter().for_each(|&(x, y)| p.line_to(x, y));
    p.close_path();
}

/// Cells of a row that slant alike, from left to right.
pub(super) struct Slanted<'a> {
    y: f64,
    h: f64,
    lean: Lean,
    cells: Vec<Cell<'a>>,
}

/// The cells that a sheet does not write, that slant, and that can show in `view`.
pub(super) fn blanks(page: &SheetPage, view: Rect) -> Vec<Alike> {
    if page.formats.furthest_lean == 0.0 {
        return Vec::new();
    }
    let (first, last) = visible_bands(&page.row_rails, view.y0 - BORDER_REACH, view.y1 + BORDER_REACH);
    let high = (first..last).map(|row| page.row_rails[row + 1] - page.row_rails[row]).fold(0.0, f64::max);
    let far = page.formats.furthest_lean * high;
    let mut blanks = visible_blanks(page, Rect { x0: view.x0 - far, x1: view.x1 + far, ..view });
    blanks.retain(|(.., look)| look.lean.is_some());
    blanks
}

/// Those of `cells` and `blanks` that slant and show in `view`, from the upper rows to the lower
/// ones. Their feet can be far beside it. In a row those that lean to the left come first, so
/// that others are drawn over them.
pub(super) fn slanted<'a>(page: &SheetPage, view: Rect, cells: &[&'a PageCell], blanks: &'a [Alike]) -> Vec<Slanted<'a>> {
    let mut found: Vec<Slanted> = Vec::new();
    if page.formats.furthest_lean == 0.0 {
        return found;
    }
    let shown = (view.y0 - BORDER_REACH, view.y1 + BORDER_REACH);
    // Between which places the cells of a row stand that show.
    let places = |y: f64, h: f64, run: f64| {
        let shifts = [y.max(shown.0), (y + h).min(shown.1)].map(|at| (y + h - at) * run);
        (view.x0 - BORDER_REACH - shifts[0].max(shifts[1]), view.x1 + BORDER_REACH - shifts[0].min(shifts[1]))
    };
    let mut spare = MOST_CELLS;
    let mut add = |(y, h, run): (f64, f64, f64), cell: Cell<'a>| {
        if h <= 0.0 || cell.w <= 0.0 || spare == 0 {
            return;
        }
        spare -= 1;
        let row = |row: &Slanted| (row.y, row.h, row.lean.run);
        let at = found.partition_point(|other| row(other) < (y, h, run));
        if found.get(at).is_none_or(|other| row(other) != (y, h, run)) {
            found.insert(at, Slanted { y, h, lean: Lean { foot: y + h, run, shown }, cells: Vec::new() });
        }
        let cells = &mut found[at].cells;
        cells.insert(cells.partition_point(|other| other.x < cell.x), cell);
    };
    for cell in cells {
        let Some(run) = cell.look.lean else { continue };
        let (from, to) = places(cell.y, cell.h, run);
        if cell.x < to && cell.x + cell.w > from {
            add((cell.y, cell.h, run), Cell { x: cell.x, w: cell.w, look: &cell.look, merged: cell.merged.as_deref() });
        }
    }
    for (cols, rows, look) in blanks {
        for row in rows.clone() {
            let (y, run) = (page.row_rails[row], look.lean.unwrap_or(0.0));
            let h = page.row_rails[row + 1] - y;
            let (from, to) = places(y, h, run);
            let (first, last) = visible_bands(&page.col_rails, from, to);
            for col in cols.start.max(first)..cols.end.min(last) {
                let x = page.col_rails[col];
                add((y, h, run), Cell { x, w: page.col_rails[col + 1] - x, look, merged: None });
            }
        }
    }
    found
}

impl<'a> Slanted<'a> {
    /// The upright box around what stands between two places at the foot. `draw` draws in it, and
    /// what lies between the slanted sides shows.
    fn between(&self, p: &dyn Painter, (ox, oy): (f64, f64), (from, to): (f64, f64), draw: &dyn Fn(Xywh)) {
        let far = self.lean.shift(self.y);
        // Above and below it ends with the box, on whole pixels.
        let (top, foot) = ((self.y - 2.0).max(self.lean.shown.0), (self.y + self.h + 2.0).min(self.lean.shown.1));
        let at = |place: f64, y: f64| (ox + self.lean.middle(place, y), oy + y);
        p.save();
        trace(p, [at(from, foot), at(from, top), at(to, top), at(to, foot)]);
        p.clip();
        draw((ox + from + far.min(0.0) - 1.0, oy + self.y, to - from + far.abs() + 2.0, self.h));
        p.restore();
    }

    /// Takes the gridlines from under the cells. Those above them and at their foot stay.
    pub(super) fn paint_ground(&self, p: &dyn Painter, origin: (f64, f64)) {
        for cells in self.cells.chunk_by(Cell::meets) {
            let (from, to) = (cells[0].x, cells[cells.len() - 1].end());
            self.between(p, origin, (from, to), &|area| {
                p.set_fill_style_str(PAGE_BG);
                fill_box(p, area);
                paint_grid_lines(p, &mut empty(), &mut once(area.1), (area.0, area.1, area.0 + area.2, area.1));
            });
        }
    }

    pub(super) fn paint_fills(&self, p: &dyn Painter, origin: (f64, f64)) {
        let fill = |cell: &Cell<'a>| cell.look.fill.as_deref();
        // Each cell has a gradient of its own.
        let one = |cell: &Cell<'a>, next: &Cell<'a>| cell.meets(next) && fill(cell) == fill(next) && !matches!(fill(cell), Some(CellFill::Linear(..)));
        let mut areas = self.cells.chunk_by(one).peekable();
        while let Some(cells) = areas.next() {
            let (last, Some(of_all)) = (&cells[cells.len() - 1], fill(&cells[0])) else { continue };
            // It goes on below the next one, so that nothing shows between their smooth edges.
            let covered = areas.peek().is_some_and(|next| last.meets(&next[0]) && fill(&next[0]).is_some());
            let to = last.end() + if covered { 1.0 } else { 0.0 };
            self.between(p, origin, (cells[0].x, to), &|area| paint_fills(p, origin, vec![(of_all, area)]));
        }
    }

    /// The lines at the sides of the cells and above them.
    pub(super) fn edges(&self, page: &SheetPage) -> Edges<'a> {
        let xs: Vec<f64> = self.cells.iter().flat_map(|cell| [cell.x, cell.end()]).collect();
        // A merged region has some rows.
        let mut ys = page.row_rails.clone();
        ys.retain(|&at| at > self.y - NEAR && at < self.y + self.h + NEAR);
        let mut lines = CellEdges::new(&xs, &ys);
        for cell in &self.cells {
            lines.add((cell.x, self.y, cell.w, self.h), cell.look, cell.merged, [true; 4]);
        }
        lines.settled().leaning(self.lean)
    }

    /// The boxes of the cells with diagonals, and how far to the right they lean.
    pub(super) fn diagonals(&self) -> impl Iterator<Item = Diagonals<'a>> + '_ {
        self.cells.iter().filter_map(|cell| {
            let borders = cell.look.borders.as_deref().filter(|borders| has_diagonals(borders))?;
            Some(((cell.x, self.y, cell.w, self.h), self.lean.shift(self.y), borders))
        })
    }
}
