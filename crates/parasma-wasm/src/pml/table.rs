//! A table on a slide (`a:tbl`, §21.1.3.13, in a `p:graphicFrame`, §19.3.1.21): where its cells
//! and their texts stand, and the lines between them. What its style says of a cell is in
//! [`super::table_styles`].
//!
//! The frame says where its upper left corner is. Its columns are as wide as `a:gridCol` says
//! (§21.1.3.2), and its rows at least as high as `a:tr@h` does (§21.1.3.18): a row grows until the
//! text of its cells has room, and those below it move down, as in PowerPoint.
//!
//! Declared: a table without `gridCol@w` or `tr@h`, which the schema asks for, is not read. A
//! text whose letters run past the side of its cell is not cut off there (`tcPr@horzOverflow`).

use std::ops::Range;
use std::rc::Rc;

use ooxml_dml::types::{CTTable, CTTableCell, CTTableCellProperties, CTTextBodyProperties, LineProperties};

use crate::engine::border::EdgeSide;
use crate::engine::fonts::FontCache;
use crate::engine::geom::Insets;
use crate::engine::shape::{explicit_fill, themed_line, SchemeColor, ShapeFill, ShapeOutline, ShapePaint};
use crate::engine::text_body::{read_blank_too, resolve_scheme_color, text_anchor, text_quarter, BodyParagraph, Flow, Quarter, VAnchor, WrapMode};
use crate::engine::text_lines::{lay, Room};
use crate::engine::transform::{Mat, Transform, Xywh};
use crate::engine::units::{emu_to_px, EMU_PER_PX};

use super::deck::Slide;
use super::inherit::{of_cell, rules, EM_LINE};
use super::table_styles::{CellStyle, Look, Says, Side, TableStyles, PARTS};

/// The margins of a cell that names none, EMU: 0.1 inch at its sides, 0.05 inch above and below
/// (`tcPr@marL/@marR/@marT/@marB`, §21.1.3.17).
const DEFAULT_MAR_LR_EMU: i64 = 91_440;
const DEFAULT_MAR_TB_EMU: i64 = 45_720;

/// A table in its place on the slide.
#[derive(Debug, Clone)]
pub(crate) struct SlideTable {
    /// The box that its cells take, px.
    pub frame: Xywh,
    /// What is drawn there under them.
    pub behind: ShapePaint,
    pub cells: Vec<TableCell>,
    /// The lines between and round the cells, and across them, which lie over all their fills.
    pub lines: Vec<TableLine>,
}

impl SlideTable {
    /// The cell at a point of the slide, by its place in `cells`.
    pub(super) fn cell_at(&self, x: f64, y: f64) -> Option<usize> {
        self.cells.iter().position(|cell| x >= cell.x && x < cell.x + cell.w && y >= cell.y && y < cell.y + cell.h)
    }
}

/// A cell, or several that are merged into one: its box, its fill and its text.
#[derive(Debug, Clone)]
pub(crate) struct TableCell {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub fill: Option<ShapeFill>,
    /// Where its text is laid, upright, and what the lines of that cover.
    pub room: Room,
    pub covers: Xywh,
    /// Where its text lands: on its end where the cell says so.
    pub turn: Mat,
    pub paragraphs: Vec<BodyParagraph>,
}

impl TableCell {
    pub(crate) fn frame(&self) -> Xywh {
        (self.x, self.y, self.w, self.h)
    }
}

/// A straight line of a table, px.
#[derive(Debug, Clone)]
pub(crate) struct TableLine {
    pub from: (f64, f64),
    pub to: (f64, f64),
    /// The side of a cell that it is on, for one of parallel strokes.
    pub side: EdgeSide,
    pub line: Rc<ShapeOutline>,
}

impl TableLine {
    /// The box that it is drawn in. Parallel strokes take at least five pixels.
    pub(super) fn bounds(&self) -> Xywh {
        let ((x0, y0), (x1, y1)) = (self.from, self.to);
        let reach = self.line.width_px.max(5.0);
        (x0.min(x1) - reach, y0.min(y1) - reach, (x1 - x0).abs() + 2.0 * reach, (y1 - y0).abs() + 2.0 * reach)
    }
}

/// The table `t` in a frame whose corner is `at` and that is `room` wide, EMU.
pub(super) fn build_slide_table(t: &CTTable, at: (i64, i64), room: i64, styles: &TableStyles, slide: &Slide, fonts: &FontCache) -> SlideTable {
    let pr = t.tbl_pr.as_deref();
    let scheme: SchemeColor = &|v| resolve_scheme_color(v, &slide.theme);
    let look = Look::of(pr, styles, (t.tr.len(), t.tbl_grid.grid_col.len()), slide.layout.master.format.as_deref(), scheme);

    // Where its columns begin, and where the last one ends. Guessed: in a table that runs from
    // right to left (`tblPr@rtl`) all is mirrored, the sides that lines name as well.
    // Guessed too: columns without a width, which the schema requires, share what the others
    // leave of the frame.
    let grid = &t.tbl_grid.grid_col;
    let given = grid.iter().fold(0_i64, |sum, column| sum.saturating_add(emu(&column.width)));
    let lacking = grid.iter().filter(|column| column.width.is_empty()).count() as i64;
    let share = room.saturating_sub(given).max(0) / lacking.max(1);
    let mut columns = vec![0];
    let mut wide = 0_i64;
    for column in grid {
        wide = wide.saturating_add(if column.width.is_empty() { share } else { emu(&column.width) });
        columns.push(wide);
    }
    let is_rtl = pr.and_then(|pr| pr.rtl).unwrap_or(false);
    let x = |col: usize| emu_to_px(at.0.saturating_add(if is_rtl { wide - columns[col] } else { columns[col] }));

    let mut claims = Vec::new();
    let drafts: Vec<Draft> = spans(t).into_iter().map(|span| {
        let style = look.cell((span.rows.clone(), span.cols.clone()));
        claim_edges(&span, &style, scheme, &mut claims);
        let own = span.cell.tc_pr.as_deref();
        let across = |line: Option<&LineProperties>, side| own_line(line, scheme).or_else(|| Some(style.line(side)?.1)).flatten();
        let (near, far) = (x(span.cols.start), x(span.cols.end));
        let (stands, wide) = (Stands::of(own), (far - near).abs());
        let (text, is_blank) = span.cell.tx_body.as_deref().map_or((Vec::new(), true), |text| {
            read_blank_too(&text.p, &rules(None, slide), &of_cell(text, style.text(), slide), &slide.theme, fonts)
        });
        Draft {
            left: near.min(far),
            wide,
            high: stands.height(&text, wide, fonts),
            stands,
            fill: match own.and_then(|own| own.fill_properties.as_deref()) {
                Some(fill) => explicit_fill(fill, scheme),
                None => style.fill(),
            },
            falling: across(own.and_then(|own| own.ln_tl_to_br.as_deref()), Side::Falling),
            rising: across(own.and_then(|own| own.ln_bl_to_tr.as_deref()), Side::Rising),
            text: if is_blank { Vec::new() } else { text },
            rows: span.rows,
        }
    }).collect();

    // Where its rows begin, and where the last one ends. Guessed: what a cell over several rows
    // lacks goes to the last of them.
    let mut ending = vec![Vec::new(); t.tr.len()];
    for cell in &drafts {
        ending[cell.rows.end - 1].push(cell);
    }
    let mut rows = vec![at.1];
    for (row, tr) in t.tr.iter().enumerate() {
        let least = rows[row].saturating_add(emu(&tr.height));
        rows.push(ending[row].iter().map(|cell| rows[cell.rows.start].saturating_add(cell.high)).fold(least, i64::max));
    }
    let y = |row: usize| emu_to_px(rows[row]);

    let mut lines: Vec<TableLine> = settle(claims).into_iter().filter_map(|Claim { is_upright, rail, along, line, .. }| {
        Some(match is_upright {
            true => TableLine { from: (x(rail), y(along.start)), to: (x(rail), y(along.end)), side: EdgeSide::Left, line: line? },
            false => TableLine { from: (x(along.start), y(rail)), to: (x(along.end), y(rail)), side: EdgeSide::Top, line: line? },
        })
    }).collect();
    let cells = drafts.into_iter().map(|Draft { rows, left: x, wide: w, stands, fill, falling, rising, text, .. }| {
        let (top, foot) = (y(rows.start), y(rows.end));
        let across = [(falling, (x, top), (x + w, foot)), (rising, (x, foot), (x + w, top))];
        lines.extend(across.into_iter().filter_map(|(line, from, to)| Some(TableLine { from, to, side: EdgeSide::Top, line: line? })));
        let (room, turn) = stands.room((x, top, w, foot - top));
        TableCell { x, y: top, w, h: foot - top, fill, covers: lay(&text, &room, fonts).covered, room, turn, paragraphs: text }
    });
    let cells = cells.collect();
    let frame = (x(0).min(x(columns.len() - 1)), y(0), emu_to_px(wide), y(t.tr.len()) - y(0));
    SlideTable { frame, behind: look.behind(), cells, lines }
}

/// A length in EMU (`ST_Coordinate`, §20.1.10.16), 0 for one that is below that or no number.
fn emu(own: &str) -> i64 {
    own.trim().parse().unwrap_or(0).max(0)
}

/// A cell in its columns, before the rows have their places.
struct Draft {
    rows: Range<usize>,
    left: f64,
    wide: f64,
    /// How high its text needs it to be, EMU.
    high: i64,
    stands: Stands,
    fill: Option<ShapeFill>,
    falling: Option<Rc<ShapeOutline>>,
    rising: Option<Rc<ShapeOutline>>,
    text: Vec<BodyParagraph>,
}

// ─── Merged cells ──────────────────────────────────────────────────────────────

/// The rows and columns that a cell takes, those of the cells that are merged into it among them.
struct Span<'t> {
    rows: Range<usize>,
    cols: Range<usize>,
    cell: &'t CTTableCell,
    /// The cells in the last place of its first row and in the first place of its last row.
    right: &'t CTTableCell,
    foot: &'t CTTableCell,
}

/// The cells of `t` (§21.1.3.16), but for those that are merged into the one before them
/// (`@hMerge`) or above them (`@vMerge`).
///
/// These marks say what is merged, as the numbers `@gridSpan` and `@rowSpan` say it once more.
/// But a cell stands after all the columns that a `@gridSpan` before it takes, for files that
/// leave the cells out that are merged. A mark that has nothing to be merged into is a cell of
/// its own, and those that stand past the last column are left out.
fn spans(t: &CTTable) -> Vec<Span<'_>> {
    let width = t.tbl_grid.grid_col.len();
    let mut spans: Vec<Span> = Vec::new();
    // The columns of the cells of the row above, and which of `spans` each belongs to.
    let mut above: Vec<(Range<usize>, usize)> = Vec::new();
    for (row, tr) in t.tr.iter().enumerate() {
        let mut here: Vec<(Range<usize>, usize)> = Vec::new();
        let mut upper = above.iter().peekable();
        let mut next = 0;
        for cell in &tr.tc {
            let into = here.last_mut().filter(|_| cell.h_merge.unwrap_or(false));
            if let Some((cols, n)) = into {
                next += 1;
                cols.end = cols.end.max(next).min(width);
                if spans[*n].rows.start == row {
                    (spans[*n].cols.end, spans[*n].right) = (cols.end, cell);
                }
                continue;
            }
            let from = here.last().map_or(0, |(cols, _)| cols.end.max(next));
            if from >= width {
                break;
            }
            next = from + 1;
            let across = usize::try_from(cell.grid_span.unwrap_or(1)).unwrap_or(1).max(1);
            let cols = from..from.saturating_add(across).min(width);
            while upper.next_if(|(cols, _)| cols.end <= from).is_some() {}
            let into = upper.peek().filter(|(cols, _)| cell.v_merge.unwrap_or(false) && cols.start <= from);
            let n = into.map_or(spans.len(), |(_, n)| *n);
            match spans.get_mut(n) {
                Some(span) => (span.rows.end, span.foot) = (row + 1, cell),
                None => spans.push(Span { rows: row..row + 1, cols: cols.clone(), cell, right: cell, foot: cell }),
            }
            here.push((cols, n));
        }
        above = here;
    }
    spans
}

// ─── Lines ─────────────────────────────────────────────────────────────────────

/// What the cell on one side of an edge says of it.
///
/// Where the cells on both sides do, the stronger one has it, and of two that are as strong the
/// one that comes later in the file. Guessed, as the standard names no order: what a cell says
/// itself (`tcPr/lnL`, `lnR`, `lnT` and `lnB`) goes over what its style says, a line of its own
/// over that there is none, and of the parts of a style the one that wins in a cell as well.
struct Claim {
    is_upright: bool,
    /// Which edge it is: how many columns or rows are before it.
    rail: usize,
    /// Whether the edge is where the cell begins.
    is_after: bool,
    /// The rows or columns that it runs along.
    along: Range<usize>,
    strength: usize,
    line: Option<Rc<ShapeOutline>>,
}

/// What `own` says of a line. One without a fill says nothing.
fn own_line(own: Option<&LineProperties>, scheme: SchemeColor) -> Says<Rc<ShapeOutline>> {
    let own = own.filter(|own| own.line_fill_properties.is_some())?;
    Some(themed_line(Some(own), None, None, scheme).map(|line| Rc::new(line.outline)))
}

/// Adds what the cell in `span` says of its four edges. Of merged cells the one at the edge
/// says it, else the first.
fn claim_edges(span: &Span, style: &CellStyle, scheme: SchemeColor, claims: &mut Vec<Claim>) {
    let Span { rows, cols, cell, right, foot } = span;
    let mut claim = |side, at_edge: &CTTableCell, own: fn(&CTTableCellProperties) -> Option<&LineProperties>| {
        let own = [at_edge, cell].into_iter().find_map(|cell| own_line(own(cell.tc_pr.as_deref()?), scheme));
        let said = own.map(|line| (PARTS + usize::from(line.is_some()), line)).or_else(|| style.line(side));
        let (is_upright, rail, is_after, along) = match side {
            Side::Left => (true, cols.start, true, rows),
            Side::Right => (true, cols.end, false, rows),
            Side::Top => (false, rows.start, true, cols),
            _ => (false, rows.end, false, cols),
        };
        claims.extend(said.map(|(strength, line)| Claim { is_upright, rail, is_after, along: along.clone(), strength, line }));
    };
    claim(Side::Left, cell, |pr| pr.ln_l.as_deref());
    claim(Side::Right, right, |pr| pr.ln_r.as_deref());
    claim(Side::Top, cell, |pr| pr.ln_t.as_deref());
    claim(Side::Bottom, foot, |pr| pr.ln_b.as_deref());
}

/// The lines that are drawn: for each piece of an edge that of the stronger cell. Pieces that go
/// on in the same line are one, so that its dashes do as well.
fn settle(mut claims: Vec<Claim>) -> Vec<Claim> {
    claims.sort_by_key(|claim| (claim.is_upright, claim.rail, claim.is_after, claim.along.start));
    let mut settled: Vec<Claim> = Vec::new();
    for edge in claims.chunk_by(|a, b| (a.is_upright, a.rail) == (b.is_upright, b.rail)) {
        let (before, after) = edge.split_at(edge.partition_point(|claim| !claim.is_after));
        let mut sides = [before, after];
        let mut ends: Vec<usize> = edge.iter().flat_map(|claim| [claim.along.start, claim.along.end]).collect();
        ends.sort_unstable();
        ends.dedup();
        for piece in ends.windows(2) {
            let &[from, to] = piece else { continue };
            let here = sides.iter_mut().filter_map(|side| {
                *side = &side[side.iter().take_while(|claim| claim.along.end <= from).count()..];
                side.first().filter(|claim| claim.along.start <= from)
            });
            let Some(Claim { is_upright, rail, line: Some(line), .. }) = here.max_by_key(|claim| claim.strength) else { continue };
            match settled.last_mut() {
                Some(last) if (last.is_upright, last.rail, last.along.end) == (*is_upright, *rail, from) && last.line.as_ref() == Some(line) => last.along.end = to,
                _ => settled.push(Claim { is_upright: *is_upright, rail: *rail, is_after: true, along: from..to, strength: 0, line: Some(line.clone()) }),
            }
        }
    }
    settled
}

// ─── The text of a cell ────────────────────────────────────────────────────────

/// How the text of a cell stands in it (`a:tcPr`, §21.1.3.17).
struct Stands {
    margins: Insets,
    anchor: VAnchor,
    is_centred: bool,
    on_end: Option<Quarter>,
    flow: Flow,
}

impl Stands {
    fn of(pr: Option<&CTTableCellProperties>) -> Self {
        let px = |own: Option<&String>, default| emu_to_px(own.and_then(|own| own.trim().parse().ok()).unwrap_or(default));
        // `@vert` means what it does in a shape.
        let body = CTTextBodyProperties { vert: pr.and_then(|pr| pr.vert), ..Default::default() };
        Stands {
            margins: Insets {
                left: px(pr.and_then(|pr| pr.mar_l.as_ref()), DEFAULT_MAR_LR_EMU),
                top: px(pr.and_then(|pr| pr.mar_t.as_ref()), DEFAULT_MAR_TB_EMU),
                right: px(pr.and_then(|pr| pr.mar_r.as_ref()), DEFAULT_MAR_LR_EMU),
                bottom: px(pr.and_then(|pr| pr.mar_b.as_ref()), DEFAULT_MAR_TB_EMU),
            },
            anchor: text_anchor(pr.and_then(|pr| pr.anchor)),
            is_centred: pr.and_then(|pr| pr.anchor_ctr).unwrap_or(false),
            on_end: text_quarter(&body),
            flow: Flow::of(&body),
        }
    }

    /// The room for it, upright, in a cell with the box `frame`, and how it lands there.
    fn room(&self, frame: Xywh) -> (Room, Mat) {
        let (quarter, stood): Quarter = self.on_end.unwrap_or((0, |margins| margins));
        let turn = Transform::of(Some(quarter), false, false);
        let (x, y, w, h) = turn.bounds(frame);
        let Insets { left, top, right, bottom } = stood(self.margins);
        let room = Room {
            frame: (x + left, y + top, (w - left - right).max(0.0), (h - top - bottom).max(0.0)),
            anchor: self.anchor,
            is_centred: self.is_centred,
            wrap: WrapMode::Square,
            em_line: Some(EM_LINE),
            keeps_outer: false,
            keeps_top: true,
            foot: f64::INFINITY,
            flow: self.flow.clone(),
        };
        (room, turn.matrix(frame))
    }

    /// How high a cell of the width `wide` has to be for `text`, EMU. Guessed: a text on its end
    /// asks for nothing.
    fn height(&self, text: &[BodyParagraph], wide: f64, fonts: &FontCache) -> i64 {
        if text.is_empty() || self.on_end.is_some() {
            return 0;
        }
        let lines = lay(text, &self.room((0.0, 0.0, wide, 0.0)).0, fonts).covered.3;
        ((lines + self.margins.top + self.margins.bottom) * EMU_PER_PX).round() as i64
    }
}
