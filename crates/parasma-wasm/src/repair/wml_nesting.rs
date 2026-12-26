//! Table-nesting depth cap (stack-overflow guard).
//!
//! The fork's generated parsers are recursive-descent: a `<w:tbl>` nested N
//! deep recurses N frames. A torture file (corpus: POI deep-table-cell.docx,
//! 5000 levels) overflows the stack — natively an abort, in the browser a
//! fatal wasm trap that KILLS THE VIEWER INSTANCE. Layout recursion has the
//! same shape one stage later.
//!
//! A stack overflow is an UNCATCHABLE abort, not an `Err`, so this cannot wait for
//! the parse to fail. Before it, where the package check found
//! elements nested deep enough for it ([`checked_docx`]), scan the document part
//! for `<w:tbl>` nesting depth; beyond [`MAX_TBL_DEPTH`] the offending
//! subtree is replaced with a marker paragraph. Legitimate documents nest
//! single digits deep — 32 is far past any real file while keeping parser AND
//! layout recursion trivially inside the wasm stack (~1 MB dies around ~600
//! levels). Files at or under the cap are returned BYTE-IDENTICAL, and all but
//! the deepest of them are not read again for it.
//!
//! Word opens such files (slowly); no real document needs 5000
//! levels — the graceful degrade (everything above the cap intact, a visible
//! `[nested table truncated]` marker at the cap) is the honest rendering.

use crate::engine::opc::OpcPackage;
use crate::package_limits::{check, Holds, PackageLimit};

/// Maximum permitted `<w:tbl>` nesting depth. Beyond this, subtrees truncate.
pub(crate) const MAX_TBL_DEPTH: usize = 32;

/// The most bytes of the document that are read for this.
const MOST_BYTES: u64 = 256 << 20;

/// The block-level marker that replaces a truncated subtree — a `<w:tc>`
/// requires at least one block element, and a paragraph satisfies every
/// context a table may appear in.
const MARKER: &str = "<w:p><w:r><w:t>[nested table truncated]</w:t></w:r></w:p>";

/// The package of a document, checked against the limits
/// ([`package_limits`](crate::package_limits)), and with the tables cut that nest
/// too deep. One whose elements still nest too deep for the limits is refused.
pub(crate) fn checked_docx(bytes: Vec<u8>) -> Result<Vec<u8>, PackageLimit> {
    match check(&bytes, Holds::Text) {
        // A table in a cell is three elements deeper: the table, its row, its cell.
        Ok(deepest) if deepest <= 3 * MAX_TBL_DEPTH => Ok(bytes),
        Ok(_) | Err(PackageLimit::Depth { .. }) => {
            let bytes = cap_package_nesting(bytes);
            check(&bytes, Holds::Text).map(|_| bytes)
        }
        Err(refused) => Err(refused),
    }
}

/// Cap the package's table nesting: returns the original bytes when within
/// the cap (or on any structural problem — the parse then proceeds and
/// surfaces its own error), or a rebuilt package with `word/document.xml`
/// truncated at [`MAX_TBL_DEPTH`].
fn cap_package_nesting(bytes: Vec<u8>) -> Vec<u8> {
    // The check stopped at what nests too deep, so the size of the part is not known yet.
    let main_part = |mut package: OpcPackage| {
        // The relationship of a Strict document has another type.
        let path = package.office_document().unwrap_or_else(|| "word/document.xml".to_string());
        Some((package.read_part_within(&path, MOST_BYTES)?, path))
    };
    let Some((doc_xml, doc_path)) = OpcPackage::open(&bytes).and_then(main_part) else {
        return bytes;
    };
    let Ok(text) = std::str::from_utf8(&doc_xml) else {
        return bytes;
    };
    // Cheap gate on the REAL max depth (one linear event scan, no string
    // building) — a report with hundreds of FLAT tables never proceeds past
    // this line; only genuinely deep nesting pays the rewrite.
    if max_tbl_depth(&tbl_events(text)) <= MAX_TBL_DEPTH {
        return bytes;
    }
    let capped = cap_table_nesting(text);
    if capped.as_bytes() == doc_xml.as_slice() {
        return bytes;
    }
    match crate::engine::repack::replace_parts(
        &bytes,
        &[(doc_path, capped.into_bytes())],
    ) {
        Some(rebuilt) => rebuilt,
        None => bytes,
    }
}

/// One `(byte_pos, is_open)` event per `<w:tbl>`/`</w:tbl>` tag, in document
/// order. Built in two LINEAR passes + one sort — the previous paired-`find`
/// loops re-scanned to the (distant) first close on EVERY open, which is
/// quadratic on the pathological all-opens-then-all-closes shape (7s on the
/// 5000-level corpus file; ~50ms with the event walk).
fn tbl_events(s: &str) -> Vec<(usize, bool)> {
    let mut ev: Vec<(usize, bool)> = Vec::new();
    let mut i = 0;
    while let Some(p) = s[i..].find("<w:tbl>") {
        let at = i + p;
        ev.push((at, true));
        i = at + "<w:tbl>".len();
    }
    i = 0;
    while let Some(p) = s[i..].find("</w:tbl>") {
        let at = i + p;
        ev.push((at, false));
        i = at + "</w:tbl>".len();
    }
    ev.sort_unstable_by_key(|e| e.0);
    ev
}

/// Maximum nesting depth over an event list (saturating on stray closes).
fn max_tbl_depth(events: &[(usize, bool)]) -> usize {
    let mut depth = 0usize;
    let mut max = 0usize;
    for &(_, is_open) in events {
        if is_open {
            depth += 1;
            max = max.max(depth);
        } else {
            depth = depth.saturating_sub(1);
        }
    }
    max
}

/// Truncate every `<w:tbl>` subtree that OPENS at depth > [`MAX_TBL_DEPTH`],
/// replacing it with [`MARKER`]. Content outside truncated subtrees is
/// byte-preserved; a document within the cap round-trips unchanged. UNBALANCED
/// markup returns the input untouched (the parser then surfaces its own
/// error). Single O(n) event walk — see [`tbl_events`].
pub(crate) fn cap_table_nesting(s: &str) -> String {
    let events = tbl_events(s);
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0usize; // copied-up-to byte position
    let mut depth = 0usize;
    let mut skipping = 0usize; // >0 → inside a truncated subtree (open count)
    for &(pos, is_open) in &events {
        if skipping > 0 {
            if is_open {
                skipping += 1;
            } else {
                skipping -= 1;
                if skipping == 0 {
                    // Resume copying just past the matching close.
                    cursor = pos + "</w:tbl>".len();
                }
            }
            continue;
        }
        if is_open {
            if depth >= MAX_TBL_DEPTH {
                out.push_str(&s[cursor..pos]);
                out.push_str(MARKER);
                skipping = 1;
            } else {
                depth += 1;
            }
        } else {
            depth = depth.saturating_sub(1);
        }
    }
    if skipping > 0 {
        // A truncated subtree never closed — unbalanced markup. Hand the
        // ORIGINAL to the parser rather than shipping a half-rewrite.
        return s.to_string();
    }
    out.push_str(&s[cursor..]);
    out
}
