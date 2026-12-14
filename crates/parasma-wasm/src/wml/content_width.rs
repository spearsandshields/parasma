//! The width a cell's content needs, from which Word sizes the columns of a
//! table it fits to its content (§17.4.52 autofit, §17.18.87): the least a
//! column can have without breaking its content apart, and the most its
//! content can use.
//!
//! The widths are read from content already laid out, at whatever width it
//! was laid out in, and nothing in it changes. A caller that then settles on
//! another width breaks the lines again with `ParagraphCache::repack`.
//!
//! The minimum follows Word (measured, Arial 11 pt): it is the widest item
//! that cannot be broken, without the space after it, and breakable text
//! never adds to it. What else counts, and how, is not measured, and is
//! declared where it is decided.

use crate::wml::linebreak::{
    can_break_between, line_end, resolve_tab, tab_lookaheads, trailing_blank_reserve, BreakAfter, EaToggles, Item,
};
use crate::wml::page::CellBlock;
use crate::wml::paragraph::{ParagraphCache, ResolvedTabStops};
use crate::wml::table::{TableCache, TableCellCache};
use crate::wml::table_grid::CellSlot;

/// The least and the most width some content needs, px. `max` is never less
/// than `min`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ContentWidth {
    pub(crate) min: f64,
    pub(crate) max: f64,
}

impl ParagraphCache {
    /// The paragraph's width, its side indents included: at the least its
    /// widest unbreakable run of items, at the most its widest line when only
    /// its own breaks end one.
    ///
    /// Floating objects are not counted: they are not in the lines.
    pub(crate) fn content_px(&self) -> ContentWidth {
        let items: Vec<&Item> = self.logical().collect();
        let first_line = self.layout.indent_first_line_px;
        let indents = self.layout.indent_left_px + self.layout.indent_right_px;
        let min = (widest_unbreakable(&items, first_line, self.layout.ea) + indents).max(0.0);
        let max = widest_line(&items, first_line, &self.tab_stops) + indents;
        ContentWidth { min, max: max.max(min) }
    }
}

/// The widest run of `items` with no place to break a line between them. The
/// first run starts at the first line's offset `first_line` (§17.3.1.12),
/// which a hanging indent makes negative; any other can start a line of its
/// own.
///
/// Declared: the items of a run are joined where UAX #14 finds no break
/// between them, though the line packer breaks between any two items. A tab
/// counts nothing. A list number is a run of its own, as wide as its slot
/// (§17.9.28), or as its glyphs if it is underlined or struck through.
fn widest_unbreakable(items: &[&Item], first_line: f64, ea: EaToggles) -> f64 {
    let (mut widest, mut run) = (0.0_f64, first_line);
    let mut before: Option<&Item> = None;
    for &item in items {
        if before.is_some_and(|b| can_break_between(b, item, ea)) {
            run = 0.0;
        }
        if !item.is_only_whitespace() {
            widest = widest.max(run + item.content_width);
        }
        if item.tab.is_none() {
            run += item.width;
        }
        before = Some(item);
    }
    widest
}

/// The widest of the lines `items` make when only their own breaks end one,
/// as the line packer measures them, so that each fits the width this gives:
/// the space after a line's last word counts in part below compatibilityMode
/// 15 (`trailing_blank_reserve`), and a blank item counts up to where it
/// starts unless it is the last, which the packer drops.
///
/// Declared: a tab reaches the stop it would reach on such a line, and an
/// absolute position tab (§17.3.3.23), whose place depends on the width
/// itself, counts nothing. Whether a trailing space widens Word's columns is
/// not measured.
fn widest_line(items: &[&Item], first_line: f64, tab_stops: &ResolvedTabStops) -> f64 {
    let looks = tab_lookaheads(items);
    let reserve = trailing_blank_reserve();
    let (mut widest, mut x) = (0.0_f64, first_line);
    for (i, item) in items.iter().enumerate() {
        match &item.tab {
            Some(tab) if tab.absolute.is_some() => {}
            Some(_) => {
                let mut tab = (*item).clone();
                resolve_tab(&mut tab, x, looks[i], tab_stops);
                x += tab.width;
                widest = widest.max(x);
            }
            None => {
                let dropped = i + 1 == items.len() && item.is_only_whitespace() && item.break_after == BreakAfter::Allowed;
                if !dropped {
                    widest = widest.max(line_end(x, item, reserve));
                }
                x += item.width;
            }
        }
        if item.break_after != BreakAfter::Allowed {
            x = 0.0;
        }
    }
    widest
}

impl TableCellCache {
    /// The cell's width, its side margins included: its widest block's. A
    /// cell merged into the one above holds nothing, so only its margins
    /// count.
    // `allow`, as `expect` does not hold for a function that calls itself
    // through a nested table.
    #[cfg_attr(not(test), allow(dead_code, reason = "sizing an autofit table's columns from their content will call it"))]
    pub(crate) fn content_px(&self) -> ContentWidth {
        let margins = self.mar_left + self.mar_right;
        self.blocks.iter()
            .map(|block| match block {
                CellBlock::Paragraph(para) => para.content_px(),
                CellBlock::Table(table) => table.content_px(),
            })
            .fold(ContentWidth { min: margins, max: margins }, |cell, block| ContentWidth {
                min: cell.min.max(block.min + margins),
                max: cell.max.max(block.max + margins),
            })
    }
}

impl TableCache {
    /// A nested table's width: at the least the narrowest grid that gives
    /// every cell its own minimum, at the most the width it is laid out in.
    ///
    /// Its indent (§17.4.50) is not counted, nor is a column no cell covers.
    pub(crate) fn content_px(&self) -> ContentWidth {
        let columns = self.col_widths_px.len();
        let mut cells: Vec<_> = self.rows.iter().flat_map(|row| &row.cells)
            .map(|cell| (CellSlot { col: cell.col_start, span: cell.col_span }.columns(columns), cell.content_px().min))
            .filter(|(slot, _)| !slot.is_empty())
            .collect();
        // Each column edge's least distance from the table's left edge: a
        // cell's right edge is its minimum past its left one, so the edges to
        // the left of a cell have to be settled before it.
        cells.sort_by_key(|(slot, _)| slot.end);
        let mut edges = vec![0.0_f64; columns + 1];
        let mut cells = cells.into_iter().peekable();
        for right in 1..=columns {
            edges[right] = edges[right - 1];
            while let Some((slot, min)) = cells.next_if(|(slot, _)| slot.end == right) {
                edges[right] = edges[right].max(edges[slot.start] + min);
            }
        }
        let min = edges[columns];
        ContentWidth { min, max: self.col_widths_px.iter().sum::<f64>().max(min) }
    }
}
