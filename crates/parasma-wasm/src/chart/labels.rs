//! The labels of the points of a chart (§21.2.2.49 `c:dLbls`): what they say, and where they
//! stand by their points.

use std::rc::Rc;

use ooxml_dml::types::{DataLabelPositionType as At, EGTextRun, TextBody};

use super::axes::Field;
use super::layout::{corner, Room, Set};
use super::marks::{Drawn, Rect};
use super::read::{number_label, Chart, ChartType, Group, Label, OwnLabel, Plane, Words};
use super::series::{self, Side, Slice, Spot};
use super::text::Block;

/// The most labels that a chart draws. Declared: those after them are left out.
pub(super) const MAX_LABELS: usize = 2_000;

/// How wide a label is at most, as a share of the chart. Guessed.
const LABEL_SHARE: f64 = 0.2;

/// The room round the words of a label, at its sides and over and under them, px: the insets that
/// Office writes for them (38100 and 19050 EMU).
const PAD: (f64, f64) = (4.0, 2.0);

/// A label with its words laid.
struct Written<'a> {
    text: Block,
    of: &'a Label,
    own: Option<&'a OwnLabel>,
    /// Its group and its point, for its key.
    group: &'a Group,
    point: (usize, usize),
}

impl Written<'_> {
    fn key(&self) -> f64 {
        if self.of.shows.key { (self.text.h.min(40.0) * 0.45).round() + 3.0 } else { 0.0 }
    }

    /// How large its box is.
    fn size(&self) -> (f64, f64) {
        let (w, h) = self.text.turned(self.of.letters.turn.unwrap_or(0.0));
        (w + self.key() + 2.0 * PAD.0, h + 2.0 * PAD.1)
    }
}

impl Chart {
    /// The label of point `pi` of series `si`, if it has one with a letter. `share` is what the
    /// point has of its pie.
    fn write<'a>(&self, plane: &Plane, group: &'a Group, (si, pi): (usize, usize), share: Option<f64>, room: &Room) -> Option<Written<'a>> {
        let series = group.series.get(si)?;
        let (of, own) = series.labels.of(pi)?;
        let value = series.values.get(pi).copied().flatten();
        let code = of.num_fmt.as_deref();
        let shown_value = || value.map(|v| number_label(v, code.or(series.value_format.as_deref()).unwrap_or("General"), self.date1904));
        // A format of its own is that of the value, and of the percentage only without one.
        let percent = || share.map(|share| number_label(share, code.filter(|_| !of.shows.value).unwrap_or("0%"), self.date1904));
        let category = || match series.xs.get(pi) {
            Some(x) => x.map(|x| number_label(x, series.x_format.as_deref().unwrap_or("General"), self.date1904)),
            None => plane.categories.get(pi).cloned(),
        };
        let size = || series.sizes.get(pi).copied().flatten().map(|size| number_label(size, "General", self.date1904));
        let wide = Some(room.size.0 * LABEL_SHARE);
        let text = match own.and_then(|own| own.words.as_ref()) {
            Some(Words::Rich(body)) => {
                let body = with_fields(body, &|kind| match kind {
                    "VALUE" | "YVALUE" => shown_value(),
                    "CATEGORYNAME" | "XVALUE" => category(),
                    "SERIESNAME" => Some(series.name.clone()),
                    "PERCENTAGE" => percent(),
                    "BUBBLESIZE" => size(),
                    _ => None,
                });
                Block::of(&of.letters.rich(&body, room.colors.theme, room.fonts), wide, room.fonts)
            }
            Some(Words::Plain(text)) => of.letters.pen(room.colors.theme, room.fonts).write(text, wide),
            None => {
                let shows = of.shows;
                let parts = [
                    shows.series.then(|| series.name.clone()),
                    shows.category.then(category).flatten(),
                    shows.value.then(shown_value).flatten(),
                    shows.percent.then(percent).flatten(),
                    shows.size.then(size).flatten(),
                ];
                let parts: Vec<String> = parts.into_iter().flatten().filter(|part| !part.is_empty()).collect();
                if parts.is_empty() {
                    return None;
                }
                // §21.2.2.166: a comma, and in a pie that shows its categories and percentages alone
                // a new line.
                let is_of_pie = shows.category && shows.percent && !shows.value && !shows.series;
                let separator = of.separator.as_deref().unwrap_or(if is_of_pie { "\n" } else { ", " });
                of.letters.pen(room.colors.theme, room.fonts).write(&parts.join(separator), wide)
            }
        };
        Some(Written { text, of, own, group, point: (si, pi) })
    }

    /// The labels of `group` between its axes, each beside its point, `left` of them at most.
    pub(super) fn draw_labels(&self, plane: &Plane, group: &Group, field: &Field, left: &mut usize, room: &Room, out: &mut Drawn) {
        for (si, pi, spot) in series::spots(group, field, self.blanks).take(*left) {
            *left -= 1;
            let Some(label) = self.write(plane, group, (si, pi), None, room) else { continue };
            let automatic = match group.kind {
                ChartType::Bar if group.is_stacked() => At::Ctr,
                ChartType::Bar => At::OutEnd,
                ChartType::Area => At::Ctr,
                _ => At::R,
            };
            let at = beside(&spot, label.of.at.unwrap_or(automatic), label.size());
            self.put(label, at, room, out);
        }
    }

    /// The labels of a radar chart, whose points are at `points`.
    pub(super) fn draw_labels_at(&self, plane: &Plane, group: &Group, points: &[(usize, usize, (f64, f64))], left: &mut usize, room: &Room, out: &mut Drawn) {
        for (si, pi, at) in points.iter().take(*left) {
            *left -= 1;
            let Some(label) = self.write(plane, group, (*si, *pi), None, room) else { continue };
            let at = beside(&Spot::Point { at: *at, r: 0.0 }, label.of.at.unwrap_or(At::T), label.size());
            self.put(label, at, room, out);
        }
    }

    /// Draw `label` with the corner of its box at `at`, or where the file has moved it to
    /// (§21.2.2.88: a `factor` counts from there), but inside the chart. The box that it has then.
    fn put(&self, label: Written, at: (f64, f64), room: &Room, out: &mut Drawn) -> Rect {
        let (w, h) = label.size();
        let (x, y) = corner(label.own.and_then(|own| own.place), at, room.size);
        let x = x.min(room.size.0 - w).max(0.0);
        let y = y.min(room.size.1 - h).max(0.0);
        let whole = Rect { x, y, w, h };
        out.rect(whole, &label.of.look);
        let key = label.key();
        if key > 0.0 {
            let side = key - 3.0;
            let (si, pi) = label.point;
            let look = label.group.point_look(si, pi, room.colors);
            out.rect(Rect { x: x + PAD.0, y: y + (h - side) / 2.0, w: side, h: side }, &look);
        }
        let middle = (x + (w + key) / 2.0, y + h / 2.0);
        Set::centred(label.text, label.of.letters.turn.unwrap_or(0.0), middle).draw(out);
        whole
    }

    // ─── A pie ──────────────────────────────────────────────────────────────

    /// The slices of a pie or a doughnut in `area` with their labels. The pie is smaller where
    /// labels stand round it, unless the file `is_placed` it.
    pub(super) fn draw_pie(&self, plane: &Plane, group: &Group, area: Rect, is_placed: bool, room: &Room, out: &mut Drawn) {
        let mut outer = series::radius(group, area);
        let mut slices = series::slices(group, area, outer);
        let labels: Vec<(usize, Written)> = if group.rings().iter().all(|series| series.labels.is_empty()) {
            Vec::new()
        } else {
            let totals: Vec<f64> = group.rings().iter().map(|series| series.total().unwrap_or(1.0)).collect();
            slices.iter().enumerate().take(MAX_LABELS).filter_map(|(n, slice)| {
                let (si, pi) = slice.of;
                let share = group.series[si].values.get(pi).copied().flatten()? / totals[si];
                Some((n, self.write(plane, group, (si, pi), Some(share), room)?))
            }).collect()
        };
        let is_ring = group.kind == ChartType::Doughnut;
        let automatic = if is_ring { At::Ctr } else { At::BestFit };
        let at = |label: &Written| if is_ring { At::Ctr } else { label.of.at.unwrap_or(automatic) };
        // One that stood outside of a larger pie stays there in a smaller one.
        let mut is_out: Vec<bool> = labels.iter().map(|(_, label)| at(label) == At::OutEnd).collect();
        for _ in 0..4 {
            for ((n, label), is_out) in labels.iter().zip(&mut is_out) {
                *is_out |= at(label) == At::BestFit && inside(&slices[*n], label.size()).is_none();
            }
            let most = labels.iter().zip(&is_out).filter(|(_, is_out)| **is_out).map(|((n, label), _)| room_for(&slices[*n], label.size(), area)).fold(outer, f64::min);
            // Half of it stays, however large the labels are.
            let least = series::radius(group, area) / 2.0;
            let most = most.max(least);
            if is_placed || most >= outer - 0.5 {
                break;
            }
            outer = most;
            slices = series::slices(group, area, outer);
        }
        series::draw_slices(group, &slices, room.colors, out);

        let mut boxes: Vec<Rect> = labels.iter().zip(&is_out).map(|((n, label), is_out)| {
            let (slice, size) = (&slices[*n], label.size());
            let middle = |far: f64| {
                let (cos, sin) = slice.towards();
                (slice.centre.0 + far * cos, slice.centre.1 + far * sin)
            };
            let (x, y) = match at(label) {
                _ if *is_out => outside(slice, size),
                At::Ctr => middle((slice.r_in + slice.r_out) / 2.0),
                _ => middle(inside(slice, size).unwrap_or(slice.r_out * 0.8)),
            };
            Rect { x: x - size.0 / 2.0, y: y - size.1 / 2.0, w: size.0, h: size.1 }
        }).collect();
        let free: Vec<usize> = (0..labels.len()).filter(|n| is_out[*n] && at(&labels[*n].1) == At::BestFit).collect();
        spread(&mut boxes, &free, area, outer);

        for ((n, label), own) in labels.into_iter().zip(boxes) {
            let slice = &slices[n];
            let leader = group.series[slice.of.0].labels.leader.clone();
            let own = self.put(label, (own.x, own.y), room, out);
            let (x, y) = own.middle();
            let far = (x - slice.centre.0).hypot(y - slice.centre.1);
            if let Some(leader) = leader.filter(|_| far > slice.r_out) {
                draw_leader(slice, own, &leader, out);
            }
        }
    }
}

/// `body` with the fields of a label (`a:fld@type`) as what they stand for. Declared: a field for
/// the text of a cell (`CELLRANGE`), which the file has in an extension, is left out.
fn with_fields(body: &TextBody, text: &dyn Fn(&str) -> Option<String>) -> TextBody {
    let mut body = body.clone();
    for run in body.p.iter_mut().flat_map(|p| &mut p.text_run) {
        if let EGTextRun::Fld(field) = run {
            if let Some(kind) = field.r#type.as_deref().filter(|kind| kind.chars().all(|c| c.is_ascii_uppercase())) {
                field.t = Some(text(kind).unwrap_or_default());
            }
        }
    }
    body
}

/// The corner of a box of the size `w`, `h` that stands at `at` by its point.
fn beside(spot: &Spot, at: At, (w, h): (f64, f64)) -> (f64, f64) {
    let (whole, towards) = match spot {
        Spot::Bar { rect, towards } => (*rect, *towards),
        Spot::Point { at: (x, y), r } => (Rect { x: x - r, y: y - r, w: 2.0 * r, h: 2.0 * r }, Side::Top),
    };
    let (cx, cy) = whole.middle();
    let is_point = matches!(spot, Spot::Point { .. });
    let past = |side: Side| match side {
        Side::Left => (whole.x - w, cy - h / 2.0),
        Side::Right => (whole.right(), cy - h / 2.0),
        Side::Top => (cx - w / 2.0, whole.y - h),
        Side::Bottom => (cx - w / 2.0, whole.bottom()),
    };
    let within = |side: Side| match side {
        Side::Left => (whole.x, cy - h / 2.0),
        Side::Right => (whole.right() - w, cy - h / 2.0),
        Side::Top => (cx - w / 2.0, whole.y),
        Side::Bottom => (cx - w / 2.0, whole.bottom() - h),
    };
    let base = match towards {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
    };
    match at {
        At::Ctr => (cx - w / 2.0, cy - h / 2.0),
        At::L if is_point => past(Side::Left),
        At::R | At::BestFit if is_point => past(Side::Right),
        At::T if is_point => past(Side::Top),
        At::B if is_point => past(Side::Bottom),
        At::InEnd if !is_point => within(towards),
        At::InBase if !is_point => within(base),
        _ => past(towards),
    }
}

/// How far from the middle of the circle a box of the size `w`, `h` stands at the outer end of its
/// slice. None if it does not fit into it.
fn inside(slice: &Slice, (w, h): (f64, f64)) -> Option<f64> {
    let (cos, sin) = slice.towards();
    let corners = |far: f64| [(-w, -h), (w, -h), (-w, h), (w, h)].map(|(dx, dy)| (far * cos + dx / 2.0, far * sin + dy / 2.0));
    let reach = |far: f64| corners(far).iter().map(|(x, y)| x.hypot(*y)).fold(0.0, f64::max);
    let most = slice.r_out - 1.0;
    let (mut near, mut far) = (0.0, slice.r_out);
    for _ in 0..12 {
        let middle = (near + far) / 2.0;
        if reach(middle) <= most { near = middle } else { far = middle }
    }
    if reach(near) > most {
        return None;
    }
    let half = slice.sweep / 2.0;
    let is_within = |(x, y): &(f64, f64)| {
        // The angle between the corner and the middle of the slice.
        let off = (x * -sin + y * cos).atan2(x * cos + y * sin).to_degrees().abs();
        off <= half && x.hypot(*y) >= slice.r_in
    };
    corners(near).iter().all(is_within).then_some(near)
}

/// The middle of a box of the size `w`, `h` that stands at the outer end of its slice, outside.
fn outside(slice: &Slice, (w, h): (f64, f64)) -> (f64, f64) {
    let (cos, sin) = slice.towards();
    let (cx, cy) = slice.centre;
    (cx + slice.r_out * cos + w / 2.0 * cos, cy + slice.r_out * sin + h / 2.0 * sin)
}

/// The radius that leaves a box of the size `w`, `h` outside of its slice room in `area`.
fn room_for(slice: &Slice, (w, h): (f64, f64), area: Rect) -> f64 {
    let (cos, sin) = slice.towards();
    let along = |room: f64, own: f64, share: f64| {
        let share = share.abs();
        if share < 1e-3 { f64::INFINITY } else { (room / 2.0 - own / 2.0 * (1.0 + share)) / share }
    };
    along(area.w, w, cos).min(along(area.h, h, sin)).max(0.0)
}

/// Move those `free` of `boxes` up or down until none stands in another, those left of the middle
/// of `area` and those right of it by themselves, and then beside the circle of the radius `r`.
/// Guessed.
fn spread(boxes: &mut [Rect], free: &[usize], area: Rect, r: f64) {
    let (cx, cy) = area.middle();
    for is_left in [true, false] {
        let mut side: Vec<usize> = free.iter().copied().filter(|n| (boxes[*n].middle().0 < cx) == is_left).collect();
        side.sort_by(|a, b| boxes[*a].y.total_cmp(&boxes[*b].y));
        let mut top = area.y;
        for n in &side {
            boxes[*n].y = boxes[*n].y.max(top);
            top = boxes[*n].bottom();
        }
        let mut foot = area.bottom().max(top - area.h);
        for n in side.iter().rev() {
            let own = &mut boxes[*n];
            own.y = own.y.min(foot - own.h);
            foot = own.y;
            // How far the box is above or under the middle of the circle.
            let off = (cy.clamp(own.y, own.bottom()) - cy).abs();
            let edge = (r * r - off * off).max(0.0).sqrt();
            own.x = if is_left { own.x.min(cx - edge - own.w) } else { own.x.max(cx + edge) };
        }
    }
}

/// The line from the outer end of `slice` to its label at `own`, unless they are close.
fn draw_leader(slice: &Slice, own: Rect, leader: &Rc<super::marks::Look>, out: &mut Drawn) {
    let (cos, sin) = slice.towards();
    let from = (slice.centre.0 + slice.r_out * cos, slice.centre.1 + slice.r_out * sin);
    let (_, y) = own.middle();
    let to = (from.0.clamp(own.x, own.right()), if from.0 > own.x && from.0 < own.right() { from.1.clamp(own.y, own.bottom()) } else { y });
    if (to.0 - from.0).hypot(to.1 - from.1) > 8.0 {
        out.line(from, to, Some(leader));
    }
}
