//! ISO Strict OOXML as Transitional: its namespaces are translated.
//!
//! ECMA-376 defines TWO conformance classes with identical structure but
//! different namespace URI stems: Transitional (what Office writes unless it is
//! asked for the other, `http://schemas.openxmlformats.org/{family}/2006/…`) and
//! Strict (`http://purl.oclc.org/ooxml/{family}/…`). The parser fork matches
//! literal prefixed names plus TRANSITIONAL relationship-type URIs, so a Strict
//! file fails at the very first step: the root rels'
//! officeDocument relationship type never matches.
//!
//! Strict files are fully legal. Parsing by namespace in the fork would be an
//! aggressive, cross-cutting change of it, so this translates on import: every
//! `.xml`/`.rels` part's Strict URI stems become their Transitional equivalents.
//! The ECMA mapping is mechanical:
//!
//!   `http://purl.oclc.org/ooxml/{family}/{rest}`
//!     → `http://schemas.openxmlformats.org/{family}/2006/{rest}`
//!
//! Corpus proof: all four public Strict documents (SmartArt and locked-canvas
//! content included) and all seven Strict workbooks parse and render after this
//! transform; element/attribute names are identical across the classes, and the
//! generated parsers match by prefix, not resolved URI. The one difference that
//! counts here is in a workbook's cells: Strict writes a date as ISO 8601 text
//! (§18.18.11 `d`), which `sml::model` reads in both classes.
//!
//! Only a package whose root relationships are by a Strict URI is rewritten: none of
//! those opens without it. If the fork learns the Strict namespaces, both those of the
//! relationship types and those of the parts, this can go.

use crate::engine::opc::{part_key, OpcPackage};

/// What each Strict URI begins with.
const STRICT: &str = "http://purl.oclc.org/ooxml/";

/// The one mechanical URI mapping. Applied to textual parts only.
fn downgrade_strict_uris(text: &str) -> String {
    const TRANSITIONAL: &str = "http://schemas.openxmlformats.org/";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(p) = rest.find(STRICT) {
        out.push_str(&rest[..p]);
        let tail = &rest[p + STRICT.len()..];
        // {family}/  → {family}/2006/
        if let Some(slash) = tail.find('/') {
            let family = &tail[..slash];
            out.push_str(TRANSITIONAL);
            out.push_str(family);
            out.push_str("/2006/");
            rest = &tail[slash + 1..];
        } else {
            // A bare stem with no family segment — leave untouched.
            out.push_str(STRICT);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// Whether the package says that it is a Strict one: a relationship of its root is by
/// a Strict URI.
fn looks_strict(package: &mut OpcPackage) -> bool {
    package.rels("").iter().any(|rel| rel.relationship_type.starts_with(STRICT))
}

/// How many bytes the parts may have together.
const MOST_BYTES: u64 = 256 << 20;

/// How many bytes a part counts for at least: a great number of small ones takes its
/// time too.
const LEAST_BYTES: u64 = 16 << 10;

/// Rewrite every textual part's Strict URIs to Transitional, rebuilding the
/// package. `None` if it is not Strict, on any structural failure, and when its parts
/// have more than [`MOST_BYTES`] together, as all are held at once and one can be named
/// again and again.
pub(crate) fn downgrade_strict_package(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut package = OpcPackage::open(bytes)?;
    if !looks_strict(&mut package) {
        return None;
    }
    let mut replacements: Vec<(String, Vec<u8>)> = Vec::new();
    let mut left = MOST_BYTES;
    for name in package.parts() {
        let key = part_key(&name);
        if !(key.ends_with(".xml") || key.ends_with(".rels")) {
            continue;
        }
        let data = package.read_part_within(&name, left)?;
        left = left.checked_sub(LEAST_BYTES.max(data.len() as u64))?;
        let Ok(text) = String::from_utf8(data) else {
            continue; // non-UTF8 "xml" — leave untouched
        };
        if text.contains(STRICT) {
            replacements.push((name, downgrade_strict_uris(&text).into_bytes()));
        }
    }
    crate::engine::repack::replace_parts(bytes, &replacements)
}

#[cfg(test)]
mod tests {
    use super::downgrade_strict_uris;

    #[test]
    fn maps_each_family_with_2006_inserted() {
        assert_eq!(
            downgrade_strict_uris("http://purl.oclc.org/ooxml/wordprocessingml/main"),
            "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        );
        assert_eq!(
            downgrade_strict_uris(
                "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument"
            ),
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
        );
        assert_eq!(
            downgrade_strict_uris("http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing"),
            "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
        );
    }

    #[test]
    fn transitional_and_foreign_uris_untouched() {
        let s = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml"/>"#;
        assert_eq!(downgrade_strict_uris(s), s);
    }

    #[test]
    fn idempotent() {
        let strict = r#"<Relationship Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument"/>"#;
        let once = downgrade_strict_uris(strict);
        assert_eq!(downgrade_strict_uris(&once), once);
    }
}
