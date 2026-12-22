//! Watermarks — VML WordArt text (`v:textpath`) and image (`v:imagedata`)
//! shapes in a header, resolved per header slot at load time
//! (`SectionHdrFtr::watermarks`) and painted page-centered behind content by
//! `paint_wml_page_body` in `lib.rs`, on the pages that use that header.
//! Deliberately limited to WordArt text and image shapes; other VML is ignored.
//!
//! Ownership: this module is the only reader of these VML shapes in a
//! header; a header's DrawingML shapes are not its concern, nor its VML text
//! boxes, which `wml::vml` places. A VML positioning path for the shapes
//! `extract_watermark` claims must take watermarks over and delete this
//! paint, never both.
//!
//! Spec grounding: VML is ECMA-376 Part 4 (Transitional), the VML annex —
//! `v:shape` / `v:textpath` (WordArt path, the `t136` preset) / `v:imagedata`
//! (image fill) / `v:fill` washout, read through `engine::vml`. Part 4 is a
//! separate volume from the §17 WordprocessingML body extracts; a header's
//! watermark is a legacy VML shape anchored via `w:pict` (§17.3.3.9).

use std::collections::HashSet;

use crate::engine::fonts::DEFAULT_FONT_FAMILY;
use crate::engine::raw_xml::{decode_xml_entities, raw_attr, xml_local_name};
use crate::engine::vml::{VmlKind, VmlShape, VmlShapeTypes};
use crate::wml::vml::pict_elements;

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
/// namespaced `{part}::{relId}` into the decoded-bitmap map. `washout` reflects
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
/// hidden, that holds a text path with text, or a picture. A `v:imagedata
/// r:id` is read against `part`, the header part holding the shape, to its
/// namespaced decoded-bitmap key (`{part}::{relId}`) in `image_keys`.
pub(crate) fn extract_watermark(
    pict: &ooxml_wml::types::CTPicture,
    part: Option<&str>,
    image_keys: &HashSet<String>,
) -> Option<Watermark> {
    let types = VmlShapeTypes::new(pict_elements(pict));
    for elem in pict_elements(pict).filter(|elem| xml_local_name(&elem.name) == "shape") {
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
                return Some(Watermark::Text(TextWatermark {
                    text,
                    font_family,
                    bold,
                    italic,
                    color: if shape.fill.named { shape.fill.color } else { "#C0C0C0".to_string() },
                    opacity: shape.fill.opacity,
                    rotation_deg,
                    width_px,
                    height_px,
                }));
            }
            // ── Image ─────────────────────────────────────────────────────
            VmlKind::Picture(imagedata) => {
                // The id is local to the part holding the shape.
                let key = raw_attr(imagedata, "id")
                    .zip(part)
                    .map(|(rel_id, part)| crate::wml::loader::part_rel_id(part, rel_id))
                    .filter(|key| image_keys.contains(key));
                if let Some(image_key) = key {
                    // Washout = Word's brightened/low-contrast watermark fill.
                    let washout = raw_attr(imagedata, "gain").is_some() || raw_attr(imagedata, "blacklevel").is_some();
                    return Some(Watermark::Image(ImageWatermark {
                        image_key,
                        rotation_deg,
                        width_px,
                        height_px,
                        washout,
                    }));
                }
            }
            VmlKind::TextBox { .. } | VmlKind::Other => {}
        }
    }
    None
}

/// The first watermark in a header part's blocks (`part` resolves its image
/// ids, see `extract_watermark`).
pub(crate) fn find_watermark_in_blocks(
    blocks: &[ooxml_wml::types::BlockContent],
    part: Option<&str>,
    image_keys: &HashSet<String>,
) -> Option<Watermark> {
    // Every paragraph, through content controls: Word's watermark gallery
    // wraps the watermark's header paragraph in one.
    for p in crate::wml::content_walk::all_paragraphs(blocks) {
        for run in crate::wml::content_walk::paragraph_runs(p) {
            for rc in &run.run_content {
                if let ooxml_wml::types::RunContent::Pict(pict) = rc {
                    if let Some(wm) = extract_watermark(pict, part, image_keys) {
                        return Some(wm);
                    }
                }
            }
        }
    }
    None
}

