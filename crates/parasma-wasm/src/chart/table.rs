//! The table of the values under a plot (§21.2.2.54 `c:dTable`), with a column for each category
//! under its place on the axis and a row for each series.

use std::rc::Rc;

use ooxml_dml::types::{self as dml, TextBody};

use super::axes::{short, Field, Laid};
use super::labels::MAX_LABELS;
use super::layout::{Entry, Room};
use super::marks::{Drawn, Look, Rect};
use super::read::{chart_bool, number_label, Chart, Colors, Series};
use super::text::{Block, Lettering, Role};

/// Round the texts of a cell, px, and how much of the chart the table takes at most. Guessed.
const PAD: f64 = 3.0;
const SHARE: f64 = 0.5;

pub(super) struct Table {
    has_rows: bool,
    has_columns: bool,
    has_outline: bool,
    has_keys: bool,
    line: Rc<Look>,
    letters: Lettering,
}

impl Table {
    pub fn read(own: &dml::DataTable, all: Option<&TextBody>, colors: Colors) -> Table {
        let is = |flag: &Option<Box<dml::CTBoolean>>| chart_bool(flag.as_deref()).unwrap_or(false);
        Table {
            has_rows: is(&own.show_horz_border),
            has_columns: is(&own.show_vert_border),
            has_outline: is(&own.show_outline),
            has_keys: is(&own.show_keys),
            line: colors.stroke(own.sp_pr.as_deref(), colors.automatic_line()),
            letters: Lettering::of(own.tx_pr.as_deref(), Role::Label, all),
        }
    }
}

/// A table with its texts laid: the names of the categories, then the rows of the series.
pub(super) struct LaidTable<'a> {
    of: &'a Table,
    names: Vec<Block>,
    head: f64,
    rows: Vec<(Entry<'a>, Block, &'a Series)>,
    row: f64,
    key: f64,
    /// How wide the names of the series are.
    pub side: f64,
}

impl LaidTable<'_> {
    pub fn height(&self) -> f64 {
        self.head + self.row * self.rows.len() as f64
    }

    /// The box of it with the names of the series, under `plot`.
    pub fn bounds(&self, plot: Rect) -> Rect {
        Rect { x: plot.x - self.side, y: plot.bottom(), w: plot.w + self.side, h: self.height() }
    }
}

impl Chart {
    /// The table under a plot that is `wide` px wide. Declared: rows that would take more than half
    /// of the chart are left out, and so are the texts of columns that are narrower than a line is
    /// high.
    pub(super) fn lay_table<'a>(&'a self, own: &Laid, wide: f64, room: &Room) -> Option<LaidTable<'a>> {
        let of = self.table.as_ref().filter(|_| !own.field.is_flat && own.field.across.is_none())?;
        let pen = of.letters.pen(room.colors.theme, room.fonts);
        let line = pen.line();
        let column = wide * own.field.slots.step();
        let names: Vec<Block> = match column >= line {
            true => self.planes[0].categories.iter().take(MAX_LABELS).map(|name| pen.write(short(name), Some(column - PAD))).collect(),
            false => Vec::new(),
        };
        let head = names.iter().map(|name| name.h).fold(line, f64::max) + PAD;
        let row = line + PAD;
        let count = ((room.size.1 * SHARE - head) / row).max(1.0) as usize;
        let rows: Vec<_> = self.all_series().take(count).map(|(entry, series)| (entry, pen.write(short(entry.name), None), series)).collect();
        let key = if of.has_keys { line * 1.6 + PAD } else { 0.0 };
        let side = rows.iter().map(|(_, name, _)| name.w).fold(0.0, f64::max).min(room.size.0 / 3.0) + key + 2.0 * PAD;
        Some(LaidTable { of, names, head, rows, row, key, side })
    }

    /// Draw `table` under the plot of `field`.
    pub(super) fn draw_table(&self, table: LaidTable, field: &Field, room: &Room, out: &mut Drawn) {
        let whole = table.bounds(field.plot);
        let LaidTable { of, names, head, rows, row, key, side } = table;
        let line = Some(&of.line);
        let pen = of.letters.pen(room.colors.theme, room.fonts);
        let (left, top) = (whole.x + side, whole.y + head);
        let middle = |i: usize| field.cat.at(field.slots.middle(i));
        let half = field.slots.step() * field.cat.px() / 2.0;
        let count = names.len();
        for (i, name) in names.into_iter().enumerate().filter(|(i, _)| field.slots.has(*i)) {
            let at = (middle(i) - name.w / 2.0, whole.y + (head - name.h) / 2.0);
            out.text(name, at);
            if of.has_columns {
                out.line((middle(i) + half, whole.y), (middle(i) + half, whole.bottom()), line);
            }
        }
        // Each cell counts for one of the labels that a chart has at most.
        let mut cells = MAX_LABELS;
        for (n, (entry, name, series)) in rows.into_iter().enumerate() {
            let y = top + n as f64 * row;
            if of.has_rows || n == 0 && of.has_outline {
                out.line((whole.x, y), (whole.right(), y), line);
            }
            if key > 0.0 {
                entry.draw_key(Rect { x: whole.x + PAD, y, w: key - PAD, h: row }, (row * 0.45).round(), room.colors, out);
            }
            let down = (row - name.h) / 2.0;
            out.text(name, (whole.x + PAD + key, y + down));
            for (i, v) in series.values.iter().enumerate().take(count).filter(|(i, _)| field.slots.has(*i)) {
                let (Some(v), true) = (v, cells > 0) else { continue };
                cells -= 1;
                let text = pen.write(&number_label(*v, series.value_format.as_deref().unwrap_or("General"), self.date1904), None);
                let at = (middle(i) - text.w / 2.0, y + (row - text.h) / 2.0);
                out.text(text, at);
            }
        }
        if of.has_outline {
            for (from, to) in [((left, whole.y), (left, whole.bottom())), ((whole.right(), whole.y), (whole.right(), whole.bottom())), ((whole.x, top), (whole.x, whole.bottom())), ((whole.x, whole.bottom()), (whole.right(), whole.bottom()))] {
                out.line(from, to, line);
            }
        }
    }
}
