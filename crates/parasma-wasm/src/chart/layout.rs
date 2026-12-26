//! Where the parts of a chart stand (§21.2.2.88 `c:layout`). Each text is laid first and has its
//! box, and the plot has what they leave; then all of it is drawn.
//!
//! The distances between the parts are those of two charts that Office drew, at 96 dpi.

use std::rc::Rc;

use crate::engine::fonts::FontCache;
use crate::engine::geom::PathCmd;

use super::marks::{Drawn, Rect};
use super::axes::{short, Laid, Reading, ValueLabels};
use super::labels::MAX_LABELS;
use super::read::{At, Chart, ChartType, Colors, Group, Legend, LegendPos, Place, Plane, Series, Title, Words};
use super::series;
use super::table::LaidTable;
use super::trend::Trend;
use super::text::{Block, Lettering};

/// Between the frame of a chart and what is in it, and between a title and what is under it.
const EDGE: f64 = 8.0;
/// From the top of the chart to the first line of its title.
const TITLE_TOP: f64 = 12.0;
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
pub(super) const LABEL_SHARE: f64 = 0.4;

/// What a chart is laid out with.
pub(super) struct Room<'a> {
    pub size: (f64, f64),
    pub colors: Colors<'a>,
    pub fonts: &'a FontCache,
}

/// A text on its way into the chart, turned about the point `hold` of it, which stands at `at`.
pub(super) struct Set {
    pub text: Block,
    pub hold: (f64, f64),
    pub at: (f64, f64),
    pub turn: f64,
}

impl Set {
    /// `text`, turned by `turn`, in the middle of `at`.
    pub fn centred(text: Block, turn: f64, at: (f64, f64)) -> Self {
        Set { hold: (text.w / 2.0, text.h / 2.0), text, at, turn }
    }

    pub fn bounds(&self) -> Rect {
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

        let is_round = |plane: &&Plane| plane.groups.iter().any(|group| matches!(group.kind, ChartType::Pie | ChartType::Doughnut | ChartType::Radar));
        let (round, straight): (Vec<&Plane>, Vec<&Plane>) = self.planes.iter().partition(is_round);
        if !straight.is_empty() {
            self.draw_plot(&straight, free, room, &mut out);
        }
        if !round.is_empty() {
            // Guessed: the box of a round plot is a square.
            let side = free.w.min(free.h);
            let square = Rect { x: free.x + (free.w - side) / 2.0, y: free.y + (free.h - side) / 2.0, w: side, h: side };
            let plot = self.plot_place.map_or(square, |place| boxed(place, square, room.size));
            if straight.is_empty() {
                out.rect(plot, &self.plot_ground);
            }
            for plane in round {
                if plane.groups.iter().any(|group| group.kind == ChartType::Radar) {
                    self.draw_radar(plane, plot, room, &mut out);
                    continue;
                }
                for group in &plane.groups {
                    self.draw_pie(plane, group, plot, self.plot_place.is_some(), room, &mut out);
                }
            }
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

    /// The entries of the legend: the points of a chart whose colours vary by point, else all
    /// series, then the trend lines, without those that are deleted.
    pub fn legend_entries(&self) -> impl Iterator<Item = Entry<'_>> {
        let first = &self.planes[0];
        let is_one = self.planes.len() == 1 && first.groups.len() == 1;
        // The slices of a pie in a ring have the same names and colours as those of the ring.
        let are_slices = |plane: &Plane| plane.groups.iter().all(|group| matches!(group.kind, ChartType::Pie | ChartType::Doughnut));
        let varies = first.groups[0].varies && (is_one || self.planes.iter().all(are_slices));
        let of_points = varies.then_some(&first.categories).into_iter().flatten().enumerate();
        let of_points = of_points.map(|(i, name)| Entry { of: Of::Point(&first.groups[0], i), name });
        let of_series = self.all_series().filter(move |_| !varies).map(|(entry, _)| entry);
        let of_trends = self.planes.iter().flat_map(|plane| &plane.groups).flat_map(Group::trends).map(|(_, own)| Entry { of: Of::Trend(own), name: &own.name });
        let hidden = self.legend.as_ref().map_or(&[][..], |l| &l.hidden);
        of_points.chain(of_series).chain(of_trends).enumerate().filter(|(i, _)| !hidden.contains(i)).map(|(_, entry)| entry)
    }

    /// All series, each with its entry in the legend.
    pub fn all_series(&self) -> impl Iterator<Item = (Entry<'_>, &Series)> {
        self.planes.iter().flat_map(|plane| &plane.groups)
            .flat_map(|group| group.series.iter().enumerate().map(move |(i, own)| (Entry { of: Of::Series(group, i), name: &own.name }, own)))
    }

    /// Whether the plot has each series above the one before it. A legend beside it lists them so
    /// too. Guessed.
    fn stands_upwards(&self) -> bool {
        let [Plane { cat, groups, .. }] = &self.planes[..] else { return false };
        let [group] = &groups[..] else { return false };
        !group.varies && match group.kind {
            ChartType::Bar if group.is_horizontal => !group.is_stacked() && !cat.scaling.is_reversed,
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
        let square = (line * 0.45).round();
        // The keys of all entries stand in the middle of the widest one.
        let has_lines = self.legend_entries().any(|entry| entry.is_line());
        let key = if has_lines { LINE_KEY * line / 16.3 } else { square };
        let is_beside = matches!(legend.pos, LegendPos::Right | LegendPos::Left | LegendPos::TopRight);
        let own = legend.place.map(|place| boxed(place, Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }, room.size)).filter(|own| own.w > 1.0 && own.h > 1.0);
        let most = own.unwrap_or(match is_beside {
            true => Rect { w: w * LEGEND_SHARE, h: h - free.y - EDGE, ..Rect::default() },
            false => Rect { w: w - 2.0 * EDGE, h: h * LEGEND_SHARE, ..Rect::default() },
        });
        let row = line + LEGEND_ROW_GAP;
        let mut entries: Vec<Entry> = self.legend_entries().collect();
        if is_beside && self.stands_upwards() {
            entries.reverse();
        }
        // No more than would stand there in columns of one letter.
        let count = ((most.h / row).ceil() * if is_beside && own.is_none() { 1.0 } else { (most.w / (key + line)).ceil() }) as usize;
        let wide = (most.w - key - KEY_GAP).max(line);
        let entries: Vec<(Entry, Block)> = entries.into_iter().take(count.max(1)).map(|entry| (entry, pen.write(entry.name, Some(wide)))).collect();
        if entries.is_empty() {
            return None;
        }
        let column = entries.iter().map(|(_, text)| text.w).fold(0.0, f64::max) + key + KEY_GAP;
        let gap = LEGEND_ROW_GAP * 1.5;
        let columns = if is_beside && own.is_none() { 1 } else { (((most.w + gap) / (column + gap)) as usize).clamp(1, entries.len()) };

        // The rows, each as high as its highest entry.
        let mut rows: Vec<(f64, Vec<(Entry, Block)>)> = Vec::new();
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
            for (entry, text) in entries {
                entry.draw_key(Rect { x, y: y + tall / 2.0 - line / 2.0, w: key, h: line }, square, room.colors, &mut out);
                let wide = if is_row { text.w + key + KEY_GAP } else { column };
                let down = (tall - text.h) / 2.0;
                out.text(text, (x + key + KEY_GAP, y + down));
                x += wide + gap;
            }
            y += tall;
        }
        Some(out)
    }

    // ─── A plot between axes ────────────────────────────────────────────────

    /// The plot with its axes in `free`, or where the file has it.
    fn draw_plot(&self, planes: &[&Plane], free: Rect, room: &Room, out: &mut Drawn) {
        let reading = Reading { blanks: self.blanks, date1904: self.date1904 };
        let lay = |plot: Rect| -> Vec<Laid> { planes.iter().map(|plane| plane.lay(plot, reading, room)).collect() };
        // The table of the values has the names of the categories in place of their axis.
        let table = |laid: &mut [Laid], plot: Rect| {
            let own = laid.iter().find_map(|own| self.lay_table(own, plot.w, room))?;
            laid.iter_mut().for_each(|own| own.cat.leave_out_labels());
            Some(own)
        };
        let bounds = |laid: &[Laid], table: &Option<LaidTable>, plot: Rect| {
            let around = table.as_ref().map_or(plot, |table| plot.with(table.bounds(plot)));
            laid.iter().fold(around, |around, own| around.with(own.cat.bounds(plot)).with(own.val.bounds(plot)))
        };

        // The title of an axis stands on the side of its labels, at the end of what is left of the
        // chart.
        let titles: Vec<AxisTitle> = lay(free).iter().flat_map(|own| [&own.cat, &own.val]).filter_map(|run| {
            let title = run.axis.title.as_ref().filter(|_| !run.axis.is_deleted)?;
            let turn = title.letters.turn.unwrap_or(if run.is_upright { -90.0 } else { 0.0 });
            let along = if run.is_upright { free.h } else { free.w };
            Some(AxisTitle { title, text: title.block(room, along * TITLE_SHARE), turn, is_upright: run.is_upright, side: run.side })
        }).collect();
        let mut sides = [0.0; 4];
        for own in titles.iter().filter(|own| !own.title.is_over) {
            let (w, h) = own.text.turned(own.turn);
            let (side, wide) = match (own.is_upright, own.side < 0.0) {
                (true, true) => (0, w),
                (false, true) => (1, h),
                (true, false) => (2, w),
                (false, false) => (3, h),
            };
            sides[side] += wide + AXIS_TITLE_GAP;
        }
        let inner = free.inset(sides);

        // The plot is as large as its labels leave it, and what labels there are depends on how
        // large it is.
        let outer = self.plot_place.map(|place| (place.is_inner, boxed(place, inner, room.size)));
        let mut plot = outer.map_or(inner, |(_, own)| own);
        let mut laid = lay(plot);
        let mut under = table(&mut laid, plot);
        if outer.is_none_or(|(is_inner, _)| !is_inner) {
            let around = plot;
            for _ in 0..3 {
                let past = bounds(&laid, &under, plot);
                let next = around.inset([plot.x - past.x, plot.y - past.y, past.right() - plot.right(), past.bottom() - plot.bottom()]);
                if next == plot {
                    break;
                }
                plot = next;
                laid = lay(plot);
                under = table(&mut laid, plot);
            }
        }

        out.rect(plot, &self.plot_ground);
        for own in &laid {
            own.cat.draw_grid(plot, out);
            own.val.draw_grid(plot, out);
        }
        let draw_axes = |out: &mut Drawn| for own in &laid {
            own.val.draw_line(plot, out);
            own.cat.draw_line(plot, out);
        };
        // In the charts that Office drew, lines and points lie over the axes. Guessed: bars and areas
        // lie under them.
        let mut has_axes = false;
        for (plane, own) in planes.iter().zip(&laid) {
            for group in &plane.groups {
                if !has_axes && !matches!(group.kind, ChartType::Bar | ChartType::Area) {
                    draw_axes(out);
                    has_axes = true;
                }
                series::draw(group, &own.field, self.blanks, room.colors, out);
            }
        }
        if !has_axes {
            draw_axes(out);
        }
        let mut left = MAX_LABELS;
        for (plane, own) in planes.iter().zip(&laid) {
            for group in &plane.groups {
                self.draw_labels(plane, group, &own.field, &mut left, room, out);
                for (_, trend) in group.trends() {
                    trend.draw_label(&own.field, room, out);
                }
            }
        }
        let mut past = bounds(&laid, &under, plot);
        if let Some(under) = under {
            self.draw_table(under, &laid[0].field, room, out);
        }
        for own in laid {
            own.val.draw_labels(out);
            own.cat.draw_labels(out);
        }

        for AxisTitle { title, text, turn, is_upright, side } in titles {
            let (w, h) = text.turned(turn);
            let auto = match (is_upright, side < 0.0) {
                (true, true) => (past.x - AXIS_TITLE_GAP - w, plot.y + (plot.h - h) / 2.0),
                (true, false) => (past.right() + AXIS_TITLE_GAP, plot.y + (plot.h - h) / 2.0),
                (false, true) => (plot.x + (plot.w - w) / 2.0, past.y - AXIS_TITLE_GAP - h),
                (false, false) => (plot.x + (plot.w - w) / 2.0, past.bottom() + AXIS_TITLE_GAP),
            };
            // The next one on this side stands beyond it.
            past = past.with(Rect { x: auto.0, y: auto.1, w, h });
            let (x, y) = corner(title.place, auto, room.size);
            title.draw(Set::centred(text, turn, (x + w / 2.0, y + h / 2.0)), out);
        }
    }

    // ─── A radar ────────────────────────────────────────────────────────────

    fn draw_radar(&self, plane: &Plane, area: Rect, room: &Room, out: &mut Drawn) {
        let (cat, val) = (&plane.cat, &plane.val);
        let count = plane.categories.len().max(1);
        let pen = cat.letters.pen(room.colors.theme, room.fonts);
        let line = pen.line();
        let has_labels = !cat.is_deleted && cat.labels.is_some();
        // Labels that would stand in each other are left out.
        let most = (area.w.min(area.h) * 3.0 / line).max(1.0) as usize;
        let texts: Vec<(usize, Block)> = match has_labels {
            true => plane.categories.iter().enumerate().step_by(count.div_ceil(most)).map(|(i, name)| (i, pen.write(short(name), Some(room.size.0 / 4.0)))).collect(),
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
        let mut labels = ValueLabels::new(val, plane.value_format(), false, Reading { blanks: self.blanks, date1904: self.date1904 }, room);
        labels.line *= 0.6;
        let (scale, _) = plane.scale(r, &labels, self.blanks);
        let shown = count.min(MOST_SPOKES);
        if let Some(grid) = &val.gridlines {
            for v in scale.ticks() {
                let far = r * scale.at(v);
                if far > 0.0 {
                    out.path(ring(&|_| far, shown), Rect::default(), grid);
                }
            }
        }
        if !val.is_deleted {
            for i in 0..shown {
                out.line((cx, cy), at(i, r), Some(&val.line));
            }
        }
        for (i, text) in texts {
            // The nearest point of its box is on the spoke.
            let (sin, cos) = (i as f64 * turn).sin_cos();
            let (x, y) = at(i, r + AXIS_TITLE_GAP);
            let corner = (x + (sin - 1.0) / 2.0 * text.w, y - (cos + 1.0) / 2.0 * text.h);
            out.text(text, corner);
        }
        let mut left = MAX_LABELS;
        for group in &plane.groups {
            let mut points = Vec::new();
            for (si, series) in group.series.iter().enumerate() {
                let far = |i: usize| {
                    let v = series.values.get(i).copied().flatten().unwrap_or(0.0);
                    r * scale.at(scale.within(v)).clamp(0.0, 1.0)
                };
                let own = || (0..shown.min(series.values.len())).map(|i| at(i, far(i)));
                if !series.labels.is_empty() {
                    points.extend(own().enumerate().map(|(i, at)| (si, i, at)));
                }
                let outline = ring(&far, series.values.len().min(MOST_SPOKES));
                if group.is_filled {
                    out.path(outline, area, &series.look);
                    continue;
                }
                out.path(outline, Rect::default(), &series.line);
                for at in series.marker.iter().flat_map(|_| own()) {
                    out.marks.extend(series.marker.as_ref().map(|marker| series::symbol(marker, at)));
                }
            }
            self.draw_labels_at(plane, group, &points, &mut left, room, out);
        }
        // The values stand beside the first spoke.
        if !val.is_deleted && val.labels.is_some() {
            for v in scale.ticks() {
                let text = labels.write(v);
                let corner = (cx - AXIS_TITLE_GAP - text.w, cy - r * scale.at(v) - text.h / 2.0);
                out.text(text, corner);
            }
        }
    }
}

/// An entry of the legend.
#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    of: Of<'a>,
    pub name: &'a str,
}

/// What an entry of the legend is for.
#[derive(Clone, Copy)]
enum Of<'a> {
    Point(&'a Group, usize),
    Series(&'a Group, usize),
    Trend(&'a Trend),
}

impl Entry<'_> {
    fn is_line(&self) -> bool {
        match self.of {
            Of::Point(..) => false,
            Of::Series(group, _) => !group.is_filled && matches!(group.kind, ChartType::Line | ChartType::Scatter | ChartType::Radar),
            Of::Trend(_) => true,
        }
    }

    /// Its key in the middle of `at`: a square with sides of `side`, or a line.
    pub fn draw_key(&self, at: Rect, side: f64, colors: Colors, out: &mut Drawn) {
        let (x, y) = at.middle();
        let mut look = match self.of {
            Of::Trend(trend) => return out.line((at.x, y), (at.right(), y), Some(&trend.line)),
            Of::Series(group, i) if self.is_line() => {
                let series = &group.series[i];
                out.line((at.x, y), (at.right(), y), Some(&series.line));
                out.marks.extend(series.marker.as_ref().map(|marker| series::symbol(marker, (x, y))));
                return;
            }
            Of::Series(group, i) => group.series[i].look.clone(),
            Of::Point(group, i) => group.point_look(0, i, colors),
        };
        // Guessed: a thick line round the bars leaves something of the colour of their key.
        if let Some(line) = &mut Rc::make_mut(&mut look).line {
            line.width_px = line.width_px.min(side / 6.0);
        }
        out.rect(Rect { x: x - side / 2.0, y: y - side / 2.0, w: side, h: side }, &look);
    }
}

/// The title of an axis with its words laid.
struct AxisTitle<'a> {
    title: &'a Title,
    text: Block,
    turn: f64,
    is_upright: bool,
    /// On which side of the plot it stands: -1 at the left or above, else 1.
    side: f64,
}

/// The most categories of a radar chart. Declared: those after them are left out.
const MOST_SPOKES: usize = 2_000;

impl Title {
    /// Its words, `wide` px wide at most.
    fn block(&self, room: &Room, wide: f64) -> Block {
        self.words.block(&self.letters, Some(wide), room)
    }

    fn draw(&self, set: Set, out: &mut Drawn) {
        let around = set.bounds().inset([-AXIS_TITLE_GAP, -AXIS_TITLE_GAP / 2.0, -AXIS_TITLE_GAP, -AXIS_TITLE_GAP / 2.0]);
        out.rect(around, &self.look);
        set.draw(out);
    }
}

impl Words {
    /// They in `letters`, in lines that are `wide` px wide at most.
    pub fn block(&self, letters: &Lettering, wide: Option<f64>, room: &Room) -> Block {
        match self {
            Words::Plain(text) => letters.pen(room.colors.theme, room.fonts).write(text, wide),
            Words::Rich(body) => Block::of(&letters.rich(body, room.colors.theme, room.fonts), wide, room.fonts),
        }
    }
}

/// The box of the size `w`, `h` with its corner at `x`, `y`, or as near to that as it is inside
/// the chart.
pub(super) fn kept_in((x, y): (f64, f64), (w, h): (f64, f64), chart: (f64, f64)) -> Rect {
    Rect { x: x.min(chart.0 - w).max(0.0), y: y.min(chart.1 - h).max(0.0), w, h }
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
