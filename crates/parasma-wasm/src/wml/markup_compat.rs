//! What Word's `mc:AlternateContent` elements say, resolved in a
//! WordprocessingML package before the parser reads it
//! ([`crate::engine::markup_compat`]).
//!
//! Word 2010 and later write each text box, shape, group and canvas twice, in
//! newer markup and in older. The parser keeps the whole element as an
//! unrecognised child that no reader looks into, and the content vanished: a
//! corpus probe found the text of 1 of 51 such text boxes on the page. This pass
//! goes over the package's XML parts, so every later reader (layout, image and font
//! collectors, headers, notes, text-box contents) sees ordinary markup.
//!
//! "Understood" means the engine draws that markup: [`UNDERSTOOD`] lists the
//! namespaces, and [`understood_in`] adds those understood in one part only.
//! A namespace is added when its content renders at least as well as the
//! fallback.

use crate::engine::markup_compat::resolve_part;
use crate::engine::opc::{part_key, OpcPackage};

/// Namespaces whose markup the engine draws, so a `Choice` that requires only
/// these is selected over its `Fallback`.
const UNDERSTOOD: &[&str] = &[
    // Word 2010 shapes and text boxes (`wps:wsp`), read by
    // `wml::drawing::extract_drawing_shape`.
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    // Word 2010 drawing groups (`wpg:wgp`) and drawing canvases (`wpc:wpc`),
    // read there too.
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
];

/// Word 2010's main namespace. In the numbering part its only `Choice` is a
/// custom number format (`numFmt val="custom"`, "001, 002, 003, ..."), which
/// `engine::counter` writes; elsewhere it guards markup the engine does not
/// draw, so it is understood in that part alone.
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

/// The namespaces understood in the part whose [`part_key`] is `key`.
fn understood_in(key: &str) -> Vec<&'static str> {
    let mut understood = UNDERSTOOD.to_vec();
    if key.starts_with("word/numbering") {
        understood.push(W14);
    }
    understood
}

/// Resolve every `AlternateContent` in the package's WordprocessingML parts.
/// Returns the bytes unchanged when no part holds one, or when the package or
/// a part cannot be read or rewritten (the parse then sees the original, as
/// before this pass existed).
pub(crate) fn resolve_package(bytes: Vec<u8>) -> Vec<u8> {
    let Some(mut package) = OpcPackage::open(&bytes) else { return bytes };
    let mut replacements: Vec<(String, Vec<u8>)> = Vec::new();
    for name in package.parts() {
        let key = part_key(&name);
        if !(key.starts_with("word/") && key.ends_with(".xml")) {
            continue;
        }
        let resolved = package.read_part(&name).and_then(|xml| resolve_part(&xml, &understood_in(&key)));
        replacements.extend(resolved.map(|resolved| (name, resolved)));
    }
    if replacements.is_empty() {
        return bytes;
    }
    crate::engine::repack::replace_parts(&bytes, &replacements).unwrap_or(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_2010_markup_is_understood_in_the_numbering_part_only() {
        assert!(["word/numbering.xml", "word/numbering2.xml"].iter().all(|part| understood_in(part).contains(&W14)));
        assert!(!understood_in("word/document.xml").contains(&W14));
    }
}
