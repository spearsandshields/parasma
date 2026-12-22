//! VML traversal utilities (format-agnostic): descendant search, opacity and
//! shape-box CSS parsing. VML occurs in WML headers (watermarks, legacy text
//! boxes) AND in SpreadsheetML legacy comments, so these are engine-level.
//!
//! Spec grounding: VML is ECMA-376 Part 4 (Transitional), the VML annex. The
//! VML-specific fixed-point encodings parsed here follow that annex: `f`
//! opacity is 16.16 fixed-point (value / 65536) and `fd` rotation is in
//! 1/60000 of a degree.

use super::raw_xml::{decode_xml_entities, raw_attr, xml_local_name};
use super::units::css_length_to_px;

/// First descendant element (depth-first, self included) with the given local name.
pub(crate) fn vml_find_descendant<'a>(
    elem: &'a ooxml_xml::RawXmlElement,
    local: &str,
) -> Option<&'a ooxml_xml::RawXmlElement> {
    if xml_local_name(&elem.name) == local {
        return Some(elem);
    }
    for child in &elem.children {
        if let ooxml_xml::RawXmlNode::Element(ref e) = child {
            if let Some(found) = vml_find_descendant(e, local) {
                return Some(found);
            }
        }
    }
    None
}

/// VML opacity attribute → 0..=1. Word writes either a fraction (`".5"`) or a
/// 16.16 fixed-point value out of 65536 (`"32768f"`).
pub(crate) fn parse_vml_opacity(s: &str) -> f64 {
    let s = s.trim();
    if let Some(num) = s.strip_suffix('f') {
        return (num.trim().parse::<f64>().unwrap_or(65536.0) / 65536.0).clamp(0.0, 1.0);
    }
    s.parse::<f64>().unwrap_or(1.0).clamp(0.0, 1.0)
}

/// Parse a VML shape's CSS `style` → (width_px, height_px, rotation_deg).
pub(crate) fn vml_shape_box(shape: &ooxml_xml::RawXmlElement) -> (f64, f64, f64) {
    let (mut w, mut h, mut rot) = (0.0_f64, 0.0_f64, 0.0_f64);
    for part in decode_xml_entities(raw_attr(shape, "style").unwrap_or("")).split(';') {
        if let Some((k, v)) = part.split_once(':') {
            match k.trim() {
                "width" => w = css_length_to_px(v.trim()),
                "height" => h = css_length_to_px(v.trim()),
                "rotation" => rot = v.trim().trim_end_matches("fd").parse::<f64>().unwrap_or(0.0),
                _ => {}
            }
        }
    }
    (w, h, rot)
}

#[cfg(test)]
mod watermark_tests {
    use super::parse_vml_opacity;
    use crate::engine::color::vml_color_to_css;

    #[test]
    fn vml_color_hex_named_passthrough() {
        assert_eq!(vml_color_to_css("#C00000"), "#C00000");
        assert_eq!(vml_color_to_css("C0C0C0"), "#C0C0C0");
        assert_eq!(vml_color_to_css("silver"), "silver"); // CSS keyword
    }

    #[test]
    fn vml_opacity_fraction_and_fixed_point() {
        assert!((parse_vml_opacity(".5") - 0.5).abs() < 1e-9);
        assert!((parse_vml_opacity("32768f") - 0.5).abs() < 1e-3); // 16.16 fixed
        assert_eq!(parse_vml_opacity("1"), 1.0);
    }
}
