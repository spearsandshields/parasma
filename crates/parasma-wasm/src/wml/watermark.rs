//! Watermarks — VML WordArt text (`v:textpath`) and image (`v:imagedata`)
//! shapes in a header, resolved per header slot at load time
//! (`SectionHdrFtr::watermarks`) and painted page-centered behind content by
//! `paint_wml_page_body` in `lib.rs`, on the pages that use that header.
//! Deliberately limited to WordArt text and image shapes; other VML is ignored.
//!
//! Ownership: this module is the only reader of these VML shapes in a
//! header; a header's DrawingML shapes are not its concern, nor its other
//! VML shapes, which `wml::vml` places. It takes each shape it claims out of
//! its header's story ([`take_watermark`]), so the header, which lays its
//! legacy drawings out through `wml::vml`, does not draw it a second time.
//! A VML positioning path for the shapes `extract_watermark` claims must
//! take watermarks over and delete this paint, never both.
//!
//! Spec grounding: VML is ECMA-376 Part 4 (Transitional), the VML annex —
//! `v:shape` / `v:textpath` (WordArt path, the `t136` preset) / `v:imagedata`
//! (image fill) / `v:fill` washout, read through `engine::vml`. Part 4 is a
//! separate volume from the §17 WordprocessingML body extracts; a header's
//! watermark is a legacy VML shape anchored via `w:pict` (§17.3.3.9).

use std::collections::HashSet;

use ooxml_wml::types::RunContent;

use crate::engine::fonts::DEFAULT_FONT_FAMILY;
use crate::engine::raw_xml::{decode_xml_entities, raw_attr, xml_local_name};
use crate::engine::vml::{imagedata_rel_id, VmlKind, VmlShape, VmlShapeTypes};
use crate::wml::content_walk::ContentMut;
use crate::wml::vml::vml_elements;

/// A resolved watermark — a VML `<v:shape>` in a header part, either WordArt
/// text or an image. Rendered page-centered, rotated, behind body content.
pub(crate) enum Watermark {
    Text(TextWatermark),
    Image(ImageWatermark),
}

/// Word's diagonal "DRAFT"/"CONFIDENTIAL" WordArt (`<v:shape type="#_x0000_t136">`
/// with a `<v:textpath>`). The glyphs are stretched to fill the WordArt box (the
/// t136 "plain text" behaviour).
pub(crate) struct TextWatermark {
    pub(crate) text: String,
    /// The font as the text path's style names it (VML §19.1.2.23), a list
    /// separated by semicolons; the paint asks the font cache for its face, as
    /// for any other text.
    /// Declared: only `font-family`, `font-weight` and `font-style` are read,
    /// not the `font` shorthand, and not kerning or letter spacing.
    pub(crate) font_family: String,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    /// The shape's fill colour, `#rrggbb` (Part 4 §19.1.2.5).
    ///
    /// Deviation, declared: a text path that names no fill colour is drawn
    /// silver, not the format's white, which on a white page would hide it;
    /// what Word draws there is not measured. The text is drawn in its
    /// colour even when the fill is off, and the shape's stroke is not drawn.
    pub(crate) color: String,
    /// The fill's opacity, 0 to 1.
    pub(crate) opacity: f64,
    /// Clockwise rotation in degrees (VML style `rotation`; 315 = the standard
    /// uphill diagonal).
    pub(crate) rotation_deg: f64,
    /// WordArt box the glyphs are scaled to fill, in px.
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
}

/// An image watermark (`<v:shape>` with `<v:imagedata r:id>`). `image_key` is the
/// part-unique `{part}::{relId}` into the decoded-bitmap map. `washout` reflects
/// the VML `gain`/`blacklevel` brightening Word applies — approximated by drawing
/// at reduced opacity.
pub(crate) struct ImageWatermark {
    pub(crate) image_key: String,
    pub(crate) rotation_deg: f64,
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
    pub(crate) washout: bool,
}

/// Resolve a watermark from a `<w:pict>`: its first VML `v:shape`, not
/// hidden, that holds a text path with text, or a picture among
/// `image_keys`, with the shape's index among the `w:pict`'s children. A
/// header's picture ids are part-unique already (`loader::rewrite_rel_ids`).
pub(crate) fn extract_watermark(
    pict: &ooxml_wml::types::CTPicture,
    image_keys: &HashSet<String>,
) -> Option<(usize, Watermark)> {
    let types = VmlShapeTypes::new(vml_elements(&pict.extra_children));
    let shapes = pict.extra_children.iter().enumerate().filter_map(|(at, child)| match &child.node {
        ooxml_xml::RawXmlNode::Element(elem) if xml_local_name(&elem.name) == "shape" => Some((at, elem)),
        _ => None,
    });
    for (at, elem) in shapes {
        let shape = VmlShape::read(elem, &types);
        if shape.style.hidden {
            continue;
        }
        let (width, height) = shape.style.size;
        let (width_px, height_px) = (width.unwrap_or(0.0).max(1.0), height.unwrap_or(0.0).max(1.0));
        let rotation_deg = shape.style.rotation_deg;
        match shape.kind {
            // ── Text WordArt ──────────────────────────────────────────────
            VmlKind::TextPath(textpath) => {
                let text = decode_xml_entities(raw_attr(textpath, "string").unwrap_or("").trim());
                if text.is_empty() {
                    continue;
                }
                // A path that names no font gets the one a run does. Declared:
                // not measured in Word.
                let mut font_family = DEFAULT_FONT_FAMILY.to_string();
                let (mut bold, mut italic) = (false, false);
                for part in decode_xml_entities(raw_attr(textpath, "style").unwrap_or("")).split(';') {
                    if let Some((k, v)) = part.split_once(':') {
                        let v = v.trim();
                        match k.trim() {
                            "font-family" => {
                                let names: Vec<&str> = v
                                    .split(',')
                                    .map(|name| name.trim().trim_matches(['"', '\'']).trim())
                                    .filter(|name| !name.is_empty())
                                    .collect();
                                if !names.is_empty() {
                                    font_family = names.join(";");
                                }
                            }
                            "font-weight" => {
                                bold = matches!(v, "bold" | "bolder") || v.parse::<u16>().is_ok_and(|w| w >= 500);
                            }
                            "font-style" => italic = matches!(v, "italic" | "oblique"),
                            _ => {}
                        }
                    }
                }
                return Some((at, Watermark::Text(TextWatermark {
                    text,
                    font_family,
                    bold,
                    italic,
                    color: if shape.fill.named { shape.fill.color } else { "#C0C0C0".to_string() },
                    opacity: shape.fill.opacity,
                    rotation_deg,
                    width_px,
                    height_px,
                })));
            }
            // ── Image ─────────────────────────────────────────────────────
            VmlKind::Picture(imagedata) => {
                let key = imagedata_rel_id(imagedata).filter(|key| image_keys.contains(*key));
                if let Some(image_key) = key.map(str::to_owned) {
                    // Washout = Word's brightened/low-contrast watermark fill.
                    let washout = raw_attr(imagedata, "gain").is_some() || raw_attr(imagedata, "blacklevel").is_some();
                    return Some((at, Watermark::Image(ImageWatermark {
                        image_key,
                        rotation_deg,
                        width_px,
                        height_px,
                        washout,
                    })));
                }
            }
            VmlKind::TextBox { .. } | VmlKind::Other => {}
        }
    }
    None
}

/// Take the first watermark out of a header slot's blocks: its shape
/// ([`extract_watermark`]) leaves the header's story, so the header draws it
/// no second time.
pub(crate) fn take_watermark(
    blocks: &mut [ooxml_wml::types::BlockContent],
    image_keys: &HashSet<String>,
) -> Option<Watermark> {
    // Every paragraph, through content controls: Word's watermark gallery
    // wraps the watermark's header paragraph in one.
    let mut taken = None;
    crate::wml::content_walk::for_each_content_mut(blocks, &mut |content| {
        let (None, ContentMut::Run(run)) = (&taken, content) else { return };
        for rc in &mut run.run_content {
            let RunContent::Pict(pict) = rc else { continue };
            if let Some((at, watermark)) = extract_watermark(pict, image_keys) {
                pict.extra_children.remove(at);
                taken = Some(watermark);
                return;
            }
        }
    });
    taken
}
