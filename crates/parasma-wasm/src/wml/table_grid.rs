//! The table grid (ECMA-376 §17.4.48): the columns a table's cells are placed
//! on, and their widths.
//!
//! The stored grid is Word's own last layout, which Word recomputes: it reads
//! a `gridCol` width only in a fixed table, for a column no cell's preferred
//! width sizes, and sizes an autofit table from its cells' preferred widths
//! and content (measured). DEVIATION, declared: content is not measured yet,
//! so an autofit table keeps a usable `gridCol` width, even where a cell's
//! preferred width disagrees with it, in place of Word's content sizing. What
//! the stored grid lacks is built from the rows: columns for rows that need
//! more than it has (§17.4.17), and widths for columns saved without one
//! (§17.4.16), from the preferred widths of the cells and skipped columns over
//! them (§17.4.71, §17.4.86, §17.4.85), else from an even share of what is left.
//! The widths are then fitted to the width the table is laid out in
//! ([`GridSpace`]).

use std::ops::Range;

use ooxml_wml::ext::CellExt;
use ooxml_wml::types::{CTRow, CTTblWidth, STTblWidth, Table, TableCell, TableProperties};

use crate::engine::units::twips_to_px;
use crate::wml::table::collect_row_cells;

pub(crate) const PX_PER_TWIP: f64 = 96.0 / 1440.0;

/// The most columns a grid is augmented to. §17.4.17 sets no bound (a span is
/// any integer, §17.18.10), but a grid sized by `gridSpan="4294967295"` cannot
/// be built. DEVIATION, declared: past this bound a row's cells get no more
/// columns; a span that reaches it covers the columns up to it, and a cell that
/// starts beyond it has no width. 63 is the most columns Word gives a table it
/// builds (its Insert Table dialog takes 1 to 63); what Word does on opening a
/// wider grid is not measured. A stored grid wider than this keeps every column.
pub(crate) const MAX_GRID_COLUMNS: usize = 63;

/// A table measurement (§17.4.87 CT_TblWidth), read by its lexical form
/// first and its type second (§17.18.90).
pub(crate) enum TblWidth {
    /// A length, in px.
    Px(f64),
    /// A share of the extent the property is measured against.
    Fraction(f64),
    Auto,
    /// Zero, whatever the width says.
    Nil,
}

/// Read a table measurement. A value with a percent sign is a percentage
/// and a value with a unit is that length, whatever the type says; a bare
/// number is fiftieths of a percent for `pct` and twentieths of a point for
/// `dxa` or no type. A missing width is 0; an unreadable one is `Auto`.
pub(crate) fn tbl_width(w: &CTTblWidth) -> TblWidth {
    const TWIPS_PER_UNIT: [(&str, f64); 6] =
        [("mm", 1440.0 / 25.4), ("cm", 1440.0 / 2.54), ("in", 1440.0), ("pt", 20.0), ("pc", 240.0), ("pi", 240.0)];
    if matches!(w.r#type, Some(STTblWidth::Nil)) {
        return TblWidth::Nil;
    }
    let raw = w.width.as_deref().map_or("0", str::trim);
    let number = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite());
    if let Some(pct) = raw.strip_suffix('%') {
        return number(pct).map_or(TblWidth::Auto, |p| TblWidth::Fraction(p / 100.0));
    }
    for (unit, twips) in TWIPS_PER_UNIT {
        if let Some(n) = raw.strip_suffix(unit) {
            return number(n).map_or(TblWidth::Auto, |n| TblWidth::Px(n * twips * PX_PER_TWIP));
        }
    }
    match (number(raw), w.r#type) {
        (Some(n), Some(STTblWidth::Pct)) => TblWidth::Fraction(n / 5000.0),
        (Some(n), Some(STTblWidth::Dxa) | None) => TblWidth::Px(n * PX_PER_TWIP),
        _ => TblWidth::Auto,
    }
}

/// A preferred width (§17.4.87) in px, a percentage as a share of `whole`.
/// `None` for `auto` and `nil`, and for a length too large for an f64.
fn preferred_px(w: &CTTblWidth, whole: f64) -> Option<f64> {
    match tbl_width(w) {
        TblWidth::Px(px) => Some(px),
        TblWidth::Fraction(f) => Some(f * whole),
        TblWidth::Auto | TblWidth::Nil => None,
    }
    .filter(|px| px.is_finite())
}

/// How many grid columns a cell occupies, from `<w:gridSpan w:val="…">`
/// (§17.4.17) and the number of grid columns still available at the cell's
/// start position.
///
/// **The spec does not bound this value.** `@w:val` is `ST_DecimalNumber`
/// (§17.18.10): *"This simple type specifies that its contents contain a whole
/// decimal number (positive or negative) … a restriction of the W3C XML Schema
/// integer datatype"* — signed and, being `xsd:integer`, arbitrary-precision.
/// So no clamp of the value itself is grounded in ECMA-376, and none is applied
/// here: the only bound is the grid's size, which [`resolve_grid`] caps at
/// [`MAX_GRID_COLUMNS`] (declared there). Two document-supplied shapes still
/// cannot be laid out as written, and each gets the policy the clause itself
/// supplies:
///
/// * **Non-positive (`0`, `-1`)** — schema-valid, but §17.4.17 gives it no
///   meaning as a span count. The clause states its own fallback for a cell
///   that declares nothing: *"If this element is omitted, then the number of
///   grid units spanned by this cell shall be assumed to be one."* A value the
///   spec cannot interpret is therefore treated exactly as an absent element —
///   one column. (`CT_DecimalNumber/@val` is `use="required"`, so the grounding
///   is the prose, not an attribute default.) Note this is NOT a saturating
///   clamp of `-1` to `1`: it is the documented omitted-element rule.
///   Before this, `gs.value as usize` turned `-1` into `usize::MAX` and the
///   caller's `col_idx + col_span` panicked on merely OPENING the document.
///
/// * **Larger than the grid** — this one is LEGAL and must not be rewritten:
///   *"If the number of grid units specified by the val attribute exceeds the
///   size of the table grid, then the table grid shall be augmented as needed
///   to create the number of grid columns required."* [`resolve_grid`] asks
///   with `usize::MAX` columns available to learn the span as written, then
///   augments the grid, up to its cap. Past the cap the cell spans the grid
///   columns that exist from where it starts. The bound is applied to the
///   SIGNED value before any cast, because `i64 as usize` truncates to 32 bits
///   on wasm32: `w:val="4294967295"` would otherwise wrap `1 + span` to 0 and
///   invert the slice range.
pub(crate) fn grid_span_columns(val: Option<i64>, remaining_grid_columns: usize) -> usize {
    // §17.4.17 omitted-element rule, reused for values the spec gives no meaning.
    let requested = match val {
        Some(v) if v >= 1 => v,
        _ => return 1,
    };
    // Bound by the real grid. `try_from` (not `as`) so a value wider than
    // `usize` — schema-valid, and only 32 bits wide on wasm32 — saturates
    // upward into the ceiling instead of wrapping to something small.
    let ceiling = remaining_grid_columns.max(1);
    usize::try_from(requested).unwrap_or(usize::MAX).min(ceiling)
}

/// Where a cell sits on the grid: its first column and how many it spans.
#[derive(Clone, Copy)]
pub(crate) struct CellSlot {
    pub(crate) col: usize,
    pub(crate) span: usize,
}

impl CellSlot {
    /// The grid columns the cell covers, of a grid `grid_len` wide: none for a
    /// cell past a grid that could grow no further.
    pub(crate) fn columns(&self, grid_len: usize) -> Range<usize> {
        self.col..self.col.saturating_add(self.span).min(grid_len)
    }
}

/// What a row covers on the grid, read once: the columns it leaves empty
/// before its first cell (§17.4.15 gridBefore), a slot per cell (§17.4.17
/// gridSpan), and the columns it leaves empty after its last (§17.4.14
/// gridAfter).
pub(crate) struct RowShape {
    pub(crate) before: usize,
    pub(crate) cells: Vec<CellSlot>,
    pub(crate) after: usize,
}

/// The resolved grid: one width per column, px, as many columns as the widest
/// row needs, and each row's shape on it.
pub(crate) struct TableGrid {
    pub(crate) widths_px: Vec<f64>,
    pub(crate) rows: Vec<RowShape>,
}

/// What a table's grid is fitted to.
pub(crate) struct GridSpace {
    /// The text width the table sits in, px: its column's for a body table,
    /// the page's for a header or footer, its cell's for a nested table.
    pub(crate) text_width: f64,
    /// The table's default left and right cell margins together (§17.4.42), px.
    pub(crate) side_margins: f64,
    /// §17.4.50 tblInd, px.
    pub(crate) indent: f64,
    /// §17.4.52 tblLayout: the table is fixed, not autofit.
    pub(crate) fixed: bool,
}

impl GridSpace {
    /// The width Word lays the table out in: the text width in
    /// compatibilityMode 15, and the text width plus the table's two default
    /// side cell margins below it (measured in mode 14, with the default 108
    /// twentieths of a point). DEVIATION, declared: the lower modes, and a
    /// document that names none, are taken to be mode 14, and margins other
    /// than the default are added as they are; neither is measured.
    fn available(&self) -> f64 {
        if crate::LEGACY_LAYOUT.with(|c| c.get()) { self.text_width + self.side_margins } else { self.text_width }
    }
}

/// Build the grid `rows` are placed on (§17.4.48), in `space`.
///
/// The column count is the most any row needs: its skipped columns before its
/// cells plus its cells' spans (§17.4.17, §17.18.87 "the grid is dynamically
/// increased"), up to [`MAX_GRID_COLUMNS`]. A gridBefore that leaves no column
/// of the grid the cells need is ignored (§17.4.15), and so is a gridAfter the
/// grid has no room for (§17.4.14); neither adds columns.
///
/// Widths, grid first: a `gridCol` with a positive width keeps it. The other
/// columns (saved without a width, at 0, or added) are unsized. Then, row by
/// row, every preferred width over unsized columns (a row's wBefore, each
/// cell's tcW, its wAfter) gives them, in equal parts, what it asks beyond the
/// sized columns it also covers, when it asks for more. A later row sees the
/// columns an earlier one sized. What is still unsized shares what is left
/// ([`share_unsized_columns`]). Last, the widths are fitted to the available
/// width ([`GridSpace::available`]): a fixed table's columns take their cells'
/// preferred widths over this grid, and grow to a wider preferred table width
/// (§17.4.63); an autofit table's grid is scaled to its preferred table width,
/// up or down, or, without one, down into the available width less its
/// indent.
pub(crate) fn resolve_grid(
    table: &Table,
    props: &TableProperties,
    rows: &[&CTRow],
    space: &GridSpace,
) -> TableGrid {
    // §17.4.16: a gridCol saved with no width was saved at 0. A column at 0,
    // or whose width does not read as twentieths of a point, is unsized.
    let mut widths: Vec<Option<f64>> = table.tbl_grid.grid_col.iter()
        .map(|gc| gc.width.as_deref().and_then(|w| w.parse::<i64>().ok()).filter(|w| *w > 0).map(twips_to_px))
        .collect();
    let row_cells: Vec<_> = rows.iter().map(|r| collect_row_cells(r)).collect();
    let span_of = |cell: &&ooxml_wml::types::TableCell| cell.properties().and_then(|p| p.grid_span.as_ref()).map(|gs| gs.value);
    let count = |n: Option<&ooxml_wml::types::CTDecimalNumber>| n.and_then(|n| usize::try_from(n.value).ok()).unwrap_or(0);

    // The grid the stored columns and the cells' spans as written need.
    let grown = |need: usize| widths.len().max(need.min(MAX_GRID_COLUMNS));
    let cells_need: Vec<usize> = row_cells.iter()
        .map(|cells| cells.iter().fold(0usize, |n, c| n.saturating_add(grid_span_columns(span_of(c), usize::MAX))))
        .collect();
    let cells_grid = grown(cells_need.iter().copied().max().unwrap_or(0));
    let befores: Vec<usize> = rows.iter()
        .map(|r| count(r.row_properties.as_ref().and_then(|p| p.grid_before.as_deref())))
        .map(|before| if before < cells_grid { before } else { 0 })
        .collect();
    let cols = grown(befores.iter().zip(&cells_need).map(|(b, n)| b.saturating_add(*n)).max().unwrap_or(0));
    widths.resize(cols, None);

    let shapes: Vec<RowShape> = rows.iter().zip(&row_cells).zip(&befores).map(|((row, cells), &before)| {
        let mut col = before;
        let cells: Vec<CellSlot> = cells.iter().map(|c| {
            let slot = CellSlot { col, span: grid_span_columns(span_of(c), cols - col) };
            col = slot.columns(cols).end;
            slot
        }).collect();
        let after = Some(count(row.row_properties.as_ref().and_then(|p| p.grid_after.as_deref())))
            .filter(|after| *after <= cols - col)
            .unwrap_or(0);
        RowShape { before, cells, after }
    }).collect();

    // §17.4.63: a positive preferred table width is the table's target, a
    // percentage being a share of the available width (DEVIATION, declared:
    // that below mode 15 the share includes the side margins is read from
    // Word-saved files, not measured). A width of 0, `auto` or `nil` is no
    // preference, not a table of width 0: the table then sizes from its grid.
    let avail = space.available();
    let preferred = props.tbl_w.as_deref().and_then(|w| preferred_px(w, avail)).filter(|px| *px > 0.0);
    // §17.4.71: a pct tcW is a share of the table's width. §17.4.86, §17.4.85:
    // a pct wBefore or wAfter is a share of the text width.
    let table_width = preferred.unwrap_or(avail);
    for ((row, cells), shape) in rows.iter().zip(&row_cells).zip(&shapes) {
        let tr_pr = row.row_properties.as_ref();
        size_from_preference(&mut widths, 0..shape.before, tr_pr.and_then(|p| p.w_before.as_deref()), space.text_width);
        for (cell, slot) in cells.iter().zip(&shape.cells) {
            size_from_preference(&mut widths, slot.columns(cols), cell.properties().and_then(|p| p.tc_w.as_deref()), table_width);
        }
        let end = shape.cells.last().map_or(shape.before, |slot| slot.columns(cols).end);
        size_from_preference(&mut widths, end..end + shape.after, tr_pr.and_then(|p| p.w_after.as_deref()), space.text_width);
    }
    share_unsized_columns(&mut widths, table_width);
    let built: Vec<f64> = widths.into_iter().map(|w| w.unwrap_or(0.0)).collect();
    let scaled = |widths: Vec<f64>, to: f64, total: f64| -> Vec<f64> {
        let scale = to / total;
        widths.into_iter().map(|w| w * scale).collect()
    };

    let widths_px = if space.fixed {
        // §17.4.52, §17.18.87 fixed: a column takes its cells' preferred width
        // and the grid sizes only a column no tcW sizes. A table wider than
        // the text keeps its width and runs past the margin (measured). It
        // grows to a wider preferred table width, in proportion. DEVIATION,
        // declared: that growth is read from a Word-saved file, and the
        // spec's guidance to shrink the columns into a narrower tblW is not
        // followed; neither is measured.
        let widths: Vec<f64> = column_preferences(&row_cells, &shapes, cols, table_width).into_iter()
            .zip(built)
            .map(|(pref, built)| pref.unwrap_or(built))
            .collect();
        let total: f64 = widths.iter().sum();
        match preferred {
            Some(target) if target > total && total > 0.0 => scaled(widths, target, total),
            _ => widths,
        }
    } else {
        // Autofit, grid first (the module doc's deviation): a preferred table
        // width scales the grid to it, up or down. Without one, a grid wider
        // than the available width less the table's indent (§17.4.50) is
        // scaled down into it. DEVIATION, declared: Word shrinks an autofit
        // table's columns towards their content's minimums, not in proportion
        // (measured); that the indent narrows the width is read from
        // Word-saved files, not measured. An indent that leaves no width does
        // not narrow it.
        let total: f64 = built.iter().sum();
        let fit = Some(avail - space.indent).filter(|w| *w > 0.0).unwrap_or(avail);
        match preferred {
            Some(target) if total > 0.0 => scaled(built, target, total),
            _ if total > fit => scaled(built, fit, total),
            _ => built,
        }
    };
    TableGrid { widths_px, rows: shapes }
}

/// Each grid column's preferred width from its cells' tcW (§17.4.71), px, a
/// percentage being a share of `whole`: the widest asked by a cell in that
/// column alone, as §17.18.87's guidance keeps the widest where rows
/// disagree. Then a cell spanning columns of which only one has no preferred
/// width gives it what the cell asks beyond the others, when it asks for
/// more, until no column changes. Declared: neither rule is measured in
/// Word, and a spanning cell over two or more such columns sizes none of
/// them, so they keep the grid's widths.
fn column_preferences(row_cells: &[Vec<&TableCell>], shapes: &[RowShape], cols: usize, whole: f64) -> Vec<Option<f64>> {
    let asks: Vec<(Range<usize>, f64)> = row_cells.iter().zip(shapes)
        .flat_map(|(cells, shape)| cells.iter().zip(&shape.cells))
        .filter_map(|(cell, slot)| {
            let want = cell.properties().and_then(|p| p.tc_w.as_deref()).and_then(|w| preferred_px(w, whole))?;
            Some((slot.columns(cols), want)).filter(|(span, want)| !span.is_empty() && *want > 0.0)
        })
        .collect();
    let mut prefs: Vec<Option<f64>> = vec![None; cols];
    for (span, want) in asks.iter().filter(|(span, _)| span.len() == 1) {
        let pref = &mut prefs[span.start];
        *pref = Some(pref.map_or(*want, |have| have.max(*want)));
    }
    loop {
        let mut changed = false;
        for (span, want) in asks.iter().filter(|(span, _)| span.len() > 1) {
            let mut open = span.clone().filter(|&c| prefs[c].is_none());
            if let (Some(col), None) = (open.next(), open.next()) {
                let rest = want - span.clone().filter_map(|c| prefs[c]).sum::<f64>();
                if rest > 0.0 {
                    prefs[col] = Some(rest);
                    changed = true;
                }
            }
        }
        if !changed {
            return prefs;
        }
    }
}

/// Size the unsized columns among `cols` from a preferred width over all of
/// them: each takes an equal part of what the width asks beyond the sized
/// columns' widths, when it asks for more. A percentage is a share of `whole`.
fn size_from_preference(widths: &mut [Option<f64>], cols: Range<usize>, pref: Option<&CTTblWidth>, whole: f64) {
    let Some(want) = pref.and_then(|w| preferred_px(w, whole)) else { return };
    let cols = &mut widths[cols];
    let to_size = cols.iter().filter(|w| w.is_none()).count();
    if to_size == 0 {
        return;
    }
    let share = (want - cols.iter().flatten().sum::<f64>()) / to_size as f64;
    if share > 0.0 {
        cols.iter_mut().filter(|w| w.is_none()).for_each(|w| *w = Some(share));
    }
}

/// The width of each column that neither the grid nor any preference sized:
/// an equal part of what the sized columns leave of `whole` (the table's
/// width), or, when they leave nothing, an equal part of `whole` itself; the
/// grid is then scaled to fit.
///
/// DEVIATION, declared: an even split. Word sizes a column it must size
/// itself (an empty or all-zero `tblGrid` and no `tcW`) by its content
/// (measured), and content is not measured here yet.
fn share_unsized_columns(widths: &mut [Option<f64>], whole: f64) {
    let to_size = widths.iter().filter(|w| w.is_none()).count();
    if to_size == 0 {
        return;
    }
    let left = whole - widths.iter().flatten().sum::<f64>();
    let share = if left > 0.0 { left / to_size as f64 } else { whole / widths.len() as f64 };
    widths.iter_mut().filter(|w| w.is_none()).for_each(|w| *w = Some(share));
}
