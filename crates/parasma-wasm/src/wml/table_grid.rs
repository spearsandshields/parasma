//! The table grid (ECMA-376 §17.4.48): the columns a table's cells are placed
//! on, and their widths.
//!
//! The columns are built from the rows ([`resolve_grid`]): those the stored
//! grid has, and those a row needs beyond them (§17.4.17). Their widths are
//! solved from what each column prefers and what its cells' content needs
//! ([`solve_widths`]), as Word does on every layout: the stored grid is only
//! its own last result. It is read for a column that nothing else sizes, in a
//! fixed table where no tcW does (measured), in an autofit table where no
//! cell stands in the column alone (declared: not measured).

use std::ops::Range;

use ooxml_wml::ext::CellExt;
use ooxml_wml::types::{CTRow, CTTblWidth, STTblWidth, Table, TableProperties};

use crate::engine::units::twips_to_px;
use crate::wml::content_width::ContentWidth;
use crate::wml::table::collect_row_cells;

pub(crate) const PX_PER_TWIP: f64 = 96.0 / 1440.0;

/// The most columns a grid is augmented to. §17.4.17 sets no bound (a span is
/// any integer, §17.18.10), but a grid sized by `gridSpan="4294967295"` cannot
/// be built. DEVIATION, declared: past this bound a row's cells get no more
/// columns; a span that reaches it covers the columns up to it, and a cell that
/// starts beyond it has no width. 63 is the most columns Word gives a table it
/// builds (its Insert Table dialog takes 1 to 63); what Word does on opening a
/// wider grid is not measured. A stored grid wider than this keeps its columns, up
/// to [`MAX_ROW_CELLS`].
pub(crate) const MAX_GRID_COLUMNS: usize = 63;

/// The most columns of a stored grid, and the most cells of a row, that are read.
/// DEVIATION, declared: the rest of them is not shown. The columns of a grid cost
/// each cell that spans them, and a thousand on a page have less than a pixel each.
pub(crate) const MAX_ROW_CELLS: usize = 1024;

/// A table measurement (§17.4.87 CT_TblWidth), read by its lexical form
/// first and its type second (§17.18.90).
#[derive(Clone, Copy)]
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
#[derive(Clone, Copy, PartialEq, Eq)]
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
    before: SkippedColumns,
    pub(crate) cells: Vec<CellSlot>,
    after: SkippedColumns,
}

/// Columns a row leaves empty, and their preferred width (§17.4.86 wBefore,
/// §17.4.85 wAfter).
struct SkippedColumns {
    cols: Range<usize>,
    width: TblWidth,
}

/// What a table is laid out in. It can float (`wml::floating_table`) in all but
/// a [`Story`](Self::Story).
#[derive(Clone, Copy)]
pub(crate) enum TableHost {
    /// The text of the body, a header or a footer.
    Page,
    /// The text of a note or a text box.
    Story,
    /// A cell of another table, itself laid out as fixed or as autofit.
    Cell { fixed: bool },
}

/// How a table's columns are sized (§17.4.52 tblLayout).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TableLayout {
    /// By their preferred widths alone, which may run past the margin.
    Fixed,
    /// By their preferred widths and their content, within the table's room.
    Autofit,
    /// The same, but past its room where words too long for it need that.
    GrowingAutofit,
}

/// How a table's columns are sized, and what beside the text width it has
/// for them.
pub(crate) struct TableFit {
    layout: TableLayout,
    /// What the table may take beyond the text width, px.
    beyond_text: f64,
    /// §17.4.50 tblInd, px.
    indent: f64,
}

impl TableFit {
    /// The fit of a table in `host` whose tblLayout is `fixed` or autofit,
    /// with its default left and right cell margins together (§17.4.42) and
    /// its indent (§17.4.50), both px.
    ///
    /// A table nested in a fixed table is fixed whatever its own tblLayout
    /// (measured). Below compatibilityMode 15 a table may take its two side
    /// margins beyond the text width (measured in mode 14, with the default
    /// 108 twentieths of a point); a nested table may not in any mode
    /// (measured). DEVIATION, declared: the lower modes, and a document that
    /// names none, are taken to be mode 14, and margins other than the
    /// default count as they are; neither is measured.
    pub(crate) fn new(host: TableHost, fixed: bool, side_margins: f64, indent: f64) -> Self {
        Self {
            layout: match host {
                TableHost::Cell { fixed: true } => TableLayout::Fixed,
                _ if fixed => TableLayout::Fixed,
                _ if crate::GROW_AUTOFIT.with(|c| c.get()) => TableLayout::GrowingAutofit,
                _ => TableLayout::Autofit,
            },
            beyond_text: if crate::legacy_layout() && !matches!(host, TableHost::Cell { .. }) { side_margins } else { 0.0 },
            indent,
        }
    }

    pub(crate) fn is_fixed(&self) -> bool {
        self.layout == TableLayout::Fixed
    }
}

/// What a cell asks of the grid columns it covers.
struct CellAsk {
    cols: Range<usize>,
    /// §17.4.71 tcW.
    width: TblWidth,
    /// §17.4.29 noWrap.
    no_wrap: bool,
}

/// A table's columns: what each row covers of them, and what sizes them.
pub(crate) struct TableGrid {
    pub(crate) rows: Vec<RowShape>,
    fit: TableFit,
    /// §17.4.63 tblW.
    width: TblWidth,
    /// Each column's gridCol width (§17.4.16), px: `None` for one saved at 0,
    /// or without a width that reads as twentieths of a point, or added here.
    stored: Vec<Option<f64>>,
    /// What each cell asks, row by row.
    cells: Vec<CellAsk>,
}

/// Build the grid `rows` are placed on (§17.4.48).
///
/// The column count is the most any row needs: its skipped columns before its
/// cells plus its cells' spans (§17.4.17, §17.18.87 "the grid is dynamically
/// increased"), up to [`MAX_GRID_COLUMNS`]. A gridBefore that leaves no column
/// of the grid the cells need is ignored (§17.4.15), and so is a gridAfter the
/// grid has no room for (§17.4.14); neither adds columns.
pub(crate) fn resolve_grid(table: &Table, props: &TableProperties, rows: &[&CTRow], fit: TableFit) -> TableGrid {
    let mut stored: Vec<Option<f64>> = table.tbl_grid.grid_col.iter()
        .take(MAX_ROW_CELLS)
        .map(|gc| gc.width.as_deref().and_then(|w| w.parse::<i64>().ok()).filter(|w| *w > 0).map(twips_to_px))
        .collect();
    let row_cells: Vec<_> = rows.iter().map(|r| collect_row_cells(r)).collect();
    let span_of = |cell: &&ooxml_wml::types::TableCell| cell.properties().and_then(|p| p.grid_span.as_ref()).map(|gs| gs.value);
    let count = |n: Option<&ooxml_wml::types::CTDecimalNumber>| n.and_then(|n| usize::try_from(n.value).ok()).unwrap_or(0);

    // The grid the stored columns and the cells' spans as written need.
    let grown = |need: usize| stored.len().max(need.min(MAX_GRID_COLUMNS));
    let cells_need: Vec<usize> = row_cells.iter()
        .map(|cells| cells.iter().fold(0usize, |n, c| n.saturating_add(grid_span_columns(span_of(c), usize::MAX))))
        .collect();
    let cells_grid = grown(cells_need.iter().copied().max().unwrap_or(0));
    let befores: Vec<usize> = rows.iter()
        .map(|r| count(r.row_properties.as_ref().and_then(|p| p.grid_before.as_deref())))
        .map(|before| if before < cells_grid { before } else { 0 })
        .collect();
    let cols = grown(befores.iter().zip(&cells_need).map(|(b, n)| b.saturating_add(*n)).max().unwrap_or(0));
    stored.resize(cols, None);

    let width = |w: Option<&CTTblWidth>| w.map_or(TblWidth::Auto, tbl_width);
    let mut asks = Vec::new();
    let shapes: Vec<RowShape> = rows.iter().zip(&row_cells).zip(&befores).map(|((row, cells), &before)| {
        let tr_pr = row.row_properties.as_ref();
        let mut col = before;
        let slots: Vec<CellSlot> = cells.iter().map(|c| {
            let slot = CellSlot { col, span: grid_span_columns(span_of(c), cols - col) };
            col = slot.columns(cols).end;
            asks.push(CellAsk {
                cols: slot.columns(cols),
                width: width(c.properties().and_then(|p| p.tc_w.as_deref())),
                no_wrap: c.properties().and_then(|p| crate::check_toggle(&p.no_wrap)).unwrap_or(false),
            });
            slot
        }).collect();
        let after = Some(count(tr_pr.and_then(|p| p.grid_after.as_deref())))
            .filter(|after| *after <= cols - col)
            .unwrap_or(0);
        RowShape {
            before: SkippedColumns { cols: 0..before, width: width(tr_pr.and_then(|p| p.w_before.as_deref())) },
            cells: slots,
            after: SkippedColumns { cols: col..col + after, width: width(tr_pr.and_then(|p| p.w_after.as_deref())) },
        }
    }).collect();
    TableGrid { rows: shapes, fit, width: width(props.tbl_w.as_deref()), stored, cells: asks }
}

impl TableGrid {
    /// The columns' widths, px, in text `text_width` wide, with `contents`
    /// what each cell needs, row by row.
    pub(crate) fn widths(&self, text_width: f64, contents: &[ContentWidth]) -> Vec<f64> {
        self.solve(self.fit.layout, text_width, contents)
    }

    /// The widths to lay the cells out at before what they need is known:
    /// those of a fixed table, so final for one, and for an autofit table
    /// that its cells' preferred widths suit.
    pub(crate) fn provisional_widths(&self, text_width: f64) -> Vec<f64> {
        self.solve(TableLayout::Fixed, text_width, &[])
    }

    /// The width the table needs of a cell it is nested in: at the least its
    /// columns' minimums, at the most its preferred length, or else what they
    /// would take. Declared: not measured, for a fixed table neither, and a
    /// percentage, a share of a width not known yet, counts for nothing; the
    /// table's indent (§17.4.50) is not counted.
    pub(crate) fn content(&self, contents: &[ContentWidth]) -> ContentWidth {
        let columns = self.columns(self.fit.layout, 0.0, 0.0, contents);
        let min = columns.iter().map(|c| c.content.min).sum();
        let max = Preference::read(self.width, 0.0)
            .map_or_else(|| columns.iter().map(ColumnNeed::natural).sum(), Preference::px);
        ContentWidth { min, max: f64::max(max, min) }
    }

    fn solve(&self, layout: TableLayout, text_width: f64, contents: &[ContentWidth]) -> Vec<f64> {
        let available = (text_width + self.fit.beyond_text).max(0.0);
        // §17.4.63: a percentage is a share of the available width, whatever
        // the indent (measured). A width of 0, `auto` or `nil` is none.
        let target = Preference::read(self.width, available).map(Preference::px);
        // §17.4.71: a tcW percentage is a share of the table's width.
        // §17.4.86, §17.4.85: a wBefore or wAfter one is of the text width.
        let columns = self.columns(layout, target.unwrap_or(available), text_width, contents);
        solve_widths(&columns, layout, available, self.fit.indent, target)
    }

    /// What sizes each column, a tcW percentage being a share of `whole` and a
    /// wBefore or wAfter one of `text_width`.
    ///
    /// A column prefers the widest tcW of the cells in it alone (measured).
    /// Then a cell spanning columns of which only one has no preferred width
    /// gives it what its tcW asks beyond the others, until no column changes;
    /// one over two or more such columns sizes none of them (measured). Skipped
    /// columns' widths count as a spanning cell's. Last, a fixed table's column
    /// prefers its gridCol (measured). Declared: only the rules marked are
    /// measured.
    ///
    /// A column's content is that of the cells in it alone, then widened for
    /// the cells spanning it, the narrowest spans first: what one needs beyond
    /// its columns is shared in proportion to their preferred widths, or else
    /// to their content's. Declared: not measured.
    fn columns(&self, layout: TableLayout, whole: f64, text_width: f64, contents: &[ContentWidth]) -> Vec<ColumnNeed> {
        let mut preferred: Vec<Option<Preference>> = vec![None; self.stored.len()];
        for cell in self.cells.iter().filter(|c| c.cols.len() == 1) {
            let have = &mut preferred[cell.cols.start];
            let want = Preference::read(cell.width, whole);
            if want.map(Preference::px) > have.map(Preference::px) {
                *have = want;
            }
        }
        let spanning = self.cells.iter().filter(|c| c.cols.len() > 1).map(|c| (&c.cols, Preference::read(c.width, whole)));
        let skipped = self.rows.iter().flat_map(|r| [&r.before, &r.after]).map(|s| (&s.cols, Preference::read(s.width, text_width)));
        let over: Vec<(&Range<usize>, f64)> = spanning.chain(skipped)
            .filter_map(|(cols, want)| Some((cols, want?.px())))
            .collect();
        loop {
            let mut changed = false;
            for (cols, want) in &over {
                let mut open = (*cols).clone().filter(|&c| preferred[c].is_none());
                if let (Some(col), None) = (open.next(), open.next()) {
                    let rest = want - preferred[(*cols).clone()].iter().flatten().map(|p| p.px()).sum::<f64>();
                    if rest > 0.0 {
                        preferred[col] = Some(Preference::Length(rest));
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let mut alone: Vec<Option<ContentWidth>> = vec![None; self.stored.len()];
        let mut spanning = Vec::new();
        for (cell, content) in self.cells.iter().zip(contents) {
            // §17.4.29: without a preferred length, content that does not wrap
            // is one unbreakable line. Declared: with one, §17.4.29 keeps it
            // until the other columns are at their minimums, which is not done.
            let wraps = !cell.no_wrap || matches!(Preference::read(cell.width, whole), Some(Preference::Length(_)));
            let content = if wraps { *content } else { ContentWidth { min: content.max, ..*content } };
            match cell.cols.len() {
                0 => {}
                1 => {
                    let col = &mut alone[cell.cols.start];
                    *col = Some(col.map_or(content, |c| c.or_wider(content)));
                }
                _ => spanning.push((&cell.cols, content)),
            }
        }
        let mut columns: Vec<ColumnNeed> = preferred.into_iter().zip(alone).zip(&self.stored).map(|((preferred, alone), stored)| ColumnNeed {
            preferred: preferred.or(stored.filter(|_| layout == TableLayout::Fixed).map(Preference::Length)),
            content: alone.unwrap_or(ContentWidth { min: 0.0, max: stored.unwrap_or(0.0) }),
        }).collect();
        spanning.sort_by_key(|(cols, _)| cols.len());
        for (cols, need) in spanning {
            let under = &mut columns[cols.clone()];
            let weights: Vec<f64> = under.iter().map(|c| c.preferred.map_or(c.content.max.max(1.0), Preference::px)).collect();
            let weight: f64 = weights.iter().sum();
            let more = |have: f64, need: f64| (need - have).max(0.0);
            let more_min = more(under.iter().map(|c| c.content.min).sum(), need.min);
            let more_max = more(under.iter().map(|c| c.content.max).sum(), need.max);
            for (column, w) in under.iter_mut().zip(weights) {
                column.content.min += more_min * w / weight;
                column.content.max += more_max * w / weight;
            }
        }
        columns
    }
}

/// A column's preferred width, px: never 0, which is no preference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Preference {
    Length(f64),
    /// A percentage, already taken of the table's width. An autofit table
    /// serves these before any other width.
    Share(f64),
}

impl Preference {
    /// `width` as a preference, a percentage being a share of `whole`. `None`
    /// for `auto` and `nil`, and for what does not come to a positive length.
    fn read(width: TblWidth, whole: f64) -> Option<Self> {
        match width {
            TblWidth::Px(px) => Some(Self::Length(px)),
            TblWidth::Fraction(f) => Some(Self::Share(f * whole)),
            TblWidth::Auto | TblWidth::Nil => None,
        }
        .filter(|p| p.px() > 0.0 && p.px().is_finite())
    }

    fn px(self) -> f64 {
        match self {
            Self::Length(px) | Self::Share(px) => px,
        }
    }
}

/// What sizes one column.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnNeed {
    pub(crate) preferred: Option<Preference>,
    /// The least and the most its cells' content needs, margins included.
    pub(crate) content: ContentWidth,
}

impl ColumnNeed {
    /// The width the column takes where there is room: its preferred width,
    /// else all its content can use, but never less than its content needs.
    fn natural(&self) -> f64 {
        self.preferred.map_or(self.content.max, Preference::px).max(self.content.min)
    }
}

/// The widest an autofit table grows for its words, px: 22 inches, the widest
/// Word lets a table be set. Declared: Word stops somewhere between 841 and
/// 1672 pt (measured); where is not known.
const WIDEST_GROWN_TABLE_PX: f64 = 22.0 * 96.0;

/// The columns' widths, px, in a table laid out as `layout` in `available` px,
/// `indent` px from their start, with the preferred width `target` if it has
/// one (§17.4.63). Every rule not marked declared is measured in Word.
///
/// A fixed table's columns take their preferred widths, whether or not they
/// fit. Declared: one without shares evenly what the others leave, or gets an
/// even part of the whole when they leave nothing. A preferred table width
/// then scales them all, up or down.
///
/// An autofit table's room is its preferred width, or else the available width
/// less its indent, which widens it when negative. Declared: an indent that
/// leaves nothing is ignored. Within it:
///
/// 1. Minimums past the room are scaled down to it, or kept by a table that
///    grows, up to [`WIDEST_GROWN_TABLE_PX`].
/// 2. Percentages are served first ([`serve_shares`]).
/// 3. The other columns take their natural widths, or, past what is left,
///    each its minimum and the same part of what it would take beyond it.
/// 4. A table with a preferred width fills it, and one whose columns all
///    prefer percentages fills its room. Declared: columns with no preferred
///    width take all the slack, in proportion to their widths; this is read
///    from Word-saved files. Without such a column they all scale.
pub(crate) fn solve_widths(columns: &[ColumnNeed], layout: TableLayout, available: f64, indent: f64, target: Option<f64>) -> Vec<f64> {
    let all: Vec<usize> = (0..columns.len()).collect();
    if layout == TableLayout::Fixed {
        let whole = target.unwrap_or(available);
        let sized: f64 = columns.iter().filter_map(|c| c.preferred).map(Preference::px).sum();
        let open = columns.iter().filter(|c| c.preferred.is_none()).count();
        let share = if sized < whole { (whole - sized) / open as f64 } else { whole / columns.len() as f64 };
        let mut widths: Vec<f64> = columns.iter().map(|c| c.preferred.map_or(share, Preference::px)).collect();
        if let Some(target) = target {
            scale_to(&mut widths, &all, target);
        }
        return widths;
    }

    let room = target.unwrap_or_else(|| Some(available - indent).filter(|w| *w > 0.0).unwrap_or(available));
    let least = |cols: &[usize]| cols.iter().map(|&c| columns[c].content.min).sum::<f64>();
    let minimum = least(&all);
    if minimum > room {
        let limit = if layout == TableLayout::GrowingAutofit { room.max(WIDEST_GROWN_TABLE_PX) } else { room };
        let mut widths: Vec<f64> = columns.iter().map(|c| c.content.min).collect();
        scale_to(&mut widths, &all, minimum.min(limit));
        return widths;
    }

    let mut widths: Vec<f64> = columns.iter().map(ColumnNeed::natural).collect();
    let (shares, others): (Vec<usize>, Vec<usize>) = all.iter().partition(|&&c| matches!(columns[c].preferred, Some(Preference::Share(_))));
    let (least_others, natural) = (least(&others), others.iter().map(|&c| widths[c]).sum::<f64>());
    let left = room - serve_shares(&mut widths, columns, &shares, (room - least_others).max(0.0));
    if natural > left && natural > least_others {
        let part = ((left - least_others) / (natural - least_others)).max(0.0);
        for &c in &others {
            let min = columns[c].content.min;
            widths[c] = min + (widths[c] - min) * part;
        }
        return widths;
    }
    let total: f64 = widths.iter().sum();
    let fill = target.or(Some(room).filter(|_| others.is_empty())).unwrap_or(total);
    if fill > total {
        let open: Vec<usize> = all.iter().copied().filter(|&c| columns[c].preferred.is_none()).collect();
        if open.is_empty() {
            scale_to(&mut widths, &all, fill);
        } else {
            let open_width: f64 = open.iter().map(|&c| widths[c]).sum();
            scale_to(&mut widths, &open, open_width + (fill - total));
        }
    }
    widths
}

/// Give the columns `shares`, which prefer percentages, their widths out of
/// `room` px, which holds their minimums, and return what they take together.
/// In column order each gets its share or what is left of the room (measured).
/// One below its minimum is raised to it, and the others give that up in equal
/// parts (measured), from left to right, so that what one cannot give without
/// going below its own minimum falls to those after it (declared: read from a
/// Word-saved file).
fn serve_shares(widths: &mut [f64], columns: &[ColumnNeed], shares: &[usize], room: f64) -> f64 {
    let mut left = room;
    let mut short = 0.0;
    for &c in shares {
        let min = columns[c].content.min;
        let share = columns[c].preferred.map_or(0.0, Preference::px).min(left);
        left -= share;
        short += (min - share).max(0.0);
        widths[c] = share.max(min);
    }
    short -= left;
    let spare = |widths: &[f64], c: usize| widths[c] - columns[c].content.min;
    let mut givers: Vec<usize> = shares.iter().copied().filter(|&c| spare(widths, c) > 0.0).collect();
    while short > 0.0 && !givers.is_empty() {
        for (i, &c) in givers.iter().enumerate() {
            let gives = (short / (givers.len() - i) as f64).min(spare(widths, c));
            widths[c] -= gives;
            short -= gives;
        }
        givers.retain(|&c| spare(widths, c) > 0.0);
    }
    shares.iter().map(|&c| widths[c]).sum()
}

/// Scale the widths of `columns` in proportion, to `total` px together: in
/// equal parts when they have none.
fn scale_to(widths: &mut [f64], columns: &[usize], total: f64) {
    let have: f64 = columns.iter().map(|&c| widths[c]).sum();
    for &c in columns {
        widths[c] = if have > 0.0 { widths[c] * (total / have) } else { total / columns.len() as f64 };
    }
}
