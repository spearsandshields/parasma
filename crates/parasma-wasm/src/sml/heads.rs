//! The pictures in the headers and footers of a sheet (`&G`, §18.3.1.46). Each is a shape of the
//! VML drawing that `legacyDrawingHF` names (Part 4 §15.4.1.2). On paper it lies below all that
//! the page has, as the standard says ("as background"): so a workbook makes a watermark.
//!
//! Declared:
//! - The texts of headers and footers do not show, on a chart sheet neither. A picture is where
//!   it would be without any text beside or above it.
//! - The standard has no names for the shapes. Those here are the ones that Excel gives: `LH` is
//!   the one at the left of the header and `CF` the one in the middle of the footer. Those for
//!   the first page and for even pages have `FIRST` and `EVEN` behind that.
//! - `@alignWithMargins`, `@scaleWithDoc` and the number of the first page (§18.3.1.63) are not
//!   read. The pages of each sheet count from 1.

use std::rc::Rc;

use ooxml_xml::RawXmlElement;

use super::index::attr_bool;
use super::notes::Tag;
use crate::engine::images::{draw_picture, PictureStyle};
use crate::engine::paint::Painter;
use crate::engine::raw_xml::raw_attr;
use crate::engine::vml::{imagedata_rel_id, VmlKind, VmlShape, VmlShapeTypes};

const PER_INCH: f64 = 96.0;

/// How far a header is from the edge of the paper, in inches, if the sheet does not say it
/// (§18.3.1.62), and the farthest that it can be.
const DISTANCE: f64 = 0.3;
const FARTHEST: f64 = 100.0;

/// The most letters that are read of a header. Excel takes 255.
const MOST_LETTERS: usize = 1_024;

/// The headers and footers, each header before its footer, and what the names of the shapes for
/// them end in.
const TEXTS: [&[u8]; 6] = [b"firstHeader", b"firstFooter", b"oddHeader", b"oddFooter", b"evenHeader", b"evenFooter"];
const ENDS: [&str; 3] = ["FIRST", "", "EVEN"];

/// The most shapes that there are for one sheet: three in each header and footer.
pub(super) const MOST_HEADS: usize = 3 * TEXTS.len();

/// What a sheet says of its headers and footers.
#[derive(Default)]
pub(super) struct Heads {
    /// The relationship to the drawing.
    pub(super) drawing: String,
    /// Whether the first page and the even ones have others than the odd ones.
    first: bool,
    even: bool,
    /// How far the header and the footer are from the edge of the paper, in inches.
    from_edge: [Option<f64>; 2],
    /// Whether each of [`TEXTS`] asks for a picture at the left, in the middle and at the right.
    asks: [[bool; 3]; TEXTS.len()],
}

impl Heads {
    /// Takes what `tag` of the part `xml` says.
    pub(super) fn take(&mut self, xml: &[u8], tag: &Tag) {
        match tag.name {
            b"legacyDrawingHF" => self.drawing = tag.attr("id").unwrap_or_default().to_string(),
            b"pageMargins" => {
                let inches = |side| tag.attr(side)?.parse().ok().filter(|inches| (0.0..=FARTHEST).contains(inches));
                self.from_edge = ["header", "footer"].map(inches);
            }
            // Another one before it is that of a view with a name of its own (§18.3.1.25).
            b"headerFooter" if !tag.ends => {
                self.asks = Default::default();
                (self.first, self.even) = (attr_bool(tag.text, "differentFirst", false), attr_bool(tag.text, "differentOddEven", false));
            }
            name if !tag.ends => {
                if let Some(place) = TEXTS.iter().position(|text| *text == name) {
                    self.asks[place] = asked_for(&tag.content(xml, MOST_LETTERS));
                }
            }
            _ => {}
        }
    }

    /// The pictures that they have by `shapes`: those of the first page, of the odd ones and of
    /// the even ones. `key` gives the key of the picture that a relationship leads to.
    pub(super) fn pictures(&self, shapes: &[RawXmlElement], types: &VmlShapeTypes, key: &mut dyn FnMut(&str) -> Option<String>) -> [Rc<[Head]>; 3] {
        let mut of = |pages: usize| -> Rc<[Head]> {
            let places = (0..2).flat_map(|foot| (0..3).map(move |across| (foot, across)));
            let asked = places.filter(|&(foot, across)| self.asks[2 * pages + foot][across]);
            asked.filter_map(|(foot, across)| {
                let name = format!("{}{}{}", ["L", "C", "R"][across], ["H", "F"][foot], ENDS[pages]);
                let shape = shapes.iter().find(|shape| raw_attr(shape, "id") == Some(&name))?;
                let look = VmlShape::read(shape, types);
                let VmlKind::Picture(image) = look.kind else { return None };
                let (Some(w), Some(h)) = look.style.size else { return None };
                let is_there = !look.style.hidden && w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite();
                let key = key(imagedata_rel_id(image).filter(|_| is_there)?)?;
                let from_edge = self.from_edge[foot].unwrap_or(DISTANCE) * PER_INCH;
                Some(Head { key, style: look.picture_style(), size: (w, h), across: across as f64 / 2.0, is_foot: foot == 1, from_edge })
            })
            .collect()
        };
        let odd = of(1);
        [if self.first { of(0) } else { odd.clone() }, odd.clone(), if self.even { of(2) } else { odd }]
    }
}

/// Whether the name of a shape is one for a header or a footer.
pub(super) fn is_head(name: &str) -> bool {
    let end = name.strip_prefix(['L', 'C', 'R']).and_then(|rest| rest.strip_prefix(['H', 'F']));
    end.is_some_and(|end| ENDS.contains(&end))
}

/// Whether the text of a header asks for a picture in its left, its middle and its right
/// section. What comes before the first section is in the middle one, as Excel has it.
fn asked_for(text: &str) -> [bool; 3] {
    let (mut asked, mut section) = ([false; 3], 1);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            continue;
        }
        match chars.next() {
            Some('L') => section = 0,
            Some('C') => section = 1,
            Some('R') => section = 2,
            Some('G') => asked[section] = true,
            // The name of a font can have any letters.
            Some('"') => _ = chars.find(|c| *c == '"'),
            _ => {}
        }
    }
    asked
}

/// A picture in the header or the footer of a page.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Head {
    key: String,
    style: Option<Box<PictureStyle>>,
    size: (f64, f64),
    /// Where it stands between the margins, from 0 at the left to 1 at the right.
    across: f64,
    is_foot: bool,
    from_edge: f64,
}

impl Head {
    /// Draws it on paper that is `height` high, between the margins `left` and `right`. One that
    /// cannot be drawn is no reason to lose the page.
    pub(super) fn paint(&self, p: &dyn Painter, (left, right): (f64, f64), height: f64) {
        let (w, h) = self.size;
        let y = if self.is_foot { height - self.from_edge - h } else { self.from_edge };
        let _ = draw_picture(p, &self.key, (left + (right - left - w) * self.across, y, w, h), self.style.as_deref());
    }
}
