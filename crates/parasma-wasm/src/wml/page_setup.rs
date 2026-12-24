//! What a page has from its section (§17.6): the number it shows, its header and
//! footer, and the body band they leave between the top and the bottom margin.
//!
//! It is made when the page starts ([`LaidOutHdrFtr::page_setup`]), and the page
//! carries it. What a section has for its own text, its columns and its left and
//! right margins, is not in it.

use std::rc::Rc;

use crate::engine::counter::CounterStyle;
use crate::wml::float::ActiveFloat;
use crate::wml::float_resolve::PageFrame;
use crate::wml::hdr_ftr::{Band, HdrFtrSlot, LaidOutHdrFtr};
use crate::wml::loader::Section;
use crate::wml::page::PageLayout;
use crate::wml::section::PageGeometry;

#[derive(Clone, Default)]
pub(crate) struct PageSetup {
    /// The section, by its place in the document.
    pub(crate) section_idx: usize,
    /// The number the page shows (§17.6.12: the section's restart and format).
    pub(crate) number: i64,
    pub(crate) number_style: CounterStyle,
    /// Which of the section's headers and footers the page uses (§17.10.1).
    /// `None` on the blank page before an odd- or even-page section, which has
    /// none.
    pub(crate) slot: Option<HdrFtrSlot>,
    /// The page's box and its body band, which its header and footer and their
    /// floats are placed against.
    pub(crate) frame: PageFrame,
    /// Where the body band ends. Not told by `frame`, whose height is rounded.
    pub(crate) foot: f64,
    /// The page's header and footer, until they are placed.
    bands: [Option<Rc<Band>>; 2],
    /// The heights they take: as they are laid out, with the stored field
    /// results, or as the page's running heads set them. `None` where the page
    /// has no such band, which is not one 0 high ([`band_margin`]).
    heights: [Option<f64>; 2],
    /// Whether running heads have set `heights`.
    resized: bool,
}

/// The page margin a header (`header`) or footer `height` tall leaves the
/// body: `w:pgMar/@top` or `@bottom` (§17.6.11), pushed to the band's far
/// edge when the band is taller than its gap to `@header` or `@footer`
/// (Word moves the body rather than let the band overlap it). Where the page
/// has none, the margin stands, also one smaller than that distance (measured
/// in Word with no header or footer part in the document; a section that has
/// one, on a page whose own slot is empty, is not measured and does the same).
/// A negative margin is measured from the page edge whatever the band holds
/// (§17.6.11), so the text may run under it.
pub(crate) fn band_margin(geo: &PageGeometry, header: bool, height: Option<f64>) -> f64 {
    let (margin, band) = if header {
        (geo.margin_top_px, geo.header_margin_px)
    } else {
        (geo.margin_bottom_px, geo.footer_margin_px)
    };
    if margin < 0.0 {
        return -margin;
    }
    match height {
        Some(height) if height > margin - band => band + height,
        _ => margin,
    }
}

impl LaidOutHdrFtr {
    /// What a page of `section`, the document's `section_idx`-th, has that is the
    /// section's `page_idx`-th.
    pub(crate) fn page_setup(&self, section: &Section, section_idx: usize, page_idx: usize) -> PageSetup {
        let (number, slot) = (self.page_number(page_idx), self.slot_for_page(page_idx));
        let bands = [true, false].map(|header| self.band(slot, header));
        let heights = [0, 1].map(|i| bands[i].as_ref().map(|band| band.story.total_height));
        let setup = PageSetup {
            section_idx,
            number,
            number_style: section.page_numbering.style,
            slot: Some(slot),
            frame: PageFrame::of(&section.geometry, number, 0.0, 0.0),
            bands,
            ..Default::default()
        };
        setup.with_heights(&section.geometry, heights)
    }
}

impl PageSetup {
    /// What the blank page before an odd- or even-page section has.
    pub(crate) fn blank(section_idx: usize, number: i64, number_style: CounterStyle) -> Self {
        Self { section_idx, number, number_style, ..Default::default() }
    }

    /// The same for a page of `geo` whose header and footer are `heights` tall.
    ///
    /// The height of the body band is spelled `height - top - bottom`, in that
    /// order: the line-box oracle pins the arithmetic, and f64 addition is not
    /// associative, so do not regroup it.
    fn with_heights(self, geo: &PageGeometry, heights: [Option<f64>; 2]) -> Self {
        let [top, bottom] = [0, 1].map(|i| band_margin(geo, i == 0, heights[i]));
        let frame = PageFrame { body_top: top, body_height: geo.height_px - top - bottom, ..self.frame };
        Self { frame, foot: geo.height_px - bottom, heights, ..self }
    }

    /// The same once the running heads of the page's header and footer measure
    /// `live` (`None` for a band that holds none), if that moves its body band.
    /// The first measure stands, above or below the stored result's height; later
    /// ones only raise it, so a page keeps the room it gave a head, as Word does
    /// (measured), and the page's heights settle.
    pub(crate) fn resized_to(&self, geo: &PageGeometry, live: [Option<f64>; 2]) -> Option<Self> {
        let heights = [0, 1].map(|i| match (live[i], self.heights[i]) {
            (Some(height), Some(was)) if self.resized => Some(was.max(height)),
            (height, was) => height.or(was),
        });
        let next = Self { resized: true, ..self.clone().with_heights(geo, heights) };
        (next.frame.body_top != self.frame.body_top || next.foot != self.foot).then_some(next)
    }

    /// Add to `out` what the floats of the page's header and footer keep its body
    /// out of ([`Band::body_exclusions`]). `geo` is the section's.
    pub(crate) fn body_exclusions(&self, geo: &PageGeometry, out: &mut Vec<ActiveFloat>) {
        for (header, band) in [true, false].into_iter().zip(&self.bands) {
            if let Some(band) = band {
                band.body_exclusions(header, geo, self.frame, out);
            }
        }
    }
}

impl PageLayout {
    /// Put the page's header and footer on it, those of a section with `geo`.
    pub(crate) fn place_bands(&mut self, geo: &PageGeometry) {
        for (header, band) in [true, false].into_iter().zip(std::mem::take(&mut self.setup.bands)) {
            if let Some(band) = band {
                self.set_band(header, band.place(header, geo, self.setup.frame));
            }
        }
    }
}
