//! The merged regions of a sheet (§18.3.1.55): which there are, how to find
//! those that a part of the sheet shows, and the border around one.
//!
//! A sheet can have a hundred thousand of them, and one can be as large as the
//! sheet. So nothing here takes a step for each region of the sheet, or for each
//! cell of a region, to show a part.

use std::iter::Peekable;
use std::rc::Rc;

use ooxml_sml::ext::ResolvedSheet;

use super::blank::format_at;
use super::format::CellBorders;
use super::grid::SheetPage;
use super::model::{parse_a1, RowData, MAX_ADDRESSABLE_COL, MAX_ADDRESSABLE_ROW};
use crate::engine::border::Edge;

/// A merged region, from its first row and column to its last, 1-based. It is
/// one cell: "the formatting and content for the merged range is always stored in
/// the top left cell" (§18.3.1.55), and nothing of the others is seen but the part
/// that they have in the border around it ([`Outline`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MergeRegion {
    pub(crate) min_row: u32,
    pub(crate) min_col: u32,
    pub(crate) max_row: u32,
    pub(crate) max_col: u32,
}

impl MergeRegion {
    /// Its first cell.
    pub(crate) fn first(&self) -> (u32, u32) {
        (self.min_row, self.min_col)
    }

    pub(crate) fn contains(&self, row: u32, col: u32) -> bool {
        self.meets((row, row), (col, col))
    }

    /// Of whole columns the part down to the row `last_row`, and of whole rows that up to the
    /// column `last_col`, the last ones in which a sheet has something. Any other stays as it is.
    pub(super) fn to_the_end(mut self, last_row: u32, last_col: u32) -> Self {
        if (self.min_row, self.max_row) == (1, MAX_ADDRESSABLE_ROW) {
            self.max_row = last_row.max(1);
        }
        if (self.min_col, self.max_col) == (1, MAX_ADDRESSABLE_COL) {
            self.max_col = last_col.max(1);
        }
        self
    }

    /// Whether it has a cell in these rows and columns, given by the first and the last.
    pub(crate) fn meets(&self, rows: (u32, u32), cols: (u32, u32)) -> bool {
        self.min_row <= rows.1 && self.max_row >= rows.0 && self.min_col <= cols.1 && self.max_col >= cols.0
    }
}

/// An area with the place of what it is of.
pub(super) type AreaOf = (MergeRegion, u16);

/// Puts areas in the order of their first rows.
pub(super) fn by_first_row(areas: &mut [AreaOf]) {
    areas.sort_by_key(|(area, _)| area.min_row);
}

/// Parse an A1 range reference (`"A1:C1"`, §18.18.62) into a normalised
/// [`MergeRegion`]. A bare single-cell ref (`"B4"`) yields a 1×1 region. Returns
/// `None` when either endpoint fails to parse (col letters + row digits).
/// `pub(crate)`: `sml::index` reuses it for the stamped `<dimension>` ref too.
pub(crate) fn parse_merge_ref(reference: &str) -> Option<MergeRegion> {
    let (start, end) = reference.split_once(':').unwrap_or((reference, reference));
    let (c0, r0) = parse_a1(start)?;
    let (c1, r1) = parse_a1(end)?;
    Some(MergeRegion {
        min_row: r0.min(r1),
        min_col: c0.min(c1),
        max_row: r0.max(r1),
        max_col: c0.max(c1),
    })
}

/// The merged regions of a sheet, by their first cells from top to bottom and
/// from left to right. No two share a cell.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Merges {
    /// Each with the box around all regions in the part of the list that has it in
    /// its middle: the whole list, one of its halves, and so on.
    list: Vec<(MergeRegion, MergeRegion)>,
}

impl Merges {
    /// The regions of `sheet`. A reference that cannot be read is none.
    pub(crate) fn of(sheet: &ResolvedSheet) -> Self {
        let cells = sheet.merged_cells().into_iter().flat_map(|merged| &merged.merge_cell);
        Merges::new(cells.filter_map(|cell| parse_merge_ref(&cell.reference)))
    }

    /// One of a single cell merges nothing. Declared: of two that share a cell the
    /// one whose first cell comes first counts, as the cell cannot be part of both.
    /// The standard does not say. None of the public files looked at has such a pair.
    pub(crate) fn new(regions: impl Iterator<Item = MergeRegion>) -> Self {
        let mut list: Vec<_> = regions.filter(|m| m.first() != (m.max_row, m.max_col)).map(|m| (m, m)).collect();
        list.sort_by_key(|(m, _)| m.first());
        let mut open = Open::default();
        list.retain(|(m, _)| open.add(*m));
        note_boxes(&mut list);
        Merges { list }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &MergeRegion> {
        self.list.iter().map(|(region, _)| region)
    }

    /// Those that have a cell in these rows and columns, in their order.
    pub(crate) fn within(&self, rows: (u32, u32), cols: (u32, u32)) -> Vec<MergeRegion> {
        let mut found = Vec::new();
        self.visit(true, &mut found, |_, m| m.meets(rows, cols), |found, m| found.push(*m));
        found
    }

    /// The one over a cell.
    pub(crate) fn at(&self, row: u32, col: u32) -> Option<MergeRegion> {
        self.within((row, row), (col, col)).pop()
    }

    /// Calls `take` for each region that `state` `wants`, in their order or, if not
    /// `down`, from the last to the first. A box that it does not want has no region
    /// in it that it would.
    pub(crate) fn visit<S>(
        &self,
        down: bool,
        state: &mut S,
        wants: impl Fn(&S, &MergeRegion) -> bool,
        take: impl Fn(&mut S, &MergeRegion),
    ) {
        visit(&self.list, down, state, &wants, &take);
    }
}

fn visit<S>(
    list: &[(MergeRegion, MergeRegion)],
    down: bool,
    state: &mut S,
    wants: &impl Fn(&S, &MergeRegion) -> bool,
    take: &impl Fn(&mut S, &MergeRegion),
) {
    let middle = list.len() / 2;
    let Some((region, _)) = list.get(middle).filter(|(_, around)| wants(state, around)) else { return };
    let (before, after) = (&list[..middle], &list[middle + 1..]);
    let (first, last) = if down { (before, after) } else { (after, before) };
    visit(first, down, state, wants, take);
    if wants(state, region) {
        take(state, region);
    }
    visit(last, down, state, wants, take);
}

/// Notes the box around each part of `list`, and gives that around all of it.
fn note_boxes(list: &mut [(MergeRegion, MergeRegion)]) -> Option<MergeRegion> {
    let (before, rest) = list.split_at_mut(list.len() / 2);
    let ((_, around), after) = rest.split_first_mut()?;
    for part in [note_boxes(before), note_boxes(after)].into_iter().flatten() {
        *around = MergeRegion {
            min_row: around.min_row.min(part.min_row),
            min_col: around.min_col.min(part.min_col),
            max_row: around.max_row.max(part.max_row),
            max_col: around.max_col.max(part.max_col),
        };
    }
    Some(*around)
}

/// For one row after the other from the top, the regions that lie over it.
pub(crate) struct Walk {
    /// Those that begin further down.
    below: Peekable<std::vec::IntoIter<MergeRegion>>,
    open: Open,
}

impl Walk {
    /// `regions` are some of [`Merges`], in their order.
    pub(crate) fn new(regions: Vec<MergeRegion>) -> Self {
        Walk { below: regions.into_iter().peekable(), open: Open::default() }
    }

    fn go_to(&mut self, row: u32) -> &[MergeRegion] {
        while let Some(region) = self.below.next_if(|m| m.min_row <= row) {
            self.open.add(region);
        }
        &self.open.0
    }

    /// The regions over `row`, from left to right.
    pub(crate) fn over_row(&mut self, row: u32) -> impl Iterator<Item = &MergeRegion> {
        self.go_to(row).iter().filter(move |m| m.max_row >= row)
    }

    /// The region over a cell.
    pub(crate) fn over(&mut self, row: u32, col: u32) -> Option<&MergeRegion> {
        let open = self.go_to(row);
        open.get(open.partition_point(|m| m.max_col < col)).filter(|m| m.contains(row, col))
    }
}

/// Regions from left to right, no two in one column.
#[derive(Default)]
struct Open(Vec<MergeRegion>);

impl Open {
    /// Adds a region in place of those at its columns, if they ended above it.
    fn add(&mut self, region: MergeRegion) -> bool {
        let from = self.0.partition_point(|m| m.max_col < region.min_col);
        let to = self.0.partition_point(|m| m.min_col <= region.max_col);
        let free = self.0[from..to].iter().all(|m| m.max_row < region.min_row);
        if free {
            self.0.splice(from..to, [region]);
        }
        free
    }
}

/// The border around a region, or the part of it that a page shows.
///
/// Along each side every cell that the region covers draws the edge that is its
/// own there: "all the cells reflect the various border formatting" (Annex L.2.2.13).
/// So Excel writes a boxed title: the first cell has the left and the top edge, the
/// last one the right edge. In public files that it wrote, all cells along a side
/// have the edge, or none. Declared, not measured in Excel: a box that a program
/// gives to the first cell alone shows only as far as that cell goes.
///
/// The lines of a rule (§18.3.1.10) that the first cell meets go around the region, which is
/// one cell. Declared, not seen in Excel.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Outline {
    /// The left and the right side, from top to bottom.
    pub(crate) down: Vec<Stretch>,
    /// The top and the bottom, from left to right.
    pub(crate) across: Vec<Stretch>,
}

impl Outline {
    /// The border around `region` on `page`, which has its rows and columns
    /// already. `row_at` gives the rows of the sheet, and `ruled` has the lines of rules at
    /// the sides of the region.
    pub(crate) fn of<'a>(
        region: &MergeRegion,
        page: &SheetPage,
        row_at: &impl Fn(u32) -> Option<&'a RowData>,
        ruled: &[Option<Edge>; 4],
    ) -> Self {
        let (first_row, first_col) = (page.row_numbers[0], page.first_col);
        let last_row = first_row + page.row_numbers.len() as u32 - 1;
        let last_col = first_col + page.col_rails.len() as u32 - 2;
        // The format of a cell and the last column up to which it is the same, if
        // the cell is on the page.
        let look = |row: u32, col: u32| {
            let on_page = (first_row..=last_row).contains(&row) && (first_col..=last_col).contains(&col);
            on_page.then(|| format_at(row_at(row), &page.columns, &page.formats, col))
        };
        let borders = |look: Option<(u16, u32)>| {
            let mut borders = page.formats.get(look?.0).borders.clone();
            for (side, line) in ruled.iter().enumerate().filter(|(_, line)| line.is_some()) {
                Rc::make_mut(borders.get_or_insert_default())[side].clone_from(line);
            }
            borders
        };

        let mut down = Vec::new();
        for row in region.min_row.max(first_row)..=region.max_row.min(last_row) {
            let at = (row - first_row) as usize;
            let sides = [region.min_col, region.max_col].map(|col| borders(look(row, col)));
            lengthen(&mut down, 0, Stretch { from: page.row_rails[at], to: page.row_rails[at + 1], borders: sides });
        }
        let mut across = Vec::new();
        let (mut col, last) = (region.min_col.max(first_col), region.max_col.min(last_col));
        while col <= last {
            let sides = [region.min_row, region.max_row].map(|row| look(row, col));
            let next = sides.iter().flatten().fold(last, |next, (_, to)| next.min(*to)) + 1;
            let [from, to] = [col, next].map(|col| page.col_rails[(col - first_col) as usize]);
            lengthen(&mut across, 2, Stretch { from, to, borders: sides.map(borders) });
            col = next;
        }
        Outline { down, across }
    }
}

/// Adds `next` to the stretches along the sides `side` and `side + 1`, to the last
/// one if it looks the same. What is hidden has no length.
fn lengthen(stretches: &mut Vec<Stretch>, side: usize, next: Stretch) {
    if next.to <= next.from {
        return;
    }
    match stretches.last_mut() {
        Some(last) if [side, side + 1].iter().all(|&side| last.edge(side) == next.edge(side)) => last.to = next.to,
        _ => stretches.push(next),
    }
}

/// Cells next to each other along two opposite sides of a region whose edges are
/// alike.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stretch {
    pub(crate) from: f64,
    pub(crate) to: f64,
    /// The borders of the cells at the one side and at the other, `None` where the
    /// region goes on beyond the page, too.
    borders: [Option<Rc<CellBorders>>; 2],
}

impl Stretch {
    /// The edge at the side `side` of the box (left, right, top, bottom).
    pub(crate) fn edge(&self, side: usize) -> &Option<Edge> {
        self.borders[side % 2].as_ref().map_or(&None, |borders| &borders[side])
    }
}
