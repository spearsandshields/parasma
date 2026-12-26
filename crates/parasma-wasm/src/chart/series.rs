//! What the series of a chart draw in its plot: bars, lines, areas, points and slices.

use std::rc::Rc;

use crate::engine::geom::PathCmd;
use crate::engine::shape::ShapeFill;

use super::marks::{along, Drawn, Look, Mark, Rect};
use super::read::{Blanks, ChartType, Colors, Group, Marker, Series, Symbol};
use super::scale::Scale;

/// The most points of the lines and areas of a chart, once those that fall on each other are
/// left out. Declared: the series after them are not drawn.
const MAX_PATH_POINTS: usize = 400_000;

/// How far apart two points are at least, px.
const FINEST: f64 = 0.25;

/// The categories along their axis.
pub(super) struct Slots {
    pub count: usize,
    /// Where the axis begins, and how long it is, px.
    pub from: f64,
    pub len: f64,
    pub is_reversed: bool,
}

impl Slots {
    /// How much of the axis a category has.
    pub fn step(&self) -> f64 {
        self.len / self.count as f64
    }

    pub fn middle(&self, i: usize) -> f64 {
        self.at((i as f64 + 0.5) * self.step())
    }

    /// Where the axis is `ahead` px from its beginning.
    fn at(&self, ahead: f64) -> f64 {
        self.from + if self.is_reversed { self.len - ahead } else { ahead }
    }
}

/// A plot between its two axes.
pub(super) struct Field<'a> {
    pub plot: Rect,
    pub scale: &'a Scale,
    pub slots: &'a Slots,
    /// Whether the values go across, as those of horizontal bars do.
    pub is_flat: bool,
    /// Whether some values are past the ends of the axis.
    pub is_cut: bool,
}

impl Field<'_> {
    /// Where the value `v` is along its axis, px. It is near the plot, whatever the value is.
    fn of_value(&self, v: f64) -> f64 {
        let at = self.scale.at(v).clamp(-10.0, 11.0);
        if self.is_flat { self.plot.x + at * self.plot.w } else { self.plot.bottom() - at * self.plot.h }
    }
}

/// Draw the series of `group`. What is past the ends of an axis is cut off.
pub(super) fn draw(group: &Group, field: &Field, blanks: Blanks, colors: Colors, out: &mut Drawn) {
    match group.kind {
        ChartType::Bar => draw_bars(group, field, blanks, colors, out),
        ChartType::Area => draw_areas(group, field, blanks, out),
        _ if field.is_cut => {
            out.marks.push(Mark::Clip(field.plot));
            draw_lines(group, field, blanks, out);
            out.marks.push(Mark::EndClip);
        }
        _ => draw_lines(group, field, blanks, out),
    }
}

/// Bars (§21.2.2.13 gapWidth, §21.2.2.131 overlap): each category
/// holds its bars and one gap; series sit side by side in the direction of the
/// axis, overlapping by `overlap` of a bar width (fully when stacked).
///
/// Bars so thin that several fall on one place are drawn as one, from the lowest end of them to
/// the highest.
fn draw_bars(group: &Group, field: &Field, blanks: Blanks, colors: Colors, out: &mut Drawn) {
    let n = if group.is_stacked() { 1.0 } else { group.series.len().max(1) as f64 };
    let units = n - (n - 1.0) * group.overlap + group.gap_width;
    let slot = field.slots.step();
    let bar = slot / units.max(0.01);
    let step = if group.is_stacked() { 0.0 } else { bar * (1.0 - group.overlap) };
    let as_one = (FINEST / slot).ceil().max(1.0) as usize;
    let mut first = 0;
    while first < group.categories.len() && !out.is_full() {
        let last = (first + as_one).min(group.categories.len());
        let mut slots = group.plotted(first, blanks);
        for ci in first + 1..last {
            for (slot, more) in slots.iter_mut().zip(group.plotted(ci, blanks)) {
                let ends = |(a, b): (f64, f64)| (a.min(b), a.max(b));
                *slot = match (*slot, more) {
                    (Some(a), Some(b)) => {
                        let ((lo, hi), (low, high)) = (ends(a), ends(b));
                        Some((lo.min(low), hi.max(high)))
                    }
                    (a, b) => a.or(b),
                };
            }
        }
        let start = first as f64 * slot + bar * group.gap_width / 2.0;
        for (si, ends) in slots.into_iter().enumerate() {
            let Some((base, top)) = ends else { continue };
            let [a, b] = [base, top].map(|v| field.of_value(field.scale.within(v)));
            let near = start + si as f64 * step;
            let along = field.slots.at(near).min(field.slots.at(near + bar));
            let rect = match field.is_flat {
                true => Rect { x: a.min(b), y: along, w: (b - a).abs(), h: bar },
                false => Rect { x: along, y: a.min(b), w: bar, h: (b - a).abs() },
            };
            let look = group.point_look(si, first, colors);
            // §21.2.2.86: a negative bar of an inverting series is drawn
            // white, outlined in its colour.
            if top < base && group.series[si].inverts {
                out.rect(rect, &inverted(&look));
            } else {
                out.rect(rect, &look);
            }
        }
        first = last;
    }
}

fn inverted(look: &Look) -> Rc<Look> {
    use crate::engine::border::{Edge, LineStyle};
    let color = match &look.fill {
        Some(ShapeFill::Solid(color)) => color.clone(),
        _ => "#000000".to_owned(),
    };
    let line = look.line.clone().unwrap_or(Edge { color, width_px: 1.0, dash: None, style: LineStyle::Single });
    Rc::new(Look { fill: Some(ShapeFill::Solid("#FFFFFF".to_owned())), line: Some(line) })
}

fn draw_areas(group: &Group, field: &Field, blanks: Blanks, out: &mut Drawn) {
    let rows: Vec<Vec<Option<(f64, f64)>>> = (0..group.categories.len()).map(|ci| group.plotted(ci, blanks)).collect();
    let mut left = MAX_PATH_POINTS;
    for (si, series) in group.series.iter().enumerate() {
        let ends = |top: bool| -> Vec<(f64, f64)> {
            let points = rows.iter().enumerate().map(|(ci, row)| {
                let (base, end) = row.get(si).copied().flatten().unwrap_or((0.0, 0.0));
                (field.slots.middle(ci), field.of_value(field.scale.within(if top { end } else { base })))
            });
            thinned(points)
        };
        let mut outline = ends(true);
        outline.extend(ends(false).into_iter().rev());
        if outline.is_empty() || outline.len() > left {
            continue;
        }
        left -= outline.len();
        let mut path = along(&outline);
        path.push(PathCmd::Close);
        out.path(path, field.plot, &series.look);
    }
}

fn draw_lines(group: &Group, field: &Field, blanks: Blanks, out: &mut Drawn) {
    let rows: Vec<Vec<Option<(f64, f64)>>> = (0..group.categories.len()).map(|ci| group.plotted(ci, blanks)).collect();
    let mut left = MAX_PATH_POINTS;
    for (si, series) in group.series.iter().enumerate() {
        // Runs of consecutive points; a blank breaks the line unless the
        // chart spans blanks.
        let mut runs: Vec<Vec<(f64, f64)>> = vec![Vec::new()];
        for (ci, row) in rows.iter().enumerate() {
            match row.get(si).copied().flatten() {
                Some((_, top)) => runs.last_mut().expect("there is one").push((field.slots.middle(ci), field.of_value(top))),
                None if blanks == Blanks::Span => {}
                None if runs.last().is_some_and(Vec::is_empty) => {}
                None => runs.push(Vec::new()),
            }
        }
        draw_runs(series, runs, &mut left, out);
    }
}

/// The line through each of `runs`, and the markers on their points.
fn draw_runs(series: &Series, runs: Vec<Vec<(f64, f64)>>, left: &mut usize, out: &mut Drawn) {
    let mut path = Vec::new();
    let mut points = Vec::new();
    for run in runs {
        let run = thinned(run.into_iter());
        if run.len() > *left {
            break;
        }
        *left -= run.len();
        if run.len() > 1 && series.line.line.is_some() {
            if series.is_smooth { smooth_path(&run, &mut path) } else { path.extend(along(&run)) }
        }
        points.extend(run);
    }
    if !path.is_empty() {
        out.path(path, Rect::default(), &series.line);
    }
    let Some(marker) = &series.marker else { return };
    let mut before = (f64::NAN, f64::NAN);
    for at in points {
        // One that lies on the one before it hides it.
        if (at.0 - before.0).abs() < FINEST && (at.1 - before.1).abs() < FINEST {
            continue;
        }
        if out.is_full() {
            return;
        }
        out.marks.push(symbol(marker, at));
        before = at;
    }
}

/// `points` without those that change nothing that can be seen: of several in one column of a
/// quarter of a pixel, the first and the last, the highest and the lowest are left.
fn thinned(points: impl Iterator<Item = (f64, f64)>) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut column: Vec<(f64, f64)> = Vec::new();
    let end = |column: &mut Vec<(f64, f64)>, out: &mut Vec<(f64, f64)>| {
        if column.len() > 4 {
            let place = |less: fn(f64, f64) -> bool| (1..column.len() - 1).reduce(|a, b| if less(column[b].1, column[a].1) { b } else { a });
            let (low, high) = (place(|a, b| a < b), place(|a, b| a > b));
            let mut kept = [Some(0), low, high, Some(column.len() - 1)].into_iter().flatten().collect::<Vec<_>>();
            kept.sort_unstable();
            kept.dedup();
            out.extend(kept.into_iter().map(|i| column[i]));
        } else {
            out.append(column);
        }
        column.clear();
    };
    for point in points {
        if column.first().is_some_and(|first| (first.0 / FINEST).floor() != (point.0 / FINEST).floor()) {
            end(&mut column, &mut out);
        }
        column.push(point);
        // What is in between of many points is known already.
        if column.len() > 1_000 {
            end(&mut column, &mut out);
        }
    }
    end(&mut column, &mut out);
    out
}

/// A smooth curve through `pts`:
/// Catmull-Rom segments as cubic Béziers, as Office's smoothed lines are.
fn smooth_path(pts: &[(f64, f64)], path: &mut Vec<PathCmd>) {
    path.push(PathCmd::MoveTo { x: pts[0].0, y: pts[0].1 });
    for i in 0..pts.len() - 1 {
        let p0 = pts[i.saturating_sub(1)];
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = pts[(i + 2).min(pts.len() - 1)];
        path.push(PathCmd::Cubic {
            x1: p1.0 + (p2.0 - p0.0) / 6.0,
            y1: p1.1 + (p2.1 - p0.1) / 6.0,
            x2: p2.0 - (p3.0 - p1.0) / 6.0,
            y2: p2.1 - (p3.1 - p1.1) / 6.0,
            x: p2.0,
            y: p2.1,
        });
    }
}

/// `marker` with its middle at `at`.
pub(super) fn symbol(marker: &Marker, at: (f64, f64)) -> Mark {
    let r = marker.px / 2.0;
    Mark::Path { path: marker.path.clone(), at, spans: Rect { x: -r, y: -r, w: marker.px, h: marker.px }, look: marker.look.clone() }
}

/// The outline of a symbol `px` px large, with its middle at 0, 0.
pub(super) fn symbol_path(symbol: Symbol, px: f64) -> Rc<[PathCmd]> {
    let r = px / 2.0;
    let closed = |points: &[(f64, f64)]| {
        let mut path = along(points);
        path.push(PathCmd::Close);
        path
    };
    let circle = |r: f64| vec![PathCmd::Arc { cx: 0.0, cy: 0.0, rx: r, ry: r, start_deg: 0.0, sweep_deg: 360.0 }, PathCmd::Close];
    let cross = || [along(&[(-r, -r), (r, r)]), along(&[(-r, r), (r, -r)])].concat();
    let plus = || [along(&[(-r, 0.0), (r, 0.0)]), along(&[(0.0, -r), (0.0, r)])].concat();
    let path = match symbol {
        Symbol::Circle => circle(r),
        Symbol::Dot => circle(r / 2.0),
        Symbol::Square => closed(&[(-r, -r), (r, -r), (r, r), (-r, r)]),
        Symbol::Diamond => closed(&[(0.0, -r), (r, 0.0), (0.0, r), (-r, 0.0)]),
        Symbol::Triangle => closed(&[(0.0, -r), (r, r), (-r, r)]),
        Symbol::Dash => closed(&[(-r, -1.0), (r, -1.0), (r, 1.0), (-r, 1.0)]),
        Symbol::X => cross(),
        Symbol::Plus => plus(),
        Symbol::Star => [cross(), plus()].concat(),
    };
    path.into()
}

/// Pie and doughnut slices: from `firstSliceAng`, clockwise; each slice
/// pulled out along its middle by its explosion, the whole shrunk so the
/// farthest slice still fits; a doughnut draws a ring per series around
/// its hole.
pub(super) fn draw_arcs(group: &Group, area: Rect, colors: Colors, out: &mut Drawn) {
    let rings = if group.kind == ChartType::Doughnut { group.series.len() } else { 1 };
    let explosion = |series: &Series, pi: usize| series.point_explosion.iter().find(|(i, _)| *i == pi).map_or(series.explosion, |(_, e)| *e);
    let most = group.series.iter().take(rings)
        .flat_map(|series| series.point_explosion.iter().map(|(_, e)| *e).chain([series.explosion]))
        .fold(0.0, f64::max);
    let (cx, cy) = area.middle();
    let outer = ((area.w.min(area.h) / 2.0) / (1.0 + most)).max(1.0);
    let hole = if group.kind == ChartType::Doughnut { outer * group.hole } else { 0.0 };
    let width = (outer - hole) / rings as f64;
    for (ri, series) in group.series.iter().take(rings).enumerate() {
        // What is so small that nobody sees it is no slice.
        let values = || series.values.iter().map(|v| v.unwrap_or(0.0).max(0.0));
        let total: f64 = values().sum();
        if total <= 0.0 || !total.is_finite() { continue; }
        let r_in = hole + ri as f64 * width;
        let r_out = r_in + width;
        let mut start = -90.0 + group.first_slice_deg;
        for (i, v) in values().enumerate() {
            let sweep = v / total * 360.0;
            if out.is_full() { return; }
            if sweep.to_radians() * outer >= FINEST / 4.0 {
                let mid = (start + sweep / 2.0).to_radians();
                let pulled = explosion(series, i) * outer;
                let (cx, cy) = (cx + pulled * mid.cos(), cy + pulled * mid.sin());
                let arc = |r: f64, start_deg: f64, sweep_deg: f64| PathCmd::Arc { cx, cy, rx: r, ry: r, start_deg, sweep_deg };
                let path = if r_in > 0.0 {
                    vec![arc(r_out, start, sweep), arc(r_in, start + sweep, -sweep), PathCmd::Close]
                } else if sweep > 359.99 {
                    vec![arc(r_out, start, 360.0), PathCmd::Close]
                } else {
                    vec![PathCmd::MoveTo { x: cx, y: cy }, arc(r_out, start, sweep), PathCmd::Close]
                };
                let spans = Rect { x: cx - r_out, y: cy - r_out, w: 2.0 * r_out, h: 2.0 * r_out };
                out.path(path, spans, &group.point_look(ri, i, colors));
            }
            start += sweep;
        }
    }
}
