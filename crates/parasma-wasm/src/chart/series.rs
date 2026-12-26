//! What the series of a chart draw in its plot: bars, lines, areas, points and slices.

use std::rc::Rc;

use crate::engine::geom::PathCmd;
use crate::engine::shape::ShapeFill;

use super::axes::{Field, Slots};
use super::joins::{draw_errors, draw_joins};
use super::marks::{along, Drawn, Look, Mark, Rect};
use super::read::{Blanks, Bubbles, ChartType, Colors, Group, Marker, Series, Symbol};

/// The most points of the lines and areas of a chart, once those that fall on each other are
/// left out. Declared: the series after them are not drawn.
pub(super) const MAX_PATH_POINTS: usize = 400_000;

/// How far apart two points are at least, px.
pub(super) const FINEST: f64 = 0.25;

/// Draw the series of `group`. What is past the ends of an axis is cut off.
pub(super) fn draw(group: &Group, field: &Field, blanks: Blanks, colors: Colors, out: &mut Drawn) {
    // What stands at bars and areas would be hidden by them. Guessed: at lines and points it is
    // under these.
    let is_over = matches!(group.kind, ChartType::Bar | ChartType::Area);
    let draw_more = |out: &mut Drawn| cut(field.is_cut, field, out, |out| {
        draw_joins(group, field, blanks, out);
        draw_errors(group, field, blanks, out);
    });
    if !is_over {
        draw_more(out);
    }
    match group.kind {
        ChartType::Bar => draw_bars(group, field, blanks, colors, out),
        ChartType::Area => cut(field.is_cut, field, out, |out| draw_areas(group, field, blanks, out)),
        ChartType::Bubble => cut(true, field, out, |out| draw_bubbles(group, field, colors, out)),
        _ => draw_lines(group, field, blanks, out),
    }
    if is_over {
        draw_more(out);
    }
    if group.trends().next().is_some() {
        let mut left = MAX_PATH_POINTS;
        cut(true, field, out, |out| group.trends().for_each(|trend| trend.draw(field, &mut left, out)));
    }
}

/// Draw what is cut off at the edges of the plot if `is_cut`.
fn cut(is_cut: bool, field: &Field, out: &mut Drawn, draw: impl FnOnce(&mut Drawn)) {
    let before = out.marks.len();
    if is_cut {
        out.marks.push(Mark::Clip(field.plot));
    }
    draw(out);
    if is_cut && out.marks.len() == before + 1 {
        out.marks.pop();
    } else if is_cut {
        out.marks.push(Mark::EndClip);
    }
}

/// Bars (§21.2.2.75 gapWidth, §21.2.2.131 overlap): each category
/// holds its bars and one gap; series sit side by side in the direction of the
/// axis, overlapping by `overlap` of a bar width (fully when stacked).
pub(super) struct Bars {
    /// How thick a bar is, how far the next one of its category is, and how far the first one is
    /// from the beginning of the category, in shares of the axis.
    thick: f64,
    step: f64,
    first: f64,
}

impl Bars {
    pub fn of(group: &Group, slots: &Slots) -> Self {
        let n = if group.is_stacked() { 1.0 } else { group.series.len().max(1) as f64 };
        let units = n - (n - 1.0) * group.overlap + group.gap_width;
        let thick = slots.step() / units.max(0.01);
        let step = if group.is_stacked() { 0.0 } else { thick * (1.0 - group.overlap) };
        Bars { thick, step, first: thick * group.gap_width / 2.0 }
    }

    /// Where the bar of series `si` in category `ci` begins, in shares of the axis.
    fn near(&self, field: &Field, si: usize, ci: usize) -> f64 {
        field.slots.middle(ci) - field.slots.step() / 2.0 + self.first + si as f64 * self.step
    }

    /// Where its middle is, px.
    pub fn middle(&self, field: &Field, si: usize, ci: usize) -> f64 {
        field.cat.at(self.near(field, si, ci) + self.thick / 2.0)
    }

    /// The bar of series `si` in category `ci` from the value `base` to `top`.
    fn rect(&self, field: &Field, si: usize, ci: usize, (base, top): (f64, f64)) -> Rect {
        let [a, b] = [base, top].map(|v| field.of_value(field.scale.within(v)));
        let near = self.near(field, si, ci);
        // Half of the first and of the last ones is past an axis that begins on a category.
        let [near, far] = [near, near + self.thick].map(|share| field.cat.at(share.clamp(0.0, 1.0)));
        let (along, thick) = (near.min(far), (far - near).abs());
        match field.is_flat {
            true => Rect { x: a.min(b), y: along, w: (b - a).abs(), h: thick },
            false => Rect { x: along, y: a.min(b), w: thick, h: (b - a).abs() },
        }
    }
}

/// Bars so thin that several fall on one place are drawn as one, from the lowest end of them to
/// the highest.
fn draw_bars(group: &Group, field: &Field, blanks: Blanks, colors: Colors, out: &mut Drawn) {
    let bars = Bars::of(group, &field.slots);
    let as_one = match field.slots.places {
        Some(_) => 1,
        None => (FINEST / (field.slots.step() * field.cat.px())).ceil().max(1.0) as usize,
    };
    let mut first = 0;
    while first < group.count() && !out.is_full() {
        let last = (first + as_one).min(group.count());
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
        for (si, ends) in slots.into_iter().enumerate() {
            let Some((base, top)) = ends.filter(|_| field.slots.has(first)) else { continue };
            let rect = bars.rect(field, si, first, (base, top));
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

/// The points with a label, category by category: which series and category, and where the point
/// is. One past the ends of the axis has none.
pub(super) fn spots<'a>(group: &'a Group, field: &'a Field<'a>, blanks: Blanks) -> impl Iterator<Item = (usize, usize, Spot)> + 'a {
    let bars = Bars::of(group, &field.slots);
    let bubbles = Sizes::of(group, field);
    let labelled = group.series.iter().any(|series| !series.labels.is_empty());
    let count = if labelled { group.count() } else { 0 };
    (0..count).filter(|ci| field.slots.has(*ci)).flat_map(move |ci| {
        let spots: Vec<(usize, usize, Spot)> = group.plotted(ci, blanks).into_iter().enumerate().filter_map(|(si, ends)| {
            let (base, top) = ends?;
            let series = &group.series[si];
            series.labels.of(ci).filter(|_| field.has(series, ci))?;
            let spot = match group.kind {
                ChartType::Bar => {
                    let towards = match (field.is_flat, (top < base) == (field.val.sign() < 0.0)) {
                        (false, false) => Side::Top,
                        (false, true) => Side::Bottom,
                        (true, true) => Side::Right,
                        (true, false) => Side::Left,
                    };
                    Spot::Bar { rect: bars.rect(field, si, ci, (base, top)), towards }
                }
                _ if field.scale.within(top) != top => return None,
                ChartType::Bubble => Spot::Point { at: field.point(series, ci, top), r: bubbles.radius(series, ci)? },
                ChartType::Area => Spot::Point { at: half_way(field.point(series, ci, base), field.point(series, ci, top)), r: 0.0 },
                _ => Spot::Point { at: field.point(series, ci, top), r: series.marker.as_ref().map_or(0.0, |marker| marker.px / 2.0) },
            };
            Some((si, ci, spot))
        }).collect();
        spots
    })
}

fn half_way(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

/// Where a point with a label is.
pub(super) enum Spot {
    /// A bar, whose value is at its side `towards`.
    Bar { rect: Rect, towards: Side },
    /// A point with a marker `r` px round it.
    Point { at: (f64, f64), r: f64 },
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Side {
    Left,
    Top,
    Right,
    Bottom,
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
    let rows: Vec<Vec<Option<(f64, f64)>>> = (0..group.count()).map(|ci| group.plotted(ci, blanks)).collect();
    let mut left = MAX_PATH_POINTS;
    for (si, series) in group.series.iter().enumerate() {
        let ends = |top: bool| -> Vec<(f64, f64)> {
            let points = rows.iter().enumerate().map(|(ci, row)| {
                let (base, end) = row.get(si).copied().flatten().unwrap_or((0.0, 0.0));
                field.point(series, ci, field.scale.within(if top { end } else { base }))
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

/// How large the bubbles of a group are drawn.
struct Sizes {
    /// The size of the largest one, and its radius, px.
    most: f64,
    r: f64,
    of: Bubbles,
}

impl Sizes {
    /// Guessed: the largest bubble is as wide as a quarter of the shorter side of the plot.
    fn of(group: &Group, field: &Field) -> Self {
        let sizes = group.series.iter().flat_map(|series| &series.sizes).flatten().filter(|size| **size > 0.0 || group.bubbles.has_negative);
        let most = sizes.map(|size| size.abs()).fold(0.0, f64::max);
        Sizes { most, r: field.plot.w.min(field.plot.h) / 8.0 * group.bubbles.scale, of: group.bubbles }
    }

    /// The radius of bubble `i` of `series`, none for one that is not drawn. A series without
    /// sizes has large ones.
    fn radius(&self, series: &Series, i: usize) -> Option<f64> {
        if series.sizes.is_empty() {
            return Some(self.r);
        }
        let size = series.sizes.get(i).copied().flatten().filter(|size| *size > 0.0 || *size < 0.0 && self.of.has_negative)?;
        let share = size.abs() / self.most;
        Some(self.r * if self.of.is_width { share } else { share.sqrt() })
    }
}

/// Bubbles (§21.2.2.20). One below 0 that is drawn is white in the line of its colour where its
/// series says so (§21.2.2.86).
fn draw_bubbles(group: &Group, field: &Field, colors: Colors, out: &mut Drawn) {
    let sizes = Sizes::of(group, field);
    for (si, series) in group.series.iter().enumerate() {
        for (i, v) in series.values.iter().enumerate() {
            let (Some(v), Some(r)) = (v, sizes.radius(series, i)) else { continue };
            if !field.has(series, i) || out.is_full() {
                continue;
            }
            let (cx, cy) = field.point(series, i, *v);
            let circle = [PathCmd::Arc { cx, cy, rx: r, ry: r, start_deg: 0.0, sweep_deg: 360.0 }, PathCmd::Close];
            let look = group.point_look(si, i, colors);
            let is_negative = series.sizes.get(i).copied().flatten().is_some_and(|size| size < 0.0);
            let look = if is_negative && series.inverts { inverted(&look) } else { look };
            out.path(circle, Rect { x: cx - r, y: cy - r, w: 2.0 * r, h: 2.0 * r }, &look);
        }
    }
}

fn draw_lines(group: &Group, field: &Field, blanks: Blanks, out: &mut Drawn) {
    let rows: Vec<Vec<Option<(f64, f64)>>> = (0..group.count()).map(|ci| group.plotted(ci, blanks)).collect();
    let mut left = MAX_PATH_POINTS;
    for (si, series) in group.series.iter().enumerate() {
        // Runs of consecutive points; a blank breaks the line unless the
        // chart spans blanks.
        let mut runs: Vec<Vec<(f64, f64)>> = vec![Vec::new()];
        for (ci, row) in rows.iter().enumerate() {
            match row.get(si).copied().flatten().filter(|_| field.has(series, ci)) {
                Some((_, top)) => runs.last_mut().expect("there is one").push(field.point(series, ci, top)),
                None if blanks == Blanks::Span => {}
                None if runs.last().is_some_and(Vec::is_empty) => {}
                None => runs.push(Vec::new()),
            }
        }
        draw_runs(series, field, runs, &mut left, out);
    }
}

/// The line through each of `runs`, and the markers on their points. A marker at the edge of the
/// plot is whole, as Office draws it, and one past it is not drawn.
fn draw_runs(series: &Series, field: &Field, runs: Vec<Vec<(f64, f64)>>, left: &mut usize, out: &mut Drawn) {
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
        cut(field.is_cut, field, out, |out| out.path(path, Rect::default(), &series.line));
    }
    let Some(marker) = &series.marker else { return };
    let mut before = (f64::NAN, f64::NAN);
    let around = field.plot.inset([-FINEST; 4]);
    let is_shown = |at: &(f64, f64)| (around.x..=around.right()).contains(&at.0) && (around.y..=around.bottom()).contains(&at.1);
    for at in points.into_iter().filter(is_shown) {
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
pub(super) fn thinned(points: impl Iterator<Item = (f64, f64)>) -> Vec<(f64, f64)> {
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
    let cross = || [along(&[(-r, -r), (r, r)]), along(&[(-r, r), (r, -r)])].concat();
    let plus = || [along(&[(-r, 0.0), (r, 0.0)]), along(&[(0.0, -r), (0.0, r)])].concat();
    let path = match symbol {
        Symbol::Circle => vec![PathCmd::Arc { cx: 0.0, cy: 0.0, rx: r, ry: r, start_deg: 0.0, sweep_deg: 360.0 }, PathCmd::Close],
        // Office calls it a short bar. Guessed: it goes to the right from the point, as the last
        // price of a day does.
        Symbol::Dot => closed(&[(0.0, -1.0), (px, -1.0), (px, 1.0), (0.0, 1.0)]),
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

/// A slice of a pie, or of a ring of a doughnut.
pub(super) struct Slice {
    /// The series and the point that it is for.
    pub of: (usize, usize),
    /// Where it begins and how wide it is, degrees clockwise from 3 o'clock.
    pub start: f64,
    pub sweep: f64,
    /// The middle of its circle, with how far it is pulled out.
    pub centre: (f64, f64),
    pub r_in: f64,
    pub r_out: f64,
}

impl Slice {
    /// The direction from the middle of the circle through that of the slice, as (cos, sin).
    pub fn towards(&self) -> (f64, f64) {
        let (sin, cos) = (self.start + self.sweep / 2.0).to_radians().sin_cos();
        (cos, sin)
    }
}

/// The radius of the pie of `group` in `area`, so that the slice that is farthest out has room.
pub(super) fn radius(group: &Group, area: Rect) -> f64 {
    let most = group.rings().iter()
        .flat_map(|series| series.point_explosion.iter().map(|(_, e)| *e).chain([series.explosion]))
        .fold(0.0, f64::max);
    ((area.w.min(area.h) / 2.0) / (1.0 + most)).max(1.0)
}

/// Pie and doughnut slices: from `firstSliceAng`, clockwise; each slice
/// pulled out along its middle by its explosion; a doughnut has a ring per
/// series around its hole.
pub(super) fn slices(group: &Group, area: Rect, outer: f64) -> Vec<Slice> {
    let rings = group.rings();
    let hole = if group.kind == ChartType::Doughnut { outer * group.hole } else { 0.0 };
    let width = (outer - hole) / rings.len() as f64;
    let mut slices = Vec::new();
    for (ri, series) in rings.iter().enumerate() {
        let Some(total) = series.total() else { continue };
        let r_in = hole + ri as f64 * width;
        let mut start = -90.0 + group.first_slice_deg;
        for (i, v) in series.values.iter().enumerate() {
            let sweep = v.unwrap_or(0.0).max(0.0) / total * 360.0;
            // What is so small that nobody sees it is no slice.
            if sweep.to_radians() * outer >= FINEST / 4.0 {
                let mut slice = Slice { of: (ri, i), start, sweep, centre: area.middle(), r_in, r_out: r_in + width };
                let pulled = series.point_explosion.iter().find(|(own, _)| *own == i).map_or(series.explosion, |(_, e)| *e) * outer;
                let (cos, sin) = slice.towards();
                slice.centre = (slice.centre.0 + pulled * cos, slice.centre.1 + pulled * sin);
                slices.push(slice);
            }
            start += sweep;
        }
    }
    slices
}

pub(super) fn draw_slices(group: &Group, slices: &[Slice], colors: Colors, out: &mut Drawn) {
    for Slice { of: (ri, i), start, sweep, centre: (cx, cy), r_in, r_out } in slices {
        let arc = |r: f64, start_deg: f64, sweep_deg: f64| PathCmd::Arc { cx: *cx, cy: *cy, rx: r, ry: r, start_deg, sweep_deg };
        let path = if *r_in > 0.0 {
            vec![arc(*r_out, *start, *sweep), arc(*r_in, start + sweep, -sweep), PathCmd::Close]
        } else if *sweep > 359.99 {
            vec![arc(*r_out, *start, 360.0), PathCmd::Close]
        } else {
            vec![PathCmd::MoveTo { x: *cx, y: *cy }, arc(*r_out, *start, *sweep), PathCmd::Close]
        };
        let spans = Rect { x: cx - r_out, y: cy - r_out, w: 2.0 * r_out, h: 2.0 * r_out };
        out.path(path, spans, &group.point_look(*ri, *i, colors));
    }
}
