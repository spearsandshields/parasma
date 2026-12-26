//! Sparklines: small charts, each in one cell, of the numbers in a range of cells. Excel 2010
//! added them, and a sheet has them in its list of extensions (§18.2.10). ECMA-376 does not
//! describe them. What stands here is from what Microsoft says of its own part of the format and
//! from files that Excel wrote, as far as no line says that it is guessed. Nothing of it was
//! compared with Excel.
//!
//! A sheet that is opened only learns which cells have one ([`read_sparks`]). The numbers are
//! read when a page of it shows some, and for all sparklines of the sheet at once: they can share
//! a scale, and how one looks must not hang on which of them were seen before.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::f64::consts::TAU;
use std::ops::Range;

use ooxml_sml::types::Color;
use wasm_bindgen::JsValue;

use crate::cull::Rect;
use crate::engine::paint::Painter;
use crate::engine::raw_xml::decode_char_refs;
use crate::engine::transform::Xywh;
use crate::engine::typed_xml::read_first;

use super::grid::SheetPage;
use super::index::{attr_bool_on, attr_val, next_tag, tag_name, SheetIndex};
use super::links::area;
use super::merges::{AreaOf, MergeRegion};
use super::model::{CellValue, ColorCtx};
use super::points::way;
use super::reads::Book;
use super::render::GRIDLINE_PX;
use super::spread::{over_rows, RowOver};
use super::SmlRenderer;

/// The most sparklines of a sheet, and the most cells that all their ranges have together.
/// Declared: the later sparklines do not show, nor does one whose range does not fit any more.
const MOST_SPARKS: usize = 1 << 15;
const MOST_CELLS: u64 = 1 << 21;

/// How far the look for the ranges of a sheet may go, a tenth of a second or two: how much one
/// costs for each sheet of the workbook, and one that is a name costs all that the workbook has
/// beside its sheets.
const MOST_LOOKED_AT: usize = 1 << 26;
const SHEET_LOOKED_AT: usize = 16;

/// Where a sparkline has more points than can be told apart, only the least and the greatest of
/// each stretch are drawn, with so many stretches to a pixel of the sheet at its own size.
const STRETCHES: f64 = 2.0;
/// How many points a view draws in all. Declared: the sparklines after them do not show.
const MOST_POINTS: usize = 1 << 19;

/// A point of a line that is as many heights of its cell off the scale is not drawn further off.
const FAR_OFF: f64 = 1e3;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Line,
    Column,
    /// Columns of one height, up for a number above 0 and down for one below.
    WinLoss,
}

/// What stands for an empty cell.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Empty {
    Nothing,
    Zero,
    /// The line goes on to the next point.
    Joined,
}

/// Where the scale of a sparkline ends.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    /// At the least or the greatest of its own numbers.
    Own,
    /// At that of all sparklines of the group.
    OfGroup,
    At(f64),
}

/// The colours of a group, by their elements. Those of points have the order in which they
/// count: a point that is several of these has the first one that shows.
///
/// Declared, not measured in Excel: this order. That a point is the first or the last can be
/// seen without a colour, and that it is the highest cannot.
const COLORS: [&[u8]; 8] =
    [b"colorHigh", b"colorLow", b"colorFirst", b"colorLast", b"colorNegative", b"colorMarkers", b"colorSeries", b"colorAxis"];
/// What says that these points are marked.
const MARKS: [&str; 6] = ["high", "low", "first", "last", "negative", "markers"];
const FIRST: u8 = 2;
const LAST: u8 = 3;
const SERIES: u8 = 6;
const AXIS: usize = 7;

/// What all sparklines of a group have in common.
#[derive(Debug, PartialEq)]
struct Group {
    kind: Kind,
    /// As in [`COLORS`]. Declared, not measured in Excel: one that is not named is black.
    colors: [String; COLORS.len()],
    /// Which of [`MARKS`] show.
    marks: [bool; MARKS.len()],
    line_px: f64,
    empty: Empty,
    /// Those of the scale at its foot and at its top.
    ends: [End; 2],
    shows_axis: bool,
    shows_hidden: bool,
    from_right: bool,
    /// Where the range with the days of its points stands in the file, if they are placed by days.
    days: Option<Range<u32>>,
}

impl Group {
    fn read(tag: &str) -> Self {
        let number = |name: &str| attr_val(tag, name)?.trim().parse().ok().filter(|number: &f64| number.is_finite());
        let end = |kind: &str, at: &str| match attr_val(tag, kind) {
            Some("group") => End::OfGroup,
            Some("custom") => number(at).map_or(End::Own, End::At),
            _ => End::Own,
        };
        Group {
            kind: match attr_val(tag, "type") {
                Some("column") => Kind::Column,
                Some("stacked") => Kind::WinLoss,
                _ => Kind::Line,
            },
            colors: std::array::from_fn(|_| "#000000".to_string()),
            marks: MARKS.map(|name| attr_bool_on(tag, name)),
            line_px: (number("lineWeight").unwrap_or(0.75) * 4.0 / 3.0).clamp(0.25, 100.0),
            empty: match attr_val(tag, "displayEmptyCellsAs") {
                Some("gap") => Empty::Nothing,
                Some("span") => Empty::Joined,
                _ => Empty::Zero,
            },
            ends: [end("minAxisType", "manualMin"), end("maxAxisType", "manualMax")],
            shows_axis: attr_bool_on(tag, "displayXAxis"),
            shows_hidden: attr_bool_on(tag, "displayHidden"),
            from_right: attr_bool_on(tag, "rightToLeft"),
            days: attr_bool_on(tag, "dateAxis").then_some(0..0),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Spark {
    /// Its row and its column.
    cell: (u32, u32),
    /// The place of its group.
    group: usize,
    /// Where its range stands in the file. One whose cells were deleted has none.
    data: Option<Range<u32>>,
}

/// The sparklines of a sheet.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Sparks {
    /// The place of the sheet among those that could be read.
    sheet: usize,
    groups: Vec<Group>,
    /// By their cells, from top to bottom and from left to right, one for each.
    list: Vec<Spark>,
    /// What each of `list` shows, once a page has asked for it.
    drawn: OnceCell<Vec<Option<Drawn>>>,
}

/// What a sparkline draws, in parts of the room that it has in its cell.
#[derive(Debug, PartialEq)]
struct Drawn {
    points: Vec<Point>,
    /// The width of a column.
    wide: f32,
    /// How far up from the foot the columns begin.
    base: f32,
    /// How far up the axis is, if it shows.
    axis: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Point {
    /// How far from the left it is, or the left edge of its column.
    x: f32,
    /// How far up from the foot, outside of 0 to 1 past a scale that the file gives. `None` breaks
    /// the line.
    y: Option<f32>,
    /// The place of its colour in [`COLORS`].
    color: u8,
}

/// Gives a sheet its sparklines, which are in its XML at `from`. The sheet is at the place `sheet`
/// among those that could be read.
///
/// Declared, not measured in Excel: of two in one cell the first in the file shows.
pub(super) fn read_sparks(index: &mut SheetIndex, sheet: usize, mut from: usize, colors: &ColorCtx) {
    let xml = &index.xml[..];
    let (mut groups, mut list): (Vec<Group>, Vec<Spark>) = Default::default();
    // The group that is being read, and the place that it gets with its first sparkline.
    let (mut group, mut place) = (None, 0);
    let (mut is_inside, mut data) = (false, None);
    while let Some((start, end)) = next_tag(xml, from) {
        from = end + 1;
        let Ok(tag) = std::str::from_utf8(&xml[start..from]) else { continue };
        let content = || from as u32..(from + xml[from..].iter().position(|&byte| byte == b'<').unwrap_or(0)) as u32;
        match tag_name(tag.as_bytes()) {
            (b"sparklineGroups", true) => break,
            (b"sparklineGroup", false) => {
                (group, place) = (Some(Group::read(tag)), groups.len());
                is_inside = false;
            }
            (b"sparkline", ends) => (is_inside, data) = (!ends, None),
            (b"f", false) if is_inside => data = Some(content()),
            (b"f", false) => {
                if let Some(days) = group.as_mut().and_then(|group| group.days.as_mut()) {
                    *days = content();
                }
            }
            (b"sqref", false) if is_inside => {
                let Some(cell) = text_at(xml, &content()).and_then(|text| area(text.split_whitespace().next()?)) else { continue };
                groups.extend(group.take());
                if place < groups.len() {
                    list.push(Spark { cell: cell.first(), group: place, data: data.take() });
                }
                if list.len() == MOST_SPARKS {
                    break;
                }
            }
            (name, false) => {
                let (Some(group), Some(at)) = (&mut group, COLORS.iter().position(|color| *color == name)) else { continue };
                let color: Option<Color> = read_first(tag.as_bytes());
                group.colors[at] = colors.or(color.as_ref(), "#000000");
            }
            _ => {}
        }
    }
    list.sort_by_key(|spark| spark.cell);
    list.dedup_by_key(|spark| spark.cell);
    index.sparks = Sparks { sheet, groups, list, drawn: OnceCell::new() }.into();
}

/// What stands at a place in the file.
fn text_at(xml: &[u8], at: &Range<u32>) -> Option<String> {
    std::str::from_utf8(&xml[at.start as usize..at.end as usize]).ok().map(decode_char_refs)
}

/// What a cell of a range is for a sparkline.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Empty,
    Number(f64),
    /// Left out, and a line goes on across it. Declared, not measured in Excel.
    Error,
    /// In a hidden row or column, and so as if it were not in the range.
    Hidden,
    /// A formula whose result the file does not have.
    Unknown,
}

impl Held {
    /// Declared, not measured in Excel: a text and a truth value count as 0, as they do in a chart.
    fn of(value: &CellValue) -> Self {
        match value {
            CellValue::Empty => Held::Empty,
            CellValue::Number(number) if number.is_finite() => Held::Number(*number),
            CellValue::Text(_) | CellValue::Bool(_) => Held::Number(0.0),
            CellValue::Number(_) | CellValue::Error(_) => Held::Error,
            CellValue::Unknown => Held::Unknown,
        }
    }

    /// The day in a cell, if it has one that Excel knows, from 1900 to 9999.
    ///
    /// Declared, not measured in Excel: the time of day does not count.
    fn day(value: &CellValue) -> Self {
        match value {
            CellValue::Number(number) if (0.0..2_958_466.0).contains(number) => Held::Number(number.floor()),
            _ => Held::Empty,
        }
    }
}

/// The cells of a range, row by row.
enum Series {
    /// There is no range, or its cells were deleted.
    None,
    /// It cannot be read, such as one in another file.
    Unknown,
    Cells { sheet: usize, area: MergeRegion, held: Vec<Held> },
}

/// A point of a sparkline: where it is, by its day or by how many cells come before, and its
/// number. `None` breaks the line.
type Place = (f64, Option<f64>);

/// The points of a sparkline from left to right.
struct Numbers {
    list: Vec<Place>,
    /// The first place and the last, and the least way from one to the next.
    places: (f64, f64),
    step: f64,
    least: f64,
    most: f64,
}

impl Numbers {
    /// `None` if one of them is not known. Declared, not measured in Excel: a point without a day
    /// is left out.
    fn of(held: &[Held], days: Option<&[Held]>, empty: Empty) -> Option<Self> {
        let seen = held.iter().enumerate().filter(|(_, held)| **held != Held::Hidden);
        let mut cells: Vec<(f64, Held)> = match days {
            None => seen.enumerate().map(|(place, (_, held))| (place as f64, *held)).collect(),
            Some(days) => seen.filter_map(|(place, held)| if let Held::Number(day) = days.get(place)? { Some((*day, *held)) } else { None }).collect(),
        };
        cells.sort_by(|(a, _), (b, _)| a.total_cmp(b));
        let steps = cells.windows(2).map(|pair| pair[1].0 - pair[0].0).filter(|step| *step > 0.0);
        let step = steps.min_by(f64::total_cmp).unwrap_or(1.0);
        let places = (cells.first().map_or(0.0, |cell| cell.0), cells.last().map_or(0.0, |cell| cell.0));
        let mut list = Vec::with_capacity(cells.len());
        for (place, held) in cells {
            list.push((place, match (held, empty) {
                (Held::Number(number), _) => Some(number),
                (Held::Empty, Empty::Zero) => Some(0.0),
                (Held::Empty, Empty::Nothing) => None,
                (Held::Unknown, _) => return None,
                _ => continue,
            }));
        }
        let numbers = || list.iter().filter_map(|(_, number)| *number);
        let (least, most) = (numbers().fold(f64::INFINITY, f64::min), numbers().fold(f64::NEG_INFINITY, f64::max));
        Some(Numbers { list, places, step, least, most })
    }
}

/// Of very many `points` those that can be told apart on a sparkline of so many pixels across. The
/// first and the last one stay if they are marked. A stretch without a number breaks the line.
fn thinned(points: &[Point], wide: f64) -> Cow<'_, [Point]> {
    let long = points.len().div_ceil((wide * STRETCHES).ceil() as usize);
    if long <= 2 {
        return points.into();
    }
    let mut kept = Vec::new();
    for stretch in points.chunks(long) {
        let numbers = || stretch.iter().enumerate().filter_map(|(at, point)| Some((at, point.y?)));
        let by_number = |a: &(usize, f32), b: &(usize, f32)| a.1.total_cmp(&b.1);
        let (Some((least, _)), Some((most, _))) = (numbers().min_by(by_number), numbers().max_by(by_number)) else {
            kept.push(stretch[0]);
            continue;
        };
        let stays = |&(at, point): &(usize, &Point)| at == least || at == most || [FIRST, LAST].contains(&point.color);
        kept.extend(stretch.iter().enumerate().filter(stays).map(|(_, point)| *point));
    }
    kept.into()
}

impl Group {
    /// What a sparkline with these numbers shows on a scale from `least` to `most`.
    ///
    /// Columns begin at 0, or at the end of the scale that is nearest to it. Declared, not measured
    /// in Excel: where all numbers are the same, a line is in the middle and columns have their full
    /// height; the axis shows only if 0 lies between the ends of the scale, but always with
    /// [`Kind::WinLoss`].
    fn draw(&self, numbers: &Numbers, (mut least, mut most): (f64, f64)) -> Drawn {
        most = most.max(least);
        if self.kind == Kind::Column && least == most {
            (least, most) = (least.min(0.0), most.max(0.0));
        }
        let is_line = self.kind == Kind::Line;
        let zero = if self.kind == Kind::WinLoss { 0.5 } else { way(least, most, 0.0) };
        // Of halves, as in `way`.
        let half = most / 2.0 - least / 2.0;
        let up = |number: f64| match self.kind {
            Kind::Line if half > 0.0 => ((number / 2.0 - least / 2.0) / half).clamp(-FAR_OFF, FAR_OFF),
            Kind::Line => 0.5,
            // On the side of its number, however short it is.
            Kind::Column if number > 0.0 => way(least, most, number).max(zero + 1e-4),
            Kind::Column => way(least, most, number).min(zero - 1e-4),
            Kind::WinLoss => if number > 0.0 { 1.0 } else { 0.0 },
        };
        let (first, last) = numbers.places;
        let across = last - first + if is_line { 0.0 } else { numbers.step };
        let wide = if is_line { 0.0 } else { numbers.step / across };
        let is_number = |(_, number): &Place| number.is_some();
        let edges = [numbers.list.iter().position(is_number), numbers.list.iter().rposition(is_number)];
        let point = |(at, &(place, number)): (usize, &Place)| {
            let x = if across > 0.0 { (place - first) / across } else { 0.5 };
            let is = [number == Some(numbers.most), number == Some(numbers.least), Some(at) == edges[0], Some(at) == edges[1], number.is_some_and(|number| number < 0.0), is_line];
            let color = (0..MARKS.len()).find(|&mark| self.marks[mark] && is[mark]).map_or(SERIES, |mark| mark as u8);
            Point { x: if self.from_right { 1.0 - x - wide } else { x } as f32, y: number.map(|number| up(number) as f32), color }
        };
        // Neither a 0 nor what is no number has a column.
        let shows = |&(_, &(_, number)): &(usize, &Place)| is_line || number.is_some_and(|number| number != 0.0);
        Drawn {
            points: numbers.list.iter().enumerate().filter(shows).map(point).collect(),
            wide: wide as f32,
            base: zero as f32,
            axis: (self.shows_axis && (self.kind == Kind::WinLoss || least < 0.0 && most > 0.0)).then_some(zero as f32),
        }
    }
}

impl SmlRenderer {
    /// The cells of the range that stands at a place in the sheet `own`, none of them read yet.
    /// `looks` and `cells` are how far the look for ranges may go and how many cells they may have
    /// from here on.
    ///
    /// Whole columns and rows end with what their sheet has. Declared, not measured in Excel: any
    /// other range counts with all its cells, so that those that are yet to be filled leave room.
    fn spark_series(&self, own: usize, at: &Range<u32>, looks: &mut usize, cells: &mut u64) -> Series {
        let Some(text) = text_at(&self.indexes[own].xml, at) else { return Series::Unknown };
        if text.trim().is_empty() || text.contains("#REF!") {
            return Series::None;
        }
        let mut look = |names: usize, cost: usize| {
            *looks = looks.checked_sub(cost)?;
            self.look_up(own, &text, names)
        };
        let goal = look(0, SHEET_LOOKED_AT * self.indexes.len()).or_else(|| look(1, self.book.after_sheets.len()));
        let Some((sheet, area)) = goal.and_then(|goal| Some((goal.sheet, goal.cells?))) else { return Series::Unknown };
        let (_, _, last_row, last_col) = self.indexes[sheet].content_bounds.unwrap_or_default();
        let area = area.to_the_end(last_row, last_col);
        let size = u64::from(area.max_row - area.min_row + 1) * u64::from(area.max_col - area.min_col + 1);
        let Some(left) = cells.checked_sub(size) else { return Series::Unknown };
        *cells = left;
        Series::Cells { sheet, area, held: vec![Held::Empty; size as usize] }
    }

    /// What each of the sparklines of a sheet shows.
    ///
    /// Declared: one with a formula whose result the file does not have, or whose range cannot be
    /// read, does not show, nor do those whose scale it has a part in.
    fn drawn_sparks(&self, own: usize) -> Vec<Option<Drawn>> {
        let Sparks { groups, list, .. } = &*self.indexes[own].sparks;
        // The range of each sparkline, and then the days of each group.
        let (mut looks, mut cells) = (MOST_LOOKED_AT, MOST_CELLS);
        let texts = list.iter().map(|spark| &spark.data).chain(groups.iter().map(|group| &group.days));
        let mut all: Vec<Series> =
            texts.map(|at| at.as_ref().map_or(Series::None, |at| self.spark_series(own, at, &mut looks, &mut cells))).collect();
        let shows_hidden = |place: usize| list.get(place).is_none_or(|spark| groups[spark.group].shows_hidden);

        let mut areas: Vec<Vec<AreaOf>> = vec![Vec::new(); self.indexes.len()];
        for (place, series) in all.iter().enumerate() {
            if let Series::Cells { sheet, area, .. } = series {
                areas[*sheet].push((*area, place as u16));
            }
        }
        for (index, areas) in self.indexes.iter().zip(areas).filter(|(_, areas)| !areas.is_empty()) {
            over_rows(index, &self.shared_strings, self.formats.date1904, areas, &mut |RowOver { row, areas, values }| {
                for &(area, place) in areas {
                    let Series::Cells { held, .. } = &mut all[usize::from(place)] else { continue };
                    let wide = (area.max_col - area.min_col + 1) as usize;
                    let held = &mut held[(row.row - area.min_row) as usize * wide..][..wide];
                    if row.hidden && !shows_hidden(usize::from(place)) {
                        held.fill(Held::Hidden);
                        continue;
                    }
                    let of = if usize::from(place) < list.len() { Held::of } else { Held::day };
                    let first = values.partition_point(|(col, _)| *col < area.min_col);
                    for (col, value) in values[first..].iter().take_while(|(col, _)| *col <= area.max_col) {
                        held[(col - area.min_col) as usize] = of(value);
                    }
                }
            });
        }

        let numbers: Vec<Option<Numbers>> = list.iter().enumerate().map(|(place, spark)| {
            let (days, group) = (&all[list.len() + spark.group], &groups[spark.group]);
            let days = match days {
                Series::None => None,
                Series::Unknown => return None,
                Series::Cells { held, .. } => Some(&held[..]),
            };
            match &all[place] {
                Series::None => Numbers::of(&[], days, group.empty),
                Series::Unknown => None,
                Series::Cells { sheet, area, held } => {
                    let index = &self.indexes[*sheet];
                    let hidden: Vec<bool> = (area.min_col..=area.max_col).map(|col| !group.shows_hidden && index.col_hidden(col)).collect();
                    let seen: Vec<Held> = held.iter().zip(hidden.iter().cycle()).map(|(held, hides)| if *hides { Held::Hidden } else { *held }).collect();
                    Numbers::of(&seen, days, group.empty)
                }
            }
        }).collect();
        // The ends that each group has in common, if all of its numbers are known.
        let mut common = vec![Some((f64::INFINITY, f64::NEG_INFINITY)); groups.len()];
        for (spark, numbers) in list.iter().zip(&numbers) {
            let ends = &mut common[spark.group];
            *ends = ends.zip(numbers.as_ref()).map(|((least, most), numbers)| (least.min(numbers.least), most.max(numbers.most)));
        }
        list.iter().zip(numbers).map(|(spark, numbers)| {
            let numbers = numbers.filter(|numbers| numbers.least <= numbers.most)?;
            let group = &groups[spark.group];
            let end = |end: End, own: f64, common: Option<f64>| match end {
                End::Own => Some(own),
                End::OfGroup => common,
                End::At(place) => Some(place),
            };
            let common = common[spark.group];
            let least = end(group.ends[0], numbers.least, common.map(|ends| ends.0))?;
            let most = end(group.ends[1], numbers.most, common.map(|ends| ends.1))?;
            Some(group.draw(&numbers, (least, most)))
        }).collect()
    }
}

// How a sparkline lies in its cell. Declared, not measured in Excel: all of this.

/// What stays free around it, where the cell has the room, and the most of the width and the
/// height of a cell that this takes at each side.
const GAP_PX: f64 = 3.0;
const GAP_PART: f64 = 1.0 / 6.0;
/// The part of its place that a column takes, and how wide a place is that has room for a gap.
const COLUMN_PART: f64 = 0.75;
const LEAST_PLACE_PX: f64 = 2.0;
/// How far a dot goes past the line on both sides.
const DOT_PX: f64 = 1.5;
/// The least height of a column.
const STUB_PX: f64 = 1.0;
/// A cell with less room than this shows none.
const LEAST_ROOM_PX: f64 = 3.0;

impl Sparks {
    /// Finds out what those of the sheet `sheet` of a `book` show, if that is not known yet.
    pub(super) fn work_out(&self, book: &SmlRenderer, sheet: usize) {
        self.drawn.get_or_init(|| book.drawn_sparks(sheet));
    }

    #[cfg(test)]
    pub(crate) fn is_drawn(&self) -> bool {
        self.drawn.get().is_some()
    }

    /// The cells with one, from top to bottom.
    pub(super) fn cells(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.list.iter().map(|spark| spark.cell)
    }

    /// Those in the rows and columns of a page, given by the first and the last, and in the cells
    /// `others`, each by its place and with the box that `place` gives its cell. The `book` finds
    /// out what they show.
    pub(super) fn boxes(
        &self,
        rows: (u32, u32),
        cols: (u32, u32),
        others: impl Iterator<Item = (u32, u32)>,
        place: impl Fn((u32, u32)) -> Option<Xywh>,
        book: &dyn Book,
    ) -> Vec<(u16, Xywh)> {
        if self.list.is_empty() {
            return Vec::new();
        }
        let from = |row: u32| self.list.partition_point(|spark| spark.cell.0 < row);
        let inside = (from(rows.0)..from(rows.1 + 1)).filter(|&at| (cols.0..=cols.1).contains(&self.list[at].cell.1));
        let others = others.filter_map(|cell| self.list.binary_search_by_key(&cell, |spark| spark.cell).ok());
        let boxes: Vec<_> = others.chain(inside).filter_map(|at| Some((at as u16, place(self.list[at].cell)?))).collect();
        if !boxes.is_empty() {
            book.work_out_sparks(self.sheet);
        }
        boxes
    }

    /// Draws the sparklines that `view` shows of a page whose corner is at `(ox, oy)`.
    pub(super) fn paint(p: &dyn Painter, page: &SheetPage, view: Rect, (ox, oy): (f64, f64)) -> Result<(), JsValue> {
        let Some(drawn) = page.sparks.drawn.get() else { return Ok(()) };
        let mut left = MOST_POINTS;
        for &(at, (x, y, w, h)) in &page.spark_boxes {
            let at = usize::from(at);
            let is_seen = x < view.x1 && x + w > view.x0 && y < view.y1 && y + h > view.y0;
            let (Some(drawn), true) = (&drawn[at], is_seen) else { continue };
            let room = (ox + x + GRIDLINE_PX, oy + y + GRIDLINE_PX, w - GRIDLINE_PX, h - GRIDLINE_PX);
            if room.2.min(room.3) >= LEAST_ROOM_PX {
                page.sparks.groups[page.sparks.list[at].group].paint(p, drawn, room, &mut left)?;
            }
        }
        Ok(())
    }
}

impl Group {
    /// Draws one in this room if the view has `room_for` its points.
    fn paint(&self, p: &dyn Painter, drawn: &Drawn, (x, y, w, h): Xywh, room_for: &mut usize) -> Result<(), JsValue> {
        let is_line = self.kind == Kind::Line;
        // The radius of the dot that marks a point.
        let dot = self.line_px / 2.0 + DOT_PX;
        let gap = |size: f64| GAP_PX.min(size * GAP_PART).max(if is_line { dot.min(size / 4.0) } else { 0.0 });
        let (gap_x, gap_y) = (gap(w), gap(h));
        let (left, foot) = (x + gap_x, y + h - gap_y);
        let (wide, high) = (w - 2.0 * gap_x, h - 2.0 * gap_y);
        let points = thinned(&drawn.points, wide);
        let Some(rest) = room_for.checked_sub(points.len()) else { return Ok(()) };
        *room_for = rest;
        let place = |point: &Point| Some((left + f64::from(point.x) * wide, foot - f64::from(point.y?) * high));

        if is_line {
            // What the file says of its scale can take the line out of the cell.
            p.save();
            p.begin_path();
            p.rect(x, y, w, h);
            p.clip();
            p.set_stroke_style_str(&self.colors[usize::from(SERIES)]);
            p.set_line_width(self.line_px);
            // Piece by piece: where two of them met at a sharp angle, the canvas would draw a tip
            // that is far higher than the number. A wide line gets round corners instead.
            p.begin_path();
            let pieces = || points.windows(2).filter_map(|pair| place(&pair[0]).zip(place(&pair[1])));
            for (from, to) in pieces() {
                p.move_to(from.0, from.1);
                p.line_to(to.0, to.1);
            }
            p.stroke();
            if self.line_px > 1.0 {
                p.set_fill_style_str(&self.colors[usize::from(SERIES)]);
                p.begin_path();
                for (_, (x, y)) in pieces() {
                    p.move_to(x + self.line_px / 2.0, y);
                    p.arc(x, y, self.line_px / 2.0, 0.0, TAU)?;
                }
                p.fill();
            }
        } else {
            let slot = f64::from(drawn.wide) * wide;
            let column = if slot < LEAST_PLACE_PX { slot.max(1.0) } else { slot * COLUMN_PART };
            let base = foot - f64::from(drawn.base) * high;
            let mut color = None;
            for point in &*points {
                let Some((x, end)) = place(point) else { continue };
                if color.replace(point.color) != Some(point.color) {
                    p.set_fill_style_str(&self.colors[usize::from(point.color)]);
                }
                let (top, foot) = if point.y > Some(drawn.base) { (end.min(base - STUB_PX), base) } else { (base, end.max(base + STUB_PX)) };
                // A line down its middle and not a box, so that all are as many pixels wide.
                let x = x + (slot - column) / 2.0 + (column / 2.0).floor();
                p.fill_on_pixels(x, top, x, foot, column, 0.0);
            }
        }
        if let Some(axis) = drawn.axis {
            let y = foot - f64::from(axis) * high;
            p.set_fill_style_str(&self.colors[AXIS]);
            p.fill_on_pixels(left, y, left + wide, y, 1.0, 0.0);
        }
        if is_line {
            let dots: Vec<_> = points.iter().filter(|point| point.color != SERIES).filter_map(|point| Some((point.color, place(point)?))).collect();
            for alike in dots.chunk_by(|a, b| a.0 == b.0) {
                p.set_fill_style_str(&self.colors[usize::from(alike[0].0)]);
                p.begin_path();
                for &(_, (x, y)) in alike {
                    p.move_to(x + dot, y);
                    p.arc(x, y, dot, 0.0, TAU)?;
                }
                p.fill();
            }
            p.restore();
        }
        Ok(())
    }
}
