//! Tables (ECMA-376 §17.4) — table layout, cell caches, conditional
//! formatting, and cell/table border resolution. Relocated VERBATIM from
//! `lib.rs` (chapter-aligned module boundaries).
//!
//! The *build-side* table caches live here (`TableCache`/`TableRowCache`/
//! `TableCellCache` produced by `layout_table`). The *page-model* types
//! (`PagedTableRow`/`PagedTableCell`) live in `wml::page` with the rest of
//! the page model — only the cell-border type `CellBorderEdge` they share is
//! table-domain and lives here.
//!
//! Cell borders (§17.4.42) stay table-domain (paragraph and page borders
//! live in `wml::border`; cell borders are §17.4).

use crate::wml::content_walk::{flatten_blocks, FlatBlock};
use crate::wml::content_width::ContentWidth;
use std::collections::HashMap;

use wasm_bindgen::prelude::*;

use ooxml_wml::ext::{CellExt, StyleContext, TableExt};
use ooxml_wml::types::{STJcTable, STTblLayoutType};

use crate::engine::fonts::{FontCache, ThemeFonts};
use crate::engine::units::twips_to_px;
use crate::wml::note_area::refs_on;
use crate::wml::numbering::{resolve_numbering_marker, ListCounters, NumberingLevelDef};
use crate::{
    layout_paragraph, BlockCache, DEFAULT_CELL_MARGIN_H_TWIPS, DEFAULT_CELL_MARGIN_V_TWIPS,
};
use crate::wml::float::{
    build_active_float, free_intervals_for_line, ActiveFloat, WRAP_EPS,
};
use crate::wml::float_resolve::{Anchor, FrameCtx};
use crate::wml::floating_table::{set_text_around, FloatingTable, Host};
use crate::wml::page::{PagedLine, PagedTableCell, PagedTableRow, PlacedDrawing, PlacedStory, StoryFloats, PARA_SENTINEL};
use crate::wml::loader::DEFAULT_TABLE_STYLE_KEY;
use crate::wml::paragraph::{
    paragraph_gap, paragraph_gap_parts, space_below, style_chain, ParaPlace, ParagraphLayout,
};
use crate::wml::render::layout_text_box;
use crate::wml::turned::{Stand, TextFlow, TurnedText};
use crate::wml::table_grid::{resolve_grid, tbl_width, CellSlot, RowShape, TableFit, TableGrid, TableHost, TblWidth, MAX_ROW_CELLS, PX_PER_TWIP};

// ─── Table layout cache ─────────────────────────────────────────────────────

pub(crate) struct TableCache {
    pub(crate) col_widths_px: Vec<f64>,
    pub(crate) rows: Vec<TableRowCache>,
    /// §17.4.1 bidiVisual: the table is shown right to left. Its cells are
    /// already mirrored in the cache; a row's offset is mirrored when placed.
    pub(crate) rtl: bool,
    /// §17.4.49 tblHeader: how many leading rows are drawn again at the top
    /// of every page and column the table continues onto. 0 when the first
    /// row is not marked, or when every row is.
    pub(crate) header_rows: usize,
    /// How tall each horizontal border of the table is, px: the one above each
    /// row, and last the one below the last row ([`border_heights`]).
    borders_px: Vec<f64>,
    /// §17.4.57 tblpPr: the table's place outside its text, if it has one there.
    pub(crate) floating: Option<Box<FloatingTable>>,
    /// How far a table in the text of a header, a footer or a cell moves, across
    /// and down, to stand clear of the floating ones there
    /// (`wml::floating_table::set_text_around`).
    pub(crate) moved: (f64, f64),
}

pub(crate) struct TableRowCache {
    pub(crate) cells: Vec<TableCellCache>,
    /// The row's height with the border above it, where no page breaks off a
    /// cell merged into it. One that ends a merge is as tall as the merged text
    /// still needs there ([`OpenMerges::height`]).
    pub(crate) height_px: f64,
    /// The height it has from the cells that are its own.
    own_height_px: f64,
    /// §17.4.80 `hRule="exact"`: the height is that, whatever the row holds.
    exact: bool,
    /// The least the row's height can be under the border above it (§17.4.80
    /// trHeight, atLeast), and that of each part of it on a page of its own
    /// (measured in Word); 0 with no such height.
    pub(crate) min_height_px: f64,
    /// §17.4.6 `w:cantSplit` (trPr): if set, the row is not broken across a
    /// page boundary — it is placed whole, pushed to a fresh page if it does not
    /// fit the page remainder. When unset (the default here), a row taller than
    /// the remaining space splits across the break at line granularity. A row
    /// that fits on no page splits either way. Word does not break a row of
    /// exact height (§17.4.80) either (measured), so it counts as set there.
    pub(crate) cant_split: bool,
    /// The row's alignment and indent: its own jc (§17.4.27), else its
    /// table-level exception's (§17.4.26, §17.4.51), else the table's.
    pub(crate) alignment: STJcTable,
    pub(crate) indent_px: f64,
}

pub(crate) struct TableCellCache {
    pub(crate) blocks: Vec<BlockCache>,
    pub(crate) col_start: usize,
    pub(crate) col_span: usize,
    /// The cell's left edge, from the table's: the grid columns before it.
    pub(crate) x_px: f64,
    pub(crate) width_px: f64,
    pub(crate) fill_color: Option<String>,
    /// §17.4.83. `Top` for a text that lies on its side, which stands from the
    /// top margin on, and has its own in [`TurnedText`].
    pub(crate) v_align: CellVAlign,
    /// §17.4.72 textDirection, and what is set of a text that lies on its side
    /// (`wml::turned`). Boxed: few cells have one.
    pub(crate) flow: TextFlow,
    pub(crate) turned: Option<Box<TurnedText>>,
    /// A cell merged into one above it holds no content. Its borders are its
    /// own, for its row's part of the merged cell; its fill and diagonals are
    /// those of the cell it is merged into.
    pub(crate) merge: CellMerge,
    /// Its content counts for no height, only its margins do: §17.4.21
    /// hideMark, in a cell with no printing character.
    no_height: bool,
    pub(crate) border_top: Option<CellBorderEdge>,
    pub(crate) border_bottom: Option<CellBorderEdge>,
    pub(crate) border_left: Option<CellBorderEdge>,
    pub(crate) border_right: Option<CellBorderEdge>,
    /// §17.4.74 / §17.4.75 diagonal borders, top-left to bottom-right and
    /// top-right to bottom-left. Boxed: few cells have them.
    pub(crate) diagonals: Option<Box<CellDiagonals>>,
    // Effective per-cell margins in px (§17.4.42 tcMar overrides the table/row
    // default §17.4.41/§17.4.43 tblCellMar). Default to the table-level value.
    pub(crate) mar_top: f64,
    pub(crate) mar_bottom: f64,
    pub(crate) mar_left: f64,
    pub(crate) mar_right: f64,
    /// Pre-resolved layout for a cell hosting a WRAPPING anchored float
    /// (§20.4.2.17, in-cell float wrap). `None` for the overwhelmingly common
    /// float-free cell — that case keeps the verbatim float-blind emit path.
    pub(crate) float_layout: Option<CellFloatLayout>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CellVAlign { Top, Center, Bottom }

/// How a cell takes part in a vertical merge (§17.4.84).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CellMerge {
    None,
    /// It starts a merge, which ends in row `last`.
    From { last: usize },
    /// It is merged into the cell that starts the merge, above it.
    Into { row: usize, cell: usize },
}

/// How a table's cells merge (§17.4.84), row by row. A cell continues the one
/// above it where that takes part in a merge and covers the same columns; with
/// none to continue, it starts a merge of its own (both measured in Word).
fn vertical_merges(rows: &[Vec<&ooxml_wml::types::TableCell>], shapes: &[RowShape]) -> Vec<Vec<CellMerge>> {
    let mut merges: Vec<Vec<CellMerge>> = Vec::with_capacity(rows.len());
    for (r, (cells, shape)) in rows.iter().zip(shapes).enumerate() {
        let mut row = Vec::with_capacity(cells.len());
        for (cell, slot) in cells.iter().zip(&shape.cells) {
            let Some(v_merge) = cell.properties().and_then(|p| p.vertical_merge.as_ref()) else {
                row.push(CellMerge::None);
                continue;
            };
            let continues = !matches!(v_merge.value, Some(ooxml_wml::types::STMerge::Restart));
            let above = (continues && r > 0)
                .then(|| shapes[r - 1].cells.iter().position(|s| s == slot)).flatten()
                .and_then(|c| match merges[r - 1].get(c)? {
                    CellMerge::None => None,
                    CellMerge::From { .. } => Some((r - 1, c)),
                    CellMerge::Into { row, cell } => Some((*row, *cell)),
                });
            row.push(match above {
                Some((first, cell)) => {
                    merges[first][cell] = CellMerge::From { last: r };
                    CellMerge::Into { row: first, cell }
                }
                None => CellMerge::From { last: r },
            });
        }
        merges.push(row);
    }
    for (r, row) in merges.iter_mut().enumerate() {
        row.iter_mut().filter(|m| **m == CellMerge::From { last: r }).for_each(|m| *m = CellMerge::None);
    }
    merges
}

/// A cell's diagonal borders.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CellDiagonals {
    pub(crate) down: Option<CellBorderEdge>,
    pub(crate) up: Option<CellBorderEdge>,
}

/// A cell's own diagonal borders, if it sets any.
fn cell_diagonals(theme: &ThemeFonts, cell: &ooxml_wml::types::TableCell) -> Option<Box<CellDiagonals>> {
    let b = cell.properties().and_then(|p| p.tc_borders.as_ref())?;
    let down = border_to_edge(theme, &b.tl2br);
    let up = border_to_edge(theme, &b.tr2bl);
    (down.is_some() || up.is_some()).then(|| Box::new(CellDiagonals { down, up }))
}

/// A table cell's float-aware layout, resolved once at cache-build time in
/// CELL-LOCAL coordinates (origin = cell content top-left, i.e. cell.mar_left /
/// cell content top). The page-assembly emit seam translates these by the
/// cell's page origin. Keeping this in the cache makes the size pass
/// (`content_height`) and the emit pass agree from a single pack.
pub(crate) struct CellFloatLayout {
    /// The floats to draw, cell-local top-left.
    pub(crate) draws: Vec<PlacedDrawing>,
    /// The cell's text re-packed around the floats that WRAP.
    ///
    /// `None` when no anchor in the cell wraps — a `wrapNone` logo or stamp
    /// laid over the content, which is the common shape of this feature. The
    /// cell then keeps the float-blind walk's lines and height untouched and
    /// this layout only adds the draws, so such a float costs the cell
    /// nothing: not a pixel of height, and not its ability to split across a
    /// page break.
    pub(crate) wrapped: Option<WrappedCellText>,
}

/// A cell's text as the in-cell float wrap re-packed it, and the height that
/// pack needs. The two travel together because the size pass
/// (`TableCellCache::content_height`) and the emit pass must agree.
pub(crate) struct WrappedCellText {
    /// Cell-local `segments[].x_start` (rel. cell left) and `baseline_y`
    /// (rel. cell top).
    pub(crate) lines: Vec<PagedLine>,
    /// The rows of the tables nested in the cell, cell-local as the lines are.
    pub(crate) nested: Vec<PagedTableRow>,
    /// Float-aware cell content height (PRE v-margin; `content_height` adds it).
    pub(crate) content_height: f64,
}

impl TableCache {
    /// A row's left edge inside a band `avail` wide: by its alignment
    /// (§17.4.28), and by its indent (§17.4.50) when it sits at the start.
    /// Both are reversed in a right-to-left table (§17.4.1). The band of a
    /// floating table starts at its own place.
    pub(crate) fn row_offset(&self, row: &TableRowCache, avail: f64) -> f64 {
        if self.floating.is_some() {
            return 0.0;
        }
        let width: f64 = self.col_widths_px.iter().sum();
        let offset = match row.alignment {
            STJcTable::Center => (avail - width) / 2.0,
            STJcTable::End | STJcTable::Right => avail - width,
            _ => row.indent_px,
        };
        if self.rtl { avail - width - offset } else { offset }
    }

    /// Where the table starts, in the text of a column `avail` wide from `left`
    /// on, that would start at `top` with `floats` around it: how far it moves
    /// across, and its top. It stays where it is if they leave it that place. Or
    /// it stands beside them, if the column has room for it there; or below them
    /// (measured in Word, where the one floating is a table).
    ///
    /// Declared, not measured: it stands beside them only where all of it does
    /// above `bottom`, in the part of the room that its alignment (§17.4.28) asks
    /// for; and it gives way to what is beside its first row, not to what starts
    /// lower.
    pub(crate) fn clear_of(&self, floats: &[ActiveFloat], (left, avail): (f64, f64), top: f64, bottom: f64) -> (f64, f64) {
        let Some(row) = self.rows.first() else { return (0.0, top) };
        let (width, right) = (self.col_widths_px.iter().sum::<f64>(), left + avail);
        let place = left + self.row_offset(row, avail);
        let mut y = top;
        // Each step goes below one of them.
        loop {
            let ends = floats.iter()
                .filter(|f| f.overlaps_band(y, y + row.height_px) && f.reaches(place.max(left), (place + width).min(right)))
                .map(|f| f.y1).reduce(f64::min);
            let Some(end) = ends else { return (0.0, y) };
            if y + self.height() <= bottom {
                let gaps = free_intervals_for_line(floats, y, y + self.height(), left, right);
                if let Some((from, to)) = gaps.into_iter().find(|(from, to)| to - from >= width - WRAP_EPS) {
                    return (from + self.row_offset(row, to - from).clamp(0.0, (to - from - width).max(0.0)) - place, y);
                }
            }
            y = end;
        }
    }

    /// How tall the border above row `row_idx` is, px. The row starts with it.
    pub(crate) fn border_above(&self, row_idx: usize) -> f64 {
        self.borders_px[row_idx]
    }

    /// How tall the border below row `row_idx` is, px: what has to fit under the
    /// row where a page or the table ends there.
    pub(crate) fn border_below(&self, row_idx: usize) -> f64 {
        self.borders_px[row_idx + 1]
    }

    /// How tall the border below the table's last row is, px.
    pub(crate) fn closing_border(&self) -> f64 {
        self.borders_px.last().copied().unwrap_or(0.0)
    }

    /// The height of the whole table.
    pub(crate) fn height(&self) -> f64 {
        self.rows.iter().map(|r| r.height_px).sum::<f64>() + self.closing_border()
    }

    /// Row `row_idx`, or a part of it, as it is drawn where it takes `height` px
    /// from `top` down, the border above it included.
    ///
    /// The one place that decides where in its height a border is drawn.
    /// Declared, not measured: in the middle, however thick that of each cell
    /// is, and the cells' boxes meet there, so a cell's fill runs to the middle
    /// of the borders above and below it. A line thinner than a pixel is drawn a
    /// pixel wide and reaches that little past its height.
    pub(crate) fn paged_row(&self, row_idx: usize, cells: Vec<PagedTableCell>, top: f64, height: f64) -> PagedTableRow {
        let (above, below) = (self.border_above(row_idx), self.border_below(row_idx));
        PagedTableRow::new(cells, top + above / 2.0, height + (below - above) / 2.0)
    }

    /// Where the cells of row `row_idx`, or of a part of it, end as they are
    /// drawn ([`Self::paged_row`]) when the row ends at `bottom`.
    pub(crate) fn box_bottom(&self, row_idx: usize, bottom: f64) -> f64 {
        bottom + self.border_below(row_idx) / 2.0
    }

    /// Draw row `row_idx` whole, with its top at `y_top` and the table's left
    /// edge at `table_x`, below those `rows` already holds: every cell's lines
    /// placed by the border above the row, the cell's top margin and its
    /// vertical alignment, through the shared cell walk or, in a cell whose
    /// float wraps, as that float's wrap packed them. The floats the cells hold
    /// go into `floats`, placed at their cells; a caller that passes none draws
    /// none. `merges` are the merged cells the rows above run on in. Returns
    /// where what follows starts: at the row's bottom, or for the table's last
    /// row below the border there.
    pub(crate) fn place_row(
        &self,
        row_idx: usize,
        table_x: f64,
        y_top: f64,
        merges: &mut OpenMerges,
        rows: &mut Vec<PagedTableRow>,
        mut floats: Option<&mut StoryFloats>,
    ) -> f64 {
        let height_px = merges.height(self, row_idx, y_top);
        let above = self.border_above(row_idx);
        let cells = self.rows[row_idx].cells.iter().enumerate().map(|(ci, cell)| {
            let cell_x = table_x + cell.x_px;
            if cell.merge != CellMerge::None {
                let mut paged = cell.paged(cell_x, Vec::new(), Vec::new());
                merges.place(self, (row_idx, ci), rows.len(), y_top, &mut paged);
                return paged;
            }
            let inner_height = height_px - above;
            let content_top = y_top + above + cell.mar_top + cell.v_offset(inner_height);
            if let (Some(sink), Some(fl)) = (floats.as_deref_mut(), &cell.float_layout) {
                for d in &fl.draws {
                    let (dx, dy) = d.origin();
                    d.emit_at(cell_x + dx, content_top + dy, &mut sink.images, &mut sink.text_boxes);
                }
            }
            cell.placed(cell_x, content_top, inner_height)
        }).collect();
        rows.push(self.paged_row(row_idx, cells, y_top, height_px));
        let bottom = y_top + height_px;
        for merged in merges.end(self, row_idx, bottom) {
            merged.put_in(rows, floats.as_deref_mut());
        }
        if row_idx + 1 == self.rows.len() { bottom + self.closing_border() } else { bottom }
    }

    /// Draw the whole table with its top left corner at `(x, y)`.
    pub(crate) fn place_whole(&self, (x, mut y): (f64, f64), placed: &mut PlacedStory) {
        let (mut merges, mut rows) = (OpenMerges::default(), Vec::with_capacity(self.rows.len()));
        for row_idx in 0..self.rows.len() {
            y = self.place_row(row_idx, x, y, &mut merges, &mut rows, Some(&mut placed.floats));
        }
        placed.rows.append(&mut rows);
    }

    /// Whether the header rows are drawn again (§17.4.49) above row `row_idx`
    /// where the table continues with `room` px left to the page's end.
    ///
    /// Declared: not where they would take more than half of that, so a table
    /// with an oversized header still makes progress.
    pub(crate) fn repeats_header(&self, row_idx: usize, room: f64) -> bool {
        self.header_rows > 0 && row_idx >= self.header_rows && self.header_height() <= room / 2.0
    }

    /// The header rows as they are drawn again where the table continues,
    /// starting at `y_top` in a band `avail` wide whose left edge is
    /// `band_x`. A repeat is display only: its lines belong to no
    /// paragraph, so selection, copy and search see the header once.
    ///
    /// Declared: a repeated row does not draw its cells' floats again; they
    /// draw once, where the row first stands. Word has not been measured on
    /// it.
    pub(crate) fn repeated_header_rows(&self, band_x: f64, avail: f64, y_top: f64) -> Vec<PagedTableRow> {
        let (mut y, mut merges, mut rows) = (y_top, OpenMerges::default(), Vec::with_capacity(self.header_rows));
        for row_idx in 0..self.header_rows {
            let x = band_x + self.row_offset(&self.rows[row_idx], avail);
            y = self.place_row(row_idx, x, y, &mut merges, &mut rows, None);
        }
        for merged in merges.break_at(self, self.header_rows.saturating_sub(1), y) {
            merged.put_in(&mut rows, None);
        }
        for line in rows.iter_mut().flat_map(|r| &mut r.cells).flat_map(|c| &mut c.lines) {
            line.para = PARA_SENTINEL;
        }
        rows
    }

    /// The cell whose text ends in `cell`, of row `row_idx`: the cell itself,
    /// or the one that starts the merge that ends there. None where a merge
    /// runs on into the next row.
    pub(crate) fn text_ending_in<'a>(&'a self, row_idx: usize, cell: &'a TableCellCache) -> Option<&'a TableCellCache> {
        match cell.merge {
            CellMerge::None => Some(cell),
            CellMerge::From { .. } => None,
            CellMerge::Into { row, cell } => Some(&self.rows[row].cells[cell]).filter(|c| c.merge == CellMerge::From { last: row_idx }),
        }
    }

    /// The height a cell merged over rows `first` to `last` has between the
    /// border above it and the one below. Declared, not measured: the borders
    /// between its rows count, as no line is drawn there.
    fn merged_height(&self, first: usize, last: usize) -> f64 {
        self.rows[first..=last].iter().map(|r| r.height_px).sum::<f64>() - self.border_above(first)
    }

    /// The height the header rows take when they are drawn again, with the
    /// border below them.
    pub(crate) fn header_height(&self) -> f64 {
        self.rows[..self.header_rows].iter().map(|r| r.height_px).sum::<f64>() + self.borders_px[self.header_rows]
    }

    /// How much lower row `row_idx` stands below the header rows that are drawn
    /// again over it, for the border between them to fit. Declared, not
    /// measured: that is one border, the taller of the one below the header and
    /// the row's own.
    pub(crate) fn header_gap(&self, row_idx: usize) -> f64 {
        (self.borders_px[self.header_rows] - self.border_above(row_idx)).max(0.0)
    }

    /// The height of the header rows drawn again over row `row_idx`, px.
    pub(crate) fn repeated_height(&self, row_idx: usize) -> f64 {
        self.rows[..self.header_rows].iter().map(|r| r.height_px).sum::<f64>() + self.header_gap(row_idx)
    }

    /// Whether row `row_idx` can start in `room` px of a page, the border below
    /// it aside.
    pub(crate) fn starts_in(&self, row_idx: usize, room: f64) -> bool {
        self.start_height(row_idx) <= room
    }

    /// The notes that the next lines of row `row_idx` refer to, whose cells are
    /// drawn as far as `at`.
    pub(crate) fn refs_after(&self, row_idx: usize, at: &[CellAt]) -> Vec<Vec<i64>> {
        self.rows[row_idx].cells.iter().zip(at).filter_map(|(here, at)| {
            let cut = CutCell::new(flatten_cell(self.text_ending_in(row_idx, here)?, 0.0), *at);
            Some(cut.refs(cut.one_more()))
        }).flatten().collect()
    }

    /// How much of row `row_idx` has to fit on a page for it to start there.
    pub(crate) fn start_height(&self, row_idx: usize) -> f64 {
        let (row, above) = (&self.rows[row_idx], self.border_above(row_idx));
        let cells = row.cells.iter().filter(|c| c.merge == CellMerge::None);
        row.start_height(above, cells.map(|c| above + c.mar_top + flatten_cell(c, 0.0).start))
    }
}

/// §17.4.49 tblHeader: the rows marked "repeat as header row" in the run
/// that starts at the first row.
fn leading_header_rows(rows: &[&ooxml_wml::types::CTRow]) -> usize {
    rows.iter()
        .take_while(|r| r.row_properties.as_ref().and_then(|p| crate::check_toggle(&p.tbl_header)).unwrap_or(false))
        .count()
}

/// The height a row is at least (§17.4.80 trHeight, §17.18.37), px: 0 where it
/// has none, or another rule.
fn at_least_height_px(row: &ooxml_wml::types::CTRow) -> f64 {
    let height = row.row_properties.as_ref().and_then(|p| p.tr_height.as_ref());
    height.filter(|h| matches!(h.h_rule, Some(ooxml_wml::types::STHeightRule::AtLeast) | None)).map_or(0.0, |h| specified_height_px(h))
}

fn specified_height_px(height: &ooxml_wml::types::CTHeight) -> f64 {
    height.value.as_deref().and_then(|v| v.parse::<i64>().ok()).map(twips_to_px).unwrap_or(0.0)
}

/// The height a row has from its own cells, px: the border `above` it, and the
/// content and vertical margins of the tallest, under the row's height rule
/// (§17.4.80 trHeight, §17.18.37). The border comes on top of a minimum height,
/// and an exact one holds it (measured in Word). Of a cell in a vertical merge
/// only the margins count: what the merged text needs goes to the last of its
/// rows ([`OpenMerges::height`]).
fn own_height_px(row: &ooxml_wml::types::CTRow, cells: &[TableCellCache], above: f64) -> f64 {
    let content = above + cells.iter()
        .map(|c| if c.merge == CellMerge::None { c.needed_height() } else { c.mar_top + c.mar_bottom })
        .fold(0.0_f64, f64::max);
    let Some(height) = row.row_properties.as_ref().and_then(|p| p.tr_height.as_ref()) else { return content };
    match height.h_rule {
        Some(ooxml_wml::types::STHeightRule::Exact) => specified_height_px(height),
        Some(ooxml_wml::types::STHeightRule::AtLeast) | None => content.max(above + specified_height_px(height)),
        Some(ooxml_wml::types::STHeightRule::Auto) => content,
    }
}

impl TableRowCache {
    /// How much of the row has to fit on a page for the row to start there: the
    /// first line of each cell and the row's minimum height, or all of a row
    /// that is not cut. A cell in a vertical merge asks for nothing (all
    /// measured in Word). `starts` is what each other cell needs, from the
    /// row's top ([`CellContent::start`]), which the border `above` it is below.
    fn start_height(&self, above: f64, starts: impl Iterator<Item = f64>) -> f64 {
        if self.cant_split { self.height_px } else { starts.fold(above + self.min_height_px, f64::max) }
    }
}

impl TableCellCache {
    /// The cell as it is drawn whole, with its left edge at `x` and its
    /// content's top at `content_top`, in `inner_height` px between the borders
    /// above and below it: its content as the pack around a float
    /// that WRAPS (§20.4.2.17) left it, else by the shared cell walk
    /// ([`flatten_cell`]).
    pub(crate) fn placed(&self, x: f64, content_top: f64, inner_height: f64) -> PagedTableCell {
        if let Some(wrapped) = self.wrapped() {
            let lines = wrapped.lines.iter().map(|l| l.offset(x, content_top)).collect();
            let nested = wrapped.nested.iter().map(|r| r.offset(x, content_top)).collect();
            return self.paged(x, lines, nested);
        }
        let content = flatten_cell(self, x);
        let longer = content.longer_by(inner_height - self.mar_top);
        let lines = content.lines.into_iter().map(|proto| {
            let mut line = proto.line;
            line.baseline_y += content_top + proto.follows * longer;
            line
        }).collect();
        let nested = content.nested.into_iter().map(|n| {
            let mut row = n.row;
            row.shift_down(content_top + n.follows * longer);
            row
        }).collect();
        self.paged(x, lines, nested)
    }

    /// The cell as it is drawn with its left edge at `x`, holding `lines` and
    /// the rows of the tables nested in it. Its row gives it its height
    /// ([`PagedTableRow::new`]).
    pub(crate) fn paged(&self, x: f64, lines: Vec<PagedLine>, nested: Vec<PagedTableRow>) -> PagedTableCell {
        PagedTableCell {
            lines,
            nested,
            x,
            width_px: self.width_px,
            height_px: 0.0,
            fill_color: self.fill_color.clone(),
            v_merged_away: matches!(self.merge, CellMerge::Into { .. }),
            border_top: self.border_top.clone(),
            border_bottom: self.border_bottom.clone(),
            border_left: self.border_left.clone(),
            border_right: self.border_right.clone(),
            diagonals: self.diagonals.clone(),
        }
    }

    /// The height the cell's content and vertical margins need.
    fn needed_height(&self) -> f64 {
        let margins = self.mar_top + self.mar_bottom;
        if self.no_height { margins } else { self.content_height(margins) }
    }

    /// The cell's text as the pack around a float that wraps it left it.
    fn wrapped(&self) -> Option<&WrappedCellText> {
        self.float_layout.as_ref().and_then(|fl| fl.wrapped.as_ref())
    }

    /// How far down its vertical alignment (§17.4.83) moves the cell's
    /// content in `height` px between the borders above and below it.
    fn v_offset(&self, height: f64) -> f64 {
        let spare = || (height - self.mar_top - self.mar_bottom - self.content_height(0.0)).max(0.0);
        match self.v_align {
            CellVAlign::Center => spare() / 2.0,
            CellVAlign::Bottom => spare(),
            CellVAlign::Top => 0.0,
        }
    }

    pub(crate) fn content_height(&self, v_margin_total: f64) -> f64 {
        // A cell whose float WRAPS carries a pre-computed, float-aware height
        // (so the size pass and the emit pass agree). Every other cell — float
        // free, or hosting only floats laid over its content — takes the
        // verbatim sum.
        if let Some(w) = self.wrapped() {
            return w.content_height + v_margin_total;
        }
        if let Some(text) = &self.turned {
            return text.reach + v_margin_total;
        }
        self.text_height() + v_margin_total
    }

    /// How high the cell's text is as it is laid out: from its first line down.
    pub(crate) fn text_height(&self) -> f64 {
        let mut total = 0.0_f64;
        let mut lowest = 0.0_f64;
        let mut prev_para: Option<&ParagraphLayout> = None;
        for block in &self.blocks {
            match block {
                BlockCache::Paragraph(pc) => {
                    total += paragraph_gap(prev_para, &pc.layout);
                    total += pc.layout.border_reserve_top() + pc.layout.border_reserve_bottom();
                    total += pc.text_height();
                    prev_para = Some(&pc.layout);
                }
                BlockCache::Table(tc) => {
                    if let Some(floating) = &tc.floating {
                        lowest = lowest.max(floating.stands_in_cell((0.0, 0.0)).1 + tc.height());
                        continue;
                    }
                    total += space_below(prev_para) + tc.moved.1;
                    total += tc.height();
                    prev_para = None;
                }
            }
        }
        // Word includes the LAST paragraph's after-spacing in the cell (hence
        // row) height — e.g. a cell whose only paragraph is TextBody (after=225)
        // makes the row ~15px taller. Dropping it (only summing gaps *between*
        // paragraphs) made every such row ~15px short and the whole table
        // visibly shorter than Word's.
        (total + space_below(prev_para)).max(lowest)
    }

    /// How wide it is between its side margins.
    pub(crate) fn text_width(&self) -> f64 {
        cell_text_width(self.width_px, self.mar_left, self.mar_right)
    }
}

/// A single cell line flattened for row-splitting (§17.4.6, split at line
/// granularity). `rel_top` is the line's top offset from the cell's
/// *content* top (i.e. excluding the cell's top margin and any vertical-align
/// offset); `height` is its line height. `line` is the fully-built `PagedLine`
/// whose `baseline_y` is stored *relative* to the same content top — a fragment
/// places it by adding its content-top page position. Flattening lets the
/// splitter partition a cell's lines into the lines that fit on the current
/// page and the remainder carried to a continuation fragment.
pub(crate) struct CellLineProto {
    pub(crate) rel_top: f64,
    pub(crate) height: f64,
    /// What has to fit on the page under the line: for a cell's last one, the
    /// space after its paragraph and the cell's bottom margin. Where only the
    /// line fits, Word takes it to the next page (measured).
    under: f64,
    /// What has to fit under that where the page ends there: the borders below
    /// the nested rows the line is in, less what `under` holds of them.
    closing: f64,
    /// By how much it moves down in a cell that is one higher than its text is
    /// laid out for ([`CellContent::length`]).
    follows: f64,
    pub(crate) line: PagedLine,
}

impl CellLineProto {
    fn bottom(&self) -> f64 {
        self.rel_top + self.height + self.under
    }
}

/// How far below (or above) a cut a line's bottom may lie and still count as
/// on it, px.
const CUT_EPS: f64 = 0.01;

/// How far a cell of a cut row is drawn, and so where the row's next fragment
/// goes on in it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CellAt {
    /// How many of its lines are drawn, counted from the one that ends highest.
    lines: usize,
    /// The height in its content the next fragment starts at.
    from: f64,
}

/// A cell's content, to be cut across pages (§17.4.6). Each cell of the row is
/// cut where its own lines end, and goes on at the top of the next fragment
/// (measured in Word). Within the cell there is one height it is cut at, so
/// the cells of a nested row, which stand side by side in it, are cut together.
/// Its lines are kept in the document's order, which is not that of their
/// bottoms there.
pub(crate) struct CutCell {
    content: CellContent,
    /// Each line's bottom and its place in `content.lines`, from the highest
    /// down.
    by_bottom: Vec<(f64, usize)>,
    /// For each line in `by_bottom`, the highest top of it and those after.
    tops: Vec<f64>,
    /// For each, how far down a page has to have room for it to be the last
    /// there: for its bottom and the borders that close the nested rows there.
    needs: Vec<f64>,
    at: CellAt,
    /// The box it is drawn in, where that starts in a row above.
    over: Option<MergeBox>,
}

impl CutCell {
    /// `content`, drawn as far as `at`.
    pub(crate) fn new(content: CellContent, at: CellAt) -> Self {
        let mut by_bottom: Vec<(f64, usize)> = content.lines.iter().enumerate().map(|(i, p)| (p.bottom(), i)).collect();
        by_bottom.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut tops: Vec<f64> = by_bottom.iter().map(|(_, i)| content.lines[*i].rel_top).collect();
        for i in (1..tops.len()).rev() {
            tops[i - 1] = tops[i - 1].min(tops[i]);
        }
        let mut needs: Vec<f64> = by_bottom.iter().map(|(bottom, i)| bottom + content.lines[*i].closing).collect();
        for i in 1..needs.len() {
            needs[i] = needs[i].max(needs[i - 1]);
        }
        CutCell { content, by_bottom, tops, needs, at, over: None }
    }

    pub(crate) fn at(&self) -> CellAt {
        self.at
    }

    /// The box the cell's text is drawn in, where that starts in a row above
    /// the one that is cut.
    pub(crate) fn over(&self) -> Option<MergeBox> {
        self.over
    }

    /// Where on the page its content starts, in a fragment whose content is at
    /// `content_top`.
    fn content_top(&self, content_top: f64) -> f64 {
        self.over.map_or(content_top, |b| b.content_top)
    }

    pub(crate) fn is_done(&self) -> bool {
        self.at.lines == self.by_bottom.len()
    }

    /// How many lines end at `y` or above it, at least those already drawn.
    fn ending_by(&self, y: f64) -> usize {
        self.by_bottom.partition_point(|(bottom, _)| *bottom <= y + CUT_EPS).max(self.at.lines)
    }

    /// How far down its content a page with `room` px reaches.
    fn reach(&self, room: f64) -> f64 {
        self.at.from + room - self.reopening()
    }

    /// How many lines are drawn once a page with `room` px has taken all that
    /// fit of the rest, with the borders that close the nested rows there.
    fn filling(&self, room: f64) -> usize {
        let reach = self.reach(room);
        self.needs.partition_point(|need| *need <= reach + CUT_EPS).max(self.at.lines)
    }

    /// How many are where a nested row that cannot start on the page goes on to
    /// the next one ([`TableRowCache::start_height`]).
    fn fitting(&self, room: f64) -> usize {
        let reach = self.reach(room);
        let waits = self.content.nested.iter()
            .filter(|n| self.is_to_start(n) && n.start + n.around.below > reach + CUT_EPS)
            .map(|n| n.top)
            .fold(f64::INFINITY, f64::min);
        self.filling(room).min(self.ending_by(waits))
    }

    /// How many lines are drawn once the next one is, whatever the room.
    fn one_more(&self) -> usize {
        self.by_bottom.get(self.at.lines).map_or(self.at.lines, |(bottom, _)| self.ending_by(*bottom))
    }

    /// The lines still to be drawn once `end` of them are, in the document's
    /// order.
    fn lines_to(&self, end: usize) -> impl Iterator<Item = &CellLineProto> {
        let mut picked: Vec<usize> = self.by_bottom.get(self.at.lines..end).unwrap_or_default().iter().map(|(_, i)| *i).collect();
        picked.sort_unstable();
        picked.into_iter().map(|i| &self.content.lines[i])
    }

    /// The notes that each of those refers to, of those that refer to any.
    fn refs(&self, end: usize) -> Vec<Vec<i64>> {
        refs_on(self.lines_to(end).map(|proto| &proto.line))
    }

    /// The bottom of the last line drawn.
    fn drawn_to(&self) -> f64 {
        self.at.lines.checked_sub(1).map_or(f64::NEG_INFINITY, |i| self.by_bottom[i].0)
    }

    /// Whether nothing of `nested` is drawn yet.
    fn is_to_start(&self, nested: &NestedRow) -> bool {
        nested.top + CUT_EPS >= self.drawn_to()
    }

    /// The nested rows with text left that start above `y`.
    fn nested_above(&self, y: f64) -> impl Iterator<Item = &NestedRow> {
        let drawn_to = self.drawn_to();
        self.content.nested.iter().filter(move |n| n.text_bottom > drawn_to + CUT_EPS && n.top + CUT_EPS < y)
    }

    /// The height of the borders that open a page whose text goes on in nested
    /// rows, above them all.
    fn reopening(&self) -> f64 {
        self.nested_above(f64::INFINITY).filter(|n| !self.is_to_start(n))
            .map(|n| n.around.above + n.own.above)
            .fold(0.0, f64::max)
    }

    /// The height of the borders that close the nested rows a page draws to
    /// `text_bottom` and cuts at `bottom`, below them all.
    fn closing(&self, text_bottom: f64, bottom: f64) -> f64 {
        self.nested_above(text_bottom).filter(|n| bottom + CUT_EPS < n.end)
            .map(|n| n.around.below + n.own.below)
            .fold(0.0, f64::max)
    }

    /// The part of the cell on a page with `room` px that takes its lines up to
    /// `end`.
    fn part(&self, end: usize, room: f64) -> CellPart {
        let CellAt { lines, from } = self.at;
        if end == lines {
            return CellPart { text_bottom: from, bottom: from, closing: 0.0, height: 0.0, next: self.at };
        }
        let text_bottom = self.by_bottom[end - 1].0;
        // The empty height under the text of a nested row that ends here goes
        // with it, but not past the top of a line still to come.
        let next_top = self.tops.get(end).copied().unwrap_or(f64::INFINITY);
        let ended = self.nested_above(text_bottom).filter(|n| n.text_bottom <= text_bottom + CUT_EPS)
            .map(|n| n.bottom)
            .fold(text_bottom, f64::max)
            .min(next_top);
        let fits = |bottom: f64| bottom <= self.reach(room) - self.closing(text_bottom, bottom);
        let bottom = if fits(ended) { ended } else { self.reach(room) - self.closing(text_bottom, text_bottom) }.max(text_bottom);
        let closing = self.closing(text_bottom, bottom);
        CellPart {
            text_bottom,
            bottom,
            closing,
            height: self.reopening() + (bottom - from) + closing,
            next: CellAt { lines: end, from: ended },
        }
    }

    /// Where on the page its content has its origin, in a part whose content's
    /// top is at `content_top`.
    fn origin(&self, content_top: f64) -> f64 {
        content_top + self.reopening() - self.at.from
    }

    /// Whether `part` draws a float that stands at `y` in the content: the
    /// part the cell `starts` with also takes one that reaches above the
    /// content, and the one it `ends` with one below every line, so none is
    /// dropped.
    fn holds(&self, part: &CellPart, starts: bool, ends: bool, y: f64) -> bool {
        (starts || y + CUT_EPS >= self.at.from) && (ends || y < part.next.from + CUT_EPS)
    }

    /// What `part` draws, with its content's top at `content_top` on the page and
    /// the cell's foot at `foot`, its bottom margin with it:
    /// its lines, and the rows of the tables nested in it. Each of those has a
    /// border above and below it on every page, the outer rows' outside the
    /// inner ones'. A merged cell of them is one box on each page, from the
    /// first of its rows there.
    fn drawn(&self, part: &CellPart, content_top: f64, foot: f64) -> (Vec<PagedLine>, Vec<PagedTableRow>) {
        let reopening = self.reopening();
        let longer = self.content.longer_by(foot - content_top);
        let on_page = |y: f64| content_top + reopening + (y - self.at.from);
        let mut boxes: Vec<(f64, f64)> = Vec::new();
        let nested = if part.next.lines == self.at.lines { Vec::new() } else {
            self.nested_above(part.text_bottom).map(|n| {
                // The middles of the borders that open and close it on the page,
                // where it is cut.
                let opens = self.at.from - reopening + n.around.above + n.own.above / 2.0;
                let closes = part.bottom + part.closing - n.around.below - n.own.below / 2.0;
                let (top, bottom) = (n.row.y_top.max(opens), (n.row.y_top + n.row.height_px).min(closes));
                let mut row = PagedTableRow::new(n.row.cells.clone(), on_page(top) + n.follows * longer, bottom - top);
                for m in &n.merged {
                    let cell = &mut row.cells[m.cell];
                    cell.v_merged_away = boxes.contains(&(cell.x, m.top));
                    cell.height_px = m.bottom.min(closes) - top;
                    boxes.push((cell.x, m.top));
                }
                row
            }).collect()
        };
        let lines = self.lines_to(part.next.lines).map(|proto| {
            let mut line = proto.line.clone();
            line.baseline_y = on_page(line.baseline_y) + proto.follows * longer;
            line
        }).collect();
        (lines, nested)
    }
}

/// What one fragment of a cut row takes of one cell, in heights of the cell's
/// content.
struct CellPart {
    /// Where its text ends, with what has to fit under that.
    text_bottom: f64,
    /// Where what it draws ends, but for the borders that close nested rows it
    /// cuts.
    bottom: f64,
    /// The height of those borders.
    closing: f64,
    /// Its height on the page, with the borders that open and close the nested
    /// rows it cuts.
    height: f64,
    /// Where the next fragment goes on.
    next: CellAt,
}

/// One fragment of a row cut across pages. Like a whole row, each has the row's
/// borders above and below it, and the room for them (measured in Word).
///
/// A nested row is cut where a row of a body table is, and moves to the next
/// page where that one does; a nested table's header rows (§17.4.49) are not
/// drawn again there (both measured in Word).
///
/// Declared, not measured: the part of a nested row on the next page does not
/// have the row's minimum height again, as that of a body table's row does, and
/// its cells keep the vertical alignment (§17.4.83) they have in the whole row,
/// where those of the row around it start at the top.
pub(crate) struct RowCut {
    parts: Vec<CellPart>,
    /// Where on the page the fragment's content starts.
    content_top: f64,
    /// Whether the row starts here.
    first: bool,
    /// Whether no line is left for another fragment.
    pub(crate) last: bool,
    /// How tall the tallest of its parts is.
    pub(crate) height: f64,
}

impl RowCut {
    /// Whether a line of `cells` has room in `room` px from `content_top` down.
    pub(crate) fn has_room(cells: &[CutCell], content_top: f64, room: f64) -> bool {
        cells.iter().any(|c| c.fitting(content_top - c.content_top(content_top) + room) > c.at.lines)
    }

    /// The next fragment of the row of `cells`, the `first` or a later one, on
    /// a page with `room` px for their content from `content_top` down.
    pub(crate) fn new(cells: &[CutCell], first: bool, content_top: f64, room: f64) -> Self {
        // A merged cell has the room beside the rows above too.
        let above = |c: &CutCell| content_top - c.content_top(content_top);
        // Every fragment draws something. Where nothing is let start here, a
        // nested row fits on no page and is cut after all; where no line fits
        // either, as one taller than a page, the next is drawn all the same.
        let ways: [&dyn Fn(&CutCell) -> usize; 3] = [&|c| c.fitting(above(c) + room), &|c| c.filling(above(c) + room), &CutCell::one_more];
        let ends = ways.iter()
            .map(|ends| cells.iter().map(ends).collect::<Vec<usize>>())
            .find(|ends| cells.iter().zip(ends).any(|(c, end)| *end > c.at.lines))
            .unwrap_or_else(|| cells.iter().map(|c| c.at.lines).collect());
        let parts: Vec<CellPart> = cells.iter().zip(&ends).map(|(c, end)| c.part(*end, above(c) + room)).collect();
        RowCut {
            content_top,
            first,
            last: cells.iter().zip(&ends).all(|(c, end)| *end == c.by_bottom.len()),
            height: cells.iter().zip(&parts).map(|(c, part)| part.height - above(c)).fold(0.0, f64::max),
            parts,
        }
    }

    /// The next fragment of the row of `cells`, as [`new`](Self::new) with `room`
    /// px, but that ends above a line whose notes have no room: `has_room` says
    /// whether they do, given a fragment's height and what it refers to. Where they
    /// have none under the shortest fragment either, it is that one.
    pub(crate) fn above_notes(
        cells: &[CutCell], first: bool, content_top: f64, room: f64, has_room: impl Fn(f64, &[Vec<i64>]) -> bool,
    ) -> Self {
        let mut cut = Self::new(cells, first, content_top, room);
        while !has_room(cut.height, &cut.refs(cells)) {
            let lowest = cut.lowest(cells);
            let less = Self::new(cells, first, content_top, (lowest - 2.0 * CUT_EPS).max(0.0));
            // With no room for any line it has one of every cell, so it may reach
            // further down.
            if less.lowest(cells) >= lowest {
                break;
            }
            cut = less;
        }
        cut
    }

    /// The notes that each line of the fragment refers to, of those that refer to
    /// any.
    pub(crate) fn refs(&self, cells: &[CutCell]) -> Vec<Vec<i64>> {
        cells.iter().zip(&self.parts).flat_map(|(c, part)| c.refs(part.next.lines)).collect()
    }

    /// The least room in which the fragment has its lowest line.
    fn lowest(&self, cells: &[CutCell]) -> f64 {
        cells.iter().zip(&self.parts).filter(|(c, part)| part.next.lines > c.at.lines).map(|(c, part)| {
            let above = self.content_top - c.content_top(self.content_top);
            c.needs[part.next.lines - 1] - c.at.from + c.reopening() - above
        }).fold(0.0, f64::max)
    }

    /// Whether the fragment draws a float that stands at `y` in the content of
    /// cell `i`, one of `cells`.
    pub(crate) fn holds(&self, cells: &[CutCell], i: usize, y: f64) -> bool {
        cells[i].holds(&self.parts[i], self.first && cells[i].at.from == 0.0, self.last, y)
    }

    /// How far down the page cell `i` of `cells` starts over its content's top.
    pub(crate) fn origin(&self, cells: &[CutCell], i: usize) -> f64 {
        cells[i].origin(cells[i].content_top(self.content_top))
    }

    /// Cell `i` of `cells`, which stands in `cell`, as it is drawn in the
    /// fragment with its left edge at `x`, where that ends at `bottom`.
    pub(crate) fn cell(&self, cells: &[CutCell], i: usize, cell: &TableCellCache, x: f64, bottom: f64) -> PagedTableCell {
        let (lines, nested) = cells[i].drawn(&self.parts[i], cells[i].content_top(self.content_top), bottom);
        let mut paged = cell.paged(x, lines, nested);
        paged.v_merged_away = cells[i].over.is_some();
        paged
    }

    /// Mark what the fragment draws of `cells` as drawn.
    pub(crate) fn advance(self, cells: &mut [CutCell]) {
        for (cell, part) in cells.iter_mut().zip(self.parts) {
            cell.at = part.next;
            cell.over = None;
        }
    }
}

/// Where a merged cell's box starts on the page its rows are being placed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MergeBox {
    /// The row of its host that holds it, and the cell of that row.
    pub(crate) at: (usize, usize),
    pub(crate) x: f64,
    /// Where it starts as it is drawn ([`TableCache::paged_row`]), and where it
    /// does under the border above it.
    pub(crate) top: f64,
    inner_top: f64,
    content_top: f64,
}

/// A vertical merge (§17.4.84) some of whose rows are placed.
#[derive(Clone, Debug, PartialEq)]
struct OpenMerge {
    /// The row and the cell that start it.
    first: (usize, usize),
    /// How far its text is drawn on the pages before.
    at: CellAt,
    /// Its box on this page or in this column, once one of its rows is there.
    here: Option<MergeBox>,
}

/// The vertical merges the rows of a table placed so far run on in.
///
/// A merged cell is one box on each page, from the first of its rows there to
/// the last, and its text goes on from one page's box to the next. How tall its
/// last row is, and which lines a page takes, depends on where the rows break,
/// so it is settled as they are placed: the row takes its box's place on the
/// page ([`Self::place`]), and what the box draws is put there once its bottom
/// is known ([`Self::end`], [`Self::break_at`]).
///
/// Declared, not measured: a merged cell whose text all stands on one page is
/// aligned (§17.4.83) in its box there, and one whose text is cut starts at the
/// top of each; no rule is drawn where a page cuts the box between two rows;
/// and a cell whose text wraps round a float is not cut, so all of it stands in
/// the box it starts in. The rows of a nested table are not made taller for a
/// merged line that moves to the next page.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OpenMerges(Vec<OpenMerge>);

impl OpenMerges {
    /// How tall row `row_idx` is with its top at `y`, the border above it
    /// included: as its own cells need, or as what is left of the text of a
    /// merge that ends there does, past the room it has beside the rows above.
    /// So the last row of a merge makes up for all its text still lacks, where
    /// an earlier merge has made it no taller; one of exact height does not
    /// (measured in Word).
    pub(crate) fn height(&self, table: &TableCache, row_idx: usize, y: f64) -> f64 {
        let row = &table.rows[row_idx];
        if row.exact {
            return row.own_height_px;
        }
        self.0.iter()
            .filter_map(|m| {
                let cell = &table.rows[m.first.0].cells[m.first.1];
                if cell.merge != (CellMerge::From { last: row_idx }) { return None; }
                let drawn = if m.at == CellAt::default() { 0.0 } else { cell.mar_top + m.at.from };
                Some(cell.needed_height() - drawn - m.here.map_or(-table.border_above(row_idx), |b| y - b.inner_top))
            })
            .fold(row.own_height_px, |height, need| if need > height + CUT_EPS { need } else { height })
    }

    /// Row `at.0` of `table` is drawn with its top at `top`, as row `host_row`
    /// of its host: give `paged`, its cell `at.1`, which is in a merge, its part
    /// in that. The first on the page holds the merge's box.
    pub(crate) fn place(&mut self, table: &TableCache, at: (usize, usize), host_row: usize, top: f64, paged: &mut PagedTableCell) {
        let first = match table.rows[at.0].cells[at.1].merge {
            CellMerge::None => return,
            CellMerge::From { .. } => at,
            CellMerge::Into { row, cell } => (row, cell),
        };
        let i = self.0.iter().position(|m| m.first == first).unwrap_or_else(|| {
            self.0.push(OpenMerge { first, at: CellAt::default(), here: None });
            self.0.len() - 1
        });
        let merge = &mut self.0[i];
        paged.v_merged_away = merge.here.is_some();
        merge.here.get_or_insert_with(|| {
            let inset = if merge.at == CellAt::default() { table.rows[first.0].cells[first.1].mar_top } else { 0.0 };
            let above = table.border_above(at.0);
            MergeBox { at: (host_row, at.1), x: paged.x, top: top + above / 2.0, inner_top: top + above, content_top: top + above + inset }
        });
    }

    /// The boxes of the merges that end in row `row_idx`, whose bottom is at
    /// `bottom`, with the rest of their text.
    #[must_use]
    pub(crate) fn end<'t>(&mut self, table: &'t TableCache, row_idx: usize, bottom: f64) -> Vec<MergedBox<'t>> {
        let ends = |m: &OpenMerge| table.rows[m.first.0].cells[m.first.1].merge == CellMerge::From { last: row_idx };
        let boxes = self.0.iter_mut().filter(|m| ends(m)).filter_map(|m| m.draw(table, row_idx, bottom, true)).collect();
        self.0.retain(|m| !ends(m));
        boxes
    }

    /// The boxes of all of them on a page or in a column whose last row is
    /// `row_idx` and ends at `bottom`, each with the lines that fit in it. The
    /// rest goes on with the rows on the next.
    #[must_use]
    pub(crate) fn break_at<'t>(&mut self, table: &'t TableCache, row_idx: usize, bottom: f64) -> Vec<MergedBox<'t>> {
        self.0.iter_mut().filter_map(|m| m.draw(table, row_idx, bottom, false)).collect()
    }

    /// The text that a cut of row `row_idx` cuts in its cell `cell`, whose left
    /// edge is at `x`: drawn as far as `at`, or where the row starts here, as
    /// far as the pages before did. That of a merge that ends in the row is cut
    /// with it and is open no more; one that runs on is not cut with the row.
    pub(crate) fn cut_cell(&mut self, table: &TableCache, (row_idx, cell): (usize, usize), x: f64, at: Option<CellAt>) -> CutCell {
        let here = &table.rows[row_idx].cells[cell];
        let Some(text) = table.text_ending_in(row_idx, here) else {
            return CutCell::new(CellContent::default(), CellAt::default());
        };
        let open = match here.merge {
            CellMerge::Into { row, cell } => self.0.iter().position(|m| m.first == (row, cell)).map(|i| self.0.remove(i)),
            _ => None,
        };
        let over = open.as_ref().and_then(|m| m.here);
        let at = at.or(open.map(|m| m.at)).unwrap_or_default();
        CutCell { over, ..CutCell::new(flatten_cell(text, over.map_or(x, |b| b.x)), at) }
    }

    /// The notes that each line of the text ending in row `row_idx` refers to, of
    /// those that refer to any, where no page before has drawn it; or, to
    /// `start` the row on a page, that of the lines which have to fit there (as
    /// [`TableCache::start_height`] has it).
    pub(crate) fn refs_in_row(&self, table: &TableCache, row_idx: usize, start: bool) -> Vec<Vec<i64>> {
        let row = &table.rows[row_idx];
        let cells = row.cells.iter().filter(|c| !start || c.merge == CellMerge::None);
        cells.filter_map(|here| {
            let text = flatten_cell(table.text_ending_in(row_idx, here)?, 0.0);
            let open = self.0.iter().find(|m| here.merge == CellMerge::Into { row: m.first.0, cell: m.first.1 });
            let cut = CutCell::new(text, open.map(|m| m.at).unwrap_or_default());
            Some(cut.refs(if start && !row.cant_split { cut.one_more() } else { cut.by_bottom.len() }))
        }).flatten().collect()
    }

    /// Whether a page break can cut row `row_idx`. That needs two lines, to
    /// leave a remainder (a row with one is pushed whole), and no cell whose
    /// float WRAPS: its lines are re-packed, and a cut cannot part them (that
    /// much is still a known limitation). A float that only sits over the
    /// cell's content leaves the lines alone, so such a row is cut as any
    /// other, and takes the float with it.
    pub(crate) fn can_cut(&self, table: &TableCache, row_idx: usize) -> bool {
        let row = &table.rows[row_idx];
        let texts = || row.cells.iter().filter_map(|c| table.text_ending_in(row_idx, c));
        let drawn: usize = self.0.iter()
            .filter(|m| table.rows[m.first.0].cells[m.first.1].merge == CellMerge::From { last: row_idx })
            .map(|m| m.at.lines)
            .sum();
        texts().all(|c| c.wrapped().is_none())
            && texts().map(|c| flatten_cell(c, 0.0).lines.len()).sum::<usize>() >= 2 + drawn
    }
}

impl OpenMerge {
    /// What its box on this page draws, which ends with row `row_idx` at
    /// `bottom`: the rest of its text where the merge `ends` there, else the
    /// lines that fit. None where no row of it stands on the page.
    fn draw<'t>(&mut self, table: &'t TableCache, row_idx: usize, bottom: f64, ends: bool) -> Option<MergedBox<'t>> {
        let cell = &table.rows[self.first.0].cells[self.first.1];
        let here = self.here.take()?;
        let height_px = table.box_bottom(row_idx, bottom) - here.top;
        let inner_height = bottom - here.inner_top;
        let starts = self.at == CellAt::default();
        let mut merged = MergedBox { at: here.at, lines: Vec::new(), nested: Vec::new(), height_px, floats: Vec::new() };
        let draws = cell.float_layout.iter().flat_map(|fl| &fl.draws);
        if cell.wrapped().is_some() {
            if starts {
                let content_top = here.content_top + cell.v_offset(inner_height);
                let placed = cell.placed(here.x, content_top, inner_height);
                (merged.lines, merged.nested) = (placed.lines, placed.nested);
                merged.floats = draws.map(|d| (here.x, content_top, d)).collect();
                self.at = CellAt { lines: merged.lines.len(), from: cell.needed_height() - cell.mar_top };
            }
            return Some(merged);
        }
        let cut = CutCell::new(flatten_cell(cell, here.x), self.at);
        let room = bottom - here.content_top;
        let end = if ends { cut.by_bottom.len() } else { cut.fitting(room) };
        let part = cut.part(end, room);
        let ends = ends || end == cut.by_bottom.len();
        let content_top = here.content_top + if starts && ends { cell.v_offset(inner_height) } else { 0.0 };
        (merged.lines, merged.nested) = cut.drawn(&part, content_top, bottom);
        if ends || end > self.at.lines {
            merged.floats = draws
                .filter(|d| cut.holds(&part, starts, ends, d.origin().1))
                .map(|d| (here.x, cut.origin(content_top), d))
                .collect();
        }
        self.at = part.next;
        Some(merged)
    }
}

/// What a merged cell draws on one page, for the cell of that page's rows that
/// holds its box.
pub(crate) struct MergedBox<'t> {
    /// The row of the host, and the cell of that row.
    pub(crate) at: (usize, usize),
    pub(crate) lines: Vec<PagedLine>,
    pub(crate) nested: Vec<PagedTableRow>,
    pub(crate) height_px: f64,
    /// The floats it draws, each with where the cell's own origin is.
    pub(crate) floats: Vec<(f64, f64, &'t PlacedDrawing)>,
}

impl MergedBox<'_> {
    /// Give `cell` the box, and its floats to `images` and `text_boxes`.
    pub(crate) fn put(
        self,
        cell: &mut PagedTableCell,
        images: &mut Vec<crate::wml::page::AnchoredImageLayout>,
        text_boxes: &mut Vec<crate::wml::page::PositionedTextBox>,
    ) {
        for (x, y, d) in self.floats {
            let (dx, dy) = d.origin();
            d.emit_at(x + dx, y + dy, images, text_boxes);
        }
        (cell.lines, cell.nested, cell.height_px) = (self.lines, self.nested, self.height_px);
    }

    /// [`Self::put`] for a host that is `rows`, and draws no float without
    /// `floats`.
    pub(crate) fn put_in(self, rows: &mut [PagedTableRow], floats: Option<&mut StoryFloats>) {
        let cell = &mut rows[self.at.0].cells[self.at.1];
        let mut none = StoryFloats::default();
        let floats = floats.unwrap_or(&mut none);
        self.put(cell, &mut floats.images, &mut floats.text_boxes);
    }
}

/// A cell's content flattened: its lines, with those of the tables nested in
/// it, and the rows of those tables. Both are relative to the cell's content
/// top, and both hold the document's order, so a row comes before the rows
/// nested in its cells.
#[derive(Default)]
pub(crate) struct CellContent {
    pub(crate) lines: Vec<CellLineProto>,
    pub(crate) nested: Vec<NestedRow>,
    /// How far down the content has to fit on a page for the cell to start
    /// there: the bottom of its first line, or as far as a table it opens with
    /// needs for its first row ([`TableRowCache::start_height`]). 0 in a cell
    /// with neither.
    start: f64,
    /// How high the cell is that a text on its side is laid out for, from the
    /// content's top to the cell's foot (`wml::turned`); `None` for any other.
    length: Option<f64>,
}

impl CellContent {
    /// How much higher than that a cell is with `height` px from its content's top
    /// down.
    fn longer_by(&self, height: f64) -> f64 {
        self.length.map_or(0.0, |length| height - length)
    }
}

/// A row of a table nested in a cell, as [`PagedTableCell::nested`] draws it.
pub(crate) struct NestedRow {
    row: PagedTableRow,
    /// Where it starts, with the border above it.
    top: f64,
    /// Where what follows it starts: the border below it, or what stands under
    /// that where it is its table's last row.
    bottom: f64,
    /// Where the border below it ends.
    end: f64,
    /// Its borders, and those of the rows it is nested in, summed.
    own: Borders,
    around: Borders,
    /// The bottom of the lowest line in the row's cells, or of the row where
    /// it ends above that line or has none.
    text_bottom: f64,
    /// How far down a page has to have room for the row to start on it
    /// ([`TableRowCache::start_height`]), with the border below it.
    start: f64,
    /// The row's cells that are in a vertical merge.
    merged: Vec<NestedMerge>,
    /// As that of a line ([`CellLineProto::follows`]).
    follows: f64,
}

/// The heights of the borders above and below rows, px.
#[derive(Clone, Copy, Default)]
struct Borders {
    above: f64,
    below: f64,
}

/// The box of a merged cell of a nested table, whose rows hold it at `cell`.
struct NestedMerge {
    cell: usize,
    top: f64,
    bottom: f64,
}

/// Flatten a table cell's blocks into content-relative line protos (paragraphs
/// with before/after gaps + nested tables), recording each line's offset from
/// the cell content top instead of an absolute baseline. `cell_x` is the cell's
/// left edge on the page (constant across a split, since fragments stay in the
/// same column). The whole-row emit and the split path both lay a cell's text
/// out from here, so a row reads the same whole as it does in fragments; only a
/// cell whose float WRAPS leaves this walk, for the pack that float needs.
pub(crate) fn flatten_cell(cell: &TableCellCache, cell_x: f64) -> CellContent {
    let mut content = CellContent::default();
    content.start = push_cell(cell, cell_x, 0.0, &mut content);
    content.length = cell.turned.as_ref().map(|text| text.length + cell.mar_bottom);
    content
}

/// [`flatten_cell`] for a cell whose content starts at `top`: the cell itself
/// at 0, or a cell nested in it at its place there. Returns how far down that
/// content has to fit for the cell to start on a page ([`CellContent::start`]).
fn push_cell(cell: &TableCellCache, cell_x: f64, top: f64, content: &mut CellContent) -> f64 {
    if let Some(text) = &cell.turned {
        return push_turned(cell, text, cell_x, top, content);
    }
    let frame = TextFrame {
        left: cell_x + cell.mar_left,
        outer_right: cell_x + cell.width_px,
        mar_right: cell.mar_right,
        width: cell.text_width(),
        mar_bottom: cell.mar_bottom,
    };
    let first_line = content.lines.len();
    let start = push_blocks(&cell.blocks, cell.flow, &frame, top, content);
    if cell.flow.turn.turns_letters_back {
        content.lines[first_line..].iter_mut().for_each(|proto| proto.line.turn.turns_letters_back = true);
    }
    start
}

/// Where [`push_blocks`] sets a text: between `left` and `mar_right` px left of
/// `outer_right`, which is `width` px, with `mar_bottom` px under it.
struct TextFrame {
    left: f64,
    outer_right: f64,
    mar_right: f64,
    width: f64,
    mar_bottom: f64,
}

/// [`push_cell`] for a cell whose `text` lies on its side (`wml::turned`): laid
/// out in a frame of its own, and each line and row of that then put in the cell.
/// To a page all of it is one piece, as high as it is long.
fn push_turned(cell: &TableCellCache, text: &TurnedText, cell_x: f64, top: f64, content: &mut CellContent) -> f64 {
    let stand = Stand { flow: cell.flow, area: (cell_x + cell.mar_left, top, cell.text_width(), text.length) };
    let frame = TextFrame { left: 0.0, outer_right: text.length, mar_right: 0.0, width: text.length, mar_bottom: 0.0 };
    let spare = (cell.text_width() - cell.text_height()).max(0.0);
    let down = match text.align {
        CellVAlign::Top => 0.0,
        CellVAlign::Center => spare / 2.0,
        CellVAlign::Bottom => spare,
    };
    let mut own = CellContent::default();
    push_blocks(&cell.blocks, cell.flow, &frame, down, &mut own);
    let (bottom, foot) = (top + text.reach, top + text.reach + cell.mar_bottom);
    for mut proto in own.lines {
        stand.line(&mut proto.line);
        proto.line.turn.turns_letters_back |= cell.flow.turn.turns_letters_back;
        content.lines.push(CellLineProto { rel_top: top, height: text.reach, under: cell.mar_bottom, closing: 0.0, ..proto });
    }
    for nested in own.nested {
        content.nested.extend(stand.cells(&nested.row).map(|row| NestedRow {
            row, top, bottom, end: bottom, own: Borders::default(), around: Borders::default(),
            text_bottom: foot, start: foot, merged: Vec::new(), follows: nested.follows,
        }));
    }
    foot
}

/// Flatten `blocks`, the text of a cell that stands by `flow`, from `top` down.
fn push_blocks(blocks: &[BlockCache], flow: TextFlow, frame: &TextFrame, top: f64, content: &mut CellContent) -> f64 {
    let first_line = content.lines.len();
    // The nested row the cell opens with, where no text is above it.
    let mut opening_row = None;
    let mut cur = top;
    // Where the lowest table ends that floats in it.
    let mut lowest = top;
    let mut prev_para: Option<&ParagraphLayout> = None;
    for block in blocks {
        match block {
            BlockCache::Paragraph(pc) => {
                cur += paragraph_gap(prev_para, &pc.layout);
                cur += pc.layout.border_reserve_top();
                let n = pc.lines.len();
                let (box_left, box_right) = (frame.left, frame.outer_right - frame.mar_right);
                let follows = flow.follows(Some(pc.layout.alignment));
                for (li, line) in pc.lines.iter().enumerate() {
                    cur += pc.room_above(li);
                    let lh = pc.height(li..li + 1).advance;
                    let ascent = pc.layout.ascent(line.max_ascent, line.max_descent, line.drawing_extra);
                    content.lines.push(CellLineProto {
                        rel_top: cur,
                        height: lh,
                        under: 0.0,
                        closing: 0.0,
                        follows,
                        line: PagedLine {
                            segments: pc.placed_line(
                                li,
                                frame.outer_right,
                                frame.left,
                                frame.mar_right,
                            ),
                            para: pc.para_id.unwrap_or(PARA_SENTINEL),
                            baseline_y: cur + ascent,
                            ascent,
                            line_height: lh,
                            bar_tabs: pc.tab_stops.bar_xs(
                                frame.left + pc.layout.indent_left_px,
                                frame.outer_right - frame.mar_right - pc.layout.indent_right_px,
                                pc.layout.base_rtl),
                            ..Default::default()
                        }.decorated(&pc.layout, li, n, box_left, box_right),
                    });
                    cur += lh;
                }
                cur += pc.layout.border_reserve_bottom();
                prev_para = Some(&pc.layout);
            }
            BlockCache::Table(nested) => {
                let (left, room) = (frame.left, frame.width);
                let (lines, rows) = (content.lines.len(), content.nested.len());
                if content.lines.len() == first_line && !nested.rows.is_empty() {
                    opening_row.get_or_insert(content.nested.len());
                }
                if let Some(floating) = &nested.floating {
                    let (x, y) = floating.stands_in_cell((left, top));
                    lowest = lowest.max(push_nested_table(nested, x, room, y, content));
                    continue;
                }
                cur += space_below(prev_para) + nested.moved.1;
                prev_para = None;
                cur = push_nested_table(nested, left + nested.moved.0, room, cur, content);
                let follows = flow.follows(None);
                content.lines[lines..].iter_mut().for_each(|line| line.follows = follows);
                content.nested[rows..].iter_mut().for_each(|row| row.follows = follows);
            }
        }
    }
    let end = (cur + space_below(prev_para)).max(lowest) + frame.mar_bottom;
    if let Some(last) = content.lines[first_line..].iter_mut().max_by(|a, b| a.bottom().total_cmp(&b.bottom())) {
        let under = (end - last.bottom()).max(0.0);
        last.under += under;
        last.closing = (last.closing - under).max(0.0);
    }
    let first_bottom = content.lines.get(first_line).map_or(top, |l| l.bottom() + l.closing);
    opening_row.map_or(first_bottom, |row| first_bottom.max(content.nested[row].start))
}

/// Place a table nested in a cell, whose text starts at `left`, is `room` wide
/// and has reached `top`, and return the cursor just below it.
///
/// The one place that knows where a nested table's content sits inside a cell:
/// the float-blind cell walk ([`flatten_cell`]) and the in-cell float
/// wrap ([`build_cell_float_layout`]) both come here, so a cell keeps the same
/// nested table whether or not it also hosts a float. Its rows and cells stand
/// as [`TableCache::place_row`] stands those of a band's table, so a table
/// reads the same in a cell, at any depth, as outside one.
///
/// Declared: a float anchored one level deeper — in a cell of the nested
/// table — is neither drawn nor wrapped (its height is already in the row's,
/// so the row is the right size but the float is missing).
fn push_nested_table(
    nested: &TableCache,
    left: f64,
    room: f64,
    top: f64,
    content: &mut CellContent,
) -> f64 {
    let mut cur = top;
    let mut tops: Vec<f64> = Vec::with_capacity(nested.rows.len());
    // The lines of each merged cell, and the last of its rows.
    let mut merged_lines: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    for (r, row) in nested.rows.iter().enumerate() {
        let row_x = left + nested.row_offset(row, room);
        let (at, row_top) = (content.nested.len(), cur);
        let own = Borders { above: nested.border_above(r), below: nested.border_below(r) };
        tops.push(row_top);
        cur += row.height_px;
        let merged: Vec<NestedMerge> = row.cells.iter().enumerate().filter_map(|(cell, c)| {
            let (first, last) = match c.merge {
                CellMerge::None => return None,
                CellMerge::From { last } => (r, last),
                CellMerge::Into { row, cell } => match nested.rows[row].cells[cell].merge {
                    CellMerge::From { last } => (row, last),
                    _ => return None,
                },
            };
            let bottom = tops[first] + nested.border_above(first) + nested.merged_height(first, last);
            Some(NestedMerge { cell, top: tops[first], bottom: nested.box_bottom(last, bottom) })
        }).collect();
        let cells = row.cells.iter().map(|cell| cell.paged(row_x + cell.x_px, Vec::new(), Vec::new())).collect();
        let mut paged = nested.paged_row(r, cells, row_top, row.height_px);
        for m in &merged {
            paged.cells[m.cell].height_px = m.bottom - paged.y_top;
        }
        let end = cur + own.below;
        let bottom = if r + 1 == nested.rows.len() { end } else { cur };
        content.nested.push(NestedRow {
            row: paged, top: row_top, bottom, end, own, around: Borders::default(),
            text_bottom: cur, start: row_top + own.below, merged, follows: 0.0,
        });

        let (mut starts, mut text_bottom) = (Vec::new(), None);
        let first_of_row = content.lines.len();
        for cell in &row.cells {
            let first_line = content.lines.len();
            let height = match cell.merge {
                CellMerge::From { last } => nested.merged_height(r, last),
                _ => row.height_px - own.above,
            };
            let start = push_cell(cell, row_x + cell.x_px, row_top + own.above + cell.mar_top + cell.v_offset(height), content) - row_top;
            match cell.merge {
                CellMerge::None => {
                    starts.push(start);
                    text_bottom = content.lines[first_line..].iter().map(|l| l.bottom().min(cur)).chain(text_bottom).reduce(f64::max);
                }
                CellMerge::From { last } => merged_lines.push((last, first_line..content.lines.len())),
                CellMerge::Into { .. } => {}
            }
        }
        content.nested[at].start += row.start_height(own.above, starts.into_iter());
        for line in &mut content.lines[first_of_row..] {
            line.closing += own.below;
        }
        for inner in &mut content.nested[at + 1..] {
            inner.around.above += own.above;
            inner.around.below += own.below;
        }
        // Of a merged cell's lines, those that end beside the row count too.
        let beside = merged_lines.iter().filter(|(last, _)| *last >= r).flat_map(|(_, lines)| &content.lines[lines.clone()])
            .map(CellLineProto::bottom)
            .filter(|bottom| *bottom > row_top + CUT_EPS && *bottom <= cur + CUT_EPS);
        if let Some(text_bottom) = beside.chain(text_bottom).reduce(f64::max) {
            content.nested[at].text_bottom = text_bottom;
        }
    }
    cur + nested.closing_border()
}

/// A table cell's drawable edge (§17.4): the shared [`Edge`] (colour + pixel
/// width; `dash` unused by WML — cell borders stroke solid).
pub(crate) use crate::engine::border::Edge as CellBorderEdge;

/// Nested-table fix — the capture location for a cell paragraph. Nested
/// tables route to BODY fallback (their inner row/cell coordinates cannot be
/// keyed against the OUTER grid without silently mis-routing/dropping text);
/// top-level cells keep their in-grid `TableCell` location.
fn cell_para_location(
    nested: bool,
    sec: usize,
    block: usize,
    row: usize,
    cell: usize,
) -> crate::wml::select::ParaLocation {
    use crate::wml::select::ParaLocation;
    if nested {
        ParaLocation::Body { sec, block }
    } else {
        ParaLocation::TableCell { sec, block, row, cell }
    }
}

/// Capture a top-level table's STRUCTURE (spans /
/// borders / fill / v-merge) from its `TableCache` into the flavor-neutral
/// `TableMeta` side table. Pure read; `extract_range_impl` populates cell content
/// separately from `ParaMeta`. A merged cell has the bottom border of the last
/// of its rows. Cells are kept in cache `cell_idx` order so
/// `ParaLocation::TableCell.cell` routes straight in.
fn build_table_meta(cache: &TableCache) -> crate::wml::select::TableMeta {
    use crate::engine::fragment::FragBorder;
    use crate::wml::select::{CellMeta, CellMetaRow, TableMeta};
    // Parasma tracks solid-only cell borders (color + width); style is "single".
    let edge = |e: &Option<CellBorderEdge>| -> Option<FragBorder> {
        e.as_ref().map(|b| FragBorder {
            style: "single".to_string(),
            color: b.color.clone(),
            width_px: b.width_px,
        })
    };
    let rows = cache.rows.iter().enumerate().map(|(r, row)| {
        let cells = row.cells.iter().enumerate().map(|(i, c)| {
            let (last, end) = match c.merge {
                CellMerge::From { last } => (last, cache.rows[last].cells.iter()
                    .find(|below| below.merge == CellMerge::Into { row: r, cell: i })),
                _ => (r, None),
            };
            let bottom = end.map_or(&c.border_bottom, |below| &below.border_bottom);
            let v_merged_away = matches!(c.merge, CellMerge::Into { .. });
            CellMeta {
                rowspan: (last - r + 1) as u32,
                colspan: c.col_span as u32,
                fill: c.fill_color.clone().filter(|_| !v_merged_away),
                borders: [edge(&c.border_top), edge(&c.border_right), edge(bottom), edge(&c.border_left)],
                v_merged_away,
            }
        }).collect();
        CellMetaRow { cells }
    }).collect();
    TableMeta { rows }
}

/// The stories of the text boxes floating in a cell, in document order. Each
/// is laid out at its box's own size, so the cell's width does not enter.
#[allow(clippy::too_many_arguments)]
fn floating_box_stories(
    blocks: &[BlockCache],
    font_cache: &FontCache,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<Vec<PlacedStory>, JsValue> {
    let paragraphs = blocks.iter().filter_map(|block| match block {
        BlockCache::Paragraph(pc) => Some(pc),
        BlockCache::Table(_) => None,
    });
    paragraphs.flat_map(|pc| &pc.anchored_text_boxes)
        .map(|tb| layout_text_box(
            tb.raw.as_ref(), tb.anchor.width_px, tb.anchor.height_px, &tb.frame, font_cache, style_ctx, default_ppr,
            default_tab_stop_px, theme_fonts, numbering_levels,
        ))
        .collect()
}

/// Whether a paragraph of a cell's `blocks` anchors a drawing that text wraps
/// around.
fn wraps_around_a_drawing(blocks: &[BlockCache]) -> bool {
    blocks.iter().any(|block| match block {
        BlockCache::Paragraph(pc) => pc.anchors().any(Anchor::wraps),
        BlockCache::Table(_) => false,
    })
}

/// Resolve a cell's WRAPPING anchored floats and re-pack its paragraph text
/// around them, all in CELL-LOCAL coordinates (origin = cell content top-left;
/// the in-cell float-wrap path). Returns `None` (the zero-cost fast path) unless
/// the cell hosts ≥1 anchored object. A nested table in the cell is kept: it is
/// placed at its own height by [`push_nested_table`], the same walk the
/// float-blind path uses, and is not re-flowed around the float — only text
/// wraps (§20.4.2.17). An anchor that does not wrap text (`wrapNone`, in front
/// of or behind the text) is drawn at its position but excludes no text and does
/// not grow the cell, as Word lays it over the content — measured 2026-11-27: a
/// 400 pt `wrapNone` shape in a cell of one short line left the row one line
/// tall, where the same shape wrapping grew the row to contain
/// it. Mirrors the body float seam — Anchor::resolve_held →
/// build_active_float → clear_below_floats → pack_lines_around_floats — walked
/// in document order, which resolves the cell-internal anchor/text circularity
/// the same single-pass way the body does.
///
/// **`wp:anchor/@layoutInCell` (§20.4.2.3) is deliberately not read.** The
/// clause says that with a value of `false` "the object shall be positioned as
/// specified, but the table shall be resized and/or relocated within the
/// document as needed to accommodate the object … all positioning shall be
/// relative to the line on which the table appears and not the cell in which
/// the anchor is present". DEVIATION, declared: Word 16.109 does none of that.
/// Measured 2026-11-27 with the ruler-shape probes described on
/// [`FrameCtx::h_span`], `layoutInCell="0"` and `layoutInCell="1"` were
/// indistinguishable on every axis tried — the same position base (the cell) on
/// both axes, the same wrap of the cell's own text, and the same growth of the
/// cell to contain a wrapping float, including for a float placed far outside
/// the cell under the clause's reading. `w:compat/w:compatSetting`
/// `compatibilityMode` 14 and 15 agreed throughout. Parasma follows Word, so
/// the attribute selects nothing and parsing it would be dead weight. Do not
/// wire it up without re-measuring.
///
/// `box_stories` are the cell's [`floating_box_stories`]. Nothing is laid out
/// here, only placed, so this can run once the cell's width is final.
fn build_cell_float_layout(
    blocks: &[BlockCache],
    box_stories: Vec<PlacedStory>,
    cell_width: f64,
    mar_left: f64,
    mar_right: f64,
    font_cache: &FontCache,
) -> Option<CellFloatLayout> {
    // GATE: need ≥1 anchored object. An empty-Vec scan — zero cost for the
    // overwhelmingly common float-free cell.
    let has_anchor = blocks.iter().any(|block| match block {
        BlockCache::Paragraph(pc) => pc.anchors().next().is_some(),
        BlockCache::Table(_) => false,
    });
    if !has_anchor {
        return None;
    }
    // Only a float that WRAPS can move the cell's text or grow the cell, so a
    // cell whose anchors all sit over the content skips the re-pack entirely
    // and keeps the float-blind lines — see `CellFloatLayout::wrapped`.
    let any_wrap = wraps_around_a_drawing(blocks);

    let dom_left = mar_left;
    let dom_right = (cell_width - mar_right).max(dom_left);
    // The cell's content width, which stands in for a page an in-cell float
    // cannot see — see `FrameCtx::h_span` for the Word measurement behind it. A
    // finite box also keeps the arithmetic free of INF and NaN.
    let frame_extent = (dom_right - dom_left).max(1.0);

    let mut box_stories = box_stories.into_iter();
    let mut floats: Vec<ActiveFloat> = Vec::new();
    let mut draws: Vec<PlacedDrawing> = Vec::new();
    let mut lines: Vec<PagedLine> = Vec::new();
    let mut nested_rows: Vec<PagedTableRow> = Vec::new();
    let mut cursor = 0.0_f64; // cell-local y, origin at cell content top
    let mut prev_para: Option<&ParagraphLayout> = None;
    // The lowest bottom of a float that wraps text: it grows the cell.
    let mut float_bottom = 0.0_f64;

    for block in blocks {
        let pc = match block {
            BlockCache::Paragraph(pc) => pc,
            // It takes no room in the text (`wml::floating_table`), and stands in
            // it where text wraps around a drawing.
            BlockCache::Table(nested) if nested.floating.is_some() => continue,
            BlockCache::Table(nested) => {
                // A nested table is not re-flowed around a float — only text
                // wraps (§20.4.2.17) — so it takes its own height here exactly
                // as it does on the float-blind path.
                cursor += space_below(prev_para) + nested.moved.1;
                prev_para = None;
                let mut content = CellContent::default();
                cursor = push_nested_table(nested, dom_left, dom_right - dom_left, cursor, &mut content);
                lines.extend(content.lines.into_iter().map(|p| p.line));
                nested_rows.extend(content.nested.into_iter().map(|n| n.row));
                continue;
            }
        };
        // The paragraph's top edge and its first line, by the body's rule: the
        // previous paragraph's space-after above the edge, this one's
        // space-before and top border below it (`FrameCtx::para_top`).
        //
        // DEVIATION, declared: when anything in the cell wraps, the re-pack
        // below lays the lines from above the top border's reserve and draws no
        // paragraph border, so in a bordered paragraph there a `line` float sits
        // the reserve below the re-packed first line.
        let gap = paragraph_gap_parts(prev_para, &pc.layout);
        // It is as much lower as it goes below a floating table.
        let lowered = pc.room_above(0);
        let para_top = cursor + gap.above_edge + lowered;
        cursor += gap.total;
        let fctx = FrameCtx {
            page: None,
            col_x_offset: dom_left,
            col_width: dom_right - dom_left,
            story_top: 0.0,
            para_top,
            first_line_top: cursor + pc.layout.border_reserve_top() + lowered,
            content_height: frame_extent,
        };

        // (1) Resolve this paragraph's anchors at the paragraph top: record
        //     each one's draw (cell-local), and the exclusion and cell growth
        //     of each that wraps text.
        for ai in &pc.anchored_images {
            let (fx, fy) = ai.anchor.resolve_held(&fctx);
            if ai.anchor.wraps() {
                let (bx, by, bw, bh) = ai.anchor.wrap_box(fx, fy);
                if let Some(af) = build_active_float(&ai.anchor.wrap, bx, by, bw, bh, dom_left, dom_right) {
                    floats.push(af);
                }
                float_bottom = float_bottom.max(by + bh);
            }
            draws.push(PlacedDrawing::Image(ai.placed(fx, fy, pc.para_id)));
        }
        for (tb, story) in pc.anchored_text_boxes.iter().zip(box_stories.by_ref()) {
            let (tx, ty) = tb.anchor.resolve_held(&fctx);
            if tb.anchor.wraps() {
                let (bx, by, bw, bh) = tb.anchor.wrap_box(tx, ty);
                if let Some(af) = build_active_float(&tb.anchor.wrap, bx, by, bw, bh, dom_left, dom_right) {
                    floats.push(af);
                }
                float_bottom = float_bottom.max(by + bh);
            }
            draws.push(PlacedDrawing::TextBox(tb.placed(story, tx, ty)));
        }

        // (2) Re-pack this paragraph's items around ALL floats resolved so far,
        // unless nothing in this cell wraps — then the float-blind lines stand
        // and the cursor only has to reach the next paragraph's top, which it
        // does by that paragraph's own height, reserves included, exactly as
        // `content_height` and `flatten_cell` walk it.
        if !any_wrap {
            cursor += pc.layout.border_reserve_top()
                + pc.text_height()
                + pc.layout.border_reserve_bottom();
            prev_para = Some(&pc.layout);
            continue;
        }
        // The TEXT band honors the paragraph's L/R indent (the float-blind path
        // applies it in `ParagraphLayout::place_line`); the float EXCLUSION frame
        // (build_active_float above) stays the full cell content box, matching
        // the body (floats anchor to the column, text indents within).
        let text_left = dom_left + pc.layout.indent_left_px;
        let text_right = (dom_right - pc.layout.indent_right_px).max(text_left);
        // It goes below a FULL-WIDTH float, and the cell grows to contain that.
        let wrapped = pc.lines_around(&floats, pc.height(0..1), &mut cursor, (text_left, text_right), font_cache);
        for wl in wrapped {
            let lh = pc.layout.line_height(wl.max_font_pt, wl.max_ascent + wl.max_descent, wl.drawing_extra).advance;
            let ascent = pc.layout.ascent(wl.max_ascent, wl.max_descent, wl.drawing_extra);
            lines.push(PagedLine {
                segments: wl.segments,
                para: pc.para_id.unwrap_or(PARA_SENTINEL),
                baseline_y: cursor + ascent,
                ascent,
                para_shading: None,
                line_height: lh,
                content_left: text_left,
                content_right: text_right,
                border_top: None, border_bottom: None, border_left: None, border_right: None,
                // Cell-local x here — the emit site translates the whole line
                // (segments/content edges/bar_tabs) by the cell origin.
                bar_tabs: pc.tab_stops.bar_xs(text_left, text_right, pc.layout.base_rtl),
                is_first_line: false, is_last_line: false, turn: Default::default(),
            });
            cursor += lh;
        }
        prev_para = Some(&pc.layout);
    }

    // Float-aware cell content height (pre v-margin): the lower of text bottom
    // (incl. the last paragraph's after-spacing, matching content_height) and
    // the bottom of any float that wraps text must fit, so take the max.
    let text_bottom = cursor + space_below(prev_para);
    Some(CellFloatLayout {
        draws,
        wrapped: any_wrap.then(|| WrappedCellText {
            lines,
            nested: nested_rows,
            content_height: text_bottom.max(float_bottom),
        }),
    })
}

/// A cell's four margins, in px.
#[derive(Clone, Copy)]
struct CellMargins {
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
}

impl CellMargins {
    /// With no margin anywhere in the style hierarchy (§17.4.34, §17.4.11).
    /// Declared: Word has none at the sides there (seen in Word), and its text
    /// touches the borders. The 108 its tables have are named by `TableNormal`,
    /// the default table style it writes in its files.
    const DEFAULT: Self = Self {
        top: DEFAULT_CELL_MARGIN_V_TWIPS as f64 * PX_PER_TWIP,
        bottom: DEFAULT_CELL_MARGIN_V_TWIPS as f64 * PX_PER_TWIP,
        left: DEFAULT_CELL_MARGIN_H_TWIPS as f64 * PX_PER_TWIP,
        right: DEFAULT_CELL_MARGIN_H_TWIPS as f64 * PX_PER_TWIP,
    };

    /// Take the edges a tblCellMar or tcMar names. A `pct` or `auto` margin
    /// is ignored (§17.4.5, the same for every edge) and `nil` is zero.
    /// Start and end are left and right here; a right-to-left table mirrors
    /// its cells once they are built.
    fn overlay(
        &mut self,
        top: Option<&ooxml_wml::types::CTTblWidth>,
        bottom: Option<&ooxml_wml::types::CTTblWidth>,
        start: Option<&ooxml_wml::types::CTTblWidth>,
        end: Option<&ooxml_wml::types::CTTblWidth>,
    ) {
        for (edge, w) in [(&mut self.top, top), (&mut self.bottom, bottom), (&mut self.left, start), (&mut self.right, end)] {
            match w.map(tbl_width) {
                Some(TblWidth::Px(px)) => *edge = px.max(0.0),
                Some(TblWidth::Nil) => *edge = 0.0,
                Some(TblWidth::Fraction(_) | TblWidth::Auto) | None => {}
            }
        }
    }
}

/// What settles a table's widths, and what waits for them: kept from when its
/// cells are laid out until [`TableCache::settle`].
struct TableDraft<'a> {
    grid: TableGrid,
    rows: Vec<&'a ooxml_wml::types::CTRow>,
    /// What each cell needs, row by row.
    contents: Vec<ContentWidth>,
    /// The cells, row by row.
    cells: Vec<CellDraft<'a>>,
}

struct CellDraft<'a> {
    /// §17.4.21 hideMark.
    hide_mark: bool,
    /// The cell's [`floating_box_stories`].
    box_stories: Vec<PlacedStory>,
    /// The tables nested in the cell, in order.
    nested: Vec<TableDraft<'a>>,
}

impl TableCache {
    /// Give a table whose cells are laid out its widths in text `text_width`
    /// wide, and then all that waits for them: the cells' places and floats,
    /// the row heights, and the order of a right-to-left table.
    ///
    /// A paragraph whose width changes only has its lines broken again, so
    /// nothing that runs on through the document (list numbers, paragraph ids,
    /// comment ranges) moves. A nested table is settled once, after the cell
    /// that holds it, so the cost does not grow with its depth.
    fn settle(&mut self, draft: TableDraft, text_width: f64, font_cache: &FontCache) {
        self.col_widths_px = draft.grid.widths(text_width, &draft.contents);
        let mut drafts = draft.cells.into_iter();
        // The cells whose text lies on its side. How long that is depends on the
        // heights of the rows, which can depend on it.
        let mut turned: Vec<((usize, usize), CellDraft)> = Vec::new();
        for (r, ((row, source), above)) in self.rows.iter_mut().zip(draft.rows).zip(&self.borders_px).enumerate() {
            for (c, (cell, draft)) in row.cells.iter_mut().zip(drafts.by_ref()).enumerate() {
                turned.extend(cell.settle(draft, &self.col_widths_px, font_cache).map(|draft| ((r, c), draft)));
            }
            row.own_height_px = own_height_px(source, &row.cells, *above);
            if !row.exact {
                for cell in row.cells.iter_mut().filter(|c| c.merge == CellMerge::None) {
                    if let Some(needed) = cell.turned_height(row.own_height_px - above, font_cache) {
                        row.own_height_px = row.own_height_px.max(above + needed);
                    }
                }
            }
            row.height_px = row.own_height_px;
        }
        for r in 0..self.rows.len() {
            for i in 0..self.rows[r].cells.len() {
                let CellMerge::Into { row: first, cell } = self.rows[r].cells[i].merge else { continue };
                if self.rows[first].cells[cell].merge != (CellMerge::From { last: r }) || self.rows[r].exact { continue }
                let height = self.merged_height(first, r);
                let merged = &mut self.rows[first].cells[cell];
                let lacks = merged.turned_height(height, font_cache).unwrap_or_else(|| merged.needed_height()) - height;
                if lacks > CUT_EPS {
                    self.rows[r].height_px += lacks;
                }
            }
        }
        for ((r, c), draft) in turned {
            let height = match self.rows[r].cells[c].merge {
                CellMerge::From { last } => self.merged_height(r, last),
                _ => self.rows[r].height_px - self.border_above(r),
            };
            self.rows[r].cells[c].settle_turned(draft, height, font_cache);
        }
        let (width, height) = (self.col_widths_px.iter().sum(), self.height());
        if let Some(floating) = &mut self.floating {
            floating.set_size(width, height);
        }
        // §17.4.1 bidiVisual: everything above treats the table as left to
        // right; the cells are then shown right to left, each with its sides
        // swapped. Declared: a float hosted in a cell keeps its unmirrored
        // place.
        if self.rtl {
            let table_width: f64 = self.col_widths_px.iter().sum();
            for cell in self.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                cell.x_px = table_width - cell.x_px - cell.width_px;
                std::mem::swap(&mut cell.border_left, &mut cell.border_right);
                std::mem::swap(&mut cell.mar_left, &mut cell.mar_right);
                if let Some(d) = cell.diagonals.as_deref_mut() {
                    std::mem::swap(&mut d.down, &mut d.up);
                }
            }
        }
    }
}

impl TableCellCache {
    /// Place the cell on columns `col_widths_px` wide and settle what is in
    /// it. Where its text lies on its side, that has to wait for the height of
    /// the cell ([`Self::settle_turned`]), and `draft` comes back.
    fn settle<'a>(&mut self, draft: CellDraft<'a>, col_widths_px: &[f64], font_cache: &FontCache) -> Option<CellDraft<'a>> {
        let slot = CellSlot { col: self.col_start, span: self.col_span };
        let width_px: f64 = col_widths_px[slot.columns(col_widths_px.len())].iter().sum();
        let resized = width_px != self.width_px;
        self.width_px = width_px;
        self.x_px = col_widths_px[..self.col_start].iter().sum();
        self.no_height = draft.hide_mark && self.blocks.iter().all(|b| match b {
            BlockCache::Paragraph(pc) => pc.lines.iter().all(|l| l.items.is_empty()),
            BlockCache::Table(_) => false,
        });
        if self.turned.is_some() {
            return Some(draft);
        }
        let text_width = self.text_width();
        let mut nested = draft.nested.into_iter();
        for block in &mut self.blocks {
            match block {
                BlockCache::Paragraph(para) if resized => para.repack(text_width, font_cache),
                BlockCache::Paragraph(_) => {}
                BlockCache::Table(table) => {
                    if let Some(draft) = nested.next() {
                        table.settle(draft, text_width, font_cache);
                    }
                }
            }
        }
        set_text_around(&mut self.blocks, &Host { pages: [None; 2], left: 0.0, top: 0.0, width: text_width }, font_cache);
        self.float_layout = build_cell_float_layout(&self.blocks, draft.box_stories, width_px, self.mar_left, self.mar_right, font_cache);
        None
    }

    /// The height its text and vertical margins need, where that lies on its side
    /// and the rest of its row, or its rows, make the cell `height` px high.
    fn turned_height(&mut self, height: f64, font_cache: &FontCache) -> Option<f64> {
        self.turned.as_ref()?;
        let margins = self.mar_top + self.mar_bottom;
        Some(margins + if self.no_height { 0.0 } else { self.turned_reach(height - margins, font_cache) })
    }

    /// [`Self::settle`] the text that lies on its side in a cell `height` px high.
    fn settle_turned(&mut self, draft: CellDraft, height: f64, font_cache: &FontCache) {
        let mut nested = draft.nested.into_iter();
        self.lay_turned(height - self.mar_top - self.mar_bottom, font_cache, |table, length| {
            if let Some(draft) = nested.next() {
                table.settle(draft, length, font_cache);
            }
        });
        self.float_layout = build_cell_float_layout(&self.blocks, draft.box_stories, self.width_px, self.mar_left, self.mar_right, font_cache)
            .map(|floats| CellFloatLayout { wrapped: None, ..floats });
    }
}

/// The width a cell `width` wide has for text between its side margins, px.
fn cell_text_width(width: f64, mar_left: f64, mar_right: f64) -> f64 {
    (width - mar_left - mar_right).max(0.0)
}

/// Lay out ONE table into a [`TableCache`]: resolved column widths, per-row
/// cell geometry (x / width / margins / spans), each cell's laid-out block
/// content, and the resolved borders/fills — everything the page assembler
/// needs to place rows (with cross-page row splitting handled by the caller).
/// The table-level orchestrator: [`build_table`] resolves the grid + `tblStyle`
/// conditional formatting and lays out each cell's paragraphs/nested tables,
/// then [`TableCache::settle`] sizes the columns from what they need. Governing
/// spec: §17.4 tables (grid §17.4.48, cell margins §17.4.42, borders §17.4.66).
// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_table(
    host: TableHost,
    font_cache: &FontCache,
    table: &ooxml_wml::types::Table,
    content_width: f64,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
    list_counters: &mut ListCounters,
    // Selection capture: `Some` in a text that can be selected (`ParaCapture`).
    mut capture: Option<&mut crate::wml::select::ParaCapture>,
) -> Result<TableCache, JsValue> {
    let (mut cache, draft) = build_table(host, font_cache, table, content_width, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels, list_counters, capture.as_deref_mut())?;
    cache.settle(draft, content_width, font_cache);
    if let Some(cap) = capture {
        cap.tables.insert(cap.location.block(), build_table_meta(&cache));
    }
    Ok(cache)
}

/// Lay out the cells of a table in `host`, whose text is `content_width` wide,
/// once, at provisional widths, and measure them. The cache is complete but
/// for what [`TableCache::settle`] fills in from the draft: the cells' places
/// and floats, and the row heights.
#[allow(clippy::too_many_arguments)]
fn build_table<'a>(
    host: TableHost,
    font_cache: &FontCache,
    table: &'a ooxml_wml::types::Table,
    content_width: f64,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering_levels: &HashMap<(i64, i64), NumberingLevelDef>,
    list_counters: &mut ListCounters,
    // Cell paragraphs are captured with a `TableCell` location. The incoming
    // location's `sec`/`block` are the node-path prefix; per-cell `row`/`cell`
    // are stamped below.
    mut capture: Option<&mut crate::wml::select::ParaCapture>,
) -> Result<(TableCache, TableDraft<'a>), JsValue> {
    // Extract the sec/block prefix the caller seeded (Body or TableCell both
    // carry it); cells rewrite `row`/`cell` onto this prefix.
    //
    // v1 LIMITATION (nested tables, selection capture): only the `sec`/`block` prefix
    // survives the descent — a nested table's cells would overwrite `row`/`cell`
    // with their OWN inner coordinates, so routing them into the OUTER grid lands
    // in the wrong cell or drops the text (silent copy data loss). extractRange
    // DOES consume `location` to route cell paragraphs, so this is NOT harmless.
    // Guard: while `capture.nested` is set (below, across the `Tbl` recursion),
    // nested-cell paragraphs are captured as BODY fallback so their text still
    // copies (as body text, not in-grid). A full node-path lands with the
    // full node-path addressing.
    let (cap_sec, cap_block) = capture.as_deref().map_or((0, 0), |cap| cap.location.block());
    let props = table.properties();
    let style = TableStyle::of(props, style_ctx);

    // §17.4.42: each edge from the table's own tblCellMar, else from its
    // style hierarchy's, else the default.
    let mut table_mar = CellMargins::DEFAULT;
    for m in style.tbl_prs().filter_map(|tp| tp.tbl_cell_mar.as_deref()).chain(props.tbl_cell_mar.as_deref()) {
        table_mar.overlay(m.top.as_deref(), m.bottom.as_deref(), m.start.as_deref().or(m.left.as_deref()), m.end.as_deref().or(m.right.as_deref()));
    }

    // §17.4.50 tblInd: the table's own, else its style hierarchy's. A pct or
    // auto indent is ignored.
    let table_indent_px = |ind: &ooxml_wml::types::CTTblWidth| match tbl_width(ind) {
        TblWidth::Px(px) => px,
        _ => 0.0,
    };
    let indent_px = props.tbl_ind.as_deref()
        .or_else(|| style.tbl_prs().filter_map(|tp| tp.tbl_ind.as_deref()).last())
        .map_or(0.0, table_indent_px);
    // §17.4.28 jc: the table's own, else its style hierarchy's.
    let alignment = props.justification.as_deref()
        .or_else(|| style.tbl_prs().filter_map(|tp| tp.justification.as_deref()).last())
        .map_or(STJcTable::Start, |j| j.value);
    // §17.4.1 bidiVisual.
    let rtl = crate::check_toggle(&props.bidi_visual)
        .or_else(|| style.tbl_prs().filter_map(|tp| crate::check_toggle(&tp.bidi_visual)).last())
        .unwrap_or(false);
    // §17.4.57 tblpPr. Such a table has no use for its indent.
    let floating = match host {
        TableHost::Page => FloatingTable::of(props, alignment, rtl, table_mar.left),
        // It hangs out over the text no more than an ordinary one there (`TableFit`).
        TableHost::Cell { .. } => FloatingTable::of(props, alignment, rtl, 0.0),
        TableHost::Story => None,
    }.map(Box::new);

    let table_rows = laid_out_rows(table);
    // §17.4.52 tblLayout: the table's own, else its style hierarchy's.
    let fixed = props.tbl_layout.as_deref()
        .or_else(|| style.tbl_prs().filter_map(|tp| tp.tbl_layout.as_deref()).last())
        .and_then(|layout| layout.r#type.as_ref())
        .is_some_and(|t| matches!(t, STTblLayoutType::Fixed));
    let fit = TableFit::new(host, fixed, table_mar.left + table_mar.right, if floating.is_some() { 0.0 } else { indent_px });
    let cells_host = TableHost::Cell { fixed: fit.is_fixed() };
    let grid = resolve_grid(table, props, &table_rows, fit);
    let col_widths_px = grid.provisional_widths(content_width);

    let table_border_edges = extract_table_border_edges(theme_fonts, props, &style, None);

    let num_rows = table_rows.len();
    let regions = TableRegions::of(TableLook::read(props.tbl_look.as_deref()), &style, props, &table_rows);

    let mut rows = Vec::new();
    // Which of each cell's edges its own tcBorders set: a cell border beats
    // a table border in a conflict (§17.4.66).
    let mut direct_edges: Vec<Vec<[bool; 4]>> = Vec::new();
    let (mut contents, mut cell_drafts) = (Vec::new(), Vec::new());
    let cells_by_row: Vec<_> = table_rows.iter().map(|r| collect_row_cells(r)).collect();
    let merges = vertical_merges(&cells_by_row, &grid.rows);
    for (((row_idx, row), shape), row_cells) in table_rows.iter().enumerate().zip(&grid.rows).zip(&cells_by_row) {
        if row_idx > 0 && crate::memory::is_full() {
            break;
        }
        let num_cols = row_cells.len();
        let mut cells = Vec::with_capacity(num_cols);
        let mut row_direct = Vec::with_capacity(num_cols);

        // §17.4.60 tblPrEx: the row's table-level exceptions override the
        // table's borders and default cell margins edge by edge. Declared:
        // an exception's shading, width, layout, look and cell spacing are
        // not read.
        let exception = row.tbl_pr_ex.as_deref();
        let row_border_edges = exception.and_then(|ex| ex.tbl_borders.as_deref())
            .map(|b| extract_table_border_edges(theme_fonts, props, &style, Some(b)));
        let row_border_edges = row_border_edges.as_ref().unwrap_or(&table_border_edges);
        let mut row_mar = table_mar;
        if let Some(m) = exception.and_then(|ex| ex.tbl_cell_mar.as_deref()) {
            row_mar.overlay(m.top.as_deref(), m.bottom.as_deref(), m.start.as_deref().or(m.left.as_deref()), m.end.as_deref().or(m.right.as_deref()));
        }

        for ((cell_idx, cell), slot) in row_cells.iter().enumerate().zip(&shape.cells) {
            let at = CellPlace { row_idx, col_idx: cell_idx, num_rows, num_cols };

            let merge = merges[row_idx][cell_idx];

            let cell_width: f64 = col_widths_px[slot.columns(col_widths_px.len())].iter().sum();
            // Everything the style gives this cell, nearest first.
            let sources = style.sources(&regions.at(at), at);
            let style_rprs: Vec<&ooxml_wml::types::RunProperties> = sources.iter().filter_map(|src| src.r_pr).collect();
            let style_pprs: Vec<&ooxml_wml::types::CTPPrGeneral> = sources.iter().filter_map(|src| src.p_pr).collect();

            // §17.4.68: a cell's margins edge by edge, from its own tcMar,
            // else its style's tcMar, else the row's defaults.
            let mut mar = row_mar;
            let style_tc_mars = sources.iter().rev().filter_map(|src| src.tc_pr?.tc_mar.as_deref());
            for m in style_tc_mars.chain(cell.properties().and_then(|p| p.tc_mar.as_deref())) {
                mar.overlay(m.top.as_deref(), m.bottom.as_deref(), m.start.as_deref().or(m.left.as_deref()), m.end.as_deref().or(m.right.as_deref()));
            }
            let cell_content_width = cell_text_width(cell_width, mar.left, mar.right);

            // §17.4.72 textDirection.
            let flow = cell.properties()
                .and_then(|p| p.text_direction.as_ref())
                .or_else(|| sources.iter().find_map(|src| src.tc_pr?.text_direction.as_ref()))
                .map_or(TextFlow::default(), |direction| TextFlow::of_direction(direction.value));

            let mut cell_blocks: Vec<BlockCache> = Vec::new();
            let mut content = ContentWidth::default();
            let mut nested_drafts = Vec::new();
            if !matches!(merge, CellMerge::Into { .. }) {
                // Content controls and custom XML around a cell's blocks are
                // unwrapped at any depth, tables included.
                let mut blocks = Vec::new();
                flatten_blocks(&cell.block_content, &mut blocks);
                for block in blocks {
                    if crate::memory::is_full() {
                        break;
                    }
                    match block {
                        FlatBlock::Para(p) => {
                            let marker = resolve_numbering_marker(p, numbering_levels, list_counters, style_ctx);
                            if let Some(cap) = capture.as_deref_mut() {
                                cap.location = cell_para_location(cap.nested, cap_sec, cap_block, row_idx, cell_idx);
                            }
                            let mut cache = layout_paragraph(font_cache, p, cell_content_width, marker.as_ref(), style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels, &style_rprs, &style_pprs, None, ParaPlace::Cell, capture.as_deref_mut())?;
                            crate::wml::render::layout_inline_text_boxes(&mut cache, font_cache, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels)?;
                            if flow.is_on_end() {
                                cache.keep_drawings_upright(flow.turn);
                            }
                            content = content.or_wider(cache.content_px());
                            cell_blocks.push(BlockCache::Paragraph(cache));
                        }
                        FlatBlock::Table(nested) => {
                            // Nested-table fix — descend the nested table with `nested` set so its
                            // cell paragraphs capture as BODY fallback (see the v1
                            // LIMITATION note above). Restore the prior flag for the
                            // outer cell's remaining sibling blocks.
                            let prev_nested = capture.as_deref().map(|c| c.nested).unwrap_or(false);
                            if let Some(cap) = capture.as_deref_mut() { cap.nested = true; }
                            let (nested_cache, draft) = build_table(cells_host, font_cache, nested, cell_content_width, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels, list_counters, capture.as_deref_mut())?;
                            if let Some(cap) = capture.as_deref_mut() { cap.nested = prev_nested; }
                            content = content.or_wider(draft.grid.content(&draft.contents));
                            cell_blocks.push(BlockCache::Table(nested_cache));
                            nested_drafts.push(draft);
                        }
                    }
                }
            }
            // Beside a drawing that text goes around, tables stay in the text
            // (declared at `wml::floating_table`), and in a text on its side.
            if flow.is_on_end() || wraps_around_a_drawing(&cell_blocks) {
                for block in &mut cell_blocks {
                    if let BlockCache::Table(table) = block {
                        table.floating = None;
                    }
                }
            }
            // The format requires a paragraph after a nested table that ends
            // its cell (§17.4.65). An empty one takes no room there, nor does
            // the space around it, in any compatibility mode (measured in
            // Word); two empty ones take theirs.
            // One after a floating table is what that hangs on, and stands beside
            // it or below it.
            if matches!(&cell_blocks[..], [.., BlockCache::Table(table), BlockCache::Paragraph(pc)] if table.floating.is_none() && pc.is_empty()) {
                cell_blocks.pop();
            }
            if let Some(BlockCache::Paragraph(first)) = cell_blocks.iter_mut().find(|block| block.floating().is_none()) {
                first.layout.space_before = first.layout.space_before.at_cell_top();
            }
            if let Some(BlockCache::Paragraph(last)) = cell_blocks.last_mut() {
                last.layout.space_after = last.layout.space_after.at_cell_bottom(last.layout.list);
            }
            // Identically bordered paragraphs in the cell share one box.
            crate::wml::paragraph::join_border_boxes(cell_blocks.iter_mut().map(|b| match b {
                BlockCache::Paragraph(pc) => Some(&mut pc.layout),
                BlockCache::Table(_) => None,
            }).collect());

            // A cell's own shading decides, including one that clears.
            let direct_fill = cell.properties()
                .and_then(|p| p.shading.as_ref())
                .map(|s| theme_fonts.wml_shading(s));

            let fill_color = direct_fill.unwrap_or_else(|| {
                sources.iter()
                    .find_map(|src| src.tc_pr?.shading.as_ref())
                    .and_then(|shd| theme_fonts.wml_shading(shd))
            });

            let v_align = cell.properties()
                .and_then(|p| p.v_align.as_ref())
                .or_else(|| sources.iter().find_map(|src| src.tc_pr?.v_align.as_ref()))
                .map_or(CellVAlign::Top, |va| match va.value {
                    ooxml_wml::types::STVerticalJc::Center => CellVAlign::Center,
                    ooxml_wml::types::STVerticalJc::Bottom => CellVAlign::Bottom,
                    _ => CellVAlign::Top,
                });

            let cond_borders = resolve_conditional_cell_borders(theme_fonts, at, &sources);
            let (cell_bdr_top, cell_bdr_bottom, cell_bdr_left, cell_bdr_right) =
                extract_cell_borders(theme_fonts, cell, row_border_edges, &cond_borders, row_idx, cell_idx, num_rows, num_cols);
            row_direct.push(direct_cell_edges(cell));

            let hide_mark = cell.properties()
                .and_then(|p| crate::check_toggle(&p.hide_mark))
                .or_else(|| sources.iter().find_map(|src| crate::check_toggle(&src.tc_pr?.hide_mark)))
                .unwrap_or(false);
            cell_drafts.push(CellDraft {
                hide_mark,
                box_stories: floating_box_stories(&cell_blocks, font_cache, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering_levels)?,
                nested: nested_drafts,
            });
            cell_blocks.shrink_to_fit();
            let mut cached = TableCellCache {
                blocks: cell_blocks,
                col_start: slot.col,
                col_span: slot.span,
                x_px: 0.0,
                width_px: cell_width,
                fill_color,
                v_align: if flow.is_on_end() { CellVAlign::Top } else { v_align },
                flow,
                turned: None,
                merge,
                no_height: false,
                border_top: cell_bdr_top,
                border_bottom: cell_bdr_bottom,
                border_left: cell_bdr_left,
                border_right: cell_bdr_right,
                diagonals: cell_diagonals(theme_fonts, cell),
                mar_top: mar.top,
                mar_bottom: mar.bottom,
                mar_left: mar.left,
                mar_right: mar.right,
                float_layout: None,
            };
            if flow.is_on_end() {
                content = cached.turn(v_align, content, font_cache);
            }
            contents.push(content.beside(mar.left + mar.right));
            cells.push(cached);
        }

        // §17.4.6 cantSplit: the row's own, else its style's for the row.
        let row_place = CellPlace { row_idx, col_idx: 0, num_rows, num_cols };
        let cant_split = row.row_properties.as_deref()
            .into_iter()
            .chain(style.sources(&regions.at(row_place), row_place).iter().filter(|src| src.row_wide).filter_map(|src| src.tr_pr))
            .find_map(|p| crate::check_toggle(&p.cant_split))
            .unwrap_or(false);

        let is_exact_row = row.row_properties.as_ref()
            .and_then(|trpr| trpr.tr_height.as_ref())
            .is_some_and(|trh| matches!(trh.h_rule, Some(ooxml_wml::types::STHeightRule::Exact)));

        rows.push(TableRowCache {
            cells,
            height_px: 0.0,
            own_height_px: 0.0,
            exact: is_exact_row,
            min_height_px: at_least_height_px(row),
            cant_split: cant_split || is_exact_row,
            alignment: row.row_properties.as_ref().and_then(|p| p.justification.as_deref())
                .or_else(|| exception.and_then(|ex| ex.justification.as_deref()))
                .map_or(alignment, |j| j.value),
            indent_px: exception.and_then(|ex| ex.tbl_ind.as_deref()).map_or(indent_px, table_indent_px),
        });
        direct_edges.push(row_direct);
    }
    // A merge ends with the rows there are, if the memory ended them.
    let end = rows.len().saturating_sub(1);
    for (r, row) in rows.iter_mut().enumerate() {
        for cell in &mut row.cells {
            match cell.merge {
                CellMerge::From { last } if last > end && r == end => cell.merge = CellMerge::None,
                CellMerge::From { last } if last > end => cell.merge = CellMerge::From { last: end },
                _ => {}
            }
        }
    }
    for r in 0..rows.len() {
        for i in 0..rows[r].cells.len() {
            let CellMerge::Into { row, cell } = rows[r].cells[i].merge else { continue };
            let from = &rows[row].cells[cell];
            let (fill, diagonals) = (from.fill_color.clone(), from.diagonals.clone());
            let into = &mut rows[r].cells[i];
            (into.fill_color, into.diagonals) = (fill, diagonals);
        }
    }
    resolve_border_conflicts(&mut rows, &direct_edges);
    let borders_px = border_heights(&rows);

    // Declared: tblHeader is read from the rows themselves, not from a style's
    // trPr.
    let header_rows = Some(leading_header_rows(&table_rows)).filter(|n| *n < rows.len()).unwrap_or(0);

    let cache = TableCache { col_widths_px, rows, rtl, header_rows, borders_px, floating, moved: (0.0, 0.0) };
    Ok((cache, TableDraft { grid, rows: table_rows, contents, cells: cell_drafts }))
}

/// One place a table style formats a cell from: a tblStylePr region, or
/// the style's own properties, which format every cell.
struct StyleSource<'a> {
    r_pr: Option<&'a ooxml_wml::types::RunProperties>,
    p_pr: Option<&'a ooxml_wml::types::CTPPrGeneral>,
    tc_pr: Option<&'a ooxml_wml::types::TableCellProperties>,
    tr_pr: Option<&'a ooxml_wml::types::TableRowProperties>,
    /// A region's tblBorders. `None` for the style itself: its tblBorders
    /// are the table's borders, which the table's own tblBorders override.
    region_borders: Option<&'a ooxml_wml::types::CTTblBorders>,
    /// The cell's sides (top, bottom, left, right) on the outline of what
    /// this source formats: its region, or the whole table.
    outline: [bool; 4],
    /// Whether the source formats whole rows, so its trPr applies.
    row_wide: bool,
}

/// A table's style and the styles it is based on, nearest first (§17.7.6).
/// A table that names no style uses the default table style (§17.7.4.17).
struct TableStyle<'a> {
    chain: Vec<&'a ooxml_wml::types::Style>,
}

impl<'a> TableStyle<'a> {
    fn of(props: &ooxml_wml::types::TableProperties, ctx: &'a StyleContext) -> Self {
        let id = props.tbl_style.as_ref().map_or(DEFAULT_TABLE_STYLE_KEY, |s| s.value.as_str());
        Self { chain: style_chain(ctx, id) }
    }

    /// The hierarchy's table-wide tblPr, base first, so a later one overrides.
    fn tbl_prs(&self) -> impl Iterator<Item = &'a ooxml_wml::types::CTTblPrBase> + '_ {
        self.chain.iter().rev().filter_map(|s| s.table_properties.as_deref())
    }

    /// Everything the style gives a cell in `regions` (least specific
    /// first, as `TableRegions::at` gives them), nearest first: a more
    /// specific region before a less specific one, within a region the
    /// nearest style before the ones it is based on, and last the styles'
    /// own properties.
    fn sources(&self, regions: &[(ooxml_wml::types::STTblStyleOverrideType, [bool; 4])], at: CellPlace) -> Vec<StyleSource<'a>> {
        use ooxml_wml::types::STTblStyleOverrideType as R;
        let mut out = Vec::new();
        for (region, outline) in regions.iter().rev() {
            let row_wide = matches!(region, R::FirstRow | R::LastRow | R::Band1Horz | R::Band2Horz);
            for style in &self.chain {
                out.extend(style.tbl_style_pr.iter().filter(|o| o.r#type == *region).map(|o| StyleSource {
                    r_pr: o.r_pr.as_deref(),
                    p_pr: o.p_pr.as_deref(),
                    tc_pr: o.cell_properties.as_deref(),
                    tr_pr: o.row_properties.as_deref(),
                    region_borders: o.table_properties.as_ref().and_then(|tp| tp.tbl_borders.as_deref()),
                    outline: *outline,
                    row_wide,
                }));
            }
        }
        let table_outline = [at.row_idx == 0, at.row_idx + 1 >= at.num_rows, at.col_idx == 0, at.col_idx + 1 >= at.num_cols];
        out.extend(self.chain.iter().map(|style| StyleSource {
            r_pr: style.r_pr.as_deref(),
            p_pr: style.p_pr.as_deref(),
            tc_pr: style.cell_properties.as_deref(),
            tr_pr: style.row_properties.as_deref(),
            region_borders: None,
            outline: table_outline,
            row_wide: true,
        }));
        out
    }
}

/// Each cell `table` lays out, with the run formatting the table's style
/// gives it there (§17.7.6), nearest first: what the cell's text is laid out
/// with, for the load-time collectors.
pub(crate) fn styled_cells<'a>(
    table: &'a ooxml_wml::types::Table,
    ctx: &'a StyleContext,
) -> Vec<(
    &'a ooxml_wml::types::TableCell,
    Vec<&'a ooxml_wml::types::RunProperties>,
)> {
    let props = table.properties();
    let style = TableStyle::of(props, ctx);
    let rows = laid_out_rows(table);
    let regions = TableRegions::of(
        TableLook::read(props.tbl_look.as_deref()),
        &style,
        props,
        &rows,
    );
    let mut out = Vec::new();
    for (row_idx, row) in rows.iter().enumerate() {
        let cells = collect_row_cells(row);
        let num_cols = cells.len();
        for (col_idx, cell) in cells.into_iter().enumerate() {
            let at = CellPlace {
                row_idx,
                col_idx,
                num_rows: rows.len(),
                num_cols,
            };
            out.push((
                cell,
                style
                    .sources(&regions.at(at), at)
                    .iter()
                    .filter_map(|src| src.r_pr)
                    .collect(),
            ));
        }
    }
    out
}

/// §17.4.55 tblLook: which of its style's conditional regions a table uses.
#[derive(Clone, Copy)]
struct TableLook {
    first_row: bool,
    last_row: bool,
    first_col: bool,
    last_col: bool,
    no_h_band: bool,
    no_v_band: bool,
}

impl TableLook {
    /// Each flag from its named attribute, else from its bit in the hex
    /// `w:val`: the only form Word 2007 writes ([MS-OI29500] §17.4.55:
    /// 0x0020 first row, 0x0040 last row, 0x0080 first column, 0x0100 last
    /// column, 0x0200 no row bands, 0x0400 no column bands).
    /// DEVIATION, declared: §17.4.55 reads a missing tblLook as all zero;
    /// Word reads it as 0x04A0 (a header row and a first column, no column
    /// bands), measured in Word.
    fn read(look: Option<&ooxml_wml::types::CTTblLook>) -> Self {
        // The parser hands the hex digits over as bytes, most significant first.
        let bits = match look {
            Some(l) => l.value.as_deref().unwrap_or(&[]).iter().fold(0u16, |acc, b| acc << 8 | u16::from(*b)),
            None => 0x04A0,
        };
        let flag = |attr: fn(&ooxml_wml::types::CTTblLook) -> &Option<String>, bit: u16| {
            match look.and_then(|l| attr(l).as_deref()) {
                Some(v) => crate::on_off(v),
                None => bits & bit != 0,
            }
        };
        Self {
            first_row: flag(|l| &l.first_row, 0x0020),
            last_row: flag(|l| &l.last_row, 0x0040),
            first_col: flag(|l| &l.first_column, 0x0080),
            last_col: flag(|l| &l.last_column, 0x0100),
            no_h_band: flag(|l| &l.no_h_band, 0x0200),
            no_v_band: flag(|l| &l.no_v_band, 0x0400),
        }
    }
}

/// A cell's place in its table, by row and by cell within the row.
#[derive(Clone, Copy)]
struct CellPlace {
    row_idx: usize,
    col_idx: usize,
    num_rows: usize,
    num_cols: usize,
}

/// One axis of a table's banding: the band size, and how many leading and
/// trailing rows (or columns) stand outside the bands.
#[derive(Clone, Copy)]
struct BandAxis {
    /// Rows or columns per band; 0 when the axis is not banded.
    size: usize,
    skip_start: usize,
    skip_end: usize,
}

impl BandAxis {
    /// The band `idx` falls in, and its place in that band: `None` outside
    /// the bands. `Some((band, first, last))`.
    fn band(&self, idx: usize, count: usize) -> Option<(usize, bool, bool)> {
        let end = count.saturating_sub(self.skip_end);
        if self.size == 0 || idx < self.skip_start || idx >= end {
            return None;
        }
        let k = idx - self.skip_start;
        Some((k / self.size, k.is_multiple_of(self.size), (k + 1).is_multiple_of(self.size) || idx + 1 == end))
    }
}

/// Which `tblStylePr` conditional regions each cell of a table is in, as
/// Word applies them. Measured in Word; DEVIATIONS from §17.7.6, declared:
/// - row regions lie over column regions (the spec has it the other way);
/// - column bands lie over row bands;
/// - a `wholeTable` region formats nothing;
/// - an axis is banded only if the style hierarchy gives it a band size
///   (§17.7.6.7, §17.7.6.5 default the size to 1);
/// - a band skips the header and total rows (or first and last columns)
///   only where the style formats them, and band 1 starts after them;
/// - every leading "repeat as header row" row is a header row.
///
/// Declared: columns are counted by cell, not by grid column, so a
/// spanning cell shifts the column bands after it.
struct TableRegions {
    look: TableLook,
    /// The leading rows the firstRow region formats.
    header_rows: usize,
    rows: BandAxis,
    cols: BandAxis,
}

impl TableRegions {
    fn of(
        look: TableLook,
        style: &TableStyle,
        props: &ooxml_wml::types::TableProperties,
        rows: &[&ooxml_wml::types::CTRow],
    ) -> Self {
        use ooxml_wml::types::STTblStyleOverrideType as R;
        // The first row is a header row whether or not it is marked.
        let header_rows = leading_header_rows(rows).max(1);
        let formats = |region: R| style.chain.iter().any(|s| s.tbl_style_pr.iter().any(|o| o.r#type == region));
        // The nearest band size: the table's own, else its style hierarchy's.
        let size = |direct: &Option<Box<ooxml_wml::types::CTDecimalNumber>>, of: fn(&ooxml_wml::types::CTTblPrBase) -> &Option<Box<ooxml_wml::types::CTDecimalNumber>>| {
            direct.as_deref()
                .or_else(|| style.chain.iter().find_map(|s| of(s.table_properties.as_deref()?).as_deref()))
                .and_then(|n| usize::try_from(n.value).ok())
                .unwrap_or(0)
        };
        Self {
            look,
            header_rows,
            rows: BandAxis {
                size: if look.no_h_band { 0 } else { size(&props.tbl_style_row_band_size, |tp| &tp.tbl_style_row_band_size) },
                skip_start: if look.first_row && formats(R::FirstRow) { header_rows } else { 0 },
                skip_end: usize::from(look.last_row && formats(R::LastRow)),
            },
            cols: BandAxis {
                size: if look.no_v_band { 0 } else { size(&props.tbl_style_col_band_size, |tp| &tp.tbl_style_col_band_size) },
                skip_start: usize::from(look.first_col && formats(R::FirstCol)),
                skip_end: usize::from(look.last_col && formats(R::LastCol)),
            },
        }
    }

    /// The regions a cell is in, least specific first, each with the sides
    /// of the cell that lie on the region's outline (top, bottom, left,
    /// right); the other sides are edges between the region's cells.
    fn at(&self, at: CellPlace) -> Vec<(ooxml_wml::types::STTblStyleOverrideType, [bool; 4])> {
        use ooxml_wml::types::STTblStyleOverrideType::*;
        let (top, bottom) = (at.row_idx == 0, at.row_idx + 1 >= at.num_rows);
        let (left, right) = (at.col_idx == 0, at.col_idx + 1 >= at.num_cols);
        let header = self.look.first_row && at.row_idx < self.header_rows;
        let total = self.look.last_row && bottom && !header;
        let first_col = self.look.first_col && left;
        let last_col = self.look.last_col && right && !first_col;

        let mut regions = Vec::new();
        if let Some((band, first, last)) = self.rows.band(at.row_idx, at.num_rows) {
            regions.push((if band.is_multiple_of(2) { Band1Horz } else { Band2Horz }, [first, last, left, right]));
        }
        if let Some((band, first, last)) = self.cols.band(at.col_idx, at.num_cols) {
            regions.push((if band.is_multiple_of(2) { Band1Vert } else { Band2Vert }, [top, bottom, first, last]));
        }
        if first_col { regions.push((FirstCol, [top, bottom, true, true])); }
        if last_col { regions.push((LastCol, [top, bottom, true, true])); }
        if header { regions.push((FirstRow, [top, at.row_idx + 1 >= self.header_rows.min(at.num_rows), left, right])); }
        if total { regions.push((LastRow, [true, true, left, right])); }
        for (corner, here) in [(NwCell, header && first_col), (NeCell, header && last_col), (SwCell, total && first_col), (SeCell, total && last_col)] {
            if here { regions.push((corner, [true; 4])); }
        }
        regions
    }
}

/// The border edges a table style gives a cell, `(top, bottom, left, right)`.
/// For each edge the nearest source that names it decides. A source's
/// tcBorders draw the outline of what it formats (a region, or the whole
/// table for the style's own tcPr) with top, bottom, left and right, and the
/// edges between its cells with insideH and insideV (§17.7.6): this is how a
/// firstRow region draws the header separator under the header row.
/// Three-state per-edge overrides `(top, bottom, left, right)` keyed on element
/// PRESENCE: `None` = edge absent (inherit), `Some(None)` = explicit nil/none
/// (suppress), `Some(Some(edge))` = a drawn border. Produced by `edge_override`
/// / `resolve_conditional_cell_borders`, consumed by `extract_cell_borders`.
type EdgeOverrides = (
    Option<Option<CellBorderEdge>>,
    Option<Option<CellBorderEdge>>,
    Option<Option<CellBorderEdge>>,
    Option<Option<CellBorderEdge>>,
);

fn resolve_conditional_cell_borders(
    theme: &ThemeFonts,
    at: CellPlace,
    sources: &[StyleSource],
) -> EdgeOverrides {
    let is_top = at.row_idx == 0;
    let is_bottom = at.row_idx + 1 >= at.num_rows;
    let is_left = at.col_idx == 0;
    let is_right = at.col_idx + 1 >= at.num_cols;

    let (mut top, mut bottom, mut left, mut right): EdgeOverrides = (None, None, None, None);
    // Iterate least→most specific so later (more specific) sources overwrite.
    // A source that specifies an edge — drawn OR explicit-nil — records
    // Some(..) so the cell-resolution short-circuits the table default (a
    // firstRow region can thus explicitly REMOVE the header separator).
    for src in sources.iter().rev() {
        let [on_top, on_bottom, on_left, on_right] = src.outline;
        if let Some(b) = src.tc_pr.and_then(|tcp| tcp.tc_borders.as_ref()) {
            let start = || edge_override(theme, &b.left).or_else(|| edge_override(theme, &b.start));
            let end = || edge_override(theme, &b.right).or_else(|| edge_override(theme, &b.end));
            let pick = |outline: bool, edge: Option<Option<CellBorderEdge>>, inside: &Option<Box<ooxml_wml::types::CTBorder>>| {
                if outline { edge } else { edge_override(theme, inside) }
            };
            if let Some(v) = pick(on_top, edge_override(theme, &b.top), &b.inside_h) { top = Some(v); }
            if let Some(v) = pick(on_bottom, edge_override(theme, &b.bottom), &b.inside_h) { bottom = Some(v); }
            if let Some(v) = pick(on_left, start(), &b.inside_v) { left = Some(v); }
            if let Some(v) = pick(on_right, end(), &b.inside_v) { right = Some(v); }
        }
        // A region's tblBorders: the table's outer edges and insideH/V, for
        // the region's cells.
        if let Some(b) = src.region_borders {
            if is_top { if let Some(v) = edge_override(theme, &b.top) { top = Some(v); } }
            else if let Some(v) = edge_override(theme, &b.inside_h) { top = Some(v); }
            if is_bottom { if let Some(v) = edge_override(theme, &b.bottom) { bottom = Some(v); } }
            else if let Some(v) = edge_override(theme, &b.inside_h) { bottom = Some(v); }
            if is_left { if let Some(v) = edge_override(theme, &b.left).or_else(|| edge_override(theme, &b.start)) { left = Some(v); } }
            else if let Some(v) = edge_override(theme, &b.inside_v) { left = Some(v); }
            if is_right { if let Some(v) = edge_override(theme, &b.right).or_else(|| edge_override(theme, &b.end)) { right = Some(v); } }
            else if let Some(v) = edge_override(theme, &b.inside_v) { right = Some(v); }
        }
    }
    (top, bottom, left, right)
}

/// A table's rows, at any depth inside row-level content controls
/// (§17.5.2.30) and custom XML (§17.5.1.5). The parser's `rows()` returns only
/// direct rows, so rows wrapped in a control were not laid out.
pub(crate) fn table_rows(table: &ooxml_wml::types::Table) -> Vec<&ooxml_wml::types::CTRow> {
    fn collect<'a>(rows: &'a [ooxml_wml::types::RowContent], out: &mut Vec<&'a ooxml_wml::types::CTRow>) {
        use ooxml_wml::types::RowContent as R;
        for row in rows {
            match row {
                R::Tr(tr) => out.push(tr),
                R::Sdt(sdt) => {
                    if let Some(content) = &sdt.sdt_content {
                        collect(&content.rows, out);
                    }
                }
                R::CustomXml(c) => collect(&c.rows, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    collect(&table.rows, &mut out);
    out
}

/// The rows of `table` that are laid out: not a hidden one (§17.4.20).
/// Declared: the row goes whether or not its text is hidden too.
fn laid_out_rows(table: &ooxml_wml::types::Table) -> Vec<&ooxml_wml::types::CTRow> {
    let hidden = |r: &&ooxml_wml::types::CTRow| {
        r.row_properties
            .as_ref()
            .and_then(|p| crate::check_toggle(&p.hidden))
            .unwrap_or(false)
    };
    table_rows(table)
        .into_iter()
        .filter(|r| !hidden(r))
        .collect()
}

/// A row's cells, at any depth inside cell-level content controls
/// (§17.5.2.32) and custom XML (§17.5.1.4), up to [`MAX_ROW_CELLS`].
pub(crate) fn collect_row_cells(row: &ooxml_wml::types::CTRow) -> Vec<&ooxml_wml::types::TableCell> {
    fn collect<'a>(cells: &'a [ooxml_wml::types::CellContent], out: &mut Vec<&'a ooxml_wml::types::TableCell>) {
        use ooxml_wml::types::CellContent as C;
        for cell in cells {
            match cell {
                C::Tc(tc) => out.push(tc),
                C::Sdt(sdt) => {
                    if let Some(content) = &sdt.sdt_content {
                        collect(&content.cells, out);
                    }
                }
                C::CustomXml(c) => collect(&c.cells, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    collect(&row.cells, &mut out);
    out.truncate(MAX_ROW_CELLS);
    out
}

struct TableBorderEdges {
    top: Option<CellBorderEdge>,
    bottom: Option<CellBorderEdge>,
    left: Option<CellBorderEdge>,
    right: Option<CellBorderEdge>,
    inside_h: Option<CellBorderEdge>,
    inside_v: Option<CellBorderEdge>,
}

// `Some(edge)` for a real border, `None` for an explicit nil/none. Operates
// on a PRESENT element — the caller decides presence.
fn border_value(theme: &ThemeFonts, b: &ooxml_wml::types::CTBorder) -> Option<CellBorderEdge> {
    crate::wml::border::border_element_line(b, theme)
}

/// Which of a cell's edges (top, bottom, left, right) its own tcBorders set.
fn direct_cell_edges(cell: &ooxml_wml::types::TableCell) -> [bool; 4] {
    let Some(b) = cell.properties().and_then(|p| p.tc_borders.as_ref()) else { return [false; 4] };
    [
        b.top.is_some(),
        b.bottom.is_some(),
        b.left.is_some() || b.start.is_some(),
        b.right.is_some() || b.end.is_some(),
    ]
}

/// The border that shows where two cells' borders meet, as Office resolves
/// it ([MS-OI29500] §17.4.66; cell spacing is not modelled, so every shared
/// edge conflicts): a missing border yields to the other; a cell's own
/// border beats a table border; then the heavier border (width in eighths
/// of a point times its style's border number; dotted and dashed weigh 1);
/// then the style earlier on the precedence list; then the darker colour;
/// then the first in reading order (`a`). DEVIATION, declared: `nil` and
/// `none` both yield to the other border (Office shows nothing for `nil`).
fn stronger_border(a: Option<&CellBorderEdge>, a_direct: bool, b: Option<&CellBorderEdge>, b_direct: bool) -> Option<CellBorderEdge> {
    use crate::engine::border::LineStyle as S;
    let (a, b) = match (a, b) {
        (None, other) | (other, None) => return other.cloned(),
        (Some(a), Some(b)) => (a, b),
    };
    if a_direct != b_direct {
        return Some(if a_direct { a } else { b }.clone());
    }
    let weight = |e: &CellBorderEdge| match e.style {
        S::Dotted | S::Dashed => 1.0,
        // px → eighths of a point is ×6.
        style => (e.width_px * 6.0).round() * style.number(),
    };
    let rgb = |e: &CellBorderEdge| {
        let h = e.color.trim_start_matches('#');
        let ch = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(0) as i64;
        (ch(0), ch(2), ch(4))
    };
    let brightness = |e: &CellBorderEdge| {
        let (r, g, b) = rgb(e);
        (r + b + 2 * g, b + 2 * g, g)
    };
    let a_wins = weight(a).total_cmp(&weight(b))
        .then_with(|| (b.style as u8).cmp(&(a.style as u8)))
        .then_with(|| brightness(b).cmp(&brightness(a)))
        .is_ge();
    Some(if a_wins { a } else { b }.clone())
}

/// Resolve every shared cell edge to the one border that shows
/// (`stronger_border`): between neighbours in a row, and between a cell and
/// the cell below it when both cover the same grid columns. Both cells keep
/// the winner, so a row that starts a new page still draws its top. Declared:
/// cells whose grid columns only partly overlap keep their own edges. No edge
/// lies between the rows of a merged cell (§17.4.84). Declared, not measured:
/// at its sides each row's cell has its own edges, so where only some of them
/// name a border, only those rows draw it.
fn resolve_border_conflicts(rows: &mut [TableRowCache], direct: &[Vec<[bool; 4]>]) {
    const TOP: usize = 0;
    const BOTTOM: usize = 1;
    const LEFT: usize = 2;
    const RIGHT: usize = 3;
    for (r, row) in rows.iter_mut().enumerate() {
        for i in 1..row.cells.len() {
            let (l, rt) = (&row.cells[i - 1], &row.cells[i]);
            let won = stronger_border(
                l.border_right.as_ref(), direct[r][i - 1][RIGHT],
                rt.border_left.as_ref(), direct[r][i][LEFT],
            );
            row.cells[i - 1].border_right = won.clone();
            row.cells[i].border_left = won;
        }
    }
    for r in 1..rows.len() {
        let (upper, lower) = rows.split_at_mut(r);
        let upper = &mut upper[r - 1];
        let lower = &mut lower[0];
        for li in 0..lower.cells.len() {
            let l = &lower.cells[li];
            let Some(ui) = upper.cells.iter().position(|u| u.col_start == l.col_start && u.col_span == l.col_span) else { continue };
            if matches!(l.merge, CellMerge::Into { .. }) {
                upper.cells[ui].border_bottom = None;
                lower.cells[li].border_top = None;
                continue;
            }
            let won = stronger_border(
                upper.cells[ui].border_bottom.as_ref(), direct[r - 1][ui][BOTTOM],
                l.border_top.as_ref(), direct[r][li][TOP],
            );
            upper.cells[ui].border_bottom = won.clone();
            lower.cells[li].border_top = won;
        }
    }
}

/// How tall the horizontal borders of `rows` are, px ([`TableCache::borders_px`]),
/// their conflicts resolved. Each is as tall as the widest line any cell has
/// there is wide, all the parts of a double one included. Side borders add no
/// height. A row starts with the border above it and the table ends with the one
/// below its last row, in every compatibility mode, and where a page cuts the
/// table each part does the same (all measured in Word).
///
/// Declared, not measured: where a page cuts between two rows, both parts have
/// the border that stands between the rows uncut, whichever of the two names it;
/// a row cut inside has its own on every part; one of exact height holds the
/// border above it at the top of a page as anywhere; and cell spacing, which is
/// not modelled, gives the cells no borders of their own.
fn border_heights(rows: &[TableRowCache]) -> Vec<f64> {
    let mut heights = vec![0.0_f64; rows.len() + 1];
    for (r, row) in rows.iter().enumerate() {
        for cell in &row.cells {
            for (at, border) in [(r, &cell.border_top), (r + 1, &cell.border_bottom)] {
                heights[at] = heights[at].max(border.as_ref().map_or(0.0, CellBorderEdge::own_band_width));
            }
        }
    }
    heights
}

// Two-state (absent OR nil BOTH collapse to None). Correct for TABLE-level
// edges, where there is no further per-edge fallback below them.
fn border_to_edge(theme: &ThemeFonts, b: &Option<Box<ooxml_wml::types::CTBorder>>) -> Option<CellBorderEdge> {
    b.as_ref().and_then(|bd| border_value(theme, bd))
}

// Three-state edge resolution keyed on element PRESENCE (§17.4.66 tcBorders
// conflict rule 6 "the cell border always wins" over §17.4.39/§17.4.38
// tblBorders): a cell/region-specified edge — INCLUDING explicit nil/none —
// overrides the inherited table/style edge.
//   None            → element absent      : inherit
//   Some(None)      → present but nil/none : explicit suppression wins
//   Some(Some(edge))→ a real drawn border
fn edge_override(theme: &ThemeFonts, b: &Option<Box<ooxml_wml::types::CTBorder>>) -> Option<Option<CellBorderEdge>> {
    b.as_ref().map(|bd| border_value(theme, bd))
}

/// The table's own borders for a row: each edge from the row's table-level
/// exception (§17.4.39), else the table's tblBorders, else its style
/// hierarchy's (§17.4.38); the nearest that names the edge decides, a nil
/// there removing it.
fn extract_table_border_edges(
    theme: &ThemeFonts,
    props: &ooxml_wml::types::TableProperties,
    style: &TableStyle,
    exception: Option<&ooxml_wml::types::CTTblBorders>,
) -> TableBorderEdges {
    let mut e = TableBorderEdges { top: None, bottom: None, left: None, right: None, inside_h: None, inside_v: None };
    for b in style.tbl_prs().filter_map(|tp| tp.tbl_borders.as_deref()).chain(props.tbl_borders.as_deref()).chain(exception) {
        if let Some(v) = edge_override(theme, &b.top) { e.top = v; }
        if let Some(v) = edge_override(theme, &b.bottom) { e.bottom = v; }
        if let Some(v) = edge_override(theme, &b.left).or_else(|| edge_override(theme, &b.start)) { e.left = v; }
        if let Some(v) = edge_override(theme, &b.right).or_else(|| edge_override(theme, &b.end)) { e.right = v; }
        if let Some(v) = edge_override(theme, &b.inside_h) { e.inside_h = v; }
        if let Some(v) = edge_override(theme, &b.inside_v) { e.inside_v = v; }
    }
    e
}

#[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
fn extract_cell_borders(
    theme: &ThemeFonts,
    cell: &ooxml_wml::types::TableCell,
    table_borders: &TableBorderEdges,
    cond: &EdgeOverrides,
    row_idx: usize,
    cell_idx: usize,
    num_rows: usize,
    num_cols: usize,
) -> (Option<CellBorderEdge>, Option<CellBorderEdge>, Option<CellBorderEdge>, Option<CellBorderEdge>) {
    let tcb = cell.properties()
        .and_then(|p| p.tc_borders.as_ref());

    // Precedence per §17.4.66/§17.4.39 rules 5-6: a direct cell edge — drawn OR
    // explicit-nil — always wins; then the conditional tblStylePr region edge;
    // then the table/style default. `resolve` collapses the three-state cell &
    // region overrides against the two-state table default.
    let resolve = |cell_ov: Option<Option<CellBorderEdge>>,
                   region_ov: &Option<Option<CellBorderEdge>>,
                   table: Option<CellBorderEdge>| -> Option<CellBorderEdge> {
        match cell_ov {
            Some(v) => v,                                  // cell present: drawn or nil-suppressed
            None => match region_ov {
                Some(v) => v.clone(),                      // region present: drawn or nil-suppressed
                None => table,                             // both absent: table/style default
            },
        }
    };

    let top = resolve(
        tcb.and_then(|b| edge_override(theme, &b.top)), &cond.0,
        if row_idx == 0 { table_borders.top.clone() } else { table_borders.inside_h.clone() });
    // saturating_sub: a malformed table can declare ZERO grid columns while
    // still carrying cells (corpus: tdf104713_undefinedStyles.docx ships an
    // empty tblGrid) — `0 - 1` underflow-panics in debug and wraps in release.
    // The degenerate read "index 0 is also last" yields the OUTER border,
    // which is the sane rendering for a sole cell.
    let bottom = resolve(
        tcb.and_then(|b| edge_override(theme, &b.bottom)), &cond.1,
        if row_idx == num_rows.saturating_sub(1) { table_borders.bottom.clone() } else { table_borders.inside_h.clone() });
    let left = resolve(
        tcb.and_then(|b| edge_override(theme, &b.left).or_else(|| edge_override(theme, &b.start))), &cond.2,
        if cell_idx == 0 { table_borders.left.clone() } else { table_borders.inside_v.clone() });
    let right = resolve(
        tcb.and_then(|b| edge_override(theme, &b.right).or_else(|| edge_override(theme, &b.end))), &cond.3,
        if cell_idx == num_cols.saturating_sub(1) { table_borders.right.clone() } else { table_borders.inside_v.clone() });

    (top, bottom, left, right)
}

#[cfg(test)]
mod tests {
    use super::{
        build_table_meta, layout_table, CellBorderEdge, CellMerge, CellVAlign, TableCache,
        TableCellCache, TableHost, TableRowCache,
    };
    use crate::engine::fonts::{FontCache, ThemeFonts};
    use crate::engine::fragment::Block;
    use crate::wml::numbering::ListCounters;
    use crate::wml::select::{extract_range_impl, ParaCapture, ParaLocation, ParaMeta, TextPos};
    use crate::wml::table_grid::{grid_span_columns, MAX_GRID_COLUMNS};
    use ooxml_wml::ext::StyleContext;
    use ooxml_wml::types::{
        BlockContent, CTBorder, CTRow, CTTblBorders, CTTcBorders, CellContent, Paragraph,
        ParagraphContent, RowContent, Run, RunContent, STBorder, STJcTable, Table, TableCell,
        TableCellProperties, TableGrid, TableGridColumn, TableProperties, Text,
    };
    use std::collections::HashMap;

    fn text_para(s: &str) -> Paragraph {
        Paragraph {
            paragraph_content: vec![ParagraphContent::R(Box::new(Run {
                run_content: vec![RunContent::T(Box::new(Text {
                    text: Some(s.to_string()),
                    ..Default::default()
                }))],
                ..Default::default()
            }))],
            ..Default::default()
        }
    }

    fn cell_with(blocks: Vec<BlockContent>) -> CellContent {
        CellContent::Tc(Box::new(TableCell {
            block_content: blocks,
            ..Default::default()
        }))
    }

    fn one_row(cells: Vec<CellContent>) -> RowContent {
        RowContent::Tr(Box::new(CTRow {
            cells,
            ..Default::default()
        }))
    }

    fn table_of(cols: usize, rows: Vec<RowContent>) -> Table {
        Table {
            range_markup: Vec::new(),
            table_properties: Box::new(TableProperties::default()),
            tbl_grid: Box::new(TableGrid {
                grid_col: (0..cols).map(|_| TableGridColumn::default()).collect(),
                ..Default::default()
            }),
            rows,
            extra_children: Vec::new(),
        }
    }

    /// Recursively gather every run's text from a fragment block tree.
    fn collect_all_text(blocks: &[Block]) -> String {
        let mut out = String::new();
        for b in blocks {
            match b {
                Block::Para(p) => {
                    for r in &p.runs {
                        out.push_str(&r.text);
                    }
                }
                Block::Table(t) => {
                    for row in &t.rows {
                        for c in &row.cells {
                            out.push_str(&collect_all_text(&c.blocks));
                        }
                    }
                }
            }
        }
        out
    }

    // Nested-table fix — a paragraph inside a NESTED table must NOT be silently dropped on
    // copy. The outer table is 1×1; its single cell holds a body paragraph
    // ("OUTER") followed by a nested 1×2 table ("NA" | "NB"). The nested cells'
    // inner (row, cell) coordinates would overwrite the outer coordinates —
    // mis-routing "NA" into the outer cell and DROPPING "NB" (out of the 1-cell
    // outer grid). The fix captures nested-cell paragraphs as BODY fallback so
    // their text still copies (as body text, not in-grid — a documented v1 limit).
    #[test]
    fn nested_table_cell_text_is_not_dropped() {
        let inner = table_of(
            2,
            vec![one_row(vec![
                cell_with(vec![BlockContent::P(Box::new(text_para("NA")))]),
                cell_with(vec![BlockContent::P(Box::new(text_para("NB")))]),
            ])],
        );
        let outer = table_of(
            1,
            vec![one_row(vec![cell_with(vec![
                BlockContent::P(Box::new(text_para("OUTER"))),
                BlockContent::Tbl(Box::new(inner)),
            ])])],
        );

        let font_cache = FontCache::new();
        let style_ctx = StyleContext::default();
        let theme_fonts = ThemeFonts::empty();
        let numbering_levels = HashMap::new();
        let mut list_counters = ListCounters::default();

        let mut sink: Vec<ParaMeta> = Vec::new();
        let mut tables = HashMap::new();
        let mut cap = ParaCapture {
            first: 0,
            paras: &mut sink,
            tables: &mut tables,
            location: ParaLocation::TableCell { sec: 0, block: 0, row: 0, cell: 0 },
            nested: false,
        };
        layout_table(
            TableHost::Story,
            &font_cache,
            &outer,
            400.0,
            &style_ctx,
            None,
            48.0,
            &theme_fonts,
            &numbering_levels,
            &mut list_counters,
            Some(&mut cap),
        )
        .expect("layout_table");

        // The nested-cell paragraphs are captured as BODY fallback (not TableCell).
        let nested_text: String = sink
            .iter()
            .filter(|m| matches!(m.location, ParaLocation::Body { .. }))
            .map(|m| m.logical_text.clone())
            .collect();
        assert!(
            nested_text.contains("NA") && nested_text.contains("NB"),
            "nested-cell text must survive as body fallback: {:?}",
            sink.iter()
                .map(|m| (m.logical_text.clone(), format!("{:?}", m.location)))
                .collect::<Vec<_>>()
        );

        // End-to-end: extraction over the full range emits every text (nothing lost).
        let last = sink.len() as u32 - 1;
        let end_byte = sink.last().map(|m| m.logical_text.len() as u32).unwrap_or(0);
        let frag = extract_range_impl(&sink, &tables, TextPos::new(0, 0), TextPos::new(last, end_byte));
        let all = collect_all_text(&frag.blocks);
        assert!(
            all.contains("OUTER") && all.contains("NA") && all.contains("NB"),
            "extraction dropped nested-table text: {:?}",
            all
        );
    }

    // `build_table_meta` reads rowspan from the merge and captures fill +
    // border. Row 0 starts the merge, row 1 ends it.
    #[test]
    fn build_table_meta_reads_vmerge_rowspan_and_captures_borders() {
        let border = CellBorderEdge { color: "#123456".to_string(), width_px: 2.0, ..Default::default() };
        let cell = |merge: CellMerge, fill: Option<&str>| TableCellCache {
            blocks: Vec::new(),
            col_start: 0,
            col_span: 1,
            x_px: 0.0,
            width_px: 100.0,
            fill_color: fill.map(str::to_string),
            v_align: CellVAlign::Top,
            flow: Default::default(),
            turned: None,
            merge,
            no_height: false,
            border_top: Some(border.clone()),
            border_bottom: Some(border.clone()),
            border_left: Some(border.clone()),
            border_right: Some(border.clone()),
            diagonals: None,
            mar_top: 0.0,
            mar_bottom: 0.0,
            mar_left: 0.0,
            mar_right: 0.0,
            float_layout: None,
        };
        let cache = TableCache {
            col_widths_px: vec![100.0],
            rows: vec![
                TableRowCache {
                    cells: vec![cell(CellMerge::From { last: 1 }, Some("#FF0000"))],
                    height_px: 20.0,
                    own_height_px: 20.0,
                    exact: false,
                    min_height_px: 0.0,
                    cant_split: false,
                    alignment: STJcTable::Start,
                    indent_px: 0.0,
                },
                TableRowCache {
                    cells: vec![cell(CellMerge::Into { row: 0, cell: 0 }, None)],
                    height_px: 20.0,
                    own_height_px: 20.0,
                    exact: false,
                    min_height_px: 0.0,
                    cant_split: false,
                    alignment: STJcTable::Start,
                    indent_px: 0.0,
                },
            ],
            rtl: false,
            header_rows: 0,
            borders_px: vec![0.0; 3],
            floating: None,
            moved: (0.0, 0.0),
        };

        let meta = build_table_meta(&cache);
        assert_eq!(meta.rows.len(), 2);

        let anchor = &meta.rows[0].cells[0];
        assert_eq!(anchor.rowspan, 2, "anchor absorbs the continuation cell");
        assert!(!anchor.v_merged_away);
        assert_eq!(anchor.fill.as_deref(), Some("#FF0000"));
        // borders = [top, right, bottom, left]; each edge captured.
        let top = anchor.borders[0].as_ref().expect("top border captured");
        assert_eq!(top.style, "single");
        assert_eq!(top.color, "#123456");
        assert_eq!(top.width_px, 2.0);

        let cont = &meta.rows[1].cells[0];
        assert_eq!(cont.rowspan, 1, "a v_merged_away continuation is rowspan 1");
        assert!(cont.v_merged_away);
    }

    // §17.4.66 conflict rule 6 "the cell border
    // always wins" — an explicit `<w:tcBorders>` edge set to nil/none on a cell
    // SUPPRESSES the inherited table border rather than falling through to it.
    // cell[0] sets top=nil over a fully single-bordered table → its resolved top
    // must be None; the adjacent cell[1] with NO tcBorders still inherits the
    // table's top. Pre-fix `border_to_edge(nil)` returned None and the `.or_else`
    // chain re-inherited the table single, so cell[0].border_top was Some(single)
    // and this `is_none()` assert panicked.
    #[test]
    fn cell_nil_tcborder_suppresses_inherited_table_border() {
        // CTBorder has no Default derive (its `value` is a non-Default enum), so
        // build one explicitly. Fields are the wml-styling set the suite builds with.
        fn ctb(value: STBorder) -> Box<CTBorder> {
            Box::new(CTBorder {
                value,
                color: Some("000000".to_string()),
                theme_color: None,
                theme_tint: None,
                theme_shade: None,
                size: Some(4),
                space: None,
                shadow: None,
                frame: None,
            })
        }
        let single = || Some(ctb(STBorder::Single));

        // Direct table borders: full single on every edge (no style needed).
        let props = TableProperties {
            tbl_borders: Some(Box::new(CTTblBorders {
                top: single(), bottom: single(), left: single(), right: single(),
                inside_h: single(), inside_v: single(),
                ..Default::default()
            })),
            ..Default::default()
        };

        // cell[0]: explicit top=nil (suppress). cell[1]: no tcBorders (inherit).
        let suppressed = CellContent::Tc(Box::new(TableCell {
            cell_properties: Some(Box::new(TableCellProperties {
                tc_borders: Some(Box::new(CTTcBorders {
                    top: Some(ctb(STBorder::Nil)),
                    ..Default::default()
                })),
                ..Default::default()
            })),
            block_content: vec![BlockContent::P(Box::new(text_para("a")))],
            ..Default::default()
        }));
        let inherit = cell_with(vec![BlockContent::P(Box::new(text_para("b")))]);

        let table = Table {
            range_markup: Vec::new(),
            table_properties: Box::new(props),
            tbl_grid: Box::new(TableGrid {
                grid_col: (0..2).map(|_| TableGridColumn::default()).collect(),
                ..Default::default()
            }),
            rows: vec![one_row(vec![suppressed, inherit])],
            extra_children: Vec::new(),
        };

        let font_cache = FontCache::new();
        let style_ctx = StyleContext::default();
        let theme_fonts = ThemeFonts::empty();
        let numbering_levels = HashMap::new();
        let mut list_counters = ListCounters::default();
        let cache = layout_table(
            TableHost::Story,
            &font_cache, &table, 400.0, &style_ctx, None, 48.0,
            &theme_fonts, &numbering_levels, &mut list_counters, None,
        )
        .expect("layout_table");

        let c0 = &cache.rows[0].cells[0];
        assert!(
            c0.border_top.is_none(),
            "explicit tcBorders top=nil must suppress the inherited table top border",
        );
        // The un-overridden edges of cell[0] still inherit the table single…
        assert!(c0.border_left.is_some(), "cell[0]'s non-nil left edge still inherits the table border");
        // …and the adjacent cell WITHOUT any tcBorders keeps the table top (control).
        let c1 = &cache.rows[0].cells[1];
        assert!(
            c1.border_top.is_some(),
            "adjacent cell without tcBorders must keep the inherited table top border",
        );
    }

    /// Build a one-row table whose second cell carries `<w:gridSpan w:val=…>`.
    fn table_with_grid_span(grid_cols: usize, span: i64) -> Table {
        let spanned = CellContent::Tc(Box::new(TableCell {
            block_content: vec![BlockContent::P(Box::new(text_para("B")))],
            cell_properties: Some(Box::new(TableCellProperties {
                grid_span: Some(Box::new(ooxml_wml::types::CTDecimalNumber { value: span })),
                ..Default::default()
            })),
            ..Default::default()
        }));
        let first = cell_with(vec![BlockContent::P(Box::new(text_para("A")))]);
        table_of(grid_cols, vec![one_row(vec![first, spanned])])
    }

    fn lay_out(table: &Table) -> TableCache {
        let font_cache = FontCache::new();
        let style_ctx = StyleContext::default();
        let theme_fonts = ThemeFonts::empty();
        let numbering_levels = HashMap::new();
        let mut list_counters = ListCounters::default();
        layout_table(
            TableHost::Story,
            &font_cache, table, 400.0, &style_ctx, None, 48.0,
            &theme_fonts, &numbering_levels, &mut list_counters, None,
        )
        .expect("layout_table must not fail")
    }

    /// `<w:gridSpan w:val="-1"/>` (§17.4.17), a verified crash vector.
    /// `gs.value as usize` turned `-1` into
    /// `usize::MAX`, and `col_idx + col_span` panicked with "attempt to add with
    /// overflow" (debug) / inverted the slice to `[1..0]` (release) on merely
    /// OPENING the document. §17.4.17's own omitted-element rule supplies the
    /// answer: a value the spec gives no meaning is treated as an absent
    /// element, i.e. one grid column.
    #[test]
    fn non_positive_grid_span_falls_back_to_the_omitted_element_default() {
        for span in [-1i64, 0, i64::MIN] {
            let cache = lay_out(&table_with_grid_span(2, span));
            let cells = &cache.rows[0].cells;
            assert_eq!(cells.len(), 2, "gridSpan={span}: both cells must survive");
            assert_eq!(cells[1].col_span, 1, "gridSpan={span} spans one column (§17.4.17 default)");
            assert_eq!(cells[1].col_start, 1);
            assert!(
                (cells[1].width_px - cells[0].width_px).abs() < 1e-9,
                "gridSpan={span}: {} must match the un-spanned control {}",
                cells[1].width_px, cells[0].width_px,
            );
        }
    }

    /// The wasm32 half of the same bug. A span wider than `usize` is
    /// schema-valid (ST_DecimalNumber is `xsd:integer`), and `usize` is 32 BITS
    /// on the shipping target, so `i64 as usize` truncated: `w:val="4294967295"`
    /// wrapped `1 + span` to 0 and inverted the slice. The bound is applied to
    /// the signed value BEFORE any cast, so on every target width the grid
    /// grows to its cap and no further, and the cell spans what is left of it.
    #[test]
    fn grid_span_wider_than_usize_is_bounded_before_the_cast() {
        // 2-column grid, cell 1 starts at column 1.
        for span in [4_294_967_295i64, 4_294_967_296, i64::MAX] {
            assert_eq!(grid_span_columns(Some(span), 1), 1, "span={span}");
            let cache = lay_out(&table_with_grid_span(2, span));
            let cells = &cache.rows[0].cells;
            assert_eq!(cache.col_widths_px.len(), MAX_GRID_COLUMNS, "span={span}: the grid stops at its cap");
            assert_eq!(cells[1].col_span, MAX_GRID_COLUMNS - 1, "span={span} bounded by the grid");
            assert!(cells[1].width_px.is_finite() && cells[1].width_px > 0.0);
        }
    }

    /// The §17.4.17 case that is LEGAL: *"If the number of grid units
    /// specified by the val attribute exceeds the size of the table grid, then
    /// the table grid shall be augmented as needed to create the number of grid
    /// columns required."* The grid grows, and the cell covers every column it
    /// asked for.
    #[test]
    fn over_wide_grid_span_augments_the_grid() {
        let cache = lay_out(&table_with_grid_span(4, 9));
        let cells = &cache.rows[0].cells;
        let rest: f64 = cache.col_widths_px[1..].iter().sum();
        assert_eq!(cache.col_widths_px.len(), 10, "a column for the first cell and nine for the second");
        assert_eq!(cells[1].col_start, 1);
        assert_eq!(cells[1].col_span, 9);
        assert!(
            (cells[1].width_px - rest).abs() < 1e-9,
            "spanned width {} must be the grid after the first column, {rest}",
            cells[1].width_px,
        );
    }

    /// Ordinary spans are untouched: an absent element and every in-grid value
    /// resolve to exactly what the document asked for.
    #[test]
    fn ordinary_grid_spans_pass_through_unbounded() {
        assert_eq!(grid_span_columns(None, 4), 1, "absent ⇒ one (§17.4.17)");
        for span in 1i64..=4 {
            assert_eq!(grid_span_columns(Some(span), 4), span as usize);
        }
        // Even a zero-column remainder yields a non-empty (if zero-width) span
        // rather than an inverted range.
        assert_eq!(grid_span_columns(Some(3), 0), 1);
    }
}
