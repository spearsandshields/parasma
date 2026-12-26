//! The trend lines of a series (§21.2.2.211 `c:trendline`): the curve that is nearest to its
//! points, by the squares of what is left, or the means of points after each other.

use std::rc::Rc;

use ooxml_dml::types::{self as dml, EGTextRun, TextBody, TextCharacterProperties, TextParagraph, TextRun, TrendlineTypeValue as Kind};

use super::axes::Field;
use super::layout::{corner, kept_in, Room, Set};
use super::marks::{along, Drawn, Look, Rect};
use super::read::{chart_bool, number_label, place, Colors, Place, Series, Words, MAX_POINTS};
use super::series::thinned;
use super::text::{turn_of, Lettering, Role};

/// The most points that the trend lines of a chart are made of, and how many each counts for at
/// least, so that there are 100 of them at most. Declared: those after them are left out.
pub(super) const MAX_FITTED: usize = 4 * MAX_POINTS;
pub(super) const LEAST_FITTED: usize = MAX_FITTED / 100;

/// How far a trend line goes past the categories at most. Declared.
const MOST_AHEAD: f64 = 1_000.0;

/// How many straight pieces a curve is drawn in.
const PIECES: usize = 200;

/// Between a trend line and its label, px. Guessed.
const LABEL_GAP: f64 = 4.0;

pub(super) struct Trend {
    /// What the legend calls it.
    pub name: String,
    pub line: Rc<Look>,
    /// From where to where it goes along the axis of the first values. Categories are at 1, 2, 3.
    pub from: f64,
    pub to: f64,
    curve: Curve,
    label: Option<TrendLabel>,
}

enum Curve {
    Fit(Fit),
    /// The mean of so many points after each other, at the last of them.
    Means(usize),
}

/// The equation of a trend line, and how well it fits.
struct TrendLabel {
    words: Words,
    letters: Lettering,
    look: Rc<Look>,
    place: Option<Place>,
}

/// v = c0 + c1 t + c2 t² + …, where v is the value or its logarithm, and t is the place along the
/// axis, or its logarithm, brought to -1..1: a high power of a date has no digits left otherwise.
struct Fit {
    terms: Vec<f64>,
    mid: f64,
    half: f64,
    of_ln_x: bool,
    of_ln_v: bool,
}

impl Fit {
    /// That of `order` through `points`, through `intercept` at 0 if there is one. None if the
    /// points do not make one, as where a logarithm would be that of 0.
    fn of(points: &[(f64, f64)], order: usize, intercept: Option<f64>, (of_ln_x, of_ln_v): (bool, bool)) -> Option<Fit> {
        let ln = |v: f64, is_ln: bool| if is_ln { (v > 0.0).then(|| v.ln()) } else { Some(v) };
        let all: Vec<(f64, f64)> = points.iter().map(|(x, v)| Some((ln(*x, of_ln_x)?, ln(*v, of_ln_v)?))).collect::<Option<_>>()?;
        let ends = |of: fn(&(f64, f64)) -> f64| all.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let ((x0, x1), (v0, v1)) = (ends(|p| p.0), ends(|p| p.1));
        let first = intercept.filter(|_| !of_ln_x).and_then(|first| ln(first, of_ln_v));
        let (mid, half) = if first.is_some() { (0.0, x0.abs().max(x1.abs())) } else { (x0 / 2.0 + x1 / 2.0, x1 / 2.0 - x0 / 2.0) };
        let tall = v0.abs().max(v1.abs()).max(f64::MIN_POSITIVE);
        if all.len() <= order || !(half > 0.0 && half.is_finite() && tall.is_finite()) {
            return None;
        }

        // The sums of the powers of t, and of these times what is to be reached.
        let base = first.unwrap_or(0.0) / tall;
        let mut powers = vec![0.0; 2 * order + 1];
        let mut sides = vec![0.0; order + 1];
        for (x, v) in &all {
            let (t, v) = ((x - mid) / half, v / tall - base);
            let mut power = 1.0;
            for (n, sum) in powers.iter_mut().enumerate() {
                *sum += power;
                if let Some(side) = sides.get_mut(n) {
                    *side += power * v;
                }
                power *= t;
            }
        }
        let from = usize::from(first.is_some());
        let mut rows: Vec<Vec<f64>> = (from..=order).map(|r| (from..=order).map(|c| powers[r + c]).chain([sides[r]]).collect()).collect();
        let solved = solve(&mut rows)?;
        let terms: Vec<f64> = first.is_some().then_some(base).into_iter().chain(solved).map(|term| term * tall).collect();
        terms.iter().all(|term| term.is_finite()).then_some(Fit { terms, mid, half, of_ln_x, of_ln_v })
    }

    /// Before the logarithm of the value is taken back.
    fn raw(&self, x: f64) -> f64 {
        let t = ((if self.of_ln_x { x.ln() } else { x }) - self.mid) / self.half;
        self.terms.iter().rev().fold(0.0, |sum, term| sum * t + term)
    }

    fn at(&self, x: f64) -> f64 {
        if self.of_ln_v { self.raw(x).exp() } else { self.raw(x) }
    }

    /// The factors of the powers of the place itself.
    fn factors(&self) -> Vec<f64> {
        let mut out = vec![0.0; self.terms.len()];
        for term in self.terms.iter().rev() {
            for n in (0..out.len()).rev() {
                let lower = if n > 0 { out[n - 1] / self.half } else { *term };
                out[n] = lower - out[n] * self.mid / self.half;
            }
        }
        // What is left of a factor of 0 in the last digits is 0.
        let most = self.terms.iter().map(|term| term.abs()).fold(0.0, f64::max);
        let far = self.mid.abs() + self.half;
        for (n, factor) in out.iter_mut().enumerate() {
            if factor.abs() * far.powi(n as i32) < most * 1e-12 {
                *factor = 0.0;
            }
        }
        out
    }

    /// How much of what the points differ by it explains (R²). Guessed: that of a curve through
    /// logarithms counts by these.
    fn quality(&self, points: &[(f64, f64)]) -> f64 {
        let own = |v: f64| if self.of_ln_v { v.ln() } else { v };
        let mean = points.iter().map(|(_, v)| own(*v) / points.len() as f64).sum::<f64>();
        let tall = points.iter().map(|(_, v)| (own(*v) - mean).abs()).fold(f64::MIN_POSITIVE, f64::max);
        let sum = |of: &dyn Fn(&(f64, f64)) -> f64| points.iter().map(|p| (of(p) / tall).powi(2)).sum::<f64>();
        let whole = sum(&|(_, v)| own(*v) - mean);
        if whole > 0.0 { 1.0 - sum(&|(x, v)| own(*v) - self.raw(*x)) / whole } else { 1.0 }
    }

    /// The equation, as texts of which some stand higher, in numbers that `number` writes.
    fn equation(&self, number: &dyn Fn(f64) -> String) -> Vec<(String, bool)> {
        let factors = self.factors();
        let signed = |v: f64| format!("{}{}", if v < 0.0 { "-" } else { "" }, number(v.abs()));
        // A factor of 1 is not written.
        let times = |v: f64| if (v - 1.0).abs() < 1e-9 { String::new() } else { number(v) };
        let slope = factors.get(1).copied().unwrap_or(0.0);
        match (self.of_ln_x, self.of_ln_v) {
            (true, true) => return vec![(format!("y = {}x", number(factors[0].exp())), false), (signed(slope), true)],
            (false, true) => return vec![(format!("y = {}e", number(factors[0].exp())), false), (format!("{}{}x", if slope < 0.0 { "-" } else { "" }, times(slope.abs())), true)],
            _ => {}
        }
        let mut out = vec![("y = ".to_owned(), false)];
        for (n, factor) in factors.iter().enumerate().rev().filter(|(_, factor)| **factor != 0.0) {
            let is_first = out.len() == 1 && out[0].0.len() == 4;
            let sign = match (is_first, *factor < 0.0) {
                (true, true) => "-",
                (true, false) => "",
                (false, true) => " - ",
                (false, false) => " + ",
            };
            let own = if n > 0 { times(factor.abs()) } else { number(factor.abs()) };
            let of = match n {
                0 => "",
                _ if self.of_ln_x => "ln(x)",
                _ => "x",
            };
            out.push((format!("{sign}{own}{of}"), false));
            if n > 1 {
                out.push((n.to_string(), true));
            }
        }
        if out.len() == 1 {
            out.push(("0".to_owned(), false));
        }
        out
    }
}

/// The solution of the equations `rows`, each with its right side at its end. None if they have
/// more than one.
fn solve(rows: &mut [Vec<f64>]) -> Option<Vec<f64>> {
    let count = rows.len();
    let most = rows.iter().flat_map(|row| &row[..count]).map(|v| v.abs()).fold(0.0, f64::max);
    for n in 0..count {
        let best = (n..count).max_by(|a, b| rows[*a][n].abs().total_cmp(&rows[*b][n].abs()))?;
        rows.swap(n, best);
        if rows[n][n].abs() <= most * 1e-11 {
            return None;
        }
        let own = rows[n].clone();
        for (_, row) in rows.iter_mut().enumerate().filter(|(r, _)| *r != n) {
            let share = row[n] / own[n];
            row.iter_mut().zip(&own).for_each(|(v, own)| *v -= share * own);
        }
    }
    Some(rows.iter().enumerate().map(|(n, row)| row[count] / row[n]).collect())
}

/// `v`, which is not negative, in six letters as Excel writes the numbers of an equation. Guessed.
fn in_short(v: f64) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    if !(1e-4..999_999.5).contains(&v) {
        let text = format!("{v:.0e}");
        let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
        let (sign, power) = power.strip_prefix('-').map_or(("+", power), |power| ("-", power));
        return format!("{digits}E{sign}{power:0>2}");
    }
    let before = if v < 1.0 { 1 } else { v.log10().floor() as usize + 1 };
    let text = format!("{v:.*}", 5usize.saturating_sub(before).min(4));
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

/// A text of paragraphs, each of parts that stand on the line or higher.
fn raised_text(paragraphs: Vec<Vec<(String, bool)>>) -> TextBody {
    let run = |(t, is_raised): (String, bool)| {
        let look = TextCharacterProperties { baseline: is_raised.then(|| "30000".to_owned()), ..Default::default() };
        EGTextRun::R(Box::new(TextRun { r_pr: Some(Box::new(look)), t, ..Default::default() }))
    };
    let p = paragraphs.into_iter().map(|parts| TextParagraph { text_run: parts.into_iter().map(run).collect(), ..Default::default() }).collect();
    TextBody { p, ..Default::default() }
}

impl Trend {
    /// That of the series `name`, whose points are at `points`. None if they do not make one.
    pub fn read(own: &dml::Trendline, name: &str, points: &[(f64, f64)], all: Option<&TextBody>, colors: Colors) -> Option<Trend> {
        let kind = own.trendline_type.value.unwrap_or(Kind::Linear);
        let order = own.order.as_ref().and_then(|own| own.value).unwrap_or(2).clamp(2, 6);
        let period = own.period.as_ref().and_then(|own| own.value).unwrap_or(2).max(2) as usize;
        let far = |own: &Option<Box<dml::CTDouble>>| own.as_ref().map_or(0.0, |own| own.value).clamp(0.0, 1e300);
        let (first, last) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (x, _)| (lo.min(*x), hi.max(*x)));
        let intercept = own.intercept.as_ref().map(|own| own.value).filter(|own| own.is_finite());
        let fit = |order: u8, lns: (bool, bool)| Fit::of(points, usize::from(order), intercept, lns).map(Curve::Fit);
        let (curve, automatic) = match kind {
            Kind::Linear => (fit(1, (false, false))?, "Linear".to_owned()),
            Kind::Poly => (fit(order, (false, false))?, "Poly.".to_owned()),
            Kind::Log => (fit(1, (true, false))?, "Log.".to_owned()),
            Kind::Exp => (fit(1, (false, true))?, "Expon.".to_owned()),
            Kind::Power => (fit(1, (true, true))?, "Power".to_owned()),
            Kind::MovingAvg => (Some(Curve::Means(period)).filter(|_| points.len() > period)?, format!("{period} per. Mov. Avg.")),
        };
        let label = match &curve {
            Curve::Fit(fit) => label(own, fit, points, all, colors),
            Curve::Means(_) => None,
        };
        Some(Trend {
            name: own.name.clone().unwrap_or_else(|| format!("{automatic} ({name})")),
            line: colors.stroke(own.sp_pr.as_deref(), colors.other_line()),
            from: first - far(&own.backward),
            to: last + far(&own.forward),
            curve,
            label,
        })
    }

    /// Its values at its ends, which the axis shows.
    pub fn ends(&self) -> impl Iterator<Item = f64> + '_ {
        let of_fit = |x: f64| match &self.curve {
            Curve::Fit(fit) => Some(fit.at(x)).filter(|v| v.is_finite()),
            Curve::Means(_) => None,
        };
        [self.from, self.to].into_iter().filter_map(of_fit)
    }

    /// How many categories more than `count` it needs.
    pub fn ahead(&self, count: usize, is_mid: bool) -> usize {
        let has = count as f64 + if is_mid { 0.0 } else { 0.5 };
        (self.to - has).ceil().clamp(0.0, MOST_AHEAD) as usize
    }

    /// Draw its line, which is cut off at the edges of the plot. It is one of `series`.
    pub fn draw(&self, series: &Series, field: &Field, left: &mut usize, out: &mut Drawn) {
        let points: Vec<(f64, f64)> = match &self.curve {
            Curve::Means(period) => {
                let points = || series.values.iter().enumerate().filter(|(i, _)| field.has(series, *i)).filter_map(|(i, v)| Some((i, (*v)?)));
                let mut sum: f64 = points().take(period - 1).map(|(_, v)| v).sum();
                thinned(points().skip(period - 1).zip(points()).filter_map(|((i, v), (_, first))| {
                    let mean = (sum + v) / *period as f64;
                    sum += v - first;
                    mean.is_finite().then(|| field.point(series, i, mean))
                }))
            }
            Curve::Fit(fit) => {
                let (from, to) = (field.share(self.from).clamp(0.0, 1.0), field.share(self.to).clamp(0.0, 1.0));
                let x = |n: usize| field.of_share(from + (to - from) * n as f64 / PIECES as f64);
                (0..=PIECES).map(x).map(|x| (x, fit.at(x))).filter(|(_, v)| v.is_finite()).map(|(x, v)| field.at(x, v)).collect()
            }
        };
        if points.len() < 2 || points.len() > *left {
            return;
        }
        *left -= points.len();
        out.path(along(&points), Rect::default(), &self.line);
    }

    /// Draw its label at the end of its line, or where the file has moved it to. Guessed: it
    /// stands over a line that rises, and under one that falls, inside the plot.
    pub fn draw_label(&self, field: &Field, room: &Room, out: &mut Drawn) {
        let (Some(label), Curve::Fit(fit)) = (&self.label, &self.curve) else { return };
        let turn = label.letters.turn.unwrap_or(0.0);
        let text = label.words.block(&label.letters, None, room);
        let (w, h) = text.turned(turn);
        let end = |share: f64| {
            let (x, y) = field.at(field.of_share(share), fit.at(field.of_share(share)));
            (x, y.clamp(field.plot.y, field.plot.bottom()))
        };
        let last = field.share(self.to).clamp(0.0, 1.0);
        let ((x, y), (_, before)) = (end(last), end((last - 0.2).max(0.0)));
        let y = if y <= before { y - LABEL_GAP - h } else { y + LABEL_GAP };
        let auto = (x.min(field.plot.right()) - w, y.min(field.plot.bottom() - h).max(field.plot.y));
        let at = kept_in(corner(label.place, auto, room.size), (w, h), room.size);
        out.rect(at, &label.look);
        Set::centred(text, turn, at.middle()).draw(out);
    }
}

fn label(own: &dml::Trendline, fit: &Fit, points: &[(f64, f64)], all: Option<&TextBody>, colors: Colors) -> Option<TrendLabel> {
    let of = own.trendline_lbl.as_deref();
    let has = |flag: &Option<Box<dml::CTBoolean>>| chart_bool(flag.as_deref()).unwrap_or(false);
    let code = of.and_then(|of| of.num_fmt.as_deref()).map(|own| own.format_code.to_string()).filter(|code| !code.eq_ignore_ascii_case("general"));
    let number = |v: f64| code.as_deref().map_or_else(|| in_short(v), |code| number_label(v, code, false));
    let mut lines = Vec::new();
    if has(&own.disp_eq) {
        lines.push(fit.equation(&number));
    }
    if has(&own.disp_r_sqr) {
        let quality = fit.quality(points);
        lines.push(vec![("R".to_owned(), false), ("2".to_owned(), true), (format!(" = {}{}", if quality < 0.0 { "-" } else { "" }, number(quality.abs())), false)]);
    }
    if lines.is_empty() {
        return None;
    }
    let mut letters = Lettering::of(of.and_then(|of| of.tx_pr.as_deref()), Role::Label, all);
    let words = match of.and_then(|of| of.tx.as_deref()?.rich.as_deref()) {
        Some(rich) => {
            letters.turn = turn_of(rich).or(letters.turn);
            rich.clone()
        }
        None => raised_text(lines),
    };
    let words = Words::Rich(Box::new(words));
    let sp_pr = of.and_then(|of| of.sp_pr.as_deref());
    Some(TrendLabel { words, letters, look: colors.look(sp_pr, Look::default()), place: place(of.and_then(|of| of.layout.as_deref())) })
}
