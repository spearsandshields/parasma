//! Format-agnostic rendering core.
//!
//! Code shared across the WML/SML/PML renderers. The first core was a VERBATIM
//! relocation from `lib.rs`; later modules (`geom`, `pattern`, `border`,
//! `fragment`) arrived the same way — as pure moves or new shared code, never
//! behavior changes, enforced by the oracle snapshot tests (`oracle_tests.rs`)
//! whose geometry hashes must not drift on a pure move.

pub(crate) mod bidi;
pub(crate) mod border;
pub(crate) mod color;
/// Counter styles (decimal, roman, letters, CJK, Hebrew, …) shared by Word
/// lists and fields and PowerPoint auto-numbering.
///
/// LAYERING-EXCEPTION(counter): Word is its only format by name; slides count the numbers of their lists with it through `engine::text_body`.
pub(crate) mod counter;
/// Display-list recording backend: a `Painter` impl that
/// captures the primitive draw stream as a serializable `Vec<DrawCmd>` instead
/// of touching a canvas, so the render code can run in a Web Worker and the main
/// thread replays the list onto its real (GPU-backed) canvas. web_sys-free +
/// natively testable.
pub(crate) mod displaylist;
/// DrawingML effects (`a:effectLst`): the outer shadow a picture, a slide
/// shape or connector, or a Word shape casts, read by all three formats.
pub(crate) mod effect;
pub(crate) mod fonts;
/// Number-format interpreter (§18.8.30): spreadsheet cells and chart axis and
/// category labels.
pub(crate) mod numfmt;
/// The flavor-neutral extraction schema — `DocFragment` + its
/// satellite types + `SelRect`. Built by WML and PML selection, serialized by
/// `lib.rs`; moving it here deleted the crate's only cross-format lateral
/// import (pml::select ← wml::select).
pub(crate) mod fragment;
/// The outlines of DrawingML shapes, preset and custom (§20.1.9), as paths:
/// one reader for all three formats, so a picture cropped to a shape
/// (`geom::PictureShape`) clips to the same path a PowerPoint or a Word shape
/// fills.
pub(crate) mod geom;
pub(crate) mod images;
/// The links of texts, cells and objects as they go to the host.
pub(crate) mod link;
/// Shared OPC package layer: one archive open per byte image + a
/// parse-once `.rels` cache + the ONE rel-target resolver, replacing the 11
/// per-site fork `Package::open(bytes.to_vec())` spellings in sml/ and pml/.
/// Feature-gated exactly like its `dep:ooxml-opc` dependency (armed by `sml`
/// and `pml` only) so docx-only builds stay byte-identical.
#[cfg(any(feature = "sml", feature = "pml"))]
pub(crate) mod opc;
pub(crate) mod paint;
/// Rebuilding a package with some parts replaced, for the loaders that rewrite
/// one before it is parsed.
pub(crate) mod repack;
/// Line-dash + pattern-fill style helpers (`<a:ln>` dash + `pattFill`) — pure, web_sys-free,
/// natively testable (the painter rasterises the returned tile specs / dash
/// arrays).
///
/// LAYERING-EXCEPTION(pattern): no format calls it directly; its callers are engine modules (the shape model's dashes and pattern fills, the painter and the display list).
/// Word and PowerPoint shapes reach it through `engine::shape`, which counts
/// no root, and the `PatternTile`/`TilePrim` DATA types are named by the
/// always-compiled `Painter` trait (`set_pattern_fill`) and the display-list
/// encoder, so it stays here, unconditional.
pub(crate) mod pattern;
/// The markup of a drawing that the parser keeps raw: Word's groups and shapes
/// and all that a sheet draws.
pub(crate) mod raw_shape;
/// Markup the parser keeps raw, read by local name, with its entities and
/// character references decoded.
pub(crate) mod raw_xml;
/// A DrawingML shape's geometry, fill, outline, line ends and shadow, read
/// from its typed shape properties and style, and the paint that draws them
/// in its frame: Word's shapes, text boxes and pictures, PowerPoint's
/// shapes, pictures, connectors and table borders, and Excel's shapes and
/// pictures.
pub(crate) mod shape;
/// Text in Symbol, Wingdings and their like, as the Unicode characters that
/// those fonts draw: Word's, and that of drawings.
///
/// LAYERING-EXCEPTION(symbol_font): Word is its only format by name; slides and sheets show the signs in their drawings with it through `engine::text_body`.
pub(crate) mod symbol_font;
/// The text of a drawing: its paragraphs and runs. Slides and their tables,
/// and the shapes on sheets.
#[cfg(any(feature = "pml", feature = "sml"))]
pub(crate) mod text_body;
/// The lines of that text, what they cover and how they are painted.
#[cfg(any(feature = "pml", feature = "sml"))]
pub(crate) mod text_lines;
/// How a drawing turns on its frame (`a:xfrm`): pictures, shapes and their
/// text, connectors, graphic frames and text boxes in all three formats.
pub(crate) mod transform;
/// Markup read as the parser crates' generated types, all of it through the one
/// reader type those crates use themselves.
pub(crate) mod typed_xml;
pub(crate) mod units;
/// VML (ECMA-376 Part 4 §19.1), the drawing markup of Word's legacy shapes,
/// pictures and watermarks and of Excel's notes and form controls.
pub(crate) mod vml;

/// Goldens that exist on disk but are NOT tracked by git — the failure a
/// count-only floor cannot see.
///
/// A missing golden is auto-recorded by `assert_*_golden` (correct: that is what
/// makes adding a fixture frictionless). So by the time any floor test runs, its
/// sibling tests have already re-created every file, and "N files on disk" is
/// satisfied on a machine where the goldens were never committed. The pin then
/// re-records itself forever and is vacuously green — the exact hazard both
/// floor tests were written to prevent, and which neither implemented.
///
/// Returns `None` outside a git checkout (a vendored crate, a release tarball),
/// where the question is unanswerable and skipping is correct.
#[cfg(test)]
pub(crate) fn untracked_goldens(suffix: &str) -> Option<Vec<String>> {
    let dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/oracle-snapshots"));
    // NOT `--error-unmatch`: it makes git FAIL when nothing matches, which is
    // exactly the worst case (zero goldens tracked) — the check would then
    // return None and silently pass. Ask "is this a repo?" separately from
    // "what is tracked?", so an empty answer stays an answer.
    let is_repo = std::process::Command::new("git")
        .arg("-C").arg(dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .ok()
        .is_some_and(|o| o.status.success());
    if !is_repo {
        return None; // vendored crate / release tarball — unanswerable
    }
    let out = std::process::Command::new("git")
        .arg("-C").arg(dir)
        .args(["ls-files", "--"])
        .arg(".")
        .output()
        .ok()?;
    let tracked: std::collections::HashSet<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.rsplit('/').next().unwrap_or(l).to_string())
        .collect();
    let mut missing = Vec::new();
    for e in std::fs::read_dir(dir).ok()? {
        let n = e.ok()?.file_name().to_string_lossy().into_owned();
        if n.ends_with(suffix) && !tracked.contains(&n) {
            missing.push(n);
        }
    }
    missing.sort();
    Some(missing)
}
