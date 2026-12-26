//! The scale of a value axis (§21.2.2.161 `c:scaling`): from where to where it goes, its steps,
//! and where a value is on it.

/// The most steps of an axis that takes its own.
const MOST_STEPS: f64 = 10.0;

/// The most steps of an axis whose file names one. Declared: where that makes more, the axis
/// takes its own.
const MOST_OWN_STEPS: f64 = 1_000.0;

/// What a file says of a scale.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Scaling {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub major: Option<f64>,
    pub log_base: Option<f64>,
    /// `orientation maxMin` (§21.2.2.130): the axis runs from its maximum.
    pub is_reversed: bool,
}

/// From where to where an axis goes, and its steps.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Scale {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub log_base: Option<f64>,
    pub is_reversed: bool,
}

impl Scale {
    /// The scale that shows the values from `lo` to `hi`. `fits` says whether an axis with so many
    /// steps of a size has room for its labels.
    ///
    /// Guessed, but for the steps, which agree with two charts that Office drew: the axis goes 5 %
    /// of what it shows past the last value. It has 0 on it, unless the values differ by less than
    /// a sixth of the largest; then it begins half of their difference before the first one.
    pub fn of(own: &Scaling, (lo, hi): (f64, f64), fits: &dyn Fn(f64, f64) -> bool) -> Self {
        let (lo, hi) = (lo.clamp(-1e300, 1e300), hi.clamp(-1e300, 1e300));
        if let Some(base) = own.log_base {
            return Scale::of_powers(own, base, (lo, hi));
        }
        // Limits that leave nothing between them are none.
        let (own_min, own_max) = match (own.min, own.max) {
            (Some(min), Some(max)) if min >= max => (None, None),
            limits => limits,
        };
        let is_near = |near: f64, far: f64| far != near && (far - near) / far <= 1.0 / 6.0;
        let (mut from, mut to) = match (lo, hi) {
            (lo, hi) if lo >= 0.0 && !is_near(lo, hi) => (0.0, hi * 1.05),
            (lo, hi) if hi <= 0.0 && !is_near(hi, lo) => (lo * 1.05, 0.0),
            (lo, hi) if lo >= 0.0 => (lo - (hi - lo) / 2.0, hi + (hi - lo) * 0.05),
            (lo, hi) if hi <= 0.0 => (lo - (hi - lo) * 0.05, hi + (hi - lo) / 2.0),
            (lo, hi) => (lo - (hi - lo) * 0.05, hi + (hi - lo) * 0.05),
        };
        if from == 0.0 && to == 0.0 {
            to = 1.0;
        }
        from = own_min.unwrap_or(from);
        to = own_max.unwrap_or(to);
        if from >= to {
            // One limit is past all the values.
            let wide = from.abs().max(to.abs()).max(1.0);
            if own_max.is_some() { from = to - wide } else { to = from + wide }
        }
        // To its next step, unless the file has the limit.
        let ends = |step: f64| {
            let min = own_min.unwrap_or_else(|| (from / step + 1e-9).floor() * step);
            let max = own_max.unwrap_or_else(|| (to / step - 1e-9).ceil() * step);
            (min, max)
        };
        let own_step = own.major.filter(|step| {
            let (min, max) = ends(*step);
            (max - min) / step <= MOST_OWN_STEPS
        });
        let step = own_step.unwrap_or_else(|| {
            // A range too small for a number of its own size still has steps.
            let mut size = 10f64.powf(((to - from) / MOST_STEPS).log10().floor()).max(1e-290);
            loop {
                for step in [size, 2.0 * size, 5.0 * size] {
                    let (min, max) = ends(step);
                    let count = (max - min) / step;
                    // Two steps are few enough for any axis.
                    if count <= 2.0 || count <= MOST_STEPS + 1e-6 && fits(count, step) {
                        return step;
                    }
                }
                size *= 10.0;
            }
        });
        let (min, max) = ends(step);
        Scale { min, max: if max > min { max } else { min + step }, step, log_base: None, is_reversed: own.is_reversed }
    }

    /// A logarithmic scale (§21.2.2.98 `c:logBase`), from one power of its base to another. It
    /// shows what is above 0.
    fn of_powers(own: &Scaling, base: f64, (lo, hi): (f64, f64)) -> Self {
        let (lo, hi) = if hi > 0.0 && lo > 0.0 { (lo, hi) } else { (1.0, hi.max(base)) };
        let power = |v: f64, up: bool| {
            let e = v.log(base);
            base.powf(if up { (e - 1e-9).ceil() } else { (e + 1e-9).floor() })
        };
        let min = own.min.filter(|min| *min > 0.0).unwrap_or_else(|| power(lo, false));
        let max = own.max.unwrap_or_else(|| power(hi, true)).max(min * base);
        Scale { min, max, step: base, log_base: Some(base), is_reversed: own.is_reversed }
    }

    /// Where `v` is on the axis, from 0 at its beginning to 1 at its end.
    pub fn at(&self, v: f64) -> f64 {
        let ahead = match self.log_base {
            Some(base) => {
                let (lo, hi) = (self.min.log(base), self.max.log(base));
                (v.max(f64::MIN_POSITIVE).log(base) - lo) / (hi - lo)
            }
            None => (v - self.min) / (self.max - self.min),
        };
        if self.is_reversed { 1.0 - ahead } else { ahead }
    }

    /// The values that its steps are at.
    pub fn ticks(&self) -> Vec<f64> {
        match self.log_base {
            Some(base) => {
                let first = self.min.log(base).round() as i32;
                let last = self.max.log(base).round() as i32;
                (first..=last.min(first + 64)).map(|e| base.powi(e)).collect()
            }
            None => {
                let count = ((self.max - self.min) / self.step + 1e-6).floor().min(MOST_OWN_STEPS) as usize;
                (0..=count).map(|n| self.even(self.min + n as f64 * self.step)).collect()
            }
        }
    }

    /// `v` without what is left of its steps in the last digits.
    fn even(&self, v: f64) -> f64 {
        if v.abs() < self.step * 1e-6 { 0.0 } else { format!("{v:.12e}").parse().unwrap_or(v) }
    }

    /// The value nearest to `v` that it shows.
    pub fn within(&self, v: f64) -> f64 {
        v.clamp(self.min, self.max)
    }
}
