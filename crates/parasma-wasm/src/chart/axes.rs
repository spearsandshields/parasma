//! The axes of a plot: where each one runs, its scale and its steps, its lines and its labels.
//!
//! The distances are those of two charts that Office drew, at 96 dpi.

use std::borrow::Cow;

use super::layout::{Room, Set, LABEL_SHARE};
use super::marks::{Drawn, Rect};
use super::read::{number_label, Axis, Blanks, ChartType, Crosses, Group, LabelsAt, Plane, Series, Ticks};
use super::scale::{Scale, Scaling};
use super::text::{Block, Pen};
use super::trend::Trend;

/// Between an axis and its labels, of an upright one and of one that runs across, and how much
/// more there is beside its marks.
const SIDE_GAP: (f64, f64) = (10.0, 2.5);
const UNDER_GAP: (f64, f64) = (8.0, 1.0);

/// How far the marks of an axis stand out, and those of its smaller steps. The second is guessed.
const TICK: f64 = 4.5;
const MINOR_TICK: f64 = 3.0;

/// How far apart the marks between categories are at least, px. Guessed.
const TICKS_APART: f64 = 4.0;

/// The way of an axis through its plot, px. It is negative where the axis goes left or up.
#[derive(Clone, Copy)]
pub(super) struct Track {
    from: f64,
    len: f64,
}

impl Track {
    fn new(plot: Rect, is_upright: bool, is_reversed: bool) -> Self {
        let (from, len) = if is_upright { (plot.bottom(), -plot.h) } else { (plot.x, plot.w) };
        if is_reversed { Track { from: from + len, len: -len } } else { Track { from, len } }
    }

    /// Where `share` of it is behind.
    pub fn at(&self, share: f64) -> f64 {
        self.from + share * self.len
    }

    /// 1 if it goes right or down, else -1.
    pub fn sign(&self) -> f64 {
        self.len.signum()
    }

    pub fn px(&self) -> f64 {
        self.len.abs()
    }
}

/// Where the categories are along their axis, in shares of it.
pub(super) struct Slots<'a> {
    /// How many the axis has room for.
    count: usize,
    /// Whether the first one is at the beginning of the axis and the last one at its end.
    pub is_mid: bool,
    /// The places of the categories on an axis of dates, which has room for all days between.
    pub places: Option<&'a [i64]>,
}

impl Slots<'_> {
    /// How much of the axis one of them has.
    pub fn step(&self) -> f64 {
        1.0 / if self.is_mid { self.count.saturating_sub(1).max(1) } else { self.count } as f64
    }

    /// The middle of category `i`.
    pub fn middle(&self, i: usize) -> f64 {
        self.of_place(self.places.map_or(i as f64, |places| places.get(i).copied().unwrap_or(0) as f64))
    }

    /// Whether category `i` is on the axis.
    pub fn has(&self, i: usize) -> bool {
        self.places.is_none_or(|places| places.get(i).is_some_and(|place| (0..self.count as i64).contains(place)))
    }

    fn of_place(&self, place: f64) -> f64 {
        if self.is_mid && self.count > 1 { place * self.step() } else { (place + 0.5) / self.count as f64 }
    }

    /// The place after `share` of the axis.
    fn place_at(&self, share: f64) -> f64 {
        if self.is_mid && self.count > 1 { share / self.step() } else { share * self.count as f64 - 0.5 }
    }

    /// Where the mark before place `place` is: on it if its axis is crossed there.
    fn before(&self, place: f64) -> f64 {
        if self.is_mid { self.of_place(place) } else { place / self.count as f64 }
    }
}

/// A plot between two axes.
pub(super) struct Field<'a> {
    pub plot: Rect,
    /// Whether the values go across, as those of horizontal bars do.
    pub is_flat: bool,
    pub cat: Track,
    pub val: Track,
    pub scale: Scale,
    /// The scale of the first values of points, in place of the categories.
    pub across: Option<Scale>,
    pub slots: Slots<'a>,
    /// Where the axis of the categories is, px.
    pub foot: f64,
    /// Whether some values are past the ends of the axis.
    pub is_cut: bool,
}

impl Field<'_> {
    /// Where the value `v` is along its axis, px. It is near the plot, whatever the value is.
    pub fn of_value(&self, v: f64) -> f64 {
        self.val.at(self.scale.at(v).clamp(-10.0, 11.0))
    }

    /// The point that is `along` px along the axis of the categories and `up` px along the other.
    pub fn put(&self, along: f64, up: f64) -> (f64, f64) {
        if self.is_flat { (up, along) } else { (along, up) }
    }

    /// Where point `i` of `series` is along its axis, which has a place for it, px.
    pub fn along(&self, series: &Series, i: usize) -> f64 {
        self.cat.at(match (&self.across, series.xs.get(i)) {
            (Some(across), Some(x)) => across.at(x.unwrap_or(0.0)).clamp(-10.0, 11.0),
            _ => self.slots.middle(i),
        })
    }

    /// Where the value `v` of point `i` is in `series`.
    pub fn point(&self, series: &Series, i: usize, v: f64) -> (f64, f64) {
        self.put(self.along(series, i), self.of_value(v))
    }

    /// How much of the axis of the categories is before `x`, which is a number on it or, as
    /// categories are at 1, 2, 3, a place between them.
    pub fn share(&self, x: f64) -> f64 {
        self.across.as_ref().map_or_else(|| self.slots.of_place(x - 1.0), |across| across.at(x)).clamp(-10.0, 11.0)
    }

    /// The number after `share` of the axis.
    pub fn of_share(&self, share: f64) -> f64 {
        self.across.as_ref().map_or_else(|| self.slots.place_at(share) + 1.0, |across| across.of(share))
    }

    /// Where the value `v` at the number `x` is.
    pub fn at(&self, x: f64, v: f64) -> (f64, f64) {
        self.put(self.cat.at(self.share(x)), self.of_value(v))
    }

    /// Whether point `i` of `series` has a place along the axis, be it past its ends.
    pub fn has(&self, series: &Series, i: usize) -> bool {
        match &self.across {
            Some(across) => series.xs.get(i).copied().flatten().is_some_and(|x| across.log_base.is_none() || x > 0.0),
            None => true,
        }
    }
}

/// A plot with its axes in their places.
pub(super) struct Laid<'a> {
    pub field: Field<'a>,
    pub cat: Run<'a>,
    pub val: Run<'a>,
}

/// An axis in its place, px.
pub(super) struct Run<'a> {
    pub axis: &'a Axis,
    pub is_upright: bool,
    /// Where its steps are along it, and the smaller ones between them.
    steps: Vec<f64>,
    minor: Vec<f64>,
    /// Where it crosses the other axis, and to which side its marks stand out from there: 1 for
    /// right or down, else -1.
    at: f64,
    out: f64,
    /// Where its labels end that are nearest to it, and on which side of that they are.
    edge: f64,
    pub side: f64,
    labels: Vec<Set>,
}

impl<'a> Run<'a> {
    /// The axis that crosses `other` after `share` of it.
    fn new(axis: &'a Axis, is_upright: bool, other: Track, share: f64) -> Self {
        // The labels are on the side where the other axis begins. Guessed: they are at its end if
        // the axis is there because all values are below 0.
        let out = if axis.crosses == Crosses::Max || share > 1.0 - 1e-9 { other.sign() } else { -other.sign() };
        let at = other.at(share);
        let (from, side) = match axis.labels {
            Some(LabelsAt::Low) => (other.at(0.0), -other.sign()),
            Some(LabelsAt::High) => (other.at(1.0), other.sign()),
            _ => (at, out),
        };
        let (gap, more) = if is_upright { SIDE_GAP } else { UNDER_GAP };
        let has_marks = (axis.ticks.outer || axis.minor_ticks.outer) && from == at && side == out;
        let gap = (gap + if has_marks { more } else { 0.0 }) * axis.offset;
        Run { axis, is_upright, steps: Vec::new(), minor: Vec::new(), at, out, edge: from + side * gap, side, labels: Vec::new() }
    }

    fn has_labels(&self) -> bool {
        !self.axis.is_deleted && self.axis.labels.is_some()
    }

    /// Put `text` beside the axis, `along` px along it.
    fn put(&mut self, text: Block, turn: f64, along: f64) {
        let (w, h) = text.turned(turn);
        let at = match self.is_upright {
            true => (self.edge + self.side * w / 2.0, along),
            false => (along, self.edge + self.side * h / 2.0),
        };
        self.labels.push(Set::centred(text, turn, at));
    }

    /// The box of `plot` with the marks and the labels of the axis.
    pub fn bounds(&self, plot: Rect) -> Rect {
        let mut around = plot;
        if self.axis.is_deleted {
            return around;
        }
        if self.axis.ticks.outer && !self.steps.is_empty() {
            let to = self.at + self.out * TICK;
            around = around.with(match self.is_upright {
                true => Rect { x: to, y: plot.y, w: 0.0, h: 0.0 },
                false => Rect { x: plot.x, y: to, w: 0.0, h: 0.0 },
            });
        }
        self.labels.iter().fold(around, |around, set| around.with(set.bounds()))
    }

    /// The lines from its steps through `plot`.
    pub fn draw_grid(&self, plot: Rect, out: &mut Drawn) {
        for (steps, line) in [(&self.minor, &self.axis.minor_gridlines), (&self.steps, &self.axis.gridlines)] {
            for at in steps {
                let (from, to) = match self.is_upright {
                    true => ((plot.x, *at), (plot.right(), *at)),
                    false => ((*at, plot.y), (*at, plot.bottom())),
                };
                out.line(from, to, line.as_ref());
            }
        }
    }

    /// Its line along `plot` with the marks of its steps.
    pub fn draw_line(&self, plot: Rect, out: &mut Drawn) {
        if self.axis.is_deleted || self.axis.line.line.is_none() {
            return;
        }
        let point = |along: f64, across: f64| if self.is_upright { (across, along) } else { (along, across) };
        let (from, to) = if self.is_upright { (plot.y, plot.bottom()) } else { (plot.x, plot.right()) };
        out.line(point(from, self.at), point(to, self.at), Some(&self.axis.line));
        for (steps, Ticks { outer, inner }, long) in [(&self.minor, self.axis.minor_ticks, MINOR_TICK), (&self.steps, self.axis.ticks, TICK)] {
            if !outer && !inner {
                continue;
            }
            let ends = [if inner { -long } else { 0.0 }, if outer { long } else { 0.0 }].map(|far| self.at + self.out * far);
            for along in steps {
                out.line(point(*along, ends[0]), point(*along, ends[1]), Some(&self.axis.line));
            }
        }
    }

    pub fn leave_out_labels(&mut self) {
        self.labels.clear();
    }

    pub fn draw_labels(self, out: &mut Drawn) {
        for set in self.labels {
            set.draw(out);
        }
    }
}

/// How a chart is read where its axes need it.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    pub blanks: Blanks,
    pub date1904: bool,
}

impl Plane {
    /// The axes round `plot`.
    pub fn lay(&self, plot: Rect, reading: Reading, room: &Room) -> Laid<'_> {
        let (cat, val) = (&self.cat, &self.val);
        let is_flat = self.is_flat();
        let count = self.dates.as_ref().map_or(self.categories.len(), |dates| dates.count).max(1);
        let ahead = if self.has_numbers() { 0 } else { self.groups.iter().flat_map(Group::trends).map(|own| own.ahead(count, val.is_mid)).max().unwrap_or(0) };
        let slots = Slots {
            count: count + ahead,
            is_mid: val.is_mid,
            places: self.dates.as_ref().map(|dates| &dates.places[..]),
        };
        let cat_track = Track::new(plot, is_flat, cat.scaling.is_reversed);
        let val_track = Track::new(plot, !is_flat, val.scaling.is_reversed);

        let val_labels = ValueLabels::new(val, self.value_format(), self.is_percent(), reading, room);
        let (scale, is_cut) = self.scale(if is_flat { plot.w } else { plot.h }, &val_labels, reading.blanks);
        let across = self.x_range().map(|range| {
            let format = self.groups.iter().flat_map(|group| &group.series).find_map(|series| series.x_format.as_deref());
            let labels = ValueLabels::new(cat, format, false, reading, room);
            (labels.scale(range, cat_track.px(), is_flat), labels)
        });

        // §21.2.2.33: the axis of the categories crosses that of the values at a value, and that
        // one it at a category.
        let crossed = |scale: &Scale, crosses: Crosses| scale.at(scale.within(match crosses {
            Crosses::Zero => 0.0,
            Crosses::Min => scale.min,
            Crosses::Max => scale.max,
            Crosses::At(v) => v,
        }));
        let mut cat_run = Run::new(cat, is_flat, val_track, crossed(&scale, cat.crosses));
        let mut val_run = Run::new(val, !is_flat, cat_track, match (&across, val.crosses, &self.dates) {
            (Some(((across, _), _)), crosses, _) => crossed(across, crosses),
            (_, Crosses::Zero | Crosses::Min, _) => 0.0,
            (_, Crosses::Max, _) => 1.0,
            (_, Crosses::At(v), Some(dates)) => slots.before(dates.place(v) as f64),
            (_, Crosses::At(v), None) => slots.before(v - 1.0),
        }.clamp(0.0, 1.0));

        val_labels.lay(&mut val_run, &scale, val_track, plot);
        let mut is_cut = is_cut || slots.places.is_some_and(|places| (0..places.len()).any(|i| !slots.has(i)));
        let across = match across {
            Some(((across, is_past), labels)) => {
                labels.lay(&mut cat_run, &across, cat_track, plot);
                is_cut |= is_past;
                Some(across)
            }
            None => {
                self.lay_categories(&mut cat_run, &slots, cat_track, reading, room);
                None
            }
        };
        Laid { field: Field { plot, is_flat, cat: cat_track, val: val_track, scale, across, slots, foot: cat_run.at, is_cut }, cat: cat_run, val: val_run }
    }

    /// From where to where the first values of its points go.
    fn x_range(&self) -> Option<(f64, f64)> {
        if !self.has_numbers() {
            return None;
        }
        let is_log = self.cat.scaling.log_base.is_some();
        let all = self.groups.iter().flat_map(|group| &group.series).flat_map(|series| {
            let points = series.xs.iter().enumerate().filter_map(|(i, x)| Some((i, (*x)?)));
            let errors = series.errors.iter().filter(|own| own.is_across).flat_map(move |own| points.clone().map(|(i, x)| own.ends(i, x)));
            let more = errors.chain(series.trends.iter().map(|own| (own.from, own.to)));
            series.xs.iter().flatten().copied().chain(more.flat_map(|(from, to)| [from, to]))
        });
        Some(self.with_bubbles(all.filter(|x| !is_log || *x > 0.0).fold(None, widen).unwrap_or((0.0, 1.0))))
    }

    /// `range` with room for the bubbles at its ends. Guessed.
    fn with_bubbles(&self, (lo, hi): (f64, f64)) -> (f64, f64) {
        if self.groups.iter().all(|group| group.kind != ChartType::Bubble) {
            return (lo, hi);
        }
        let more = (hi - lo) * 0.15;
        (if lo >= 0.0 { (lo - more).max(0.0) } else { lo - more }, if hi <= 0.0 { (hi + more).min(0.0) } else { hi + more })
    }

    /// The steps and the labels of the axis of the categories.
    fn lay_categories(&self, run: &mut Run, slots: &Slots, track: Track, reading: Reading, room: &Room) {
        let axis = &self.cat;
        let pen = axis.letters.pen(room.colors.theme, room.fonts);
        let most = LABEL_SHARE * if run.is_upright { room.size.0 } else { room.size.1 };
        if let Some(dates) = &self.dates {
            let code = axis.num_fmt.as_deref().or(dates.format.as_deref()).unwrap_or("m/d/yyyy");
            let name = |serial: f64| number_label(serial, code, reading.date1904);
            // The first step at which the labels have room beside each other, turned by 45 degrees if
            // need be. Guessed. That of the file is taken however large they are.
            let is_across = !run.is_upright && axis.letters.turn == Some(0.0);
            let mut steps = Vec::new();
            for step in dates.step.map_or_else(|| dates.choices().collect(), |own| vec![own]) {
                steps = dates.steps(step);
                let need = match is_across {
                    true => [steps.first(), steps.last()].into_iter().flatten().map(|(_, serial)| pen.write(&name(*serial), None).w).fold(0.0, f64::max) + pen.line() / 4.0,
                    false => pen.line() * std::f64::consts::SQRT_2,
                };
                let apart = steps.windows(2).map(|pair| pair[1].0 - pair[0].0).min().unwrap_or(dates.count);
                if apart as f64 * slots.step() * track.px() >= need {
                    break;
                }
            }
            run.steps = steps.iter().map(|(place, _)| *place as f64).chain((!slots.is_mid).then_some(dates.count as f64)).map(|place| track.at(slots.before(place))).collect();
            if run.has_labels() {
                let apart = steps.get(1).map_or(dates.count, |(place, _)| *place);
                let names: Vec<(f64, Cow<str>)> = steps.iter().map(|(place, serial)| (track.at(slots.of_place(*place as f64)), name(*serial).into())).collect();
                label(run, names.len(), &|i| names[i].clone(), apart as f64 * slots.step() * track.px(), None, &pen, most);
            }
            return;
        }
        let px = slots.step() * track.px();
        let tick_step = axis.tick_step.unwrap_or(1).max((TICKS_APART / px).ceil() as usize);
        let count = self.categories.len();
        let last = slots.count + usize::from(!slots.is_mid);
        run.steps = (0..last).step_by(tick_step).map(|i| track.at(slots.before(i as f64))).collect();
        if axis.minor_gridlines.is_some() || axis.minor_ticks != Ticks::default() {
            run.minor = (0..last - 1).step_by(tick_step).map(|i| track.at(slots.before(i as f64 + 0.5))).collect();
        }
        if run.has_labels() {
            label(run, count, &|i| (track.at(slots.middle(i)), short(&self.categories[i]).into()), px, axis.label_step, &pen, most);
        }
    }

    /// The scale of the values on an axis that is `px` long, and whether some are past its ends.
    pub fn scale(&self, px: f64, labels: &ValueLabels, blanks: Blanks) -> (Scale, bool) {
        let own = &self.val.scaling;
        let mut range: Option<(f64, f64)> = None;
        let mut show = |v: f64| if own.log_base.is_none() || v > 0.0 {
            range = widen(range, v);
        };
        for group in &self.groups {
            for ci in 0..group.count() {
                for (si, ends) in group.plotted(ci, blanks).into_iter().enumerate() {
                    let Some(ends) = ends else { continue };
                    show(ends.1);
                    for errors in group.series[si].errors.iter().filter(|errors| !errors.is_across) {
                        let (from, to) = group.error_ends(errors, si, ci, ends);
                        show(from);
                        show(to);
                    }
                }
            }
            group.trends().flat_map(Trend::ends).for_each(&mut show);
        }
        labels.scale(self.with_bubbles(range.unwrap_or((0.0, 1.0))), px, !self.is_flat())
    }
}

fn widen(range: Option<(f64, f64)>, v: f64) -> Option<(f64, f64)> {
    Some(range.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))))
}

/// What writes the labels of an axis of values.
pub(super) struct ValueLabels<'a> {
    axis: &'a Axis,
    /// The format code of its values.
    format: Option<&'a str>,
    is_percent: bool,
    date1904: bool,
    pen: Pen<'a>,
    /// How high a line of them has to be.
    pub line: f64,
}

impl<'a> ValueLabels<'a> {
    pub fn new(axis: &'a Axis, format: Option<&'a str>, is_percent: bool, reading: Reading, room: &Room<'a>) -> Self {
        let pen = axis.letters.pen(room.colors.theme, room.fonts);
        ValueLabels { axis, format, is_percent, date1904: reading.date1904, line: pen.line(), pen }
    }

    pub fn write(&self, v: f64) -> Block {
        self.pen.write(&self.axis.value_label(v, self.format, self.is_percent, self.date1904), None)
    }

    fn turn(&self) -> f64 {
        self.axis.letters.turn.unwrap_or(0.0)
    }

    /// The scale that shows the values from `lo` to `hi` on `px`, and whether some are past its
    /// ends.
    fn scale(&self, (lo, hi): (f64, f64), px: f64, is_upright: bool) -> (Scale, bool) {
        let own = &self.axis.scaling;
        let wide = |v: f64| self.write(v).turned(self.turn()).0;
        let fits = |count: f64, step: f64| match is_upright {
            true => count * self.line * 1.4 <= px,
            false => count * (wide(hi).max(wide(lo)).max(wide(step)) + self.line / 2.0) <= px,
        };
        let scale = if self.is_percent {
            // All parts of a whole are on its axis, and no more.
            let least = if lo < 0.0 { -1.0 } else { 0.0 };
            Scale::new(&Scaling { min: own.min.or(Some(least)), max: own.max.or(Some(1.0)), ..own.clone() }, (least, 1.0), &fits)
        } else {
            Scale::new(own, (lo, hi), &fits)
        };
        let is_cut = lo < scale.min || hi > scale.max;
        (scale, is_cut)
    }

    /// The steps of `scale` and their labels.
    fn lay(&self, run: &mut Run, scale: &Scale, track: Track, plot: Rect) {
        let axis = self.axis;
        let ticks = scale.ticks();
        run.steps = ticks.iter().map(|v| track.at(scale.at(*v))).collect();
        if axis.minor_gridlines.is_some() || axis.minor_ticks != Ticks::default() {
            run.minor = scale.minor_ticks(axis.scaling.minor).into_iter().map(|v| track.at(scale.at(v))).collect();
        }
        if !run.has_labels() {
            return;
        }
        for v in ticks {
            run.put(self.write(v), self.turn(), track.at(scale.at(v)));
        }
        // The caption of the display units (§21.2.2.46 `dispUnitsLbl`). Declared: it stands
        // over the labels of the values, not turned beside the axis.
        if let Some((_, Some(name))) = axis.unit {
            let text = self.pen.write(name, None);
            let x = if run.is_upright { run.edge } else { plot.x };
            run.labels.push(Set { hold: (0.0, text.h), text, at: (x, plot.y - self.line / 2.0), turn: 0.0 });
        }
    }
}

/// The most letters of the name of a category that an axis shows. Declared: those after them are
/// left out.
const MAX_NAME: usize = 255;

pub(super) fn short(name: &str) -> &str {
    name.char_indices().nth(MAX_NAME).map_or(name, |(end, _)| &name[..end])
}

/// The labels of `count` categories, `px` apart: each `own`th one if the file says so, else as
/// many as have room. `name` is where one is along the axis, and what it says. None is longer than
/// `most` px in a line.
///
/// Those of an axis across that the file does not turn stand upright if each has room, in several
/// lines if need be. Guessed: they turn by 45 degrees if that gives them room, else by 90, and where
/// that is not enough either some are left out.
fn label<'n>(run: &mut Run, count: usize, name: &dyn Fn(usize) -> (f64, Cow<'n, str>), px: f64, own: Option<usize>, pen: &Pen, most: f64) {
    let line = pen.line();
    // On its end each label takes a line of the axis.
    let step = own.unwrap_or(1).max((line / px).ceil() as usize).max(1);
    let shown = || (0..count).step_by(step).map(name);
    if run.is_upright {
        for (at, name) in shown() {
            run.put(pen.write(&name, Some(most)), run.axis.letters.turn.unwrap_or(0.0), at);
        }
        return;
    }
    let room = px * step as f64;
    let gap = line / 4.0;
    let turn = run.axis.letters.turn.unwrap_or_else(|| {
        let widest_word = |name: &str| name.split_whitespace().map(|word| pen.write(word, None).w).fold(0.0, f64::max);
        if shown().all(|(_, name)| widest_word(&name) <= room - gap) {
            0.0
        } else if room * std::f64::consts::FRAC_1_SQRT_2 >= line {
            -45.0
        } else {
            -90.0
        }
    });
    let is_upright = turn == 0.0;
    // Those that the file has upright leave some out instead.
    let more = if is_upright && own.is_none() {
        let widest = shown().map(|(_, name)| pen.write(&name, Some((room - gap).max(line * 3.0))).w).fold(0.0, f64::max);
        ((widest + gap) / room).ceil().max(1.0) as usize
    } else {
        1
    };
    for (at, name) in shown().step_by(more) {
        if is_upright {
            run.put(pen.write(&name, Some((room * more as f64 - gap).max(1.0))), 0.0, at);
            continue;
        }
        let text = pen.write(&name, Some(most));
        let (sin, cos) = turn.to_radians().sin_cos();
        // The end of a label that goes up to the axis stands at its category, and so does the
        // beginning of one that goes down from it.
        let hold = if sin * run.side < 0.0 { (text.w, text.h / 2.0) } else { (0.0, text.h / 2.0) };
        let down = if sin.abs() > 0.999 { 0.0 } else { text.h / 2.0 * cos.abs() };
        run.labels.push(Set { hold, text, at: (at, run.edge + run.side * down), turn });
    }
}
