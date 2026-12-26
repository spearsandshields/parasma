//! Where the parts of a chart stand (§21.2.2.88 `c:layout`). Each text is laid first and has its
//! box, and the plot has what they leave; then all of it is drawn.
//!
//! The distances between the parts are those of two charts that Office drew, at 96 dpi.

use std::rc::Rc;

use crate::engine::fonts::FontCache;
use crate::engine::geom::PathCmd;

use super::marks::{Drawn, Rect};
use super::read::{At, Axis, Chart, ChartType, Colors, Legend, LegendPos, Place, Title, Words};
use super::scale::{Scale, Scaling};
use super::series::{self, Field, Slots};
use super::text::{Block, Pen};

/// Between the frame of a chart and what is in it, and between a title and what is under it.
const EDGE: f64 = 8.0;
/// From the top of the chart to the first line of its title.
const TITLE_TOP: f64 = 12.0;
/// Between an axis and its labels: of the values, and of the categories.
const VALUE_GAP: f64 = 10.0;
const CATEGORY_GAP: f64 = 8.0;
/// Between the labels of an axis and its title.
const AXIS_TITLE_GAP: f64 = 4.0;
/// Between the rows of a legend, between a key and its text, after the texts of a legend, and
/// between the plot and the keys.
const LEGEND_ROW_GAP: f64 = 8.0;
const KEY_GAP: f64 = 3.0;
const LEGEND_EDGE: f64 = 14.0;
const LEGEND_PLOT_GAP: f64 = 21.0;
/// How wide the key of a line is, for letters of 10 points.
const LINE_KEY: f64 = 26.0;

/// The most of the chart that a title, a legend beside or under the plot, and the labels of the
/// categories take. Guessed.
const TITLE_SHARE: f64 = 0.8;
const LEGEND_SHARE: f64 = 0.4;
const LABEL_SHARE: f64 = 0.4;

/// What a chart is laid out with.
pub(super) struct Room<'a> {
    pub size: (f64, f64),
    pub colors: Colors<'a>,
    pub fonts: &'a FontCache,
}

/// A text on its way into the chart, turned about the point `hold` of it, which stands at `at`.
pub(super) struct Set {
    text: Block,
    hold: (f64, f64),
    at: (f64, f64),
    turn: f64,
}

impl Set {
    /// `text`, turned by `turn`, in the middle of `at`.
    pub fn centred(text: Block, turn: f64, at: (f64, f64)) -> Self {
        Set { hold: (text.w / 2.0, text.h / 2.0), text, at, turn }
    }

    fn bounds(&self) -> Rect {
        let (w, h) = self.text.turned(self.turn);
        let (sin, cos) = self.turn.to_radians().sin_cos();
        let (dx, dy) = (self.text.w / 2.0 - self.hold.0, self.text.h / 2.0 - self.hold.1);
        let middle = (self.at.0 + dx * cos - dy * sin, self.at.1 + dx * sin + dy * cos);
        Rect { x: middle.0 - w / 2.0, y: middle.1 - h / 2.0, w, h }
    }

    pub fn draw(self, out: &mut Drawn) {
        out.turned(self.text, self.hold, self.at, self.turn);
    }
}

impl Chart {
    pub fn draw(&self, room: &Room) -> Drawn {
        let mut out = Drawn::default();
        let (w, h) = room.size;
        let frame = Rect { x: 0.0, y: 0.0, w, h };
        out.rect(frame, &self.ground);
        let mut free = frame.inset([EDGE; 4]);

        let title = self.title.as_ref().map(|title| {
            let (text, turn) = (title.block(room, w * TITLE_SHARE), title.letters.turn.unwrap_or(0.0));
            let (tw, th) = text.turned(turn);
            if !title.is_over {
                free = free.inset([0.0, TITLE_TOP + th + AXIS_TITLE_GAP - free.y, 0.0, 0.0]);
            }
            let (x, y) = corner(title.place, ((w - tw) / 2.0, TITLE_TOP), room.size);
            (title, Set::centred(text, turn, (x + tw / 2.0, y + th / 2.0)))
        });
        let legend = self.legend.as_ref().and_then(|legend| self.lay_legend(legend, &mut free, room));

        match self.group.kind {
            ChartType::Pie | ChartType::Doughnut | ChartType::Radar => {
                // Guessed: the box of a round plot is a square.
                let side = free.w.min(free.h);
                let square = Rect { x: free.x + (free.w - side) / 2.0, y: free.y + (free.h - side) / 2.0, w: side, h: side };
                let plot = self.plot_place.map_or(square, |place| boxed(place, square, room.size));
                out.rect(plot, &self.plot_ground);
                match self.group.kind {
                    ChartType::Radar => self.draw_radar(plot, room, &mut out),
                    _ => self.draw_pie(plot, self.plot_place.is_some(), room, &mut out),
                }
            }
            _ => self.draw_plot(free, room, &mut out),
        }

        if let Some((title, set)) = title {
            title.draw(set, &mut out);
        }
        if let Some(legend) = legend {
            out.marks.extend(legend.marks);
        }
        out
    }

    // ─── The legend ─────────────────────────────────────────────────────────

    /// The entries of the legend with the points or series that they are for, without those that
    /// are deleted. Each is the place of its text among the categories or the series.
    pub fn legend_entries(&self) -> impl Iterator<Item = (usize, &str)> {
        let group = &self.group;
        let of_points = group.varies.then_some(&group.categories).into_iter().flatten().map(String::as_str);
        let of_series = (!group.varies).then_some(&group.series).into_iter().flatten().map(|s| s.name.as_str());
        let hidden = self.legend.as_ref().map_or(&[][..], |l| &l.hidden);
        of_points.chain(of_series).enumerate().filter(|(i, _)| !hidden.contains(i))
    }

    /// Whether the plot has each series above the one before it. A legend beside it lists them so
    /// too. Guessed.
    fn stands_upwards(&self) -> bool {
        let group = &self.group;
        !group.varies && match group.kind {
            ChartType::Bar if group.is_horizontal => !group.is_stacked() && !self.cat_axis.scaling.is_reversed,
            ChartType::Bar | ChartType::Area => group.is_stacked(),
            _ => false,
        }
    }

    /// The legend in its place, which it takes from `free` unless it lies over the plot.
    ///
    /// Declared: entries that there is no room for are left out. Guessed: those above or under
    /// the plot stand in columns that are all as wide as the widest entry.
    fn lay_legend(&self, legend: &Legend, free: &mut Rect, room: &Room) -> Option<Drawn> {
        let (w, h) = room.size;
        let pen = legend.letters.pen(room.colors.theme, room.fonts);
        let line = pen.line();
        let has_lines = !self.group.varies && matches!(self.group.kind, ChartType::Line | ChartType::Scatter | ChartType::Radar);
        let key = if has_lines { LINE_KEY * line / 16.3 } else { (line * 0.45).round() };
        let is_beside = matches!(legend.pos, LegendPos::Right | LegendPos::Left | LegendPos::TopRight);
        let own = legend.place.map(|place| boxed(place, Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }, room.size)).filter(|own| own.w > 1.0 && own.h > 1.0);
        let most = own.unwrap_or(match is_beside {
            true => Rect { w: w * LEGEND_SHARE, h: h - free.y - EDGE, ..Rect::default() },
            false => Rect { w: w - 2.0 * EDGE, h: h * LEGEND_SHARE, ..Rect::default() },
        });
        let row = line + LEGEND_ROW_GAP;
        let mut entries: Vec<(usize, &str)> = self.legend_entries().collect();
        if is_beside && self.stands_upwards() {
            entries.reverse();
        }
        // No more than would stand there in columns of one letter.
        let count = ((most.h / row).ceil() * if is_beside && own.is_none() { 1.0 } else { (most.w / (key + line)).ceil() }) as usize;
        let wide = (most.w - key - KEY_GAP).max(line);
        let entries: Vec<(usize, Block)> = entries.into_iter().take(count.max(1)).map(|(i, name)| (i, pen.write(name, Some(wide)))).collect();
        if entries.is_empty() {
            return None;
        }
        let column = entries.iter().map(|(_, text)| text.w).fold(0.0, f64::max) + key + KEY_GAP;
        let gap = LEGEND_ROW_GAP * 1.5;
        let columns = if is_beside && own.is_none() { 1 } else { (((most.w + gap) / (column + gap)) as usize).clamp(1, entries.len()) };

        // The rows, each as high as its highest entry.
        let mut rows: Vec<(f64, Vec<(usize, Block)>)> = Vec::new();
        let mut high = 0.0;
        for (n, entry) in entries.into_iter().enumerate() {
            if n % columns == 0 {
                rows.push((0.0, Vec::new()));
            }
            let (of_row, in_row) = rows.last_mut()?;
            let grown = (entry.1.h + LEGEND_ROW_GAP - *of_row).max(0.0);
            if high + grown > most.h + 0.5 && n > 0 {
                break;
            }
            *of_row += grown;
            high += grown;
            in_row.push(entry);
        }
        // In one row each entry is as wide as it is.
        let is_row = rows.len() == 1 && columns > 1;
        let across = if is_row {
            rows[0].1.iter().map(|(_, text)| text.w + key + KEY_GAP + gap).sum::<f64>() - gap
        } else {
            columns as f64 * (column + gap) - gap
        };

        let at = match own {
            Some(own) => {
                // Its rows share the height that it has.
                let more = ((own.h - high) / rows.len() as f64).max(0.0);
                rows.iter_mut().for_each(|row| row.0 += more);
                Rect { x: own.x + ((own.w - across) / 2.0).max(0.0), w: across, ..own }
            }
            None => {
                let middle = free.y + (h - free.y) / 2.0;
                let (x, y) = match legend.pos {
                    LegendPos::Right => (w - LEGEND_EDGE - across, (middle - high / 2.0).max(free.y)),
                    LegendPos::Left => (LEGEND_EDGE, (middle - high / 2.0).max(free.y)),
                    LegendPos::TopRight => (w - LEGEND_EDGE - across, free.y),
                    LegendPos::Bottom => ((w - across) / 2.0, h - EDGE - high),
                    LegendPos::Top => ((w - across) / 2.0, free.y),
                };
                let (x, y) = corner(legend.place, (x, y), room.size);
                Rect { x, y, w: across, h: high }
            }
        };
        if !legend.is_over {
            let (beside, above) = (across + LEGEND_PLOT_GAP + LEGEND_EDGE - EDGE, high + EDGE);
            *free = free.inset(match legend.pos {
                LegendPos::Right | LegendPos::TopRight => [0.0, 0.0, beside, 0.0],
                LegendPos::Left => [beside, 0.0, 0.0, 0.0],
                LegendPos::Bottom => [0.0, 0.0, 0.0, above],
                LegendPos::Top => [0.0, above, 0.0, 0.0],
            });
        }

        let mut out = Drawn::default();
        let around = [-EDGE, 0.0, -EDGE, 0.0];
        out.rect(at.inset(around), &legend.look);
        let mut y = at.y;
        for (tall, entries) in rows {
            let mut x = at.x;
            for (i, text) in entries {
                self.draw_key(i, Rect { x, y: y + tall / 2.0 - line / 2.0, w: key, h: line }, has_lines, room.colors, &mut out);
                let wide = if is_row { text.w + key + KEY_GAP } else { column };
                let down = (tall - text.h) / 2.0;
                out.text(text, (x + key + KEY_GAP, y + down));
                x += wide + gap;
            }
            y += tall;
        }
        Some(out)
    }

    /// The key of entry `i`, in the middle of `at`.
    fn draw_key(&self, i: usize, at: Rect, is_line: bool, colors: Colors, out: &mut Drawn) {
        let (x, y) = at.middle();
        if is_line {
            let series = &self.group.series[i];
            out.line((at.x, y), (at.right(), y), Some(&series.line));
            if let Some(marker) = &series.marker {
                out.marks.push(series::symbol(marker, (x, y)));
            }
            return;
        }
        let mut look = if self.group.varies { self.group.point_look(0, i, colors) } else { self.group.series[i].look.clone() };
        // Guessed: a thick line round the bars leaves something of the colour of their key.
        if let Some(line) = &mut Rc::make_mut(&mut look).line {
            line.width_px = line.width_px.min(at.w / 6.0);
        }
        out.rect(Rect { y: y - at.w / 2.0, h: at.w, ..at }, &look);
    }

    // ─── A plot between two axes ────────────────────────────────────────────

    /// The plot with its axes in `free`, or where the file has it.
    fn draw_plot(&self, free: Rect, room: &Room, out: &mut Drawn) {
        let (val, cat) = (&self.val_axis, &self.cat_axis);
        // The titles of the axes stand at the sides of what is left of the chart, those of an
        // axis on its end before it.
        let title = |axis: &Axis, is_upright: bool| {
            let title = axis.title.as_ref().filter(|_| !axis.is_deleted)?;
            let turn = title.letters.turn.unwrap_or(if is_upright { -90.0 } else { 0.0 });
            let along = if is_upright { free.h } else { free.w };
            Some((title.block(room, along * TITLE_SHARE), turn))
        };
        let is_flat = self.group.is_horizontal;
        let (up, across) = if is_flat { (cat, val) } else { (val, cat) };
        let (up_title, across_title) = (title(up, true), title(across, false));
        let mut inner = free;
        let mut sides = [0.0; 4];
        if let (Some((text, turn)), Some(own)) = (&up_title, &up.title) {
            if !own.is_over {
                sides[0] = text.turned(*turn).0 + AXIS_TITLE_GAP;
            }
        }
        if let (Some((text, turn)), Some(own)) = (&across_title, &across.title) {
            if !own.is_over {
                sides[3] = text.turned(*turn).1 + AXIS_TITLE_GAP;
            }
        }
        inner = inner.inset(sides);

        // The plot is as large as its labels leave it, and what labels there are depends on how
        // large it is.
        let outer = self.plot_place.map(|place| (place.is_inner, boxed(place, inner, room.size)));
        let mut plot = outer.map_or(inner, |(_, own)| own);
        let mut axes = self.lay_axes(plot, room);
        if outer.is_none_or(|(is_inner, _)| !is_inner) {
            let around = plot;
            for _ in 0..3 {
                let past = axes.bounds(plot);
                let next = around.inset([plot.x - past.x, plot.y - past.y, past.right() - plot.right(), past.bottom() - plot.bottom()]);
                if next == plot {
                    break;
                }
                plot = next;
                axes = self.lay_axes(plot, room);
            }
        }

        out.rect(plot, &self.plot_ground);
        for at in axes.scale.ticks() {
            let at = axes.scale.at(at);
            let ends = match is_flat {
                true => ((plot.x + at * plot.w, plot.y), (plot.x + at * plot.w, plot.bottom())),
                false => ((plot.x, plot.bottom() - at * plot.h), (plot.right(), plot.bottom() - at * plot.h)),
            };
            out.line(ends.0, ends.1, val.gridlines.as_ref());
        }
        let field = Field { plot, scale: &axes.scale, slots: &axes.slots, is_flat, is_cut: axes.is_cut };
        series::draw(&self.group, &field, self.blanks, room.colors, out);

        // The axis of the categories stands at 0, or at the end of the values that is nearest.
        if !cat.is_deleted {
            let at = axes.scale.at(axes.scale.within(0.0));
            let ends = match is_flat {
                true => ((plot.x + at * plot.w, plot.y), (plot.x + at * plot.w, plot.bottom())),
                false => ((plot.x, plot.bottom() - at * plot.h), (plot.right(), plot.bottom() - at * plot.h)),
            };
            out.line(ends.0, ends.1, Some(&cat.line));
        }
        self.draw_labels(&field, room, out);
        let past = axes.bounds(plot);
        for set in axes.labels {
            set.draw(out);
        }

        if let (Some((text, turn)), Some(own)) = (up_title, &up.title) {
            let (w, h) = text.turned(turn);
            let auto = (past.x - AXIS_TITLE_GAP - w, plot.y + (plot.h - h) / 2.0);
            let (x, y) = corner(own.place, auto, room.size);
            own.draw(Set::centred(text, turn, (x + w / 2.0, y + h / 2.0)), out);
        }
        if let (Some((text, turn)), Some(own)) = (across_title, &across.title) {
            let (w, h) = text.turned(turn);
            let auto = (plot.x + (plot.w - w) / 2.0, past.bottom() + AXIS_TITLE_GAP);
            let (x, y) = corner(own.place, auto, room.size);
            own.draw(Set::centred(text, turn, (x + w / 2.0, y + h / 2.0)), out);
        }
    }

    /// The scale of a plot and the labels round it.
    fn lay_axes(&self, plot: Rect, room: &Room) -> Axes {
        let (group, val, cat) = (&self.group, &self.val_axis, &self.cat_axis);
        let is_flat = group.is_horizontal;
        let is_percent = group.is_percent();
        let mut labels = Vec::new();

        let pen = val.letters.pen(room.colors.theme, room.fonts);
        let line = pen.line();
        let label = |v: f64| val.value_label(v, group.value_format.as_deref(), is_percent, self.date1904);
        let (scale, is_cut) = self.scale(plot, is_flat, line, &|v| pen.write(&label(v), None).w);
        if !val.is_deleted && val.has_labels {
            for v in scale.ticks() {
                let text = pen.write(&label(v), None);
                let at = scale.at(v);
                labels.push(match is_flat {
                    true => Set { hold: (text.w / 2.0, 0.0), text, at: (plot.x + at * plot.w, plot.bottom() + CATEGORY_GAP), turn: 0.0 },
                    false => Set { hold: (text.w, text.h / 2.0), text, at: (plot.x - VALUE_GAP, plot.bottom() - at * plot.h), turn: 0.0 },
                });
            }
            // The caption of the display units (§21.2.2.46 `dispUnitsLbl`). Declared: it stands
            // over the labels of the values, not turned beside the axis.
            if let Some((_, Some(name))) = val.unit {
                let text = pen.write(name, None);
                labels.push(Set { hold: (0.0, text.h), text, at: (plot.x - VALUE_GAP, plot.y - line / 2.0), turn: 0.0 });
            }
        }

        let slots = Slots {
            count: group.categories.len().max(1),
            from: if is_flat { plot.y } else { plot.x },
            len: if is_flat { plot.h } else { plot.w },
            // Horizontal bars list categories bottom-up, so the first is at the
            // bottom; `maxMin` reverses either direction.
            is_reversed: is_flat != cat.scaling.is_reversed,
        };
        if !cat.is_deleted && cat.has_labels && group.kind != ChartType::Scatter {
            let pen = cat.letters.pen(room.colors.theme, room.fonts);
            if is_flat {
                label_rows(&group.categories, &slots, &pen, plot.x - VALUE_GAP, room.size.0 * LABEL_SHARE, &mut labels);
            } else {
                label_columns(&group.categories, &slots, &pen, cat.letters.turn, plot.bottom() + CATEGORY_GAP, room.size.1 * LABEL_SHARE, &mut labels);
            }
        }
        Axes { scale, is_cut, slots, labels }
    }

    /// The scale of the values in `plot`, and whether some are past its ends. `wide` is how wide the
    /// label of a value is.
    pub fn scale(&self, plot: Rect, is_flat: bool, line: f64, wide: &dyn Fn(f64) -> f64) -> (Scale, bool) {
        let group = &self.group;
        let own = &self.val_axis.scaling;
        let mut range: Option<(f64, f64)> = None;
        for ci in 0..group.categories.len() {
            for (_, top) in group.plotted(ci, self.blanks).into_iter().flatten().filter(|(_, top)| own.log_base.is_none() || *top > 0.0) {
                range = Some(range.map_or((top, top), |(lo, hi)| (lo.min(top), hi.max(top))));
            }
        }
        let (lo, hi) = range.unwrap_or((0.0, 1.0));
        let fits = |count: f64, step: f64| match is_flat {
            true => count * (wide(hi).max(wide(lo)).max(wide(step)) + line / 2.0) <= plot.w,
            false => count * line * 1.4 <= plot.h,
        };
        let scale = if group.is_percent() {
            // All parts of a whole are on its axis, and no more.
            let least = if lo < 0.0 { -1.0 } else { 0.0 };
            Scale::of(&Scaling { min: own.min.or(Some(least)), max: own.max.or(Some(1.0)), ..own.clone() }, (least, 1.0), &fits)
        } else {
            Scale::of(own, (lo, hi), &fits)
        };
        let is_cut = lo < scale.min || hi > scale.max;
        (scale, is_cut)
    }

    // ─── A radar ────────────────────────────────────────────────────────────

    fn draw_radar(&self, area: Rect, room: &Room, out: &mut Drawn) {
        let (group, cat) = (&self.group, &self.cat_axis);
        let count = group.categories.len().max(1);
        let pen = cat.letters.pen(room.colors.theme, room.fonts);
        let line = pen.line();
        let has_labels = !cat.is_deleted && cat.has_labels;
        // Labels that would stand in each other are left out.
        let most = (area.w.min(area.h) * 3.0 / line).max(1.0) as usize;
        let texts: Vec<(usize, Block)> = match has_labels {
            true => group.categories.iter().enumerate().step_by(count.div_ceil(most)).map(|(i, name)| (i, pen.write(short(name), Some(room.size.0 / 4.0)))).collect(),
            false => Vec::new(),
        };
        let (wide, high) = texts.iter().fold((0.0f64, 0.0f64), |(w, h), (_, text)| (w.max(text.w), h.max(text.h)));
        let (cx, cy) = area.middle();
        let r = (area.w / 2.0 - wide - AXIS_TITLE_GAP).min(area.h / 2.0 - high - AXIS_TITLE_GAP).max(1.0);
        let turn = std::f64::consts::TAU / count as f64;
        let at = |i: usize, far: f64| {
            let (sin, cos) = (i as f64 * turn).sin_cos();
            (cx + far * sin, cy - far * cos)
        };
        let ring = |far: &dyn Fn(usize) -> f64, last: usize| {
            let mut path = super::marks::along(&(0..last).map(|i| at(i, far(i))).collect::<Vec<_>>());
            path.push(PathCmd::Close);
            path
        };
        // Guessed: the steps of a radar may stand closer than those of an upright axis.
        let (scale, _) = self.scale(Rect { h: r, ..area }, false, line * 0.6, &|_| 0.0);
        let shown = count.min(MOST_SPOKES);
        if let Some(grid) = &self.val_axis.gridlines {
            for v in scale.ticks() {
                let far = r * scale.at(v);
                if far > 0.0 {
                    out.path(ring(&|_| far, shown), Rect::default(), grid);
                }
            }
        }
        for i in 0..shown {
            out.line((cx, cy), at(i, r), Some(&self.val_axis.line));
        }
        for (i, text) in texts {
            // The nearest point of its box is on the spoke.
            let (sin, cos) = (i as f64 * turn).sin_cos();
            let (x, y) = at(i, r + AXIS_TITLE_GAP);
            let corner = (x + (sin - 1.0) / 2.0 * text.w, y - (cos + 1.0) / 2.0 * text.h);
            out.text(text, corner);
        }
        let mut points = Vec::new();
        for (si, series) in group.series.iter().enumerate() {
            let far = |i: usize| {
                let v = series.values[i].unwrap_or(0.0);
                r * scale.at(scale.within(v)).clamp(0.0, 1.0)
            };
            if !series.labels.is_empty() {
                points.extend((0..shown.min(series.values.len())).map(|i| (si, i, at(i, far(i)))));
            }
            out.path(ring(&far, series.values.len().min(MOST_SPOKES)), Rect::default(), &series.line);
        }
        self.draw_labels_at(&points, room, out);
    }
}

/// The most categories of a radar chart. Declared: those after them are left out.
const MOST_SPOKES: usize = 2_000;

/// What the axes of a plot have.
struct Axes {
    scale: Scale,
    is_cut: bool,
    slots: Slots,
    labels: Vec<Set>,
}

impl Axes {
    /// The box of `plot` with the labels.
    fn bounds(&self, plot: Rect) -> Rect {
        let mut ends = [plot.x, plot.y, plot.right(), plot.bottom()];
        for set in &self.labels {
            let own = set.bounds();
            ends = [ends[0].min(own.x), ends[1].min(own.y), ends[2].max(own.right()), ends[3].max(own.bottom())];
        }
        Rect { x: ends[0], y: ends[1], w: ends[2] - ends[0], h: ends[3] - ends[1] }
    }
}

/// The most letters of the name of a category that an axis shows. Declared: those after them are
/// left out.
const MAX_NAME: usize = 255;

fn short(name: &str) -> &str {
    name.char_indices().nth(MAX_NAME).map_or(name, |(end, _)| &name[..end])
}

/// The labels of categories one above the other, ending at `right`.
fn label_rows(names: &[String], slots: &Slots, pen: &Pen, right: f64, most: f64, labels: &mut Vec<Set>) {
    let step = (pen.line() / slots.step()).ceil().max(1.0) as usize;
    for (i, name) in names.iter().enumerate().step_by(step) {
        let text = pen.write(short(name), Some(most));
        labels.push(Set { hold: (text.w, text.h / 2.0), text, at: (right, slots.middle(i)), turn: 0.0 });
    }
}

/// The labels of categories side by side, from `top` on down.
///
/// Those that the file does not turn stand upright if each has room, in several lines if need
/// be. Guessed: they turn by 45 degrees if that gives them room, else by 90, and where that is
/// not enough either some are left out. A label that is longer than `most` goes on in a line of
/// its own.
fn label_columns(names: &[String], slots: &Slots, pen: &Pen, turn: Option<f64>, top: f64, most: f64, labels: &mut Vec<Set>) {
    let line = pen.line();
    // On its end each label takes a line of the axis.
    let step = (line / slots.step()).ceil().max(1.0) as usize;
    let shown = || names.iter().map(|name| short(name)).enumerate().step_by(step);
    let room = slots.step() * step as f64;
    let gap = line / 4.0;
    let turn = turn.unwrap_or_else(|| {
        let widest_word = |name: &str| name.split_whitespace().map(|word| pen.write(word, None).w).fold(0.0, f64::max);
        if shown().all(|(_, name)| widest_word(name) <= room - gap) {
            0.0
        } else if room * std::f64::consts::FRAC_1_SQRT_2 >= line {
            -45.0
        } else {
            -90.0
        }
    });
    let is_upright = turn == 0.0;
    // Those that the file has upright leave some out instead.
    let more = if is_upright {
        let widest = shown().map(|(_, name)| pen.write(name, Some((room - gap).max(line * 3.0))).w).fold(0.0, f64::max);
        ((widest + gap) / room).ceil().max(1.0) as usize
    } else {
        1
    };
    for (i, name) in shown().step_by(more) {
        let wide = if is_upright { (room * more as f64 - gap).max(1.0) } else { most };
        let text = pen.write(name, Some(wide));
        let (sin, cos) = turn.to_radians().sin_cos();
        // The end of a label that turns stands under its category, the first one of one that
        // goes down.
        let hold = match () {
            _ if is_upright => (text.w / 2.0, 0.0),
            _ if turn < 0.0 => (text.w, text.h / 2.0),
            _ => (0.0, text.h / 2.0),
        };
        let down = if is_upright || sin.abs() > 0.999 { 0.0 } else { text.h / 2.0 * cos.abs() };
        labels.push(Set { hold, text, at: (slots.middle(i), top + down), turn });
    }
}

impl Title {
    /// Its words, `wide` px wide at most.
    fn block(&self, room: &Room, wide: f64) -> Block {
        match &self.words {
            Words::Plain(text) => self.letters.pen(room.colors.theme, room.fonts).write(text, Some(wide)),
            Words::Rich(body) => Block::of(&self.letters.rich(body, room.colors.theme, room.fonts), Some(wide), room.fonts),
        }
    }

    fn draw(&self, set: Set, out: &mut Drawn) {
        let around = set.bounds().inset([-AXIS_TITLE_GAP, -AXIS_TITLE_GAP / 2.0, -AXIS_TITLE_GAP, -AXIS_TITLE_GAP / 2.0]);
        out.rect(around, &self.look);
        set.draw(out);
    }
}

/// Where a part has its corner that would have it at `auto`.
pub(super) fn corner(place: Option<Place>, auto: (f64, f64), (w, h): (f64, f64)) -> (f64, f64) {
    let at = |own: Option<At>, auto: f64, size: f64| match own {
        Some(At::Edge(share)) => share * size,
        Some(At::Factor(share)) => auto + share * size,
        None => auto,
    };
    let Place { x, y, .. } = place.unwrap_or_default();
    (at(x, auto.0, w), at(y, auto.1, h))
}

/// The box that `place` gives a part that would have the box `auto`.
fn boxed(place: Place, auto: Rect, (w, h): (f64, f64)) -> Rect {
    let (x, y) = corner(Some(place), (auto.x, auto.y), (w, h));
    let size = |own: Option<At>, from: f64, auto: f64, size: f64| match own {
        Some(At::Edge(share)) => share * size - from,
        Some(At::Factor(share)) => share * size,
        None => auto,
    };
    Rect { x, y, w: size(place.w, x, auto.w, w).max(1.0), h: size(place.h, y, auto.h, h).max(1.0) }
}
