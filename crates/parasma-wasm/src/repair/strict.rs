//! RULE 6 — ISO Strict OOXML → Transitional namespace downgrade (translation
//! shim).
//!
//! ECMA-376 defines TWO conformance classes with identical structure but
//! different namespace URI stems: Transitional (what Office writes unless it is
//! asked for the other, `http://schemas.openxmlformats.org/{family}/2006/…`) and
//! Strict (`http://purl.oclc.org/ooxml/{family}/…`). The parser fork matches
//! literal prefixed names plus TRANSITIONAL relationship-type URIs, so a Strict
//! document or workbook fails at the very first step: the root rels'
//! officeDocument relationship type never matches.
//!
//! Unlike RULE 5 (malformed input), Strict files are FULLY LEGAL — the root
//! fix would be namespace-aware parsing in the fork, which is deliberately
//! deferred (an aggressive, cross-cutting parser change). Until then this rule
//! translates on import: rewrite every
//! `.xml`/`.rels` part's Strict URI stems to their Transitional equivalents —
//! the ECMA mapping is mechanical:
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
//! Dispatch is by the root rels, which must carry a Strict URI: no such package opens
//! without the rewrite, and valid transitional files are never rewritten. A document
//! must have failed to open first (the repair never-mask rule), and one whose
//! downgraded form still fails re-enters the RULE-2/5 pipeline (a Strict writer can
//! also emit the malformed shapes those rules fix). The re-entry terminates because
//! [`downgrade_strict_package`] reports a rewrite only when some part changed.
//!
//! RETIREMENT CONDITION: if the fork gains native Strict-namespace support
//! (both rel types and body namespaces), this rule can be deleted — pin
//! coverage lives in the repair test battery's strict-package tests.

use std::io::Cursor;

use super::zip_read::MOST_BYTES;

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

/// `true` when the package plausibly IS a Strict package: its root rels carry a
/// Strict URI. Cheap single-entry read; `false` on any structural problem.
pub(super) fn looks_strict(archive: &mut Archive) -> bool {
    let rels = read_part(archive, "_rels/.rels").and_then(|rels| String::from_utf8(rels).ok());
    rels.is_some_and(|rels| rels.contains(STRICT))
}

pub(super) type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn read_part(archive: &mut Archive, name: &str) -> Option<Vec<u8>> {
    let mut entry = archive.by_name(name).ok()?;
    let declared = entry.size();
    super::zip_read::read_entry_bytes(&mut entry, declared)
}

/// How many bytes a part counts for at least: a great number of small ones takes its
/// time too.
const LEAST_BYTES: u64 = 16 << 10;

/// Rewrite every textual part's Strict URIs to Transitional, rebuilding the
/// package. `None` if it is not Strict, on any structural failure, when no part
/// changed, and when its parts have more than [`MOST_BYTES`] together, as all are held
/// at once and one can be named again and again (caller keeps the original error in
/// each case).
pub(crate) fn downgrade_strict_package(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut archive = Archive::new(Cursor::new(bytes)).ok()?;
    if !looks_strict(&mut archive) {
        return None;
    }
    let names: Vec<String> = archive.file_names().filter_map(|n| n.ok().map(String::from)).collect();
    let mut replacements: Vec<(String, Vec<u8>)> = Vec::new();
    let mut left = MOST_BYTES;
    for name in names {
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let data = read_part(&mut archive, &name)?;
        left = left.checked_sub(LEAST_BYTES.max(data.len() as u64))?;
        let Ok(text) = String::from_utf8(data) else {
            continue; // non-UTF8 "xml" — leave untouched
        };
        if text.contains(STRICT) {
            // Only a part the rewrite actually CHANGED counts. A Strict-looking
            // URI with no family segment is left as-is by `downgrade_strict_uris`;
            // counting it would hand the caller a package that still looks
            // Strict, and the caller would downgrade it again without end.
            let downgraded = downgrade_strict_uris(&text);
            if downgraded != text {
                replacements.push((name, downgraded.into_bytes()));
            }
        }
    }
    if replacements.is_empty() {
        return None; // nothing was rewritten — keep the original error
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
