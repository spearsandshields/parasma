//! Text whose lines do not run across the page: that of a table cell with a
//! text direction (`w:textDirection`, §17.4.72) and of a text box with
//! vertical text (`bodyPr@vert`, §21.1.2.1.1; VML `layout-flow`, Part 4
//! §19.1.2.22).
//!
//! Such a text is laid out as any other, in a frame that lies on its side: as
//! wide as its cell is high, and as deep as that is wide. Then each line is put
//! on the page with its [`LineTurn`]. All its other fields stay as they are in a
//! line that runs across from the same place, its origin, so whatever moves a
//! line or draws it need not know. What asks where a part of it is on the page
//! asks [`PagedLine::on_page`], [`PagedLine::point_in_line`] or
//! [`PagedLine::stood`].
//!
//! Inferred from what Word writes when a cell is turned, a least height for its
//! row, no page break in that, and indents on both sides of its paragraphs: the
//! indents run along the lines, and the text asks for little height by itself.
//!
//! Declared, not measured in Word:
//! - The row of a turned cell is as high as its least height and its other cells
//!   make it. Where the lines are then deeper than the cell is wide, it gets as
//!   high as they need to fit, and it is never lower than the longest word. A row
//!   of exact height stays, and cuts them.
//! - A column fitted to its content is as wide for such a cell as its paragraphs
//!   are deep with one line each. A table in the cell counts nothing there, nor
//!   in how deep the lines are for the height of the row.
//! - The vertical alignment of the cell (§17.4.83) goes across the lines: `top`
//!   is the side of the first.
//! - A page does not cut the text. It stands whole on the first page that has
//!   room for it beside its row or its merged rows, aligned in the part of the
//!   cell there, and it is never laid out longer than the text of a page is high.
//!   In a footnote as long as that, the separator above it stands in the margin.
//! - Pictures, shapes and charts in the lines stay upright, with their room on the
//!   page. Those in a table in such a text stay upright too, with the room that
//!   they have where the table runs across.
//! - What floats in the cell stands as if the text ran across. The text does not
//!   go around it, and floating tables stand in the text.
//! - A text box that is to fit its text keeps the size that the file has, which is
//!   the one Word fitted it to.
//! - A VML box that is turned on its end and has vertical text shows that as it
//!   says, seen on the page. Its text is as long as the box, and would stand on its
//!   head if both turned it.
//! - A table in a box with vertical text is cut where the box ends, and its cells do
//!   not cut their own text.
//!
//! Deviations, declared:
//! - The direction of a section (§17.6.20), which its cells take where nothing
//!   gives them one, and that of a paragraph (§17.3.1.41) are not read.
//! - Letters that stand on one another (`wordArtVert`, `wordArtVertRtl`) turn as
//!   those of `vert` do.

use ooxml_dml::types::CTTextBodyProperties;
use ooxml_wml::types::STTextDirection;
use ooxml_xml::RawXmlElement;
use wasm_bindgen::JsValue;

use crate::engine::fonts::FontCache;
use crate::engine::geom::Insets;
use crate::engine::paint::Painter;
use crate::engine::raw_xml::raw_attr;
use crate::engine::text_body::{text_quarter, Flow, Upright};
use crate::engine::transform::{Transform, Xywh};
use crate::engine::typed_xml::parse_as;
use crate::engine::vml::VmlFlow;
use crate::wml::content_width::ContentWidth;
use crate::wml::linebreak::Item;
use crate::wml::page::{BlockCache, PagedLine, PagedTableCell, PagedTableRow, PlacedStory};
use crate::wml::paragraph::{LineAlign, ParagraphCache, Side};
use crate::wml::table::{CellDiagonals, CellVAlign, TableCellCache};
use crate::wml::vml::page_text_height;

/// A quarter of a turn, in 60,000ths of a degree (`ST_Angle`, §20.1.10.3).
const QUARTER: i64 = 5_400_000;

/// How a line stands on the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LineTurn {
    /// By how many quarters it is turned to the right, 0 to 3, about its
    /// origin: the left end of its paragraph's box, on its baseline.
    quarters: u8,
    /// Whether its East Asian letters are turned back by one, so that they stand
    /// upright in a line that goes down.
    pub(crate) turns_letters_back: bool,
}

impl LineTurn {
    /// How it turns what it holds.
    fn transform(self) -> Transform {
        Transform::of(Some(i64::from(self.quarters) * QUARTER), false, false)
    }

    /// How a drawing in it turns to stand upright.
    pub(crate) fn undone(self) -> Transform {
        Transform::of(Some(-i64::from(self.quarters) * QUARTER), false, false)
    }

    /// Whether the line goes up or down the page.
    pub(crate) fn is_on_end(self) -> bool {
        self.quarters % 2 == 1
    }

    /// What is `(x, y)` from its origin, as far from it on the page.
    fn point(self, (x, y): (f64, f64)) -> (f64, f64) {
        match self.quarters {
            0 => (x, y),
            1 => (-y, x),
            2 => (-x, -y),
            _ => (y, -x),
        }
    }
}

/// How the lines of a cell or a box stand, and in which order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextFlow {
    pub(crate) turn: LineTurn,
    /// Whether each line stands above the one before it, seen along the lines:
    /// in those that go down it is at the right.
    pub(crate) is_mirrored: bool,
}

impl TextFlow {
    fn new(quarters: u8, turns_letters_back: bool, is_mirrored: bool) -> Self {
        TextFlow { turn: LineTurn { quarters, turns_letters_back }, is_mirrored }
    }

    /// That of `w:textDirection` (§17.18.93, Part 4 §14.11.7).
    pub(crate) fn of_direction(value: STTextDirection) -> Self {
        use STTextDirection as D;
        match value {
            D::Tb | D::LrTb => Self::default(),
            D::Rl | D::TbRl => Self::new(1, false, false),
            D::Lr | D::BtLr => Self::new(3, false, false),
            D::TbV | D::LrTbV => Self::new(0, true, false),
            D::RlV | D::TbRlV => Self::new(1, true, false),
            D::LrV | D::TbLrV => Self::new(1, true, true),
        }
    }

    /// That of the text box of a shape, `wsp`, with the properties `body`
    /// (§20.4.2.42, §21.1.2.1.1).
    pub(crate) fn of_shape(wsp: &RawXmlElement, body: &RawXmlElement) -> Self {
        if raw_attr(wsp, "normalEastAsianFlow").is_some_and(|v| matches!(v.trim(), "1" | "true")) {
            return Self::of_direction(STTextDirection::TbV);
        }
        let body = raw_attr(body, "vert").and_then(|_| parse_as::<CTTextBodyProperties>(body));
        body.map_or(Self::default(), |body| {
            let (lines, angle) = (Flow::of(&body), text_quarter(&body).map_or(0, |(angle, _)| angle));
            Self::new((angle / QUARTER) as u8, lines.upright == Upright::EastAsian, lines.is_upwards)
        })
    }

    /// That of a VML text box, which `turn` turns, and how its text turns with it.
    ///
    /// Declared, not measured in Word: the text turns with the box and is not
    /// mirrored, a vertical flip turning it half round, as a DrawingML text
    /// box's does ([`Transform::text`]).
    pub(crate) fn of_vml(flow: VmlFlow, turn: Transform) -> (Self, Transform) {
        let own = match flow {
            VmlFlow::Horizontal => Self::default(),
            VmlFlow::HorizontalIdeographic => Self::new(0, true, false),
            VmlFlow::Vertical => Self::new(1, false, false),
            VmlFlow::VerticalIdeographic => Self::new(1, true, false),
            VmlFlow::BottomToTop => Self::new(3, false, false),
        };
        if own.is_on_end() && turn.on_end() {
            return (Self::new(0, own.turn.turns_letters_back, false), own.turn.transform());
        }
        (own, turn.text(None, false))
    }

    /// Whether the text lies on its side in its cell or box.
    pub(crate) fn is_on_end(self) -> bool {
        self.turn.is_on_end()
    }

    /// The size of the frame that the text of a box of `size` is laid out in.
    pub(crate) fn frame_size(self, size: (f64, f64)) -> (f64, f64) {
        if self.is_on_end() { (size.1, size.0) } else { size }
    }

    /// The `insets` of a box, as that frame has them.
    pub(crate) fn frame_insets(self, insets: Insets) -> Insets {
        let Insets { left, top, right, bottom } = match self.turn.quarters {
            1 => insets.turned_right(),
            3 => insets.turned_left(),
            _ => insets,
        };
        if self.is_mirrored { Insets { left, top: bottom, right, bottom: top } } else { Insets { left, top, right, bottom } }
    }

    /// The text `story` of a box of `size`, laid out in that frame, put in the box.
    pub(crate) fn stand(self, story: PlacedStory, size: (f64, f64)) -> PlacedStory {
        let PlacedStory { mut lines, mut rows, mut floats } = story;
        if self.turn.turns_letters_back {
            let in_rows = rows.iter_mut().flat_map(|row| &mut row.cells).flat_map(|cell| &mut cell.lines);
            lines.iter_mut().chain(in_rows).for_each(|line| line.turn.turns_letters_back = true);
        }
        if !self.is_on_end() {
            return PlacedStory { lines, rows, floats };
        }
        let stand = Stand { flow: self, area: (0.0, 0.0, size.0, size.1) };
        lines.iter_mut().for_each(|line| stand.line(line));
        // The cells do not stand in rows any more, so one cell holds them all.
        if !rows.is_empty() {
            let mut all = PagedTableCell { width_px: size.0, height_px: size.1, ..PagedTableCell::default() };
            for mut row in rows {
                let mut nested = Vec::new();
                for cell in &mut row.cells {
                    all.lines.append(&mut cell.lines);
                    nested.append(&mut cell.nested);
                }
                all.nested.push(row);
                all.nested.append(&mut nested);
            }
            all.lines.iter_mut().for_each(|line| stand.line(line));
            all.nested = all.nested.iter().flat_map(|row| stand.cells(row)).collect();
            rows = vec![PagedTableRow::new(vec![all], 0.0, size.1)];
        }
        // What floats in them stays upright, with its middle where that was.
        let moved = |(x, y, w, h): Xywh| {
            let (cx, cy, ..) = stand.rect((x + w / 2.0, y + h / 2.0, 0.0, 0.0));
            (cx - w / 2.0, cy - h / 2.0)
        };
        for ai in &mut floats.images {
            (ai.x, ai.y) = moved(ai.frame());
        }
        for tb in &mut floats.text_boxes {
            (tb.x, tb.y) = moved((tb.x, tb.y, tb.width_px, tb.height_px));
        }
        PlacedStory { lines, rows, floats }
    }
}

impl PagedLine {
    /// The box the line takes up, as wide as its paragraph, before it turns.
    fn area(&self) -> Xywh {
        (self.content_left, self.top(), self.content_right - self.content_left, self.line_height)
    }

    /// The box the line takes up on the page.
    pub(crate) fn box_on_page(&self) -> Xywh {
        self.on_page(self.area())
    }

    /// What it turns about.
    fn origin(&self) -> (f64, f64) {
        (self.content_left, self.baseline_y)
    }

    /// `rect` of the line, told as its fields are, as it is on the page.
    pub(crate) fn on_page(&self, rect: Xywh) -> Xywh {
        if self.turn.quarters == 0 {
            return rect;
        }
        let (x, y, w, h) = rect;
        let ((left, baseline), turn) = (self.origin(), self.turn);
        let corner = |x: f64, y: f64| {
            let (dx, dy) = turn.point((x - left, y - baseline));
            (left + dx, baseline + dy)
        };
        between(corner(x, y), corner(x + w, y + h))
    }

    /// The point `(x, y)` of the page, told as the line's fields are.
    pub(crate) fn point_in_line(&self, (x, y): (f64, f64)) -> (f64, f64) {
        if self.turn.quarters == 0 {
            return (x, y);
        }
        let (left, baseline) = self.origin();
        let back = LineTurn { quarters: 4 - self.turn.quarters, ..self.turn };
        let (dx, dy) = back.point((x - left, y - baseline));
        (left + dx, baseline + dy)
    }

    /// Where the drawing of `item` is on the page, and how it turns there: in
    /// `frame` and by `turn` as the line has it ([`Item::drawn_at`]). It keeps
    /// upright, but for a rule, which lies along the line.
    pub(crate) fn stood(&self, item: &Item, frame: Xywh, turn: Transform) -> (Xywh, Transform) {
        if self.turn.quarters == 0 {
            return (frame, turn);
        }
        let (x, y, w, h) = frame;
        let (cx, cy, ..) = self.on_page((x + w / 2.0, y + h / 2.0, 0.0, 0.0));
        ((cx - w / 2.0, cy - h / 2.0, w, h), if item.is_rule() { self.turn.transform() } else { turn })
    }

    /// Run `draw`, which draws the line as its fields have it, turned as the line
    /// is on the page.
    pub(crate) fn paint_turned(&self, p: &dyn Painter, draw: impl FnOnce() -> Result<(), JsValue>) -> Result<(), JsValue> {
        let (x, y) = self.origin();
        self.turn.transform().paint(p, (x, y, 0.0, 0.0), draw)
    }
}

/// The page's side of a text that lies on its side: the frame it is laid out in,
/// from `(0, 0)` as wide as `area` is high, put on `area`.
#[derive(Clone, Copy)]
pub(crate) struct Stand {
    pub(crate) flow: TextFlow,
    pub(crate) area: Xywh,
}

impl Stand {
    /// Where the point `(along, down)` of the frame is on the page.
    fn point(&self, (along, down): (f64, f64)) -> (f64, f64) {
        let (x, y, w, h) = self.area;
        if self.flow.turn.quarters == 1 { (x + w - down, y + along) } else { (x + down, y + h - along) }
    }

    /// `rect` of the frame, where the order of the lines has it.
    fn ordered(&self, (x, y, w, h): Xywh) -> Xywh {
        (x, if self.flow.is_mirrored { self.area.2 - y - h } else { y }, w, h)
    }

    fn rect(&self, rect: Xywh) -> Xywh {
        let (x, y, w, h) = self.ordered(rect);
        between(self.point((x, y)), self.point((x + w, y + h)))
    }

    /// Put `line` of the frame on the page.
    pub(crate) fn line(&self, line: &mut PagedLine) {
        let own = line.box_on_page();
        let down = self.ordered(own).1 - own.1;
        let (left, baseline) = line.origin();
        let (x, y) = self.point((left, baseline + down));
        line.shift(x - left, y - baseline);
        line.turn.quarters = (line.turn.quarters + self.flow.turn.quarters) % 4;
    }

    /// The cells of `row`, which hold no text, each as a row of its own: its
    /// fill, and its borders on the sides that they are on now.
    pub(crate) fn cells(&self, row: &PagedTableRow) -> impl Iterator<Item = PagedTableRow> {
        let stand = *self;
        let (top, height) = (row.y_top, row.height_px);
        row.cells.clone().into_iter().flat_map(move |cell| {
            // The box of a merged cell is taller than its row's part of its borders.
            let is_whole = cell.v_merged_away || cell.height_px == height;
            let borders = stand.cell(&cell, (top, height), true, is_whole);
            let fill = (!is_whole).then(|| stand.cell(&cell, (top, cell.height_px), false, true));
            fill.into_iter().chain([borders])
        })
    }

    fn cell(&self, cell: &PagedTableCell, (top, height): (f64, f64), has_borders: bool, has_fill: bool) -> PagedTableRow {
        let (x, y, w, h) = self.rect((cell.x, top, cell.width_px, height));
        let edge = |edge: &Option<_>| edge.clone().filter(|_| has_borders);
        let [mut above, right, mut below, left] = [&cell.border_top, &cell.border_right, &cell.border_bottom, &cell.border_left].map(edge);
        if self.flow.is_mirrored {
            std::mem::swap(&mut above, &mut below);
        }
        let [top, right, bottom, left] = if self.flow.turn.quarters == 1 { [left, above, right, below] } else { [right, below, left, above] };
        let is_crossed = !self.flow.is_mirrored;
        let diagonals = cell.diagonals.clone().map(|d| if is_crossed { Box::new(CellDiagonals { down: d.up, up: d.down }) } else { d });
        let cell = PagedTableCell {
            lines: Vec::new(),
            nested: Vec::new(),
            x,
            width_px: w,
            height_px: h,
            fill_color: cell.fill_color.clone(),
            v_merged_away: cell.v_merged_away || !has_fill,
            border_top: top,
            border_bottom: bottom,
            border_left: left,
            border_right: right,
            diagonals,
        };
        PagedTableRow::new(vec![cell], y, h)
    }
}

/// The rectangle that has `a` and `b` for opposite corners.
fn between(a: (f64, f64), b: (f64, f64)) -> Xywh {
    (a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// How the text of a cell that lies on its side is set in the cell.
pub(crate) struct TurnedText {
    /// Where it stands across its lines (§17.4.83).
    pub(crate) align: CellVAlign,
    /// How long its lines are at the least, and at the most: never longer than the
    /// text of a page is high.
    pub(crate) needs: ContentWidth,
    /// How long the frame is that it is laid out in, and how much of that its
    /// lines take: what a row, or a page, has to have for it between the cell's
    /// top and bottom margins.
    pub(crate) length: f64,
    pub(crate) reach: f64,
}

/// By how much lines aligned by `align` move along themselves in a frame that is
/// one longer.
fn trails(align: LineAlign) -> f64 {
    match align {
        LineAlign::Left | LineAlign::Justify { last: Side::Left, .. } => 0.0,
        LineAlign::Center => 0.5,
        LineAlign::Right | LineAlign::Justify { last: Side::Right, .. } => 1.0,
    }
}

impl TextFlow {
    /// By how much a line aligned by `align`, or a table where that is `None`,
    /// moves down the page in a cell that is one higher.
    pub(crate) fn follows(self, align: Option<LineAlign>) -> f64 {
        let along = align.map_or(0.0, trails);
        if self.turn.quarters == 1 { along } else { 1.0 - along }
    }
}

/// How long `para` is in a frame `length` long it is laid out in.
fn reach_of(para: &ParagraphCache, length: f64) -> f64 {
    let layout = &para.layout;
    if matches!(layout.alignment, LineAlign::Justify { .. }) && para.lines.len() > 1 {
        return length;
    }
    let indents = layout.indent_left_px + layout.indent_right_px;
    let lines = para.lines.iter().enumerate().map(|(i, line)| {
        let first = if i == 0 { layout.indent_first_line_px } else { 0.0 };
        first + line.items.iter().map(|item| item.width).sum::<f64>()
    });
    lines.fold(0.0, f64::max) + indents
}

impl ParagraphCache {
    /// Give the drawings set in its lines, which are to be turned by `turn`, the
    /// room that they have there while they stay upright.
    pub(crate) fn keep_drawings_upright(&mut self, turn: LineTurn) {
        let laid = self.lines.iter_mut().flat_map(|line| &mut line.items);
        laid.chain(self.logical_items.iter_mut().flatten()).for_each(|item| item.keep_upright(turn.quarters == 1));
    }
}

impl TableCellCache {
    /// Lay the cell's text on its side, `align`ed across its lines, which are as
    /// long as `needs`. Gives how wide a column has to be for it.
    pub(crate) fn turn(&mut self, align: CellVAlign, needs: ContentWidth, fonts: &FontCache) -> ContentWidth {
        self.break_turned(needs.max, fonts);
        let depth = self.text_height();
        // One that is as good as empty is as long as its line is high.
        let first = self.blocks.iter().find_map(|block| match block {
            BlockCache::Paragraph(para) => Some(para.height(0..1).advance),
            BlockCache::Table(_) => None,
        });
        let page = page_text_height().unwrap_or(f64::INFINITY);
        let least = needs.min.max(first.unwrap_or(0.0)).min(page);
        let needs = ContentWidth { min: least, max: needs.max.min(page).max(least) };
        self.turned = Some(Box::new(TurnedText { align, needs, length: least, reach: least }));
        ContentWidth { min: depth, max: depth }
    }

    /// Break the lines of the cell's turned text again for a frame `length` long.
    fn break_turned(&mut self, length: f64, fonts: &FontCache) {
        for block in &mut self.blocks {
            if let BlockCache::Paragraph(para) = block {
                para.repack(length, fonts);
            }
        }
    }

    /// The least length from `at_least` on at which the lines of the cell's
    /// turned text fit in its width; the greatest that it can use where they fit
    /// at none. A search in so many steps: each breaks the lines again.
    pub(crate) fn turned_reach(&mut self, at_least: f64, fonts: &FontCache) -> f64 {
        const STEPS: usize = 12;
        let Some(needs) = self.turned.as_ref().map(|text| text.needs) else { return at_least };
        let width = self.text_width();
        let (mut short, mut long) = (at_least.max(needs.min), needs.max);
        if long <= short {
            return short;
        }
        let mut depth = |length: f64| {
            self.break_turned(length, fonts);
            self.text_height()
        };
        let room = width + 0.01;
        if depth(short) <= room {
            return short;
        }
        if depth(long) > room {
            return long;
        }
        for _ in 0..STEPS {
            if long - short < 1.0 {
                break;
            }
            let middle = (short + long) / 2.0;
            if depth(middle) <= room { long = middle } else { short = middle }
        }
        long
    }

    /// Lay the cell's turned text out in a frame that is `height` long, or as long
    /// as the text of a page. The tables in it have `settle` do so.
    pub(crate) fn lay_turned(&mut self, height: f64, fonts: &FontCache, mut settle: impl FnMut(&mut crate::wml::table::TableCache, f64)) {
        let length = page_text_height().map_or(height, |page| page.min(height)).max(0.0);
        self.break_turned(length, fonts);
        let mut reach = 0.0_f64;
        for block in &mut self.blocks {
            reach = reach.max(match block {
                BlockCache::Paragraph(para) => reach_of(para, length),
                BlockCache::Table(table) => {
                    settle(table, length);
                    table.col_widths_px.iter().sum()
                }
            });
        }
        if let Some(text) = &mut self.turned {
            (text.length, text.reach) = (length, reach.min(length));
        }
    }
}
