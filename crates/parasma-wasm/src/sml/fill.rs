//! The fills of cells (§18.8.20): what a workbook says of them, and how an area of
//! cells is filled.

use std::borrow::Cow;
use std::cell::Cell;

use ooxml_sml::ext::{FillExt, PatternFillExt};
use ooxml_sml::types::{Fill, GradientFill, GradientStop, GradientType, PatternType};

use crate::engine::color::mix_hex;
use crate::engine::paint::Painter;
use crate::engine::pattern::{PatternTile, TilePrim};
use crate::engine::shape::set_linear_gradient_fill_style;
use crate::engine::transform::Xywh;

use super::format::AUTOMATIC;
use super::model::{ColorCtx, WINDOW};

/// The most fills that keep their pattern. Each that a view shows is drawn into a
/// picture of its own first. Of the later ones the colour is left ([`CellFill::flat`]).
pub(super) const MOST_PATTERNS: usize = 256;

/// The most stops that are read of a gradient. Excel writes two or three.
const MOST_STOPS: usize = 16;

/// The pixels to a side of a pattern's tile.
const TILE: u32 = 8;

/// The top half of the tile of `pattern`, from its left to its right and from its first
/// row to its fourth, with ones for the foreground. The lower half is the same.
///
/// They are the pictures of §18.18.55, pixel by pixel. The standard has none of
/// `lightVertical`, which is `lightHorizontal` turned. Seen in Excel for Mac, by eye:
/// the same lines, checks and dots, which come again after 4 pixels.
///
/// DECLARED: there a pixel of them was one of the screen, on a screen with two to a
/// point. Here it grows with the screen and the zoom, as the width of a border does, so
/// on such a screen the patterns are twice as coarse. What zoom does to them in Excel
/// was not looked at.
fn pixels(pattern: PatternType) -> Option<u32> {
    use PatternType as P;
    Some(u32::from_be_bytes(match pattern {
        P::None | P::Solid => return None,
        P::DarkGray => [0b0111_0111, 0b1101_1101, 0b0111_0111, 0b1101_1101],
        P::MediumGray => [0b1010_1010, 0b0101_0101, 0b1010_1010, 0b0101_0101],
        P::LightGray => [0b0100_0100, 0b0001_0001, 0b0100_0100, 0b0001_0001],
        P::Gray125 => [0b0000_0000, 0b0001_0001, 0b0000_0000, 0b0100_0100],
        P::Gray0625 => [0b0000_0000, 0b0000_0001, 0b0000_0000, 0b0001_0000],
        P::DarkHorizontal => [0b0000_0000, 0b1111_1111, 0b1111_1111, 0b0000_0000],
        P::DarkVertical => [0b0011_0011, 0b0011_0011, 0b0011_0011, 0b0011_0011],
        P::DarkDown => [0b0011_0011, 0b1001_1001, 0b1100_1100, 0b0110_0110],
        P::DarkUp => [0b0011_0011, 0b0110_0110, 0b1100_1100, 0b1001_1001],
        P::DarkGrid => [0b0011_0011, 0b0011_0011, 0b1100_1100, 0b1100_1100],
        P::DarkTrellis => [0b0011_0011, 0b1111_1111, 0b1100_1100, 0b1111_1111],
        P::LightHorizontal => [0b0000_0000, 0b1111_1111, 0b0000_0000, 0b0000_0000],
        P::LightVertical => [0b0001_0001, 0b0001_0001, 0b0001_0001, 0b0001_0001],
        P::LightDown => [0b0010_0010, 0b0001_0001, 0b1000_1000, 0b0100_0100],
        P::LightUp => [0b0001_0001, 0b0010_0010, 0b0100_0100, 0b1000_1000],
        P::LightGrid => [0b0001_0001, 0b1111_1111, 0b0001_0001, 0b0001_0001],
        P::LightTrellis => [0b1010_1010, 0b0001_0001, 0b1010_1010, 0b0100_0100],
    }))
}

/// What a cell is filled with, in colours as `#RRGGBB`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CellFill {
    Solid(String),
    /// The [`pixels`] of a pattern in the first colour, on the second.
    Pattern(u32, String, String),
    /// The stops of a gradient along a line, and the angle of that line in degrees.
    Linear(Vec<(f64, String)>, f64),
}

impl CellFill {
    /// `None` for a cell that shows what is below it: "Default is none, when missing"
    /// (§18.8.32 `@patternType`).
    ///
    /// A colour that is automatic or not named is that of text in a window for the lines
    /// of a pattern, and that of the window for what they stand on and for a solid fill,
    /// which `fgColor` colours. Measured in Excel for Mac, the lines aside. `patterns` is
    /// how many are left of [`MOST_PATTERNS`].
    pub(super) fn read(fill: &Fill, colors: &ColorCtx, patterns: &Cell<usize>) -> Option<Self> {
        if let Some(gradient) = fill.gradient_fill() {
            return Self::gradient(gradient, colors);
        }
        let pattern = fill.pattern_fill()?;
        let (kind, front) = (pattern.pattern_type()?, pattern.foreground_color());
        if kind == PatternType::Solid {
            return Some(CellFill::Solid(colors.or(front, WINDOW)));
        }
        let fill = CellFill::Pattern(pixels(kind)?, colors.or(front, AUTOMATIC), colors.or(pattern.background_color(), WINDOW));
        let left = patterns.get();
        patterns.set(left.saturating_sub(1));
        Some(if left > 0 { fill } else { CellFill::Solid(fill.flat().into_owned()) })
    }

    /// That of a differential format (§18.8.14): `None` if it says nothing of the fill, and
    /// `Some(None)` if it takes the cell's away.
    ///
    /// Measured in Excel for Mac, as the standard does not tell these from the fills of cells
    /// (§18.8.20): one without `@patternType` is solid, and a solid one is of `bgColor`, where
    /// a cell's is of `fgColor`. Without that colour it says nothing. A written `none` leaves
    /// the cell without a fill, whatever colours it names. A pattern is read as in a cell.
    pub(super) fn read_dxf(fill: &Fill, colors: &ColorCtx, patterns: &Cell<usize>) -> Option<Option<Self>> {
        match fill.pattern_fill() {
            Some(pattern) if matches!(pattern.pattern_type(), None | Some(PatternType::Solid)) => {
                Some(Some(CellFill::Solid(colors.or(Some(pattern.background_color()?), WINDOW))))
            }
            Some(_) => Some(Self::read(fill, colors, patterns)),
            None => Self::read(fill, colors, patterns).map(Some),
        }
    }

    /// §18.8.24. Declared: one that goes out from a rectangle in the cell (`path`) is
    /// drawn in one colour, [`Self::flat`].
    fn gradient(gradient: &GradientFill, colors: &ColorCtx) -> Option<Self> {
        let place = |at: f64| if (0.0..=1.0).contains(&at) { at } else { 0.0 };
        let stop = |stop: &GradientStop| (place(stop.position), colors.or(Some(&stop.color), WINDOW));
        let stops: Vec<_> = gradient.stop.iter().take(MOST_STOPS).map(stop).collect();
        stops.first()?;
        let fill = CellFill::Linear(stops, gradient.degree.filter(|degree| degree.is_finite()).unwrap_or(0.0));
        Some(match gradient.r#type {
            Some(GradientType::Path) => CellFill::Solid(fill.flat().into_owned()),
            _ => fill,
        })
    }

    /// The one colour that is most like the fill: that of a pattern from afar, and the
    /// middle one of a gradient.
    fn flat(&self) -> Cow<'_, str> {
        match self {
            CellFill::Solid(color) => color.into(),
            CellFill::Pattern(pixels, front, back) => mix_hex(back, front, f64::from(pixels.count_ones()) / 32.0).into(),
            CellFill::Linear(stops, _) => mix_hex(&stops[0].1, &stops[stops.len() - 1].1, 0.5).into(),
        }
    }

    /// Fill `area` with it, if it is no pattern.
    fn paint(&self, p: &dyn Painter, (x, y, w, h): Xywh) {
        let set = match self {
            CellFill::Linear(stops, degree) => set_linear_gradient_fill_style(p, x, y, w, h, stops, *degree).is_ok(),
            _ => false,
        };
        if !set {
            p.set_fill_style_str(&self.flat());
        }
        p.fill_on_pixels(x, y, x + w, y + h, 0.0, 0.0);
    }
}

/// Fill `areas`, none of which has a part of another. The patterns count from `(x, y)`,
/// the corner of the sheet or page, so they join from cell to cell and stay where they
/// are on it while it scrolls. Each is set once for all of its areas.
pub(super) fn paint_fills(p: &dyn Painter, (x, y): (f64, f64), mut areas: Vec<(&CellFill, Xywh)>) {
    areas.retain(|(fill, area)| {
        let is_pattern = matches!(fill, CellFill::Pattern(..));
        if !is_pattern {
            fill.paint(p, *area);
        }
        is_pattern
    });
    while let Some(&(fill, _)) = areas.first() {
        let CellFill::Pattern(pixels, front, back) = fill else { return };
        let is_front = |at: &u32| pixels << (at % 32) >> 31 == 1;
        let dot = |at: u32| TilePrim::Dot { x: f64::from(at % TILE), y: f64::from(at / TILE), s: 1.0 };
        let tile = PatternTile { size: f64::from(TILE), prims: (0..TILE * TILE).filter(is_front).map(dot).collect() };
        let set = p.set_pattern_fill(&format!("{pixels}{front}{back}"), &tile, front, back).is_ok();
        areas.retain(|&(other, area)| {
            let same = std::ptr::eq(other, fill);
            match area {
                (left, top, w, h) if same && set => p.pattern_on_pixels(left, top, left + w, top + h, x, y, tile.size),
                _ if same => fill.paint(p, area),
                _ => {}
            }
            !same
        });
    }
}
