//! Colour scales (§18.3.1.16): the ground of a cell by where its number stands between two or
//! three points.

use crate::engine::color::hex_to_rgb;

use super::points::way;

/// The colours of a scale, one for each of its points, in red, green and blue.
#[derive(Debug, PartialEq)]
pub(super) struct Scale(Vec<[u8; 3]>);

impl Scale {
    /// The one with so many points, and `colors` as `#RRGGBB` by the names of their elements. The
    /// first point goes with the first colour and so on (§18.3.1.11). `None` if there are not two
    /// or three of both.
    pub(super) fn read(points: usize, colors: &[(&[u8], String)]) -> Option<Self> {
        let channels = |(_, color): &(&[u8], String)| {
            let (red, green, blue) = hex_to_rgb(color).unwrap_or_default();
            [red, green, blue].map(|channel| channel as u8)
        };
        ((2..=3).contains(&points) && points == colors.len()).then(|| Scale(colors.iter().map(channels).collect()))
    }

    /// The colour of `number`, if the points are at `points`.
    ///
    /// Measured in Excel for Mac: it goes in a straight line from colour to colour in each
    /// channel, and what is left over of a step is cut off. Below the first point it is the
    /// first colour. From the last one on it is the last, also if all points are at one number.
    pub(super) fn color(&self, points: &[f64], number: f64) -> [u8; 3] {
        let passed = points.partition_point(|point| *point <= number);
        let [before, after] = [passed.saturating_sub(1), passed].map(|place| place.min(points.len() - 1));
        let way = way(points[before], points[after], number);
        std::array::from_fn(|channel| {
            let [from, to] = [before, after].map(|place| i32::from(self.0[place][channel]));
            (from + (f64::from(to - from) * way) as i32) as u8
        })
    }
}
