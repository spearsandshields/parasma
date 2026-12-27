//! The pictures and the charts of a page, a sheet or a slide that a reader can select: what a
//! click is on, which one is selected, and the line around it.

use crate::engine::fragment::SelRect;
use crate::engine::paint::Painter;
use crate::engine::transform::{Transform, Xywh};

/// The object that a click is on: the topmost one there.
#[derive(Debug, PartialEq)]
pub(crate) struct ObjectHit {
    /// `"inlineImage"` and `"anchoredImage"` in a document, `"picture"` on a sheet or a slide,
    /// `"chart"` for a chart: its copy is made of its data, that of a picture of its bytes.
    pub(crate) kind: &'static str,
    pub(crate) key: String,
    /// Which of the objects with this `key` on its page, sheet or slide it is.
    pub(crate) index: usize,
    /// The upright box that it covers, turned or not.
    pub(crate) rect: SelRect,
}

/// The object that is selected, as an [`ObjectHit`] on `surface` names it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SelectedObject {
    /// The page, the sheet or the slide, from 0.
    pub(crate) surface: usize,
    pub(crate) key: String,
    pub(crate) index: usize,
}

const OUTLINE_COLOR: &str = "#3B82F6";
pub(crate) const OUTLINE_WIDTH_PX: f64 = 2.0;

/// Draw the line around the selected object, which stands in `frame` and turns with `turn`.
/// It is drawn after all else, and only for a selection.
pub(crate) fn outline(p: &dyn Painter, frame: Xywh, turn: Transform) {
    let (x, y, w, h) = frame;
    p.save();
    p.set_stroke_style_str(OUTLINE_COLOR);
    p.set_line_width(OUTLINE_WIDTH_PX);
    let _ = turn.paint(p, frame, || {
        p.stroke_rect(x, y, w, h);
        Ok(())
    });
    p.restore();
}
