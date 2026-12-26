//! What stands at the points of a chart besides its series: error bars, drop lines, high-low lines
//! and the bars from the first series to the last one.

use std::rc::Rc;

use ooxml_dml::types::{self as dml, ErrorBarTypeValue, ErrorDirectionType, ErrorValueTypeValue as Kind};

use crate::engine::geom::PathCmd;

use super::axes::Field;
use super::marks::{along, Drawn, Look, Rect};
use super::read::{chart_bool, numeric_values, Blanks, ChartType, Colors, Group};
use super::series::{Bars, FINEST, MAX_PATH_POINTS};

/// Half of the line across the end of an error bar, px. Guessed.
const CAP: f64 = 3.0;

/// The error bars of a series in one direction (§21.2.2.55 `c:errBars`).
pub(super) struct ErrorBars {
    /// Whether they go along the axis of the first values.
    pub is_across: bool,
    far: Far,
    has_minus: bool,
    has_plus: bool,
    has_caps: bool,
    line: Rc<Look>,
}

/// How far the ends of an error bar are from its value (§21.2.2.58 `c:errValType`).
enum Far {
    Even(f64),
    /// So much of the value.
    Share(f64),
    /// So far from the mean of all values, which is the first number.
    FromMean(f64, f64),
    Own { minus: Vec<Option<f64>>, plus: Vec<Option<f64>> },
}

impl ErrorBars {
    /// Those of a series with `values`, or with the first values `xs`. None for those that the
    /// values give no length.
    ///
    /// The deviation is that of a sample, and the standard error is that by the root of how many
    /// there are. Bars of deviations stand round the mean of the values, not at each. This is how
    /// Microsoft describes them.
    pub fn read(own: &dml::ErrorBars, values: &[Option<f64>], xs: &[Option<f64>], colors: Colors) -> Option<ErrorBars> {
        let is_across = own.err_dir.as_ref().is_some_and(|dir| dir.value == ErrorDirectionType::X) && !xs.is_empty();
        let of = if is_across { xs } else { values };
        let far = own.value.as_ref().map(|own| own.value).filter(|own| own.is_finite());
        let far = match own.err_val_type.value.unwrap_or(Kind::FixedVal) {
            Kind::FixedVal => Far::Even(far?),
            Kind::Percentage => Far::Share(far? / 100.0),
            Kind::StdErr | Kind::StdDev => {
                let count = of.iter().flatten().count() as f64;
                let mean = of.iter().flatten().map(|v| v / count).sum::<f64>();
                let deviation = (of.iter().flatten().map(|v| (v - mean).powi(2)).sum::<f64>() / (count - 1.0)).sqrt();
                let far = Some(far.unwrap_or(1.0) * deviation).filter(|far| far.is_finite())?;
                match own.err_val_type.value {
                    Some(Kind::StdErr) => Far::Even(far / count.sqrt()),
                    _ => Far::FromMean(mean, far),
                }
            }
            Kind::Cust => {
                let values = |own: &Option<Box<dml::NumericDataSource>>| numeric_values(own.as_deref(), of.len());
                Far::Own { minus: values(&own.minus), plus: values(&own.plus) }
            }
        };
        let side = own.err_bar_type.value.unwrap_or(ErrorBarTypeValue::Both);
        Some(ErrorBars {
            is_across,
            far,
            has_minus: side != ErrorBarTypeValue::Plus,
            has_plus: side != ErrorBarTypeValue::Minus,
            has_caps: !chart_bool(own.no_end_cap.as_deref()).unwrap_or(false),
            line: colors.stroke(own.sp_pr.as_deref(), colors.other_line()),
        })
    }

    /// The values at the ends of that of point `i`, whose value is `v`.
    pub fn ends(&self, i: usize, v: f64) -> (f64, f64) {
        let (from, minus, plus) = match &self.far {
            Far::Even(far) => (v, *far, *far),
            Far::Share(share) => (v, v.abs() * share, v.abs() * share),
            Far::FromMean(mean, far) => (*mean, *far, *far),
            Far::Own { minus, plus } => {
                let own = |of: &[Option<f64>]| of.get(i).copied().flatten().unwrap_or(0.0);
                (v, own(minus), own(plus))
            }
        };
        (if self.has_minus { from - minus } else { from }, if self.has_plus { from + plus } else { from })
    }
}

/// What joins the points of a category (§21.2.2.53 `c:dropLines`, §21.2.2.80 `c:hiLowLines`,
/// §21.2.2.218 `c:upDownBars`).
#[derive(Default)]
pub(super) struct Joins {
    /// From the highest point to the axis.
    pub drops: Option<Rc<Look>>,
    /// From the highest point to the lowest one.
    pub spans: Option<Rc<Look>>,
    pub bars: Option<UpDown>,
}

/// The bars from the first series to the last one.
pub(super) struct UpDown {
    /// The room between two of them, as a share of a bar.
    pub gap: f64,
    pub up: Rc<Look>,
    pub down: Rc<Look>,
}

/// The points of a category, px along the axis, and the values that are joined.
struct Column {
    along: f64,
    low: f64,
    high: f64,
    ends: Option<(f64, f64)>,
}

/// Draw the lines and the bars that join the points of each category. Those of categories that fall
/// on one place are one.
pub(super) fn draw_joins(group: &Group, field: &Field, blanks: Blanks, out: &mut Drawn) {
    let Joins { drops, spans, bars } = &group.joins;
    if drops.is_none() && spans.is_none() && bars.is_none() {
        return;
    }
    let mut columns: Vec<Column> = Vec::new();
    for ci in (0..group.count()).filter(|ci| field.slots.has(*ci)) {
        let row = group.plotted(ci, blanks);
        let tops = || row.iter().flatten().map(|(_, top)| *top);
        let Some((low, high)) = tops().map(|v| (v, v)).reduce(|(lo, hi), (v, _)| (lo.min(v), hi.max(v))) else { continue };
        let top = |of: Option<&Option<(f64, f64)>>| of.copied().flatten().map(|(_, top)| top);
        let ends = top(row.first()).zip(top(row.last()));
        let along = field.cat.at(field.slots.middle(ci));
        match columns.last_mut().filter(|before| (before.along - along).abs() < FINEST) {
            Some(before) => {
                (before.low, before.high) = (before.low.min(low), before.high.max(high));
                before.ends = before.ends.zip(ends).map(|((first, _), (_, last))| (first, last)).or(before.ends).or(ends);
            }
            None => columns.push(Column { along, low, high, ends }),
        }
    }
    columns.truncate(MAX_PATH_POINTS / 2);
    let upright = |from: &dyn Fn(&Column) -> f64| -> Vec<PathCmd> {
        columns.iter().flat_map(|own| along(&[field.put(own.along, from(own)), field.put(own.along, field.of_value(own.high))])).collect()
    };
    if let Some(look) = drops {
        out.path(upright(&|_| field.foot), Rect::default(), look);
    }
    if let Some(look) = spans {
        out.path(upright(&|own| field.of_value(own.low)), Rect::default(), look);
    }
    if let Some(UpDown { gap, up, down }) = bars {
        let thick = field.slots.step() * field.cat.px() / (1.0 + gap);
        for Column { along, ends, .. } in &columns {
            let Some((first, last)) = ends.filter(|(first, last)| first != last) else { continue };
            let [a, b] = [first, last].map(|v| field.of_value(field.scale.within(v)));
            out.rect(Rect { x: along - thick / 2.0, y: a.min(b), w: thick, h: (b - a).abs() }, if last > first { up } else { down });
        }
    }
}

/// Draw the error bars of all series.
///
/// Declared: those after as many as [`MAX_PATH_POINTS`] allows are left out.
pub(super) fn draw_errors(group: &Group, field: &Field, blanks: Blanks, out: &mut Drawn) {
    let count = group.series.iter().map(|series| series.errors.len()).sum::<usize>();
    if count == 0 {
        return;
    }
    let bars = Bars::of(group, &field.slots);
    let mut paths: Vec<Vec<PathCmd>> = (0..count).map(|_| Vec::new()).collect();
    let mut left = MAX_PATH_POINTS;
    for ci in 0..group.count() {
        let row = group.plotted(ci, blanks);
        let all = group.series.iter().enumerate().flat_map(|(si, series)| series.errors.iter().map(move |own| (si, series, own)));
        for ((si, series, own), path) in all.zip(&mut paths) {
            let Some(ends) = row[si].filter(|_| left > 0 && field.has(series, ci) && field.slots.has(ci)) else { continue };
            let beside = if group.kind == ChartType::Bar { bars.middle(field, si, ci) } else { field.along(series, ci) };
            let (a, b, dx, dy) = if own.is_across {
                let Some(x) = series.xs.get(ci).copied().flatten() else { continue };
                let (from, to) = own.ends(ci, x);
                let y = field.of_value(ends.1);
                (field.put(field.cat.at(field.share(from)), y), field.put(field.cat.at(field.share(to)), y), 0.0, CAP)
            } else {
                let (from, to) = group.error_ends(own, si, ci, ends);
                (field.put(beside, field.of_value(from)), field.put(beside, field.of_value(to)), CAP, 0.0)
            };
            let (dx, dy) = if field.is_flat { (dy, dx) } else { (dx, dy) };
            path.extend(along(&[a, b]));
            for (x, y) in [Some(a).filter(|_| own.has_minus), Some(b).filter(|_| own.has_plus)].into_iter().flatten().filter(|_| own.has_caps) {
                path.extend(along(&[(x - dx, y - dy), (x + dx, y + dy)]));
            }
            left = left.saturating_sub(6);
        }
    }
    let looks = group.series.iter().flat_map(|series| &series.errors).map(|own| &own.line);
    for (path, look) in paths.into_iter().zip(looks).filter(|(path, look)| !path.is_empty() && look.line.is_some()) {
        out.path(path, Rect::default(), look);
    }
}

impl Group {
    /// The ends of an error bar of point `ci` of series `si`, as plotted from `base` to `top`:
    /// moved up in a stack, and as shares in one of 100 %.
    pub fn error_ends(&self, own: &ErrorBars, si: usize, ci: usize, (base, top): (f64, f64)) -> (f64, f64) {
        let v = self.series[si].values.get(ci).copied().flatten().unwrap_or(0.0);
        let unit = if self.is_percent() && v != 0.0 { (top - base) / v } else { 1.0 };
        let (from, to) = own.ends(ci, v);
        (top + (from - v) * unit, top + (to - v) * unit)
    }
}
