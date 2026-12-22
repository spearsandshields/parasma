//! Watermarks — VML WordArt text (`v:textpath`) and image (`v:imagedata`)
//! shapes in a header, resolved per header slot at load time
//! (`SectionHdrFtr::watermarks`) and painted page-centered behind content by
//! `paint_wml_page_body` in `lib.rs`, on the pages that use that header.
//! Deliberately limited to WordArt text and image shapes; other VML is ignored.
//!
//! Ownership: this module is the only reader of these VML shapes in a
//! header; a header's DrawingML shapes are not its concern. A future VML
//! positioning path must skip the shapes `extract_watermark` claims, or take
//! watermarks over and delete this paint, never both.
//!
//! Spec grounding: VML is ECMA-376 Part 4 (Transitional), the VML annex —
//! `v:shape` / `v:textpath` (WordArt path, the `t136` preset) / `v:imagedata`
//! (image fill) / `v:fill` washout. Part 4 is a separate volume from the §17
//! WordprocessingML body extracts; a header's watermark is a legacy VML shape
//! anchored via `w:pict` (§17.3.3.9).

use std::collections::HashSet;

use crate::engine::color::vml_color_to_css;
use crate::engine::fonts::DEFAULT_FONT_FAMILY;
use crate::engine::raw_xml::{decode_xml_entities, raw_attr, xml_local_name};
use crate::engine::vml::{parse_vml_opacity, vml_find_descendant, vml_shape_box};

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
    /// Resolved CSS colour (hex or VML named colour → hex), default Word silver.
    pub(crate) color: String,
    /// Fill opacity 0..=1 (from `<v:fill opacity>`; default 1 — silver is faint).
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

/// Resolve a watermark from a `<w:pict>` — a WordArt textpath, else an image.
/// A `<v:imagedata r:id>` is read against `part`, the header part holding the
/// shape, to its namespaced decoded-bitmap key (`{part}::{relId}`) in
/// `image_keys`.
pub(crate) fn extract_watermark(
    pict: &ooxml_wml::types::CTPicture,
    part: Option<&str>,
    image_keys: &HashSet<String>,
) -> Option<Watermark> {
    for child in &pict.extra_children {
        let ooxml_xml::RawXmlNode::Element(ref shape) = child.node else { continue };
        if xml_local_name(&shape.name) != "shape" {
            continue;
        }
        let (width_px, height_px, rotation_deg) = vml_shape_box(shape);

        // ── Text WordArt ──────────────────────────────────────────────────
        if let Some(textpath) = vml_find_descendant(shape, "textpath") {
            let text = decode_xml_entities(raw_attr(textpath, "string").unwrap_or("").trim());
            if !text.is_empty() {
                let color = raw_attr(shape, "fillcolor")
                    .map(vml_color_to_css)
                    .unwrap_or_else(|| "#C0C0C0".to_string());
                let opacity = vml_find_descendant(shape, "fill")
                    .and_then(|f| raw_attr(f, "opacity"))
                    .map(parse_vml_opacity)
                    .unwrap_or(1.0);
                // A path that names no font gets the one a run does. Declared:
                // not measured in Word.
                let mut font_family = DEFAULT_FONT_FAMILY.to_string();
                let (mut bold, mut italic) = (false, false);
                for part in decode_xml_entities(raw_attr(textpath, "style").unwrap_or("")).split(';')
                {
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
                    color,
                    opacity,
                    rotation_deg,
                    width_px: width_px.max(1.0),
                    height_px: height_px.max(1.0),
                }));
            }
        }

        // ── Image ─────────────────────────────────────────────────────────
        if let Some(imagedata) = vml_find_descendant(shape, "imagedata") {
            if let Some(rel_id) = raw_attr(imagedata, "id") {
                // The id is local to the part holding the shape.
                if let Some(key) = part
                    .map(|p| crate::wml::loader::part_rel_id(p, rel_id))
                    .filter(|k| image_keys.contains(k))
                {
                    // Washout = Word's brightened/low-contrast watermark fill.
                    let washout = raw_attr(imagedata, "gain").is_some()
                        || raw_attr(imagedata, "blacklevel").is_some();
                    return Some(Watermark::Image(ImageWatermark {
                        image_key: key,
                        rotation_deg,
                        width_px: width_px.max(1.0),
                        height_px: height_px.max(1.0),
                        washout,
                    }));
                }
            }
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

