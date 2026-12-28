//! Measurement-unit conversions (format-agnostic): twips, points, EMU and lengths
//! with a unit → CSS pixels at 96 DPI.

// English Metric Units: 914400 EMU = 1 inch = 96 CSS pixels at 96 DPI.
// 1 EMU = 96 / 914400 = 1 / 9525 px.
pub(crate) const EMU_PER_PX: f64 = 9525.0;

/// Parse an unsigned twips measure (ST_TwipsMeasure, §17.18.87). The impl is
/// deliberately lenient — it accepts any i64 rather than rejecting negatives —
/// so it and `parse_twips_signed` share a body; the two names document which
/// spec type the CALL SITE expects (a positive-only width vs a signed margin),
/// which is why both are kept despite the identical implementation.
pub(crate) fn parse_twips(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}
/// Parse a signed twips measure (ST_SignedTwipsMeasure, §17.18.81) — e.g. page
/// margins, which may be negative for overlapping headers/footers. Same lenient
/// body as `parse_twips`.
pub(crate) fn parse_twips_signed(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

/// A number to count from (`ST_DecimalNumber`, §17.18.10). It has no spec bound, so
/// a file can give one that the next page or note would carry past an `i64`.
pub(crate) fn count_start(n: i64) -> i64 {
    n.clamp(i64::from(i32::MIN), i64::from(i32::MAX))
}

pub(crate) fn pt_to_px(pt: f64) -> f64 {
    pt * 4.0 / 3.0
}

pub(crate) fn twips_to_px(twips: i64) -> f64 {
    twips as f64 / 15.0
}

pub(crate) fn emu_to_px(emu: i64) -> f64 {
    emu as f64 / EMU_PER_PX
}

pub(crate) fn px_to_emu(px: f64) -> i64 {
    (px * EMU_PER_PX).round() as i64
}

/// A length with its unit, px: one of DrawingML and SpreadsheetML (`ST_UniversalMeasure`,
/// §22.9.2.15) or of VML (Part 4 §19.1.2.19), where a bare number is px.
///
/// Declared: `em` and `ex`, which need the font, a percentage, which needs the size of
/// what holds the shape, and `auto` read as no length.
pub(crate) fn length_px(s: &str) -> Option<f64> {
    let s = s.trim();
    let at = s.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(s.len());
    let n: f64 = s[..at].trim().parse().ok().filter(|n: &f64| n.is_finite())?;
    match &s[at..] {
        "" | "px" => Some(n),
        "pt" => Some(pt_to_px(n)),
        "pc" | "pi" => Some(pt_to_px(n * 12.0)),
        "in" => Some(n * 96.0),
        "cm" => Some(n * 96.0 / 2.54),
        "mm" => Some(n * 96.0 / 25.4),
        _ => None,
    }
}
