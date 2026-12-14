//! Native layout-regression harness.
//!
//! Drives the FULL pagination pipeline natively — `Viewer::new` → `load_font`
//! (sha-pinned fonts from `test-fonts/`, fetched by
//! `scripts/fetch-test-fonts.sh`) → `load_docx` → `run_layout_native` — over
//! synthetic oracle documents built in-test (no binary fixtures in git; the
//! doc bytes are reproducible from this source).
//!
//! Five assertions per oracle, deliberately split across THREE ORTHOGONAL
//! streams so that none can mask another:
//!  1. **Page count** — coarse pagination guard.
//!  2. **LINE stream** (`geometry_dump` → FNV-1a) — every line's
//!     baseline/extents/height and every segment's x/item-count, rounded to
//!     0.01px. Catches single-line sub-pixel drift (the `luctus` class of bug)
//!     that page counts miss. Answers "where does everything SIT".
//!  3. **Collateral counters** (`LayoutStats`) — the only guard that can catch a
//!     re-lay which CONVERGES to identical output. No dump, however strong, can
//!     express this, so it is asserted on every pin.
//!  4. **ITEM stream** (`content_dumps().0` → `{name}.items.txt`) — text, item
//!     order, the full `RunStyle`, `char_start`/`char_len`, links, bookmarks,
//!     comment ids, bidi parity and every payload. COORDINATE-FREE by
//!     construction. Answers "what IS everything".
//!  5. **GLYPH stream** (`content_dumps().1` → `{name}.glyphs.txt`) — per
//!     shaped run, the interned per-glyph gid / advance / positioning offset /
//!     cluster vector. (4) pins a run's glyph COUNT and TOTAL advance; this pins
//!     the distribution INSIDE it. Answers "which glyphs, where in the run".
//!
//! (2), (4) and (5) are pinned separately rather than merged into one wider
//! hash. That is what let (4), and later (5), be added with NO re-baseline of
//! what came before — every historical `geometry_dump` constant keeps its value
//! and goes on asserting, on every run, that nothing moved. It also makes a
//! failure self-diagnosing: LINE red with ITEM green means a pure repositioning;
//! ITEM red with LINE green means the content changed where it stood; GLYPH red
//! with both green means a run was redistributed, not moved or resized.
//!
//! On mismatch: `ORACLE_DUMP=1` prints the LINE dump for diffing. Re-baseline
//! ONLY after confirming the change is intentional — and note that the ITEM and
//! GLYPH streams have no paste-a-constant path at all. Re-recording is
//! per-fixture and by name (`ORACLE_BLESS=oracle-flow`, which covers BOTH of
//! that fixture's goldens); the resulting `git diff` is the review artifact. See
//! `assert_golden` for why that asymmetry exists.

use super::wml::page::{GlyphStream, PageElement, PageLayout, PagedLine, PagedTableCell, PagedTableRow, PositionedTextBox};
use super::{LayoutStats, Viewer};
use std::io::Write;

// ─── docx builder ────────────────────────────────────────────────────────────

/// Zip the given parts into a .docx byte vector (stored, deterministic).
/// Generic over the part payload (String for XML parts, Vec<u8> for binary
/// media) — produced bytes are identical either way, so the oracle hashes are
/// unaffected.
///
/// `pub(crate)` for `perf_tests.rs`, which builds its synthetic timing document
/// the same way — a second copy of the zip plumbing would be one rule spelled
/// twice.
pub(crate) fn build_docx<P: AsRef<[u8]>>(parts: &[(&str, P)]) -> Vec<u8> {
    let mut zw = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (name, content) in parts {
        zw.start_file(*name, opts).expect("zip start_file");
        zw.write_all(content.as_ref()).expect("zip write");
    }
    zw.finish().expect("zip finish").into_inner()
}

const W_NS: &str =
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const R_NS: &str =
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

fn p(ppr: &str, runs: &str) -> String {
    let ppr = if ppr.is_empty() { String::new() } else { format!("<w:pPr>{ppr}</w:pPr>") };
    format!("<w:p>{ppr}{runs}</w:p>")
}

fn r(rpr: &str, text: &str) -> String {
    let rpr = if rpr.is_empty() { String::new() } else { format!("<w:rPr>{rpr}</w:rPr>") };
    format!(r#"<w:r>{rpr}<w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

/// Deterministic self-authored filler — cycles five sentence shapes so
/// paragraph lengths (and thus line counts) vary predictably.
fn filler(i: usize, sentences: usize) -> String {
    const S: [&str; 5] = [
        "The layout engine measures every glyph before a single page exists. ",
        "Paragraphs flow across the column and break where the measurements say they must, never a pixel early. ",
        "A table that straddles a page boundary keeps its rows whole while the remainder carries to the next page. ",
        "Numbered items advance their counters even when interrupted by plain text between the runs of a list. ",
        "Headers and footers occupy their reserved bands and the body never intrudes into either of them. ",
    ];
    (0..sentences).map(|k| S[(i + k) % S.len()]).collect()
}

// ─── deterministic PNG generator ─────────────────────────────────────────────
// A structurally valid RGB PNG (8-bit, color type 2) so the oracle-objects doc
// also opens visually in a viewer. Layout only needs the drawing's
// declared <wp:extent>, but a real PNG keeps manual checks honest. No deps:
// IHDR + a single IDAT carrying one zlib stream of stored (uncompressed)
// deflate blocks, ending with adler32; every chunk CRC-32'd; IEND.

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    crc ^ 0xffff_ffff
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in bytes {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc_input);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// Build a `w`×`h` RGB PNG whose pixels are a deterministic gradient.
fn make_png(w: u32, h: u32) -> Vec<u8> {
    // Raw scanlines: each row prefixed with filter byte 0 (None), then RGB.
    let mut raw = Vec::with_capacity((h * (1 + w * 3)) as usize);
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            raw.push((x % 256) as u8);
            raw.push((y % 256) as u8);
            raw.push(((x + y) % 256) as u8);
        }
    }
    // zlib wrapper: CMF=0x78, FLG=0x01, then stored deflate blocks, then adler32.
    let mut zlib = vec![0x78u8, 0x01];
    let chunks = raw.chunks(0xffff);
    let n = chunks.len();
    for (i, block) in raw.chunks(0xffff).enumerate() {
        let bfinal = if i + 1 == n { 1u8 } else { 0u8 };
        zlib.push(bfinal); // BTYPE=00 (stored) in the low bits, BFINAL on/off
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth 8, color type 2 (RGB)
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(&mut png, b"IDAT", &zlib);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

// ─── oracle document: "flow" ────────────────────────────────────────────────
// Multi-page body of plain/justified/indented/spaced paragraphs, a numbered
// and a bulleted list, a 36-row table straddling pages, an explicit page
// break, and a header + footer with a live PAGE field. All text Arimo 11pt
// via docDefaults so the harness needs exactly one font family.

fn oracle_flow_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr>
      <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
      <w:sz w:val="22"/><w:szCs w:val="22"/>
    </w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="32"/></w:rPr>
  </w:style>
</w:styles>"#
    );

    let numbering = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering {W_NS}>
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/><w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/>
      <w:lvlText w:val="&#8226;"/><w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
</w:numbering>"#
    );

    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr {W_NS}><w:p>
  <w:pPr><w:jc w:val="right"/></w:pPr>
  <w:r><w:rPr><w:sz w:val="18"/><w:color w:val="666666"/></w:rPr>
    <w:t>Parasma Layout Oracle</w:t></w:r>
</w:p></w:hdr>"#
    );

    let footer = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr {W_NS}><w:p>
  <w:pPr><w:jc w:val="center"/></w:pPr>
  <w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">Page </w:t></w:r>
  <w:r><w:fldChar w:fldCharType="begin"/></w:r>
  <w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>
  <w:r><w:fldChar w:fldCharType="separate"/></w:r>
  <w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t>1</w:t></w:r>
  <w:r><w:fldChar w:fldCharType="end"/></w:r>
</w:p></w:ftr>"#
    );

    let mut body = String::new();
    body.push_str(&p(
        r#"<w:pStyle w:val="Heading1"/><w:jc w:val="center"/>"#,
        &r("", "Layout Oracle One: Flowing Text"),
    ));
    for i in 0..10 {
        body.push_str(&p("", &r("", &filler(i, 3))));
    }
    for i in 0..3 {
        body.push_str(&p(r#"<w:jc w:val="both"/>"#, &r("", &filler(i + 1, 4))));
    }
    for i in 0..3 {
        body.push_str(&p(
            r#"<w:ind w:left="720"/><w:spacing w:line="360" w:lineRule="auto"/>"#,
            &r(r#"<w:i/>"#, &filler(i + 2, 3)),
        ));
    }
    for i in 0..8 {
        body.push_str(&p(
            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
            &r("", &filler(i, 1)),
        ));
    }
    for i in 0..5 {
        body.push_str(&p(
            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr>"#,
            &r("", &filler(i + 3, 1)),
        ));
    }
    // 36-row × 3-col bordered table — straddles at least one page boundary.
    body.push_str(r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/><w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders></w:tblPr><w:tblGrid><w:gridCol w:w="3120"/><w:gridCol w:w="3120"/><w:gridCol w:w="3120"/></w:tblGrid>"#);
    for row in 0..36 {
        body.push_str("<w:tr>");
        for col in 0..3 {
            body.push_str(&format!(
                r#"<w:tc><w:tcPr><w:tcW w:w="3120" w:type="dxa"/></w:tcPr>{}</w:tc>"#,
                p("", &r("", &format!("Row {row} cell {col}: metric {}", row * 3 + col)))
            ));
        }
        body.push_str("</w:tr>");
    }
    body.push_str("</w:tbl>");
    // Explicit page break, then a second flow section.
    body.push_str(&p(
        r#"<w:pStyle w:val="Heading1"/><w:pageBreakBefore/>"#,
        &r("", "Part Two: After the Break"),
    ));
    for i in 0..10 {
        body.push_str(&p("", &r("", &filler(i + 4, 3))));
    }
    body.push_str(
        r#"<w:sectPr>
      <w:headerReference w:type="default" r:id="rId2"/>
      <w:footerReference w:type="default" r:id="rId3"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
        ("word/numbering.xml", numbering),
        ("word/header1.xml", header),
        ("word/footer1.xml", footer),
    ])
}

// ─── oracle document: "objects" ──────────────────────────────────────────────
// Guards the paths oracle-flow does NOT touch: a wp:anchor'd floating image with
// wrapSquare text wrap, a continuous section break into a 2-column section that
// fills both columns with a separator line, a return to a 1-column section, and
// footnote references resolved from footnotes.xml. Targets 3-5 pages.

fn oracle_objects_docx() -> Vec<u8> {
    // Image extent: 2in × 2in = 1828800 EMU (914400 EMU/in).
    const IMG_EMU: i64 = 1_828_800;

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr>
      <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
      <w:sz w:val="22"/><w:szCs w:val="22"/>
    </w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="32"/></w:rPr>
  </w:style>
</w:styles>"#
    );

    // footnotes.xml — separator/continuation sentinels + three real notes.
    let footnotes = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:footnotes {W_NS} {R_NS}>
  <w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>
  <w:footnote w:id="1"><w:p><w:r><w:t xml:space="preserve">First note: glyph metrics are measured before pagination begins.</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2"><w:p><w:r><w:t xml:space="preserve">Second note: the column separator is drawn at the gutter midpoint.</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="3"><w:p><w:r><w:t xml:space="preserve">Third note: a floating image excludes a rectangle the text flows around.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#
    );

    // The floating image anchor (wrapSquare, fixed posOffset, ~2x2in).
    // posOffset 0 horizontally (column-relative) / 0 vertically (paragraph).
    let anchor = format!(
        r#"<w:r><w:drawing><wp:anchor distT="114300" distB="114300" distL="114300" distR="114300" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="0">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{IMG_EMU}" cy="{IMG_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="FloatImg"/>
  <wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr>
  <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
    <pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="FloatImg"/><pic:cNvPicPr/></pic:nvPicPr>
    <pic:blipFill><a:blip r:embed="rId10"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>
    <pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{IMG_EMU}" cy="{IMG_EMU}"/></a:xfrm>
    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    // sectPr for the 2-column middle section (continuous start, balanced cols
    // with a visible separator). Carried in the LAST paragraph of section one
    // via <w:pPr><w:sectPr>…; that paragraph's sectPr defines the section that
    // ENDS at it (i.e. section one — single column), so the 2-column properties
    // go on the body-level sectPr? No: in WML, a paragraph-embedded sectPr
    // describes the section the paragraph terminates. The 2-column section is
    // bounded by the marker paragraph below and the final body sectPr. So the
    // 2-column props live on the SECOND marker (the one closing the 2-col run).
    let single_col_sect = r#"<w:pPr><w:sectPr>
      <w:type w:val="continuous"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
    </w:sectPr></w:pPr>"#;
    let two_col_sect = r#"<w:pPr><w:sectPr>
      <w:type w:val="continuous"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="2" w:space="720" w:sep="1"/>
    </w:sectPr></w:pPr>"#;

    let mut body = String::new();

    // ── Section one (single column): heading + paragraphs wrapping the float ──
    body.push_str(&p(
        r#"<w:pStyle w:val="Heading1"/>"#,
        &r("", "Layout Oracle Two: Floats, Columns, Footnotes"),
    ));
    // Paragraph that hosts the anchor + flows text around it (with a footnote).
    body.push_str(&format!(
        "<w:p>{anchor}{}{}</w:p>",
        r("", &filler(0, 6)),
        r#"<w:r><w:footnoteReference w:id="1"/></w:r>"#,
    ));
    for i in 0..3 {
        body.push_str(&p("", &r("", &filler(i + 1, 4))));
    }
    // Close section one — single column.
    body.push_str(&format!("<w:p>{single_col_sect}</w:p>"));

    // ── Section two (two columns): enough text to fill both columns + notes ──
    body.push_str(&p(
        r#"<w:pStyle w:val="Heading1"/>"#,
        &r("", "Two-Column Section"),
    ));
    for i in 0..34 {
        let runs = if i == 4 {
            format!("{}{}", r("", &filler(i, 3)), r#"<w:r><w:footnoteReference w:id="2"/></w:r>"#)
        } else {
            r("", &filler(i, 3))
        };
        body.push_str(&format!("<w:p>{runs}</w:p>"));
    }
    // Close section two — two columns. (sectPr here describes the 2-col section.)
    body.push_str(&format!("<w:p>{two_col_sect}</w:p>"));

    // ── Section three (back to single column): more text + a third footnote ──
    body.push_str(&p(
        r#"<w:pStyle w:val="Heading1"/>"#,
        &r("", "Back to One Column"),
    ));
    for i in 0..12 {
        let runs = if i == 2 {
            format!("{}{}", r("", &filler(i + 2, 3)), r#"<w:r><w:footnoteReference w:id="3"/></w:r>"#)
        } else {
            r("", &filler(i + 2, 3))
        };
        body.push_str(&format!("<w:p>{runs}</w:p>"));
    }
    // Final body sectPr — single column (closes section three).
    body.push_str(
        r#"<w:sectPr>
      <w:type w:val="continuous"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>
  <Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/oracle.png"/>
</Relationships>"#
        .to_string();

    let png = make_png(64, 64);

    build_docx(&[
        ("[Content_Types].xml", content_types.into_bytes()),
        ("_rels/.rels", root_rels.into_bytes()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.into_bytes()),
        ("word/styles.xml", styles.into_bytes()),
        ("word/footnotes.xml", footnotes.into_bytes()),
        ("word/media/oracle.png", png),
    ])
}

// ─── harness plumbing ───────────────────────────────────────────────────────

/// `pub(crate)` for `ground_truth.rs`, which must render calibration documents
/// on the SAME font basis the oracles use — a second copy of this ladder would
/// let the two drift, and the whole ground-truth question is which faces were
/// loaded.
pub(crate) fn load_test_fonts(viewer: &mut Viewer) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts");
    for (file, weight, italic) in [
        ("Arimo-Regular.ttf", 400u16, false),
        ("Arimo-Bold.ttf", 700, false),
        ("Arimo-Italic.ttf", 400, true),
        ("Arimo-BoldItalic.ttf", 700, true),
    ] {
        let path = format!("{dir}/{file}");
        let bytes = std::fs::read(&path).unwrap_or_else(|_| {
            panic!("test font missing: {path}\n  run: ./scripts/fetch-test-fonts.sh")
        });
        if viewer.load_font("Arimo", bytes, weight, italic).is_err() {
            panic!("load_font failed for {file}");
        }
    }
    // OMML: the real OpenType math face (XITS Math, with its MATH
    // table). Hard-fail on missing — a font-absent load would silently re-arm the
    // body-font proxies and the pinned math geometry would NOT reflect ship. CI
    // must run ./scripts/fetch-test-fonts.sh first.
    let xits = format!("{dir}/XITSMath-Regular.otf");
    let bytes = std::fs::read(&xits).unwrap_or_else(|_| {
        panic!("test font missing: {xits}\n  run: ./scripts/fetch-test-fonts.sh")
    });
    if viewer.load_font("XITS Math", bytes, 400, false).is_err() {
        panic!("load_font failed for XITSMath-Regular.otf");
    }
}

fn layout(docx: Vec<u8>) -> Viewer {
    let mut viewer = match Viewer::new() {
        Ok(v) => v,
        Err(_) => panic!("Viewer::new failed"),
    };
    load_test_fonts(&mut viewer);
    if viewer.load_docx(docx).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    viewer
}

/// Serialize every page's line geometry, rounded to 0.01px. Lines carry
/// baseline/extents/height; segments carry x-start + item count (so a word
/// hopping lines, or any sub-pixel drift, changes the dump).
fn geometry_dump(viewer: &Viewer) -> String {
    fn line(out: &mut String, tag: &str, l: &PagedLine) {
        out.push_str(&format!(
            "{tag} b{:.2} l{:.2} r{:.2} h{:.2}",
            l.baseline_y, l.content_left, l.content_right, l.line_height
        ));
        for s in &l.segments {
            out.push_str(&format!(" s{:.2}n{}", s.x_start, s.items.len()));
        }
        // Math-GUARDED extension: emit an `M{w,a,d}` token per math atom on the
        // line. Only fires when a line carries an OMML atom, so math-free lines
        // (every existing oracle) stay byte-identical and the three pinned
        // hashes hold. New math fixtures get their own additive pins.
        for s in &l.segments {
            for it in &s.items {
                if let Some(m) = &it.math {
                    // Completeness guard — NO REST-DOTS. A new `MathBox`
                    // field cannot compile until someone decides here whether it
                    // affects rendered output. This is the exact shape that let
                    // `item.math` reach `LayoutLine::push` and not
                    // `accumulate_item_metrics`, shipping a mis-measure that
                    // went unnoticed for a long time.
                    let crate::wml::math::MathBox {
                        width, ascent, descent,
                        // `nodes` is the atom's flattened primitives — pinned by
                        // the GLYPH stream (each node's shaped run reaches
                        // `dump_body`), so re-dumping it here would duplicate a
                        // pin, not add one.
                        nodes: _,
                        // `is_display` changes geometry only via width/ascent/
                        // descent, which are dumped above; it has no independent
                        // rendered effect to observe.
                        is_display: _,
                    } = &**m;
                    out.push_str(&format!(" M{{w{width:.2}a{ascent:.2}d{descent:.2}}}"));
                }
            }
        }
        out.push('\n');
    }
    // A header's or footer's floats, `tag` naming the band: each picture's
    // box, and each text box's box with its interior lines and rows.
    fn band_floats(out: &mut String, tag: &str, floats: &crate::wml::page::StoryFloats) {
        for ai in &floats.images {
            out.push_str(&format!("{tag}A x{:.2} y{:.2} w{:.2} h{:.2}\n", ai.x, ai.y, ai.width_px, ai.height_px));
        }
        for tb in &floats.text_boxes {
            out.push_str(&format!("{tag}B x{:.2} y{:.2} w{:.2} h{:.2}\n", tb.x, tb.y, tb.width_px, tb.height_px));
            for l in &tb.lines {
                line(out, &format!("  {tag}BL"), l);
            }
            for row in &tb.rows {
                out.push_str(&format!("  {tag}BT y{:.2} h{:.2}\n", row.y_top, row.height_px));
                for cell in &row.cells {
                    for l in &cell.lines {
                        line(out, &format!("    {tag}BCL"), l);
                    }
                }
            }
            box_floats(out, &format!("  {tag}B"), &tb.floats);
        }
    }
    // The floats a text box's table cells hold, box-local, `tag` naming the
    // box: each one's box, only when there are some.
    fn box_floats(out: &mut String, tag: &str, floats: &crate::wml::page::StoryFloats) {
        for ai in &floats.images {
            out.push_str(&format!("{tag}A x{:.2} y{:.2} w{:.2} h{:.2}\n", ai.x, ai.y, ai.width_px, ai.height_px));
        }
        for tb in &floats.text_boxes {
            out.push_str(&format!("{tag}B x{:.2} y{:.2} w{:.2} h{:.2}\n", tb.x, tb.y, tb.width_px, tb.height_px));
        }
    }
    let pages = viewer.pages.borrow();
    let mut out = String::new();
    for (pi, page) in pages.iter().enumerate() {
        // Completeness guard — NO REST-DOTS. A new `PageLayout` field
        // cannot compile until a decision is recorded here about which stream
        // (if any) pins it. The `_`-bound fields each carry that
        // decision:
        //  - (`positioned_text_boxes` graduated from `_` to EMITTED once
        //    the LINE stream carried its box + interior line
        //    geometry below; the ITEM stream owns its content/style.)
        //  - `page_number`: the page's 1-based position, `pi + 1` by
        //    construction.
        //  - `number`/`number_style`/`hdr_ftr_slot`: what a PAGE field shows
        //    and which header the page uses. Pinned indirectly: the field's
        //    text enters the ITEM stream and the chosen header's lines the
        //    LINE stream; the page-numbering fixtures assert them directly.
        //    The slot also picks the page's watermark, which is paint-only
        //    and pinned by the watermark tests.
        //  - `section_idx`: geometry-carrying (per-section page size/margins),
        //    pinned INDIRECTLY through every line box it moves; the index
        //    itself is checked by the section fixtures' targeted asserts.
        //  - `band_frame`: the frame the bands were placed in, pinned through
        //    the band floats it places (`header_floats`, `footer_floats`).
        let PageLayout {
            elements,
            header_lines,
            footer_lines,
            header_rows,
            footer_rows,
            header_floats,
            footer_floats,
            band_frame: _,
            anchored_images,
            positioned_text_boxes,
            footnote_ids,
            endnote_ids,
            page_number: _,
            number: _,
            number_style: _,
            hdr_ftr_slot: _,
            col_separator_lines,
            section_idx: _,
        } = page;
        out.push_str(&format!("== page {pi}\n"));
        // Anchored (floating) images + column separators are serialized ONLY
        // when present, so pages that have neither stay byte-identical to the
        // pre-existing dump (keeps the oracle-flow hash valid).
        for ai in anchored_images {
            out.push_str(&format!(
                "A x{:.2} y{:.2} w{:.2} h{:.2}\n",
                ai.x, ai.y, ai.width_px, ai.height_px
            ));
        }
        // Positioned text boxes: the box rect AND its interior line
        // boxes enter the LINE stream (they were previously invisible to it —
        // "moving a textbox is a silent change" was measured, not rhetorical).
        // Serialized only when present, so textbox-free pages keep their
        // pinned hashes byte-identical.
        for tb in positioned_text_boxes {
            // Completeness guard, same shape. The `_`-bound fields are owned
            // by the ITEM stream's `B{bi}` row (behind/fill/border are style,
            // not geometry) — adding a field forces the choice here.
            let PositionedTextBox {
                lines,
                rows,
                floats,
                x,
                y,
                width_px,
                height_px,
                behind_text: _,
                frame: _,
            } = tb;
            out.push_str(&format!("B x{x:.2} y{y:.2} w{width_px:.2} h{height_px:.2}\n"));
            for l in lines {
                line(&mut out, "  BL", l);
            }
            // A box's table rows, as the header's: only when present, so
            // boxes without a table keep their pinned hashes.
            for row in rows {
                out.push_str(&format!("  BT y{:.2} h{:.2}\n", row.y_top, row.height_px));
                for cell in &row.cells {
                    out.push_str(&format!("  BC x{:.2} w{:.2}\n", cell.x, cell.width_px));
                    for l in &cell.lines {
                        line(&mut out, "    BCL", l);
                    }
                }
            }
            // The floats its cells hold: only when present, likewise.
            box_floats(&mut out, "  B", floats);
        }
        for &(x, y_start, y_end) in col_separator_lines {
            out.push_str(&format!("S x{:.2} y0{:.2} y1{:.2}\n", x, y_start, y_end));
        }
        // Footnote/endnote ids resolved onto this page — serialized only when
        // present (footnote line geometry itself is a render-only path the
        // native harness does not run, but the per-page id set IS layout state).
        if !footnote_ids.is_empty() {
            out.push_str(&format!("FN {footnote_ids:?}\n"));
        }
        if !endnote_ids.is_empty() {
            out.push_str(&format!("EN {endnote_ids:?}\n"));
        }
        for l in header_lines {
            line(&mut out, "H", l);
        }
        // Header/footer tables (§17.10) — serialized ONLY when present so pages
        // without a header/footer table stay byte-identical to the prior dump
        // (keeps the oracle-flow/objects hashes valid; their headers are plain
        // paragraphs, no table).
        for row in header_rows {
            out.push_str(&format!("HT y{:.2} h{:.2}\n", row.y_top, row.height_px));
            for cell in &row.cells {
                out.push_str(&format!("HC x{:.2} w{:.2}\n", cell.x, cell.width_px));
                for l in &cell.lines {
                    line(&mut out, "  HCL", l);
                }
            }
        }
        // The band's floats, as the body's (`A`, `B`): only when present, so
        // pages whose bands float nothing keep their pinned hashes.
        band_floats(&mut out, "H", header_floats);
        for el in elements {
            match el {
                PageElement::Line(l) => line(&mut out, "L", l),
                PageElement::TableRow(row) => {
                    // Completeness guards for row and cell — NO
                    // REST-DOTS, installed at THIS walk (the canonical body
                    // one; the header/footer walks carry the same shapes and
                    // inherit the guarantee). Decisions for the `_` fields:
                    //  - row `border_color`/`has_borders`:
                    //    declared-unread aggregates (the painter reads the
                    //    per-cell resolved edges; see #[allow(dead_code)] at
                    //    the struct).
                    //  - cell `fill_color`/`v_merged_away`/`border_*`/`diagonals`:
                    //    pinned by targeted table tests (row-split border
                    //    repetition, shading fixtures, the table-border tests),
                    //    not by a stream — a NEW field still lands here for a
                    //    stream decision.
                    let PagedTableRow {
                        cells,
                        y_top,
                        height_px,
                        border_color: _,
                        has_borders: _,
                    } = row;
                    out.push_str(&format!("T y{y_top:.2} h{height_px:.2}\n"));
                    for cell in cells {
                        let PagedTableCell {
                            lines,
                            x,
                            width_px,
                            fill_color: _,
                            v_merged_away: _,
                            border_top: _,
                            border_bottom: _,
                            border_left: _,
                            border_right: _,
                            diagonals: _,
                        } = cell;
                        out.push_str(&format!("C x{x:.2} w{width_px:.2}\n"));
                        for l in lines {
                            line(&mut out, "  CL", l);
                        }
                    }
                }
            }
        }
        for l in footer_lines {
            line(&mut out, "F", l);
        }
        for row in footer_rows {
            out.push_str(&format!("FT y{:.2} h{:.2}\n", row.y_top, row.height_px));
            for cell in &row.cells {
                out.push_str(&format!("FC x{:.2} w{:.2}\n", cell.x, cell.width_px));
                for l in &cell.lines {
                    line(&mut out, "  FCL", l);
                }
            }
        }
        band_floats(&mut out, "F", footer_floats);
    }
    out
}

// ─── the ITEM stream ─────────────────────────────────────────────────────────
//
// `geometry_dump` above is the LINE stream: where every line box SITS. It is
// structurally blind to what is IN the lines — text, item order, run identity,
// `char_start` — which is measured, not theoretical: re-flagging every painted
// run Comic Sans, or hiding every run with `w:vanish`, or dropping every
// hyperlink target, every paragraph border and every shading, left the entire
// 720-test suite green. So did flipping every item's bidi parity.
//
// The ITEM stream is the orthogonal half, and it is deliberately COORDINATE-FREE.
// Line membership is a per-page `L0/L1/L2…` counter and segment membership an
// `S0/S1…` counter — never a baseline or an x. Two consequences, both wanted:
//
//  1. The LINE stream needs NO re-baseline to gain this coverage. Every one of
//     the 21 committed `geometry_dump` constants keeps its exact value, so the
//     "prove the old hash still matches before recording a new one" rule stops
//     being a one-time procedure in a commit message and becomes a PERMANENT
//     assertion that runs on every `cargo test`. There is no window in which a
//     re-record can bless a live bug, because there is no re-record.
//  2. A pure repositioning (margins, page size, baseline maths) reds the LINE
//     stream and leaves this one byte-identical — and "line RED / items GREEN"
//     is itself a diagnosis: nothing moved BETWEEN lines, only where they sit.
//
// It is pinned as a GOLDEN FILE rather than a hash, because the single most
// dangerous operation in this repo is a re-baseline and a hex constant makes it
// unreviewable. A golden file turns it into a git diff.

/// Serialize this viewer into the two content streams — `(ITEM, GLYPH)`.
///
/// ITEM: every page's item content — text, order, full `RunStyle`, char span,
/// per-item advances and every payload — plus the per-line paragraph id,
/// borders, shading and first/last flags. No coordinates (see above).
///
/// GLYPH: the per-glyph gid/advance/offset/cluster vector inside every
/// shaped run, interned. Produced by the SAME walk, because "which lines and
/// items exist, in what order" is one rule and must have one spelling; the two
/// go to separate golden files so either can be added or changed without
/// re-baselining the other.
///
/// The per-struct `dump_into` helpers this delegates to open with an exhaustive
/// destructure and NO rest-dots, so a new field on `Item`, `RunStyle` or
/// `PagedLine` cannot COMPILE until someone decides which stream owns it.
fn content_dumps(viewer: &Viewer) -> (String, String) {
    use std::fmt::Write;
    // A header's or footer's floats, `tag` naming the band, as the body's
    // (`A`, `B{bi}`): only when present, so pages whose bands float nothing
    // keep their goldens.
    fn band_float_items(
        out: &mut String, tag: &str, floats: &crate::wml::page::StoryFloats, styles: &mut Vec<String>,
        glyphs: &mut GlyphStream,
    ) {
        for ai in &floats.images {
            let _ = writeln!(out, "{tag}A rel{:?} behind{}", ai.rel_id, ai.behind_text as u8);
        }
        for (bi, tb) in floats.text_boxes.iter().enumerate() {
            let _ = write!(out, "{tag}B{bi} {:.2}x{:.2} behind{} ", tb.width_px, tb.height_px, tb.behind_text as u8);
            tb.frame.dump_into(out);
            let _ = writeln!(out, " lines{}", tb.lines.len());
            for (li, l) in tb.lines.iter().enumerate() {
                l.dump_into(out, &format!("{tag}BL{li}"), "  ", styles, glyphs);
            }
            for (ri, row) in tb.rows.iter().enumerate() {
                let _ = writeln!(out, "  {tag}BT{ri} cells{}", row.cells.len());
                for (ci, cell) in row.cells.iter().enumerate() {
                    for (cl, l) in cell.lines.iter().enumerate() {
                        l.dump_into(out, &format!("{tag}BC{ci}L{cl}"), "    ", styles, glyphs);
                    }
                }
            }
        }
    }
    let pages = viewer.pages.borrow();
    let mut out = String::new();
    // First-appearance intern table of rendered RunStyles; printed as a header.
    let mut styles: Vec<String> = Vec::new();
    // The GLYPH stream rides this same walk (see `GlyphStream`), so the
    // two goldens can never disagree about which lines and items exist.
    let mut glyphs = GlyphStream::default();
    for (pi, page) in pages.iter().enumerate() {
        let _ = writeln!(out, "== page {pi} num{} sect{}", page.page_number, page.section_idx);
        // `geometry_dump` records an anchored image's BOX; only rel_id and
        // behind_text say WHICH bitmap and in what z-order.
        for ai in &page.anchored_images {
            let _ = writeln!(out, "A rel{:?} behind{} anchor{:?}",
                ai.rel_id, ai.behind_text as u8, ai.anchor_para);
        }
        if !page.footnote_ids.is_empty() {
            let _ = writeln!(out, "FN {:?}", page.footnote_ids);
        }
        if !page.endnote_ids.is_empty() {
            let _ = writeln!(out, "EN {:?}", page.endnote_ids);
        }
        for (i, l) in page.header_lines.iter().enumerate() {
            l.dump_into(&mut out, &format!("H{i}"), "", &mut styles, &mut glyphs);
        }
        for (ri, row) in page.header_rows.iter().enumerate() {
            let _ = writeln!(out, "HT{ri} cells{}", row.cells.len());
            for (ci, cell) in row.cells.iter().enumerate() {
                for (li, l) in cell.lines.iter().enumerate() {
                    l.dump_into(&mut out, &format!("HC{ci}L{li}"), "  ", &mut styles, &mut glyphs);
                }
            }
        }
        band_float_items(&mut out, "H", &page.header_floats, &mut styles, &mut glyphs);
        let mut li = 0usize;
        for el in &page.elements {
            match el {
                PageElement::Line(l) => {
                    l.dump_into(&mut out, &format!("L{li}"), "", &mut styles, &mut glyphs);
                    li += 1;
                }
                PageElement::TableRow(row) => {
                    let _ = writeln!(out, "T{li} cells{}", row.cells.len());
                    li += 1;
                    for (ci, cell) in row.cells.iter().enumerate() {
                        for (cl, l) in cell.lines.iter().enumerate() {
                            l.dump_into(&mut out, &format!("C{ci}L{cl}"), "  ", &mut styles, &mut glyphs);
                        }
                    }
                }
            }
        }
        for (i, l) in page.footer_lines.iter().enumerate() {
            l.dump_into(&mut out, &format!("F{i}"), "", &mut styles, &mut glyphs);
        }
        for (ri, row) in page.footer_rows.iter().enumerate() {
            let _ = writeln!(out, "FT{ri} cells{}", row.cells.len());
            for (ci, cell) in row.cells.iter().enumerate() {
                for (li, l) in cell.lines.iter().enumerate() {
                    l.dump_into(&mut out, &format!("FC{ci}L{li}"), "  ", &mut styles, &mut glyphs);
                }
            }
        }
        band_float_items(&mut out, "F", &page.footer_floats, &mut styles, &mut glyphs);
        // Positioned (anchored) text boxes — a whole content stream that
        // `geometry_dump` drops ENTIRELY, interior lines and all.
        for (bi, tb) in page.positioned_text_boxes.iter().enumerate() {
            let _ = write!(out, "B{bi} {:.2}x{:.2} behind{} ", tb.width_px, tb.height_px, tb.behind_text as u8);
            tb.frame.dump_into(&mut out);
            let _ = writeln!(out, " lines{}", tb.lines.len());
            for (li, l) in tb.lines.iter().enumerate() {
                l.dump_into(&mut out, &format!("BL{li}"), "  ", &mut styles, &mut glyphs);
            }
            for (ri, row) in tb.rows.iter().enumerate() {
                let _ = writeln!(out, "  BT{ri} cells{}", row.cells.len());
                for (ci, cell) in row.cells.iter().enumerate() {
                    for (cl, l) in cell.lines.iter().enumerate() {
                        l.dump_into(&mut out, &format!("BC{ci}L{cl}"), "    ", &mut styles, &mut glyphs);
                    }
                }
            }
        }
    }
    // The style table goes at the HEAD so a reader meets the vocabulary before
    // the items that reference it. Built during the walk, prepended after.
    let mut head = String::new();
    for (i, sty) in styles.iter().enumerate() {
        let _ = writeln!(head, "y{i} {sty}");
    }
    head.push_str(&out);
    (head, glyphs.finish())
}

/// Directory holding the committed ITEM- and GLYPH-stream golden files.
const SNAPSHOT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/oracle-snapshots");

/// Assert this viewer's ITEM and GLYPH streams against their committed golden
/// files (`{name}.items.txt`, `{name}.glyphs.txt`).
///
/// Both come from ONE `content_dumps` walk and are pinned as SEPARATE files, for
/// the same reason the LINE hash and the ITEM golden are separate assertions:
/// the GLYPH stream could be added additively, with every `.items.txt` staying
/// byte-identical and going on asserting that nothing else moved.
///
/// ONE CAUTION, because the split is not total: `ORACLE_BLESS=oracle-flow`
/// re-records BOTH of that fixture's goldens. They are one fixture and one
/// layout, so re-recording half of it would leave the pair describing two
/// different documents — but it does mean a bless aimed at an intended ITEM
/// change silently accepts whatever the GLYPH stream now says. Read both halves
/// of the `git diff`.
fn assert_content_streams(name: &str, viewer: &Viewer) {
    let (items, glyphs) = content_dumps(viewer);
    assert_golden(name, "items", &items,
        "the LINE geometry hash is a SEPARATE assertion, so if it is still green nothing \
         MOVED; text, item order, run identity or the char_start contract did");
    assert_golden(name, "glyphs", &glyphs,
        "shaping changed INSIDE a run — a glyph's identity, its advance, its positioning \
         offset or its cluster. If the ITEM golden is still green the run's glyph COUNT and \
         TOTAL advance are unchanged, so the change redistributed a run rather than resizing it");
}

/// Compare one stream against `oracle-snapshots/{name}.{kind}.txt`.
///
/// On drift the message names the FIRST differing record with its line number
/// and both sides — a red pin must tell a human WHAT moved, which is the whole
/// reason these are files and not hashes.
///
/// RE-RECORDING IS DELIBERATELY ASYMMETRIC, because the two cases carry opposite
/// risk. Adding a NEW fixture cannot bless anything away — there is no prior
/// value — so a missing golden is written automatically. OVERWRITING an existing
/// golden is how a live regression gets frozen into the net, so it requires
/// naming that fixture: `ORACLE_BLESS=oracle-flow,math-fraction`. `ORACLE_BLESS=all`
/// exists for a deliberate wholesale re-record and should appear in a commit
/// message that says why.
///
/// The earlier form was `ORACLE_BLESS=1` → rewrite everything unconditionally,
/// which relocated the re-baseline hazard rather than removing it: recording one
/// new fixture silently overwrote all 23, including any that had drifted, as an
/// injected `char_start += 1` regression demonstrated.
///
/// The `git diff` is the review artifact and the thing that actually protects
/// you. The overwrite notice below is a courtesy only — a blessing run PASSES, so
/// `cargo test` captures its stderr unless you also pass `--nocapture`.
/// Every golden the suite asserts must EXIST on disk and be tracked.
///
/// `assert_golden` records a missing golden and passes — correct for a genuinely
/// new fixture, and the reason adding one is frictionless. But it makes the
/// far more likely mistake silent: committing a new stream and forgetting to
/// `git add` its files leaves a pin that re-records itself on every machine and
/// is vacuously green forever. This counts them instead, so the omission fails
/// once, loudly, with the count.
#[test]
fn every_golden_stream_is_on_disk() {
    let dir = std::path::Path::new(SNAPSHOT_DIR);
    let mut items = 0usize;
    let mut glyphs = 0usize;
    for e in std::fs::read_dir(dir).expect("oracle-snapshots/ must exist") {
        let n = e.expect("dir entry").file_name().to_string_lossy().into_owned();
        if n.ends_with(".items.txt") {
            items += 1;
        } else if n.ends_with(".glyphs.txt") {
            glyphs += 1;
        }
    }
    // A floor, not an exact count: adding a fixture must not red this test. It
    // catches the whole set going missing (an un-added directory, a bad clean).
    assert!(items >= 23, "only {items} .items.txt goldens on disk — expected >= 23");
    assert!(glyphs >= 23, "only {glyphs} .glyphs.txt goldens on disk — expected >= 23");
    assert_eq!(
        items, glyphs,
        "the ITEM and GLYPH streams cover different fixture sets ({items} vs {glyphs}) —          one of them was not committed"
    );

    // Same correction as ops_golden.rs, and this test had the identical flaw
    // from the day it was written: counting files on disk cannot detect a
    // forgotten `git add`, because the sibling tests re-record a missing golden
    // before this one runs. Tracking is the property the name promises.
    for suffix in [".items.txt", ".glyphs.txt"] {
        if let Some(untracked) = crate::engine::untracked_goldens(suffix) {
            assert!(
                untracked.is_empty(),
                "{suffix} goldens on disk but NOT tracked by git: {untracked:?} — they \
                 re-record themselves on every machine and the pin is vacuous. `git add` them."
            );
        }
    }
}

fn assert_golden(name: &str, kind: &str, got: &str, diagnosis: &str) {
    let path = std::path::Path::new(SNAPSHOT_DIR).join(format!("{name}.{kind}.txt"));
    let bless = std::env::var("ORACLE_BLESS").unwrap_or_default();
    let named = bless == "all" || bless.split(',').any(|f| f.trim() == name);
    if !path.exists() || named {
        // A missing golden is a NEW fixture — safe. An existing one is only
        // overwritten when this fixture was named (or `all`).
        std::fs::create_dir_all(SNAPSHOT_DIR).expect("create oracle-snapshots/");
        if path.exists() && named {
            let prev = std::fs::read_to_string(&path).unwrap_or_default();
            if prev != got {
                eprintln!(
                    "[ORACLE_BLESS] {name}.{kind}: OVERWRITING an existing golden \
                     ({} → {} records). Review the `git diff` before committing.",
                    prev.lines().count(),
                    got.lines().count(),
                );
            }
        }
        std::fs::write(&path, got.as_bytes()).expect("write golden");
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!("{name}: cannot read {kind} golden {}: {e} — delete it to re-record", path.display())
    });
    if got == want {
        return;
    }
    let (mut gl, mut wl) = (got.lines(), want.lines());
    let mut n = 0usize;
    loop {
        n += 1;
        match (gl.next(), wl.next()) {
            (Some(a), Some(b)) if a == b => continue,
            (a, b) => panic!(
                "{name}: {kind} stream drifted at record {n} — {diagnosis}.\n  golden: {}\n  \
                 actual: {}\n({} records golden vs {} actual; if this change is INTENDED, \
                 re-record just this fixture with ORACLE_BLESS={name} and review the git diff)",
                b.unwrap_or("<end of file>"), a.unwrap_or("<end of file>"),
                want.lines().count(), got.lines().count(),
            ),
        }
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn assert_oracle(name: &str, docx: Vec<u8>, expect_pages: u32, expect_hash: u64) {
    assert_oracle_with(name, docx, expect_pages, expect_hash, &[]);
}

/// [`assert_oracle`] with EXTRA per-fixture faces. Deliberately per-fixture,
/// not in `load_test_fonts`: a face loaded globally enters every fixture's
/// missing-glyph fallback candidate set, so "just add it to the loader" could
/// silently move goldens that never mention the family. A fixture that needs
/// a face names it; nothing else can see it.
fn assert_oracle_with(
    name: &str,
    docx: Vec<u8>,
    expect_pages: u32,
    expect_hash: u64,
    extra_fonts: &[(&str, &str)],
) {
    let mut viewer = match Viewer::new() {
        Ok(v) => v,
        Err(_) => panic!("Viewer::new failed"),
    };
    load_test_fonts(&mut viewer);
    for (family, file) in extra_fonts {
        let path = format!("{}/test-fonts/{file}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|_| {
            panic!("test font missing: {path}\n  run: ./scripts/fetch-test-fonts.sh")
        });
        if viewer.load_font(family, bytes, 400, false).is_err() {
            panic!("load_font failed for {file}");
        }
    }
    if viewer.load_docx(docx).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    let pages = viewer.pages.borrow().len() as u32;
    let dump = geometry_dump(&viewer);
    let hash = fnv1a(dump.as_bytes());
    if std::env::var("ORACLE_DUMP").is_ok() {
        println!("---- {name} geometry dump ----\n{dump}");
    }
    assert_eq!(
        pages, expect_pages,
        "{name}: page count drifted (got {pages}, baseline {expect_pages}) — \
         if intentional, re-baseline in oracle_tests.rs"
    );
    assert_eq!(
        hash, expect_hash,
        "{name}: line-geometry hash drifted (got {hash:#018x}, baseline {expect_hash:#018x}) — \
         run with ORACLE_DUMP=1 to inspect; re-baseline ONLY for intentional layout changes"
    );
    // Fixpoint NO-COLLATERAL gate: the on-disk oracle snapshots carry NO
    // cursor-independent (Page|Margin) wrapping float, so the fixpoint must never
    // fire on them. A non-zero pages_relaid means the fixpoint touched a real doc
    // it should not have — a BUG (diagnose), never a re-baseline. Pairs with the
    // byte-identical hash above.
    //
    // This is the one gate NO dump can replace, however strong: it catches a
    // re-lay that CONVERGES to identical geometry AND identical items. Keep it on
    // every pin.
    assert_eq!(
        viewer.layout_stats().pages_relaid, 0,
        "{name}: the fixpoint re-laid a page on a float-free oracle (collateral) — diagnose, do NOT re-baseline"
    );
    // The ITEM stream — text, order, run identity, char_start. Orthogonal
    // to the hash above and pinned separately, so the hash keeps its historical
    // value and goes on proving "nothing else moved" for free.
    assert_content_streams(name, &viewer);
}

// ─── oracle document: "continuous-title" ────────────────────────────────────
// Reproduces the dropped-leading-section bug: a full-width title section
// (P1 title + P2 empty paragraph whose pPr holds a NO-w:type 1-column sectPr,
// which defaults the section break to NextPage) followed by a body-level
// CONTINUOUS 2-column sectPr whose short body does NOT fill both columns.
//
// Carry machinery places the title into `current`, carries it into the 2-col
// section, then the last-page column-balancing block must preserve it. Before
// the fix the balancing reset (`current = PageLayout::new(); y_in_page = 0`)
// discarded the carried title and floated the 2-col body to the page top —
// the whole title section vanished. After the fix the title stays full-width
// on top of page 0 with the balanced columns below it.

fn oracle_continuous_title_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr>
      <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
      <w:sz w:val="22"/><w:szCs w:val="22"/>
    </w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="32"/></w:rPr>
  </w:style>
</w:styles>"#
    );

    let mut body = String::new();
    // P1: full-width title.
    body.push_str(&p(
        r#"<w:pStyle w:val="Heading1"/><w:jc w:val="center"/>"#,
        &r("", "THE GREAT TITLE ABOVE THE COLUMNS"),
    ));
    // P2: empty paragraph closing section 0 — a 1-column sectPr with NO w:type
    // (defaults to NextPage). This is the distinguishing structure.
    body.push_str(
        r#"<w:p><w:pPr><w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="1"/>
    </w:sectPr></w:pPr></w:p>"#,
    );
    // P3: short body — a couple sentences, NOT enough to fill two columns.
    body.push_str(&p("", &r("", &filler(0, 2))));
    // Body-level sectPr: CONTINUOUS 2-column.
    body.push_str(
        r#"<w:sectPr>
      <w:type w:val="continuous"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="2" w:space="720"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

/// Concatenate all text items of a line into a single string.
fn line_text(l: &PagedLine) -> String {
    let mut s = String::new();
    for seg in &l.segments {
        for it in &seg.items {
            s.push_str(&it.text);
        }
    }
    s
}

// ─── the oracles ────────────────────────────────────────────────────────────

#[test]
fn oracle_continuous_title_drop_regression() {
    // Regression for the dropped-leading-section bug (carry + last-page column
    // balancing). Asserts behavior directly (not just a pinned hash) so the
    // failing-before / passing-after intent is explicit.
    let viewer = layout(oracle_continuous_title_docx());
    let pages = viewer.pages.borrow();

    // 1. Single page.
    assert_eq!(pages.len(), 1, "expected the title + short 2-col body to share one page");
    let page = &pages[0];

    // Collect body lines (page-coordinate order).
    let lines: Vec<&PagedLine> = page
        .elements
        .iter()
        .filter_map(|e| match e {
            PageElement::Line(l) => Some(l),
            _ => None,
        })
        .collect();
    assert!(!lines.is_empty(), "page 0 has no lines");

    // 2. The title line exists, full-width (spans across both column bands),
    //    at the TOP of the page. Before the fix this line did not exist at all.
    let title = lines
        .iter()
        .find(|l| line_text(l).contains("THE GREAT TITLE"))
        .expect("title line 'THE GREAT TITLE' is missing — leading section was dropped");
    let content_width = title.content_right - title.content_left;
    // Full content width at 12240 twip page, 1440 twip margins each side =
    // 9360 twip = 6.5in = 624px @96dpi. A single 2-col column band is ~half that.
    assert!(
        content_width > 480.0,
        "title is not full-width (content span {content_width:.1}px) — it landed in a column band"
    );

    // 3. The body's first line is BELOW the title and lands in a (narrow)
    //    column band — its content span is roughly half the full width.
    let body = lines
        .iter()
        .find(|l| line_text(l).contains("The layout engine measures"))
        .expect("body line is missing");
    assert!(
        body.baseline_y > title.baseline_y,
        "body (baseline {:.1}) is not below title (baseline {:.1})",
        body.baseline_y, title.baseline_y
    );
    let body_span = body.content_right - body.content_left;
    assert!(
        body_span < 400.0,
        "body line is not in a column band (span {body_span:.1}px)"
    );
}

#[test]
fn oracle_flow_layout_snapshot() {
    // Baselines established 2026-06-06. Page count + FNV-1a geometry hash.
    // Geometry re-baselined 2026-06-24: these oracles are settings.xml-less, so
    // the compatibilityMode-absent→legacy default (lib.rs) now enables the
    // half-space trailing reserve. Page count held at 5; only line-fill geometry
    // shifted (intended).
    // Re-baselined 2026-06-25: page-top first-paragraph before-spacing now applied
    // (suppressTopSpacing absent) + tables consume the preceding paragraph's
    // after-spacing. Page count held at 5; verified vs Word on calibration doc C6
    // (page-1 top −16→−4pt, page-2 table −10.6→0pt).
    // Re-baselined after the hhea-lineGap fix: oracle-flow uses Arimo (lineGap
    // 67/2048em), so every line's height grew +3.27% to the font's true line
    // height (ascent+descent+lineGap, the Windows/Word model). Page count held at
    // 5; only line geometry shifted. gap=0 fonts (oracle-objects) are unchanged.
    // Re-baselined again for §17.3.2.19: runs without `w:kern` are no longer
    // kerned. One line moved (a centred title, 1.18px left: its unkerned text is
    // 2.36px wider); page count held at 5.
    // Re-baselined for page-number fields: header and footer lines record the
    // band's real text edges (left and right margin less indents) instead of
    // `x_start` and a fake `x_start + 200`. Only those `l`/`r` values moved;
    // every segment start and glyph is unchanged.
    // Re-baselined for §17.3.1.44 orphan control: a list paragraph's first
    // line, alone at the foot of page 2, now opens page 3 with its paragraph.
    // One line moved; page count held at 5.
    assert_oracle("oracle-flow", oracle_flow_docx(), 5, 0x6950e46561868218);
}

#[test]
fn oracle_objects_layout_snapshot() {
    // Guards floats (wrapSquare anchor), a continuous 2-column section + its
    // separator, a return to single column, and footnotes. Baselines pinned
    // 2026-06-06. Geometry re-baselined 2026-06-24 for the compatibilityMode-
    // absent→legacy reserve default (settings.xml-less oracle; page count held
    // at 5, line-fill geometry shifted).
    //
    // Re-baselined 2026-07-27, for the float-aware packer alone: it now
    // charges the SAME legacy trailing-blank reserve as the float-free packer
    // (`item_fits`) instead of none. Reviewed record by record — 3 of this
    // oracle's lines re-partitioned their words (n10→n9, n11→n10, n10→n12; 31
    // items in, 31 out) and NOTHING else moved: every baseline, line height,
    // segment x, line count and page count is byte-identical, and the ITEM and
    // GLYPH streams are byte-identical once the L#/S# framing is stripped. A
    // pure break-point move on the wrapSquare paragraph, which is the point.
    //
    // Re-baselined 2026-11-26 for the anchor's wrap distances (§20.4.2.3): the
    // fixture's wp:anchor carries distL/distR=114300 (12 px) over a bare
    // wp:wrapSquare, which used to be read as 0. Diffed: the 13 lines beside
    // the float start at x=300 instead of 288 (exactly distR) and re-partition
    // their words; the next two lines refill. Baselines, heights, line and
    // page counts are unchanged.
    // Re-baselined for §17.3.1.44 orphan control: the first line of a
    // paragraph left alone at the foot of a page's last column now opens the
    // next page with the rest of its paragraph. One line moved; page count
    // held at 5.
    // Re-baselined for §17.6.22 continuous sections: the two-column section
    // that starts below page 1's single-column band put its second column at
    // the page top, over that band; it now starts at the band's foot (y 635),
    // as does the column rule. Later pages reflow; page count held at 5.
    assert_oracle("oracle-objects", oracle_objects_docx(), 5, 0x11a33772578a9711);
}

// ─── oracle document: "hdr-ftr-inherit" ─────────────────────────────────────
// §17.10.1/§17.10.2 — a section that omits header/footer references inherits
// them from the previous section. Section 1 defines a default header+footer;
// section 2 (body-level sectPr) declares ONLY pgSz+pgMar. A pageBreakBefore
// forces section 2 onto its own page so the inherited bands are observable in
// the geometry dump (header_lines "H" + footer_lines "F" on BOTH pages, and the
// section-2 body top shifted down by the reserved header band).
fn oracle_hdr_ftr_inherit_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>
  <w:p><w:pPr><w:sectPr>
    <w:headerReference w:type="default" r:id="rId2"/>
    <w:footerReference w:type="default" r:id="rId3"/>
    <w:pgSz w:w="12240" w:h="15840"/>
    <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
  </w:sectPr></w:pPr><w:r><w:t>Section one page.</w:t></w:r></w:p>
  <w:p><w:pPr><w:pageBreakBefore/></w:pPr><w:r><w:t>Section two page — no refs.</w:t></w:r></w:p>
  <w:sectPr>
    <w:pgSz w:w="12240" w:h="15840"/>
    <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
  </w:sectPr>
</w:body></w:document>"#
    );
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr {W_NS}><w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t>Inherited Header</w:t></w:r></w:p></w:hdr>"#
    );
    let footer = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr {W_NS}><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t>Inherited Footer</w:t></w:r></w:p></w:ftr>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#.to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
</Relationships>"#.to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
        ("word/header1.xml", header),
        ("word/footer1.xml", footer),
    ])
}

#[test]
fn oracle_hdr_ftr_inherit() {
    // NEW pin (§17.10.1/§17.10.2). Section 2 omits all hdr/ftr refs → inherits
    // section 1's default header+footer bands; pre-fix it rendered blank bands.
    // Recorded from the first GREEN run with the inheritance post-pass live.
    // Re-baselined: header/footer lines record the band's real text edges
    // (see oracle-flow); segment starts unchanged.
    assert_oracle("oracle-hdr-ftr-inherit", oracle_hdr_ftr_inherit_docx(), 2, 0xf2e5840c3c26607f);
}

// ─── selection setter lineage: the setter round-trip / normalize / clear pins
// (normalize, clear, collapsed-caret, sibling-kind exclusivity) live with the
// unified setter in `select_dispatch::tests` — same assertions, the
// unified `doc_set_selection_core` spelling.

// Integration wiring — proves the lib.rs `paint_wml_page` call site is
// INERT when the selection is empty (the byte-identity guarantee), LIVE when
// set, and back to ZERO on clear. This is the piece the synthetic select.rs
// tests can't cover: it drives the REAL page model through a RecordingPainter.
#[test]
fn paint_wml_page_selection_wiring_inert_then_live_then_clear() {
    use super::engine::displaylist::{DrawCmd, RecordingPainter};

    let v = layout(oracle_flow_docx());

    // Count selection FillRects, keyed off the distinctive selection fill color
    // "#3B82F6" (distinct from search "#FFE066"). We track state between a
    // SetFillStyle("#3B82F6") and the next state-changing command.
    fn selection_fill_rects(v: &Viewer) -> usize {
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint page 0");
        let cmds = rec.take();
        let mut count = 0usize;
        let mut in_selection = false;
        for c in &cmds {
            match c {
                DrawCmd::SetFillStyle(s) => in_selection = s == "#3B82F6",
                DrawCmd::FillRect { .. } if in_selection => count += 1,
                _ => {}
            }
        }
        count
    }

    // EMPTY: no selection set ⇒ zero selection draws (byte-identity guarantee).
    assert_eq!(selection_fill_rects(&v), 0, "empty selection must paint zero rects");

    // SET: a wide selection over page 0's first paragraphs ⇒ ≥1 selection rect.
    v.doc_set_selection_core(Some(crate::select_dispatch::DocSelectionArg::Text {
        start: super::wml::select::TextPos::new(0, 0),
        end: super::wml::select::TextPos::new(i32::MAX as u32, i32::MAX as u32),
    }));
    assert!(
        selection_fill_rects(&v) >= 1,
        "a set selection must paint at least one rect (wiring is live)"
    );

    // CLEAR: `None` (the unified clear — no sentinel) ⇒ back to zero draws.
    v.doc_set_selection_core(None);
    assert_eq!(selection_fill_rects(&v), 0, "cleared selection returns to zero draws");
}

// ─── selection repro: hitTest→selectionRects roundtrip on a REAL page ───────
// A single justified body paragraph "justified" (9 bytes, one page). In the
// browser, hitTest returned a valid TextPos but selectionRects returned [] for
// every range on the same page. This drives the REAL layout path (collect_items →
// layout_paragraph → paginate) and asserts a NON-EMPTY rect for [0,0)..(0,9).

/// The exact align-justify.docx fixture, rebuilt inline (no styles.xml, no
/// sectPr — pure defaults; a single `<w:jc w:val="both"/>` paragraph "justified").
fn single_justified_para_docx() -> Vec<u8> {
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body><w:p><w:pPr><w:jc w:val="both"/></w:pPr><w:r><w:t>justified</w:t></w:r></w:p></w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#
        .to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#
        .to_string();
    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
    ])
}

#[test]
fn justified_para_hit_to_selection_rects_roundtrip() {
    use super::wml::select::{selection_rects_impl, TextPos};

    let viewer = layout(single_justified_para_docx());
    let pages = viewer.pages.borrow();
    assert_eq!(pages.len(), 1, "single para must be one page");
    let page = &pages[0];

    // The REAL body line must carry the document-order para id 0 (NOT
    // PARA_SENTINEL): the ParaCapture walk in `run_layout_impl` stamps it via
    // `cache.para_id`. This is the piece the synthetic select.rs tests set by
    // hand — proving the real layout path stamps it too.
    let body_paras: Vec<u32> = page
        .elements
        .iter()
        .filter_map(|e| match e {
            PageElement::Line(l) => Some(l.para),
            _ => None,
        })
        .collect();
    assert_eq!(body_paras, vec![0], "real body line must be stamped para 0");

    // The hit→rects roundtrip on the REAL page: a full-paragraph range must
    // yield a NON-EMPTY rect (this is what the browser found returning [] —
    // proving the divergence is NOT engine-side but the TS wrapper's
    // `selectionRects(page, TextPos, TextPos)` signature being mis-called with
    // raw scalars, which collapses every range to (0,0)-(0,0); see below).
    let rects = selection_rects_impl(page, TextPos::new(0, 0), TextPos::new(0, 9));
    assert!(
        !rects.is_empty(),
        "real-page selection_rects_impl(0,0..0,9) must be non-empty: {rects:?}"
    );
    // Geometry pin (not just liveness): the full-word range must produce ONE
    // rect that starts at the left content margin (the line's content_left) and
    // has positive width covering "justified" — so a future regression that
    // silently narrowed/mis-placed the rect is caught, not just an empty result.
    let line = page.elements.iter().find_map(|e| match e {
        PageElement::Line(l) => Some(l),
        _ => None,
    }).expect("one body line");
    assert_eq!(rects.len(), 1, "one contiguous LTR run → one rect: {rects:?}");
    let r = &rects[0];
    assert!(
        (r.x - line.content_left).abs() < 0.5,
        "rect must start at the line's content_left {}: got x={}", line.content_left, r.x
    );
    assert!(r.w > 10.0, "rect must span the 9-char word, not a sliver: w={}", r.w);
    assert!(
        r.y <= line.baseline_y + 0.5 && r.y >= line.baseline_y - line.line_height,
        "rect y must sit on the line band (baseline {}, lh {}): got y={}",
        line.baseline_y, line.line_height, r.y
    );

    // Mechanism pin: a COLLAPSED range (what `undefined.para → 0` coercion
    // produces when the 3-arg TS wrapper is called with 5 raw scalars) yields
    // ZERO rects — the exact [] the browser probe observed for EVERY range.
    let collapsed = selection_rects_impl(page, TextPos::new(0, 0), TextPos::new(0, 0));
    assert!(collapsed.is_empty(), "a collapsed range must yield [] (mis-call footprint)");
}

// ─── anchored text-box wrap (§20.4.2.17) ─────────────────────────────────────
// A wp:anchor'd text box (wps:wsp → wps:txbx → w:txbxContent) with wrapSquare
// must EXCLUDE a rectangle the body text flows around — text never draws under
// it (§20.4.2.17: only wrapNone permits text under the object). Before the fix
// the text box was drawn (PositionedTextBox) but registered NO float, so body
// lines in its vertical band kept the full column width and sat under the box.

fn textbox_wrap_docx() -> Vec<u8> {
    // Text box extent: 2in × 2in.
    const BOX_EMU: i64 = 1_828_800;

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr>
      <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
      <w:sz w:val="22"/><w:szCs w:val="22"/>
    </w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
</w:styles>"#
    );

    // Anchored wrapSquare text box at the column left (posOffset 0/0), text on
    // its right. A bare wps:wsp carrying a one-paragraph txbxContent. Wrap dist
    // is 0 (Parasma reads dist_* from the wrap element, not the anchor — a
    // pre-existing approximation shared with images), so the exclusion's right
    // edge is exactly the box's right edge.
    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    let mut body = String::new();
    // Host paragraph: the anchor + plenty of text that must wrap to its right.
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(0, 6))));
    for i in 0..4 {
        body.push_str(&p("", &r("", &filler(i + 1, 4))));
    }
    body.push_str(
        r#"<w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="1"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn textbox_wrap_excludes_text() {
    let viewer = layout(textbox_wrap_docx());
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    // The text box parsed and was positioned.
    assert_eq!(
        page.positioned_text_boxes.len(),
        1,
        "the anchored text box should be placed"
    );
    let tb = &page.positioned_text_boxes[0];
    let box_right = tb.x + tb.width_px;
    let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);
    // Every body line whose baseline sits inside the box's vertical band must
    // start to the RIGHT of the box (wrapText="right"), never under it.
    let mut in_band = 0;
    for el in &page.elements {
        if let PageElement::Line(l) = el {
            if l.baseline_y > band_top && l.baseline_y < band_bottom {
                in_band += 1;
                let first_x = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                assert!(
                    first_x >= box_right - 0.5,
                    "a line in the text-box band started at x{first_x:.2}, not right of \
                     the box (right edge x{box_right:.2}) — text is under the box (§20.4.2.17)"
                );
            }
        }
    }
    assert!(
        in_band >= 2,
        "expected ≥2 body lines beside the text box, got {in_band}"
    );
    // The exclusion must be vertically BOUNDED: at least one body line whose
    // baseline sits BELOW the box resumes at the column left (full width). This
    // pins the float's vertical extent — without it an over-tall / mis-y'd
    // exclusion that kept every line shifted right would pass the check above
    // for the wrong reason.
    let resumed_full_width = page.elements.iter().any(|el| {
        matches!(el, PageElement::Line(l)
            if l.baseline_y > band_bottom
                && l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left) <= tb.x + 0.5)
    });
    assert!(
        resumed_full_width,
        "no body line below the text box resumed at the column left (x{:.2}) — \
         the exclusion is not vertically bounded",
        tb.x
    );
}

// ─── anchored text-box wrap INSIDE A TABLE CELL (§20.4.2.17) ─────────────────
// Same wrapSquare text box as the fixture above, but anchored in a single-cell table. The
// cell layout path packs float-blind and flatten_cell_lines drops the anchored
// content, so before the fix the box vanishes (not drawn) AND the cell text
// runs under where it should be. After: the box draws at the cell origin and
// the cell's text wraps to its right.

fn cell_textbox_wrap_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in × 2in

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr>
      <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
      <w:sz w:val="22"/><w:szCs w:val="22"/>
    </w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
</w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    let mut body = String::new();
    body.push_str(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="9000" w:type="dxa"/></w:tcPr>"#,
    );
    // Host paragraph inside the cell: anchor + plenty of text that must wrap.
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(0, 6))));
    for i in 0..4 {
        body.push_str(&p("", &r("", &filler(i + 1, 4))));
    }
    body.push_str("</w:tc></w:tr></w:tbl>");
    body.push_str(
        r#"<w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="1"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn cell_textbox_wrap_excludes_text() {
    let viewer = layout(cell_textbox_wrap_docx());
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    // The cell-anchored text box must be DRAWN (it currently vanishes).
    assert_eq!(
        page.positioned_text_boxes.len(),
        1,
        "cell-anchored text box must be drawn"
    );
    let tb = &page.positioned_text_boxes[0];
    let box_right = tb.x + tb.width_px;
    let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);
    // The box is drawn at the CELL origin, inside the cell, not the page origin.
    let row = page
        .elements
        .iter()
        .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .expect("a table row");
    let cell = &row.cells[0];
    assert!(
        tb.x >= cell.x - 0.5 && tb.x < cell.x + cell.width_px,
        "box x{:.2} must sit inside the cell [x{:.2}, x{:.2}]",
        tb.x, cell.x, cell.x + cell.width_px
    );
    // Cell lines in the box's vertical band must start right of the box.
    let mut in_band = 0;
    for l in &cell.lines {
        if l.baseline_y > band_top && l.baseline_y < band_bottom {
            in_band += 1;
            let first_x = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
            assert!(
                first_x >= box_right - 0.5,
                "cell line in the box band started x{first_x:.2}, not right of the box \
                 (x{box_right:.2}) — text is under the cell float (§20.4.2.17)"
            );
        }
    }
    assert!(in_band >= 2, "expected ≥2 cell lines beside the box, got {in_band}");
    // Bounded below: a cell line under the box resumes at the cell content-left.
    let resumed = cell.lines.iter().any(|l| {
        l.baseline_y > band_bottom
            && l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left) < box_right - 0.5
    });
    assert!(
        resumed,
        "no cell line below the box resumed full width — the cell exclusion is not bounded"
    );
    // The row grew to contain the box (size pass and emit pass agree).
    assert!(
        row.y_top + row.height_px >= band_bottom - 0.5,
        "row [y{:.2}, +h{:.2}] must contain the box bottom y{band_bottom:.2}",
        row.y_top, row.height_px
    );
}

// A cell whose only text is SHORTER than the box: the row must grow to the
// FLOAT's height (content_height = text_bottom.max(float_bottom) — the
// .max(float_bottom) term decides here). Without it the box would overflow the
// row border. cell_textbox_wrap_docx can't catch this (its filler dominates).

fn cell_textbox_tall_grows_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in × 2in

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    // ONE short line of text beside the box — text_bottom << box bottom.
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="9000" w:type="dxa"/></w:tcPr><w:p>{textbox}{}</w:p></w:tc></w:tr></w:tbl><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
        r("", "Short caption.")
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn cell_textbox_tall_grows_row() {
    let viewer = layout(cell_textbox_tall_grows_docx());
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    assert_eq!(page.positioned_text_boxes.len(), 1, "box must be drawn");
    let tb = &page.positioned_text_boxes[0];
    let box_bottom = tb.y + tb.height_px;
    let row = page
        .elements
        .iter()
        .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .expect("a table row");
    // The row is driven by the FLOAT, not the one short line: it must be at
    // least the box height tall and fully contain the box bottom. If
    // content_height ignored the float (text_bottom only), the row would be
    // ~one line tall and the box would overflow.
    assert!(
        row.height_px >= tb.height_px - 0.5,
        "row h{:.2} must be ≥ the box height {:.2} (float drives the row height)",
        row.height_px, tb.height_px
    );
    assert!(
        row.y_top + row.height_px >= box_bottom - 0.5,
        "row [y{:.2}, +h{:.2}] must contain the box bottom y{box_bottom:.2}",
        row.y_top, row.height_px
    );
}

// A wrap-float cell whose paragraph carries a RIGHT indent: the re-packed text
// band must honor the indent (the float-blind path applies it via x_start), so
// in-band lines stop short of the cell content-right by the indent. Guards the
// indent fix in build_cell_float_layout (without it text packs into — and
// renders at — the wrong band width, notably for list/indented cells).

fn cell_textbox_indent_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in × 2in

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    // Paragraph carries a 1in (1440 twip) RIGHT indent.
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="9000" w:type="dxa"/></w:tcPr><w:p><w:pPr><w:ind w:right="1440"/></w:pPr>{textbox}{}</w:p></w:tc></w:tr></w:tbl><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
        r("", &filler(0, 6))
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn cell_textbox_wrap_honors_indent() {
    let viewer = layout(cell_textbox_indent_docx());
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    assert_eq!(page.positioned_text_boxes.len(), 1, "box must be drawn");
    let row = page
        .elements
        .iter()
        .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .expect("a table row");
    let cell = &row.cells[0];
    // The 1in (~96px) right indent must pull every wrapped line's content_right
    // in by that much; without the fix content_right would sit at the cell edge.
    let cell_right = cell.x + cell.width_px;
    let indented = cell.lines.iter().any(|l| l.content_right <= cell_right - 90.0);
    assert!(
        indented,
        "no wrapped cell line honored the ~96px right indent (cell right edge x{cell_right:.2}); \
         content_rights: {:?}",
        cell.lines.iter().map(|l| l.content_right).collect::<Vec<_>>()
    );
    // Sanity: indent never pushes content_right past the cell edge.
    assert!(
        cell.lines.iter().all(|l| l.content_right <= cell_right + 0.5),
        "a line's content_right exceeded the cell edge"
    );
}

// ─── a cell float beside a NESTED TABLE, and @layoutInCell ──────────────────
// A cell hosting an anchored object AND a nested table used to fall back to the
// float-blind path, so every such float — the logo in a letterhead cell whose
// sibling is a nested layout table — was neither drawn nor sized. Both must
// survive: the float draws, wraps the cell's text and grows the cell, while the
// nested table's own text stays where the float-blind walk put it.
//
// `wrap` and `layout_in_cell` parameterise what the Word measurements of
// 2026-11-27 pinned (recorded on `build_cell_float_layout`): a wrapping float
// grows the cell, a `wrapNone` one does not, and `layoutInCell` changes
// neither one nor the float's position.

fn cell_float_nested_table_docx(nested: bool, wrap: &str, layout_in_cell: &str) -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in × 2in

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="{layout_in_cell}" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  {wrap}
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    // The nested table carries one recognisable word, so a walk that drops it
    // is visible in the emitted items and not only in the cell's height.
    let nested_tbl = if nested {
        r#"<w:tbl><w:tblPr><w:tblW w:w="4000" w:type="dxa"/></w:tblPr>
  <w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>
  <w:tr><w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr>
    <w:p><w:r><w:t>NESTEDCELL</w:t></w:r></w:p>
  </w:tc></w:tr></w:tbl><w:p/>"#
    } else {
        ""
    };

    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="9000" w:type="dxa"/></w:tcPr><w:p>{textbox}{}</w:p>{nested_tbl}</w:tc></w:tr></w:tbl><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
        r("", &filler(0, 6))
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

/// The first table row of page 0, and its single cell.
fn only_row(page: &crate::wml::page::PageLayout) -> &crate::wml::page::PagedTableRow {
    page.elements
        .iter()
        .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .expect("a table row")
}

fn cell_has_text(cell: &crate::wml::page::PagedTableCell, needle: &str) -> bool {
    cell.lines
        .iter()
        .flat_map(|l| l.segments.iter())
        .flat_map(|s| s.items.iter())
        .any(|i| i.text.contains(needle))
}

#[test]
fn cell_float_survives_a_nested_table() {
    let viewer = layout(cell_float_nested_table_docx(
        true,
        r#"<wp:wrapSquare wrapText="right"/>"#,
        "1",
    ));
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    assert_eq!(
        page.positioned_text_boxes.len(),
        1,
        "a cell float must be drawn even when the cell also holds a nested table"
    );
    let tb = &page.positioned_text_boxes[0];
    let row = only_row(page);
    let cell = &row.cells[0];
    assert!(
        tb.x >= cell.x - 0.5 && tb.x < cell.x + cell.width_px,
        "box x{:.2} must sit inside the cell [x{:.2}, x{:.2}]",
        tb.x, cell.x, cell.x + cell.width_px
    );
    // The nested table's own text is still placed — lifting the gate must not
    // trade the float for the nested table.
    assert!(
        cell_has_text(cell, "NESTEDCELL"),
        "the nested table's text vanished from the float-aware cell walk"
    );
    // The cell's text wraps beside the float, and the cell grew to hold it.
    let box_right = tb.x + tb.width_px;
    let in_band = cell
        .lines
        .iter()
        .filter(|l| l.baseline_y > tb.y && l.baseline_y < tb.y + tb.height_px)
        .count();
    assert!(in_band >= 2, "expected ≥2 cell lines beside the box, got {in_band}");
    for l in &cell.lines {
        if l.baseline_y > tb.y && l.baseline_y < tb.y + tb.height_px && !cell_has_text_line(l, "NESTEDCELL") {
            let first_x = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
            assert!(
                first_x >= box_right - 0.5,
                "cell line in the box band started x{first_x:.2}, not right of the box (x{box_right:.2})"
            );
        }
    }
    assert!(
        row.y_top + row.height_px >= tb.y + tb.height_px - 0.5,
        "row [y{:.2}, +h{:.2}] must contain the box bottom y{:.2}",
        row.y_top, row.height_px, tb.y + tb.height_px
    );
}

fn cell_has_text_line(line: &PagedLine, needle: &str) -> bool {
    line.segments
        .iter()
        .flat_map(|s| s.items.iter())
        .any(|i| i.text.contains(needle))
}

#[test]
fn cell_wrap_none_float_draws_and_excludes_nothing() {
    let viewer = layout(cell_float_nested_table_docx(false, "<wp:wrapNone/>", "1"));
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    assert_eq!(
        page.positioned_text_boxes.len(),
        1,
        "a wrapNone cell float must still be drawn"
    );
    let tb = &page.positioned_text_boxes[0];
    let row = only_row(page);
    let cell = &row.cells[0];
    // Measured in Word: a wrapNone float is laid OVER the cell's content — it
    // excludes no text and does not grow the cell.
    let under = cell.lines.iter().any(|l| {
        l.baseline_y > tb.y
            && l.baseline_y < tb.y + tb.height_px
            && l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left) < tb.x + tb.width_px - 0.5
    });
    assert!(under, "a wrapNone cell float must not push the cell's text aside");
    assert!(
        row.height_px < tb.height_px,
        "row h{:.2} must NOT grow to the wrapNone box height {:.2}",
        row.height_px, tb.height_px
    );
}

#[test]
fn cell_float_ignores_layout_in_cell() {
    // Measured in Word 16.109 (2026-11-27): layoutInCell="0" changes nothing —
    // the float keeps the cell as its position base, still wraps the cell's
    // text and still grows the cell. So the two documents must lay out alike.
    let shape = r#"<wp:wrapSquare wrapText="right"/>"#;
    let on = layout(cell_float_nested_table_docx(true, shape, "1"));
    let off = layout(cell_float_nested_table_docx(true, shape, "0"));
    let (pon, poff) = (on.pages.borrow(), off.pages.borrow());
    assert_eq!(pon.len(), poff.len(), "page count must not depend on layoutInCell");
    let (a, b) = (&pon[0].positioned_text_boxes, &poff[0].positioned_text_boxes);
    assert_eq!(a.len(), 1, "layoutInCell=1 box must be drawn");
    assert_eq!(b.len(), 1, "layoutInCell=0 box must be drawn");
    assert!(
        (a[0].x - b[0].x).abs() < 0.001 && (a[0].y - b[0].y).abs() < 0.001,
        "layoutInCell moved the float: (x{:.2}, y{:.2}) vs (x{:.2}, y{:.2})",
        a[0].x, a[0].y, b[0].x, b[0].y
    );
    let (ra, rb) = (only_row(&pon[0]), only_row(&poff[0]));
    assert!(
        (ra.height_px - rb.height_px).abs() < 0.001,
        "layoutInCell changed the row height: {:.2} vs {:.2}",
        ra.height_px, rb.height_px
    );
}

// ─── page/margin float anchored BELOW the text it overlaps ──────────────────
// An INSET (narrow) wrapping float with positionV relativeFrom="margin" has a
// cursor-independent Y pinned to the content top, but is registered only at its
// anchor paragraph. Text paragraphs laid BEFORE the anchor on the same page
// fall in the float's band and — before the bounded-reflow fix — render
// full-width UNDER the float. After: those preceding lines wrap beside it.

fn page_float_above_anchor_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in (~31% of a 6.5in content column → inset)

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault>
  <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults>
</w:styles>"#
    );

    // Margin-relative-V (pinned to content top), column-relative-H at the left,
    // wrapSquare wrapText="right". Anchored in a LATER paragraph than the text
    // it overlaps.
    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="margin"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    let mut body = String::new();
    // TWO real text paragraphs laid BEFORE the anchor — these overlap the float.
    body.push_str(&p("", &r("", &filler(0, 4))));
    body.push_str(&p("", &r("", &filler(1, 4))));
    // The anchor paragraph (registers the margin-pinned float).
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(2, 4))));
    body.push_str(
        r#"<w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="1"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn page_float_excludes_text_above_anchor() {
    let viewer = layout(page_float_above_anchor_docx());
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    assert_eq!(page.positioned_text_boxes.len(), 1, "the margin-pinned box must be drawn");
    let tb = &page.positioned_text_boxes[0];
    let box_right = tb.x + tb.width_px;
    let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);
    // EVERY body line in the float's band — including the two paragraphs laid
    // ABOVE the anchor — must start right of the box, never under it.
    let mut in_band = 0;
    for el in &page.elements {
        if let PageElement::Line(l) = el {
            if l.baseline_y > band_top && l.baseline_y < band_bottom {
                in_band += 1;
                let first_x = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                assert!(
                    first_x >= box_right - 0.5,
                    "a line at baseline_y{:.2} (in the float band) started x{first_x:.2}, not right \
                     of the box (x{box_right:.2}) — text laid above the anchor is under the float (§20.4.2.17)",
                    l.baseline_y
                );
            }
        }
    }
    assert!(in_band >= 2, "expected ≥2 in-band lines (incl. above the anchor), got {in_band}");
}

// Fixpoint RE-BASELINE (was `fullwidth_float_above_anchor_aborts_to_inert`
// = inert/overlap). A FULL-WIDTH margin-pinned float above real text is now the
// per-page fixpoint: on re-lay the float is in scope from page start, so the
// preceding real paragraph wraps BELOW it (no room beside a full-width band) —
// the old push-down cascade is structurally impossible because push-down
// happens inside normal layout where overflow_col! is legal.
//
// BEFORE (inert, pre-fixpoint): box band [96..192]; para0's 5 lines at
//   baseline_y {109.28,126.88,144.48,162.08,179.68} — ALL INSIDE the band, at
//   x_start=96 (UNDER the full-width box = the overlap). para1 at {205.28..}.
//   pages_relaid=0.
// AFTER (fixpoint live): box band [96..192] UNCHANGED; para0 pushed to
//   {205.28,222.88,240.48,258.08,275.68} — ALL BELOW band_bottom=192; para1 to
//   {301.28..371.68}. Still 1 page, box drawn once. pages_relaid=1.
// The re-baselined assertion pins the wrap invariant (no body line inside the
// band; float drawn once; bounded pages), matching the inset fixtures.

fn fullwidth_float_above_anchor_docx() -> Vec<u8> {
    // Box spans the full ~6.5in content column → spans_full_width true.
    const BOX_W_EMU: i64 = 5_943_600; // 6.5in
    const BOX_H_EMU: i64 = 914_400; // 1in

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="margin"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapTopAndBottom/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Banner.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, 4))));
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(1, 4))));
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn fullwidth_float_above_anchor_wraps_below_fixpoint() {
    // Fixpoint behaviour (was `_aborts_to_inert`): the full-width float above real
    // text now WRAPS — the preceding paragraph is pushed BELOW the band (no room
    // beside a full-width float), same class of invariant as the inset fixtures:
    // (1) bounded page count, (2) box drawn exactly once, (3) NO body line inside
    // the float band (the former overlap). See the BEFORE/AFTER dump above.
    let viewer = layout(fullwidth_float_above_anchor_docx());
    let pages = viewer.pages.borrow();
    assert!(pages.len() <= 2, "bounded pages — got {}", pages.len());
    let boxes: usize = pages.iter().map(|p| p.positioned_text_boxes.len()).sum();
    assert_eq!(boxes, 1, "the full-width box is drawn exactly once (not orphaned/duplicated)");
    // No body line's VERTICAL EXTENT may overlap the float band any more (the
    // overlap is gone). Stronger than the old baseline-in-band filter: PagedLine
    // exposes only line_height, so use the conservative box [baseline-line_height,
    // baseline]; the only sound over-inclusion is a line whose baseline sits ≥¼
    // line-height BELOW the band (a genuinely-below full-width line the up-shifted
    // box over-claims). Real ascent ≫ ¼·lh, so no true below-band line false-fails,
    // yet an edge line whose top pokes into the band is still caught.
    for page in pages.iter() {
        for tb in &page.positioned_text_boxes {
            let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);
            for el in &page.elements {
                if let PageElement::Line(l) = el {
                    let box_top = l.baseline_y - l.line_height;
                    let overlaps = box_top < band_bottom && l.baseline_y > band_top;
                    assert!(
                        !overlaps || l.baseline_y >= band_bottom + 0.25 * l.line_height,
                        "a body line (baseline_y{:.2}, lh{:.2}) VERTICALLY OVERLAPS the full-width \
                         band [{band_top:.2}..{band_bottom:.2}] — the fixpoint failed to push it below",
                        l.baseline_y, l.line_height
                    );
                }
            }
        }
    }
    // The fixpoint fired (re-laid the page once) to achieve the wrap.
    assert_eq!(viewer.layout_stats().pages_relaid, 1, "one batched re-lay pushed the text below");
}

// CASCADE GUARD: a TALL, wide-ish INSET float (thin side strip) pinned near the
// content top, with a preceding paragraph whose first token is WIDER than the
// strip. The replay's clear_below_floats would push that text down to the float
// bottom (near the page bottom) and overflow — firing overflow_col! mid-replay
// (the cascade) unless the fits-guard models clear_below_floats. The fix makes
// the guard faithful, so this aborts-to-inert (or wraps within the page): either
// way ONE page, no cascade, the float still drawn on its page.

fn tall_inset_float_no_cascade_docx() -> Vec<u8> {
    const BOX_W_EMU: i64 = 5_029_200; // 5.5in of a 6.5in column → ~1in right strip
    const BOX_H_EMU: i64 = 7_772_400; // 8.5in of a 9in content area → near bottom

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="margin"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Tall.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    let mut body = String::new();
    // Preceding paragraph: a long single token (wider than the ~1in strip) + more
    // words → multiple lines that, pushed below an 8.5in float, overflow.
    body.push_str(&p("", &r("",
        "Supercalifragilisticexpialidociousantidisestablishmentarianism and then several \
         more words follow here to make this paragraph span multiple lines of body text.")));
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(1, 4))));
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn tall_inset_float_does_not_cascade() {
    // The clear_below_floats-fires regime (first token wider than the side strip).
    // The faithful fits-guard models that clear step, so it either aborts-to-inert
    // or wraps-within-page — never a mid-replay overflow_col! that clears
    // page_floats and ORPHANS/duplicates the float. A tall float legitimately
    // pushes the anchor's text to a 2nd page, so we assert the robust invariant:
    // no panic, the float drawn EXACTLY ONCE total, and a bounded page count
    // (a cascade explosion or orphan would break one of these).
    let viewer = layout(tall_inset_float_no_cascade_docx());
    let pages = viewer.pages.borrow();
    let boxes: usize = pages.iter().map(|p| p.positioned_text_boxes.len()).sum();
    assert_eq!(boxes, 1, "the float must be drawn exactly once (not orphaned/duplicated)");
    assert!(pages.len() <= 2, "no cascade explosion — got {} pages", pages.len());
}

// ─── fixpoint fire fixtures ─────────────────────────────────────────────────
// Shared builder: an anchored wrapping text box (wps) at (h_rel,h_off)/(v_rel,
// v_off) sized cx×cy with the given wrap element, plus a "TB" caption.
fn tbox(h_rel: &str, h_off: i64, v_rel: &str, v_off: i64, cx: i64, cy: i64, wrap: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="{h_rel}"><wp:posOffset>{h_off}</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="{v_rel}"><wp:posOffset>{v_off}</wp:posOffset></wp:positionV>
  <wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>
  {wrap}
  <wp:docPr id="1" name="TB"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
      <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">TB.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    )
}

// Wrap a body (which supplies its OWN sectPr) in a full wps-namespaced docx.
fn wps_docx(body: &str) -> Vec<u8> {
    wps_docx_hdr(body, None)
}

/// `wps_docx` with an optional default header part, which the body's `sectPr`
/// references as `rId2`.
fn wps_docx_hdr(body: &str, header: Option<&str>) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#);
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#);
    // A header part only when one was asked for, so the no-header docx bytes
    // (and every oracle hash taken over them) stay exactly as they were.
    let hdr_type = header.map_or("", |_|
        r#"<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>"#);
    let content_types = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>{hdr_type}</Types>"#);
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let hdr_rel = header.map_or("", |_|
        r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#);
    let doc_rels = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>{hdr_rel}</Relationships>"#);
    let mut parts: Vec<(&str, Vec<u8>)> = vec![
        ("[Content_Types].xml", content_types.into_bytes()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.into_bytes()),
        ("word/styles.xml", styles.into_bytes()),
    ];
    if let Some(h) = header {
        parts.push(("word/header1.xml", h.as_bytes().to_vec()));
    }
    build_docx(&parts)
}

const SECT_1COL: &str = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#;

// (1) PAGE-relative (not just margin) inset float over two preceding paras.
// Proves the fixpoint's trigger class includes positionV relativeFrom="page".
fn page_relative_inset_wraps_docx() -> Vec<u8> {
    const BOX: i64 = 1_828_800; // 2in inset (of 6.5in column)
    const V: i64 = 1_600_200;   // ~1.75in from PAGE top → band overlaps content top (margin 1in)
    let tb = tbox("column", 0, "page", V, BOX, BOX, r#"<wp:wrapSquare wrapText="right"/>"#);
    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, 4))));
    body.push_str(&p("", &r("", &filler(1, 4))));
    body.push_str(&format!("<w:p>{tb}{}</w:p>", r("", &filler(2, 4))));
    body.push_str(SECT_1COL);
    wps_docx(&body)
}

#[test]
fn page_relative_inset_wraps() {
    let viewer = layout(page_relative_inset_wraps_docx());
    let pages = viewer.pages.borrow();
    let page = &pages[0];
    assert_eq!(page.positioned_text_boxes.len(), 1, "the page-pinned box is drawn once");
    let tb = &page.positioned_text_boxes[0];
    let box_right = tb.x + tb.width_px;
    let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);
    let mut in_band = 0;
    for el in &page.elements {
        if let PageElement::Line(l) = el {
            // VERTICAL-EXTENT overlap (conservative [baseline-line_height, baseline]
            // box) instead of a baseline-in-band filter — closes the edge-line gap.
            let box_top = l.baseline_y - l.line_height;
            if box_top < band_bottom && l.baseline_y > band_top {
                let fx = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                // Either the line cleared the box, or it is genuinely below the band
                // (baseline ≥ ¼·lh past band_bottom — the conservative box's only
                // sound over-inclusion). Edge lines just below band_bottom cannot
                // take the escape and are held to x_start ≥ box_right.
                let below_band = l.baseline_y >= band_bottom + 0.25 * l.line_height;
                assert!(fx >= box_right - 0.5 || below_band,
                    "line at y{:.2} (lh{:.2}) vertically overlaps the band but started x{fx:.2}, \
                     not right of the box (x{box_right:.2}) — a PAGE-relative float did not \
                     enter the fixpoint", l.baseline_y, l.line_height);
                if l.baseline_y < band_bottom { in_band += 1; }
            }
        }
    }
    assert!(in_band >= 2, "expected ≥2 in-band lines (page-V arms the fixpoint), got {in_band}");
    assert!(viewer.layout_stats().pages_relaid >= 1, "the page-relative float must re-lay the page");
}

// (2a) MULTI-COLUMN, DEEP col-0 → CASCADE-TO-DEMOTION. A page-relative inset
// float over column-0's x-band, anchored in a column-1 paragraph. Column 0 is
// FULL (5×6 + 3×2 sentences) so narrowing it around the box cascades the col-1
// anchor off the page — the fixpoint legitimately DEMOTES (follow-the-anchor):
// a full 2-column page with a col-1 anchor over a full col-0 cannot side-wrap
// without pushing its own anchor. This fixture PINS that cascade outcome; the
// CLEAN cross-column exclusion (no demotion) is the SHALLOW fixture (2b).
fn multicol_page_float_cascade_docx() -> Vec<u8> {
    const BOX: i64 = 1_371_600; // 1.5in wide, sits in column 0's left x-band
    const V: i64 = 1_600_200;   // 1.75in from PAGE top → over column-0 content
    // Float H at page offset 1in → inside column 0's x-band (left ~3.4in half).
    let tb = tbox("page", 914_400, "page", V, BOX, BOX, r#"<wp:wrapSquare wrapText="right"/>"#);
    let mut body = String::new();
    // Five 6-sentence paras fill column 0 top-to-bottom (its text spans the float's
    // 1.75in..3.25in band). Three small paras then sit atop column 1 so the anchor
    // lands DEEP in column 1 (content above it there) — the cross-column detection
    // the PAGE-scoped block_tops + page tier make visible.
    for i in 0..5 { body.push_str(&p("", &r("", &filler(i, 6)))); }
    for i in 5..8 { body.push_str(&p("", &r("", &filler(i, 2)))); }
    body.push_str(&format!("<w:p>{tb}{}</w:p>", r("", &filler(8, 2))));
    body.push_str(r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720"/></w:sectPr>"#);
    wps_docx(&body)
}

#[test]
fn multicol_page_float_cascades_to_demotion() {
    // The CROSS-COLUMN FIRE, DEEP case: a page float anchored in column 1 whose
    // band sits over column-0 text (laid BEFORE the anchor, in the other column).
    // The fixpoint page tier (persists across the column advance) + PAGE-scoped
    // block_tops make that overlap VISIBLE to seal_page — it fires and re-lays.
    // Column 0 is FULL, so pre-registering the float cascades the col-1 anchor off
    // the page and the fixpoint DEMOTES (follow-the-anchor). We pin that exact
    // outcome: detected, ≥1 demotion, single draw, bounded re-lays.
    let viewer = layout(multicol_page_float_cascade_docx());
    let pages = viewer.pages.borrow();
    let boxes: usize = pages.iter().map(|p| p.positioned_text_boxes.len()).sum();
    assert_eq!(boxes, 1, "the page float is drawn exactly once across columns");
    let stats = viewer.layout_stats();
    assert!(stats.violations_detected >= 1,
        "the cross-column overlap must be DETECTED (page-scoped block_tops + page tier)");
    assert!(stats.pages_relaid >= 1, "the page float must re-lay its page");
    assert!(stats.floats_demoted >= 1,
        "a FULL col-0 cascades the col-1 anchor off-page → the float must demote");
    let pages_n = pages.len() as u32;
    assert!(stats.pages_relaid <= 3 * pages_n + 1,
        "re-lays stay within the per-page fixpoint bound (got {})", stats.pages_relaid);
}

// (2b) MULTI-COLUMN, SHALLOW col-0 → CLEAN CROSS-COLUMN EXCLUSION. Column 0 is
// filled just enough to (i) reach into the float's 1.75in..3.25in band and (ii)
// spill the anchor paragraph into column 1, but column 1 is otherwise EMPTY, so
// pre-registering the float never pushes the anchor off the page — the fixpoint
// EXCLUDES rather than demotes. This witnesses the headline feature: col-0 text
// laid BEFORE a col-1-anchored page float is pushed OUT of the float's x-band.
//
// (There is no column-break element in the engine, so col-0 must FILL for the
// anchor to reach col-1; "shallow" here means shallow relative to the deep
// cascade fixture — col-1 carries only the short anchor, giving ~9in of slack so
// the exclusion's extra lines cannot cascade the anchor off-page.)
fn multicol_page_float_shallow_docx() -> Vec<u8> {
    const BOX: i64 = 1_371_600; // 1.5in wide, in column 0's left x-band [1in..2.5in]
    const V: i64 = 1_600_200;   // 1.75in from PAGE top → band [1.75in..3.25in]
    let tb = tbox("page", 914_400, "page", V, BOX, BOX, r#"<wp:wrapSquare wrapText="right"/>"#);
    let mut body = String::new();
    // Fill column 0 (six 4-sentence paras ≈ one full 9in column) so the anchor
    // paragraph spills to column 1's TOP; nothing follows it, so column 1 keeps
    // ~9in of slack. Paras 0..1 span the float's band → in-band col-0 lines exist.
    for i in 0..6 { body.push_str(&p("", &r("", &filler(i, 4)))); }
    body.push_str(&format!("<w:p>{tb}{}</w:p>", r("", &filler(6, 2))));
    body.push_str(r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720"/></w:sectPr>"#);
    wps_docx(&body)
}

#[test]
fn multicol_page_float_excludes_other_column() {
    // THE HEADLINE FEATURE: a page float anchored in column 1 whose band sits over
    // column-0 text pushes that col-0 text OUT of the float's x-band — a CLEAN
    // cross-column win with NO demotion (col-1 has slack, so the anchor stays on
    // the page). Only the page tier (persists across the column advance) can
    // deliver this.
    let viewer = layout(multicol_page_float_shallow_docx());
    let pages = viewer.pages.borrow();
    let stats = viewer.layout_stats();
    let boxes: usize = pages.iter().map(|p| p.positioned_text_boxes.len()).sum();
    assert_eq!(boxes, 1, "the page float is drawn exactly once across columns");
    assert_eq!(stats.floats_demoted, 0, "the CLEAN cross-column win must NOT demote");
    assert!(stats.pages_relaid >= 1, "the page float must re-lay its page to exclude col-0");
    // Locate the box and its x-band. Column 1 starts at 4.5in = 432px; a col-0
    // line has x_start well left of that. The box occupies [1in..2.5in] = [96..240].
    let box_tb = pages.iter().flat_map(|p| p.positioned_text_boxes.iter()).next().expect("box drawn");
    let box_right = box_tb.x + box_tb.width_px;
    let (band_top, band_bottom) = (box_tb.y, box_tb.y + box_tb.height_px);
    const COL1_LEFT_PX: f64 = 432.0; // 4.5in
    let mut pushed = 0;
    for page in pages.iter() {
        for el in &page.elements {
            if let PageElement::Line(l) = el {
                let fx = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                let is_col0 = fx < COL1_LEFT_PX;
                // VERTICAL-EXTENT overlap (conservative [baseline-line_height,
                // baseline] box); ¼·lh below-band escape exempts genuinely-below
                // full-width lines (see the inset fixture).
                let box_top = l.baseline_y - l.line_height;
                let overlaps = box_top < band_bottom && l.baseline_y > band_top;
                if is_col0 && overlaps {
                    let below_band = l.baseline_y >= band_bottom + 0.25 * l.line_height;
                    assert!(fx >= box_right - 0.5 || below_band,
                        "col-0 line at y{:.2} (lh{:.2}) intersects the float band but started \
                         x{fx:.2}, not right of the box (x{box_right:.2}) — col-0 text was NOT \
                         pushed out of the float's x-band", l.baseline_y, l.line_height);
                    if fx >= box_right - 0.5 && l.baseline_y < band_bottom { pushed += 1; }
                }
            }
        }
    }
    assert!(pushed >= 1,
        "expected ≥1 col-0 line pushed out of the float's x-band (the cross-column win), got {pushed}");
}

// (3) TWO page floats on the SAME page: witnesses the BATCHED union (one bounded
// set of re-lays, not two independent rollback storms).
fn two_page_floats_docx() -> Vec<u8> {
    const BOX: i64 = 1_828_800; // 2in inset
    let tb_a = tbox("column", 0, "page", 1_600_200, BOX, BOX, r#"<wp:wrapSquare wrapText="right"/>"#);
    let tb_b = tbox("column", 0, "page", 3_886_200, BOX, BOX, r#"<wp:wrapSquare wrapText="right"/>"#); // ~4.25in
    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, 4))));
    body.push_str(&format!("<w:p>{tb_a}{}</w:p>", r("", &filler(1, 4))));
    for i in 2..6 { body.push_str(&p("", &r("", &filler(i, 4)))); }
    body.push_str(&format!("<w:p>{tb_b}{}</w:p>", r("", &filler(6, 4))));
    body.push_str(SECT_1COL);
    wps_docx(&body)
}

#[test]
fn two_page_floats_same_page() {
    let viewer = layout(two_page_floats_docx());
    let pages = viewer.pages.borrow();
    let boxes: usize = pages.iter().map(|p| p.positioned_text_boxes.len()).sum();
    assert_eq!(boxes, 2, "both page floats drawn exactly once");
    // CO-RESIDENCY: both floats live on the SAME page, so this fixture actually
    // witnesses the BATCHED-union single-page relay (not two independent
    // single-float relays on two pages).
    assert_eq!(pages.len(), 1, "both page floats must be co-resident on one page");
    assert_eq!(pages[0].positioned_text_boxes.len(), 2, "both boxes on the same page");
    // Every band-overlapping line clears its own box (vertical-extent overlap via
    // the conservative [baseline-line_height, baseline] box; the ¼·lh below-band
    // escape exempts only genuinely-below full-width lines — see the inset fixture).
    for page in pages.iter() {
        for tb in &page.positioned_text_boxes {
            let br = tb.x + tb.width_px;
            let (bt, bb) = (tb.y, tb.y + tb.height_px);
            for el in &page.elements {
                if let PageElement::Line(l) = el {
                    let box_top = l.baseline_y - l.line_height;
                    if box_top < bb && l.baseline_y > bt {
                        let fx = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                        let below_band = l.baseline_y >= bb + 0.25 * l.line_height;
                        assert!(fx >= br - 0.5 || below_band,
                            "band-overlapping line y{:.2} (lh{:.2}) x{fx:.2} under box (right {br:.2})",
                            l.baseline_y, l.line_height);
                    }
                }
            }
        }
    }
    let n = 2u32; // two floats
    let pages_n = pages.len() as u32;
    assert!(viewer.layout_stats().pages_relaid <= 2 * pages_n + n,
        "batched union: pages_relaid {} exceeds 2*{pages_n}+{n}", viewer.layout_stats().pages_relaid);
}

// (4) OVER-TALL page float: pre-registering it pushes its own anchor off the page,
// so the demotion path (follow the anchor) fires. Asserts floats_demoted and that
// the float lands on its anchor's page (final float page == final anchor page).
fn overtall_page_float_docx() -> Vec<u8> {
    const BOXW: i64 = 5_943_600; // 6.5in — FULL width: no room to wrap beside
    const BOXH: i64 = 7_772_400; // 8.5in — near the full content area
    const V: i64 = 457_200;      // 0.5in from PAGE top → band [0.5in..9in]
    // A full-width 8.5in float pinned near the top: on re-lay every block wraps
    // BELOW it (only ~0.5in left under the band), so pre-registering it pushes the
    // anchor's own paragraph off the page → the follow-the-anchor demotion fires.
    let tb = tbox("column", 0, "page", V, BOXW, BOXH, r#"<wp:wrapSquare wrapText="left"/>"#);
    let mut body = String::new();
    for i in 0..24 { body.push_str(&p("", &r("", &filler(i, 6)))); }
    body.push_str(&format!("<w:p>{tb}{}</w:p>", r("", &filler(24, 6))));
    body.push_str(SECT_1COL);
    wps_docx(&body)
}

#[test]
fn overtall_page_float_demotes() {
    let viewer = layout(overtall_page_float_docx());
    let stats = viewer.layout_stats();
    assert_eq!(stats.floats_demoted, 1, "the over-tall float must demote exactly once");
    // Float drawn exactly once, on the SAME page its anchor paragraph starts on.
    let pages = viewer.pages.borrow();
    let boxes: usize = pages.iter().map(|p| p.positioned_text_boxes.len()).sum();
    assert_eq!(boxes, 1, "demoted float drawn exactly once");
    let box_page = pages.iter().position(|p| !p.positioned_text_boxes.is_empty())
        .expect("box drawn somewhere");
    // PIN "final float page == final anchor page": the anchor paragraph is
    // filler(24, 6), whose text includes S[4] ("Headers and footers occupy their
    // reserved bands..."). The demoted float follows its anchor, so that exact
    // text must appear on the box's page — strictly stronger than "box page has
    // any body lines".
    let anchor_seg = "Headers and footers occupy their reserved bands";
    assert!(filler(24, 6).contains(anchor_seg), "sanity: anchor filler must contain the probe segment");
    let box_page_text: String = pages[box_page].elements.iter()
        .filter_map(|el| if let PageElement::Line(l) = el { Some(line_text(l)) } else { None })
        .collect::<Vec<_>>().join(" ");
    assert!(box_page_text.contains(anchor_seg),
        "the demoted float's page must carry its anchor paragraph's text \
         (final float page == anchor page)");
}

// ─── violation-detector precision/recall battery ─────────────────────────────
// The seal-time detector (lib.rs `seal_page`) must FIRE on exactly the
// cursor-independent floats whose frozen band overlaps content emitted above
// their anchor — the class the fixpoint rolls back — and stay SILENT
// on everything else. Precision/recall is validated against a LABELED battery
// below (EXPECT_FIRE with the expected FloatIds vs EXPECT_SILENT). A mismatch
// is a REAL detector bug (bad recall from reading post-repair pixels is the
// likely one) — fix the predicate, never relabel a fixture.

// STRONG precision witness: earlier content EXISTS (blocks 0,1) and the
// page-pinned float sits genuinely BELOW its anchor (band 5..7in, anchor top
// ~2.8in) — exercises the y-comparison step, not merely "anchor is first
// block". Arms the gate (page-relative wrapSquare ⇒ checkpoints_captured>0, a
// REAL negative) yet the frozen band is below anchor_top ⇒ overlaps_band false
// ⇒ SILENT.
fn page_float_below_anchor_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in inset
    const PAGE_V_EMU: i64 = 4_572_000; // 5in from PAGE top → band 5..7in
    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="page"><wp:posOffset>{PAGE_V_EMU}</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Below.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );
    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, 4))));
    body.push_str(&p("", &r("", &filler(1, 4))));
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(2, 4))));
    perf_docx(&body)
}

// A page-relative box with <wp:wrapNone/> (a watermark-class float): excluded
// by doc_has_page_margin_wrap_float (the WrapMode::None filter) AND never
// registered into scope.column_floats ⇒ gate-false ⇒ SILENT.
fn wrapnone_page_float_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800;
    const PAGE_V_EMU: i64 = 2_743_200; // 3in from page top
    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="1" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="page"><wp:posOffset>{PAGE_V_EMU}</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapNone/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">WM.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );
    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, 4))));
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(1, 4))));
    perf_docx(&body)
}

#[test]
fn page_float_below_anchor_is_a_real_negative() {
    // The gate is ARMED (page-relative wrapSquare ⇒ checkpoints captured), so
    // SILENT here proves the y-comparison, not a gate-false accident.
    let viewer = layout(page_float_below_anchor_docx());
    assert!(viewer.violation_log.borrow().is_empty(),
        "a page float BELOW its anchor must not fire (band is below anchor_top)");
    assert!(viewer.layout_stats().checkpoints_captured > 0,
        "page-relative float must arm the gate — else this is a gate-false, not a real negative");
}

#[cfg(test)]
enum Expect { Fire(Vec<(usize, Vec<super::FloatId>)>), Silent }

fn fid(b: usize, k: super::AnchorKind, w: usize) -> super::FloatId {
    super::FloatId { section_idx: 0, block_idx: b, kind: k, within_idx: w }
}

#[test]
fn violation_detector_precision_recall() {
    use super::AnchorKind::TextBox;
    let battery: Vec<(&str, fn() -> Vec<u8>, Expect)> = vec![
        ("page_float_excludes_text_above_anchor", page_float_above_anchor_docx,
            Expect::Fire(vec![(0, vec![fid(2, TextBox, 0)])])),
        // THE CRUX: the detector MUST fire on the Block-4-abort full-width case
        // (post-repair pixels look clean; the structural predicate does not).
        ("fullwidth_float_above_anchor_aborts_to_inert", fullwidth_float_above_anchor_docx,
            Expect::Fire(vec![(0, vec![fid(1, TextBox, 0)])])),
        ("tall_inset_float_does_not_cascade", tall_inset_float_no_cascade_docx,
            Expect::Fire(vec![(0, vec![fid(1, TextBox, 0)])])),
        ("page_float_below_anchor", page_float_below_anchor_docx, Expect::Silent),
        ("wrapnone_page_float", wrapnone_page_float_docx, Expect::Silent),
        ("float_free", (|| perf_docx(&perf_float_free_body(40))) as fn() -> Vec<u8>, Expect::Silent),
        ("paragraph_float_heavy", (|| perf_docx(&perf_float_heavy_body(40))) as fn() -> Vec<u8>, Expect::Silent),
    ];
    for (name, build, expect) in battery {
        let viewer = layout(build());
        let mut got: Vec<(usize, Vec<super::FloatId>)> = viewer.violation_log.borrow().iter()
            .map(|(p, fs)| { let mut v = fs.clone(); v.sort(); (*p, v) }).collect();
        got.sort_by_key(|(p, _)| *p);
        let vd = viewer.layout_stats().violations_detected;
        match expect {
            Expect::Silent => assert!(got.is_empty() && vd == 0,
                "{name}: expected SILENT, got {got:?} (violations_detected={vd})"),
            Expect::Fire(mut want) => {
                for (_, v) in want.iter_mut() { v.sort(); }
                want.sort_by_key(|(p, _)| *p);
                assert_eq!(got, want, "{name}: violation set mismatch");
                assert_eq!(vd, want.len() as u32,
                    "{name}: violations_detected {vd} != {} firing pages", want.len());
            }
        }
    }
}

// ─── comments (Word comments: anchors and metadata) ──────────────────────────
// Builds a docx with two comment ranges (distinct authors) + a word/comments.xml
// part, lays it out natively, and asserts `resolve_comments()` joins each
// comment's metadata to its range-start {page, y}. Guards the wml-comments
// feature (date/initials), the CommentRangeStart → synthetic-anchor stamp, the
// bookmark_position-style page-walk, the multi-paragraph body join, and document
// order. Sibling of the wasm `comments()` accessor, which is the JS envelope
// over this exact `resolve_comments()`.

fn comments_oracle_docx() -> Vec<u8> {
    // Comment 0 (Ada) flags the opening sentence; comment 1 (Grace) flags a span
    // several paragraphs later and carries a two-paragraph body; comments 2 + 3
    // exercise OVERLAPPING shared-endpoint ranges (the find-all-hits /
    // stacking path); comment 4 is a TABLE-CELL comment (highlight parity via the
    // cell-line walk). The range spanned by comment 0 also CROSSES a paragraph
    // boundary (start in para 1, end in para 2) to exercise the cross-paragraph
    // open-id carrier.
    let mut body = String::new();
    // Comment 0 opens here and closes in the NEXT paragraph (cross-paragraph span).
    body.push_str(&format!(
        "<w:p>{}{}</w:p>",
        r#"<w:commentRangeStart w:id="0"/>"#,
        r("", "This opening sentence is under review."),
    ));
    body.push_str(&format!(
        "<w:p>{}{}{}</w:p>",
        r("", "It continues into a second paragraph "),
        r#"<w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r>"#,
        r("", "and then runs on uncommented."),
    ));
    body.push_str(&p("", &r("", &filler(1, 4))));
    body.push_str(&p("", &r("", &filler(2, 4))));
    body.push_str(&format!(
        "<w:p>{}{}{}{}</w:p>",
        r("", "Earlier text, then "),
        r#"<w:commentRangeStart w:id="1"/>"#,
        r("", "a span flagged by the second reviewer") + r#"<w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r>"#,
        r("", ", then trailing text."),
    ));
    // Overlapping shared-endpoint ranges: comment 2 covers "alpha beta"; comment 3
    // opens INSIDE it (before "beta") and extends past it through "gamma". The
    // "beta" run is covered by BOTH → its own {2,3} rect between the {2}-only and
    // {3}-only rects (the stacking case the accessor must split).
    body.push_str(&format!(
        "<w:p>{}{}{}{}{}{}{}{}</w:p>",
        r#"<w:commentRangeStart w:id="2"/>"#,
        r("", "alpha "),
        r#"<w:commentRangeStart w:id="3"/>"#,
        r("", "beta "),
        r#"<w:commentRangeEnd w:id="2"/><w:r><w:commentReference w:id="2"/></w:r>"#,
        r("", "gamma"),
        r#"<w:commentRangeEnd w:id="3"/><w:r><w:commentReference w:id="3"/></w:r>"#,
        r("", " delta."),
    ));
    // Table-cell comment (comment 4): the range lives entirely inside one cell.
    body.push_str(r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="4680"/><w:gridCol w:w="4680"/></w:tblGrid>"#);
    body.push_str("<w:tr>");
    body.push_str(&format!(
        "<w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr><w:p>{}{}{}</w:p></w:tc>",
        r#"<w:commentRangeStart w:id="4"/>"#,
        r("", "Commented cell text"),
        r#"<w:commentRangeEnd w:id="4"/><w:r><w:commentReference w:id="4"/></w:r>"#,
    ));
    body.push_str(&format!("<w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr>{}</w:tc>", p("", &r("", "Plain neighbour cell"))));
    body.push_str("</w:tr></w:tbl>");
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );

    let comments = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:comments {W_NS}>
  <w:comment w:id="0" w:author="Ada Lovelace" w:date="2026-06-01T10:15:00Z" w:initials="AL">
    <w:p><w:r><w:t xml:space="preserve">This opening sentence could be punchier.</w:t></w:r></w:p>
  </w:comment>
  <w:comment w:id="1" w:author="Grace Hopper" w:date="2026-06-02T14:30:00Z" w:initials="GH">
    <w:p><w:r><w:t xml:space="preserve">Good point in the middle here.</w:t></w:r></w:p>
    <w:p><w:r><w:t xml:space="preserve">Second paragraph of the same comment.</w:t></w:r></w:p>
  </w:comment>
  <w:comment w:id="2" w:author="Ada Lovelace" w:date="2026-06-03T09:00:00Z" w:initials="AL">
    <w:p><w:r><w:t xml:space="preserve">Outer of the overlapping pair.</w:t></w:r></w:p>
  </w:comment>
  <w:comment w:id="3" w:author="Grace Hopper" w:date="2026-06-03T09:05:00Z" w:initials="GH">
    <w:p><w:r><w:t xml:space="preserve">Inner of the overlapping pair.</w:t></w:r></w:p>
  </w:comment>
  <w:comment w:id="4" w:author="Ada Lovelace" w:date="2026-06-04T11:00:00Z" w:initials="AL">
    <w:p><w:r><w:t xml:space="preserve">A comment anchored inside a table cell.</w:t></w:r></w:p>
  </w:comment>
</w:comments>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/comments.xml", comments),
    ])
}

#[test]
fn comments_join_metadata_to_range_start_position() {
    let viewer = layout(comments_oracle_docx());
    let resolved = viewer.resolve_comments();

    assert_eq!(resolved.len(), 5, "all five comment ranges should resolve");

    // Document order: Ada's comment (id 0) first, Grace's (id 1) second.
    let (ada, ada_page, ada_y) = &resolved[0];
    assert_eq!(ada.id, 0);
    assert_eq!(ada.author, "Ada Lovelace");
    assert_eq!(ada.date.as_deref(), Some("2026-06-01T10:15:00Z"));
    assert_eq!(ada.initials.as_deref(), Some("AL"));
    assert_eq!(ada.text, "This opening sentence could be punchier.");
    assert_eq!(*ada_page, 0);

    let (grace, _grace_page, grace_y) = &resolved[1];
    assert_eq!(grace.id, 1);
    assert_eq!(grace.author, "Grace Hopper");
    assert_eq!(grace.initials.as_deref(), Some("GH"));
    // Multi-paragraph body joins with '\n'.
    assert_eq!(
        grace.text,
        "Good point in the middle here.\nSecond paragraph of the same comment."
    );

    // The two range starts are on different lines: Grace's is below Ada's.
    assert!(
        *grace_y > *ada_y,
        "second comment anchorY ({grace_y:.1}) should be below first ({ada_y:.1})"
    );
}

/// `collect_comment_rects` is the post-layout pairing/overlap accessor.
/// Walk every page's rects and assert: (1) id-pairing — each range yields rects
/// carrying exactly its id; (2) cross-paragraph span — comment 0's range yields
/// rects on >1 distinct line (the start is in one paragraph, the end in the
/// next); (3) overlap → distinct id-sets — the {2,3} region is its own rect,
/// flanked by {2}-only and {3}-only rects; (4) table-cell parity — comment 4
/// (entirely inside a cell) still yields a rect; (5) the per-author colour maps
/// (id 2/Ada vs id 3/Grace differ).
#[test]
fn comment_rects_pair_overlap_and_walk_table_cells() {
    let viewer = layout(comments_oracle_docx());
    let pages = viewer.pages.borrow();
    // Flatten every page's rects (page index carried for the cross-paragraph
    // assertion, though all content here fits one page).
    let mut rects: Vec<super::CommentRect> = Vec::new();
    for page in pages.iter() {
        rects.extend(viewer.collect_comment_rects(page));
    }

    let with_ids = |ids: &[i64]| rects.iter().filter(move |r| r.ids == ids).count();
    let any_with = |id: i64| rects.iter().filter(move |r| r.ids.contains(&id)).count();

    // Every range produced at least one rect.
    for id in 0..=4 {
        assert!(any_with(id) > 0, "comment {id} should yield >=1 highlight rect");
    }

    // (2) Cross-paragraph span: comment 0's rects sit on >1 distinct y.
    let ys_0: std::collections::BTreeSet<i64> = rects
        .iter()
        .filter(|r| r.ids == [0])
        .map(|r| (r.y * 100.0) as i64)
        .collect();
    assert!(
        ys_0.len() >= 2,
        "comment 0 spans two paragraphs → rects on >=2 lines, got {}",
        ys_0.len()
    );

    // (3) Overlap: the shared region carries BOTH ids as its own rect, and the
    // {2}-only and {3}-only flanks each exist.
    assert!(with_ids(&[2]) >= 1, "comment 2 should have a {{2}}-only rect (alpha)");
    assert!(with_ids(&[3]) >= 1, "comment 3 should have a {{3}}-only rect (gamma)");
    assert!(
        with_ids(&[2, 3]) >= 1,
        "the overlap region (beta) should be its own {{2,3}} rect — got rects: {:?}",
        rects.iter().map(|r| r.ids.clone()).collect::<Vec<_>>()
    );

    // (4) Table-cell parity: comment 4 lives entirely inside a cell line; the
    // cell-line walk must still surface it.
    assert!(with_ids(&[4]) >= 1, "table-cell comment 4 should yield a rect");

    // (5) Per-author colour suggestion differs across authors (Ada id 2 vs
    // Grace id 3) and is non-empty.
    let color_for = |ids: &[i64]| rects.iter().find(|r| r.ids == ids).map(|r| r.color);
    let c2 = color_for(&[2]).expect("id-2 rect");
    let c3 = color_for(&[3]).expect("id-3 rect");
    assert!(c2.starts_with('#') && c3.starts_with('#'), "colours are #rrggbb");
    assert_ne!(c2, c3, "different authors → different colour suggestion");

    // Every rect has positive extent (no zero-width/-height highlights leak out).
    for r in &rects {
        assert!(r.w > 0.0 && r.h > 0.0, "degenerate rect {:?}", (r.x, r.y, r.w, r.h));
    }
}

// ─── row split across page breaks (§17.4.6/§17.4.7) ──────────────────────────
// A single-section single-column doc with: a short control row; a 2-cell row
// whose first cell holds ~60 paragraphs (far taller than one Letter content
// area) so it MUST split across >2 pages; and a cantSplit row of ~25 lines that
// must be pushed WHOLE to a fresh page. Asserts the splittable row fragments
// across pages with deferred bottom / repeated top+side borders, and the
// cantSplit row is never fragmented.

fn row_split_docx() -> Vec<u8> {
    let borders = r#"<w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders>"#;
    let mut body = String::new();
    body.push_str(&format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/>{borders}</w:tblPr><w:tblGrid><w:gridCol w:w="4680"/><w:gridCol w:w="4680"/></w:tblGrid>"#
    ));
    // Row A — control (one line per cell).
    body.push_str(&format!(
        "<w:tr><w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr>{}</w:tc><w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr>{}</w:tc></w:tr>",
        p("", &r("", "Header L")), p("", &r("", "Header R")),
    ));
    // Row B — MUST split: ~120 short paragraphs in the (shaded) left cell, far
    // taller than two Letter content areas, so it spans >2 pages and exercises
    // the multi-page continuation loop.
    let mut tall = String::new();
    for k in 0..120 {
        tall.push_str(&p("", &r("", &format!("Line {k} of the tall splittable cell"))));
    }
    body.push_str(&format!(
        "<w:tr><w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"FDE9D9\"/></w:tcPr>{}</w:tc><w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr>{}</w:tc></w:tr>",
        tall, p("", &r("", "right side of tall row")),
    ));
    // Row C — cantSplit, ~25 lines: tall enough to need a fresh page but never
    // fragmented.
    let mut cant = String::new();
    for k in 0..25 {
        cant.push_str(&p("", &r("", &format!("CantSplit line {k}"))));
    }
    body.push_str(&format!(
        "<w:tr><w:trPr><w:cantSplit/></w:trPr><w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr>{}</w:tc><w:tc><w:tcPr><w:tcW w:w=\"4680\" w:type=\"dxa\"/></w:tcPr>{}</w:tc></w:tr>",
        cant, p("", &r("", "cantSplit right")),
    ));
    body.push_str("</w:tbl>");
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    // docDefaults pin the run font to Arimo (a sha-pinned test font), so native
    // measurement never reaches a JS font-shaping import.
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#.to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#.to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

#[test]
fn row_split_across_page_breaks() {
    use super::wml::page::PageElement;
    let viewer = layout(row_split_docx());
    let pages = viewer.pages.borrow();
    assert!(pages.len() >= 3, "tall split row should span >2 pages (got {})", pages.len());

    // Collect every table-row fragment in page order, tagging its page index.
    let mut frags: Vec<(usize, &super::wml::page::PagedTableRow)> = Vec::new();
    for (pi, page) in pages.iter().enumerate() {
        for el in &page.elements {
            if let PageElement::TableRow(r) = el {
                frags.push((pi, r));
            }
        }
    }
    assert!(frags.len() >= 4, "expected control + ≥2 split fragments + cantSplit (got {})", frags.len());

    // The tall splittable row's fragments are the ones whose left (shaded) cell
    // carries the FDE9D9 fill. They must span ≥2 distinct pages, repeat the fill
    // on every fragment, defer the bottom border (None) on all but the last
    // fragment, and drop the top border (None) on all but the first.
    let shaded: Vec<&(usize, &super::wml::page::PagedTableRow)> = frags.iter()
        .filter(|(_, r)| r.cells.first().and_then(|c| c.fill_color.as_deref()) == Some("#FDE9D9"))
        .collect();
    assert!(shaded.len() >= 2, "tall row did not split (got {} shaded fragments)", shaded.len());
    let split_pages: std::collections::BTreeSet<usize> = shaded.iter().map(|(pi, _)| *pi).collect();
    assert!(split_pages.len() >= 2, "split fragments share one page — no real break");

    let last = shaded.len() - 1;
    for (i, (_, r)) in shaded.iter().enumerate() {
        let lc = &r.cells[0];
        assert_eq!(lc.fill_color.as_deref(), Some("#FDE9D9"), "fill must repeat on every fragment");
        // Left/right side borders repeat on every fragment.
        assert!(lc.border_left.is_some(), "left border must repeat (fragment {i})");
        if i != last {
            assert!(lc.border_bottom.is_none(), "non-final fragment must defer bottom border (fragment {i})");
        } else {
            assert!(lc.border_bottom.is_some(), "final fragment must draw the real bottom border");
        }
        if i != 0 {
            assert!(lc.border_top.is_none(), "continuation fragment must drop the top border (fragment {i})");
        }
    }

    // The cantSplit row (its left cell's first line is "CantSplit line 0") is a
    // SINGLE fragment — never fragmented across pages.
    let cant_frags: Vec<&(usize, &super::wml::page::PagedTableRow)> = frags.iter()
        .filter(|(_, r)| r.cells.first().map_or(false, |c| {
            c.lines.iter().any(|l| line_text(l).contains("CantSplit line 0"))
        }))
        .collect();
    assert_eq!(cant_frags.len(), 1, "cantSplit row must NOT be fragmented (§17.4.7)");
    // And it carries its real top + bottom borders (a whole, intact row).
    let cc = &cant_frags[0].1.cells[0];
    assert!(cc.border_top.is_some() && cc.border_bottom.is_some(),
        "whole cantSplit row keeps both top and bottom borders");
}

// ─── header table (§17.10) ───────────────────────────────────────────────────
// A header part whose block content is a leading paragraph + a 2x2 bordered
// table. Before the fix, the header layout (now `layout_story`) laid out only the paragraph and
// DROPPED the table; the header band rendered the paragraph but the table
// vanished. After the fix the table is laid out with the body table machinery
// and positioned into the header band as `PagedTableRow`s.

fn header_table_docx() -> Vec<u8> {
    let borders = r#"<w:tblBorders><w:top w:val="single" w:sz="8"/><w:left w:val="single" w:sz="8"/><w:bottom w:val="single" w:sz="8"/><w:right w:val="single" w:sz="8"/><w:insideH w:val="single" w:sz="8"/><w:insideV w:val="single" w:sz="8"/></w:tblBorders>"#;
    let cell = |txt: &str| format!(
        r#"<w:tc><w:tcPr><w:tcW w:w="2340" w:type="dxa"/></w:tcPr>{}</w:tc>"#,
        p("", &r("", txt))
    );
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr {W_NS} {R_NS}>{para}<w:tbl><w:tblPr><w:tblW w:w="4680" w:type="dxa"/>{borders}</w:tblPr><w:tblGrid><w:gridCol w:w="2340"/><w:gridCol w:w="2340"/></w:tblGrid><w:tr>{c00}{c01}</w:tr><w:tr>{c10}{c11}</w:tr></w:tbl></w:hdr>"#,
        para = p("", &r("", "Header paragraph above the table")),
        c00 = cell("Doc No"), c01 = cell("ENG-001"),
        c10 = cell("Rev"), c11 = cell("B"),
    );

    let mut body = String::new();
    for i in 0..3 {
        body.push_str(&p("", &r("", &filler(i, 3))));
    }
    body.push_str(
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rId2"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
</Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#.to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
</Relationships>"#.to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
        ("word/header1.xml", header),
    ])
}

#[test]
fn header_table_renders_in_header_band() {
    let viewer = layout(header_table_docx());
    let pages = viewer.pages.borrow();
    assert!(!pages.is_empty(), "no pages");
    let page = &pages[0];

    // The leading header paragraph still lays out as a header line.
    assert!(
        page.header_lines.iter().any(|l| line_text(l).contains("Header paragraph")),
        "header paragraph above the table is missing"
    );

    // The header TABLE now produces two PagedTableRows in the header band — the
    // previously-dropped §17.10 case.
    assert_eq!(page.header_rows.len(), 2, "expected the 2-row header table in the header band");

    // Each row has two cells carrying the expected text.
    let texts: Vec<String> = page.header_rows.iter()
        .flat_map(|r| r.cells.iter())
        .flat_map(|c| c.lines.iter())
        .map(line_text)
        .collect();
    for want in ["Doc No", "ENG-001", "Rev", "B"] {
        assert!(texts.iter().any(|t| t.contains(want)), "header table cell text '{want}' missing");
    }

    // Borders resolved (the 2x2 table is bordered) and the table sits in the
    // header band — above the body content top.
    let row0 = &page.header_rows[0];
    assert!(row0.has_borders, "header table should carry borders");
    assert_eq!(row0.cells.len(), 2, "row 0 should have two cells");
    let body_top = page.elements.iter().find_map(|e| match e {
        PageElement::Line(l) => Some(l.baseline_y),
        _ => None,
    }).expect("body has at least one line");
    assert!(
        row0.y_top < body_top,
        "header table row (y_top {:.1}) must sit above the body content (first body baseline {:.1})",
        row0.y_top, body_top
    );
}

/// §17.3.1.32-.33 — `beforeAutospacing`/`afterAutospacing` emulate an HTML `<p>`
/// margin, which is `1em` of the paragraph's OWN font size, NOT a fixed pt value.
/// This SYNTHETIC docx builder stacks an anchor line + one more paragraph at a
/// chosen font `sz` (half-points) and `before` spacing. By laying out the SAME
/// font size with auto-before ON vs OFF, the second paragraph's baseline shift
/// isolates the pure auto-before value — which must equal one em of the font
/// (10pt → ~13.3px, 20pt → ~26.7px), NOT a single hardcoded 14pt/280-twip
/// constant (the old behaviour that over-spaced small-font auto paragraphs and
/// pushed dense-stack content off its page).
fn autospace_em_docx(sz: u32, second_before: &str) -> Vec<u8> {
    // line=240 lineRule=auto so each paragraph is a single natural line.
    let anchor = p(
        r#"<w:spacing w:before="0" w:after="0" w:beforeAutospacing="0" w:afterAutospacing="0" w:line="240" w:lineRule="auto"/>"#,
        &r(&format!(r#"<w:sz w:val="{sz}"/>"#), "anchor"),
    );
    // The auto-before margin is one em of the PARAGRAPH MARK's font (§17.3.1.29
    // — the pilcrow glyph governs paragraph-level metrics, and Word's HTML
    // autospacing emulation sizes the `<p>` margin from it). Set the mark rPr
    // size alongside the run size so this paragraph's em is unambiguous.
    let second = p(
        &format!(
            r#"<w:spacing {second_before} w:after="0" w:afterAutospacing="0" w:line="240" w:lineRule="auto"/><w:rPr><w:sz w:val="{sz}"/></w:rPr>"#
        ),
        &r(&format!(r#"<w:sz w:val="{sz}"/>"#), "second paragraph"),
    );
    let body = format!(
        "{anchor}{second}<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr>"
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="20"/><w:szCs w:val="20"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#.to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#.to_string();
    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

#[test]
fn autospacing_gap_scales_with_paragraph_font_size() {
    // The second paragraph's baseline with auto-before ON minus the same with
    // auto-before OFF (before="0") == the pure auto-before value at that em.
    fn second_baseline(sz: u32, second_before: &str) -> f64 {
        let viewer = layout(autospace_em_docx(sz, second_before));
        let pages = viewer.pages.borrow();
        let baselines: Vec<f64> = pages[0].elements.iter().filter_map(|el| match el {
            PageElement::Line(l) if !l.segments.iter().all(|s| s.items.is_empty()) => Some(l.baseline_y),
            _ => None,
        }).collect();
        assert_eq!(baselines.len(), 2, "expected anchor + second paragraph");
        baselines[1]
    }
    const OFF: &str = r#"w:before="0" w:beforeAutospacing="0""#;
    const ON: &str = r#"w:beforeAutospacing="1""#;

    // 10pt (sz=20): one em ≈ 10pt = 13.33px. Old constant was 14pt = 18.67px.
    let auto_10pt = second_baseline(20, ON) - second_baseline(20, OFF);
    // 20pt (sz=40): one em ≈ 20pt = 26.67px.
    let auto_20pt = second_baseline(40, ON) - second_baseline(40, OFF);

    // (a) The 10pt auto-before is one em of 10pt (~13.3px), NOT the old fixed
    // 14pt (~18.7px). Pin it near 13.3px with a tight tolerance that excludes
    // 18.7px — a regression to the constant fails here.
    assert!(
        (auto_10pt - 13.33).abs() < 2.0,
        "10pt auto-before must be ~1em (13.3px), got {auto_10pt:.1}px \
         (the old fixed 14pt/18.7px constant would fail this)"
    );
    // (b) Auto-before scales with the em: doubling the font ~doubles the gap.
    assert!(
        (auto_20pt - 2.0 * auto_10pt).abs() < 2.0,
        "auto-before must scale with font em (spec §17.3.1.32-.33): \
         10pt={auto_10pt:.1}px 20pt={auto_20pt:.1}px (20pt should ≈ 2×10pt)"
    );
}

/// One 1×1 table whose row uses the given `hRule`; the cell paragraph carries a
/// big literal before-spacing (50pt). Returns the cell's first line baseline_y
/// MINUS the row's top — how far the before-spacing pushed the text down inside
/// the row.
fn cell_first_line_offset(h_rule: &str) -> f64 {
    let cell_p = p(
        r#"<w:spacing w:before="1000" w:after="0" w:line="240" w:lineRule="auto"/>"#,
        &r("", "Cell text"),
    );
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9360"/></w:tblGrid><w:tr><w:trPr><w:trHeight w:hRule="{h_rule}" w:val="2000"/></w:trPr><w:tc><w:tcPr><w:tcW w:w="9360" w:type="dxa"/></w:tcPr>{cell_p}</w:tc></w:tr></w:tbl><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string();
    let bytes = build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
    ]);
    let viewer = layout(bytes);
    let pages = viewer.pages.borrow();
    for el in &pages[0].elements {
        if let PageElement::TableRow(row) = el {
            let line = &row.cells[0].lines[0];
            return line.baseline_y - row.y_top;
        }
    }
    panic!("no table row laid out");
}

#[test]
fn exact_row_suppresses_paragraph_before_spacing() {
    // §17.4.80 trHeight hRule="exact": a fixed-height row must not let paragraph
    // before-spacing push the cell text down/out of the box (calibration doc C1
    // p11: a NormalWeb title overlapped the next row before this). atLeast (the control)
    // GROWS to fit, so the 50pt before-spacing pushes the first line ~67px down.
    let exact = cell_first_line_offset("exact");
    let at_least = cell_first_line_offset("atLeast");
    assert!(
        at_least > exact + 40.0,
        "atLeast applies the 50pt before-spacing (offset {at_least:.1}px); \
         exact must suppress it (offset {exact:.1}px)"
    );
    assert!(
        exact < 30.0,
        "exact-row first line must NOT be pushed down by before-spacing; got {exact:.1}px"
    );
}

// ─── perf gate ───────────────────────────────────────────────────────────────
// ─── restartability self-test ───────────────────────────────────────────────
// For every fixture, force-capture a checkpoint at every page start, then
// re-enter the layout from EACH checkpoint and assert the produced page
// suffix is byte-identical to the recorded run. Ground truth is the per-push
// snapshot (PushRecord) taken INSIDE push_page — never final `self.pages`,
// which the two post-loop passes mutate (and a replay holds only a suffix).
// A divergence is a missed checkpoint field or a wrong replay recipe — fix
// the capture/replay code, NEVER the comparator or the fixture.

fn open_comment_ids_now() -> Vec<i64> {
    super::wml::linebreak::OPEN_COMMENT_IDS.with(|c| c.borrow().clone())
}

/// Exact-precision (`{:?}`) per-page dump for the restartability comparator —
/// replay is same-code-same-inputs, so ANY difference is a determinism bug to
/// fix, never a tolerance to widen. Includes per-item comment-id stamps in
/// body lines, table-cell lines and textbox lines (the geometry-invisible
/// drift channel) plus the push-time OPEN_COMMENT_IDS. Header/footer bands,
/// their floats included, are excluded: finish_page re-stamps them from the
/// section's laid_out_hf and the page's frame, so drift there is impossible
/// by construction — and `page_number` below pins the global index that
/// feeds them. The frame's body band is dumped (`fr`): it moves with the
/// heights the page's running heads give its bands, which a re-entered page
/// measures again.
fn restart_dump(page: &super::wml::page::PageLayout, open_ids: &[i64], spi: usize) -> String {
    fn line(out: &mut String, tag: &str, l: &PagedLine) {
        out.push_str(&format!(
            "{tag} b{:?} l{:?} r{:?} h{:?} fl{:?} ll{:?}",
            l.baseline_y, l.content_left, l.content_right, l.line_height,
            l.is_first_line, l.is_last_line
        ));
        for s in &l.segments {
            out.push_str(&format!(" s{:?} n{}", s.x_start, s.items.len()));
            for it in &s.items {
                // Per-item widths: justify mutates item.width IN PLACE on
                // non-last lines; content_width
                // pins the whitespace-drop channel. A count alone sees neither.
                out.push_str(&format!(" w{:?} cw{:?} t{}",
                    it.width, it.content_width, it.text.len()));
                if !it.comment_ids.is_empty() {
                    out.push_str(&format!(" c{:?}", it.comment_ids.as_slice()));
                }
            }
        }
        out.push('\n');
    }
    let mut out = String::new();
    // `spi`: section_page_idx at push time — the header/footer variant
    // selector (first/even/odd bands can share heights and differ only in
    // content).
    // `slot`: the header/footer slot finish_page stamped (none on a page
    // that has no band, such as a parity blank), which picks the page's
    // watermark at paint time.
    let frame = page.band_frame.map(|f| (f.body_top, f.body_height));
    out.push_str(&format!("P n{} spi{} slot{:?} fr{:?} open{:?}\n", page.page_number, spi, page.hdr_ftr_slot, frame, open_ids));
    for ai in &page.anchored_images {
        out.push_str(&format!(
            "A {} x{:?} y{:?} w{:?} h{:?} bt{}\n",
            ai.rel_id, ai.x, ai.y, ai.width_px, ai.height_px, ai.behind_text
        ));
    }
    for tb in &page.positioned_text_boxes {
        out.push_str(&format!(
            "TB x{:?} y{:?} w{:?} h{:?}\n",
            tb.x, tb.y, tb.width_px, tb.height_px
        ));
        for l in &tb.lines {
            line(&mut out, "  TBL", l);
        }
        for row in &tb.rows {
            out.push_str(&format!("  TBT y{:?} h{:?}\n", row.y_top, row.height_px));
            for cell in &row.cells {
                for l in &cell.lines {
                    line(&mut out, "    TBCL", l);
                }
            }
        }
    }
    for &(x, y0, y1) in &page.col_separator_lines {
        out.push_str(&format!("S x{:?} y0{:?} y1{:?}\n", x, y0, y1));
    }
    out.push_str(&format!("FN {:?} EN {:?}\n", page.footnote_ids, page.endnote_ids));
    for el in &page.elements {
        match el {
            PageElement::Line(l) => line(&mut out, "L", l),
            PageElement::TableRow(row) => {
                out.push_str(&format!("T y{:?} h{:?}\n", row.y_top, row.height_px));
                for cell in &row.cells {
                    // Border presence pins split-fragment identity
                    // (is_first/last_fragment derive from `consumed`).
                    out.push_str(&format!(
                        "C x{:?} w{:?} bt{} bb{}\n",
                        cell.x, cell.width_px,
                        cell.border_top.is_some(), cell.border_bottom.is_some()
                    ));
                    for l in &cell.lines {
                        line(&mut out, "  CL", l);
                    }
                }
            }
        }
    }
    out
}

fn first_diff_line(a: &str, b: &str) -> (usize, String, String) {
    for (i, (la, lb)) in a.lines().zip(b.lines()).enumerate() {
        if la != lb {
            return (i, la.to_string(), lb.to_string());
        }
    }
    let (na, nb) = (a.lines().count(), b.lines().count());
    (na.min(nb), format!("<{na} lines>"), format!("<{nb} lines>"))
}

/// Compare the recorded run's page suffix against a replay's full output.
/// Failure names the checkpoint ordinal, the absolute first-divergent page,
/// and the first divergent dump line.
fn compare_page_suffix(name: &str, ord: usize, from_page: usize, expected: &[String], got: &[String]) {
    assert_eq!(
        expected.len(),
        got.len(),
        "{name}: checkpoint #{ord} (page {from_page}) replay produced {} pages, expected {}",
        got.len(),
        expected.len()
    );
    for (off, (e, g)) in expected.iter().zip(got).enumerate() {
        if e != g {
            let (line_no, exp_line, got_line) = first_diff_line(e, g);
            panic!(
                "{name}: checkpoint #{ord} replay diverged at page {} (dump line {line_no}):\n  expected: {exp_line}\n  got:      {got_line}",
                from_page + off
            );
        }
    }
}

/// True when any VALID checkpoint's resume matches `pred` — battery tests pin
/// that their fixture actually exercises the intended ResumeAt variant.
fn log_has(log: &[(usize, super::PageCheckpoint)], pred: impl Fn(&super::ResumeAt) -> bool) -> bool {
    log.iter().any(|(_, ck)| ck.resume.as_ref().is_some_and(|r| pred(&r.at)))
}

/// The restartability self-test driver: returns (captured, skipped).
///  1. plain UNFORCED run — the production-shaped baseline;
///  2. forced re-run on the same viewer — recorded ground truth + log;
///  3. inertness: forced == unforced page-for-page (proves capture — incl.
///     the lazy remainder clone — perturbs nothing; keep captures
///     clone-only or this fires);
///  4. for each VALID checkpoint: set the directive, re-lay to document end,
///     compare the full page suffix + per-page and end-state open-comment
///     state. INVALID checkpoints (oversized/excluded) are counted as skips.
fn assert_restartable(name: &str, docx: Vec<u8>) -> (Vec<(usize, super::PageCheckpoint)>, usize) {
    let mut viewer = match Viewer::new() {
        Ok(v) => v,
        Err(_) => panic!("Viewer::new failed"),
    };
    load_test_fonts(&mut viewer);
    viewer.load_docx(docx).expect("load_docx failed");
    viewer.run_layout_native().expect("plain run");
    let unforced: Vec<String> = viewer.push_records.borrow().iter()
        .map(|r| restart_dump(&r.page, &r.open_comment_ids, r.section_page_idx))
        .collect();

    viewer.force_capture.set(true);
    viewer.run_layout_native().expect("forced run");
    let recorded: Vec<String> = viewer.push_records.borrow().iter()
        .map(|r| restart_dump(&r.page, &r.open_comment_ids, r.section_page_idx))
        .collect();
    let end_comments = open_comment_ids_now();
    let log: Vec<_> = viewer.checkpoint_log.borrow().clone();

    assert_eq!(
        unforced.len(),
        recorded.len(),
        "{name}: forced capture changed the page count"
    );
    for (i, (u, f)) in unforced.iter().zip(&recorded).enumerate() {
        if u != f {
            let (line_no, exp_line, got_line) = first_diff_line(u, f);
            panic!(
                "{name}: forced capture perturbed page {i} (dump line {line_no}):\n  unforced: {exp_line}\n  forced:   {got_line}"
            );
        }
    }
    assert!(!log.is_empty(), "{name}: no checkpoints captured under force");
    assert_eq!(log[0].0, 0, "{name}: first checkpoint must be the document's page 0");
    // Coverage: every pushed page must have a checkpoint logged at its start
    // (duplicates allowed — a carry-shared page legitimately holds two).
    // A missing index is a silently missing capture site — the failure class
    // this self-test exists for. The one exemption is a parity blank page
    // (§17.6.22): the next section's prologue pushes it before that section's
    // first page-start capture, so no checkpoint starts on it. It carries no
    // content and no header/footer slot, and the replay from any earlier
    // checkpoint still re-lays and compares it.
    let parity_blank: Vec<bool> = viewer.push_records.borrow().iter()
        .map(|r| r.page.is_empty() && r.page.hdr_ftr_slot.is_none() && r.page.header_lines.is_empty() && r.page.footer_lines.is_empty())
        .collect();
    let covered: std::collections::HashSet<usize> = log.iter().map(|(pi, _)| *pi).collect();
    for pi in 0..recorded.len() {
        assert!(
            covered.contains(&pi) || parity_blank[pi],
            "{name}: page {pi} was pushed with no checkpoint captured at its start"
        );
    }

    let mut skipped = 0usize;
    for (ord, (page_idx, ck)) in log.iter().enumerate() {
        if ck.resume.is_none() {
            // Oversized remainder / documented exclusion: the
            // checkpoint is INVALID by design; the caller pins the count.
            skipped += 1;
            continue;
        }
        *viewer.resume_directive.borrow_mut() = Some(ck.clone());
        viewer.run_layout_native().expect("replay run");
        let replay: Vec<String> = viewer.push_records.borrow().iter()
            .map(|r| restart_dump(&r.page, &r.open_comment_ids, r.section_page_idx))
            .collect();
        compare_page_suffix(name, ord, *page_idx, &recorded[*page_idx..], &replay);
        assert_eq!(
            open_comment_ids_now(),
            end_comments,
            "{name}: checkpoint #{ord} replay drifted the open-comment end state"
        );
    }
    (log, skipped)
}

#[test]
fn restart_float_free_single_page() {
    let (_, skipped) = assert_restartable(
        "restart_float_free_single_page",
        perf_docx(&perf_float_free_body(3)),
    );
    assert_eq!(skipped, 0);
}

#[test]
fn restart_float_free_multi_page() {
    // Real BlockBoundary seams across several pages. (Sized for the debug
    // suite: the driver re-lays the whole doc once per checkpoint, so keep
    // fixtures at a handful of pages.)
    let (_, skipped) = assert_restartable(
        "restart_float_free_multi_page",
        perf_docx(&perf_float_free_body(48)),
    );
    assert_eq!(skipped, 0);
}

// ── mid-paragraph, page_break_before, keep-driven ParaTop ──

#[test]
fn restart_mid_paragraph_straddle() {
    // One huge paragraph spanning pages: ParaLines{OverflowBreak} seams.
    let (log, skipped) = assert_restartable(
        "restart_mid_paragraph_straddle",
        perf_docx(&p("", &r("", &filler(0, 60)))),
    );
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r,
            super::ResumeAt::ParaLines { src: super::ParaLineSrc::OverflowBreak, .. })),
        "fixture must exercise ParaLines/OverflowBreak"
    );
}

#[test]
fn restart_page_break_before() {
    // PageBreakBeforeTop: the page start that does NOT drain pending_floats.
    let body = format!(
        "{}{}",
        p("", &r("", &filler(0, 5))),
        p("<w:pageBreakBefore/>", &r("", &filler(1, 5)))
    );
    let (log, skipped) = assert_restartable("restart_page_break_before", perf_docx(&body));
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::PageBreakBeforeTop { .. })),
        "fixture must exercise PageBreakBeforeTop"
    );
}

#[test]
fn restart_keep_lines_para_top() {
    // keepLines paragraphs interleaved with filler: some instance overflows
    // the page remainder and trips need_break → ParaTop (spacing consumed
    // and discarded on the previous page — the replay must not re-add it).
    let mut body = String::new();
    for i in 0..12 {
        body.push_str(&p("", &r("", &filler(i, 3))));
        body.push_str(&p("<w:keepLines/>", &r("", &filler(i + 1, 9))));
    }
    let (log, skipped) = assert_restartable("restart_keep_lines_para_top", perf_docx(&body));
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::ParaTop { .. })),
        "fixture must exercise ParaTop"
    );
}

// ── tables (whole-row, split-row) + section_page_idx-driven bands ──

#[test]
fn restart_oracle_flow() {
    // The flow oracle: multi-page body, lists, a 36-row table straddling
    // pages (RowWhole), an explicit page break (ParaLines/ExplicitBreak),
    // header + footer with a live PAGE field.
    let (log, skipped) = assert_restartable("restart_oracle_flow", oracle_flow_docx());
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::RowWhole { .. })),
        "fixture must exercise RowWhole"
    );
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::PageBreakBeforeTop { .. })),
        "fixture must exercise PageBreakBeforeTop (Heading1 pageBreakBefore)"
    );
}

#[test]
fn restart_explicit_page_break() {
    // <w:br w:type="page"/> both MID-paragraph (next_line < len — the block
    // completes on the new page) and TRAILING (next_line == len — the block
    // completes immediately, epilogue on the new page): ExplicitBreak lands
    // at the iteration TOP, re-running should_break AND the widow branch.
    let brk = r#"<w:r><w:br w:type="page"/></w:r>"#;
    let body = format!(
        "{}{}{}",
        p("", &format!("{}{brk}{}", r("", &filler(0, 4)), r("", &filler(1, 4)))),
        p("", &format!("{}{brk}", r("", &filler(2, 4)))),
        p("", &r("", &filler(3, 4)))
    );
    let (log, skipped) = assert_restartable("restart_explicit_page_break", perf_docx(&body));
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r,
            super::ResumeAt::ParaLines { src: super::ParaLineSrc::ExplicitBreak, .. })),
        "fixture must exercise ParaLines/ExplicitBreak"
    );
}

#[test]
fn restart_split_table_row() {
    // RowSplit: mid-row page seams (cursors/consumed/entry_col replay).
    let (log, skipped) = assert_restartable("restart_split_table_row", row_split_docx());
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::RowSplit { .. })),
        "fixture must exercise RowSplit"
    );
}

/// Two EQUAL columns (the verified pre-packed path — NOT the unequal
/// re-pack) with filler pushing a tall splittable row's table ENTRY into
/// column 1: the mid-row page seam's RowSplit checkpoint records
/// entry_col == 1 while the page arm resets col_idx to 0. The continuation
/// fragment reuses the ENTRY column's x geometry verbatim (the split-row
/// quirk contract), so entry_col — not the checkpoint's col_idx — is what
/// replay must pin.
fn equal_cols_row_split_docx() -> Vec<u8> {
    let borders = r#"<w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders>"#;
    let mut body = String::new();
    // Fill column 0 and part of column 1 (288px columns, 864px tall).
    for i in 0..7 {
        body.push_str(&p("", &r("", &filler(i, 5))));
    }
    body.push_str(&format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="4000" w:type="dxa"/>{borders}</w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>"#
    ));
    body.push_str(&format!(
        "<w:tr><w:tc><w:tcPr><w:tcW w:w=\"4000\" w:type=\"dxa\"/></w:tcPr>{}</w:tc></w:tr>",
        p("", &r("", "Control row"))
    ));
    // Tall splittable row: far taller than the column-1 remainder.
    let mut tall = String::new();
    for k in 0..60 {
        tall.push_str(&p("", &r("", &format!("Split line {k}"))));
    }
    body.push_str(&format!(
        "<w:tr><w:tc><w:tcPr><w:tcW w:w=\"4000\" w:type=\"dxa\"/></w:tcPr>{tall}</w:tc></w:tr>"
    ));
    body.push_str("</w:tbl>");
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720"/></w:sectPr>"#,
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn restart_row_split_entry_col1() {
    let (log, skipped) = assert_restartable(
        "restart_row_split_entry_col1",
        equal_cols_row_split_docx(),
    );
    assert_eq!(skipped, 0);
    assert!(
        log.iter().any(|(_, ck)| ck.col_idx == 0 && ck.resume.as_ref().is_some_and(|r|
            matches!(r.at, super::ResumeAt::RowSplit { entry_col: 1, .. }))),
        "fixture must checkpoint a RowSplit whose entry_col (1) differs from \
         the page-start col_idx (0)"
    );
}

#[test]
fn restart_header_table() {
    // Header-table doc: section_page_idx-dependent effective content bands.
    let (_, skipped) = assert_restartable("restart_header_table", header_table_docx());
    assert_eq!(skipped, 0);
}

// ── floats — deferral, gate-TRUE capture, reflow-block determinism ──

/// An anchored wrapSquare IMAGE whose anchor lands near the page bottom: the
/// wrap band overflows the anchor page while the image fits a fresh one, so
/// it takes the DeferredFloat path (pending_floats → apply_pending_floats on
/// the next page). Text after the anchor wraps around the re-emitted image.
fn deferred_image_docx() -> Vec<u8> {
    const IMG_EMU: i64 = 1_828_800; // 2in
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );
    let anchor = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="0">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{IMG_EMU}" cy="{IMG_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="DeferImg"/>
  <wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr>
  <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
    <pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="DeferImg"/><pic:cNvPicPr/></pic:nvPicPr>
    <pic:blipFill><a:blip r:embed="rId10"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>
    <pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{IMG_EMU}" cy="{IMG_EMU}"/></a:xfrm>
    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );
    let mut body = String::new();
    for i in 0..6 {
        body.push_str(&p("", &r("", &filler(i, 5))));
    }
    body.push_str(&format!("<w:p>{anchor}{}</w:p>", r("", &filler(6, 6))));
    for i in 7..10 {
        body.push_str(&p("", &r("", &filler(i, 5))));
    }
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/defer.png"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
        ("word/media/defer.png", make_png(64, 64)),
    ])
}

#[test]
fn restart_deferred_pending_float() {
    // pending_floats capture (pre-drain clone) + drain replay at re-entry.
    let (log, skipped) =
        assert_restartable("restart_deferred_pending_float", deferred_image_docx());
    assert_eq!(skipped, 0);
    assert!(
        log.iter().any(|(_, ck)| !ck.pending_floats.is_empty()),
        "fixture must capture a checkpoint with a live deferred float"
    );
}

#[test]
fn restart_page_margin_float_heavy() {
    // Gate-TRUE doc (production capture path) with page-pinned inset boxes:
    // Cursor-dependent and inset float reflow + fits-guard replay determinism at scale.
    let (_, skipped) = assert_restartable(
        "restart_page_margin_float_heavy",
        perf_docx(&perf_page_margin_float_body(40)),
    );
    assert_eq!(skipped, 0);
}

#[test]
fn restart_fullwidth_inert() {
    // Full-width float above real text: the deliberately-inert deferred case.
    let (_, skipped) =
        assert_restartable("restart_fullwidth_inert", fullwidth_float_above_anchor_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_inset_bug_c() {
    // Bounded inset reflow replay determinism.
    let (_, skipped) =
        assert_restartable("restart_inset_bug_c", page_float_above_anchor_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_tall_inset_no_cascade() {
    // Former fits-guard abort path — now the fixpoint's demotion — replay determinism.
    let (_, skipped) = assert_restartable(
        "restart_tall_inset_no_cascade",
        tall_inset_float_no_cascade_docx(),
    );
    assert_eq!(skipped, 0);
}

// The fixpoint FIRE fixtures must ALSO be restartable — the
// checkpoint machinery now drives real rollbacks + demotions, and replaying the
// FINAL laid pages from any checkpoint must reproduce them byte-identically.
#[test]
fn restart_page_relative_inset() {
    let (_, skipped) = assert_restartable("restart_page_relative_inset", page_relative_inset_wraps_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_multicol_page_float() {
    let (_, skipped) = assert_restartable("restart_multicol_page_float", multicol_page_float_cascade_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_multicol_shallow() {
    // The CLEAN cross-column exclusion fixture must also replay byte-identically.
    let (_, skipped) = assert_restartable("restart_multicol_shallow", multicol_page_float_shallow_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_two_page_floats() {
    let (_, skipped) = assert_restartable("restart_two_page_floats", two_page_floats_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_overtall_demotes() {
    let (_, skipped) = assert_restartable("restart_overtall_demotes", overtall_page_float_docx());
    assert_eq!(skipped, 0);
}

/// Truly-empty paragraphs (items-free mark lines — the ONLY shape routed to
/// place_empty_para_around_floats!; a <w:br/>-only run still yields one item
/// per line and takes the fast path) against a FULL-WIDTH wrapping textbox
/// whose band bottom lands within one 48pt mark-line-height of the content
/// bottom: the first empty para overlaps the band (para_floated), clearance
/// drops it below the band, and the fit check fails → the EmptyPara ParaLines
/// variant (macro-entry content_height replay) fires at the page seam.
fn empty_para_reflow_docx() -> Vec<u8> {
    const BOX_W_EMU: i64 = 5_943_600; // 6.5in — spans_full_width
    // Geometry (11in page, 1in margins → 864px content; two 6-line fillers
    // put the bearer top at y≈227): band top ≈ 227+25(posOffset); height
    // 573px puts the band bottom ≈ 825 — inside (864−lh₄₈ₚₜ, 864], the ~75px
    // window where a 48pt mark line clears the band but no longer fits.
    const BOX_H_EMU: i64 = 5_457_825; // 573px
    const POS_V_EMU: i64 = 238_125; // 25px — bearer's own line stays above
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );
    // Band pinned one line BELOW the bearer paragraph's top so the FOLLOWING
    // empty paragraph overlaps it (para_floated → the empty-para macro) while
    // the bearer's own short text stays above the band.
    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>{POS_V_EMU}</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapTopAndBottom/>
  <wp:docPr id="1" name="Banner"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Banner.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );
    let mut body = String::new();
    for i in 0..2 {
        body.push_str(&p("", &r("", &filler(i, 5))));
    }
    // Bearer text must be ONE short line (17.6px < the 25px posOffset) so the
    // bearer itself stays above the band — otherwise the bearer goes
    // FloatAware and its own continuation consumes the band before the empty
    // paragraph reaches it.
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", "Bearer.")));
    // Truly-empty 48pt paragraphs (mark rPr sizes the mark line, §17.3.1.29)
    // overlapping the band — routed to place_empty_para_around_floats!; the
    // first one's mark line clears below the band and fails the fit check,
    // straddling the page (EmptyPara). The second lands float-free on the
    // fresh page (fast path) — suffix content beyond the seam.
    let big_empty = r#"<w:p><w:pPr><w:rPr><w:sz w:val="96"/></w:rPr></w:pPr></w:p>"#;
    body.push_str(big_empty);
    body.push_str(big_empty);
    body.push_str(&p("", &r("", &filler(4, 4))));
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn restart_empty_para_reflow() {
    let (log, skipped) =
        assert_restartable("restart_empty_para_reflow", empty_para_reflow_docx());
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r,
            super::ResumeAt::ParaLines { src: super::ParaLineSrc::EmptyPara { .. }, .. })),
        "fixture must exercise ParaLines/EmptyPara"
    );
}

// ── continuous carry, footnotes/objects, comments, cell textboxes ──

#[test]
fn restart_continuous_carry() {
    // Carry-seeded section-entry checkpoint (capture site c with a NON-empty
    // `current` + live carried_in) feeding the column-balancing pass. The
    // carry-shared page legitimately holds TWO checkpoints: section 0's
    // never fires a page arm, section 1's entry restores the carried title.
    let (log, skipped) =
        assert_restartable("restart_continuous_carry", oracle_continuous_title_docx());
    assert_eq!(skipped, 0, "carry-seeded checkpoints must replay");
    assert!(
        log.iter().any(|(_, ck)| !ck.current.elements.is_empty()),
        "fixture must capture a carry-seeded (non-empty current) checkpoint"
    );
}

#[test]
fn restart_oracle_objects() {
    // 2-col continuous section, column separators, footnote ids, float image.
    let (_, skipped) = assert_restartable("restart_oracle_objects", oracle_objects_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_comments_body() {
    // Comment ranges across page seams: the per-item comment-id stamps and
    // the per-push OPEN_COMMENT_IDS comparison are the assertion surface.
    let (_, skipped) = assert_restartable("restart_comments_body", comments_oracle_docx());
    assert_eq!(skipped, 0);
}

#[test]
fn restart_textbox_in_cell() {
    // Cell-local float re-emission (table-cell anchored textbox wrap).
    let (_, skipped) = assert_restartable("restart_textbox_in_cell", cell_textbox_wrap_docx());
    assert_eq!(skipped, 0);
}

/// A wrapping (in-loop-laid) textbox that opens AND closes its own comment
/// range while a BODY comment range is already open across it — and that body
/// range stays open across the page seams AND the section boundary. This is
/// a geometry-invisible drift channel: layout_text_box
/// mutates the OPEN_COMMENT_IDS thread-local mid-loop, so a checkpoint that
/// missed the snapshot would replay identical geometry with wrong comment
/// stamps. Body ranges mutate the carrier at CACHE BUILD (section prologue),
/// so a single-section doc's page starts all see the section's final state —
/// the range must close in a SECOND section for section-1 checkpoints to
/// carry a live open id.
fn textbox_comment_docx() -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in
    let box_xml = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapSquare wrapText="right"/><wp:docPr id="1" name="CBox"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent><w:p><w:commentRangeStart w:id="1"/><w:r><w:t xml:space="preserve">Boxed span under review.</w:t></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    );
    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, 5))));
    // Body comment 0 OPENS here and stays open across the textbox bearer and
    // the page seam.
    body.push_str(&format!(
        "<w:p>{}{}</w:p>",
        r#"<w:commentRangeStart w:id="0"/>"#,
        r("", "The long review span begins here "),
    ));
    // Bearer: the in-loop layout_text_box call runs while comment 0 is open
    // and pushes/pops comment 1 inside the box.
    body.push_str(&format!("<w:p>{box_xml}{}</w:p>", r("", &filler(1, 4))));
    for i in 2..10 {
        body.push_str(&p("", &r("", &filler(i, 5))));
    }
    // Section 1 ends here (NextPage default) with comment 0 STILL OPEN — its
    // cache build leaves the carrier non-empty, so every section-1 page-start
    // checkpoint (including the mid-section seam) snapshots a live open id.
    body.push_str(
        r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr></w:pPr></w:p>"#,
    );
    // Section 2: comment 0 CLOSES; its prologue pops the id.
    body.push_str(&format!(
        "<w:p>{}{}</w:p>",
        r("", "and the review span ends here."),
        r#"<w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r>"#,
    ));
    body.push_str(&p("", &r("", &filler(11, 4))));
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );
    let comments = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:comments {W_NS}>
  <w:comment w:id="0" w:author="Ada Lovelace" w:date="2026-06-01T10:15:00Z" w:initials="AL">
    <w:p><w:r><w:t xml:space="preserve">Spans the page seam.</w:t></w:r></w:p>
  </w:comment>
  <w:comment w:id="1" w:author="Grace Hopper" w:date="2026-06-02T14:30:00Z" w:initials="GH">
    <w:p><w:r><w:t xml:space="preserve">Lives inside the anchored textbox.</w:t></w:r></w:p>
  </w:comment>
</w:comments>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
        ("word/comments.xml", comments.into_bytes()),
    ])
}

#[test]
fn restart_comments_in_anchored_textbox() {
    let (log, skipped) = assert_restartable(
        "restart_comments_in_anchored_textbox",
        textbox_comment_docx(),
    );
    assert_eq!(skipped, 0);
    // The seam must fall INSIDE the open body range — a checkpoint whose
    // open_comment_ids snapshot is non-empty proves it (otherwise the fixture
    // is not exercising the carrier).
    assert!(
        log.iter().any(|(_, ck)| !ck.open_comment_ids.is_empty()),
        "fixture must capture a page start with an OPEN body comment range"
    );
}

// ── remainders: the text a page leaves over (justify, whitespace, bidi/unequal-cols) ──

/// Two filler paragraphs, then a paragraph bearing a 2in wrapSquare textbox
/// (para_floated at entry → place_float_aware!) with `text` and `tail` (raw
/// run XML appended after the text run — e.g. a trailing page break), then a
/// trailing filler: the bearer straddles the page, so its seam checkpoints
/// are ParaItems{FloatAware} carrying the checkpoint-owned live remainder.
fn floated_para_docx(ppr: &str, text: &str, tail: &str) -> Vec<u8> {
    const BOX_EMU: i64 = 1_828_800; // 2in
    let box_xml = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapSquare wrapText="right"/><wp:docPr id="1" name="B"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">B.</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    );
    let ppr = if ppr.is_empty() { String::new() } else { format!("<w:pPr>{ppr}</w:pPr>") };
    let mut body = String::new();
    for i in 0..2 {
        body.push_str(&p("", &r("", &filler(i, 5))));
    }
    body.push_str(&format!("<w:p>{ppr}{box_xml}{}{tail}</w:p>", r("", text)));
    body.push_str(&p("", &r("", &filler(4, 4))));
    perf_docx(&body)
}

/// True when some VALID checkpoint is ParaItems{FloatAware} with a LIVE
/// (non-empty) remainder — the clone the remainder fixtures exist to replay.
fn log_has_live_float_aware_remainder(log: &[(usize, super::PageCheckpoint)]) -> bool {
    log_has(log, |r| matches!(r,
        super::ResumeAt::ParaItems {
            src: super::ParaItemsSrc::FloatAware, items_remaining, ..
        } if *items_remaining > 0))
}

#[test]
fn restart_justified_straddle_near_float() {
    // Justification mutates item widths IN PLACE on the lines it places; the
    // remainder keeps the paragraph's own widths, and the replay must too.
    let (log, skipped) = assert_restartable(
        "restart_justified_straddle_near_float",
        floated_para_docx(r#"<w:jc w:val="both"/>"#, &filler(7, 60), ""),
    );
    assert_eq!(skipped, 0);
    assert!(
        log_has_live_float_aware_remainder(&log),
        "fixture must checkpoint a live FloatAware remainder"
    );
}

#[test]
fn restart_whitespace_wrap_edge() {
    // Whitespace-only items are dropped at wrap edges, and belong to the line
    // they end — multi-space xml:space="preserve" gaps make a cut at the wrong
    // item observable in the remainder the checkpoint owns.
    let words: String = (0..900)
        .map(|k| {
            let gap = ["  ", "   ", "    "][k % 3];
            format!("w{k:03}{gap}")
        })
        .collect();
    let (log, skipped) =
        assert_restartable("restart_whitespace_wrap_edge", floated_para_docx("", &words, ""));
    assert_eq!(skipped, 0);
    assert!(
        log_has_live_float_aware_remainder(&log),
        "fixture must checkpoint a live FloatAware remainder"
    );
}

#[test]
fn restart_floated_trailing_page_break() {
    // Trailing <w:br w:type="page"/> as the floated bearer's LAST placed
    // line: content is fully placed but the arm epilogue runs on the NEW
    // page, so the seam records ParaItems{items_remaining: 0, FloatAware} —
    // the empty-remainder arm re-entry (epilogue replay) recipe.
    let (log, skipped) = assert_restartable(
        "restart_floated_trailing_page_break",
        floated_para_docx("", &filler(3, 6), r#"<w:r><w:br w:type="page"/></w:r>"#),
    );
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r,
            super::ResumeAt::ParaItems {
                src: super::ParaItemsSrc::FloatAware, items_remaining: 0, ..
            })),
        "fixture must checkpoint an EMPTY FloatAware remainder (trailing page break)"
    );
}

/// Unequal-width 2-column section (equalWidth="0", 2800tw + 5840tw) whose one
/// long mixed Latin/Hebrew paragraph fills both columns of page 1 and spills:
/// the page seam is a ParaItems{UnequalCols} checkpoint whose remainder is in
/// LOGICAL order while the placed lines are in visual order (the Arimo test
/// font shapes Hebrew, verified 27/27 base letters).
fn unequal_cols_docx() -> Vec<u8> {
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&filler(i, 2));
        text.push_str("שלום עולם ובדיקה נוספת "); // "hello world and another test"
    }
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );
    let body = format!(
        r#"{}{}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720" w:equalWidth="0"><w:col w:w="2800" w:space="720"/><w:col w:w="5840"/></w:cols></w:sectPr>"#,
        p("", &r("", &text)),
        p("", &r("", &filler(9, 3))),
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn restart_unequal_columns() {
    let (log, skipped) = assert_restartable("restart_unequal_columns", unequal_cols_docx());
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r,
            super::ResumeAt::ParaItems {
                src: super::ParaItemsSrc::UnequalCols, items_remaining, ..
            } if *items_remaining > 0)),
        "fixture must exercise ParaItems/UnequalCols with a live remainder"
    );
}

// ── oversized-remainder INVALID checkpoints ──

#[test]
fn restart_giant_paragraph_invalid_checkpoint() {
    // One ~6700-word floated paragraph (the float routes it through
    // place_float_aware! — the fast path records ParaLines cursors, which
    // never carry a remainder and are always VALID). Early page seams hold
    // remainders above MAX_CHECKPOINT_REMAINDER_ITEMS → INVALID (resume:
    // None, skipped); as the tail shrinks below the cap, later seams become
    // VALID ParaItems checkpoints and must replay clean — the O(n²)
    // straddling-paragraph adversary pays O(1) per page and still restarts
    // where it legally can.
    let (log, skipped) = assert_restartable(
        "restart_giant_paragraph_invalid_checkpoint",
        floated_para_docx("", &filler(0, 450), ""),
    );
    assert!(skipped >= 1, "the giant paragraph must produce an INVALID (oversized-remainder) checkpoint");
    assert!(
        log.len() > skipped,
        "capture must keep producing VALID checkpoints around the giant ({} captured, {skipped} skipped)",
        log.len()
    );
    assert!(
        log.iter().all(|(_, ck)| ck.resume.as_ref().map_or(true, |r| match &r.at {
            super::ResumeAt::ParaItems { items_remaining, .. } =>
                *items_remaining <= super::MAX_CHECKPOINT_REMAINDER_ITEMS,
            _ => true,
        })),
        "every VALID ParaItems checkpoint must respect MAX_CHECKPOINT_REMAINDER_ITEMS"
    );
    assert!(
        log_has_live_float_aware_remainder(&log),
        "the shrunken tail must eventually checkpoint as a VALID ParaItems"
    );
}

// Opt-in scaling checks: lay out N and 2N blocks and assert the layout TIME
// ratio is ~linear (≈2.0), not super-linear. The ratio cancels machine speed
// and build profile, so it is stable across environments; min-of-K runs damps
// noise. #[ignore]d so the normal suite stays timing-free — run with:
//   cargo test -p parasma-wasm --features sml,pml --release -- --ignored perf_

fn perf_docx(body_inner: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#);
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body_inner}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr></w:body></w:document>"#);
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

fn perf_float_free_body(n: usize) -> String {
    (0..n).map(|i| p("", &r("", &filler(i, 5)))).collect()
}

fn perf_float_heavy_body(n: usize) -> String {
    // Every 8th paragraph anchors an INSET wrapSquare text box (paragraph-relative
    // — the common float-wrap path, not the bug-c reflow). Float count scales
    // with N, so genuinely-linear float work stays a ~2.0 ratio.
    const BOX_EMU: i64 = 1_828_800;
    let box_xml = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapSquare wrapText="right"/><wp:docPr id="1" name="B"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">B.</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#);
    (0..n).map(|i| {
        if i % 8 == 0 { format!("<w:p>{box_xml}{}</w:p>", r("", &filler(i, 5))) }
        else { p("", &r("", &filler(i, 5))) }
    }).collect()
}

fn min_layout_ms(docx: &[u8], runs: u32) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..runs {
        let t = std::time::Instant::now();
        let _ = layout(docx.to_vec());
        best = best.min(t.elapsed().as_secs_f64() * 1000.0);
    }
    best
}

fn scaling_ratio(body: impl Fn(usize) -> String, n: usize) -> (f64, f64, f64) {
    let t1 = min_layout_ms(&perf_docx(&body(n)), 5);
    let t2 = min_layout_ms(&perf_docx(&body(2 * n)), 5);
    (t2 / t1, t1, t2)
}

#[ignore = "perf gate — run with: cargo test --release -- --ignored perf_"]
#[test]
fn perf_float_free_scaling() {
    let (ratio, t1, t2) = scaling_ratio(perf_float_free_body, 500);
    println!("PERF float-free: N=500 {t1:.1}ms, 2N=1000 {t2:.1}ms → ratio {ratio:.2} (linear ≈ 2.0)");
    assert!(ratio < 2.5, "float-free layout scaling {ratio:.2} is super-linear (>2.5)");
}

#[ignore = "perf gate — run with: cargo test --release -- --ignored perf_"]
#[test]
fn perf_float_heavy_scaling() {
    let (ratio, t1, t2) = scaling_ratio(perf_float_heavy_body, 320);
    println!("PERF float-heavy: N=320 {t1:.1}ms, 2N=640 {t2:.1}ms → ratio {ratio:.2} (linear ≈ 2.0)");
    assert!(ratio < 2.7, "float-heavy layout scaling {ratio:.2} is super-linear (>2.7)");
}

// ─── fixpoint perf contract ──────────────────────────────────────────────────
// LayoutStats gates over the checkpoint, detector and fixpoint machinery,
// pinned by standing tests. The zero-asserts are
// non-ignored: they pin that float-free docs and the common paragraph-relative
// float docs never capture a checkpoint, never re-lay, never demote — the
// "float-free docs pay ~zero" contract. The scaling gate exercises the
// cursor-independent class the existing heavy gate never enters (its floats
// are paragraph-relative, so `doc_has_page_margin_wrap_float` stays false).

fn perf_page_margin_float_body(n: usize) -> String {
    // Every 8th paragraph anchors an INSET wrapSquare text box pinned to the
    // PAGE (cursor-independent V — the fixpoint trigger class),
    // mid-page so its band overlaps ordinarily-laid text. This arms
    // doc_has_page_margin_wrap_float and, later, checkpoint capture + the
    // fixpoint; float count scales with N so linear float work keeps a ~2.0
    // ratio and `pages_relaid` must stay within the per-float lifetime bound.
    const BOX_EMU: i64 = 1_828_800;
    const PAGE_V_EMU: i64 = 2_743_200; // 3in from page top: mid-content
    let box_xml = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>3657600</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>{PAGE_V_EMU}</wp:posOffset></wp:positionV><wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapSquare wrapText="left"/><wp:docPr id="1" name="PM"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">PM.</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#);
    (0..n).map(|i| {
        if i % 8 == 0 { format!("<w:p>{box_xml}{}</w:p>", r("", &filler(i, 5))) }
        else { p("", &r("", &filler(i, 5))) }
    }).collect()
}

#[test]
fn layout_stats_zero_for_float_free_doc() {
    let viewer = layout(perf_docx(&perf_float_free_body(40)));
    assert_eq!(
        viewer.layout_stats(), LayoutStats::default(),
        "float-free doc must not capture checkpoints, re-lay, demote, or detect violations"
    );
    assert!(viewer.violation_log.borrow().is_empty(),
        "float-free doc must fire no violations (no cursor-independent float ⇒ detector empty)");
}

#[test]
fn layout_stats_zero_for_paragraph_float_doc() {
    // Paragraph-relative floats are cursor-DEPENDENT: outside the fixpoint's
    // trigger class by construction. The hot path must stay stats-silent.
    let viewer = layout(perf_docx(&perf_float_heavy_body(40)));
    assert_eq!(
        viewer.layout_stats(), LayoutStats::default(),
        "paragraph-relative floats must never enter the fixpoint machinery"
    );
    assert!(viewer.violation_log.borrow().is_empty(),
        "paragraph-relative-float doc must fire no violations (cursor-dependent ⇒ detector filters them out)");
}

#[test]
fn checkpoint_capture_fires_when_gated() {
    // UNFORCED: a page/margin-float doc arms doc_has_page_margin_wrap_float,
    // so production capture fires on its own — every page start captures,
    // and every checkpoint of this plain doc is VALID (resume present).
    let viewer = layout(perf_docx(&perf_page_margin_float_body(24)));
    let stats = viewer.layout_stats();
    assert!(stats.checkpoints_captured > 0, "gated doc must capture checkpoints");
    let log = viewer.checkpoint_log.borrow();
    assert_eq!(
        stats.checkpoints_captured as usize,
        log.len(),
        "counter must count exactly the logged captures"
    );
    assert!(
        log.iter().all(|(_, ck)| ck.resume.is_some()),
        "plain-doc checkpoints must all be VALID (no documented exclusion expected)"
    );
    drop(log);

    // FORCED: a float-free doc captures only under the test override — first
    // capture is the document's page 0 (section entry, site c).
    let mut viewer = match Viewer::new() {
        Ok(v) => v,
        Err(_) => panic!("Viewer::new failed"),
    };
    load_test_fonts(&mut viewer);
    viewer.load_docx(perf_docx(&perf_float_free_body(40))).expect("load_docx");
    viewer.force_capture.set(true);
    viewer.run_layout_native().expect("run_layout_native");
    let log = viewer.checkpoint_log.borrow();
    assert!(!log.is_empty(), "forced capture must log checkpoints");
    assert_eq!(log[0].0, 0, "first checkpoint is the document's page 0");
}

#[ignore = "perf gate — run with: cargo test --release -- --ignored perf_"]
#[test]
fn perf_page_margin_float_heavy_scaling() {
    let (ratio, t1, t2) = scaling_ratio(perf_page_margin_float_body, 320);
    println!("PERF page-margin-float: N=320 {t1:.1}ms, 2N=640 {t2:.1}ms → ratio {ratio:.2} (linear ≈ 2.0)");
    assert!(ratio < 2.7, "page/margin-float layout scaling {ratio:.2} is super-linear (>2.7)");

    // Timing-noise-free linearity witness: re-lays are bounded per float
    // LIFETIME (≤3 lays/page batched + ≤1 demotion-lay/float), never per
    // iteration-count. The bound bites whenever the fixpoint re-lays a page.
    let n = 640;
    let viewer = layout(perf_docx(&perf_page_margin_float_body(n)));
    let stats = viewer.layout_stats();
    let pages = viewer.pages.borrow().len() as u32;
    let floats = (n as u32).div_ceil(8);
    assert!(
        stats.pages_relaid <= 3 * pages + floats,
        "pages_relaid {} exceeds the fixpoint bound 3*{pages}+{floats}",
        stats.pages_relaid
    );
}


// ─── object hit-test survives clearImageBytes (bug fix) ──────────────────────
//
// BUG 2 regression: `hit_test_object` used to build `is_image` from `self.images`
// (the raw bytes). The memory optimization frees those bytes via
// `clearImageBytes` after the main-thread decode, so in the post-decode steady
// state EVERY image `contains_key` was false ⇒ `is_image` false ⇒ NO image object
// could be selected (hit returned None). The fix retains the image-rel SET
// (`image_rel_ids`) independently of the bytes. This test proves the hit still
// lands AFTER `clearImageBytes` — the exact regression.
#[test]
fn object_hit_test_survives_clear_image_bytes() {
    use crate::wml::select::hit_test_object_impl;

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/image/image-anchored.docx"
    );
    let docx = std::fs::read(path)
        .unwrap_or_else(|_| panic!("fixture missing: {path}"));
    let viewer = layout(docx);

    // The anchored image (rId1) is the only object; hit its painted centre.
    let pages = viewer.pages.borrow();
    let pg = pages.get(0).expect("page 0");
    let ai = pg
        .anchored_images
        .get(0)
        .expect("fixture has one anchored image");
    let (cx, cy) = (ai.x + ai.width_px / 2.0, ai.y + ai.height_px / 2.0);
    let rel = ai.rel_id.clone();

    let charts = viewer.chart_xml.borrow();
    let hit_at = || {
        let image_rels = viewer.image_rel_ids.borrow();
        let is_image = |r: &str| image_rels.contains(r) && !charts.contains_key(r);
        let is_chart = |r: &str| charts.contains_key(r);
        hit_test_object_impl(pg, cx, cy, &is_image, &is_chart)
    };

    // BEFORE the byte-clear: the raw bytes ARE present and the hit lands.
    assert!(
        viewer.images.borrow().contains_key(&rel),
        "precondition: image bytes present at load"
    );
    let before = hit_at().expect("hit before clearImageBytes");
    assert_eq!(before.rel_id, rel);

    // The memory optimization: free the raw bytes.
    viewer.clear_image_bytes();
    assert!(
        viewer.images.borrow().is_empty(),
        "clearImageBytes frees the raw bytes"
    );
    // …but the retained rel SET survives, so the object still hits (THE FIX).
    let after = hit_at().expect("hit AFTER clearImageBytes — bug 2 regression");
    assert_eq!(after.rel_id, rel);
    assert_eq!(after.kind, before.kind);
}

// ─── ANCHORED image rides along on text copy ─────────────────────────────────
//
// Word behaviour: copying a TEXT range that covers a floating image's
// anchor paragraph brings the image along on paste. Before this feature the
// float was silently DROPPED (worst failure mode: silent data loss). The
// linkage is captured on `ParaMeta.anchored_images` at the cache-build fold
// (paragraph.rs) and emitted by `extract_range_impl` as a trailing zero-width
// image run. v1 inclusion is PARA-LEVEL (anchor paragraph ∈ range ⇒ included);
// Word is char-position-precise — a documented deviation.
#[test]
fn extract_range_carries_anchored_image() {
    use crate::engine::fragment::Block;
    use crate::wml::select::{extract_range_impl, TextPos};

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/image/image-anchored.docx"
    );
    let docx = std::fs::read(path).unwrap_or_else(|_| panic!("fixture missing: {path}"));
    let viewer = layout(docx);

    // The layout painted one anchored image; its carrier is stamped with the
    // stable id of its anchor paragraph (the inert tint linkage).
    let pages = viewer.pages.borrow();
    let ai = pages
        .iter()
        .flat_map(|p| p.anchored_images.iter())
        .next()
        .expect("fixture has one anchored image");
    let anchor_para = ai
        .anchor_para
        .expect("anchored image carrier must be stamped with its anchor para");

    // The side table recorded the SAME anchor with DISPLAY-px dims.
    let paras = viewer.para_meta.borrow();
    let meta = paras
        .get(anchor_para as usize)
        .expect("anchor para id indexes the ParaMeta side table");
    assert_eq!(meta.anchored_images.len(), 1);
    let rec = &meta.anchored_images[0];
    assert_eq!(rec.rel_id, ai.rel_id);
    assert!((rec.w_px - ai.width_px).abs() < 1e-9, "wPx = anchor DISPLAY px");
    assert!((rec.h_px - ai.height_px).abs() < 1e-9, "hPx = anchor DISPLAY px");

    // Extract a range covering the anchor paragraph → the image run is emitted
    // (trailing, zero-width) with the recorded dims.
    let tables = viewer.table_meta.borrow();
    let end_byte = meta.logical_text.len().max(1) as u32;
    let frag = extract_range_impl(
        &paras,
        &tables,
        TextPos::new(anchor_para, 0),
        TextPos::new(anchor_para, end_byte),
    );
    let img_runs: Vec<_> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p),
            _ => None,
        })
        .flat_map(|p| p.runs.iter())
        .filter(|r| r.image.is_some())
        .collect();
    assert_eq!(img_runs.len(), 1, "the swept-in float emits exactly once");
    let img = img_runs[0].image.as_ref().unwrap();
    assert_eq!(img.rel_id, rec.rel_id);
    assert!(img.rel_id.starts_with("rId"), "a raw blip rel, never chart::");
    assert!((img.w_px - rec.w_px).abs() < 1e-9);
    assert!((img.h_px - rec.h_px).abs() < 1e-9);
    assert_eq!(img_runs[0].text, "", "anchored image run is zero-width");

    // A range on a DIFFERENT paragraph does not sweep the float in.
    let other = if anchor_para == 0 { 1 } else { 0 };
    if let Some(om) = paras.get(other as usize) {
        let oe = om.logical_text.len() as u32;
        let frag2 = extract_range_impl(
            &paras,
            &tables,
            TextPos::new(other, 0),
            TextPos::new(other, oe.max(1)),
        );
        let any_img = frag2.blocks.iter().any(|b| match b {
            Block::Para(p) => p.runs.iter().any(|r| r.image.is_some()),
            Block::Table(t) => t.rows.iter().any(|row| {
                row.cells.iter().any(|c| {
                    c.blocks.iter().any(|cb| match cb {
                        Block::Para(p) => p.runs.iter().any(|r| r.image.is_some()),
                        _ => false,
                    })
                })
            }),
        });
        assert!(!any_img, "a range NOT covering the anchor para emits no image");
    }
}

// ─── WML tabs cluster (bar tabs, hierarchy merge, RTL, unequal cols) ──
//
// Synthetic fixtures for the four tab fixes. Positions are exact by
// construction: twips_to_px(t) = t/15 at 96dpi (720tw = 48px), Letter page
// with 1" margins → body content spans x = 96..720.

/// Minimal docx: given styles.xml body (`<w:styles>` inner) + document body.
fn tabs_docx(styles_inner: &str, body: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>{styles_inner}</w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

const TABS_DOC_DEFAULTS_FONT: &str = r#"<w:rPrDefault><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="24"/></w:rPr></w:rPrDefault>"#;

/// Per-item `(text, absolute_x, width)` of one paged line, in VISUAL order.
fn line_item_positions(line: &PagedLine) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for seg in &line.segments {
        let mut x = seg.x_start;
        for it in &seg.items {
            out.push((it.text.clone(), x, it.width));
            x += it.width;
        }
    }
    out
}

fn body_lines(viewer: &Viewer) -> Vec<PagedLine> {
    let pages = viewer.pages.borrow();
    pages.iter()
        .flat_map(|pg| pg.elements.iter())
        .filter_map(|el| match el {
            PageElement::Line(l) => Some(l.clone()),
            PageElement::TableRow(_) => None,
        })
        .collect()
}

/// Hierarchy merge — §17.3.1.38: "tab stops at each level in the style hierarchy are added
/// to each other to determine the full set of tab stops", keyed by position
/// (nearest definition wins per position), with §17.18.84 val="clear" removing
/// the inherited stop. Chain: docDefaults L@720 → Base L@2880 + L@3600 →
/// Derived (basedOn Base) C@720 (position override) + clear@2880 (removal) →
/// direct pPr L@4320 (accumulate). Merged: C@48px, L@240px, L@288px.
#[test]
fn tab_stops_merge_position_keyed_across_hierarchy() {
    let styles = format!(
        r#"<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}<w:pPrDefault><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr></w:pPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:styleId="Base"><w:name w:val="Base"/><w:pPr><w:tabs><w:tab w:val="left" w:pos="2880"/><w:tab w:val="left" w:pos="3600"/></w:tabs></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="Derived"><w:name w:val="Derived"/><w:basedOn w:val="Base"/><w:pPr><w:tabs><w:tab w:val="clear" w:pos="2880"/><w:tab w:val="center" w:pos="720"/></w:tabs></w:pPr></w:style>"#
    );
    let body = p(
        r#"<w:pStyle w:val="Derived"/><w:tabs><w:tab w:val="left" w:pos="4320"/></w:tabs>"#,
        &r("", "A\tB\tC\tD"),
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);
    assert!(!lines.is_empty(), "one body line expected");
    let items = line_item_positions(&lines[0]);
    let find = |t: &str| items.iter().find(|(txt, _, _)| txt == t)
        .unwrap_or_else(|| panic!("item {t:?} not found in {items:?}"));

    // Derived's center@720 OVERRIDES docDefaults' left@720 at the same
    // position: B is CENTERED on x=96+48=144.
    let (_, bx, bw) = find("B");
    assert!(((bx + bw / 2.0) - 144.0).abs() < 0.1, "B center {} != 144 (same-position override)", bx + bw / 2.0);
    // Derived's clear@2880 REMOVED Base's stop there: C lands on Base's
    // NEXT stop 3600tw → x=96+240=336 (not 96+192=288).
    let (_, cx, _) = find("C");
    assert!((cx - 336.0).abs() < 0.1, "C at {cx} != 336 (clear must remove the inherited 2880 stop)");
    // The direct-pPr stop ACCUMULATES with the style chain: D at 96+288=384.
    let (_, dx, _) = find("D");
    assert!((dx - 384.0).abs() < 0.1, "D at {dx} != 384 (direct pPr accumulates, not replaces)");
}

/// §17.3.1.37 — a custom tab-stop `pos` is measured from the PAGE (leading text)
/// MARGIN, NOT the paragraph indent. A TOC-shaped entry (left indent + a
/// right-aligned dot-leader tab near the text margin + a trailing page number)
/// must keep the number and its leader on the SAME line as the entry text.
/// Pre-fix the margin-relative right-tab is placed `indent` px too far right, so
/// the page number overflows `available` and drops to a second line.
#[test]
fn indented_right_tab_keeps_page_number_on_same_line() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    // 1in left indent (1440tw = 96px); a right tab w/ dot leader at 9000tw (600px
    // from the LEFT text margin). Explicit US-Letter section, 1in margins:
    //   content_width = 816 - 96 - 96 = 624px;  available = 624 - 96 = 528px.
    // The stop sits at 600px in the MARGIN frame → pre-fix it exceeds `available`
    // (528) and the "5" wraps; post-fix it maps to 600 - 96 = 504px < 528 and fits.
    let body = format!(
        "{}{}",
        p(
            r#"<w:ind w:left="1440"/><w:tabs><w:tab w:val="right" w:pos="9000" w:leader="dot"/></w:tabs>"#,
            &r("", "Chapter One\t5"),
        ),
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);
    assert_eq!(
        lines.len(), 1,
        "TOC entry wrapped to {} lines — the indented right-tab overflowed by the \
         indent (§17.3.1.37: `pos` is margin-relative, not indent-relative)",
        lines.len()
    );
    // The page number sits on that one line and its right edge stays within the
    // content box (the right tab pulled it left to the stop, not past the margin).
    let items = line_item_positions(&lines[0]);
    let (_, nx, nw) = items.iter().find(|(t, _, _)| t.contains('5'))
        .unwrap_or_else(|| panic!("page number '5' missing from {items:?}"));
    assert!(
        *nx + *nw <= lines[0].content_right + 0.5,
        "page number right edge {} overflows content_right {}",
        nx + nw, lines[0].content_right
    );
}

/// Bar tabs — §17.18.84 "bar": "does not result in a custom tab stop in the parent
/// paragraph (this tab stop location shall be skipped when positioning custom
/// tab characters), but instead shall be used to draw a vertical line (or bar)
/// at this location". Advance skips the bar stop; every line of the paragraph
/// carries the rule position; other paragraphs are untouched.
#[test]
fn bar_tab_rules_on_every_line_without_advancing_text() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let body = format!(
        "{}{}",
        p(
            r#"<w:tabs><w:tab w:val="bar" w:pos="2160"/><w:tab w:val="left" w:pos="2880"/></w:tabs>"#,
            &r("", &format!("X\tY {}", filler(0, 4))),
        ),
        p("", &r("", "control paragraph without tabs")),
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);
    assert!(lines.len() >= 3, "expected a wrapped tab paragraph + control, got {} lines", lines.len());

    // The tab advances to the LEFT stop at 2880tw (x=96+192=288) — the bar at
    // 2160tw is skipped for positioning (old behavior put Y at 96+144=240).
    let items = line_item_positions(&lines[0]);
    let (_, yx, _) = items.iter().find(|(t, _, _)| t.starts_with('Y'))
        .unwrap_or_else(|| panic!("item starting with Y not found in {items:?}"));
    assert!((yx - 288.0).abs() < 0.1, "Y at {yx} != 288 (bar must not act as an advance stop)");

    // Every line of the bar paragraph draws the rule at x=96+144=240.
    let bar_para = lines[0].para;
    let para_lines: Vec<_> = lines.iter().filter(|l| l.para == bar_para).collect();
    assert!(para_lines.len() >= 2, "bar paragraph should wrap to 2+ lines");
    for (i, l) in para_lines.iter().enumerate() {
        assert_eq!(l.bar_tabs.len(), 1, "line {i} of the bar paragraph must carry ONE bar rule");
        assert!((l.bar_tabs[0] - 240.0).abs() < 0.1, "line {i} bar rule at {} != 240", l.bar_tabs[0]);
    }
    // The control paragraph carries none.
    let control = lines.iter().find(|l| l.para != bar_para).expect("control line");
    assert!(control.bar_tabs.is_empty(), "tab-free paragraph must have no bar rules");
}

/// Bar-tab paint half — `render_line` strokes each bar rule as a vertical hairline
/// spanning the line box (same extent idiom as the paragraph side borders).
#[test]
fn bar_tab_paints_vertical_rule_spanning_line_box() {
    use super::engine::displaylist::{DrawCmd, RecordingPainter};
    let line = PagedLine {
        segments: Vec::new(),
        para: 0,
        baseline_y: 120.0,
        para_shading: None,
        line_height: 20.0,
        content_left: 96.0,
        content_right: 720.0,
        border_top: None, border_bottom: None, border_left: None, border_right: None,
        bar_tabs: vec![240.0],
        is_first_line: true,
        is_last_line: true,
    };
    let p = RecordingPainter::new();
    let bitmaps = std::collections::HashMap::new();
    let charts = std::collections::HashMap::new();
    super::wml::render::render_line(&p, &line, &bitmaps, &charts, false).expect("render_line");
    let cmds = p.cmds();
    // bdr_top = baseline - lh + 0.15*lh = 120 - 20 + 3 = 103; bottom = 123.
    let has_move = cmds.iter().any(|c| matches!(c, DrawCmd::MoveTo { x, y } if (*x - 240.0).abs() < 1e-9 && (*y - 103.0).abs() < 1e-9));
    let has_line = cmds.iter().any(|c| matches!(c, DrawCmd::LineTo { x, y } if (*x - 240.0).abs() < 1e-9 && (*y - 123.0).abs() < 1e-9));
    let has_stroke = cmds.iter().any(|c| matches!(c, DrawCmd::Stroke));
    let has_color = cmds.iter().any(|c| matches!(c, DrawCmd::SetStrokeStyle(s) if s == super::DEFAULT_TEXT_COLOR));
    assert!(has_move && has_line && has_stroke && has_color,
        "bar rule stroke missing: move={has_move} line={has_line} stroke={has_stroke} color={has_color}\n{cmds:?}");
}

/// Unequal columns — the unequal-columns reflow re-packs with the paragraph's RESOLVED tab
/// stops (carried on `ParagraphCache::tab_stops`), not an empty set. The stop
/// at 1200tw (80px) is OFF the 720tw default grid, so the old empty-custom
/// re-pack (default-interval stops only) would land B at 96+48=144.
#[test]
fn unequal_cols_reflow_keeps_custom_tab_stops() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    // Short page (content 4320−2880 = 1440tw = 96px ≈ 6 lines) plus filler so
    // column 1 OVERFLOWS into column 2: col_idx then reaches the last column
    // and last-page balancing (§17.6.3) is SKIPPED. That matters because the
    // balancing rebuild re-places the pre-packed `cache.lines` — which were
    // packed WITH the paragraph's stops on the main path — so a one-paragraph
    // fixture passes even with the UnequalCols-arm stops reverted to empty.
    // With balancing skipped, the landed geometry comes from the arm's own
    // pack_lines call, which is what this test pins.
    let filler: String = (0..10).map(|_| p("", &r("", "filler"))).collect();
    let body = format!(
        r#"{}{}<w:sectPr><w:pgSz w:w="12240" w:h="4320"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720" w:equalWidth="0"><w:col w:w="2800" w:space="720"/><w:col w:w="5840"/></w:cols></w:sectPr>"#,
        p(
            r#"<w:tabs><w:tab w:val="left" w:pos="1200"/></w:tabs>"#,
            &r("", "A\tB"),
        ),
        filler,
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);
    let b_items = lines.iter()
        .map(line_item_positions)
        .find(|items| items.iter().any(|(t, _, _)| t == "B"))
        .expect("no line contains item B");
    let (_, bx, _) = b_items.iter().find(|(t, _, _)| t == "B").unwrap();
    assert!((bx - 176.0).abs() < 0.1, "B at {bx} != 176 (col1 left 96 + custom stop 80)");
    // Fixture guard: the filler really used column 2 (left edge 96 + 2800tw +
    // 720tw space ≈ 330.7px). If this fires, the fixture shrank and balancing
    // is masking the arm again — the pin above proves nothing.
    assert!(
        lines.iter().any(|l| l.segments.first().is_some_and(|s| s.x_start > 320.0)),
        "no line landed in column 2 — balancing not skipped, fixture is vacuous"
    );
}

/// RTL tabs — §17.3.1.37: "A tab stop location shall always be measured relative to
/// the leading edge of the paragraph in which it is used (that is … the right
/// edge for a right-to-left paragraph)", and §17.18.84 start/end alignment is
/// leading/trailing-edge relative. Our packer resolves tabs in LOGICAL advance
/// space — which per the spec IS leading-edge-relative — and the base-RTL
/// End-alignment (`rtl_swap_jc`) plus the UAX#9 L2 reorder map logical
/// distances onto the right page edge, so a start-tab at 2880tw places the
/// following text's leading (RIGHT) edge exactly 192px left of the content
/// right edge. This test pins the composition numerically.
#[test]
fn rtl_paragraph_tab_measures_from_right_edge() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let body = p(
        r#"<w:bidi/><w:tabs><w:tab w:val="left" w:pos="2880"/></w:tabs>"#,
        &r("", "שלום\tעולם"),
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);
    assert!(!lines.is_empty(), "one body line expected");
    let items = line_item_positions(&lines[0]);
    assert!(items.len() >= 3, "expected [post-tab, tab, pre-tab] visual items, got {items:?}");

    // Visual order after the L2 reorder: the post-tab word paints FIRST
    // (leftmost), the pre-tab word LAST (rightmost, at the leading edge).
    assert_eq!(items.first().unwrap().0, "עולם", "post-tab word must be visually leftmost");
    assert_eq!(items.last().unwrap().0, "שלום", "pre-tab word must be visually rightmost");

    // The pre-tab word's trailing (visual RIGHT) edge sits at the content
    // right edge x=720 (base-RTL Start → End alignment).
    let (_, ax, aw) = items.last().unwrap();
    assert!((ax + aw - 720.0).abs() < 0.1, "שלום right edge {} != 720", ax + aw);

    // The post-tab word's LEADING (right) edge sits at the stop: 192px from
    // the right edge → x=720-192=528.
    let (_, bx, bw) = items.first().unwrap();
    assert!((bx + bw - 528.0).abs() < 0.1, "עולם leading edge {} != 528 (stop measured from the RIGHT edge)", bx + bw);
}

/// §17.3.1.37: "A tab stop location shall always be measured relative to
/// the leading edge of the paragraph", i.e. relative to the leading edge of the
/// LINE the tab sits on. A tab on line 2+ of a SOFT-wrapped paragraph must
/// therefore resolve against that line's own advance, not against the running
/// total since the paragraph began.
///
/// Tab widths used to be resolved in a pre-pass over the whole paragraph, before
/// any line breaking existed to consult — and that pass reset its cursor only at
/// a mandatory/page break, never at a soft wrap. So the tab below was measured
/// from ~line 1's full width, sailed past the 2880tw custom stop (`next_stop`
/// only returns stops ahead of the cursor) and fell through to the next default
/// interval, landing the post-tab word a few px after "AB" instead of at the
/// stop. Resolution now happens inside the packing loop, where the line is known.
#[test]
fn tab_on_a_soft_wrapped_line_measures_from_that_line() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    // Exactly one line's worth of filler (16 × 39.125px fills the 624px content
    // box under the legacy trailing-blank reserve), so "AB" opens line 1 and the
    // tab's line-relative x is just AB's own advance.
    let filler = "wrap ".repeat(16);
    let body = p(
        r#"<w:tabs><w:tab w:val="left" w:pos="2880"/></w:tabs>"#,
        &r("", &format!("{filler}AB\tCD")),
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);

    // Fixture guard: the tab must land on a SOFT-wrapped line, not line 0 —
    // on line 0 the old pre-pass was already correct and the test is vacuous.
    let tab_line = lines.iter().position(|l| {
        line_item_positions(l).iter().any(|(t, _, _)| t == "CD")
    }).expect("no line contains item CD");
    assert!(
        tab_line > 0,
        "the tab landed on line 0 — the fixture no longer exercises the soft-wrap reset"
    );

    let items = line_item_positions(&lines[tab_line]);
    // Fixture guard 2: "AB" must OPEN that line. If the filler drifts and AB
    // lands mid-line, its line-relative x is already past the 2880tw stop and
    // the default interval takes over — the expectation below would then be
    // wrong rather than the code.
    assert_eq!(
        items.first().map(|(t, _, _)| t.as_str()), Some("AB"),
        "AB must open the wrapped line for the stop to be reachable; got {items:?}"
    );
    let (_, cx, _) = items.iter().find(|(t, _, _)| t == "CD")
        .unwrap_or_else(|| panic!("item CD not found in {items:?}"));
    // Same stop, same expectation as the line-0 control below: content left 96
    // plus the 2880tw (192px) stop.
    assert!(
        (cx - 288.0).abs() < 0.1,
        "CD at {cx} != 288 — the tab on line {tab_line} was measured from the \
         PARAGRAPH's advance, not from its own line's leading edge (§17.3.1.37)"
    );
}

/// RTL tabs, LTR control — the same stop in a left-to-right paragraph measures from
/// the LEFT edge: the post-tab word STARTS at 96+192=288.
#[test]
fn ltr_paragraph_tab_measures_from_left_edge() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let body = p(
        r#"<w:tabs><w:tab w:val="left" w:pos="2880"/></w:tabs>"#,
        &r("", "AB\tCD"),
    );
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = body_lines(&viewer);
    let items = line_item_positions(&lines[0]);
    let (_, cx, _) = items.iter().find(|(t, _, _)| t == "CD")
        .unwrap_or_else(|| panic!("item CD not found in {items:?}"));
    assert!((cx - 288.0).abs() < 0.1, "CD at {cx} != 288");
}

// ─── numbering: numStyleLink resolution + level rPr ─────────────────────────
// §17.9.21 numStyleLink / §17.9.27 styleLink: an abstractNum that is a
// REFERENCE to a numbering style, whose pPr/numPr/numId names the num whose
// abstractNum (carrying the matching styleLink) holds the real levels.
// §17.9.24: the level's OWN rPr formats the numbering text (marker) only.
//
// VACUITY NOTE: a level-less abstractNum does NOT drop the marker — the
// engine synthesizes a default bullet ("•", left=720·(ilvl+1), hanging=360)
// (numbering.rs). Tests therefore assert lvlText CONTENT + level GEOMETRY,
// never mere marker presence.

/// Minimal docx with word/numbering.xml + word/styles.xml (Arimo 11pt
/// docDefaults) around the given body paragraphs.
fn numbering_docx(styles_extra: &str, numbering_inner: &str, body: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/></w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr/></w:pPrDefault>
  </w:docDefaults>
  {styles_extra}
</w:styles>"#
    );
    let numbering = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering {W_NS}>{numbering_inner}</w:numbering>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}<w:sectPr>
  <w:pgSz w:w="12240" w:h="15840"/>
  <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
</w:sectPr></w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
        ("word/numbering.xml", numbering.into_bytes()),
    ])
}

/// A body paragraph carrying a direct `numPr` (ilvl 0) reference.
fn num_p(num_id: i64, text: &str) -> String {
    p(
        &format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{num_id}"/></w:numPr>"#),
        &r("", text),
    )
}

/// abstractNum 0 = pure numStyleLink reference → numbering style "ListNums" →
/// numId 2 → abstractNum 1 (the styleLink-carrying definer: decimal "%1)",
/// start=3, ind left=1440 hanging=360). numId 1 → abs 0 (the reference side).
fn numstylelink_docx() -> Vec<u8> {
    let numbering_inner = r#"
  <w:abstractNum w:abstractNumId="0">
    <w:numStyleLink w:val="ListNums"/>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:styleLink w:val="ListNums"/>
    <w:lvl w:ilvl="0">
      <w:start w:val="3"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1)"/>
      <w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#;
    let styles_extra = r#"
  <w:style w:type="numbering" w:styleId="ListNums">
    <w:name w:val="List Nums"/>
    <w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr>
  </w:style>"#;
    let body = format!(
        "{}{}{}",
        num_p(1, "Alpha references through the style"),
        num_p(1, "Beta references through the style"),
        num_p(2, "Gamma uses the defining num directly"),
    );
    numbering_docx(styles_extra, numbering_inner, &body)
}

/// T1 (numStyleLink, §17.9.21/§17.9.27) — a paragraph on the REFERENCE num renders the
/// chased level's lvlText ("3)"/"4)", start=3) at the chased indent (1440tw),
/// not the synthesized default bullet at 720tw.
#[test]
fn num_style_link_resolves_through_numbering_style() {
    let viewer = layout(numstylelink_docx());
    let lines = body_lines(&viewer);
    assert!(lines.len() >= 3, "expected 3 numbered paragraphs, got {} lines", lines.len());
    let m0 = &lines[0].segments[0].items[0];
    let m1 = &lines[1].segments[0].items[0];
    assert_eq!(
        m0.text, "3)",
        "first marker must be the chased level's lvlText at start=3 (§17.9.21) — \
         a default bullet means the numStyleLink chase failed"
    );
    assert_eq!(m1.text, "4)", "second marker must advance the counter");
    // Chased level geometry: page margin 1440tw (96px) + ind left 1440tw (96px)
    // − hanging 360tw (24px) = 168px. The default-bullet fallback (left 720tw)
    // would start at 120px.
    let x0 = lines[0].segments[0].x_start;
    assert!(
        (x0 - 168.0).abs() < 0.5,
        "marker line starts at x{x0:.2}, expected 168 (chased ind left=1440 hanging=360); \
         120 = the default-bullet 720tw fallback (chase not applied)"
    );
}

/// T2 (numStyleLink floor) — counters stay keyed by the paragraph-facing num: the
/// DEFINING num (numId=2) is NOT advanced by the two preceding paragraphs on
/// the REFERENCING num (numId=1); it starts fresh at "3)".
///
/// Scope: this topology has two DISTINCT abstractNum ids (one linking), where
/// independent counters match Word: counters belong to the instance's own
/// abstract list, not the one the chase reaches. Two nums on the SAME
/// abstract share one count (`num_instances_continue_their_abstract_list`).
/// Note this test does not detect chase removal (numId=2
/// resolves directly either way) — that is T1's job; this pins counter
/// non-aliasing only.
#[test]
fn defining_num_keeps_independent_counter() {
    let viewer = layout(numstylelink_docx());
    let lines = body_lines(&viewer);
    let m2 = &lines[2].segments[0].items[0];
    assert_eq!(
        m2.text, "3)",
        "numId=2 must keep its own counter (no aliasing with the referencing num)"
    );
}

/// T3 (numStyleLink) — a numStyleLink CYCLE (abs 0 → style A → num 2 → abs 1 → style A
/// → num 2 → abs 1 → …) must terminate via the depth cap and fall back to the
/// synthesized default bullet (the final abstract has no levels).
///
/// Note this test does not detect chase removal (no-chase also yields the
/// default bullet) — that is T1's job; this pins TERMINATION only (with the
/// cap removed the layout hangs, verified by removing it).
#[test]
fn num_style_link_cycle_terminates() {
    let numbering_inner = r#"
  <w:abstractNum w:abstractNumId="0">
    <w:numStyleLink w:val="A"/>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:numStyleLink w:val="A"/>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#;
    let styles_extra = r#"
  <w:style w:type="numbering" w:styleId="A">
    <w:name w:val="A"/>
    <w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr>
  </w:style>"#;
    let body = num_p(1, "Cycle must not hang the layout");
    let viewer = layout(numbering_docx(styles_extra, &numbering_inner, &body));
    let lines = body_lines(&viewer);
    let marker = &lines[0].segments[0].items[0];
    assert_eq!(
        marker.text, "\u{2022}",
        "cyclic chase must terminate at the default synthesized bullet"
    );
}

/// One abstractNum, one level (ilvl 0) with the given numFmt/lvlText/rPr;
/// one body paragraph on numId=1 whose run carries `run_rpr`.
fn single_level_docx(num_fmt: &str, lvl_text: &str, lvl_rpr: &str, run_rpr: &str) -> Vec<u8> {
    let numbering_inner = format!(
        r#"
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="{num_fmt}"/>
      <w:lvlText w:val="{lvl_text}"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
      {lvl_rpr}
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#
    );
    let body = p(
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
        &r(run_rpr, "Body text stays plain"),
    );
    numbering_docx("", &numbering_inner, &body)
}

/// T4 (level rPr, §17.9.24) — the level's OWN rPr (b + sz 32 + color FF0000) formats
/// the MARKER only; the first text run keeps its plain 11pt style. Pins the
/// "affects only the numbering text itself" boundary in BOTH directions.
#[test]
fn level_rpr_formats_marker_only() {
    let docx = single_level_docx(
        "bullet",
        "\u{2022}",
        r#"<w:rPr><w:b/><w:sz w:val="32"/><w:color w:val="FF0000"/></w:rPr>"#,
        "",
    );
    let viewer = layout(docx);
    let lines = body_lines(&viewer);
    let seg = &lines[0].segments[0];
    let marker = &seg.items[0];
    assert!(marker.style.bold, "level rPr <w:b/> must bold the marker (§17.9.24)");
    assert_eq!(marker.style.font_pt, 16.0, "level rPr sz=32 half-points → 16pt marker");
    assert_eq!(marker.style.color, "#FF0000", "level rPr color must apply to the marker");
    let text_item = &seg.items[1];
    assert!(!text_item.style.bold, "level rPr must NOT bleed into the text run");
    assert_eq!(text_item.style.font_pt, 11.0, "text run keeps the 11pt docDefault");
}

/// T5 (level rPr) — a level rPr naming an UNSHIPPED symbol font (Symbol) must keep
/// the run-derived family (the U+F0B7→• remap keeps today's face/advance) while
/// the SIZE still applies. Guards both the keep-base-on-miss family path and
/// the naive-apply variant (family would flip to the resolved default).
///
/// A SECOND family is registered under the default name ("Calibri" =
/// DEFAULT_FONT_FAMILY) so the fallback default is semantically distinct from
/// the run-derived family: in the single-font harness "keep the base" and
/// "apply the fallback default" would otherwise differ only by letter case
/// (default_family_name lowercases), and a font-cache case-normalization
/// cleanup would silently vacuate the family half of this test.
#[test]
fn symbol_family_kept_but_size_applies() {
    let docx = single_level_docx(
        "bullet",
        "&#xF0B7;",
        r#"<w:rPr><w:rFonts w:ascii="Symbol" w:hAnsi="Symbol"/><w:sz w:val="48"/></w:rPr>"#,
        "",
    );
    let mut viewer = match Viewer::new() {
        Ok(v) => v,
        Err(_) => panic!("Viewer::new failed"),
    };
    load_test_fonts(&mut viewer);
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts");
    let bytes = std::fs::read(format!("{dir}/Arimo-Regular.ttf")).expect("test font");
    viewer.load_font("Calibri", bytes, 400, false).expect("load default-name family");
    if viewer.load_docx(docx).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    let lines = body_lines(&viewer);
    let seg = &lines[0].segments[0];
    let marker = &seg.items[0];
    let text_item = &seg.items[1];
    assert_eq!(marker.text, "\u{2022}", "PUA bullet must remap to •");
    assert_eq!(
        marker.style.family, text_item.style.family,
        "Symbol is not shipped → try_resolve_font misses → marker keeps the run-derived family"
    );
    assert_ne!(
        marker.style.family.to_lowercase(), "calibri",
        "marker must NOT fall to the default family on miss (keep-base, not naive-apply)"
    );
    assert_eq!(marker.style.font_pt, 24.0, "level rPr sz=48 half-points → 24pt marker");
}

/// T6 (level rPr, §17.9.24) — the LEVEL's own <w:u> survives the run-decoration strip
/// (order is load-bearing: strip first, overlay after), and the decoration
/// extent clamps to the glyphs (content_width < width — the rule must not run
/// across the baked NBSP gap + hanging-slot pad, which are not lvlText).
#[test]
fn level_underline_composes_after_strip() {
    let docx = single_level_docx(
        "decimal",
        "%1.",
        r#"<w:rPr><w:u w:val="single"/></w:rPr>"#,
        "",
    );
    let viewer = layout(docx);
    let lines = body_lines(&viewer);
    let seg = &lines[0].segments[0];
    let marker = &seg.items[0];
    assert_eq!(
        marker.style.underline,
        super::engine::paint::Underline::Single,
        "the level's OWN underline must apply to the marker (§17.9.24 positive half)"
    );
    assert!(
        marker.content_width < marker.width - 0.1,
        "decorated marker extent must clamp to the glyphs: content_width {:.2} !< width {:.2}",
        marker.content_width,
        marker.width
    );
    let text_item = &seg.items[1];
    assert_eq!(
        text_item.style.underline,
        super::engine::paint::Underline::None,
        "the level rPr must not underline the text run"
    );
}

/// T7 (level rPr negative half, a regression guard for the marker decoration strip,
/// which originally shipped untested) — an underlined RUN must not bleed its decoration under the
/// marker: the run rPr "affects only the numbering text itself, not the
/// remainder of runs" cuts BOTH ways (§17.9.24).
#[test]
fn marker_strips_run_decorations() {
    let docx = single_level_docx("bullet", "\u{2022}", "", r#"<w:u w:val="single"/>"#);
    let viewer = layout(docx);
    let lines = body_lines(&viewer);
    let seg = &lines[0].segments[0];
    let marker = &seg.items[0];
    assert_eq!(
        marker.style.underline,
        super::engine::paint::Underline::None,
        "run underline must be stripped from the marker"
    );
    assert!(!marker.style.strikethrough, "run strike must be stripped from the marker");
    let text_item = &seg.items[1];
    assert_eq!(
        text_item.style.underline,
        super::engine::paint::Underline::Single,
        "the text run itself keeps its underline"
    );
}

/// T9 (level rPr) — a DECORATED marker (content_width < width after the §17.9.24
/// clamp) must NOT become a justification gap-carrier: `justify_line` treats
/// `width > content_width` as "has a stretchable trailing gap", and without
/// the sentinel exclusion a jc=both wrapped list paragraph would stretch the
/// marker slot, pushing first-line text past the hanging indent while
/// continuation lines stay put. Word never stretches the marker/suffix gap.
#[test]
fn justified_line_does_not_stretch_decorated_marker() {
    let numbering_inner = r#"
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
      <w:rPr><w:u w:val="single"/></w:rPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#;
    // Long enough to wrap: jc=both justifies every line but the last, so the
    // FIRST line (the one carrying the marker) is a genuine stretch target.
    let body = p(
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr><w:jc w:val="both"/>"#,
        &r("", &"lorem ipsum dolor sit amet consectetur ".repeat(6)),
    );
    let viewer = layout(numbering_docx("", numbering_inner, &body));
    let lines = body_lines(&viewer);
    assert!(lines.len() >= 2, "fixture must wrap so the first line is justified");
    let seg = &lines[0].segments[0];
    let marker = &seg.items[0];
    assert!(
        marker.content_width < marker.width - 0.1,
        "precondition: decorated marker carries the clamp (else this test is vacuous)"
    );
    // Justification really fired: some non-marker item got stretched past its
    // shaped advance (word items bake one trailing space ≲3.1px at 11pt; a
    // stretched gap exceeds it).
    let stretched = seg.items.iter().skip(1).any(|it| it.width > it.content_width + 3.5);
    assert!(stretched, "fixture must produce a justified (stretched) first line");
    // The marker slot itself stays at the unstretched hanging width (360tw =
    // 24px > the "1. " advance at 11pt). With the sentinel exclusion reverted
    // it absorbs a per-gap share and exceeds 24.
    assert!(
        (marker.width - 24.0).abs() < 0.01,
        "marker slot must stay 24px (unstretched), got {:.3}",
        marker.width
    );
}

// ─── built-in Header/Footer style fallback (WORD-BEHAVIOR) ──────────────────
// Real documents reference <w:pStyle w:val="Header"/>/"Footer" on hdr/ftr
// paragraphs WITHOUT defining those styles in styles.xml; Word applies its
// Normal.dotm built-ins (tabs center@4680 + right@9360 twips, spacing after=0
// line=240 auto). `inject_builtin_hdr_ftr_styles` synthesizes them into the
// StyleContext at load, insert-only-when-absent. No ECMA definition exists —
// documented as Word-behavior (compatibilityMode-absent precedent).

/// Minimal docx with a default header + footer part around the given styles
/// and body. Letter page, 1440tw margins (content x ∈ [96, 720] px).
fn hf_docx(styles_inner: &str, header_inner: &str, footer_inner: &str, body: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>{styles_inner}</w:styles>"#
    );
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr {W_NS}>{header_inner}</w:hdr>"#
    );
    let footer = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr {W_NS}>{footer_inner}</w:ftr>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}<w:sectPr>
  <w:headerReference w:type="default" r:id="rId2"/>
  <w:footerReference w:type="default" r:id="rId3"/>
  <w:pgSz w:w="12240" w:h="15840"/>
  <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
</w:sectPr></w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
        ("word/header1.xml", header.into_bytes()),
        ("word/footer1.xml", footer.into_bytes()),
    ])
}

/// docDefaults (Arimo 12pt) + a default "Normal" paragraph style — but NO
/// Header/Footer definition, the fallback's trigger condition.
const HF_STYLES_NO_HEADER: &str = r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="24"/></w:rPr></w:rPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#;

/// T1 — a header paragraph referencing the UNDEFINED "Header" style gets
/// Word's built-in tab stops: center@4680tw (312px) + right@9360tw (624px).
/// RED (injection absent): the stops fall back to the 720tw default-interval
/// grid — C lands left-aligned at 96+48k px, R nowhere near the right margin.
#[test]
fn hf_builtin_fallback_header_tabs() {
    let header = p(r#"<w:pStyle w:val="Header"/>"#, &r("", "L\tC\tR"));
    let viewer = layout(hf_docx(HF_STYLES_NO_HEADER, &header, "<w:p/>", &p("", &r("", "body"))));
    let pages = viewer.pages.borrow();
    let hline = pages[0].header_lines.first().expect("header line");
    let items = line_item_positions(hline);
    let find = |t: &str| items.iter().find(|(txt, _, _)| txt == t)
        .unwrap_or_else(|| panic!("item {t:?} not found in {items:?}"));
    // Center of "C" at margin 96 + twips_to_px(4680)=312 → 408.
    let (_, cx, cw) = find("C");
    assert!(((cx + cw / 2.0) - 408.0).abs() < 0.5,
        "C center {} != 408 (built-in center tab @4680tw)", cx + cw / 2.0);
    // Right edge of "R" at margin 96 + twips_to_px(9360)=624 → 720.
    let (_, rx, rw) = find("R");
    assert!(((rx + rw) - 720.0).abs() < 0.5,
        "R right edge {} != 720 (built-in right tab @9360tw)", rx + rw);
}

/// T2 — the built-in Footer style's spacing after=0 overrides docDefaults'
/// pPrDefault after=120 at the style tier: two footer paragraphs stack with
/// NO inter-paragraph gap (baseline delta == first line height).
/// RED (injection absent): delta = lh + twips_to_px(120) = lh + 8px.
#[test]
fn hf_builtin_fallback_footer_spacing() {
    let styles = format!(
        "{HF_STYLES_NO_HEADER}"
    ).replace(
        "</w:docDefaults>",
        r#"<w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults>"#,
    );
    let footer = format!(
        "{}{}",
        p(r#"<w:pStyle w:val="Footer"/>"#, &r("", "first")),
        p(r#"<w:pStyle w:val="Footer"/>"#, &r("", "second")),
    );
    let viewer = layout(hf_docx(&styles, "<w:p/>", &footer, &p("", &r("", "body"))));
    let pages = viewer.pages.borrow();
    let flines = &pages[0].footer_lines;
    assert!(flines.len() >= 2, "expected 2 footer lines, got {}", flines.len());
    let delta = flines[1].baseline_y - flines[0].baseline_y;
    let lh = flines[0].line_height;
    assert!((delta - lh).abs() < 0.5,
        "footer paragraph gap {delta} != line height {lh} (built-in after=0 must cancel docDefaults after=120)");
}

/// T3 — a styles.xml definition of styleId "Header" MASKS the built-in:
/// its single center tab @3000tw (200px) wins, NOT the built-in 4680.
/// RED-condition proven by temporarily making the injection unconditional
/// (documents the insert-only-when-absent contract).
#[test]
fn hf_builtin_masked_by_doc_style() {
    let styles = format!(
        r#"{HF_STYLES_NO_HEADER}
<w:style w:type="paragraph" w:styleId="Header"><w:name w:val="header"/><w:pPr><w:tabs><w:tab w:val="center" w:pos="3000"/></w:tabs></w:pPr></w:style>"#
    );
    let header = p(r#"<w:pStyle w:val="Header"/>"#, &r("", "L\tC"));
    let viewer = layout(hf_docx(&styles, &header, "<w:p/>", &p("", &r("", "body"))));
    let pages = viewer.pages.borrow();
    let hline = pages[0].header_lines.first().expect("header line");
    let items = line_item_positions(hline);
    let (_, cx, cw) = items.iter().find(|(t, _, _)| t == "C")
        .unwrap_or_else(|| panic!("item C not found in {items:?}"));
    // Center of "C" at 96 + twips_to_px(3000)=200 → 296 (doc style, NOT 408).
    assert!(((cx + cw / 2.0) - 296.0).abs() < 0.5,
        "C center {} != 296 (doc-defined Header style must mask the built-in)", cx + cw / 2.0);
}

/// T4 — the synthesized style enters the §17.3.1.38 position-keyed tab-stop
/// merge at the styles tier: a direct-pPr left@2000tw ACCUMULATES with the
/// built-in center@4680 + right@9360 (all three fire).
/// RED (injection absent): only the 2000 stop resolves; C/D land on the
/// default 720tw grid.
#[test]
fn hf_builtin_merges_with_direct_ppr() {
    let header = p(
        r#"<w:pStyle w:val="Header"/><w:tabs><w:tab w:val="left" w:pos="2000"/></w:tabs>"#,
        &r("", "A\tB\tC\tD"),
    );
    let viewer = layout(hf_docx(HF_STYLES_NO_HEADER, &header, "<w:p/>", &p("", &r("", "body"))));
    let pages = viewer.pages.borrow();
    let hline = pages[0].header_lines.first().expect("header line");
    let items = line_item_positions(hline);
    let find = |t: &str| items.iter().find(|(txt, _, _)| txt == t)
        .unwrap_or_else(|| panic!("item {t:?} not found in {items:?}"));
    // Direct pPr left stop: B starts at 96 + 2000/15 = 229.33.
    let (_, bx, _) = find("B");
    assert!((bx - (96.0 + 2000.0 / 15.0)).abs() < 0.5, "B at {bx} != 229.33 (direct-pPr stop)");
    // Built-in center: C centered at 408.
    let (_, cx, cw) = find("C");
    assert!(((cx + cw / 2.0) - 408.0).abs() < 0.5,
        "C center {} != 408 (built-in stop must merge with direct pPr)", cx + cw / 2.0);
    // Built-in right: D right edge at 720.
    let (_, dx, dw) = find("D");
    assert!(((dx + dw) - 720.0).abs() < 0.5,
        "D right edge {} != 720 (built-in stop must merge with direct pPr)", dx + dw);
}

// ─── East Asian refinement toggles ──────────────────────────────────────────
// autoSpaceDE (§17.3.1.2) / autoSpaceDN (§17.3.1.3): automatic inter-run gap
// between East Asian and Latin text / digits — DEFAULT ON when absent ("assumed
// to be true"). The gap magnitude is WORD-OBSERVED ~1/8 em (ECMA defines only
// the toggle) — see AUTOSPACE_EM_FRACTION in linebreak.rs. kinsoku (§17.3.1.16)
// and wordWrap (§17.3.1.45) toggles gate extra break opportunities when
// explicitly OFF. Native-font caveat: only Arimo loads, so CJK widths are
// deterministic but not "real" — every assertion below is a toggle-twin DELTA,
// never an absolute width.

/// All body lines' items (first segment), for item-level width/char assertions.
fn line_items_of(viewer: &Viewer) -> Vec<Vec<super::Item>> {
    body_lines(viewer).iter()
        .map(|l| l.segments.iter().flat_map(|s| s.items.iter().cloned()).collect())
        .collect()
}

/// Expected autospace pad at the test font size: 1/8 em of 12pt = 2.0px.
const AUTOSPACE_PAD_12PT: f64 = 0.125 * 16.0;

/// T5 — autoSpaceDE defaults ON: "abc中文def" gets a 1/8-em pad folded into
/// the item width on each EA↔Latin joint ("abc" at abc|中, "文" at 文|def);
/// "中" (EA×EA joint) and "def" (last) are untouched. The explicit-off twin
/// (<w:autoSpaceDE w:val="0"/>) proves both the default-on resolution and the
/// explicit-off leg. Text-position currency guard: item count and char tiling are
/// IDENTICAL across twins (the fold never touches text/bytes).
/// RED (fold absent): all widths equal across twins.
#[test]
fn autospace_de_default_on() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let on = layout(tabs_docx(&styles, &p("", &r("", "abc中文def"))));
    let off = layout(tabs_docx(&styles, &p(r#"<w:autoSpaceDE w:val="0"/>"#, &r("", "abc中文def"))));
    let on_items = &line_items_of(&on)[0];
    let off_items = &line_items_of(&off)[0];
    let texts: Vec<&str> = on_items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["abc", "中", "文", "def"], "UAX#14 item premise");
    assert_eq!(on_items.len(), off_items.len(), "fold must not change item count");
    let w = |items: &[super::Item], t: &str| items.iter().find(|i| i.text == t)
        .unwrap_or_else(|| panic!("item {t:?} missing")).width;
    assert!((w(on_items, "abc") - w(off_items, "abc") - AUTOSPACE_PAD_12PT).abs() < 0.01,
        "abc|中 joint: default-on width {} != off width {} + 2.0 pad",
        w(on_items, "abc"), w(off_items, "abc"));
    assert!((w(on_items, "文") - w(off_items, "文") - AUTOSPACE_PAD_12PT).abs() < 0.01,
        "文|def joint: default-on width {} != off width {} + 2.0 pad",
        w(on_items, "文"), w(off_items, "文"));
    assert!((w(on_items, "中") - w(off_items, "中")).abs() < 0.01,
        "中 (EA×EA joint) must be unpadded");
    assert!((w(on_items, "def") - w(off_items, "def")).abs() < 0.01,
        "def (paragraph-final) must be unpadded");
    // Text-position currency: char_start/char_len still tile the logical text.
    for items in [on_items, off_items] {
        let mut cursor = 0u32;
        for it in items.iter() {
            assert_eq!(it.char_start, cursor, "char_start must tile contiguously");
            assert_eq!(it.char_len as usize, it.text.len(), "char_len == text byte len");
            cursor += it.char_len;
        }
        assert_eq!(cursor as usize, "abc中文def".len(), "tiling covers the paragraph");
    }
}

/// T6 — autoSpaceDN pads the EA↔digit joint ("中文123" → pad on 文) and the
/// Latin-only control "abc123" (one UAX#14 item, no EA neighbor) gets NO pad
/// anywhere (vacuity guard). RED (fold absent): no delta on 中文123.
#[test]
fn autospace_dn_digit_pair() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let body_on = format!("{}{}", p("", &r("", "中文123")), p("", &r("", "abc123")));
    let body_off = format!("{}{}", p(r#"<w:autoSpaceDN w:val="0"/>"#, &r("", "中文123")), p("", &r("", "abc123")));
    let on = layout(tabs_docx(&styles, &body_on));
    let off = layout(tabs_docx(&styles, &body_off));
    let on_lines = line_items_of(&on);
    let off_lines = line_items_of(&off);
    let w = |items: &[super::Item], t: &str| items.iter().find(|i| i.text == t)
        .unwrap_or_else(|| panic!("item {t:?} missing")).width;
    assert!((w(&on_lines[0], "文") - w(&off_lines[0], "文") - AUTOSPACE_PAD_12PT).abs() < 0.01,
        "文|1 joint: DN-on width {} != DN-off width {} + 2.0 pad",
        w(&on_lines[0], "文"), w(&off_lines[0], "文"));
    assert!((w(&on_lines[0], "中") - w(&off_lines[0], "中")).abs() < 0.01, "中 unpadded");
    // Control: Latin+digit with no EA neighbor is ONE item, identical width.
    assert_eq!(on_lines[1].len(), 1, "abc123 must be a single UAX#14 item");
    assert!((w(&on_lines[1], "abc123") - w(&off_lines[1], "abc123")).abs() < 0.01,
        "abc123 (no EA neighbor) must get no pad");
}

/// T7 — an explicit space at the joint suppresses autospace ("abc 中文": the
/// regions are not adjoining). RED under a buggy fold that ignores whitespace:
/// a pad appears on the "abc " item and this equality breaks.
#[test]
fn autospace_space_suppression() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let on = layout(tabs_docx(&styles, &p("", &r("", "abc 中文"))));
    let off = layout(tabs_docx(&styles, &p(r#"<w:autoSpaceDE w:val="0"/>"#, &r("", "abc 中文"))));
    let on_items = &line_items_of(&on)[0];
    let off_items = &line_items_of(&off)[0];
    assert_eq!(on_items.len(), off_items.len());
    for (a, b) in on_items.iter().zip(off_items.iter()) {
        assert_eq!(a.text, b.text);
        assert!((a.width - b.width).abs() < 0.01,
            "item {:?}: width {} != {} — whitespace joint must suppress the pad",
            a.text, a.width, b.width);
    }
}

/// T8 — autoSpaceDE w:val="0" on a referenced paragraph STYLE (not direct pPr)
/// also turns the pad off — proves the style-chain leg of the resolution.
/// RED (only direct pPr read): the style doc still pads and equals default.
#[test]
fn autospace_off_via_style() {
    let base = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let styled = format!(
        r#"{base}<w:style w:type="paragraph" w:styleId="NoAuto"><w:name w:val="NoAuto"/><w:pPr><w:autoSpaceDE w:val="0"/></w:pPr></w:style>"#
    );
    let on = layout(tabs_docx(&base, &p("", &r("", "abc中文def"))));
    let via_style = layout(tabs_docx(&styled, &p(r#"<w:pStyle w:val="NoAuto"/>"#, &r("", "abc中文def"))));
    let w = |v: &Viewer, t: &str| line_items_of(v)[0].iter().find(|i| i.text == t)
        .unwrap_or_else(|| panic!("item {t:?} missing")).width;
    assert!((w(&on, "abc") - w(&via_style, "abc") - AUTOSPACE_PAD_12PT).abs() < 0.01,
        "style-level autoSpaceDE=0 must remove the pad (default {} vs styled {})",
        w(&on, "abc"), w(&via_style, "abc"));
}

/// T9 — <w:kinsoku w:val="0"/> (§17.3.1.16) disables the kinsoku line-break
/// protections: the EA×EA-glued "語。" (UAX#14 CL class forbids the break, so
/// the default collect emits it as ONE item — asserted in-test, making the
/// red-condition premise self-verifying) becomes splittable, yielding 4 items
/// with char_start 0/3/6/9 and char_len 3 each.
/// RED (split absent): item counts equal across twins.
#[test]
fn kinsoku_off_split() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let on = layout(tabs_docx(&styles, &p("", &r("", "日本語。"))));
    let off = layout(tabs_docx(&styles, &p(r#"<w:kinsoku w:val="0"/>"#, &r("", "日本語。"))));
    let on_items = &line_items_of(&on)[0];
    let off_items = &line_items_of(&off)[0];
    // Premise: default kinsoku glues 。 to 語 (UAX#14 CL) — one "語。" item.
    assert!(on_items.iter().any(|i| i.text == "語。"),
        "premise: default items must glue 語。, got {:?}",
        on_items.iter().map(|i| &i.text).collect::<Vec<_>>());
    assert!(on_items.len() < off_items.len(),
        "kinsoku=0 must add break opportunities ({} vs {})", on_items.len(), off_items.len());
    let texts: Vec<&str> = off_items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["日", "本", "語", "。"], "kinsoku=0 splits at EA×EA boundaries");
    for (idx, it) in off_items.iter().enumerate() {
        assert_eq!(it.char_start, 3 * idx as u32, "piece {idx} char_start");
        assert_eq!(it.char_len, 3, "piece {idx} char_len");
    }
}

/// T10 — the kinsoku=0 split reaches the packer: in a column too narrow for
/// two characters, the line break lands before 。 and 。 becomes LINE-INITIAL
/// (the §17.3.1.16 example: the toggle-off state permits 。 to start a line).
/// RED (split absent): 。 stays glued to 語 and is never line-initial.
#[test]
fn kinsoku_off_via_layout() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    // ind left 9300tw = 620px of the 624px content → ~4px available: every
    // item overflows, one item per line (width-independent — no absolute-width
    // assumptions on the CJK fallback path).
    let body = p(r#"<w:kinsoku w:val="0"/><w:ind w:left="9300"/>"#, &r("", "日本語。"));
    let viewer = layout(tabs_docx(&styles, &body));
    let lines = line_items_of(&viewer);
    assert!(
        lines.iter().any(|items| items.first().is_some_and(|i| i.text == "。")),
        "。 must start a line under kinsoku=0, lines: {:?}",
        lines.iter().map(|items| items.iter().map(|i| i.text.clone()).collect::<String>()).collect::<Vec<_>>()
    );
}

/// T11 — <w:wordWrap w:val="0"/> (§17.3.1.45): "break words across lines by
/// character" — a single long ASCII word wider than the column wraps mid-word,
/// line 1 carrying a strict prefix. RED (split absent): the unbreakable word
/// stays on ONE overflowing line.
#[test]
fn word_wrap_off_mid_word() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let word = "M".repeat(120);
    let viewer = layout(tabs_docx(&styles, &p(r#"<w:wordWrap w:val="0"/>"#, &r("", &word))));
    let lines = line_items_of(&viewer);
    assert!(lines.len() >= 2, "wordWrap=0 must wrap the long word, got {} line(s)", lines.len());
    let line1: String = lines[0].iter().map(|i| i.text.as_str()).collect();
    assert!(!line1.is_empty() && line1.len() < word.len() && word.starts_with(&line1),
        "line 1 {:?} must be a strict prefix of the word", line1);
}

/// T12 — the wordWrap=0 per-char split must never detach a combining mark from
/// its base or cut inside a joining script (§17.3.1.45 note: breaks must not
/// "change the semantics or appearance of the content" — per-piece re-shaping
/// of Arabic would render isolated letterforms). The cluster/ComplexScript
/// guard suppresses those cuts while ordinary chars still split.
#[test]
fn word_wrap_off_preserves_clusters_and_joining_scripts() {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>");
    let arabic = "\u{0633}\u{0644}\u{0627}\u{0645}"; // سلام
    let viewer = layout(tabs_docx(&styles, &p(
        r#"<w:wordWrap w:val="0"/>"#,
        &r("", &format!("xe\u{301}y {arabic}")),
    )));
    let texts: Vec<String> = line_items_of(&viewer).into_iter().flatten()
        .map(|i| i.text).collect();
    // Ordinary chars still split (the guard must not disable wordWrap=0).
    assert!(texts.iter().any(|t| t == "x"), "per-char split missing: {texts:?}");
    // The combining acute must ride its base as one piece.
    assert!(texts.iter().any(|t| t == "e\u{301}"), "cluster split apart: {texts:?}");
    assert!(texts.iter().all(|t| t.chars().next() != Some('\u{301}')),
        "a piece starts with a combining mark: {texts:?}");
    // The Arabic word must survive as ONE piece (no isolated letterforms).
    assert!(texts.iter().any(|t| t.contains(arabic)),
        "Arabic word was split: {texts:?}");
}

// ─── §17.6 per-section page geometry (mixed page sizes) ──────────────────────
// A doc with sections of DIFFERENT page sizes (portrait then landscape) must
// render each section at ITS OWN geometry, not one global size. Synthetic,
// measured against Word on calibration doc C4. Verifies:
//   (a) each page carries the section it belongs to (`section_idx`);
//   (b) `page_geometry(section_idx)` returns portrait dims for section 0 and
//       landscape dims (width > height) for section 1;
//   (c) the portrait page is taller than wide; the landscape page wider than
//       tall — the bug (every page one global size) is impossible to pass.

/// Two next-page sections: section 0 portrait (12240×15840 tw), section 1
/// landscape (15840×12240 tw, `w:orient="landscape"`).
fn two_section_mixed_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault></w:docDefaults>
</w:styles>"#
    );

    // Section 0 (portrait): a content paragraph, then a paragraph whose pPr
    // carries the SECTION-ENDING sectPr (portrait geometry).
    let mut body = String::new();
    body.push_str(&p("", &r("", "Portrait section one.")));
    body.push_str(&p(
        r#"<w:sectPr>
          <w:pgSz w:w="12240" w:h="15840"/>
          <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
          <w:type w:val="nextPage"/>
        </w:sectPr>"#,
        "",
    ));
    // Section 1 (landscape): a content paragraph, then the BODY-level sectPr
    // (landscape geometry — orient=landscape, swapped page dimensions).
    body.push_str(&p("", &r("", "Landscape section two.")));
    body.push_str(
        r#"<w:sectPr>
          <w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/>
          <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
          <w:type w:val="nextPage"/>
        </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

#[test]
fn mixed_sections_render_at_their_own_geometry() {
    let viewer = layout(two_section_mixed_docx());
    let pages = viewer.pages.borrow();
    assert!(pages.len() >= 2, "expected ≥2 pages (portrait + landscape), got {}", pages.len());

    // (a) the first page belongs to section 0, the last to section 1.
    let first = &pages[0];
    let last = pages.last().unwrap();
    assert_eq!(first.section_idx, 0, "page 0 must be stamped section 0");
    assert_eq!(last.section_idx, 1, "the landscape page must be stamped section 1");

    // (b) per-section geometry: section 0 portrait, section 1 landscape.
    let geo0 = viewer.page_geometry(first.section_idx);
    let geo1 = viewer.page_geometry(last.section_idx);
    assert!(geo0.width_px < geo0.height_px,
        "section 0 must be portrait (w {} < h {})", geo0.width_px, geo0.height_px);
    assert!(geo1.width_px > geo1.height_px,
        "section 1 must be landscape (w {} > h {})", geo1.width_px, geo1.height_px);
    // (c) the two sections resolve to DIFFERENT sizes (the bug rendered both same).
    assert!((geo0.width_px - geo1.width_px).abs() > 1.0,
        "landscape width {} must differ from portrait width {}", geo1.width_px, geo0.width_px);
    // The landscape page is wider than the portrait page and shorter.
    assert!(geo1.width_px > geo0.width_px, "landscape wider than portrait");
    assert!(geo1.height_px < geo0.height_px, "landscape shorter than portrait");
}

/// Guard the public `pageSize(idx)` path: the wasm-bindgen `page_size_js` is a
/// thin wrapper over `page_geometry_at`, which resolves a *page* index through
/// its stamped `section_idx` to the section geometry. Asserting at two page
/// indices that they report DIFFERENT sizes covers the index→section→geometry
/// composition the API reports to JS — the one path the section-level tests did
/// not exercise (page_size_js returns an opaque JsValue, not native-callable).
#[test]
fn page_geometry_at_index_differs_across_sections() {
    let viewer = layout(two_section_mixed_docx());
    let n = viewer.pages.borrow().len();
    assert!(n >= 2, "expected ≥2 pages, got {n}");

    let geo0 = viewer.page_geometry_at(0);
    let (w0, h0) = (geo0.width_px, geo0.height_px);
    let geo_last = viewer.page_geometry_at(n - 1);
    let (wl, hl) = (geo_last.width_px, geo_last.height_px);

    assert!(w0 < h0, "page 0 portrait via pageSize path (w {w0} < h {h0})");
    assert!(wl > hl, "last page landscape via pageSize path (w {wl} > h {hl})");
    assert!(
        (w0 - wl).abs() > 1.0,
        "pageSize(0) width {w0} must differ from pageSize(last) width {wl}"
    );

    // An out-of-range page index must fall back to section-0 geometry, not panic.
    let geo_oob = viewer.page_geometry_at(n + 100);
    assert_eq!(
        geo_oob.width_px, w0,
        "out-of-range page idx falls back to section-0 width"
    );
}

/// Guard: a SINGLE-section doc stamps every page section 0 and every page
/// resolves to the doc-level `page_size` — the per-section machinery is inert,
/// so the overwhelming common case stays byte-identical (see oracle hashes).
#[test]
fn single_section_geometry_is_inert() {
    let viewer = layout(oracle_flow_docx());
    let pages = viewer.pages.borrow();
    assert!(pages.len() >= 2, "oracle-flow should paginate to multiple pages");
    for (i, page) in pages.iter().enumerate() {
        assert_eq!(page.section_idx, 0, "single-section page {i} must stamp section 0");
        let geo = viewer.page_geometry(page.section_idx);
        assert_eq!(geo.width_px, viewer.page_size.width_px,
            "page {i} width must equal the doc-level page_size (fallback inert)");
        assert_eq!(geo.height_px, viewer.page_size.height_px,
            "page {i} height must equal the doc-level page_size (fallback inert)");
    }
}

// ─── §17.4.66 cell tcBorders nil suppresses the inherited style border ────────
// A cell's explicit `<w:tcBorders>` edge set to nil/none WINS over the table /
// table-style border (conflict rule 6: "the cell border always wins"). The
// table below references a table style ("Grid") whose tblBorders are full single
// (exercises extract_table_border_edges's style-fallback), and every cell sets
// ALL edges to nil via BOTH alias spellings (top/start/bottom/end on one cell,
// top/left/bottom/right on the other, across two rows so the interior insideH/
// insideV edges are covered too). Correct render = ZERO borders. Borders are NOT
// part of geometry_dump, so this cannot ride a hash pin — the test reads
// border_* directly.

const GRID_TABLE_STYLE: &str = r#"<w:style w:type="table" w:styleId="Grid"><w:name w:val="Table Grid"/><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:color="000000"/><w:left w:val="single" w:sz="4" w:color="000000"/><w:bottom w:val="single" w:sz="4" w:color="000000"/><w:right w:val="single" w:sz="4" w:color="000000"/><w:insideH w:val="single" w:sz="4" w:color="000000"/><w:insideV w:val="single" w:sz="4" w:color="000000"/></w:tblBorders></w:tblPr></w:style>"#;

/// Table referencing style "Grid" (full single borders); every cell suppresses
/// all edges with nil, alternating the left/right vs start/end alias spellings.
fn cell_nil_over_grid_style_docx() -> Vec<u8> {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>{GRID_TABLE_STYLE}");
    // Alias variant A: top/start/bottom/end + insideH/insideV all nil.
    let cell_a = r#"<w:tc><w:tcPr><w:tcBorders><w:top w:val="nil"/><w:start w:val="nil"/><w:bottom w:val="nil"/><w:end w:val="nil"/><w:insideH w:val="nil"/><w:insideV w:val="nil"/></w:tcBorders></w:tcPr><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc>"#;
    // Alias variant B: top/left/bottom/right + insideH/insideV all nil.
    let cell_b = r#"<w:tc><w:tcPr><w:tcBorders><w:top w:val="nil"/><w:left w:val="nil"/><w:bottom w:val="nil"/><w:right w:val="nil"/><w:insideH w:val="nil"/><w:insideV w:val="nil"/></w:tcBorders></w:tcPr><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc>"#;
    // Row 1: (A|B). Row 2: (B|A) — so the interior insideV edge of cell[1] is
    // suppressed via BOTH the start (row 2 cell A) and left (row 1 cell B) spellings.
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/><w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr>{cell_a}{cell_b}</w:tr><w:tr>{cell_b}{cell_a}</w:tr></w:tbl>"#
    );
    tabs_docx(&styles, &body)
}

/// CONTROL — same "Grid" style, cells with NO tcBorders: the style borders
/// still DO draw (proves the suppression above is scoped to the explicit nil).
fn cell_grid_style_no_override_docx() -> Vec<u8> {
    let styles = format!("<w:docDefaults>{TABS_DOC_DEFAULTS_FONT}</w:docDefaults>{GRID_TABLE_STYLE}");
    let cell = |t: &str| format!(r#"<w:tc><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:tc>"#);
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/><w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl>"#,
        cell("a"), cell("b"), cell("c"), cell("d")
    );
    tabs_docx(&styles, &body)
}

#[test]
fn cell_nil_borders_suppress_style_grid() {
    let v = layout(cell_nil_over_grid_style_docx());
    let pages = v.pages.borrow();
    let mut cells = 0;
    for page in pages.iter() {
        for el in &page.elements {
            if let PageElement::TableRow(row) = el {
                for c in &row.cells {
                    cells += 1;
                    assert!(
                        c.border_top.is_none() && c.border_bottom.is_none()
                            && c.border_left.is_none() && c.border_right.is_none(),
                        "explicit tcBorders nil must suppress the inherited style border",
                    );
                }
            }
        }
    }
    assert!(cells >= 4, "fixture must produce the 2x2 grid (got {cells} cells)");
    drop(pages);

    // Control: same style, cells WITHOUT tcBorders → the style borders draw.
    let vc = layout(cell_grid_style_no_override_docx());
    let some = vc
        .pages
        .borrow()
        .iter()
        .flat_map(|p| p.elements.iter())
        .filter_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .flat_map(|r| r.cells.iter())
        .any(|c| c.border_top.is_some());
    assert!(some, "un-suppressed style Table Grid must still draw borders");
}


// ─── image-line pagination integration red-green ─────────────────────────────
// A landscape section whose content band is 624px tall. A keepNext Heading1
// ("Appendix E") is immediately followed by a paragraph carrying a wp:inline
// drawing (the figure) plus a 72pt text run — so the image line's
// content_height folds the image ascent AND a fat (~17px) font descent. With
// the pre-fix line_height, that folded descent inflates the image line by
// ~20px, tipping heading+figure onto two pages; the fix measures the drawing
// extent and keeps them together on ONE page. The 72pt descent gives a wide
// straddle window so the test does not hinge on a knife-edge metric.
fn cmp_landscape_figure_docx(cy_emu: i64) -> Vec<u8> {
    const CX_EMU: i64 = 4_572_000; // 5in wide figure

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr>
      <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
      <w:sz w:val="22"/><w:szCs w:val="22"/>
    </w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:keepNext/><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="32"/></w:rPr>
  </w:style>
</w:styles>"#
    );

    // Inline figure: wp:inline (in-flow), extent CX×CY, wired to rId10; followed
    // by a 72pt run so the line's descent below the image baseline is large.
    let figure = format!(
        r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0">
  <wp:extent cx="{CX_EMU}" cy="{cy_emu}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:docPr id="1" name="Fig"/>
  <wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr>
  <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
    <pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="Fig"/><pic:cNvPicPr/></pic:nvPicPr>
    <pic:blipFill><a:blip r:embed="rId10"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>
    <pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{CX_EMU}" cy="{cy_emu}"/></a:xfrm>
    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>
  </a:graphicData></a:graphic>
</wp:inline></w:drawing></w:r><w:r><w:rPr><w:sz w:val="144"/></w:rPr><w:t xml:space="preserve">.</w:t></w:r>"#
    );

    let mut body = String::new();
    body.push_str(&p(r#"<w:pStyle w:val="Heading1"/>"#, &r("", "Appendix E")));
    body.push_str(&format!("<w:p>{figure}</w:p>"));
    // Landscape section geometry: 15840×12240 tw, margins 1440 → 624px band.
    body.push_str(
        r#"<w:sectPr>
      <w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
    </w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/oracle.png"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types.into_bytes()),
        ("_rels/.rels", root_rels.into_bytes()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.into_bytes()),
        ("word/styles.xml", styles.into_bytes()),
        ("word/media/oracle.png", make_png(64, 64)),
    ])
}

/// Integration red-green for image-line auto-multiplier inflation.
/// This mirrors calibration doc C4's Appendix-E boundary with SYNTHESIZED bytes: a
/// keepNext heading immediately followed by a near-full-band inline figure whose
/// 72pt companion run folds a ~20px descent into the line's content_height. The
/// figure (CY 5_380_000 EMU ≈ 564.8px) sits ~9.6px clear of the 624px landscape
/// band once the descent is NOT added; with the pre-fix `+ descent` inflation
/// (~20px) it overflows and the figure divorces its heading onto page 2. Because
/// the descent window is ~20px wide (72pt run), the pass/fail margin is ~10px on
/// each side — robust to small Arimo metric drift, unlike C4's 4px knife-edge.
/// The deterministic red-green lives in `paragraph.rs::line_height_tests`; this
/// proves the two decision sites (keepNext reservation + fastpath overflow) read
/// the corrected height end-to-end.
#[test]
fn cmp_landscape_figure_shares_one_page() {
    let v = layout(cmp_landscape_figure_docx(5_380_000));
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 1, "heading + figure must share ONE page (got {})", pages.len());
    // Both a heading line and the (much taller) image line live on page 0.
    let heights: Vec<f64> = pages[0].elements.iter()
        .filter_map(|el| if let PageElement::Line(l) = el { Some(l.line_height) } else { None })
        .collect();
    assert!(heights.iter().any(|&h| h < 40.0), "heading line missing on page 0: {heights:?}");
    assert!(heights.iter().any(|&h| h > 500.0), "figure line missing on page 0: {heights:?}");
}

// §17.3.1.15 keepNext binds a paragraph to the START of the FOLLOWING block —
// including the first row of a following TABLE. This SYNTHESIZED fixture models
// calibration doc C4's Appendix-D construct (a keepNext heading immediately
// followed by a table) WITHOUT depending on the document itself (not distributed): a
// Heading1 style carrying <w:keepNext/> ("Appendix D") is seated near the bottom
// of a 624px landscape band by filler, immediately followed by a single-column
// table whose FIRST row is deliberately tall (a 40pt run) so the straddle window
// (heading fits alone, heading+row0 does not) is wide (~110px) — robust to Arimo
// metric drift. Pre-fix the Table arm reserved 0px, so the heading placed on the
// earlier page and its table's first row orphaned to the next page; the fix
// reserves rows[0].height_px so the heading rides to the SAME page as its row.
fn keepnext_heading_rides_with_table_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults><w:rPrDefault><w:rPr>
    <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/>
    <w:sz w:val="22"/><w:szCs w:val="22"/>
  </w:rPr></w:rPrDefault>
  <w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:keepNext/><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="48"/></w:rPr>
  </w:style>
</w:styles>"#
    );

    let mut body = String::new();
    // Filler seats the heading near the band bottom so the following table's tall
    // first row would NOT fit the remainder (heading fits alone; heading+row0
    // does not). Count (22) tuned for the 624px landscape band + Arimo metrics.
    for i in 0..22 {
        body.push_str(&p("", &r("", &filler(i, 1))));
    }
    // keepNext heading immediately followed by the table (no intervening block).
    body.push_str(&p(r#"<w:pStyle w:val="Heading1"/>"#, &r("", "Appendix D")));
    body.push_str(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/><w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders></w:tblPr><w:tblGrid><w:gridCol w:w="9360"/></w:tblGrid>"#,
    );
    // Row 0: single tall cell (40pt run). Text is deliberately SHORT ("D1") so it
    // is unambiguously ONE line at 40pt across the 6.5in column — that keeps it on
    // the non-splittable whole-row path pre-fix (a two-line row would be split-
    // eligible and could vacuously pass the assertion).
    body.push_str(r#"<w:tr><w:tc><w:tcPr><w:tcW w:w="9360" w:type="dxa"/></w:tcPr>"#);
    body.push_str(&p("", &r(r#"<w:sz w:val="80"/>"#, "D1")));
    body.push_str("</w:tc></w:tr>");
    // A couple of normal rows so the table is more than one line total.
    for row in 1..4 {
        body.push_str(&format!(
            r#"<w:tr><w:tc><w:tcPr><w:tcW w:w="9360" w:type="dxa"/></w:tcPr>{}</w:tc></w:tr>"#,
            p("", &r("", &format!("data row {row}")))
        ));
    }
    body.push_str("</w:tbl>");
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types.into_bytes()),
        ("_rels/.rels", root_rels.into_bytes()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.into_bytes()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn keepnext_heading_rides_with_following_table() {
    let v = layout(keepnext_heading_rides_with_table_docx());
    let pages = v.pages.borrow();
    // Heading is the tallest TOP-LEVEL Line (24pt Heading1 vs 11pt filler); the
    // table's tall 40pt line lives INSIDE a PageElement::TableRow, never a top-
    // level Line, so it can't be confused with the heading.
    let max_lh = |pg: &super::wml::page::PageLayout| {
        pg.elements
            .iter()
            .filter_map(|el| if let PageElement::Line(l) = el { Some(l.line_height) } else { None })
            .fold(0.0_f64, f64::max)
    };
    let heading_page = (0..pages.len())
        .max_by(|&a, &b| max_lh(&pages[a]).partial_cmp(&max_lh(&pages[b])).unwrap())
        .expect("some page has a Line");
    let table_page = pages
        .iter()
        .position(|pg| pg.elements.iter().any(|el| matches!(el, PageElement::TableRow(_))))
        .expect("table row present");
    // GREEN (post-fix): the keepNext heading rides to the SAME page as its
    // table's first row. RED (pre-fix): heading orphans on the earlier page,
    // table's first row flows to the next page -> heading_page < table_page.
    assert_eq!(
        heading_page, table_page,
        "keepNext heading (p{heading_page}) must ride with its following table's first row (p{table_page}); \
         pre-fix it orphans one page earlier because the Table arm reserved 0px"
    );
    // Sanity: construction actually straddled a boundary (heading not on page 0),
    // so the assertion above is load-bearing rather than vacuous.
    assert!(
        heading_page >= 1,
        "fixture must seat the heading past page 0 (increase filler count); got heading on p0"
    );
    // And page 0 (the page the heading LEFT) ends with filler, proving the heading moved.
    let orphaned_heading_on_prev = pages[heading_page - 1].elements.iter().any(|el| {
        matches!(el, PageElement::Line(l) if (l.line_height - max_lh(&pages[heading_page])).abs() < 0.5)
    });
    assert!(
        !orphaned_heading_on_prev,
        "the heading line must NOT remain on the previous page (it orphaned pre-fix)"
    );
}

// ─── OMML math: core constructs ──────────────────────────────────────────────
// Synthesized in-tree fixtures (build_docx). Each declares the math namespace on
// the document root and embeds m:oMath / m:oMathPara with the target construct.
// The RED state before implementation is intrinsic: math lived only in
// extra_children (invisible to the run walk), so ZERO math Items existed — every
// `count >= 1` / seating / geometry assertion below failed.

const M_NS: &str =
    r#"xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math""#;

/// Minimal single-section docx (Arimo body, styles-only) whose body is `body`.
/// The document root carries the WML, relationship AND math namespaces.
fn math_docx(body: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS} {M_NS}><w:body>{body}<w:sectPr>
  <w:pgSz w:w="12240" w:h="15840"/>
  <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
</w:sectPr></w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#
        .to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

/// One laid-out math glyph node (text + placement + point size + italic flag).
struct GlyphSnap {
    /// The LOGICAL character (math-alphabet code points reverse-mapped
    /// back to ASCII), so the per-construct sanity lookups (`dy("a")`, …) keep
    /// resolving a variable regardless of the styled plane it renders in.
    text: String,
    /// The ACTUAL painted text — the math-alphanumeric code point the run
    /// shapes+paints (e.g. U+1D465 for a math-italic 'x', U+211D for ℝ). Coverage
    /// tests assert on this.
    raw: String,
    dx: f64,
    dy: f64,
    font_pt: f64,
    italic: bool,
}

/// Reverse the math-alphabet map: a Mathematical Alphanumeric Symbols
/// code point (or a letterlike-symbol hole) back to its base ASCII letter/digit.
/// Built by inverting [`math_alpha_pure`] over every plane it emits, so it can
/// never drift from the forward map.
fn demath_char(c: char) -> char {
    use crate::wml::math::{math_alpha_pure, MathPlane::*};
    if (c as u32) < 0x80 {
        return c; // fast path: plain ASCII is never a mapped code point
    }
    for base in ('A'..='Z').chain('a'..='z').chain('0'..='9') {
        for plane in [
            Italic, Bold, BoldItalic, Script, BoldScript, Fraktur, BoldFraktur,
            DoubleStruck, SansSerif, SansBold, SansItalic, SansBoldItalic, Monospace,
        ] {
            if math_alpha_pure(base, plane) == c {
                return base;
            }
        }
    }
    c
}

fn demath_str(s: &str) -> String {
    s.chars().map(demath_char).collect()
}

/// One laid-out fraction/vinculum Rule node.
struct RuleSnap {
    x: f64,
    y: f64,
    w: f64,
}

/// One laid-out border-box VRule (vertical edge) node.
struct VRuleSnap {
    x: f64,
}

/// A math atom snapshot lifted from a laid-out page (in-crate access to the
/// pub(crate) MathBox/MathNode).
struct MathSnap {
    width: f64,
    ascent: f64,
    descent: f64,
    glyphs: Vec<GlyphSnap>,
    rules: Vec<RuleSnap>,
    vrules: Vec<VRuleSnap>,
}

impl MathSnap {
    /// dy of the first glyph whose text equals `t`.
    fn dy(&self, t: &str) -> Option<f64> {
        self.glyphs.iter().find(|g| g.text == t).map(|g| g.dy)
    }
    /// dx of the first glyph whose text equals `t`.
    fn dx(&self, t: &str) -> Option<f64> {
        self.glyphs.iter().find(|g| g.text == t).map(|g| g.dx)
    }
    /// point size of the first glyph whose text equals `t`.
    fn font_pt(&self, t: &str) -> Option<f64> {
        self.glyphs.iter().find(|g| g.text == t).map(|g| g.font_pt)
    }
    /// italic flag of the first glyph whose text equals `t`. (The math face routes
    /// slant through the code point, so most callers now assert `raw` instead;
    /// kept for the no-math-face fallback assertion.)
    #[allow(dead_code)]
    fn italic(&self, t: &str) -> Option<bool> {
        self.glyphs.iter().find(|g| g.text == t).map(|g| g.italic)
    }
}

/// One laid-out inline item's essentials: its text (empty for a math atom),
/// whether it is a math atom, its width, and the math snapshot if any.
struct ItemSnap {
    text: String,
    is_math: bool,
    math: Option<MathSnap>,
    /// The line's total height (so callers can compare line growth).
    line_height: f64,
    line_text: String,
    /// The item's segment `x_start` and the line's content edges (for centering).
    seg_x_start: f64,
    content_left: f64,
    content_right: f64,
}

/// Flatten page-0 lines into an in-order item stream with math details.
fn item_snaps(viewer: &Viewer) -> Vec<ItemSnap> {
    use crate::wml::math::MathNode;
    let pages = viewer.pages.borrow();
    let mut out = Vec::new();
    for page in pages.iter() {
        for el in &page.elements {
            if let PageElement::Line(l) = el {
                let ltext = line_text(l);
                for seg in &l.segments {
                    for it in &seg.items {
                        let math = it.math.as_ref().map(|m| {
                            let mut glyphs = Vec::new();
                            let mut rules = Vec::new();
                            let mut vrules = Vec::new();
                            for n in &m.nodes {
                                match n {
                                    MathNode::Glyph { dx, dy, text, style, .. } => {
                                        glyphs.push(GlyphSnap {
                                            text: demath_str(text),
                                            raw: text.clone(),
                                            dx: *dx,
                                            dy: *dy,
                                            font_pt: style.font_pt,
                                            italic: style.italic,
                                        });
                                    }
                                    MathNode::Rule { x, y, w, .. } => {
                                        rules.push(RuleSnap { x: *x, y: *y, w: *w });
                                    }
                                    MathNode::VRule { x, .. } => {
                                        vrules.push(VRuleSnap { x: *x });
                                    }
                                    // A MATH size-variant glyph painted by outline
                                    // (math face). Surface it as a glyph so the
                                    // stretchy-construct sanity lookups (a grown
                                    // '(' / '√' / '∑' by dx / font_pt) still work.
                                    MathNode::GlyphOutline { dx, dy, ch, pt_equiv, .. } => {
                                        glyphs.push(GlyphSnap {
                                            text: demath_str(ch),
                                            raw: ch.clone(),
                                            dx: *dx,
                                            dy: *dy,
                                            font_pt: *pt_equiv,
                                            italic: false,
                                        });
                                    }
                                }
                            }
                            MathSnap {
                                width: m.width,
                                ascent: m.ascent,
                                descent: m.descent,
                                glyphs,
                                rules,
                                vrules,
                            }
                        });
                        out.push(ItemSnap {
                            is_math: it.math.is_some(),
                            text: it.text.clone(),
                            math,
                            line_height: l.line_height,
                            line_text: ltext.clone(),
                            seg_x_start: seg.x_start,
                            content_left: l.content_left,
                            content_right: l.content_right,
                        });
                    }
                }
            }
        }
    }
    out
}

#[test]
fn math_fraction_stacks_and_seats_between_runs() {
    // "x=" | [a/b fraction] | "+1", in a paragraph WITH a pPr (so the parser's
    // child_idx is offset by +1 vs the naive content ordinal — the seating bug
    // this guards against). A separate plain paragraph gives a line-height
    // reference.
    let body = format!(
        "{plain}{frac}",
        plain = r#"<w:p><w:r><w:t xml:space="preserve">reference</w:t></w:r></w:p>"#,
        frac = concat!(
            r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr>"#,
            r#"<w:r><w:t xml:space="preserve">x=</w:t></w:r>"#,
            r#"<m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
            r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:oMath>"#,
            r#"<w:r><w:t xml:space="preserve">+1</w:t></w:r></w:p>"#,
        ),
    );
    let viewer = layout(math_docx(&body));
    let items = item_snaps(&viewer);

    // 1. Exactly one math atom exists (RED: zero before impl).
    let math_count = items.iter().filter(|i| i.is_math).count();
    assert_eq!(math_count, 1, "expected exactly one math atom, got {math_count}");

    // 2. Horizontal seating: the atom sits strictly between the 'x=' and '+1'
    //    run items (catches the pPr child_idx off-by-one).
    let idx_xeq = items.iter().position(|i| i.text == "x=").expect("'x=' run item");
    let idx_math = items.iter().position(|i| i.is_math).expect("math item");
    let idx_plus = items.iter().position(|i| i.text == "+1").expect("'+1' run item");
    assert!(
        idx_xeq < idx_math && idx_math < idx_plus,
        "math atom mis-seated: x=@{idx_xeq}, math@{idx_math}, +1@{idx_plus} (expected x= < math < +1)"
    );

    // 3. The atom has positive width and stacked geometry.
    let m = items[idx_math].math.as_ref().unwrap();
    assert!(m.width > 0.0, "math width must be > 0, got {}", m.width);
    assert!(
        m.ascent > 0.0 && m.descent > 0.0,
        "fraction must reserve ascent+descent (got a{:.2} d{:.2})",
        m.ascent, m.descent
    );

    // 4. Numerator 'a' sits ABOVE the denominator 'b' (dy less = higher), with a
    //    Rule between them.
    let a_dy = m.dy("a").expect("numerator glyph 'a'");
    let b_dy = m.dy("b").expect("denominator glyph 'b'");
    assert!(a_dy < b_dy, "numerator 'a' (dy {a_dy:.2}) must be above denominator 'b' (dy {b_dy:.2})");
    assert!(!m.rules.is_empty(), "fraction must have a Rule (bar) node");
    let rule_y = m.rules[0].y;
    assert!(
        a_dy < rule_y && rule_y < b_dy,
        "bar (y {rule_y:.2}) must sit between numerator (dy {a_dy:.2}) and denominator (dy {b_dy:.2})"
    );

    // 5. The fraction line is TALLER than the plain reference line.
    let frac_lh = items.iter().find(|i| i.is_math).unwrap().line_height;
    let ref_lh = items.iter().find(|i| i.line_text.contains("reference")).unwrap().line_height;
    assert!(
        frac_lh > ref_lh + 0.5,
        "fraction line height ({frac_lh:.2}) must exceed the plain line ({ref_lh:.2})"
    );
}

/// Same as `math_docx`, but the root also declares the DrawingML / anchor
/// namespaces so the body can carry a `wp:anchor` alongside `m:oMath`. Kept
/// separate because every other math fixture is float-free and pays nothing
/// for these declarations.
fn math_float_docx(body: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS} {M_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}<w:sectPr>
  <w:pgSz w:w="12240" w:h="15840"/>
  <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
</w:sectPr></w:body></w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

/// A 2in-square anchored text box at the column left, wrapping text to its
/// right — the cheapest float there is (no image relationship needed). Shared by
/// the two float fixtures below so the anchor XML is spelled once.
fn wrap_square_textbox_anchor(box_emu: i64) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{box_emu}" cy="{box_emu}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp>
      <wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{box_emu}" cy="{box_emu}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/>
    </wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    )
}

/// 2in in EMU — the float's extent in both float fixtures.
const TWO_INCH_EMU: i64 = 1_828_800;

/// Float packer, rule 2 — a tab on a line that wraps around a float must resolve against
/// the stop chain, in the float band.
///
/// The float-aware packer took no `ResolvedTabStops` at all and never called
/// `next_stop`. It re-packed items whose tab advances had already been resolved
/// by `pack_lines`, against the FLOAT-BLIND geometry: a line starting at the
/// column edge rather than 2in into it. Those stale advances then rode straight
/// through, so the post-tab word landed one float-width past its stop. No
/// fixture in the suite paired a `w:tab` with a `wp:anchor`, so nothing saw it.
#[test]
fn tab_inside_a_float_band_resolves_against_the_stop() {
    // Content box 96..720. The 2in float takes 96..288, so the text band is
    // 288..720. A left stop at 5760tw = 384px from the paragraph's leading edge
    // therefore lands the post-tab word at 96 + 384 = 480 — INSIDE the band, so
    // the stop is genuinely reachable and the clamp below is not what is pinned.
    let body = format!(
        r#"<w:p><w:pPr><w:spacing w:after="0"/><w:tabs><w:tab w:val="left" w:pos="5760"/></w:tabs></w:pPr>{anchor}<w:r><w:t xml:space="preserve">AB	CD</w:t></w:r></w:p>"#,
        anchor = wrap_square_textbox_anchor(TWO_INCH_EMU),
    ).replace(r"	", "	");

    let viewer = layout(math_float_docx(&body));
    let lines = body_lines(&viewer);
    let items = line_item_positions(&lines[0]);

    // Fixture guard: this line must have come from the FLOAT packer — it starts
    // in the band, not at the column edge.
    let x0 = lines[0].segments.first().map(|s| s.x_start).expect("a segment");
    assert!(
        x0 > 280.0,
        "the line did not wrap around the float (starts at x{x0:.2}) — the fixture          no longer exercises pack_lines_around_floats"
    );
    let (_, cx, _) = items.iter().find(|(t, _, _)| t == "CD")
        .unwrap_or_else(|| panic!("item CD not found in {items:?}"));
    assert!(
        (cx - 480.0).abs() < 0.5,
        "CD at {cx} != 480 — the tab in the float band kept the advance          `pack_lines` resolved for the float-BLIND line (§17.3.1.37)"
    );
}

/// Float packer, rule 3 — a base-RTL paragraph that wraps around a float must be PACKED
/// in logical order and reordered (UAX#9 L2) once, at placement.
///
/// The float-aware packer took no base direction and never reordered. Worse, the
/// items it was handed came from flattening `ParagraphCache::lines`, which
/// `pack_lines` has ALREADY permuted into visual order — so the float band
/// re-broke a visual sequence, and the words landed on lines in reverse. The
/// paragraph's last words appeared on its FIRST line. Nothing in the suite
/// paired `w:bidi` with a `wp:anchor` (the census in the attributes-oracle
/// header records RTL items 0 across 269 documents), so nothing saw it.
///
/// The fixture pins the property, not pixel positions: every line must hold a
/// CONTIGUOUS run of the logical word sequence, and the runs must advance down
/// the page — which is exactly what packing-in-logical-order means.
#[test]
fn rtl_paragraph_around_a_float_packs_in_logical_order() {
    // 18 distinct Hebrew words, in logical order. Four characters each so the
    // 2in float leaves a band too narrow to hold them all on one line — a
    // single-line paragraph is trivially "in order" and would prove nothing.
    const LETTERS: [&str; 18] = [
        "אאאא", "בבבב", "גגגג", "דדדד", "הההה", "וווו",
        "זזזז", "חחחח", "טטטט", "יייי", "כככך", "לללל",
        "מממם", "נננן", "סססס", "עעעע", "פפפף", "צצצץ",
    ];
    let text = LETTERS.join(" ");
    let body = format!(
        r#"<w:p><w:pPr><w:bidi/><w:spacing w:after="0"/></w:pPr>{anchor}<w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#,
        anchor = wrap_square_textbox_anchor(TWO_INCH_EMU),
    );
    let viewer = layout(math_float_docx(&body));
    let lines = body_lines(&viewer);

    // Logical index of each letter, by first appearance in the document text.
    let logical = |t: &str| LETTERS.iter().position(|l| *l == t.trim());

    // Fixture guard 1: the float must actually re-break the paragraph, otherwise
    // a single line is trivially "in order" and the test proves nothing.
    let word_lines: Vec<Vec<usize>> = lines.iter()
        .map(|l| line_item_positions(l).iter().filter_map(|(t, _, _)| logical(t)).collect::<Vec<_>>())
        .filter(|v: &Vec<usize>| !v.is_empty())
        .collect();
    assert!(
        word_lines.len() >= 2,
        "the float band must break this paragraph into ≥2 lines; got {word_lines:?}"
    );
    // Fixture guard 2: the text really did reorder — a visual line of base-RTL
    // items reads right-to-left, so indices DESCEND within a line.
    assert!(
        word_lines.iter().any(|v| v.len() >= 2 && v[0] > v[1]),
        "no line came back in visual (descending) order — the L2 reorder never \
         fired and this fixture is not testing bidi at all: {word_lines:?}"
    );

    // THE property: line N holds a contiguous logical run, and line N+1 holds the
    // run that follows it. Packing a VISUAL sequence puts the paragraph's LAST
    // words on its FIRST line, which fails here immediately.
    let mut next = 0usize;
    for (n, v) in word_lines.iter().enumerate() {
        let mut sorted = v.clone();
        sorted.sort_unstable();
        let want: Vec<usize> = (next..next + v.len()).collect();
        assert_eq!(
            sorted, want,
            "line {n} holds logical words {sorted:?}, expected the contiguous run \
             {want:?} — the float packer broke a VISUAL sequence, so the \
             paragraph's words landed on the wrong lines ({word_lines:?})"
        );
        next += v.len();
    }
    assert_eq!(next, LETTERS.len(), "every word must be placed; got {word_lines:?}");
}

/// Float packer, rule 3, the SIBLING CASE its base-RTL twin above cannot reach: an
/// LTR-base paragraph containing a complex-script run.
///
/// The two gates disagreed. `ParagraphCache::logical_items` is populated when
/// `bidi::may_reorder` holds — `base_rtl` OR any complex-script text — but the
/// float placer re-gated the reorder on `base_rtl` ALONE. So a `<w:bidi/>`-less
/// paragraph with Hebrew in it was carried in LOGICAL order and then never
/// reordered: the Hebrew rendered left-to-right, backwards, on every float path.
/// One predicate spelled two ways, and the base-RTL fixture above is blind to it
/// because `base_rtl` makes both spellings agree.
///
/// Pins the property, not positions: within a line, the complex-script run must
/// come back in VISUAL (descending-logical) order.
#[test]
fn ltr_paragraph_with_rtl_run_around_a_float_still_reorders() {
    // No <w:bidi/> — base direction is LTR. The Hebrew run is what makes
    // `may_reorder` true, and it is the only thing that does.
    const LETTERS: [&str; 18] = [
        "אאאא", "בבבב", "גגגג", "דדדד", "הההה", "וווו",
        "זזזז", "חחחח", "טטטט", "יייי", "כככך", "לללל",
        "מממם", "נננן", "סססס", "עעעע", "פפפף", "צצצץ",
    ];
    let text = LETTERS.join(" ");
    let body = format!(
        r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr>{anchor}<w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#,
        anchor = wrap_square_textbox_anchor(TWO_INCH_EMU),
    );
    let viewer = layout(math_float_docx(&body));
    let lines = body_lines(&viewer);
    let logical = |t: &str| LETTERS.iter().position(|l| *l == t.trim());

    let word_lines: Vec<Vec<usize>> = lines.iter()
        .map(|l| line_item_positions(l).iter().filter_map(|(t, _, _)| logical(t)).collect::<Vec<_>>())
        .filter(|v: &Vec<usize>| !v.is_empty())
        .collect();

    // Fixture guard: the float must actually break the paragraph, or a single
    // line proves nothing.
    assert!(
        word_lines.len() >= 2,
        "the float band must break this paragraph into ≥2 lines; got {word_lines:?}"
    );

    // THE property. An RTL run inside an LTR paragraph is still displayed
    // right-to-left, so within a line the logical indices DESCEND. With the
    // reorder skipped they ascend — the run reads backwards on screen.
    assert!(
        word_lines.iter().any(|v| v.len() >= 2 && v[0] > v[1]),
        "no line came back in visual (descending) order — L2 was SKIPPED for an \
         LTR-base paragraph carrying a complex-script run, so the Hebrew renders \
         backwards: {word_lines:?}"
    );
}

/// Float packer, rule 4 — a math atom must reserve its OWN stacked height on a line that
/// wraps around a FLOAT, exactly as it already does on a float-free line.
///
/// The two WML packers each own a per-item vertical-metric chain. OMML support
/// first added the `math` arm to `LayoutLine::push` only; the float packer's
/// copy fell through to the *font* branch (a math atom has empty `text` and no
/// `image`/`text_box`), so a fraction beside a float measured as ordinary text
/// and the line box came out short — the equation overprinted the line above.
/// No fixture in the suite paired `m:oMath` with a `wp:anchor`, so nothing saw
/// it. This is that fixture.
#[test]
fn math_beside_a_float_reserves_its_stacked_height() {
    let anchor = wrap_square_textbox_anchor(TWO_INCH_EMU);
    let body = format!(
        concat!(
            r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr>{anchor}"#,
            r#"<w:r><w:t xml:space="preserve">x=</w:t></w:r>"#,
            r#"<m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
            r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:oMath>"#,
            r#"<w:r><w:t xml:space="preserve">+1</w:t></w:r></w:p>"#,
        ),
        anchor = anchor,
    );

    let viewer = layout(math_float_docx(&body));
    let items = item_snaps(&viewer);
    let atom = items.iter().find(|i| i.is_math).expect("the math atom must be laid out");
    let m = atom.math.as_ref().unwrap();

    // Guard against a vacuous pass: this line must genuinely have come from the
    // FLOAT packer. Its segment starts inside the column, indented past the
    // 2in box — a float-blind line would start at content_left.
    assert!(
        atom.seg_x_start > atom.content_left + 1.0,
        "the math line did not wrap around the float (seg x{:.2} vs content_left x{:.2}); \
         the fixture no longer exercises pack_lines_around_floats",
        atom.seg_x_start, atom.content_left
    );
    // A fraction stacks well above a plain text line, so this is a real bound.
    assert!(
        m.ascent + m.descent > 20.0,
        "the fraction atom should stack taller than a text line; got a{:.2} d{:.2}",
        m.ascent, m.descent
    );
    assert!(
        atom.line_height + 0.5 >= m.ascent + m.descent,
        "line beside the float is {:.2}px tall but the math atom needs {:.2}px \
         (a{:.2}+d{:.2}) — the float packer measured the atom as ordinary text",
        atom.line_height, m.ascent + m.descent, m.ascent, m.descent
    );
}

#[test]
fn math_superscript_raises_the_script() {
    let body = concat!(
        r#"<w:p><w:r><w:t xml:space="preserve">y=</w:t></w:r>"#,
        r#"<m:oMath><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"<m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("math atom").math.as_ref().unwrap();
    assert!(m.width > 0.0, "superscript width must be > 0");
    let x_dy = m.dy("x").expect("base 'x'");
    let two_dy = m.dy("2").expect("script '2'");
    assert!(
        two_dy < x_dy,
        "superscript '2' (dy {two_dy:.2}) must be RAISED above base 'x' (dy {x_dy:.2})"
    );
}

#[test]
fn math_subscript_lowers_the_script() {
    let body = concat!(
        r#"<w:p><m:oMath><m:sSub><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"<m:sub><m:r><m:t>i</m:t></m:r></m:sub></m:sSub></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("math atom").math.as_ref().unwrap();
    let x_dy = m.dy("x").expect("base 'x'");
    let i_dy = m.dy("i").expect("script 'i'");
    assert!(i_dy > 0.0, "subscript 'i' dy ({i_dy:.2}) must be LOWERED (> baseline)");
    assert!(i_dy > x_dy, "subscript 'i' (dy {i_dy:.2}) must sit below base 'x' (dy {x_dy:.2})");
}

#[test]
fn math_subsuperscript_stacks_both() {
    let body = concat!(
        r#"<w:p><m:oMath><m:sSubSup><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"<m:sub><m:r><m:t>i</m:t></m:r></m:sub>"#,
        r#"<m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSubSup></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("math atom").math.as_ref().unwrap();
    let two_dy = m.dy("2").expect("sup '2'");
    let i_dy = m.dy("i").expect("sub 'i'");
    assert!(
        two_dy < 0.0 && i_dy > 0.0 && two_dy < i_dy,
        "sub/sup must straddle the baseline: sup '2' dy {two_dy:.2} (up) < sub 'i' dy {i_dy:.2} (down)"
    );
}

#[test]
fn math_display_paragraph_lays_out() {
    // m:oMathPara wrapping a fraction (display math). Word wraps it in a w:p, so
    // it lands in the paragraph path; the atom is flagged is_display and reserves
    // its full stacked height.
    let body = concat!(
        r#"<w:p><m:oMathPara><m:oMath>"#,
        r#"<m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
        r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>"#,
        r#"</m:oMath></m:oMathPara></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let count = items.iter().filter(|i| i.is_math).count();
    assert_eq!(count, 1, "display math must produce exactly one atom, got {count}");
    let m = items.iter().find(|i| i.is_math).unwrap().math.as_ref().unwrap();
    assert!(m.width > 0.0 && !m.rules.is_empty(), "display fraction must stack (width>0, has bar)");
}

#[test]
fn math_deferred_radical_degrades_without_vanishing() {
    // A radical must at worst degrade to a legible linear form
    // (√ + base) — never vanish, never panic.
    let body = concat!(
        r#"<w:p><w:r><w:t xml:space="preserve">z=</w:t></w:r>"#,
        r#"<m:oMath><m:rad><m:deg/><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("radical atom (must not vanish)")
        .math.as_ref().unwrap();
    // The base 'x' survives, and a radical mark '√' is present (now real layout).
    let has_x = m.glyphs.iter().any(|g| g.text == "x");
    let has_root = m.glyphs.iter().any(|g| g.text == "\u{221A}");
    assert!(has_x, "radical base 'x' must render");
    assert!(has_root, "radical must render a '√' mark");
}

// ─── OMML math: n-ary, delimiters, radicals, matrices ────────────────────────
// Real 2D layout for n-ary operators, delimiters, radicals, matrices; plus
// display-equation centering. Each fixture is synthesized in-tree via math_docx.

#[test]
fn math_nary_sum_stacks_limits() {
    // ∑ with lower limit k=0 and upper limit n over an operand x. The ∑ operator
    // must be ENLARGED, the sup raised ABOVE and the sub lowered BELOW it (both
    // centered over the operator column), and the operand seated to the RIGHT.
    let body = concat!(
        r#"<w:p><m:oMath><m:nary>"#,
        r#"<m:naryPr><m:chr m:val="\u{2211}"/></m:naryPr>"#,
        r#"<m:sub><m:r><m:t>k=0</m:t></m:r></m:sub>"#,
        r#"<m:sup><m:r><m:t>n</m:t></m:r></m:sup>"#,
        r#"<m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"</m:nary></m:oMath></w:p>"#,
    );
    // Substitute the literal ∑ char (concat! can't hold a \u escape in a string).
    let body = body.replace("\\u{2211}", "\u{2211}");
    let viewer = layout(math_docx(&body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("nary atom").math.as_ref().unwrap();

    // Enlarged operator: ∑ point size is above the base operand 'x'. (With the
    // math face, the real MATH display_operator_min_height enlarges to ~1.45em, less than the
    // old 1.8× proxy — still clearly enlarged.)
    let sigma_pt = m.font_pt("\u{2211}").expect("∑ operator glyph");
    let x_pt = m.font_pt("x").expect("operand 'x'");
    assert!(
        sigma_pt > x_pt * 1.2,
        "∑ must be enlarged (got {sigma_pt:.1}pt vs base {x_pt:.1}pt)"
    );

    // Upper limit 'n' raised above the operator; lower limit 'k' lowered below.
    let n_dy = m.dy("n").expect("upper limit 'n'");
    let k_dy = m.dy("k").expect("lower limit 'k'");
    assert!(n_dy < 0.0, "upper limit 'n' (dy {n_dy:.2}) must sit ABOVE the operator");
    assert!(k_dy > 0.0, "lower limit 'k' (dy {k_dy:.2}) must sit BELOW the operator");

    // Limits centered over the operator column; operand to the RIGHT of it.
    let sigma_dx = m.dx("\u{2211}").expect("∑ dx");
    let x_dx = m.dx("x").expect("operand dx");
    assert!(x_dx > sigma_dx, "operand 'x' (dx {x_dx:.2}) must sit right of ∑ (dx {sigma_dx:.2})");

    // The stacked atom grows ascent AND descent past the base glyph.
    assert!(m.ascent > 0.0 && m.descent > 0.0, "stacked n-ary must reserve asc+desc");
}

#[test]
fn math_delimiter_grows_to_content() {
    // Parens around a tall fraction: both brackets must appear and be GROWN
    // (point size above base) to straddle the content.
    let body = concat!(
        r#"<w:p><m:oMath><m:d>"#,
        r#"<m:e><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
        r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:e>"#,
        r#"</m:d></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("delimiter atom").math.as_ref().unwrap();

    let lparen = m.glyphs.iter().find(|g| g.text == "(").expect("left paren '('");
    let rparen = m.glyphs.iter().find(|g| g.text == ")").expect("right paren ')'");
    // The fraction content 'a'/'b' sits BETWEEN the brackets.
    let a_dx = m.dx("a").expect("num 'a'");
    assert!(lparen.dx < a_dx && a_dx < rparen.dx, "content must sit between the brackets");
    // Brackets grown taller than the base run (proxy = enlarged point size).
    let base_pt = m.font_pt("a").expect("base 'a'");
    assert!(
        lparen.font_pt > base_pt && rparen.font_pt > base_pt,
        "brackets must be grown ({:.1}/{:.1}pt vs base {base_pt:.1}pt)",
        lparen.font_pt, rparen.font_pt
    );
}

#[test]
fn math_radical_has_vinculum() {
    // √ over a fraction: a '√' sign, plus a Rule (vinculum) that starts AFTER the
    // sign and spans the radicand width, sitting ABOVE the baseline (y negative).
    let body = concat!(
        r#"<w:p><m:oMath><m:rad><m:deg/>"#,
        r#"<m:e><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
        r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:e>"#,
        r#"</m:rad></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("radical atom").math.as_ref().unwrap();

    let sign = m.glyphs.iter().find(|g| g.text == "\u{221A}").expect("√ sign");
    let base_pt = m.font_pt("a").expect("radicand 'a'");
    assert!(sign.font_pt > base_pt, "√ must be enlarged to the radicand height");
    // Vinculum: the fraction has its own bar (y ≈ -axis, small) plus the radical's
    // overbar high above; the highest (most negative y) Rule is the vinculum.
    let vinculum = m.rules.iter().min_by(|a, b| a.y.partial_cmp(&b.y).unwrap())
        .expect("at least one Rule");
    assert!(vinculum.y < 0.0, "vinculum must sit above the baseline (y {:.2})", vinculum.y);
    assert!(vinculum.x > sign.dx, "vinculum (x {:.2}) must start after the √ sign (dx {:.2})", vinculum.x, sign.dx);
    assert!(vinculum.w > 0.0, "vinculum must span the radicand width");
}

#[test]
fn math_matrix_grids_cells() {
    // 2×2 matrix: four cells on a non-overlapping grid (two distinct columns by
    // dx, two distinct rows by dy).
    let body = concat!(
        r#"<w:p><m:oMath><m:m>"#,
        r#"<m:mr><m:e><m:r><m:t>a</m:t></m:r></m:e><m:e><m:r><m:t>b</m:t></m:r></m:e></m:mr>"#,
        r#"<m:mr><m:e><m:r><m:t>c</m:t></m:r></m:e><m:e><m:r><m:t>d</m:t></m:r></m:e></m:mr>"#,
        r#"</m:m></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("matrix atom").math.as_ref().unwrap();

    let a = m.glyphs.iter().find(|g| g.text == "a").expect("cell a");
    let b = m.glyphs.iter().find(|g| g.text == "b").expect("cell b");
    let c = m.glyphs.iter().find(|g| g.text == "c").expect("cell c");
    let d = m.glyphs.iter().find(|g| g.text == "d").expect("cell d");
    // Columns: a,c on the left; b,d on the right.
    assert!(a.dx < b.dx && c.dx < d.dx, "columns must separate (a<b, c<d)");
    assert!((a.dx - c.dx).abs() < 2.0, "a,c share the left column");
    assert!((b.dx - d.dx).abs() < 2.0, "b,d share the right column");
    // Rows: a,b on top; c,d below.
    assert!(a.dy < c.dy && b.dy < d.dy, "rows must separate (top above bottom)");
    assert!((a.dy - b.dy).abs() < 2.0, "a,b share the top row");
    assert!((c.dy - d.dy).abs() < 2.0, "c,d share the bottom row");
    // No brackets on a bare matrix.
    assert!(!m.glyphs.iter().any(|g| g.text == "(" || g.text == ")"), "bare matrix has no delimiters");
}

#[test]
fn math_display_equation_centers_but_inline_stays_left() {
    // (a) A bare `<w:p><m:oMath>…` is a DISPLAY equation ⇒ its atom's segment
    //     x_start is CENTERED on the content width, not at the left margin.
    let display = concat!(
        r#"<w:p><m:oMath><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"<m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(display));
    let items = item_snaps(&viewer);
    let it = items.iter().find(|i| i.is_math).expect("display math atom");
    let m = it.math.as_ref().unwrap();
    let expected = it.content_left + (it.content_right - it.content_left - m.width) / 2.0;
    assert!(
        (it.seg_x_start - expected).abs() < 0.5,
        "display eq must be centered: x_start {:.2} vs expected {:.2} (content {:.2}..{:.2}, w {:.2})",
        it.seg_x_start, expected, it.content_left, it.content_right, m.width
    );
    assert!(
        it.seg_x_start > it.content_left + 1.0,
        "display eq x_start ({:.2}) must not sit at the left margin ({:.2})",
        it.seg_x_start, it.content_left
    );

    // (b) The SAME math seated among real runs stays inline (left margin).
    let inline = concat!(
        r#"<w:p><w:r><w:t xml:space="preserve">y=</w:t></w:r>"#,
        r#"<m:oMath><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"<m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(inline));
    let items = item_snaps(&viewer);
    let it = items.iter().find(|i| i.text == "y=").expect("'y=' run");
    assert!(
        (it.seg_x_start - it.content_left).abs() < 0.5,
        "inline math paragraph must stay left: x_start {:.2} vs content_left {:.2}",
        it.seg_x_start, it.content_left
    );
}

#[test]
fn math_binomial_display_stacks_and_centers() {
    // The authentic binomial (n over k): a delimiter (parens) wrapping an m:eqArr
    // of two rows [n; k], as a bare oMath owning its line. The eqArr now STACKS
    // the rows (real 2D), so the already-working delimiter grows the parens to the
    // full stacked height — the "finish the binomial" deliverable. Assert grown
    // parens, n above k, centered line, all composing with ZERO delimiter changes.
    let body = concat!(
        r#"<w:p><m:oMath><m:d><m:e><m:eqArr>"#,
        r#"<m:e><m:r><m:t>n</m:t></m:r></m:e>"#,
        r#"<m:e><m:r><m:t>k</m:t></m:r></m:e>"#,
        r#"</m:eqArr></m:e></m:d></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let it = items.iter().find(|i| i.is_math).expect("binomial atom");
    let m = it.math.as_ref().unwrap();

    // Grown parens present; n stacked ABOVE k.
    let lparen = m.glyphs.iter().find(|g| g.text == "(").expect("grown left paren");
    let rparen = m.glyphs.iter().find(|g| g.text == ")").expect("grown right paren");
    let base_pt = m.font_pt("n").expect("row 'n'");
    assert!(
        lparen.font_pt > base_pt && rparen.font_pt > base_pt,
        "parens must grow to the stacked height ({:.1}/{:.1}pt vs base {base_pt:.1}pt)",
        lparen.font_pt, rparen.font_pt
    );
    let n_dy = m.dy("n").expect("top row 'n'");
    let k_dy = m.dy("k").expect("bottom row 'k'");
    assert!(n_dy < k_dy, "binomial must stack: n (dy {n_dy:.2}) ABOVE k (dy {k_dy:.2})");
    // Content sits between the brackets.
    let n_dx = m.dx("n").expect("row 'n' dx");
    assert!(lparen.dx < n_dx && n_dx < rparen.dx, "rows must sit between the brackets");

    // Centered on its line.
    let expected = it.content_left + (it.content_right - it.content_left - m.width) / 2.0;
    assert!(
        (it.seg_x_start - expected).abs() < 0.5,
        "binomial display eq must be centered: x_start {:.2} vs expected {:.2}",
        it.seg_x_start, expected
    );
}

// ─── OMML: equation arrays, functions, accents, bars, group chars, limits,
//     pre-scripts, border boxes, phantoms. Each is a synthesized in-tree fixture.

#[test]
fn math_equation_array_stacks_rows() {
    // A 2-row eqArr [a; b] stacks a above b, both centered in the column.
    let body = concat!(
        r#"<w:p><m:oMath><m:eqArr>"#,
        r#"<m:e><m:r><m:t>a</m:t></m:r></m:e>"#,
        r#"<m:e><m:r><m:t>b</m:t></m:r></m:e>"#,
        r#"</m:eqArr></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("eqArr atom").math.as_ref().unwrap();

    let a_dy = m.dy("a").expect("row 'a'");
    let b_dy = m.dy("b").expect("row 'b'");
    assert!(a_dy < b_dy, "row 0 'a' (dy {a_dy:.2}) must sit ABOVE row 1 'b' (dy {b_dy:.2})");
    // Single-char rows of equal width ⇒ both centered at the same dx.
    let a_dx = m.dx("a").expect("a dx");
    let b_dx = m.dx("b").expect("b dx");
    assert!((a_dx - b_dx).abs() < 2.0, "rows must be centered in the column (a_dx≈b_dx)");
    // The stack reserves ascent AND descent past a single glyph.
    assert!(m.ascent > 0.0 && m.descent > 0.0, "stacked eqArr must reserve asc+desc");
}

#[test]
fn math_function_name_upright_with_argument() {
    // sin x: the function NAME renders upright (not italic), the argument to its
    // right with normal italic-variable classing.
    let body = concat!(
        r#"<w:p><m:oMath><m:func>"#,
        r#"<m:fName><m:r><m:t>sin</m:t></m:r></m:fName>"#,
        r#"<m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        r#"</m:func></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("func atom").math.as_ref().unwrap();

    // Name 'sin' upright (would otherwise be italic as three ascii letters) — it
    // stays plain ASCII (the upright/Normal plane is identity).
    let sin = m.glyphs.iter().find(|g| g.text == "sin").expect("name 'sin'");
    assert_eq!(sin.raw, "sin", "function name 'sin' must render upright (not a math-italic plane)");
    // Argument 'x' is a variable — with the math face its slant comes from the
    // math-italic code point (U+1D465), not a synthetic italic flag.
    let x = m.glyphs.iter().find(|g| g.text == "x").expect("argument 'x'");
    assert_eq!(
        x.raw, "\u{1D465}",
        "argument 'x' must render as the math-italic code point (got {:?})", x.raw
    );
    let name_dx = m.dx("sin").expect("name dx");
    let arg_dx = m.dx("x").expect("arg dx");
    assert!(arg_dx > name_dx, "argument 'x' (dx {arg_dx:.2}) must sit right of the name (dx {name_dx:.2})");
}

#[test]
fn math_accent_centered_above_without_widening() {
    // x̂ (hat over x): the accent overlays ABOVE the base and adds NO advance —
    // the atom width equals a bare 'x' atom's width. Compared against a reference
    // bare-x math atom in the same document.
    let body = concat!(
        r#"<w:p><m:oMath><m:acc><m:e><m:r><m:t>x</m:t></m:r></m:e></m:acc></m:oMath></w:p>"#,
        r#"<w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let maths: Vec<_> = items.iter().filter(|i| i.is_math).collect();
    let acc = maths[0].math.as_ref().unwrap();
    let bare = maths[1].math.as_ref().unwrap();

    // Overlay: no widening.
    assert!((acc.width - bare.width).abs() < 0.01, "accent must not widen the base (overlay)");
    // Accent glyph above the baseline; ascent grows past the bare 'x'.
    let caret = acc.glyphs.iter().find(|g| g.text == "^").expect("accent '^' glyph");
    assert!(caret.dy < 0.0, "accent (dy {:.2}) must sit ABOVE the base", caret.dy);
    assert!(acc.ascent > bare.ascent, "accent must grow ascent past the bare base");
}

#[test]
fn math_bar_overline_spans_width() {
    // An overline over 'AB': a Rule above the baseline (y<0) spanning the base
    // width, and the atom ascent grows to reserve it.
    let body = concat!(
        r#"<w:p><m:oMath><m:bar><m:e><m:r><m:t>AB</m:t></m:r></m:e></m:bar></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("bar atom").math.as_ref().unwrap();

    let bar = m.rules.iter().min_by(|a, b| a.y.partial_cmp(&b.y).unwrap()).expect("overline Rule");
    assert!(bar.y < 0.0, "overline (y {:.2}) must sit above the baseline", bar.y);
    assert!((bar.x).abs() < 0.01, "overline must start at the base left edge");
    assert!(bar.w > 0.0 && (bar.w - m.width).abs() < 0.01, "overline must span the base width");
}

#[test]
fn math_group_char_stretched_above() {
    // An overbrace (U+23DE) over 'AB': the brace is grown (point size above base)
    // and placed ABOVE the group.
    let body = "<w:p><m:oMath><m:groupChr><m:groupChrPr><m:chr m:val=\"\u{23DE}\"/></m:groupChrPr>\
        <m:e><m:r><m:t>AB</m:t></m:r></m:e></m:groupChr></m:oMath></w:p>";
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("groupChr atom").math.as_ref().unwrap();

    let brace = m.glyphs.iter().find(|g| g.text == "\u{23DE}").expect("overbrace glyph");
    let base_pt = m.font_pt("AB").expect("base 'AB'");
    assert!(brace.font_pt > base_pt, "brace must be width-stretched (grown point size)");
    assert!(brace.dy < 0.0, "overbrace (dy {:.2}) must sit ABOVE the group", brace.dy);
}

#[test]
fn math_limits_stack_below_and_above() {
    // limLow: limit BELOW the base; limUpp: limit ABOVE. Both centered, smaller.
    let body = concat!(
        r#"<w:p><m:oMath><m:limLow>"#,
        r#"<m:e><m:r><m:t>L</m:t></m:r></m:e><m:lim><m:r><m:t>n</m:t></m:r></m:lim>"#,
        r#"</m:limLow></m:oMath></w:p>"#,
        r#"<w:p><m:oMath><m:limUpp>"#,
        r#"<m:e><m:r><m:t>L</m:t></m:r></m:e><m:lim><m:r><m:t>m</m:t></m:r></m:lim>"#,
        r#"</m:limUpp></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let maths: Vec<_> = items.iter().filter(|i| i.is_math).collect();
    let low = maths[0].math.as_ref().unwrap();
    let upp = maths[1].math.as_ref().unwrap();

    // Lower limit 'n' below the base 'L'; upper limit 'm' above.
    assert!(low.dy("n").expect("low limit 'n'") > 0.0, "limLow limit must sit BELOW the base");
    assert!(upp.dy("m").expect("upp limit 'm'") < 0.0, "limUpp limit must sit ABOVE the base");
    // Limits are down-scaled.
    let l_pt = low.font_pt("L").expect("base 'L'");
    assert!(low.font_pt("n").expect("limit 'n'") < l_pt, "the limit must be smaller than the base");
}

#[test]
fn math_pre_script_left_of_base() {
    // ₂³X: pre-sub '2' and pre-sup '3' seated to the LEFT of the base 'X'; sup
    // raised, sub lowered.
    let body = concat!(
        r#"<w:p><m:oMath><m:sPre>"#,
        r#"<m:sub><m:r><m:t>2</m:t></m:r></m:sub>"#,
        r#"<m:sup><m:r><m:t>3</m:t></m:r></m:sup>"#,
        r#"<m:e><m:r><m:t>X</m:t></m:r></m:e>"#,
        r#"</m:sPre></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("sPre atom").math.as_ref().unwrap();

    let base_dx = m.dx("X").expect("base 'X'");
    let sub_dx = m.dx("2").expect("pre-sub '2'");
    let sup_dx = m.dx("3").expect("pre-sup '3'");
    assert!(sub_dx < base_dx && sup_dx < base_dx, "pre-scripts must sit LEFT of the base");
    assert!(m.dy("3").expect("sup dy") < 0.0, "pre-superscript must be raised");
    assert!(m.dy("2").expect("sub dy") > 0.0, "pre-subscript must be lowered");
}

#[test]
fn math_border_box_draws_rectangle() {
    // A border box around 'x': two horizontal Rules (top/bottom) + two vertical
    // VRules (left/right), with the content nudged inside.
    let body = concat!(
        r#"<w:p><m:oMath><m:borderBox><m:e><m:r><m:t>x</m:t></m:r></m:e></m:borderBox></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("borderBox atom").math.as_ref().unwrap();

    assert!(m.rules.len() >= 2, "border box must draw >=2 horizontal edges (got {})", m.rules.len());
    assert!(m.vrules.len() >= 2, "border box must draw >=2 vertical edges (got {})", m.vrules.len());
    // Content sits INSIDE the box (shifted right by pad+thickness).
    let x_dx = m.dx("x").expect("content 'x'");
    assert!(x_dx > 0.0, "content must be inset inside the border (dx {x_dx:.2})");
    // A left edge at x≈0 and a right edge past the content.
    let left = m.vrules.iter().map(|v| v.x).fold(f64::INFINITY, f64::min);
    let right = m.vrules.iter().map(|v| v.x).fold(f64::NEG_INFINITY, f64::max);
    assert!(left < x_dx && x_dx < right, "content must sit between the vertical edges");
}

#[test]
fn math_phantom_reserves_but_hides() {
    // A phantom reserves the inner box dimensions but paints NOTHING: width > 0,
    // yet zero glyph/rule/vrule nodes.
    let body = concat!(
        r#"<w:p><m:oMath><m:phant><m:e><m:r><m:t>xyz</m:t></m:r></m:e></m:phant></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("phantom atom").math.as_ref().unwrap();

    assert!(m.width > 0.0, "phantom must RESERVE width (got {:.2})", m.width);
    assert!(m.glyphs.is_empty(), "phantom must paint NO glyphs (got {})", m.glyphs.len());
    assert!(m.rules.is_empty() && m.vrules.is_empty(), "phantom must paint no rules");
}

// ─── OMML math-face coverage: real MATH constants, size variants, alphabets, ──
//     and the no-math-face fallback. Each is a synthesized in-tree fixture.

/// Read the loaded XITS Math `MATH` axis_height, in px at `font_pt`.
fn xits_axis_height_px(font_pt: f64) -> f64 {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts");
    let bytes = std::fs::read(format!("{dir}/XITSMath-Regular.otf")).expect("XITS test font");
    let face = ttf_parser::Face::parse(&bytes, 0).expect("parse XITS");
    let upem = face.units_per_em() as f64;
    let axis = face.tables().math.unwrap().constants.unwrap().axis_height().value as f64;
    axis / upem * crate::engine::units::pt_to_px(font_pt)
}

#[test]
fn math_fraction_bar_sits_at_real_math_axis_height() {
    // With the real math face the fraction rule sits at the MATH-table
    // axis_height, which is DISTINCT from the old 0.26em proxy.
    let body = concat!(
        r#"<w:p><m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
        r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("fraction atom").math.as_ref().unwrap();
    assert!(!m.rules.is_empty(), "fraction must have a bar");
    let rule_y = m.rules[0].y; // negative = above baseline

    let font_pt = 11.0; // math_docx sets sz=22 half-points
    let real_axis = xits_axis_height_px(font_pt);
    let proxy_axis = 0.26 * crate::engine::units::pt_to_px(font_pt);
    assert!(
        (rule_y + real_axis).abs() < 0.05,
        "bar y ({rule_y:.3}) must sit at the real MATH axis_height (-{real_axis:.3})"
    );
    assert!(
        (real_axis - proxy_axis).abs() > 0.05,
        "the real axis ({real_axis:.3}) must differ from the 0.26em proxy ({proxy_axis:.3}) — \
         proving MATH constants drive the geometry, not the em-fraction"
    );
}

/// The first math atom's outline (size-variant) glyph nodes, as (source-char)
/// strings — walks the pub(crate) MathNode list directly.
fn outline_chars(viewer: &Viewer) -> Vec<String> {
    use crate::wml::math::MathNode;
    let pages = viewer.pages.borrow();
    for page in pages.iter() {
        for el in &page.elements {
            if let PageElement::Line(l) = el {
                for seg in &l.segments {
                    for it in &seg.items {
                        if let Some(m) = &it.math {
                            let mut out = Vec::new();
                            for n in &m.nodes {
                                if let MathNode::GlyphOutline { ch, segs, .. } = n {
                                    assert!(!segs.is_empty(), "outline glyph must carry path segs");
                                    out.push(ch.clone());
                                }
                            }
                            if !out.is_empty() {
                                return out;
                            }
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}

#[test]
fn math_delimiter_snaps_to_a_math_size_variant() {
    // Parens around a tall fraction: the brackets must be painted as MATH size-
    // VARIANT glyph outlines (not a continuous point-scale of the base glyph), and
    // the bracket box must be at least as tall as the content.
    let body = concat!(
        r#"<w:p><m:oMath><m:d>"#,
        r#"<m:e><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
        r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:e>"#,
        r#"</m:d></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let outlines = outline_chars(&viewer);
    assert!(
        outlines.iter().any(|c| c == "(") && outlines.iter().any(|c| c == ")"),
        "stretchy brackets must be painted via MATH size-variant outlines (got {outlines:?})"
    );

    // Bracket box height ≥ content height (a delimiter never shrinks the content).
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).unwrap().math.as_ref().unwrap();
    let lparen = m.glyphs.iter().find(|g| g.text == "(").expect("left paren snap");
    // The bracket's grown point size must exceed the base 'a'.
    let base_pt = m.font_pt("a").expect("base 'a'");
    assert!(lparen.font_pt > base_pt, "variant bracket must be grown past the base");
}

#[test]
fn math_alphabet_maps_planes_and_letterlike_holes() {
    // Pure map (m:sty/m:scr planes aren't parsed by the fork yet — documented
    // follow-on — so this exercises the alphabet map directly). Every mapped code
    // point must exist in the shipped XITS face (the tofu guard's premise).
    use crate::wml::math::{math_alpha_pure, MathPlane};
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts");
    let bytes = std::fs::read(format!("{dir}/XITSMath-Regular.otf")).expect("XITS test font");
    let face = ttf_parser::Face::parse(&bytes, 0).expect("parse XITS");

    // Double-struck 'R' → ℝ (a Letterlike-Symbols hole, NOT the 1D4xx arithmetic).
    assert_eq!(math_alpha_pure('R', MathPlane::DoubleStruck), '\u{211D}');
    // Script 'F' → ℱ; fraktur 'C' → ℭ; italic 'h' → ℎ (Planck); italic 'x' → 𝑥.
    assert_eq!(math_alpha_pure('F', MathPlane::Script), '\u{2131}');
    assert_eq!(math_alpha_pure('C', MathPlane::Fraktur), '\u{212D}');
    assert_eq!(math_alpha_pure('h', MathPlane::Italic), '\u{210E}');
    assert_eq!(math_alpha_pure('x', MathPlane::Italic), '\u{1D465}');
    // Non-hole arithmetic base offset (bold 'A' → 𝐀, double-struck digit 0 → 𝟘).
    assert_eq!(math_alpha_pure('A', MathPlane::Bold), '\u{1D400}');
    assert_eq!(math_alpha_pure('0', MathPlane::DoubleStruck), '\u{1D7D8}');
    // Digits stay upright in a serif/italic plane.
    assert_eq!(math_alpha_pure('5', MathPlane::Italic), '5');

    for (ch, plane) in [
        ('R', MathPlane::DoubleStruck), ('F', MathPlane::Script), ('C', MathPlane::Fraktur),
        ('x', MathPlane::Italic), ('A', MathPlane::Bold), ('0', MathPlane::DoubleStruck),
    ] {
        let mapped = math_alpha_pure(ch, plane);
        assert!(
            face.glyph_index(mapped).is_some(),
            "XITS must cover the mapped glyph U+{:04X} for {ch:?}", mapped as u32
        );
    }
}

#[test]
fn math_default_variable_renders_as_math_italic_codepoint() {
    // The OMML default single-letter variable renders via the math-italic PLANE
    // (slant from the code point, no synthetic italic flag).
    let body = concat!(
        r#"<w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p>"#,
    );
    let viewer = layout(math_docx(body));
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("math atom").math.as_ref().unwrap();
    let x = m.glyphs.iter().find(|g| g.text == "x").expect("variable 'x'");
    assert_eq!(x.raw, "\u{1D465}", "default variable must render math-italic (U+1D465)");
    assert!(!x.italic, "slant comes from the code point, not a synthetic italic flag");
}

/// Build a viewer with ONLY the body font (Arimo) loaded — NO math face — to
/// exercise the body-font proxy fallback.
fn layout_no_math_face(docx: Vec<u8>) -> Viewer {
    let mut viewer = Viewer::new().expect("Viewer::new");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts");
    for (file, weight, italic) in [
        ("Arimo-Regular.ttf", 400u16, false),
        ("Arimo-Bold.ttf", 700, false),
        ("Arimo-Italic.ttf", 400, true),
        ("Arimo-BoldItalic.ttf", 700, true),
    ] {
        let bytes = std::fs::read(format!("{dir}/{file}")).expect("arimo test font");
        viewer.load_font("Arimo", bytes, weight, italic).expect("load arimo");
    }
    viewer.load_docx(docx).expect("load_docx");
    viewer.run_layout_native().expect("run_layout_native");
    viewer
}

#[test]
fn math_without_math_face_falls_back_to_proxies() {
    // RED-GREEN fallback: with NO math face loaded, math still lays out (non-zero
    // width, no panic), via the body font — variables are NOT alphabet-mapped
    // (they keep the ASCII code point + a synthetic italic flag) and stretchy
    // glyphs are the point-scale proxy (Glyph, never GlyphOutline).
    let body = concat!(
        r#"<w:p><m:oMath><m:d>"#,
        r#"<m:e><m:f><m:num><m:r><m:t>x</m:t></m:r></m:num>"#,
        r#"<m:den><m:r><m:t>y</m:t></m:r></m:den></m:f></m:e>"#,
        r#"</m:d></m:oMath></w:p>"#,
    );
    let viewer = layout_no_math_face(math_docx(body));
    // No panic reaching here is half the test. Now assert the fallback shape.
    assert!(outline_chars(&viewer).is_empty(), "no math face ⇒ no size-variant outlines");
    let items = item_snaps(&viewer);
    let m = items.iter().find(|i| i.is_math).expect("math atom must still exist").math.as_ref().unwrap();
    assert!(m.width > 0.0, "math must still reserve width via the body font");
    let x = m.glyphs.iter().find(|g| g.text == "x").expect("variable 'x'");
    assert_eq!(x.raw, "x", "without a math face the ASCII code point is kept (no alphabet map)");
    assert!(x.italic, "without a math face the synthetic italic flag drives the slant");
    // Brackets present as ordinary (point-scaled) glyphs.
    assert!(m.glyphs.iter().any(|g| g.text == "("), "proxy brackets still render as glyphs");
}

#[test]
fn math_fixtures_geometry_pinned() {
    // Additive geometry pins for the new math fixtures (the M{w,a,d} token is
    // math-guarded, so these hashes are self-contained and cannot perturb the
    // three math-free oracle pins). Justified NEW baselines.
    let cases: &[(&str, Vec<u8>, u64)] = &[
        ("math-fraction", math_docx(concat!(
            r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr>"#,
            r#"<w:r><w:t xml:space="preserve">x=</w:t></w:r>"#,
            r#"<m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
            r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:oMath>"#,
            r#"<w:r><w:t xml:space="preserve">+1</w:t></w:r></w:p>"#,
        )), 0x0619b1b9379c4aee),
        // Bare `<w:p><m:oMath>…` = a DISPLAY equation ⇒ now CENTERED per Office's
        // centerGroup default (originally left-aligned). The M{w,a,d} token is
        // unchanged; only the segment s{x_start} shifts to the centered position
        // (verified by math_display_equation_centers_but_inline_stays_left).
        ("math-superscript", math_docx(concat!(
            r#"<w:p><m:oMath><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
            r#"<m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:oMath></w:p>"#,
        )), 0x24557c091f2118ba),
        // N-ary/delimiter/radical/matrix pins (self-contained; math-guarded dump tokens).
        ("nary-sum", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">s=</w:t></w:r><m:oMath><m:nary>"#,
            "<m:naryPr><m:chr m:val=\"\u{2211}\"/></m:naryPr>",
            r#"<m:sub><m:r><m:t>k=0</m:t></m:r></m:sub>"#,
            r#"<m:sup><m:r><m:t>n</m:t></m:r></m:sup>"#,
            r#"<m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
            r#"</m:nary></m:oMath></w:p>"#,
        )), 0x888ef183f5bbb985),
        ("delimiter-grow", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">d=</w:t></w:r><m:oMath><m:d>"#,
            r#"<m:e><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
            r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:e>"#,
            r#"</m:d></m:oMath></w:p>"#,
        )), 0x78acb019523bbbc8),
        ("radical-sqrt", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">r=</w:t></w:r><m:oMath><m:rad><m:deg/>"#,
            r#"<m:e><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
            r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:e>"#,
            r#"</m:rad></m:oMath></w:p>"#,
        )), 0x5ea97cf183ee716d),
        ("matrix-2x2", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">m=</w:t></w:r><m:oMath><m:m>"#,
            r#"<m:mr><m:e><m:r><m:t>a</m:t></m:r></m:e><m:e><m:r><m:t>b</m:t></m:r></m:e></m:mr>"#,
            r#"<m:mr><m:e><m:r><m:t>c</m:t></m:r></m:e><m:e><m:r><m:t>d</m:t></m:r></m:e></m:mr>"#,
            r#"</m:m></m:oMath></w:p>"#,
        )), 0x6705de3d83f26de0),
        // Display fixture (oMathPara) — now centered (guards display centering).
        ("display-centered", math_docx(concat!(
            r#"<w:p><m:oMathPara><m:oMath>"#,
            r#"<m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>"#,
            r#"<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>"#,
            r#"</m:oMath></m:oMathPara></w:p>"#,
        )), 0x6835a7cc357d7ffe),
        // Binomial — REWRITTEN from an earlier noBar-fraction stand-in to the
        // authentic m:d(m:eqArr(n; k)). The eqArr now STACKS the two rows (real
        // 2D) and the already-working delimiter grows the parens to the full
        // stacked height, so this pin MOVES from 0x81358b70e5f831c1 (justified:
        // the eqArr path is now exercised and the binomial finally stacks n/k in
        // grown parens). See math_binomial_display_stacks_and_centers.
        ("binomial", math_docx(concat!(
            r#"<w:p><m:oMath><m:d><m:e><m:eqArr>"#,
            r#"<m:e><m:r><m:t>n</m:t></m:r></m:e>"#,
            r#"<m:e><m:r><m:t>k</m:t></m:r></m:e>"#,
            r#"</m:eqArr></m:e></m:d></m:oMath></w:p>"#,
        )), 0x2cc64febc114c576),
        // ─── eqArr/func/acc/bar/limits/etc. pins (self-contained; math-guarded) ───
        ("eqarr-stack", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">e=</w:t></w:r><m:oMath><m:eqArr>"#,
            r#"<m:e><m:r><m:t>a</m:t></m:r></m:e>"#,
            r#"<m:e><m:r><m:t>b</m:t></m:r></m:e>"#,
            r#"</m:eqArr></m:oMath></w:p>"#,
        )), 0xd5ea0bbd2b223879),
        ("function-upright", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">f=</w:t></w:r><m:oMath><m:func>"#,
            r#"<m:fName><m:r><m:t>sin</m:t></m:r></m:fName>"#,
            r#"<m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
            r#"</m:func></m:oMath></w:p>"#,
        )), 0xab85ead9320a27c8),
        ("accent-hat", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">a=</w:t></w:r>"#,
            r#"<m:oMath><m:acc><m:e><m:r><m:t>x</m:t></m:r></m:e></m:acc></m:oMath></w:p>"#,
        )), 0x34b28a54e537b80b),
        ("bar-overline", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">b=</w:t></w:r>"#,
            r#"<m:oMath><m:bar><m:e><m:r><m:t>AB</m:t></m:r></m:e></m:bar></m:oMath></w:p>"#,
        )), 0xa554006e526ef900),
        ("groupchr-brace", math_docx(
            &("<w:p><w:r><w:t xml:space=\"preserve\">g=</w:t></w:r>\
              <m:oMath><m:groupChr><m:groupChrPr><m:chr m:val=\"\u{23DE}\"/></m:groupChrPr>\
              <m:e><m:r><m:t>AB</m:t></m:r></m:e></m:groupChr></m:oMath></w:p>".to_string()),
        ), 0x4e4abe7dd18be0e9),
        ("limlow", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">l=</w:t></w:r><m:oMath><m:limLow>"#,
            r#"<m:e><m:r><m:t>L</m:t></m:r></m:e><m:lim><m:r><m:t>n</m:t></m:r></m:lim>"#,
            r#"</m:limLow></m:oMath></w:p>"#,
        )), 0x0a58681b76f29be7),
        ("limupp", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">u=</w:t></w:r><m:oMath><m:limUpp>"#,
            r#"<m:e><m:r><m:t>L</m:t></m:r></m:e><m:lim><m:r><m:t>m</m:t></m:r></m:lim>"#,
            r#"</m:limUpp></m:oMath></w:p>"#,
        )), 0x161926aee0b53ce0),
        ("prescript", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">p=</w:t></w:r><m:oMath><m:sPre>"#,
            r#"<m:sub><m:r><m:t>2</m:t></m:r></m:sub>"#,
            r#"<m:sup><m:r><m:t>3</m:t></m:r></m:sup>"#,
            r#"<m:e><m:r><m:t>X</m:t></m:r></m:e>"#,
            r#"</m:sPre></m:oMath></w:p>"#,
        )), 0x2641b6f08c710787),
        ("borderbox", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">x=</w:t></w:r>"#,
            r#"<m:oMath><m:borderBox><m:e><m:r><m:t>x</m:t></m:r></m:e></m:borderBox></m:oMath></w:p>"#,
        )), 0x4b3f033c9e03e647),
        ("phantom", math_docx(concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">h=</w:t></w:r>"#,
            r#"<m:oMath><m:phant><m:e><m:r><m:t>xyz</m:t></m:r></m:e></m:phant></m:oMath></w:p>"#,
        )), 0x9d6569511484e081),
    ];
    let dump_all = std::env::var("ORACLE_DUMP").is_ok();
    let mut drift = Vec::new();
    for (name, docx, expect) in cases {
        let viewer = layout(docx.clone());
        let dump = geometry_dump(&viewer);
        let hash = fnv1a(dump.as_bytes());
        if dump_all {
            println!("---- {name} geometry dump ----\n{dump}\n{name} hash = {hash:#018x}");
        }
        // The M-token must actually appear (proves the atom reached a paged line).
        assert!(dump.contains(" M{"), "{name}: dump has no math token — atom not seated");
        // These 18 pins were the ones WITHOUT `assert_oracle`'s collateral
        // gate. No math fixture carries a cursor-independent float, so the whole
        // LayoutStats tuple must stay zero — counters are the only place "the
        // engine did something different and landed in the same place" can show up.
        assert_eq!(
            viewer.layout_stats(), LayoutStats::default(),
            "{name}: layout counters moved on a float-free math fixture (collateral) — \
             diagnose, do NOT re-baseline"
        );
        // The ITEM stream also catches "the atom renders the wrong glyphs
        // at the right advance", which the M{w,a,d} token cannot express.
        assert_content_streams(name, &viewer);
        if hash != *expect {
            drift.push(format!("  {name}: got {hash:#018x}, baseline {expect:#018x}"));
        }
    }
    // This used to print a directly-pasteable replacement pin list, which
    // is a one-keystroke path to blessing a live bug — the exact opposite of
    // `assert_oracle`'s "diagnose, do NOT re-baseline". The new value is now
    // printed only behind an explicit opt-in.
    let reveal = if std::env::var("ORACLE_REBASELINE").is_ok() {
        drift.iter().map(|d| d.as_str()).collect::<Vec<_>>().join("\n")
    } else {
        drift.iter()
            .map(|d| d.split(':').next().unwrap_or(d).trim().to_string())
            .collect::<Vec<_>>().join("\n")
    };
    assert!(
        drift.is_empty(),
        "math LINE-geometry pins drifted — diagnose, do NOT re-baseline. Run with ORACLE_DUMP=1 \
         to diff the dump; the new hashes are printed only under ORACLE_REBASELINE=1, and only \
         once you have established the change is intentional. Drifted:\n{reveal}"
    );
}

/// Arbitrary-file probe — the DURABLE corpus/robustness harness (kept in-tree
/// so investigations reuse one tool instead of rebuilding a throwaway each time).
/// `#[ignore]`d: never part of the suite. Run one file:
///
///   PROBE_DOCX=/abs/path.docx cargo test -p parasma-wasm \
///       --features sml,pml,emf probe_open_arbitrary_docx -- --ignored --nocapture
///
/// Prints machine-parseable one-line markers a sweep driver can grep:
///   PROBE_PARSE_ERR <err>   — load_docx rejected the file
///   PROBE_LAYOUT_ERR <err>  — layout failed after a successful parse
///   PROBE_OK pages=N ms=T   — opened + laid out
/// A PANIC anywhere surfaces as the normal test failure (non-zero exit), which
/// the driver records as its own category. Fonts = the standard test set
/// (Arimo + XITS) — this probe screens "opens and renders at all", not fidelity.
#[test]
#[ignore]
fn probe_open_arbitrary_docx() {
    let path = std::env::var("PROBE_DOCX").expect("set PROBE_DOCX=/abs/path.docx");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    // Parse errors are probed via the tolerant loader DIRECTLY: load_docx's own
    // error arm formats a JsValue, whose wasm-bindgen shim PANICS off-wasm32 —
    // natively every parse failure would otherwise be an unreadable abort. The
    // double parse for OK files is fine (this is a probe, not a benchmark).
    let mut viewer = Viewer::new().expect("Viewer::new");
    load_test_fonts(&mut viewer);
    let t0 = std::time::Instant::now();
    // Same order as load_docx: the bomb guard runs before any parse.
    if let Err(e) = crate::package_limits::check(&bytes) {
        println!("PROBE_REFUSED {e} ms={}", t0.elapsed().as_millis());
        return;
    }
    let guard_ms = t0.elapsed().as_millis();
    if let Err(e) = crate::repair::load_docx_tolerant(bytes.clone()) {
        println!("PROBE_PARSE_ERR {e}");
        return;
    }
    // Stage gate for overflow/crash triage: stop after the parse succeeded.
    if std::env::var("PROBE_PARSE_ONLY").is_ok() {
        println!("PROBE_PARSED");
        return;
    }
    if viewer.load_docx(bytes).is_err() {
        println!("PROBE_PARSE_ERR load_docx failed after tolerant parse succeeded");
        return;
    }
    match viewer.run_layout_native() {
        Err(e) => println!("PROBE_LAYOUT_ERR {e:?}"),
        Ok(_) => {
            let pages = viewer.page_count();
            println!("PROBE_OK pages={pages} ms={} guard_ms={guard_ms}", t0.elapsed().as_millis());
        }
    }
}

/// MIN-ONE-PAGE: an EMPTY body (zero paragraphs/tables — corpus Bug60341.docx
/// is a bare sectPr) must still yield one blank page, as Word renders it.
#[test]
fn empty_body_yields_one_page() {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("[Content_Types].xml", opts).unwrap();
        w.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#).unwrap();
        w.start_file("_rels/.rels", opts).unwrap();
        w.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#).unwrap();
        w.start_file("word/document.xml", opts).unwrap();
        w.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:sectPr/></w:body></w:document>"#).unwrap();
        w.finish().unwrap();
    }
    let viewer = layout(buf.into_inner());
    assert_eq!(viewer.page_count(), 1, "an empty body renders ONE blank page (Word parity)");
}


// ─── coverage: a fully-blocked float band reached by the PACKER ──────────────
//
// `pack_lines_around_floats` JUMPS a fully-blocked band instead of stepping it
// one pitch at a time. When that was introduced, a check found the entire suite
// entered `next_open_band` ZERO times from a document — the only three entries
// came from the unit test that ships with the fix. Re-measured on this tree
// before adding this fixture: 3 entries, all from
// `wml::float::packer_conservation_tests::a_blocked_band_is_jumped_not_stepped`.
// "All oracle pins green" attested only that an unexercised path was unexercised.
//
// Real documents DO produce fully-blocked bands, but they all reach them through
// `clear_below_floats`, which descends the page cursor BEFORE packing starts. To
// reach the packer's jump the block must open MID-PARAGRAPH: a full-width float
// whose top sits below the paragraph's first line, so the first lines pack
// normally and a later one lands in a band with no free interval at all.
//
// `positionV relativeFrom="paragraph"` gives exactly that, and keeps the float
// cursor-DEPENDENT, so the per-page fixpoint stays inert (`pages_relaid == 0`)
// and the fixture is a clean pin rather than a float-machinery stress test.

fn blocked_band_midparagraph_docx() -> Vec<u8> {
    const BOX_W_EMU: i64 = 5_943_600; // 6.5in == the WHOLE content column → zero free interval
    const BOX_H_EMU: i64 = 1_371_600; // 1.5in ≈ 8 line pitches of blocked band
    const BOX_OFF_EMU: i64 = 914_400; // 1in below the paragraph top → lines 0..4 pack freely

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );

    let textbox = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="paragraph"><wp:posOffset>{BOX_OFF_EMU}</wp:posOffset></wp:positionV>
  <wp:extent cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="bothSides"/>
  <wp:docPr id="1" name="TextBox 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_W_EMU}" cy="{BOX_H_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Blocking band.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    );

    let mut body = String::new();
    // ONE long paragraph: the float must block a band INSIDE it, not between it
    // and a neighbour (that is the clear_below_floats path the suite already had).
    body.push_str(&format!("<w:p>{textbox}{}</w:p>", r("", &filler(0, 14))));
    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

#[test]
fn blocked_band_midparagraph_is_jumped_by_the_packer() {
    let viewer = layout(blocked_band_midparagraph_docx());
    let stats = viewer.layout_stats();
    assert_eq!(stats, LayoutStats::default(),
        "paragraph-relative float ⇒ cursor-dependent ⇒ the fixpoint must stay inert, got {stats:?}");
    let pages = viewer.pages.borrow();
    assert_eq!(pages.len(), 1, "the fixture must fit one page");
    let page = &pages[0];
    assert_eq!(page.positioned_text_boxes.len(), 1, "the blocking box is drawn once");
    let tb = &page.positioned_text_boxes[0];
    let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);

    // (1) The band really is FULLY blocked — the box spans the whole content
    // column, so `free_intervals_for_line` returns nothing inside it. Without
    // this the fixture would be an ordinary side-wrap and prove nothing.
    assert!(tb.width_px >= 620.0, "the box must span the content column, got {:.2}", tb.width_px);

    // (2) The blocked run collapsed into a SINGLE item-less line carrying the
    // whole walk — "jump, don't step". Stepping would emit one empty line
    // per pitch instead; `walk_height` is what the jump feeds into `line_height`.
    let empties: Vec<&PagedLine> = page.elements.iter().filter_map(|el| match el {
        PageElement::Line(l) if l.segments.iter().all(|s| s.items.is_empty()) => Some(l),
        _ => None,
    }).collect();
    assert_eq!(empties.len(), 1,
        "the blocked run must collapse to ONE line (stepping would emit one per pitch), got {}",
        empties.len());
    let walk = empties[0];
    assert!(walk.line_height > band_bottom - band_top,
        "the collapsed line must carry the WHOLE walk ({:.2}) past the band ({:.2}) — a \
         one-pitch height means the packer stepped instead of jumping",
        walk.line_height, band_bottom - band_top);

    // (3) …and no line with content sits inside the band (§20.4.2.17).
    for el in &page.elements {
        if let PageElement::Line(l) = el {
            if l.segments.iter().all(|s| s.items.is_empty()) { continue; }
            let top = l.baseline_y - l.line_height;
            assert!(top >= band_bottom - 0.5 || l.baseline_y <= band_top + 0.5,
                "a line with text (baseline {:.2}, lh {:.2}) overlaps the fully-blocked band \
                 [{band_top:.2}..{band_bottom:.2}]", l.baseline_y, l.line_height);
        }
    }
}

#[test]
fn oracle_blocked_band_snapshot() {
    // NEW pin. Recorded from the first green run with the invariants above
    // asserted independently — no pre-existing constant is touched.
    //
    // Re-baselined 2026-07-27, same single cause as oracle-objects: the
    // float packer adopted the legacy trailing-blank reserve. 4 lines
    // re-partitioned (n16→n15, n18→n17, n13→n14, n10→n11; 57 items in, 57 out);
    // every baseline, line height, segment x and the blocked-band walk height
    // are byte-identical, as are the framing-stripped ITEM/GLYPH streams.
    //
    // Re-baselined 2026-07-28, ADDITIVE ONLY and proven so: the LINE
    // stream gained positioned-textbox geometry, and stripping exactly the two
    // added lines (`B x96.00 y192.00 w624.00 h144.00` + its interior `BL`)
    // reproduces the prior hash 0x6bc955d63b747506 byte-for-byte. This was the
    // only LINE-pinned fixture carrying a positioned textbox.
    //
    // Re-baselined 2026-11-25 for text-box margins (§20.4.2.22 bodyPr): the
    // box's interior line moved down 4.80 px (b13.28 -> b18.08), the default
    // 0.05 inch top margin the layout used to omit. Nothing else in the dump
    // changed (diffed in full, before and after).
    assert_oracle("oracle-blocked-band", blocked_band_midparagraph_docx(), 1, 0xb4283ad30f4eb401);
}

// ─── fixture debt: the "attributes" oracle ──────────────────────────────────
//
// A stronger net over a corpus that contains none of the things it now sees is
// still a net over nothing. Census of every WML layout in this suite before this
// fixture existed — 269 documents, 17,494 lines, 200,193 painted items:
//
//   hyperlink targets 0 · all-caps 0 · small-caps 0 · vanish 0 · outline 0 ·
//   shadow 0 · emboss 0 · imprint 0 · highlight 0 · run-shading 0 ·
//   strikethrough 0 · bordered lines 0 · shaded lines 0 · char-spacing 0 ·
//   baseline-shift 0 · endnote refs 0 · RTL items 0 (base_rtl fired ONCE in the
//   whole suite, in a tab test) · ~1.1 font families per document
//
// Those are the counts AT THAT MOMENT, kept as the record of why this fixture
// exists — do not read them as current. The RTL column in particular has moved:
// a later change added `rtl_paragraph_around_a_float_packs_in_logical_order`, a base-RTL
// paragraph of 18 Hebrew words wrapping an anchored float, because the bidi
// column being 0 is exactly what let the float-aware packer re-break a VISUAL
// item sequence undetected.
//
// The three PINNED oracles were the emptiest of all: one font family, and a zero
// in every single one of those columns. This fixture puts one of each on the
// page so the ITEM stream has something to be blind to.
//
// Only Arimo and XITS Math are loaded by `load_test_fonts`, so "Georgia" here is
// a deliberately UNRESOLVED family: it exercises the estimated-width fallback
// (`shaped: None`) alongside two real faces, and the family string is pinned
// either way — which is the axis that had no coverage.

fn oracle_attributes_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );

    let mut body = String::new();

    // (1) Bordered + shaded paragraph, with a bar tab and a dotted leader tab.
    body.push_str(&format!(
        r#"<w:p><w:pPr>
  <w:pBdr>
    <w:top w:val="single" w:sz="12" w:space="4" w:color="1F4E79"/>
    <w:bottom w:val="single" w:sz="8" w:space="2" w:color="C00000"/>
    <w:left w:val="single" w:sz="6" w:space="3" w:color="00B050"/>
    <w:right w:val="single" w:sz="24" w:space="1" w:color="7030A0"/>
  </w:pBdr>
  <w:shd w:val="clear" w:color="auto" w:fill="FFF2CC"/>
  <w:tabs><w:tab w:val="bar" w:pos="2880"/><w:tab w:val="right" w:pos="8640" w:leader="dot"/></w:tabs>
</w:pPr>{}<w:r><w:tab/></w:r>{}</w:p>"#,
        r("", "Bordered and shaded, with a bar rule."),
        r("", "right-aligned after a dotted leader"),
    ));

    // (2) Every run flag the census scored zero on, one run each so a flipped
    // bit shows up as exactly one changed record in the golden.
    body.push_str(&format!(
        "<w:p>{}{}{}{}{}{}{}{}{}{}{}{}</w:p>",
        r(r#"<w:u w:val="wave"/>"#, "wavy "),
        r(r#"<w:strike/>"#, "struck "),
        r(r#"<w:dstrike/>"#, "double-struck "),
        r(r#"<w:caps/>"#, "all caps "),
        r(r#"<w:smallCaps/>"#, "small caps "),
        r(r#"<w:outline/>"#, "outline "),
        r(r#"<w:shadow/>"#, "shadow "),
        r(r#"<w:emboss/>"#, "emboss "),
        r(r#"<w:imprint/>"#, "imprint "),
        r(r#"<w:highlight w:val="yellow"/>"#, "highlit "),
        r(r#"<w:shd w:val="clear" w:fill="D9E2F3"/>"#, "run-shaded "),
        r(r#"<w:vanish/>"#, "hidden-should-not-paint"),
    ));

    // (3) Character spacing, baseline shift, super/subscript, colour, and the
    // two extra font families.
    body.push_str(&format!(
        "<w:p>{}{}{}{}{}{}</w:p>",
        r(r#"<w:spacing w:val="40"/>"#, "tracked-out "),
        r(r#"<w:position w:val="8"/>"#, "raised "),
        r(r#"<w:vertAlign w:val="superscript"/>"#, "super"),
        r(r#"<w:vertAlign w:val="subscript"/>"#, "sub "),
        r(r#"<w:color w:val="C00000"/><w:rFonts w:ascii="Georgia" w:hAnsi="Georgia"/>"#,
          "Georgia in red "),
        r(r#"<w:rFonts w:ascii="XITS Math" w:hAnsi="XITS Math"/>"#, "XITS Math face"),
    ));

    // (4) Hyperlinks — external (r:id) and internal (w:anchor) — plus a bookmark
    // for the internal one to land on. Zero occurrences suite-wide before this.
    body.push_str(&format!(
        r#"<w:p><w:bookmarkStart w:id="7" w:name="target"/>{}<w:bookmarkEnd w:id="7"/>
  <w:hyperlink r:id="rId5"><w:r><w:rPr><w:u w:val="single"/><w:color w:val="0563C1"/></w:rPr><w:t xml:space="preserve">external link</w:t></w:r></w:hyperlink>
  {}
  <w:hyperlink w:anchor="target"><w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">internal link</w:t></w:r></w:hyperlink>
</w:p>"#,
        r("", "Anchored here. "),
        r("", " and "),
    ));

    // (5) A commented range (§17.13.4) — the per-item `comment_ids` carrier.
    body.push_str(&format!(
        r#"<w:p><w:commentRangeStart w:id="0"/>{}<w:commentRangeEnd w:id="0"/>
  <w:r><w:commentReference w:id="0"/></w:r>{}</w:p>"#,
        r("", "This span carries a comment."),
        r("", " Uncommented tail."),
    ));

    // (6) An RTL paragraph (§17.3.1.6 bidi + §17.3.2.30 rtl). `base_rtl` fired
    // exactly ONCE in the entire suite before this, and never on a pinned doc, so
    // no pin reached the UAX#9 L2 reorder at all.
    body.push_str(&format!(
        r#"<w:p><w:pPr><w:bidi/></w:pPr>{}{}</w:p>"#,
        r(r#"<w:rtl/>"#, "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{5E2}\u{5D5}\u{5DC}\u{5DD} "),
        r("", "latin tail 123"),
    ));

    body.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}</w:body></w:document>"#
    );
    let comments = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:comments {W_NS}><w:comment w:id="0" w:author="Ada Lovelace" w:initials="AL" w:date="2026-07-26T09:00:00Z">
  <w:p><w:r><w:t xml:space="preserve">One comment, one range.</w:t></w:r></w:p>
</w:comment></w:comments>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/>
</Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#.to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.invalid/spec" TargetMode="External"/>
</Relationships>"#.to_string();

    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
        ("word/comments.xml", comments),
    ])
}

#[test]
fn oracle_attributes_snapshot() {
    // NEW pin — nothing pre-existing is re-recorded. Its whole job is to make the
    // ITEM stream non-vacuous: the axes below had ZERO occurrences across all 269
    // documents the suite laid out before it.
    // Re-baselined for §17.3.1.24 border reserves: the bordered paragraph's
    // top border (2px + 5.33px space) moves its text down 7.33px, and its
    // bottom border (1.33px + 2.67px) the lines after it a further 4px.
    assert_oracle("oracle-attributes", oracle_attributes_docx(), 1, 0xc91bd188f07dd54e);
}

/// The fixture above is only worth its weight if it really does carry the axes
/// the census scored zero on. Assert that directly, so a future edit that guts
/// it fails loudly instead of quietly re-emptying the corpus.
#[test]
fn oracle_attributes_actually_covers_the_zero_census_axes() {
    let viewer = layout(oracle_attributes_docx());
    let pages = viewer.pages.borrow();
    let mut families = std::collections::BTreeSet::new();
    let (mut links, mut caps, mut small_caps, mut vanish, mut strike, mut dstrike) = (0, 0, 0, 0, 0, 0);
    let (mut effects, mut highlight, mut run_shading, mut spacing, mut shift) = (0, 0, 0, 0, 0);
    let (mut comments, mut bookmarks, mut rtl, mut tabs) = (0, 0, 0, 0);
    let (mut bordered, mut shaded, mut bartab_lines) = (0, 0, 0);
    for page in pages.iter() {
        for el in &page.elements {
            let PageElement::Line(l) = el else { continue };
            if l.border_top.is_some() || l.border_bottom.is_some()
                || l.border_left.is_some() || l.border_right.is_some() { bordered += 1; }
            if l.para_shading.is_some() { shaded += 1; }
            if !l.bar_tabs.is_empty() { bartab_lines += 1; }
            for s in &l.segments {
                for it in &s.items {
                    families.insert(it.style.family.clone());
                    if it.link.is_some() { links += 1; }
                    if it.bookmark.is_some() { bookmarks += 1; }
                    if !it.comment_ids.is_empty() { comments += 1; }
                    if it.tab.is_some() { tabs += 1; }
                    if it.rtl { rtl += 1; }
                    if it.style.all_caps { caps += 1; }
                    if it.style.small_caps { small_caps += 1; }
                    if it.style.vanish { vanish += 1; }
                    if it.style.strikethrough { strike += 1; }
                    if it.style.double_strike { dstrike += 1; }
                    if it.style.outline || it.style.shadow
                        || it.style.emboss || it.style.imprint { effects += 1; }
                    if it.style.highlight.is_some() { highlight += 1; }
                    if it.style.run_shading.is_some() { run_shading += 1; }
                    if it.style.char_spacing_px != 0.0 { spacing += 1; }
                    if it.style.baseline_shift_px != 0.0 { shift += 1; }
                }
            }
        }
    }
    for (what, n) in [
        ("hyperlink targets", links), ("bookmarks", bookmarks), ("comment ids", comments),
        ("tab items", tabs), ("all-caps", caps), ("small-caps", small_caps),
        ("strikethrough", strike), ("double-strike", dstrike),
        ("outline/shadow/emboss/imprint", effects), ("highlight", highlight),
        ("run shading", run_shading), ("char spacing", spacing), ("baseline shift", shift),
        ("RTL items", rtl), ("bordered lines", bordered), ("shaded lines", shaded),
        ("bar-tab lines", bartab_lines),
    ] {
        assert!(n > 0, "oracle-attributes stopped covering {what} — the ITEM stream is \
                        blind to an axis again (census had 0 of these suite-wide)");
    }
    assert!(families.len() >= 3,
        "oracle-attributes must carry ≥3 distinct font families (the whole suite averaged \
         ~1.1 per document), got {families:?}");
    // `w:vanish` is the one census zero that is NOT fixture debt: `collect_items`
    // (linebreak.rs) `continue`s on a hidden run, so a vanished run can never
    // reach a painted item in ANY document. The fixture carries one anyway (the
    // paragraph above), and this pins the drop — if hidden text ever starts
    // reaching layout, that is a real behaviour change and this fails first.
    // The `style.vanish` FIELD is still folded into the ITEM stream, which is
    // what catches the flag being flipped after layout.
    assert_eq!(vanish, 0,
        "a `w:vanish` run reached a painted item — hidden text must be dropped in collect_items");
}

// ─── hyperlink TargetMode faithfulness ───────────────────────────────────────

/// One paragraph, three hyperlinks, one bookmark:
///  - `rId5` → a rel with `TargetMode="External"` (a real URL),
///  - `rId6` → a rel with NO `TargetMode` attribute — per OPC (ECMA-376
///    Part 2; not in the s17–s21 extracts) an absent `TargetMode` is
///    `Internal`, i.e. a package part resolved relative to the source part,
///    NOT an external URL,
///  - a `w:anchor` link (§17.16.22) to the bookmark `target`.
fn targetmode_docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}>
  <w:docDefaults>
    <w:rPrDefault><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/></w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr/></w:pPrDefault>
  </w:docDefaults>
</w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>
<w:p><w:bookmarkStart w:id="1" w:name="target"/>{}<w:bookmarkEnd w:id="1"/>
  <w:hyperlink r:id="rId5"><w:r><w:t xml:space="preserve">extlink</w:t></w:r></w:hyperlink>
  <w:hyperlink r:id="rId6"><w:r><w:t xml:space="preserve">intrel</w:t></w:r></w:hyperlink>
  <w:hyperlink w:anchor="target"><w:r><w:t xml:space="preserve">anchlink</w:t></w:r></w:hyperlink>
</w:p>
<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>
</w:body></w:document>"#,
        r("", "Anchored. "),
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    // rId6 deliberately carries NO TargetMode attribute (⇒ Internal per OPC).
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.invalid/ext" TargetMode="External"/>
  <Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="attachedPart.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

/// Only EXTERNAL hyperlink rels may reach consumers as
/// `url:` targets. An Internal-mode rel target is a package part path — the
/// engine used to report it verbatim as an external URL (`url:attachedPart.xml`),
/// which consumers then treated as a navigable href. Faithful transcription,
/// not policy: the Internal run now carries NO link (it can NOT fall back to
/// `w:anchor` — §17.16.22: when r:id is specified, anchor "shall be ignored";
/// here r:id is present but unresolvable, so the run is plain text). External
/// URL resolution and `w:anchor` bookmark navigation are pinned unchanged.
#[test]
fn internal_targetmode_rel_is_not_reported_as_url() {
    let viewer = layout(targetmode_docx());

    let mut stamped: Vec<(String, String)> = Vec::new();
    let mut intrel_items = 0usize;
    for l in body_lines(&viewer) {
        for s in &l.segments {
            for it in &s.items {
                if it.text.contains("intrel") { intrel_items += 1; }
                if let Some(ref link) = it.link {
                    stamped.push((it.text.clone(), link.clone()));
                }
            }
        }
    }

    // (a) The external rel still resolves to its URL.
    assert!(
        stamped.iter().any(|(_, l)| l == "url:https://example.invalid/ext"),
        "external (TargetMode=\"External\") hyperlink no longer resolves; stamped: {stamped:?}"
    );
    // (b) The Internal rel (absent TargetMode ⇒ Internal per OPC) must NOT be
    // reported as a url: target — and being an r:id link it must not morph
    // into an anchor: one either (§17.16.22 precedence).
    for (text, link) in &stamped {
        assert!(
            !text.contains("intrel"),
            "Internal-mode hyperlink rel leaked to a consumer-visible link \
             ({text:?} → {link:?}); an Internal target is a package part, not a URL"
        );
    }
    // ... while the run's text still renders as plain content.
    assert!(intrel_items > 0, "the Internal-rel hyperlink's text must still lay out");
    // (c) w:anchor bookmark links are untouched: the link stamps and the
    // bookmark itself resolves to a position (the navigation substrate behind
    // `bookmarkPosition`).
    assert!(
        stamped.iter().any(|(_, l)| l == "anchor:target"),
        "w:anchor hyperlink lost its anchor: target; stamped: {stamped:?}"
    );
    let pages = viewer.pages.borrow();
    assert!(
        pages.iter().any(|pg| super::bookmark_page_y(pg, "target").is_some()),
        "bookmark 'target' must resolve to a page position (anchor navigation)"
    );
}

// ─── fixpoint rollback coverage: one fixture per ResumeAt variant ────────────
//
// The 2026-07-28 rollback census (PARASMA_STATS_CENSUS over the full suite)
// measured every fixpoint rollback re-entering through a BlockBoundary (35
// events) or ParaLines (33 events) checkpoint. The other FIVE resume shapes —
// the ones threaded through the riskiest rollback call sites — were rolled back
// through ZERO times, so a control-flow refactor could break rollback on any of
// them with the whole suite green. The five fixtures below close that gap, one
// per variant, all sharing one shape:
//
//   shape: [page-2 start of the variant's own flavour] [short paragraph P]
//          [anchor A with a margin-pinned wrapSquare textbox taller than the
//           page-2 content above A]
//
// A's float band pins to the page-2 content top and overlaps [topmost .. A.top]
// (seal_page's detector sees only Paragraph block_tops — a mid-block carryover
// and a table row both record none, which is why P must exist), so page 2 seals
// with a violation and rolls back into its start checkpoint.
// `Viewer::rollback_log` pins the variant itself so a fixture that drifts to a
// different resume shape fails loudly instead of silently pinning nothing.
//
//   ParaItems           mid-block     straddling paragraph (place_float_aware!)
//   RowSplit            mid-block     straddling table row  (place_split_row!)
//   ParaTop             page-start    keepLines whole-paragraph push
//   RowWhole            page-start    cantSplit whole-row push
//   PageBreakBeforeTop  page-start    pageBreakBefore inline advance
//
// BlockBoundary and ParaLines are the two the census already covers; the seven
// pre-existing float-fixpoint tests listed above `can_rollback` (lib.rs) are
// their guard, so they get no fixture here.
//
// The PageBreakBeforeTop fixture found a live defect on first run: the page-
// preset injection makes `current` non-empty on a re-lay, so the variant's
// `!current.is_empty()` self-neutralisation did not hold and the break re-fired
// (debug_assert panic in debug, a second rollback in release). Fixed at the site
// — see the `resumed_page_break` guard in lib.rs.

/// An anchored inset wrapSquare textbox (`wrapText="right"`, column-left) with
/// the given vertical relative base ("paragraph" pre-anchor-band on page 1;
/// "margin" = cursor-independent, the fixpoint trigger class).
fn w62_anchor_textbox(id: u32, v_rel: &str, cx_emu: i64, cy_emu: i64) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>
  <wp:positionV relativeFrom="{v_rel}"><wp:posOffset>0</wp:posOffset></wp:positionV>
  <wp:extent cx="{cx_emu}" cy="{cy_emu}"/>
  <wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapSquare wrapText="right"/>
  <wp:docPr id="{id}" name="TextBox {id}"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/>
      <wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx_emu}" cy="{cy_emu}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Pin {id}.</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic>
</wp:anchor></w:drawing></w:r>"#
    )
}

/// Shared OPC shell for the two coverage fixtures (Arimo 11pt docDefaults, no
/// paragraph after-spacing, Letter page, 1in margins → 624×864 px content).
fn w62_docx(body_pre_sectpr: &str) -> Vec<u8> {
    let body = format!(
        r#"{body_pre_sectpr}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{body}</w:body></w:document>"#
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/><w:szCs w:val="22"/>
</w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    build_docx(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec()),
        ("word/styles.xml", styles.into_bytes()),
    ])
}

/// Every body-line item's text on one page, concatenated (completeness pin).
fn w62_page_text(page: &super::wml::page::PageLayout) -> String {
    use super::wml::page::PageElement;
    let mut s = String::new();
    for el in &page.elements {
        if let PageElement::Line(l) = el {
            for seg in &l.segments {
                for it in &seg.items {
                    s.push_str(&it.text);
                }
            }
        }
    }
    s
}

/// F1: one LONG paragraph (its own paragraph-relative inset float forces the
/// place_float_aware! route, so its page-1→2 overflow records a ParaItems
/// checkpoint) straddling onto page 2, then P, then the margin-pinned anchor.
fn w62_paraitems_docx(long_sentences: usize) -> Vec<u8> {
    const INSET_EMU: i64 = 1_828_800; // 2in — inset (≈31% of the 6.5in column)
    const PIN_H_EMU: i64 = 2_743_200; // 3in tall — taller than the carryover
    let para_float = w62_anchor_textbox(1, "paragraph", INSET_EMU, INSET_EMU);
    let margin_float = w62_anchor_textbox(2, "margin", INSET_EMU, PIN_H_EMU);
    let mut body = String::new();
    body.push_str(&format!(
        "<w:p>{para_float}{}</w:p>",
        r("", &format!("{} ENDLONGPARA.", filler(0, long_sentences)))
    ));
    body.push_str(&p("", &r("", "Between-marker paragraph on page two.")));
    body.push_str(&format!("<w:p>{margin_float}{}</w:p>", r("", "Anchor paragraph text.")));
    w62_docx(&body)
}

#[test]
fn rollback_reenters_through_paraitems_checkpoint() {
    let viewer = layout(w62_paraitems_docx(55));
    let stats = viewer.layout_stats();
    let pages = viewer.pages.borrow();
    let log = viewer.rollback_log.borrow();

    // Fixture preconditions — drift here invalidates the coverage claim, so it
    // must fail loudly, not skew silently.
    assert_eq!(pages.len(), 2, "fixture must straddle exactly 2 pages (got {})", pages.len());
    assert!(stats.pages_relaid >= 1, "page 2 must roll back (pages_relaid = 0)");

    // THE coverage pin: the rollback re-entered through a ParaItems checkpoint.
    assert!(
        log.contains(&"ParaItems"),
        "no rollback re-entered through a ParaItems checkpoint; rollback_log = {log:?}"
    );

    // Wrap invariant (§20.4.2.17): after the fixpoint, no page-2 body line in
    // the margin-pinned band may start under the box.
    assert!(
        w62_assert_wrap_beside(&pages[1]) >= 1,
        "no page-2 line landed beside the pinned band — band never contested"
    );

    // Completeness: the straddling paragraph's tail survived the replay.
    let all_text = format!("{}{}", w62_page_text(&pages[0]), w62_page_text(&pages[1]));
    assert!(
        all_text.contains("ENDLONGPARA"),
        "the straddling paragraph's final items were dropped by the rollback replay"
    );
}

/// F2: one table row tall enough that it MUST split across the page break
/// (place_split_row! records a RowSplit checkpoint at the page-2 start), then
/// P, then the margin-pinned anchor.
fn w62_rowsplit_docx(cell_lines: usize) -> Vec<u8> {
    const INSET_EMU: i64 = 1_828_800; // 2in
    const PIN_H_EMU: i64 = 3_657_600; // 4in — taller than the row's carryover
    let margin_float = w62_anchor_textbox(2, "margin", INSET_EMU, PIN_H_EMU);
    let mut tall = String::new();
    for k in 0..cell_lines {
        tall.push_str(&p("", &r("", &format!("Tall cell line {k}"))));
    }
    let mut body = String::new();
    // The row-split trigger requires a non-empty page (`!current.is_empty()`,
    // lib.rs row-split trigger clause) — a page-top row whole-emits instead of
    // splitting. The intro paragraph makes the split reachable.
    body.push_str(&p("", &r("", "Intro paragraph above the table.")));
    body.push_str(&format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9360"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="9360" w:type="dxa"/></w:tcPr>{tall}</w:tc></w:tr></w:tbl>"#
    ));
    body.push_str(&p("", &r("", "Between-marker paragraph on page two.")));
    body.push_str(&format!("<w:p>{margin_float}{}</w:p>", r("", "Anchor paragraph text.")));
    w62_docx(&body)
}

#[test]
fn rollback_reenters_through_rowsplit_checkpoint() {
    let viewer = layout(w62_rowsplit_docx(52));
    use super::wml::page::PageElement;
    let stats = viewer.layout_stats();
    let pages = viewer.pages.borrow();
    let log = viewer.rollback_log.borrow();

    assert_eq!(pages.len(), 2, "fixture must straddle exactly 2 pages (got {})", pages.len());
    assert!(stats.pages_relaid >= 1, "page 2 must roll back (pages_relaid = 0)");

    // THE coverage pin.
    assert!(
        log.contains(&"RowSplit"),
        "no rollback re-entered through a RowSplit checkpoint; rollback_log = {log:?}"
    );

    // The split row must actually fragment across both pages (a whole-row push
    // would have recorded RowWhole/BlockBoundary instead — belt to the pin).
    let frags_per_page: Vec<usize> = pages.iter()
        .map(|pg| pg.elements.iter().filter(|el| matches!(el, PageElement::TableRow(_))).count())
        .collect();
    assert!(
        frags_per_page.iter().filter(|&&n| n > 0).count() >= 2,
        "row fragments must land on both pages (got {frags_per_page:?})"
    );

    // Completeness: the cell's final paragraph survived the replay.
    let mut cell_text = String::new();
    for pg in pages.iter() {
        for el in &pg.elements {
            if let PageElement::TableRow(row) = el {
                for cell in &row.cells {
                    for l in &cell.lines {
                        for seg in &l.segments {
                            for it in &seg.items {
                                cell_text.push_str(&it.text);
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        cell_text.contains("Tall cell line 51"),
        "the split row's final cell paragraph was dropped by the rollback replay"
    );

    // Wrap invariant for the two body paragraphs on page 2 (table fragments are
    // invisible to the detector and may sit under the band — only Paragraph
    // lines are checked).
    assert!(
        w62_assert_wrap_beside(&pages[1]) >= 1,
        "no page-2 paragraph line landed beside the pinned band — band never contested"
    );
}

/// The §20.4.2.17 wrap invariant on one page, against its first positioned
/// textbox: no body LINE whose baseline falls inside the box's vertical band
/// may start left of the box's right edge. Returns how many lines were in the
/// band, so a caller can insist the band was actually contested (a fixture
/// whose float stopped overlapping anything would otherwise pass vacuously).
///
/// Lines only — table-row fragments do not wrap around floats and are invisible
/// to `seal_page`'s detector (it reads Paragraph block_tops alone), so a row may
/// legitimately sit under the band.
fn w62_assert_wrap_beside(page: &super::wml::page::PageLayout) -> usize {
    use super::wml::page::PageElement;
    let tb = page.positioned_text_boxes.first().expect("margin-pinned box drawn on this page");
    let box_right = tb.x + tb.width_px;
    let (band_top, band_bottom) = (tb.y, tb.y + tb.height_px);
    let mut in_band = 0;
    for el in &page.elements {
        if let PageElement::Line(l) = el {
            if l.baseline_y > band_top && l.baseline_y < band_bottom {
                in_band += 1;
                let first_x = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                assert!(
                    first_x >= box_right - 0.5,
                    "line at baseline_y {:.2} starts x {first_x:.2}, under the box (right edge {box_right:.2})",
                    l.baseline_y
                );
            }
        }
    }
    in_band
}

/// F3: a `keepLines` paragraph K that does not fit the page-1 remainder is
/// pushed WHOLE to page 2 (§17.3.1.14 — the need_break test records a ParaTop
/// checkpoint), then P, then the margin-pinned anchor. K itself supplies the
/// detector's above-anchor block_top: a ParaTop re-entry skips spacing but NOT
/// registration, so K re-pushes block_tops on the re-lay.
fn w62_paratop_docx(fill_sentences: usize, keep_sentences: usize) -> Vec<u8> {
    const INSET_EMU: i64 = 1_828_800; // 2in — inset (≈31% of the 6.5in column)
    const PIN_H_EMU: i64 = 3_657_600; // 4in — spans K + P down past the anchor
    let margin_float = w62_anchor_textbox(2, "margin", INSET_EMU, PIN_H_EMU);
    let mut body = String::new();
    body.push_str(&p("", &r("", &filler(0, fill_sentences))));
    body.push_str(&p(
        "<w:keepLines/>",
        &r("", &format!("STARTKEEP. {} ENDKEEPPARA.", filler(1, keep_sentences))),
    ));
    body.push_str(&p("", &r("", "Between-marker paragraph on page two.")));
    body.push_str(&format!("<w:p>{margin_float}{}</w:p>", r("", "Anchor paragraph text.")));
    w62_docx(&body)
}

#[test]
fn rollback_reenters_through_paratop_checkpoint() {
    let viewer = layout(w62_paratop_docx(44, 8));
    let stats = viewer.layout_stats();
    let pages = viewer.pages.borrow();
    let log = viewer.rollback_log.borrow();

    // Fixture preconditions — drift here invalidates the coverage claim, so it
    // must fail loudly, not skew silently.
    assert_eq!(pages.len(), 2, "fixture must straddle exactly 2 pages (got {})", pages.len());
    assert!(stats.pages_relaid >= 1, "page 2 must roll back (pages_relaid = 0)");

    // THE coverage pin: the rollback re-entered through a ParaTop checkpoint.
    assert!(
        log.contains(&"ParaTop"),
        "no rollback re-entered through a ParaTop checkpoint; rollback_log = {log:?}"
    );

    // Shape belt: keepLines moved K WHOLE — not one line of it stayed on page 1,
    // and page 1 is non-empty (an empty page 1 would mean no push happened).
    let (p1, p2) = (w62_page_text(&pages[0]), w62_page_text(&pages[1]));
    assert!(!p1.is_empty(), "page 1 must carry the filler paragraph");
    assert!(!p1.contains("STARTKEEP"), "keepLines paragraph must not start on page 1");
    assert!(p2.contains("STARTKEEP"), "keepLines paragraph must start on page 2");

    // Behaviour, not just the counter: after the fixpoint, no page-2 line in the
    // margin-pinned band may start under the box (§20.4.2.17).
    assert!(
        w62_assert_wrap_beside(&pages[1]) >= 1,
        "no page-2 line landed beside the pinned band — band never contested"
    );

    // Completeness: K survived the replay intact.
    assert!(
        p2.contains("ENDKEEPPARA"),
        "the pushed paragraph's final items were dropped by the rollback replay"
    );
}

/// F4: a `pageBreakBefore` paragraph B opens page 2 through the inline advance
/// (§17.3.1.23 — the only page start that defers the pending-float drain, so it
/// carries its own PageBreakBeforeTop cursor), then P, then the anchor.
///
/// LIMIT, stated so nobody reads more coverage into this than it has: what makes
/// the variant unique is the DEFERRED `pending_floats` drain, and this document
/// has no deferred float, so the deferral itself is uncontested. Pairing an
/// over-tall deferred image with a pageBreakBefore page start is a strictly
/// harder tuning problem, left as a known residual.
fn w62_pagebreakbefore_docx(b_sentences: usize) -> Vec<u8> {
    const INSET_EMU: i64 = 1_828_800; // 2in
    const PIN_H_EMU: i64 = 3_657_600; // 4in
    let margin_float = w62_anchor_textbox(2, "margin", INSET_EMU, PIN_H_EMU);
    let mut body = String::new();
    // The break only fires on a non-empty page (`!current.is_empty()`), so page
    // one needs one paragraph — nothing more; this fixture needs no fill tuning.
    body.push_str(&p("", &r("", "Intro paragraph on page one.")));
    body.push_str(&p(
        "<w:pageBreakBefore/>",
        &r("", &format!("STARTBREAK. {} ENDBREAKPARA.", filler(2, b_sentences))),
    ));
    body.push_str(&p("", &r("", "Between-marker paragraph on page two.")));
    body.push_str(&format!("<w:p>{margin_float}{}</w:p>", r("", "Anchor paragraph text.")));
    w62_docx(&body)
}

#[test]
fn rollback_reenters_through_pagebreakbefore_checkpoint() {
    let viewer = layout(w62_pagebreakbefore_docx(4));
    let stats = viewer.layout_stats();
    let pages = viewer.pages.borrow();
    let log = viewer.rollback_log.borrow();

    assert_eq!(pages.len(), 2, "fixture must straddle exactly 2 pages (got {})", pages.len());
    assert!(stats.pages_relaid >= 1, "page 2 must roll back (pages_relaid = 0)");

    // THE coverage pin.
    assert!(
        log.contains(&"PageBreakBeforeTop"),
        "no rollback re-entered through a PageBreakBeforeTop checkpoint; rollback_log = {log:?}"
    );
    // The break must fire ONCE. It used to re-fire on the re-lay (the page-preset
    // injection makes `current` non-empty), emitting a spurious page and logging
    // a second rollback — this is the pin on that fix.
    assert_eq!(
        log.iter().filter(|v| **v == "PageBreakBeforeTop").count(), 1,
        "the pageBreakBefore advance re-fired on the re-lay; rollback_log = {log:?}"
    );

    // Shape belt: B is entirely on page 2, and page 1 kept only the intro.
    let (p1, p2) = (w62_page_text(&pages[0]), w62_page_text(&pages[1]));
    assert!(p1.contains("Intro paragraph on page one."), "page 1 must keep the intro");
    assert!(!p1.contains("STARTBREAK") && !p1.contains("ENDBREAKPARA"),
        "the break-bearing paragraph must be wholly on page 2");
    assert!(p2.contains("STARTBREAK"), "break-bearing paragraph must start page 2");

    assert!(
        w62_assert_wrap_beside(&pages[1]) >= 1,
        "no page-2 line landed beside the pinned band — band never contested"
    );

    assert!(
        p2.contains("ENDBREAKPARA"),
        "the break-bearing paragraph's final items were dropped by the rollback replay"
    );
}

/// F5: a `cantSplit` row (§17.4.7) taller than the page-1 remainder is pushed
/// WHOLE to page 2 (the whole-row overflow test records a RowWhole checkpoint).
/// cantSplit is what forces RowWhole instead of RowSplit — without it the tall
/// row takes place_split_row! and re-pins the already-covered variant.
///
/// LIMIT: `seal_page`'s detector records Paragraph block_tops only, so the row
/// itself is invisible to it and the between-marker paragraph P is the mandatory
/// donor of the above-anchor block_top. This fixture therefore pins that the
/// RowWhole CALL SITE propagates the rollback; it does NOT show that a float
/// overlapping table content is detected. That detector gap is pre-existing and
/// documented at `seal_page` — do not read this fixture as closing it.
fn w62_rowwhole_docx(fill_sentences: usize, cell_lines: usize) -> Vec<u8> {
    const INSET_EMU: i64 = 1_828_800; // 2in
    const PIN_H_EMU: i64 = 4_572_000; // 5in — must reach past the row down to P
    let margin_float = w62_anchor_textbox(2, "margin", INSET_EMU, PIN_H_EMU);
    let mut tall = String::new();
    for k in 0..cell_lines {
        tall.push_str(&p("", &r("", &format!("Tall cell line {k}"))));
    }
    let mut body = String::new();
    // The whole-row push needs a non-empty page (`!current.is_empty()`) AND a
    // remainder shorter than the row.
    body.push_str(&p("", &r("", &filler(0, fill_sentences))));
    body.push_str(&format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="9360"/></w:tblGrid><w:tr><w:trPr><w:cantSplit/></w:trPr><w:tc><w:tcPr><w:tcW w:w="9360" w:type="dxa"/></w:tcPr>{tall}</w:tc></w:tr></w:tbl>"#
    ));
    body.push_str(&p("", &r("", "Between-marker paragraph on page two.")));
    body.push_str(&format!("<w:p>{margin_float}{}</w:p>", r("", "Anchor paragraph text.")));
    w62_docx(&body)
}

#[test]
fn rollback_reenters_through_rowwhole_checkpoint() {
    let viewer = layout(w62_rowwhole_docx(44, 10));
    use super::wml::page::PageElement;
    let stats = viewer.layout_stats();
    let pages = viewer.pages.borrow();
    let log = viewer.rollback_log.borrow();

    assert_eq!(pages.len(), 2, "fixture must straddle exactly 2 pages (got {})", pages.len());
    assert!(stats.pages_relaid >= 1, "page 2 must roll back (pages_relaid = 0)");

    // THE coverage pin.
    assert!(
        log.contains(&"RowWhole"),
        "no rollback re-entered through a RowWhole checkpoint; rollback_log = {log:?}"
    );

    // Shape belt: cantSplit held — exactly ONE row fragment exists, on page 2.
    // A split would have fragmented it across both pages and logged RowSplit.
    let frags_per_page: Vec<usize> = pages.iter()
        .map(|pg| pg.elements.iter().filter(|el| matches!(el, PageElement::TableRow(_))).count())
        .collect();
    assert_eq!(frags_per_page, vec![0, 1], "cantSplit row must emit one whole fragment on page 2");

    assert!(
        w62_assert_wrap_beside(&pages[1]) >= 1,
        "no page-2 paragraph line landed beside the pinned band — band never contested"
    );

    // Completeness: the whole row survived the replay.
    let mut cell_text = String::new();
    for el in &pages[1].elements {
        if let PageElement::TableRow(row) = el {
            for cell in &row.cells {
                for l in &cell.lines {
                    for seg in &l.segments {
                        for it in &seg.items {
                            cell_text.push_str(&it.text);
                        }
                    }
                }
            }
        }
    }
    assert!(
        cell_text.contains("Tall cell line 0") && cell_text.contains("Tall cell line 9"),
        "the whole-pushed row lost cell content in the rollback replay"
    );
}

// ─── the rollback census, in-tree and self-baselining ────────────────────────
//
// The census that found the five blind resume variants was a shell pipeline
// (`PARASMA_STATS_CENSUS=1 cargo test … | grep -o 'resume=[A-Za-z]*'`) whose
// output lived in /tmp. Two reasons that cannot be the durable record:
//
//   * IT DOES NOT REPRODUCE ON A CLEAN CHECKOUT. The full-suite histogram sums
//     rows from tests that need calibration documents (resolved only through
//     the local calibration manifest) and from tests that need gitignored
//     fixtures. On a fresh clone those degrade or skip, so a committed
//     whole-suite baseline would be RED on exactly the machine that most needs
//     it — the failure class only a clean checkout catches, never the local gate.
//   * A HISTOGRAM IS A WEAK PIN ANYWAY. `BlockBoundary 35 → 36` is the normal
//     consequence of adding any float test; `BlockBoundary 35 → 0` is a
//     rollback path that stopped happening. A golden calls both red, so it gets
//     re-blessed reflexively and stops meaning anything.
//
// So the census is SELF-BASELINING and restricted BY CONSTRUCTION to
// machine-independent rows: every row below is an inline synthetic document
// built from XML string literals in this file — no external file, no env var,
// no /tmp, nothing under `fixtures/` or `.calibration/`. It runs in the normal
// suite on a clean checkout. What it pins is the invariant that actually
// matters and cannot drift into meaninglessness:
//
//     EVERY `ResumeAt` VARIANT IS ROLLED BACK THROUGH BY A NAMED IN-TREE
//     DOCUMENT — so no fixpoint refactor can drop a variant's rollback silently.
//
// The `PARASMA_STATS_CENSUS=1` instrument stays: it is how you discover which
// variants a NEW corpus reaches. This test is how the answer stays true.

/// The census row for one resume variant: its label, and a document builder
/// whose layout is REQUIRED to roll back through that variant.
///
/// EXHAUSTIVE BY CONSTRUCTION — adding a `ResumeAt` variant fails to compile
/// here until a census row is declared for it. The declared builder must then
/// actually produce that variant (asserted in the test), so a placeholder row
/// cannot be smuggled past: it goes red on the next run.
///
/// RESIDUAL, stated rather than papered over: the compile break lands on this
/// match, but the instance list in the test below is ordinary data. Extend both
/// in the same edit — the match is what drags you here, the list is what makes
/// the new variant actually get laid out.
fn w62_census_row(at: &super::ResumeAt) -> (&'static str, fn() -> Vec<u8>) {
    use super::ResumeAt;
    match at {
        // The seven float-fixpoint tests are the pre-existing guard for these
        // two; the census reuses two of their documents so every variant has a
        // row, rather than leaving a hole labelled "covered elsewhere".
        ResumeAt::BlockBoundary { .. } => ("BlockBoundary", page_relative_inset_wraps_docx),
        ResumeAt::ParaLines { .. } => ("ParaLines", overtall_page_float_docx),
        // The two mid-block shapes.
        ResumeAt::ParaItems { .. } => ("ParaItems", || w62_paraitems_docx(55)),
        ResumeAt::RowSplit { .. } => ("RowSplit", || w62_rowsplit_docx(52)),
        // The three page-start shapes that were blind.
        ResumeAt::ParaTop { .. } => ("ParaTop", || w62_paratop_docx(44, 8)),
        ResumeAt::RowWhole { .. } => ("RowWhole", || w62_rowwhole_docx(44, 10)),
        ResumeAt::PageBreakBeforeTop { .. } =>
            ("PageBreakBeforeTop", || w62_pagebreakbefore_docx(4)),
    }
}

#[test]
fn rollback_census_covers_every_resume_variant() {
    use super::{ParaItemsSrc, ParaLineSrc, ResumeAt};
    // One instance per variant. Field values are irrelevant — only the
    // discriminant is read (by `w62_census_row` and by `census_label`).
    let variants = [
        ResumeAt::BlockBoundary { next_block: 0 },
        ResumeAt::PageBreakBeforeTop { block: 0 },
        ResumeAt::ParaTop { block: 0 },
        ResumeAt::ParaLines { block: 0, next_line: 0, src: ParaLineSrc::OverflowBreak },
        ResumeAt::ParaItems {
            block: 0, items_remaining: 0, is_first_batch: false, src: ParaItemsSrc::FloatAware,
        },
        ResumeAt::RowWhole { block: 0, next_row: 0 },
        ResumeAt::RowSplit {
            block: 0, row: 0, entry_col: 0, cursors: Vec::new(), consumed: 0.0,
        },
    ];

    let mut seen: Vec<&'static str> = Vec::new();
    for at in &variants {
        let (label, build) = w62_census_row(at);
        // Cross-check the pairing against lib.rs's own labeller: a row wired to
        // the wrong arm (copy-paste) fails here rather than silently censusing
        // one variant twice and leaving another uncovered.
        assert_eq!(
            at.census_label(), label,
            "census row for {:?} declares label {label:?} but ResumeAt::census_label says {:?}",
            at, at.census_label()
        );
        assert!(!seen.contains(&label), "two census rows share the label {label:?}");
        seen.push(label);

        // THE CENSUS: lay the document out and require a rollback through this
        // variant. `rollback_log` is written only on the ROLLBACK branch of the
        // fixpoint verdict, so this cannot be satisfied by a document that
        // merely contains a float.
        let viewer = layout(build());
        let log = viewer.rollback_log.borrow().clone();
        assert!(
            log.contains(&label),
            "census row {label:?} does not roll back through that variant — its \
             document rolled back through {log:?}. Either the fixture drifted or \
             a fixpoint change dropped the rollback on this arm."
        );
    }

    // `seen` gains exactly one entry per loop iteration with no `continue` and
    // no early exit, so comparing its length to the loop bound cannot fail —
    // it restates the loop. Assert the CONTENT instead: every variant name the
    // engine can produce must appear, which is what the test's name promises
    // and what actually breaks if a fixpoint change drops an arm.
    let mut names: Vec<&str> = seen.clone();
    names.sort_unstable();
    names.dedup();
    let mut want: Vec<&str> = variants.iter().map(|v| v.census_label()).collect();
    want.sort_unstable();
    want.dedup();
    assert_eq!(
        names, want,
        "census variant coverage drifted — every ResumeAt variant needs its own row"
    );
}

// ── backpressure: layout stops BEFORE the memory wall ────────────────────────
//
// The three page-boundary yield points check `should_truncate_layout()`; these
// tests inject pressure through the native `test_memory_bytes` stand-in (real
// wasm reads `memory_size`). Pressure is raised FROM THE PAGE SINK so the run
// truncates mid-document, not at page one — the shape a real memory ramp has.

#[test]
fn layout_truncates_at_memory_budget() {
    let viewer = layout(perf_docx(&perf_float_free_body(48)));
    let full = viewer.page_count();
    assert!(full >= 3, "fixture must span several pages, got {full}");
    assert_eq!(viewer.layout_truncated_at_js(), None, "untruncated run must report None");

    viewer.set_memory_budget(1_000.0);
    let n = viewer
        .run_layout_native_with(|idx| {
            if idx == 1 {
                viewer.set_test_memory_bytes(2_000); // over budget after page 2 lands
            }
        })
        .expect("truncated layout still returns Ok");
    assert_eq!(n, 2, "layout must stop at the first page boundary after the budget trip");
    assert_eq!(viewer.page_count(), 2);
    assert_eq!(viewer.layout_truncated_at_js(), Some(2));
}

#[test]
fn truncated_layout_is_a_byte_identical_prefix() {
    // Truncation must be a STOP, not a different layout: the pages that were
    // emitted are exactly the full run's first pages. (Fixture has no
    // PAGE/NUMPAGES fields and no relocation, so the skipped post-loop passes
    // cannot differ — that skip is declared at the yield-site comment.)
    let viewer = layout(perf_docx(&perf_float_free_body(48)));
    let full_dump = geometry_dump(&viewer);

    viewer.set_memory_budget(1_000.0);
    viewer
        .run_layout_native_with(|idx| {
            if idx == 1 {
                viewer.set_test_memory_bytes(2_000);
            }
        })
        .expect("truncated layout");
    assert_eq!(viewer.layout_truncated_at_js(), Some(2), "precondition");
    let truncated_dump = geometry_dump(&viewer);
    assert!(
        full_dump.starts_with(&truncated_dump) && !truncated_dump.is_empty(),
        "truncated pages must be a byte-identical prefix of the full layout"
    );
}

#[test]
fn truncation_resets_on_relayout_and_zero_budget_disables() {
    let viewer = layout(perf_docx(&perf_float_free_body(48)));
    let full = viewer.page_count();

    // Trip it once…
    viewer.set_memory_budget(1_000.0);
    viewer.set_test_memory_bytes(2_000);
    viewer.run_layout_native().expect("truncated layout");
    assert!(viewer.layout_truncated_at_js().is_some(), "precondition: tripped");

    // …then a budget of 0 disables the check even under pressure, and the
    // fresh run resets the stamp: no stale "showing first N pages" banner.
    viewer.set_memory_budget(0.0);
    let n = viewer.run_layout_native().expect("full layout");
    assert_eq!(n, full);
    assert_eq!(viewer.layout_truncated_at_js(), None);
}

// ─── complex-script shaping coverage — Arabic ───────────────────────────────
//
// Before this fixture the GLYPH stream defended ~28,400 glyphs of LATIN
// advances: 1 glyph in the whole corpus had a non-zero positioning offset and
// 2 runs a non-trivial cluster vector. Arabic (Noto Sans Arabic, the SAME
// pinned face the browser's on-demand Complex Script slot loads) brings the
// three axes Latin cannot: contextual joining (every letter reshapes by
// position), the lam-alef ligature (two chars → one glyph, a many-to-one
// cluster), and mark attachment (tashkeel diacritics carry non-zero x/y
// offsets). A shaping regression on any of those axes now reds a golden
// instead of sailing through.
fn oracle_arabic_docx() -> Vec<u8> {
    // §17.3.2.26 cs slot + §17.3.1.6 bidi paragraph + §17.3.2.30 rtl runs.
    // Content chosen for shaping, not prose: "السَّلَامُ" carries shadda+fatha
    // stacks (mark offsets) AND a lam-alef inside "لَامُ"; the bare "لا" is the
    // canonical ligature; "OK" embeds an LTR word so the UAX#9 L2 reorder and
    // the shaping interact on one line.
    let rtl = |text: &str| {
        format!(
            r#"<w:r><w:rPr><w:rFonts w:cs="Noto Sans Arabic"/><w:rtl/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#
        )
    };
    let body = format!(
        r#"<w:p><w:pPr><w:bidi/></w:pPr>{}{}{}</w:p>"#,
        rtl("السَّلَامُ عَلَيْكُمْ "),
        r("", "OK"),
        rtl(" لا شَيْءَ"),
    );
    perf_docx(&body)
}

#[test]
fn oracle_arabic_snapshot() {
    assert_oracle_with(
        "oracle-arabic",
        oracle_arabic_docx(),
        1,
        0x07357abe537ae984, // derived from the first run; content verified below
        &[("Noto Sans Arabic", "NotoSansArabic-Regular.ttf")],
    );
}

// ─── the last uncovered geometry axis — TWO-SEGMENT lines ───────────────────
//
// Census before this fixture: ZERO pinned lines had a second segment. Every
// float fixture wraps text on ONE side, so the multi-segment arm of the line
// model (and the `s…n… s…n…` geometry serialization, and the ITEM stream's
// S1 counter) had never once been exercised by a pin. A centred
// `wrapText="bothSides"` box splits each adjacent line into two segments.
fn oracle_both_sides_docx() -> Vec<u8> {
    // 1" box centred in the 6.5" column: content x ≈ [252px..348px] leaves
    // ~2.6" of text either side. Paragraph-relative (cursor-DEPENDENT) so the
    // The per-page fixpoint must stay silent (the no-collateral gate holds).
    const BOX_EMU: i64 = 914_400;
    const CENTER_EMU: i64 = 2_400_300; // (6.5" − 1")/2 · 914400
    let box_xml = format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>{CENTER_EMU}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{BOX_EMU}" cy="{BOX_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapSquare wrapText="bothSides"/><wp:docPr id="1" name="B"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{BOX_EMU}" cy="{BOX_EMU}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">B.</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    );
    let body = format!(
        "<w:p>{box_xml}{}</w:p>",
        r("", &"both sides of the box carry text and every adjacent line \
            must split into two segments around it, exercising the second \
            segment arm end to end. ".repeat(4)),
    );
    perf_docx(&body)
}

#[test]
fn oracle_both_sides_snapshot() {
    // Re-baselined 2026-11-25 for text-box margins: the text box's interior
    // line moved down 4.80 px, the default 0.05 inch top margin; nothing else
    // in the dump changed.
    assert_oracle("oracle-both-sides", oracle_both_sides_docx(), 1, 0x7f990f51fb7024e7);
}

// ─── the memory census ───────────────────────────────────────────────────────
//
// MEASURE, THEN DECIDE. Three expensive decisions hang on these numbers:
// windowed retention (is `block_caches` or `pages` the whale?), text
// interning (how many bytes does Item.text/ShapedRun.text duplication waste?),
// and checkpoint-based eviction (are checkpoints actually small — median AND
// tail?). This test produces the numbers; it makes none of the
// decisions itself.
//
// Two instruments, cross-checking each other:
//  - the cfg(test) counting GLOBAL ALLOCATOR (lib.rs `alloc_census`) — exact
//    request-size totals, phase-bracketed (model / retained / transient peak);
//  - structure WALKERS below — attribute the retained side to text / glyphs /
//    struct overhead. Walkers count PAYLOAD (String::len, Vec len × elem), not
//    capacity or allocator slack, so walker ≤ allocator is expected; the gap
//    IS the slack estimate.
//
// Run ALONE (the allocator counters are process-global):
//   cargo test -p parasma-wasm --features sml,pml,emf memory_census \
//     -- --ignored --nocapture --test-threads=1

struct ItemBytes {
    total: usize,
    item_text: usize,
    shaped_text: usize,
    dup_text: usize,
    glyphs: usize,
}

fn item_bytes(it: &crate::wml::linebreak::Item) -> ItemBytes {
    use std::mem::size_of;
    let mut b = ItemBytes {
        total: size_of::<crate::wml::linebreak::Item>(),
        item_text: it.text.len(),
        shaped_text: 0,
        dup_text: 0,
        glyphs: 0,
    };
    b.total += it.text.len();
    if let Some(sh) = &it.shaped {
        b.shaped_text = sh.text.len();
        b.glyphs = sh.glyphs.len() * size_of::<crate::engine::fonts::ShapedGlyph>();
        b.total += b.shaped_text + b.glyphs;
        if sh.text == it.text {
            b.dup_text = sh.text.len();
        }
    }
    if let Some(tb) = &it.text_box {
        for l in &tb.lines {
            let lb = line_bytes(l);
            b.total += lb.total;
            b.item_text += lb.item_text;
            b.shaped_text += lb.shaped_text;
            b.dup_text += lb.dup_text;
            b.glyphs += lb.glyphs;
        }
    }
    // image/tab/field/math counted SHALLOW (inside size_of::<Item>'s options,
    // plus the MathBox box itself) — the census fixtures are text-heavy by
    // design, so deep math/image attribution is out of scope here.
    if it.math.is_some() {
        b.total += std::mem::size_of::<crate::wml::math::MathBox>();
    }
    b
}

fn line_bytes(l: &PagedLine) -> ItemBytes {
    use std::mem::size_of;
    let mut b = ItemBytes { total: size_of::<PagedLine>(), item_text: 0, shaped_text: 0, dup_text: 0, glyphs: 0 };
    b.total += l.bar_tabs.len() * size_of::<f64>();
    for seg in &l.segments {
        b.total += size_of::<crate::wml::linebreak::LineSegment>();
        for it in &seg.items {
            let ib = item_bytes(it);
            b.total += ib.total;
            b.item_text += ib.item_text;
            b.shaped_text += ib.shaped_text;
            b.dup_text += ib.dup_text;
            b.glyphs += ib.glyphs;
        }
    }
    b
}

fn page_bytes(p: &PageLayout) -> ItemBytes {
    use std::mem::size_of;
    let mut b = ItemBytes { total: size_of::<PageLayout>(), item_text: 0, shaped_text: 0, dup_text: 0, glyphs: 0 };
    let add = |x: ItemBytes, b: &mut ItemBytes| {
        b.total += x.total;
        b.item_text += x.item_text;
        b.shaped_text += x.shaped_text;
        b.dup_text += x.dup_text;
        b.glyphs += x.glyphs;
    };
    for el in &p.elements {
        match el {
            PageElement::Line(l) => add(line_bytes(l), &mut b),
            PageElement::TableRow(r) => {
                b.total += size_of::<PagedTableRow>();
                for c in &r.cells {
                    b.total += size_of::<PagedTableCell>();
                    for l in &c.lines {
                        add(line_bytes(l), &mut b);
                    }
                }
            }
        }
    }
    for l in p.header_lines.iter().chain(p.footer_lines.iter()) {
        add(line_bytes(l), &mut b);
    }
    for tb in &p.positioned_text_boxes {
        b.total += size_of::<PositionedTextBox>();
        for l in &tb.lines {
            add(line_bytes(l), &mut b);
        }
    }
    b.total += p.anchored_images.len() * size_of::<crate::wml::page::AnchoredImageLayout>();
    b.total += p.footnote_ids.len() * 8 + p.endnote_ids.len() * 8 + p.col_separator_lines.len() * 24;
    b
}

fn mb(x: usize) -> f64 {
    x as f64 / 1_048_576.0
}

#[test]
#[ignore] // process-global counters — run alone; see the header above
fn memory_census() {
    use crate::alloc_census::{reset_peak, CURRENT, PEAK};
    use std::sync::atomic::Ordering::Relaxed;
    println!("fixture       pages  model_MB  retained_MB  pages_MB(walk)  transient_peak_MB  text_MB  shaped_dup_MB  glyphs_MB  ckpt_med_KB  ckpt_max_KB  ckpt_total_MB");
    for (name, paras) in [("text-2k", 2000usize), ("text-10k", 10000), ("text-45k", 45000)] {
        let mut viewer = Viewer::new().expect("viewer");
        load_test_fonts(&mut viewer);
        let base = CURRENT.load(Relaxed);
        let body: String = (0..paras).map(|i| p("", &r("", &filler(i, 5)))).collect();
        let docx = perf_docx(&body);
        viewer.load_docx(docx).expect("load");
        let model = CURRENT.load(Relaxed).saturating_sub(base);
        viewer.force_capture.set(true); // checkpoint every page → real size distribution
        reset_peak();
        let before_layout = CURRENT.load(Relaxed);
        viewer.run_layout_native().expect("layout");
        let after = CURRENT.load(Relaxed);
        let peak = PEAK.load(Relaxed);
        let retained = after.saturating_sub(before_layout);
        let transient = peak.saturating_sub(after);

        let pages = viewer.pages.borrow();
        let mut pw = ItemBytes { total: 0, item_text: 0, shaped_text: 0, dup_text: 0, glyphs: 0 };
        for pg in pages.iter() {
            let b = page_bytes(pg);
            pw.total += b.total;
            pw.item_text += b.item_text;
            pw.shaped_text += b.shaped_text;
            pw.dup_text += b.dup_text;
            pw.glyphs += b.glyphs;
        }
        let n_pages = pages.len();
        drop(pages);

        let log = viewer.checkpoint_log.borrow();
        let mut sizes: Vec<usize> = log
            .iter()
            .map(|(_, ck)| {
                let mut t = std::mem::size_of_val(ck);
                t += page_bytes(&ck.current).total;
                t += ck.pending_floats.len() * std::mem::size_of::<crate::DeferredFloat>();
                t += ck.open_comment_ids.len() * 8;
                if let Some((els, _)) = &ck.carried_in {
                    for el in els {
                        if let PageElement::Line(l) = el {
                            t += line_bytes(l).total;
                        }
                    }
                }
                if let Some(res) = &ck.resume {
                    if let Some(rem) = &res.para_remainder {
                        for it in rem {
                            t += item_bytes(it).total;
                        }
                    }
                }
                t
            })
            .collect();
        sizes.sort_unstable();
        let (med, max, tot) = if sizes.is_empty() {
            (0, 0, 0usize)
        } else {
            (sizes[sizes.len() / 2], *sizes.last().unwrap(), sizes.iter().sum())
        };
        println!(
            "{name:<12} {n_pages:>6} {:>9.1} {:>12.1} {:>15.1} {:>18.1} {:>8.1} {:>14.1} {:>10.1} {:>12.1} {:>12.1} {:>13.2}",
            mb(model), mb(retained), mb(pw.total), mb(transient),
            mb(pw.item_text), mb(pw.dup_text), mb(pw.glyphs),
            med as f64 / 1024.0, max as f64 / 1024.0, mb(tot),
        );
    }
}

#[test]
#[ignore] // companion to memory_census: the fixed per-item cost, printed once
fn memory_census_type_sizes() {
    use std::mem::size_of;
    println!("size_of Item        = {:>4} B", size_of::<crate::wml::linebreak::Item>());
    println!("size_of RunStyle    = {:>4} B", size_of::<crate::engine::paint::RunStyle>());
    println!("size_of ShapedRun   = {:>4} B", size_of::<crate::engine::fonts::ShapedRun>());
    println!("size_of ShapedGlyph = {:>4} B", size_of::<crate::engine::fonts::ShapedGlyph>());
    println!("size_of PagedLine   = {:>4} B", size_of::<PagedLine>());
    println!("size_of PageLayout  = {:>4} B", size_of::<PageLayout>());
}

// ─── kerning and standard ligatures (§17.3.2.19) ───────────────────────────
//
// §17.3.2.19: "If this element is never applied in the style hierarchy, then
// font kerning shall not be applied to the contents of this run", and with it
// applied, only at sizes at or above its threshold. Standard ligatures are off
// in Word unless a run asks for them. Both the measuring shaper and the canvas
// that draws the run must agree, or words are placed for one width and drawn
// at another.

fn kerning_docx(rpr: &str, text: &str) -> Vec<u8> {
    kerning_docx_with_styles("", rpr, text)
}

/// `kerning_docx` with extra `w:style` elements in the styles part.
fn kerning_docx_with_styles(styles_extra: &str, rpr: &str, text: &str) -> Vec<u8> {
    glyph_features_docx("", styles_extra, rpr, text)
}

/// The Word 2010 (`w14`) namespace, where Word writes its ligature setting.
const W14_NS: &str = r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;

/// One run of `text` with `rpr`, over document defaults that set Arimo 11pt
/// plus `defaults_extra`, with extra `w:style` elements.
fn glyph_features_docx(defaults_extra: &str, styles_extra: &str, rpr: &str, text: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS} {W14_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/>{defaults_extra}
</w:rPr></w:rPrDefault></w:docDefaults>{styles_extra}</w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {W14_NS}><w:body>{}<w:sectPr/></w:body></w:document>"#,
        p("", &r(rpr, text)),
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#
        .to_string();
    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

/// Width of the first word item on page 1.
fn first_word_width(viewer: &Viewer) -> f64 {
    let pages = viewer.pages.borrow();
    for el in &pages[0].elements {
        let PageElement::Line(l) = el else { continue };
        for s in &l.segments {
            if let Some(it) = s.items.iter().find(|it| !it.text.trim().is_empty()) {
                return it.width;
            }
        }
    }
    panic!("no word item on page 1");
}

#[test]
fn word_runs_are_kerned_only_when_w_kern_applies() {
    let plain = first_word_width(&layout(kerning_docx("", "AVAWAY")));
    let kerned = first_word_width(&layout(kerning_docx(r#"<w:kern w:val="2"/>"#, "AVAWAY")));
    let below = first_word_width(&layout(kerning_docx(r#"<w:kern w:val="28"/>"#, "AVAWAY")));
    assert!(kerned < plain - 0.5, "w:kern at 1pt must kern an 11pt run: kerned {kerned} vs plain {plain}");
    assert!((below - plain).abs() < 1e-9, "w:kern at 14pt must not kern an 11pt run: {below} vs {plain}");
}

/// Word writes `w:kern w:val="0"` on a run to switch off kerning its style turns
/// on. Every size is at least 0, so read as a threshold it would kern; it must
/// read as "off", and a closer level's 0 must win over the style's threshold.
#[test]
fn a_zero_kern_threshold_turns_kerning_off() {
    let plain = first_word_width(&layout(kerning_docx("", "AVAWAY")));
    let zero = first_word_width(&layout(kerning_docx(r#"<w:kern w:val="0"/>"#, "AVAWAY")));
    assert!((zero - plain).abs() < 1e-9, "w:kern 0 must not kern: {zero} vs {plain}");

    let style = r#"<w:style w:type="character" w:styleId="Kerned"><w:rPr><w:kern w:val="2"/></w:rPr></w:style>"#;
    let styled = |rpr: &str| {
        let rpr = format!(r#"<w:rStyle w:val="Kerned"/>{rpr}"#);
        first_word_width(&layout(kerning_docx_with_styles(style, &rpr, "AVAWAY")))
    };
    assert!(styled("") < plain - 0.5, "control: the style's w:kern kerns the run");
    assert!((styled(r#"<w:kern w:val="0"/>"#) - plain).abs() < 1e-9, "the run's 0 overrides the style");
}

/// The canvas must draw a word run the way it was measured: kerning off unless
/// `w:kern` applies, and no standard ligatures (a zero-width non-joiner keeps
/// the browser from forming them).
#[test]
fn word_runs_draw_with_the_measured_features() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let draw = |rpr: &str| {
        let viewer = layout(kerning_docx(rpr, "office AVAWAY"));
        let rec = RecordingPainter::new();
        viewer.paint_wml_page(0, &rec, None).expect("paint page");
        let cmds = rec.cmds();
        let kerning: Vec<bool> = cmds.iter().filter_map(|c| match c {
            DrawCmd::SetFontKerning(on) => Some(*on),
            _ => None,
        }).collect();
        let texts: Vec<String> = cmds.iter().filter_map(|c| match c {
            DrawCmd::FillText { text, .. } => Some(text.clone()),
            _ => None,
        }).collect();
        (kerning, texts)
    };
    let (kerning, texts) = draw("");
    assert_eq!(kerning, vec![false], "kerning switched off once, before the first run");
    assert!(texts.iter().any(|t| t.contains("f\u{200C}f\u{200C}i")), "ligatures blocked in {texts:?}");
    let (kerning, _) = draw(r#"<w:kern w:val="2"/>"#);
    assert_eq!(kerning, vec![false, true, true], "page baseline off; each kerned run turns it on for itself");
}

/// A right-to-left run the shaper stored right to left is drawn whole, as an
/// unshaped one is. Drawn a cluster at a time, it first panicked: the painter
/// took the next glyph's cluster as the end of each cluster's text, and in
/// such a run that lies before its start, so "[פי] " sliced bytes 6..5 and the
/// page could not be drawn. Drawn letter by letter instead, Arabic could not
/// join.
#[test]
fn a_right_to_left_run_is_drawn_whole() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let run = |rpr: &str, text: &str| format!(
        r#"<w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/>{rpr}</w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#);
    let body = format!(
        "{}{}{SECT_1COL}",
        run("", "[פי] "),
        run(r#"<w:rFonts w:cs="Noto Sans Arabic"/>"#, "مرحبا بالعالم"),
    );
    let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
    load_test_fonts(&mut viewer);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/NotoSansArabic-Regular.ttf");
    let bytes = std::fs::read(path)
        .unwrap_or_else(|_| panic!("test font missing: {path}\n  run: ./scripts/fetch-test-fonts.sh"));
    viewer.load_font("Noto Sans Arabic", bytes, 400, false).expect("load Noto Sans Arabic");
    if viewer.load_docx(wps_docx(&body)).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");

    // Fixture guard: both runs must reach the painter shaped right to left.
    let shaped_rtl = body_lines(&viewer).into_iter()
        .flat_map(|l| l.segments.into_iter().flat_map(|s| s.items))
        .filter(|it| it.shaped.as_ref().is_some_and(|s| s.rtl && !s.is_simple))
        .count();
    assert!(shaped_rtl >= 2, "both runs must be shaped right to left; got {shaped_rtl}");

    let rec = RecordingPainter::new();
    viewer.paint_wml_page(0, &rec, None).expect("paint page");
    let drawn: Vec<String> = rec.cmds().iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } => Some(text.clone()),
        _ => None,
    }).collect();
    for word in ["[פי]", "مرحبا", "بالعالم"] {
        assert!(drawn.iter().any(|t| t.contains(word)), "{word:?} not drawn whole in {drawn:?}");
    }
}

/// A right-to-left item reaches the canvas as a right-to-left string. The
/// canvas lays out what it is given left to right, so "שלום." handed over as
/// is drew its period right of the word, where a right-to-left paragraph
/// puts it on the left (UAX #9 N1), and "1. שלום" drew "1." on the left.
/// Wrapped in RLI…PDI, the string takes the item's direction. Left-to-right
/// items are drawn as they are.
#[test]
fn a_right_to_left_item_is_drawn_as_a_right_to_left_string() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let body = format!(
        concat!(
            r#"<w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/></w:rPr><w:t>שלום.</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t xml:space="preserve">Hello עולם world</w:t></w:r></w:p>{}"#,
        ),
        SECT_1COL,
    );
    let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
    load_test_fonts(&mut viewer);
    if viewer.load_docx(wps_docx(&body)).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    let rec = RecordingPainter::new();
    viewer.paint_wml_page(0, &rec, None).expect("paint page");
    let drawn: Vec<String> = rec.cmds().iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } => Some(text.replace('\u{200c}', "")),
        _ => None,
    }).collect();
    let isolated = |t: &String| t.starts_with('\u{2067}') && t.ends_with('\u{2069}');
    for word in ["שלום.", "עולם"] {
        let t = drawn.iter().find(|t| t.contains(word)).unwrap_or_else(|| panic!("{word:?} not drawn: {drawn:?}"));
        assert!(isolated(t), "{word:?} reaches the canvas right to left: {t:?}");
    }
    for word in ["Hello", "world"] {
        let t = drawn.iter().find(|t| t.contains(word)).unwrap_or_else(|| panic!("{word:?} not drawn: {drawn:?}"));
        assert!(!t.contains(['\u{2067}', '\u{2069}']), "{word:?} is drawn as it is: {t:?}");
    }
}

/// The space after a right-to-left word sits on the word's left, between it
/// and the next word, which is where the item's width counts it. The canvas
/// puts a string's trailing spaces on its own base side, the right (UAX #9
/// L1), so the word "שלום " was drawn flush against "עולם." and the gap went
/// to the line's edge: "שלוםעולם.".
#[test]
fn the_space_after_a_right_to_left_word_stays_between_the_words() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let body = format!(
        r#"<w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/></w:rPr><w:t>שלום עולם.</w:t></w:r></w:p>{SECT_1COL}"#,
    );
    let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
    load_test_fonts(&mut viewer);
    if viewer.load_docx(wps_docx(&body)).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    let items: Vec<Item> = body_lines(&viewer).into_iter().flat_map(|l| l.segments.into_iter().flat_map(|s| s.items)).collect();
    let olam_width = items.iter().find(|i| i.text.contains("עולם")).expect("the second word's item").width;
    let rec = RecordingPainter::new();
    viewer.paint_wml_page(0, &rec, None).expect("paint page");
    let at = |word: &str| rec.cmds().iter().find_map(|c| match c {
        DrawCmd::FillText { text, x, .. } if text.contains(word) => Some((text.clone(), *x)),
        _ => None,
    }).unwrap_or_else(|| panic!("{word:?} not drawn"));
    let (shalom, shalom_x) = at("שלום");
    let (_, olam_x) = at("עולם");
    assert!(!shalom.trim_end_matches('\u{2069}').ends_with(' '), "the word is drawn without its trailing space: {shalom:?}");
    let gap = shalom_x - (olam_x + olam_width);
    assert!(gap > 2.0, "a space's width separates the words, got {gap}");
}

/// A right tab stop at the right margin puts the text after it flush against
/// the margin, on the same line (§17.3.1.37). The fit test compared the
/// line's summed widths exactly, and the tab's advance (stop minus the
/// following text) plus that text's advances can come out a rounding error
/// past the stop, which wrapped the text to a line of its own.
#[test]
fn text_after_a_right_tab_at_the_margin_stays_on_its_line() {
    let line = |left: &str, right: &str| format!(
        r#"<w:p><w:pPr><w:tabs><w:tab w:val="right" w:pos="9360"/></w:tabs></w:pPr><w:r><w:t xml:space="preserve">{left}</w:t></w:r><w:r><w:tab/></w:r><w:r><w:t>{right}</w:t></w:r></w:p>"#);
    let pairs = [("Page 1", "Introduction"), ("Chapter 2", "Methods"), ("Page 3", "Results and discussion")];
    let body: String = pairs.iter().map(|(l, r)| line(l, r)).collect();
    let v = layout(numbering_docx("", "", &body));
    let lines: Vec<String> = body_lines(&v).iter()
        .map(|l| l.segments.iter().flat_map(|s| s.items.iter()).map(|i| i.text.as_str()).collect())
        .collect();
    assert_eq!(lines.len(), pairs.len(), "each paragraph is one line: {lines:?}");
}

/// §17.6.10 `w:pgBorders w:display="firstPage"`: the border shows on the
/// first page of its own section. It was keyed to the document's first page,
/// so a later section that asked for it drew it on none of its pages.
#[test]
fn a_first_page_border_shows_on_its_sections_first_page() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let geom = r#"<w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>"#;
    let borders = r#"<w:pgBorders w:display="firstPage"><w:top w:val="single" w:sz="12" w:space="24" w:color="FF0000"/></w:pgBorders>"#;
    let body = format!(
        concat!(
            r#"<w:p><w:r><w:t>Section one.</w:t></w:r></w:p>"#,
            r#"<w:p><w:pPr><w:sectPr>{geom}{borders}</w:sectPr></w:pPr></w:p>"#,
            r#"<w:p><w:r><w:t>Section two, page one.</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:br w:type="page"/><w:t>Section two, page two.</w:t></w:r></w:p>"#,
            r#"<w:sectPr>{geom}{borders}</w:sectPr>"#,
        ),
        geom = geom, borders = borders,
    );
    let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
    load_test_fonts(&mut viewer);
    if viewer.load_docx(wps_docx(&body)).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    let sections: Vec<usize> = viewer.pages.borrow().iter().map(|p| p.section_idx).collect();
    assert_eq!(sections, [0, 1, 1], "fixture: one page in section one, two in section two");

    let bordered: Vec<bool> = (0..3).map(|i| {
        let rec = RecordingPainter::new();
        viewer.paint_wml_page(i, &rec, None).expect("paint page");
        let red = rec.cmds().iter().any(|c| matches!(c, DrawCmd::SetStrokeStyle(s) if s.eq_ignore_ascii_case("#ff0000")));
        red
    }).collect();
    assert_eq!(bordered, [true, true, false], "the border belongs on each section's first page only");
}

// Word 2010+ writes its ligature setting as `w14:ligatures` ([MS-DOCX]), and
// its blank-document template turns standard and contextual ligatures on in
// the document defaults, beside `w:kern w:val="2"`. A run with ligatures on is
// shaped with them and drawn without the zero-width non-joiners that block
// them, which in Safari would also block the kerning it was measured with.

use super::wml::linebreak::Item;

const STANDARD_CONTEXTUAL: &str = r#"<w14:ligatures w14:val="standardContextual"/>"#;
const CARLITO: &str = r#"<w:rFonts w:ascii="Carlito" w:hAnsi="Carlito"/>"#;

/// Lay out with the test fonts plus Carlito, which has standard ligatures
/// (Arimo has none to form).
fn ligature_layout(docx: Vec<u8>) -> Viewer {
    let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
    load_test_fonts(&mut viewer);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Carlito-Regular.ttf");
    let bytes = std::fs::read(path)
        .unwrap_or_else(|_| panic!("test font missing: {path}\n  run: ./scripts/fetch-test-fonts.sh"));
    viewer.load_font("Carlito", bytes, 400, false).expect("load Carlito");
    if viewer.load_docx(docx).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    viewer
}

/// The first text item on page 1, and every string the page draws.
fn first_item_and_drawn_text(viewer: &Viewer) -> (Item, Vec<String>) {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let item = body_lines(viewer)
        .into_iter()
        .flat_map(|l| l.segments.into_iter().flat_map(|s| s.items))
        .find(|it| !it.text.trim().is_empty())
        .expect("a text item");
    let rec = RecordingPainter::new();
    viewer.paint_wml_page(0, &rec, None).expect("paint page");
    let texts = rec.cmds().iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } => Some(text.clone()),
        _ => None,
    }).collect();
    (item, texts)
}

#[test]
fn word_ligature_setting_turns_ligatures_on_for_measuring_and_drawing() {
    let (off, off_drawn) = first_item_and_drawn_text(&ligature_layout(glyph_features_docx("", "", CARLITO, "office")));
    assert!(!off.style.glyph_features.ligatures, "control: no w14:ligatures means none");
    assert!(off_drawn.iter().any(|t| t.contains('\u{200C}')), "control: ligatures blocked in {off_drawn:?}");

    // Set where Word's template sets it: the document defaults.
    let (on, on_drawn) = first_item_and_drawn_text(&ligature_layout(glyph_features_docx(STANDARD_CONTEXTUAL, "", CARLITO, "office")));
    assert!(on.style.glyph_features.ligatures, "docDefaults w14:ligatures reaches the run");
    let glyphs = |it: &Item| it.shaped.as_ref().expect("shaped").glyphs.len();
    assert!(glyphs(&on) < glyphs(&off), "Carlito forms a ligature: {} vs {} glyphs", glyphs(&on), glyphs(&off));
    assert!(on_drawn.iter().all(|t| !t.contains('\u{200C}')), "nothing blocks the ligature when drawn: {on_drawn:?}");

    // A closer level's "none" wins.
    let (none, _) = first_item_and_drawn_text(&ligature_layout(glyph_features_docx(
        STANDARD_CONTEXTUAL, "", &format!(r#"{CARLITO}<w14:ligatures w14:val="none"/>"#), "office",
    )));
    assert!(!none.style.glyph_features.ligatures, "the run's none overrides the defaults");
}

#[test]
fn ligature_values_canvas_cannot_draw_map_to_the_nearest() {
    use super::wml_ligatures_on;
    for v in ["standard", "contextual", "standardContextual", "all", "standardHistorical", "contextualDiscretional"] {
        assert_eq!(wml_ligatures_on(v), Some(true), "{v}");
    }
    for v in ["none", "historical", "discretional", "historicalDiscretional"] {
        assert_eq!(wml_ligatures_on(v), Some(false), "{v}");
    }
    assert_eq!(wml_ligatures_on("bogus"), None, "an unknown value is ignored");
}

// ─── the default paragraph style (§17.7.4.17) ───────────────────────────────
//
// "The default paragraph style applies to every paragraph that carries no
// pStyle." Word writes Normal paragraphs without a pStyle, so whatever a
// document puts in Normal reaches most of its body text only through this rule.

fn default_style_docx(styles_body: &str, body: &str) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr>
  <w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/>
</w:rPr></w:rPrDefault></w:docDefaults>{styles_body}</w:styles>"#
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS}><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        .to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
        .to_string();
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#
        .to_string();
    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/styles.xml", styles),
    ])
}

/// (first line's first segment x, first word's font size in pt) on page 1.
fn first_line_x_and_pt(viewer: &Viewer) -> (f64, f64) {
    let pages = viewer.pages.borrow();
    for el in &pages[0].elements {
        let PageElement::Line(l) = el else { continue };
        if let Some(s) = l.segments.first() {
            if let Some(it) = s.items.iter().find(|it| !it.text.trim().is_empty()) {
                return (s.x_start, it.style.font_pt);
            }
        }
    }
    panic!("no text line on page 1");
}

const NORMAL_CENTRED_20PT: &str = r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal">
  <w:name w:val="Normal"/><w:pPr><w:jc w:val="center"/></w:pPr><w:rPr><w:sz w:val="40"/></w:rPr></w:style>"#;

#[test]
fn unstyled_paragraphs_take_the_default_paragraph_style() {
    let unstyled = first_line_x_and_pt(&layout(default_style_docx(NORMAL_CENTRED_20PT, &p("", &r("", "Centred")))));
    let named = first_line_x_and_pt(&layout(default_style_docx(
        NORMAL_CENTRED_20PT,
        &p(r#"<w:pStyle w:val="Normal"/>"#, &r("", "Centred")),
    )));
    assert_eq!(unstyled.1, 20.0, "Normal's rPr reaches a paragraph with no pStyle");
    assert!((unstyled.0 - named.0).abs() < 1e-9, "Normal's jc reaches it too: {unstyled:?} vs {named:?}");
}

#[test]
fn the_last_default_paragraph_style_wins_and_untyped_counts() {
    // Two styles claim default; the later one in the part wins. The later one
    // here has no w:type, which defaults to paragraph.
    let styles = r#"<w:style w:type="paragraph" w:default="1" w:styleId="First"><w:rPr><w:sz w:val="30"/></w:rPr></w:style>
<w:style w:default="1" w:styleId="Second"><w:rPr><w:sz w:val="50"/></w:rPr></w:style>"#;
    let (_, pt) = first_line_x_and_pt(&layout(default_style_docx(styles, &p("", &r("", "Text")))));
    assert_eq!(pt, 25.0);
}

// ─── Symbol fonts (§17.3.2.26, §17.3.3.30) and the non-breaking hyphen (§17.3.3.18) ───

use super::wml::symbol_font::SYMBOLS_FAMILY;

/// Lay out `body` with the test fonts plus the dingbat fallback face.
fn symbol_layout(numbering_inner: &str, body: &str) -> Viewer {
    let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
    load_test_fonts(&mut viewer);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/NotoSansSymbols2-Regular.ttf");
    let bytes = std::fs::read(path)
        .unwrap_or_else(|_| panic!("test font missing: {path}\n  run: ./scripts/fetch-test-fonts.sh"));
    viewer.load_font(SYMBOLS_FAMILY, bytes, 400, false).expect("load symbols face");
    if viewer.load_docx(numbering_docx("", numbering_inner, body)).is_err() {
        panic!("load_docx failed");
    }
    viewer.run_layout_native().expect("run_layout_native");
    viewer
}

fn text_items(viewer: &Viewer) -> Vec<super::wml::linebreak::Item> {
    body_lines(viewer)
        .into_iter()
        .flat_map(|l| l.segments.into_iter().flat_map(|s| s.items))
        .filter(|it| !it.text.is_empty())
        .collect()
}

const WINGDINGS: &str = r#"<w:rFonts w:ascii="Wingdings" w:hAnsi="Wingdings"/>"#;

#[test]
fn text_in_a_dingbat_font_draws_the_character_the_font_means() {
    let v = symbol_layout("", &(p("", &r(WINGDINGS, "\u{FC}")) + &p("", &r("", "plain"))));
    let items = text_items(&v);
    let check = &items[0];
    assert_eq!(check.text, "\u{2713}", "Wingdings ü is a check mark");
    assert_eq!(check.style.family, SYMBOLS_FAMILY);
    assert!(check.shaped.is_some(), "the substitute face has the glyph, so it measures for real");
    // The Wingdings run's base face is the document default (the cache spells
    // it lower-case): the same face as the plain run's.
    assert_eq!(
        check.style.line_metrics_family.as_deref().map(str::to_lowercase),
        Some(items[1].style.family.to_lowercase()),
    );
    let lines = body_lines(&v);
    assert!(
        (lines[0].line_height - lines[1].line_height).abs() < 1e-9,
        "the 1.7 em substitute face must not grow the line: {} vs {}",
        lines[0].line_height, lines[1].line_height,
    );
}

#[test]
fn a_sym_draws_from_its_own_font_inside_a_text_run() {
    // §17.3.3.30's own example: Wingdings 003A after text in another font.
    let run = r#"<w:r><w:t xml:space="preserve">This is a symbol character:</w:t><w:sym w:font="Wingdings" w:char="F03A"/></w:r>"#;
    let items = text_items(&symbol_layout("", &p("", run)));
    let sym = items.last().expect("an item");
    let (want, _) = super::wml::symbol_font::SymbolFont::Wingdings.map(':').expect("0x3A is mapped");
    assert_eq!(sym.text, want.to_string());
    assert_eq!(sym.style.family, SYMBOLS_FAMILY);
    assert!(items[..items.len() - 1].iter().all(|it| it.style.family != SYMBOLS_FAMILY), "the text keeps its run font");
}

#[test]
fn a_sym_in_a_unicode_font_is_that_character() {
    // Either spelling §17.3.3.30 allows: the code itself, or shifted by F000.
    let run = r#"<w:r><w:sym w:font="Arimo" w:char="2022"/><w:sym w:font="Arimo" w:char="F041"/></w:r>"#;
    let items = text_items(&symbol_layout("", &p("", run)));
    let text: String = items.iter().map(|it| it.text.as_str()).collect();
    assert_eq!(text, "\u{2022}A");
    assert!(items.iter().all(|it| it.style.line_metrics_family.is_none()), "a named real font keeps its own metrics");
}

fn bullet_level(lvl_text: &str, font: &str) -> String {
    format!(
        r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/>
<w:lvlText w:val="{lvl_text}"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
<w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}"/></w:rPr></w:lvl></w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#
    )
}

fn bulleted(lvl_text: &str, font: &str) -> Viewer {
    let body = p(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#, &r("", "Item"));
    symbol_layout(&bullet_level(lvl_text, font), &body)
}

#[test]
fn wingdings_bullets_are_the_shapes_word_draws() {
    let square = bulleted("&#xF0A7;", "Wingdings");
    let marker = &text_items(&square)[0];
    assert_eq!(marker.text, "\u{25AA}", "Wingdings § is the small square, not •");
    assert_eq!(marker.style.line_metrics_family, None, "every text face has ▪: the marker keeps the run face");

    let arrow = bulleted("\u{D8}", "Wingdings");
    let items = text_items(&arrow);
    assert_eq!(items[0].text, "\u{2B9A}");
    assert_eq!(items[0].style.family, SYMBOLS_FAMILY);
    assert_eq!(items[0].style.line_metrics_family.as_deref(), Some(items[1].style.family.as_str()));
}

#[test]
fn the_font_plan_fetches_the_symbol_face_only_when_a_document_needs_it() {
    let plan = |v: &Viewer| v.families_used_native();
    assert!(!plan(&bulleted("&#xF0B7;", "Symbol")).iter().any(|f| f == SYMBOLS_FAMILY || f == "Tinos"),
        "Word's default Symbol bullet draws in the run face: nothing to fetch");
    assert!(plan(&bulleted("&#xF0FC;", "Wingdings")).iter().any(|f| f == SYMBOLS_FAMILY), "a check-mark bullet");
    assert!(plan(&symbol_layout("", &p("", &r(WINGDINGS, "\u{FC}")))).iter().any(|f| f == SYMBOLS_FAMILY), "dingbat run text");
    let sym = r#"<w:r><w:sym w:font="Wingdings" w:char="F0FE"/></w:r>"#;
    assert!(plan(&symbol_layout("", &p("", sym))).iter().any(|f| f == SYMBOLS_FAMILY), "a w:sym");
    let greek = symbol_layout("", &p("", &r(r#"<w:rFonts w:ascii="Symbol" w:hAnsi="Symbol"/>"#, "a")));
    assert!(plan(&greek).iter().any(|f| f == "Tinos"), "Symbol's Greek draws in the Times-style face");
    assert_eq!(text_items(&greek)[0].text, "\u{3B1}");
}

#[test]
fn a_non_breaking_hyphen_draws_as_a_hyphen_and_never_breaks() {
    let joined = r#"<w:r><w:t>well</w:t><w:noBreakHyphen/><w:t>known</w:t></w:r>"#;
    let items = text_items(&symbol_layout("", &p("", joined)));
    assert_eq!(items.iter().map(|it| it.text.as_str()).collect::<Vec<_>>(), ["well-known"],
        "one unbreakable item, drawn with U+002D");
    let plain = text_items(&symbol_layout("", &p("", &r("", "well-known"))));
    assert_eq!(plain.iter().map(|it| it.text.as_str()).collect::<Vec<_>>(), ["well-", "known"],
        "control: an ordinary hyphen is a break opportunity");
}

// ─── Markup Compatibility: Word 2010+ text boxes (ECMA-376 Part 3) ──────────
//
// Word writes each text box twice inside `mc:AlternateContent`: a `wps` shape
// in the `Choice` and a VML copy in the `Fallback`. The parser kept the whole
// element as an unrecognised child, so the text box's text never reached the
// page. The pin is on content, which the line-geometry oracle cannot see.

/// A paragraph whose run holds a text box written the way Word writes one:
/// `Choice` (wps, inline) with `choice_text`, `Fallback` (VML) with
/// `fallback_text`. `requires` is the Choice's `Requires` value.
fn wrapped_text_box_docx(requires: &str, choice_text: &str, fallback_text: &str) -> Vec<u8> {
    let txbx = |t: &str| format!(r#"<w:txbxContent><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:txbxContent>"#);
    let run = format!(
        r#"<w:r><mc:AlternateContent><mc:Choice Requires="{requires}"><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="1828800" cy="457200"/><wp:docPr id="1" name="Text Box 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1828800" cy="457200"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx>{}</wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></mc:Choice><mc:Fallback><w:pict><v:shape style="width:144pt;height:36pt"><v:textbox>{}</v:textbox></v:shape></w:pict></mc:Fallback></mc:AlternateContent></w:r>"#,
        txbx(choice_text),
        txbx(fallback_text),
    );
    let ns = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:v="urn:schemas-microsoft-com:vml" mc:Ignorable="wps wpg""#;
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {ns}><w:body><w:p><w:r><w:t xml:space="preserve">Before </w:t></w:r>{run}<w:r><w:t xml:space="preserve"> after</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#.to_string();
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#.to_string();
    build_docx(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document),
    ])
}

/// `wrapped_text_box_docx` whose text-box paragraph sits inside a block-level
/// content control, the way Word writes its built-in quote and sidebar boxes.
fn wrapped_text_box_in_content_control_docx(text: &str) -> Vec<u8> {
    let sdt = format!(r#"<w:sdt><w:sdtPr><w:id w:val="1"/><w:showingPlcHdr/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:sdtContent></w:sdt>"#);
    let plain = format!(r#"<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"#);
    unzip_replace(wrapped_text_box_docx("wps", text, "Fallbackbranch"), "word/document.xml", &plain, &sdt)
}

/// Rebuild `docx` with the first `from` in `part` replaced by `to`.
fn unzip_replace(docx: Vec<u8>, part: &str, from: &str, to: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(docx)).expect("zip");
    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("entry");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
        let name = entry.name().expect("name").into_owned();
        if name == part {
            let xml = String::from_utf8(bytes).expect("utf8");
            assert!(xml.contains(from), "fixture does not contain {from}");
            bytes = xml.replacen(from, to, 1).into_bytes();
        }
        parts.push((name, bytes));
    }
    let refs: Vec<(&str, Vec<u8>)> = parts.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    build_docx(&refs)
}

/// `docx` with one more part.
fn unzip_add(docx: Vec<u8>, part: &str, content: impl AsRef<[u8]>) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(docx)).expect("zip");
    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("entry");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
        parts.push((entry.name().expect("name").into_owned(), bytes));
    }
    parts.push((part.to_owned(), content.as_ref().to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = parts.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    build_docx(&refs)
}

/// How many times `word` occurs in the laid-out content.
fn occurrences(viewer: &Viewer, word: &str) -> usize {
    content_dumps(viewer).0.matches(word).count()
}

#[test]
fn a_word_2010_text_box_shows_its_text_once() {
    let v = layout(wrapped_text_box_docx("wps", "Chosenbranch", "Fallbackbranch"));
    assert_eq!(occurrences(&v, "Chosenbranch"), 1, "the understood Choice is laid out");
    assert_eq!(occurrences(&v, "Fallbackbranch"), 0, "and its Fallback is not, so nothing shows twice");
    assert_eq!(occurrences(&v, "Before"), 1, "the surrounding text is untouched");
    assert_eq!(occurrences(&v, "after"), 1);
}

#[test]
fn a_text_box_shows_paragraphs_inside_a_content_control() {
    let v = layout(wrapped_text_box_in_content_control_docx("Quotedtext"));
    assert_eq!(occurrences(&v, "Quotedtext"), 1);
}

/// The first interior line of the first inline text box on page 1:
/// (x where its text starts, baseline), box-local.
fn text_box_first_line(viewer: &Viewer) -> (f64, f64) {
    let tb = body_lines(viewer)
        .into_iter()
        .flat_map(|l| l.segments.into_iter().flat_map(|s| s.items))
        .find_map(|it| it.text_box)
        .expect("an inline text box");
    let line = tb.lines.first().expect("a laid-out line");
    (line.segments[0].x_start, line.baseline_y)
}

#[test]
fn a_text_box_places_its_text_by_its_margins_and_anchor() {
    let with_body = |body_pr: &str| {
        let docx = unzip_replace(wrapped_text_box_docx("wps", "Inner", "Fallbackbranch"), "word/document.xml", "<wps:bodyPr/>", body_pr);
        text_box_first_line(&layout(docx))
    };
    let (x_default, top) = with_body("<wps:bodyPr/>");
    assert!((x_default - 9.6).abs() < 1e-9, "default left margin is 0.1 inch: {x_default}");
    let (x_zero, top_zero) = with_body(r#"<wps:bodyPr lIns="0" tIns="0"/>"#);
    assert_eq!(x_zero, 0.0);
    assert!((top - top_zero - 4.8).abs() < 1e-6, "default top margin is 0.05 inch: {top} vs {top_zero}");
    // The box is 48 px tall; one line sits lower when centred, lowest at the bottom.
    let (_, centre) = with_body(r#"<wps:bodyPr anchor="ctr"/>"#);
    let (_, bottom) = with_body(r#"<wps:bodyPr anchor="b"/>"#);
    assert!(top < centre && centre < bottom, "{top} < {centre} < {bottom}");
    assert!(((centre - top) * 2.0 - (bottom - top)).abs() < 1e-6, "centre is halfway to bottom");
}

#[test]
fn a_choice_the_engine_cannot_draw_falls_back() {
    let v = layout(wrapped_text_box_docx("wpg", "Chosenbranch", "Fallbackbranch"));
    assert_eq!(occurrences(&v, "Chosenbranch"), 0);
    assert_eq!(occurrences(&v, "Fallbackbranch"), 1, "the VML Fallback is laid out instead");
}

// ─── A Word shape's geometry, fill and outline (§20.1.2.2.35, §20.1.4.2.19) ──

/// The theme the shape tests resolve `schemeClr` against (Office's 2013
/// colours: accent1 is 4472C4).
const SHAPE_THEME: &str = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="T"><a:themeElements><a:clrScheme name="T"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="T"><a:majorFont><a:latin typeface="Arimo"/></a:majorFont><a:minorFont><a:latin typeface="Arimo"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#;

/// The page 0 paint of a document whose first paragraph anchors one 200×150
/// px Word text box holding "Boxed." at the column's left edge, with
/// `sp_pr` in its `wps:spPr` after the `a:xfrm`, and `style` (a whole
/// `wps:style`, or nothing) after it.
fn shape_box_paint(sp_pr: &str, style: &str) -> Vec<crate::engine::displaylist::DrawCmd> {
    let ns = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;
    let (cx, cy) = (200 * 9525, 150 * 9525);
    let drawing = format!(r#"<w:r><w:drawing><wp:anchor {ns} distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapNone/><wp:docPr id="1" name="Shape 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>{sp_pr}</wps:spPr>{style}<wps:txbx><w:txbxContent><w:p><w:r><w:t>Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#);
    let body = format!("<w:p>{drawing}<w:r><w:t>Body text.</w:t></w:r></w:p>");
    let v = layout(unzip_add(numbering_docx("", "", &body), "word/theme/theme1.xml", SHAPE_THEME));
    let rec = crate::engine::displaylist::RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint page 0");
    rec.take()
}

/// One mark a recorded paint makes: a fill or a stroke (`stroke`) of the
/// current path, or a filled or stroked rectangle, with the paint (a CSS
/// colour in lower case, `gradient [stops]` or `pattern <key>`), pen width
/// and dash in force, and the path or rectangle it marks.
#[derive(Debug, Clone)]
struct Mark {
    stroke: bool,
    paint: String,
    width: f64,
    dash: Vec<f64>,
    path: Vec<crate::engine::displaylist::DrawCmd>,
}

/// Every fill and stroke `cmds` make, with the canvas state they make it in
/// (restored by `Restore` to what it was at the matching `Save`).
fn marks(cmds: &[crate::engine::displaylist::DrawCmd]) -> Vec<Mark> {
    use crate::engine::displaylist::DrawCmd as C;
    #[derive(Clone, Default)]
    struct State { fill: String, stroke: String, width: f64, dash: Vec<f64> }
    let (mut state, mut saved, mut path, mut out) = (State { width: 1.0, ..State::default() }, Vec::new(), Vec::new(), Vec::new());
    for c in cmds {
        match c {
            C::Save => saved.push(state.clone()),
            C::Restore => state = saved.pop().unwrap_or_default(),
            C::SetFillStyle(s) => state.fill = s.to_ascii_lowercase(),
            C::SetLinearGradient { stops, .. } => {
                state.fill = format!("gradient {:?}", stops.iter().map(|(p, c)| (*p, c.to_ascii_lowercase())).collect::<Vec<_>>());
            }
            C::SetPatternFill { key, .. } => state.fill = format!("pattern {}", key.to_ascii_lowercase()),
            C::SetStrokeStyle(s) => state.stroke = s.to_ascii_lowercase(),
            C::SetLineWidth(w) => state.width = *w,
            C::SetLineDash(d) => state.dash = d.clone(),
            C::ClearLineDash => state.dash.clear(),
            C::BeginPath => path.clear(),
            C::MoveTo { .. } | C::LineTo { .. } | C::Rect { .. } | C::Arc { .. } | C::ArcAnticlockwise { .. } | C::Ellipse { .. }
            | C::QuadraticCurveTo { .. } | C::BezierCurveTo { .. } | C::ClosePath => path.push(c.clone()),
            C::Fill => out.push(Mark { stroke: false, paint: state.fill.clone(), width: state.width, dash: state.dash.clone(), path: path.clone() }),
            C::Stroke => out.push(Mark { stroke: true, paint: state.stroke.clone(), width: state.width, dash: state.dash.clone(), path: path.clone() }),
            C::FillRect { .. } => out.push(Mark { stroke: false, paint: state.fill.clone(), width: state.width, dash: state.dash.clone(), path: vec![c.clone()] }),
            C::StrokeRect { .. } => out.push(Mark { stroke: true, paint: state.stroke.clone(), width: state.width, dash: state.dash.clone(), path: vec![c.clone()] }),
            _ => {}
        }
    }
    out
}

/// Whether a mark's path is curved: it holds an arc or an ellipse.
fn curved(m: &Mark) -> bool {
    use crate::engine::displaylist::DrawCmd as C;
    m.path.iter().any(|c| matches!(c, C::Ellipse { .. } | C::Arc { .. } | C::ArcAnticlockwise { .. } | C::BezierCurveTo { .. }))
}

/// A rounded rectangle text box (`prstGeom roundRect`, §20.1.9.18) strokes
/// its outline round its rounded corners, not round the square frame.
#[test]
fn a_rounded_text_box_draws_its_outline_round_its_corners() {
    let ops = shape_box_paint(r#"<a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom><a:noFill/><a:ln w="12700"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:ln>"#, "");
    let outline: Vec<Mark> = marks(&ops).into_iter().filter(|m| m.stroke && m.paint == "#c00000").collect();
    assert_eq!(outline.len(), 1, "one outline: {outline:?}");
    assert!(curved(&outline[0]), "its corners are arcs: {:?}", outline[0].path);
    assert_px(outline[0].width, 12_700.0 / 9_525.0, "1 pt");
}

/// A linear gradient fill (`a:gradFill`, §20.1.8.33) keeps every stop, in
/// position order, across the box.
#[test]
fn a_gradient_text_box_fills_with_every_stop() {
    let grad = r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="50000"><a:schemeClr val="accent1"/></a:gs><a:gs pos="100000"><a:srgbClr val="00FF00"/></a:gs></a:gsLst><a:lin ang="5400000" scaled="0"/></a:gradFill>"#;
    let fills: Vec<String> = marks(&shape_box_paint(grad, "")).into_iter().filter(|m| !m.stroke).map(|m| m.paint).collect();
    let want = format!("gradient {:?}", [(0.0, "#ff0000"), (0.5, "#4472c4"), (1.0, "#00ff00")].map(|(p, c)| (p, c.to_string())).to_vec());
    assert!(fills.contains(&want), "the box fills with all three stops: {fills:?}");
}

/// A pattern fill (`a:pattFill`, §20.1.8.47) fills the box with its tile in
/// its two colours.
#[test]
fn a_pattern_text_box_fills_with_its_pattern() {
    let patt = r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:pattFill prst="pct5"><a:fgClr><a:srgbClr val="FF0000"/></a:fgClr><a:bgClr><a:srgbClr val="FFFFFF"/></a:bgClr></a:pattFill>"#;
    let fills: Vec<String> = marks(&shape_box_paint(patt, "")).into_iter().filter(|m| !m.stroke).map(|m| m.paint).collect();
    assert!(fills.contains(&"pattern pct5|#ff0000|#ffffff".to_string()), "the box fills with the pct5 tile: {fills:?}");
}

/// A dashed outline (`a:prstDash`, §20.1.10.48) strokes its dash, in
/// multiples of its width, and leaves the next stroke solid.
#[test]
fn a_dashed_text_box_outline_strokes_its_dash() {
    let ops = shape_box_paint(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill><a:ln w="19050"><a:solidFill><a:srgbClr val="00B050"/></a:solidFill><a:prstDash val="dash"/></a:ln>"#, "");
    let all = marks(&ops);
    let outline: Vec<&Mark> = all.iter().filter(|m| m.stroke && m.paint == "#00b050").collect();
    assert_eq!(outline.len(), 1, "one outline: {all:?}");
    let pen = 19_050.0 / 9_525.0;
    assert_eq!(outline[0].dash, vec![4.0 * pen, 3.0 * pen], "dash is 4 on, 3 off, in pen widths");
    let after = all.iter().skip_while(|m| !(m.stroke && m.paint == "#00b050")).skip(1);
    assert!(after.clone().all(|m| m.dash.is_empty()), "the dash is cleared after: {:?}", after.collect::<Vec<_>>());
}

/// A text box in a preset other than a rectangle (`prstGeom triangle`,
/// §20.1.9.18) fills and outlines that silhouette.
#[test]
fn a_text_box_in_a_triangle_fills_and_outlines_the_triangle() {
    let ops = shape_box_paint(r#"<a:prstGeom prst="triangle"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FFC000"/></a:solidFill><a:ln w="9525"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln>"#, "");
    use crate::engine::displaylist::DrawCmd as C;
    let all = marks(&ops);
    let triangle = |m: &&Mark| {
        let corners = m.path.iter().filter(|c| matches!(c, C::MoveTo { .. } | C::LineTo { .. })).count();
        corners == 3 && m.path.iter().any(|c| matches!(c, C::ClosePath))
    };
    assert!(all.iter().filter(|m| !m.stroke && m.paint == "#ffc000").any(|m| triangle(&m)), "filled as a triangle: {all:?}");
    assert!(all.iter().filter(|m| m.stroke && m.paint == "#000000").any(|m| triangle(&m)), "outlined as a triangle: {all:?}");
}

/// Word's Insert > Shapes oval with text: no fill or line of its own, its
/// style's references (§20.1.4.2.19) give it an accent1 fill and an accent1
/// line shaded by half, at the theme's second line width, on the ellipse.
#[test]
fn a_styled_oval_takes_its_theme_colours_on_the_oval() {
    let style = r#"<wps:style><a:lnRef idx="2"><a:schemeClr val="accent1"><a:shade val="50000"/></a:schemeClr></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="minor"><a:schemeClr val="lt1"/></a:fontRef></wps:style>"#;
    let all = marks(&shape_box_paint(r#"<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>"#, style));
    let shaded = crate::engine::color::apply_color_transforms("#4472C4", &[crate::engine::color::DmlTransform::Shade(0.5)]).0.to_ascii_lowercase();
    assert!(all.iter().any(|m| !m.stroke && m.paint == "#4472c4" && curved(m)), "accent1 fills the oval: {all:?}");
    let line = all.iter().find(|m| m.stroke && m.paint == shaded).unwrap_or_else(|| panic!("a {shaded} outline: {all:?}"));
    assert!(curved(line), "the outline is the oval: {line:?}");
    assert_px(line.width, 12_700.0 / 9_525.0, "lnRef 2 is the theme's 1 pt line");
}

// ─── A Word shape with no text (§20.4.2.3, §20.4.2.8) ──────────────────────

/// The run of a Word shape that holds no text (a `wps:wsp` with no
/// `wps:txbx`), `w` by `h` px: `xfrm` the attributes of its `a:xfrm`,
/// `sp_pr` the rest of its `wps:spPr` (geometry, fill, line) and `after` what
/// follows the `wps:spPr` before its `wps:bodyPr` (a `wps:style`, or
/// nothing). Inline when `wrap` is `None`; else anchored at the column's left
/// edge and its paragraph's top, `wrap` its wrap element.
fn bare_shape(wrap: Option<&str>, (w, h): (i64, i64), xfrm: &str, sp_pr: &str, after: &str) -> String {
    let ns = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;
    let (cx, cy) = (w * 9525, h * 9525);
    let graphic = format!(r#"<wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>{}<wp:docPr id="9" name="Shape 9"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr/><wps:spPr><a:xfrm {xfrm}><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>{sp_pr}</wps:spPr>{after}<wps:bodyPr/></wps:wsp></a:graphicData></a:graphic>"#,
        wrap.unwrap_or(""));
    match wrap {
        None => format!(r#"<w:r><w:drawing><wp:inline {ns} distT="0" distB="0" distL="0" distR="0">{graphic}</wp:inline></w:drawing></w:r>"#),
        Some(_) => format!(r#"<w:r><w:drawing><wp:anchor {ns} distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>{graphic}</wp:anchor></w:drawing></w:r>"#),
    }
}

/// A rectangle filled in `hex` with no line, for [`bare_shape`].
fn filled_rect(hex: &str) -> String {
    format!(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="{hex}"/></a:solidFill><a:ln><a:noFill/></a:ln>"#)
}

/// A document of `body` with the shape tests' theme ([`SHAPE_THEME`]).
fn shape_docx(body: &str) -> Vec<u8> {
    unzip_add(numbering_docx("", "", body), "word/theme/theme1.xml", SHAPE_THEME)
}

/// One fill or stroke a recorded paint makes, where it lands on the page:
/// whether it strokes, its paint (a CSS colour in lower case), its pen width,
/// and the points of its path (each `MoveTo` and `LineTo`, and each curve's
/// end) or the corners of its rectangle, each under the canvas transform in
/// force when it was added.
#[derive(Debug)]
struct LandedMark {
    stroke: bool,
    paint: String,
    width: f64,
    points: Vec<(f64, f64)>,
}

/// Every fill and stroke `cmds` make, landed on the page ([`LandedMark`]).
fn landed_marks(cmds: &[crate::engine::displaylist::DrawCmd]) -> Vec<LandedMark> {
    use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd as C};
    #[derive(Clone)]
    struct State { fill: String, stroke: String, width: f64 }
    let (mut state, mut saved) = (State { fill: String::new(), stroke: String::new(), width: 1.0 }, Vec::new());
    let (mut points, mut out) = (Vec::new(), Vec::new());
    for (c, m) in transform_at_each_cmd(cmds) {
        let corners = |x: f64, y: f64, w: f64, h: f64| [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|pt| landed(&m, pt)).to_vec();
        match c {
            C::Save => saved.push(state.clone()),
            C::Restore => state = saved.pop().unwrap_or_else(|| state.clone()),
            C::SetFillStyle(s) => state.fill = s.to_ascii_lowercase(),
            C::SetStrokeStyle(s) => state.stroke = s.to_ascii_lowercase(),
            C::SetLineWidth(w) => state.width = *w,
            C::BeginPath => points.clear(),
            C::MoveTo { x, y } | C::LineTo { x, y } | C::QuadraticCurveTo { x, y, .. } | C::BezierCurveTo { x, y, .. } => points.push(landed(&m, (*x, *y))),
            C::Rect { x, y, w, h } => points.extend(corners(*x, *y, *w, *h)),
            C::Fill | C::Stroke => out.push(LandedMark {
                stroke: matches!(c, C::Stroke),
                paint: if matches!(c, C::Stroke) { state.stroke.clone() } else { state.fill.clone() },
                width: state.width,
                points: points.clone(),
            }),
            C::FillRect { x, y, w, h } => out.push(LandedMark { stroke: false, paint: state.fill.clone(), width: state.width, points: corners(*x, *y, *w, *h) }),
            C::StrokeRect { x, y, w, h } => out.push(LandedMark { stroke: true, paint: state.stroke.clone(), width: state.width, points: corners(*x, *y, *w, *h) }),
            _ => {}
        }
    }
    out
}

/// The one mark of page 0 of `v` that strokes (`stroke`) or fills in `paint`.
fn the_mark(v: &Viewer, stroke: bool, paint: &str) -> LandedMark {
    let mut marks: Vec<LandedMark> = landed_marks(&page_ops(v, 0, None)).into_iter().filter(|m| m.stroke == stroke && m.paint == paint).collect();
    assert_eq!(marks.len(), 1, "one {} in {paint}: {marks:?}", if stroke { "stroke" } else { "fill" });
    marks.remove(0)
}

/// The upright box holding `points`.
fn bounds_of(points: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &(x, y) in points {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    (x0, y0, x1 - x0, y1 - y0)
}

/// Whether two point lists agree to within 1e-6 px.
fn same_points(got: &[(f64, f64)], want: &[(f64, f64)]) -> bool {
    got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6)
}

/// The left and right edges of the first item of `line` whose text holds
/// `word`.
fn word_span(line: &PagedLine, word: &str) -> (f64, f64) {
    let items = line_item_positions(line);
    let &(_, x, w) = items.iter().find(|(t, _, _)| t.contains(word)).unwrap_or_else(|| panic!("no {word:?} in {items:?}"));
    (x, x + w)
}

/// The one body line of `v`.
fn only_line(v: &Viewer) -> PagedLine {
    let lines = body_lines(v);
    assert_eq!(lines.len(), 1, "one line");
    lines[0].clone()
}

/// An inline shape with no text takes its extent in its line exactly as a
/// picture does (§20.4.2.8; measured in Word, where a 1 in shape sets its
/// line's height as a 1 in picture does), and is drawn there.
#[test]
fn an_inline_shape_without_text_takes_its_extent_in_its_line() {
    let body = |shape: &str| p("", &format!("{}{shape}{}", r("", "Lorem "), r("", " ipsum")));
    let plain = only_line(&layout(shape_docx(&body(""))));
    let v = layout(shape_docx(&body(&bare_shape(None, (96, 96), "", &filled_rect("C00000"), ""))));
    let line = only_line(&v);
    assert!(line.line_height >= 96.0, "the line is as tall as the shape: {}", line.line_height);
    assert_px(word_span(&line, "ipsum").0 - word_span(&plain, "ipsum").0, 96.0, "the shape takes its width");
    let (x, _, w, h) = bounds_of(&the_mark(&v, false, "#c00000").points);
    assert_px(x, word_span(&line, "Lorem").1, "drawn where it stands in the line, after Lorem");
    assert_px(w, 96.0, "drawn its width");
    assert_px(h, 96.0, "drawn its height");
}

/// An inline line, a shape whose extent has no height, adds no height to its
/// line but takes its width, as a picture as wide does (measured in Word: a
/// 4 in line in each of 40 lines added under 0.09 pt a line).
#[test]
fn an_inline_line_adds_no_height_but_takes_its_width() {
    let line_props = r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="12700"><a:solidFill><a:srgbClr val="0070C0"/></a:solidFill></a:ln>"#;
    let body = |shape: &str| p("", &format!("{}{shape}{}", r("", "Lorem "), r("", " ipsum")));
    let plain = only_line(&layout(shape_docx(&body(""))));
    let v = layout(shape_docx(&body(&bare_shape(None, (384, 0), "", line_props, ""))));
    let line = only_line(&v);
    assert_px(line.line_height, plain.line_height, "the line adds no height");
    assert_px(word_span(&line, "ipsum").0 - word_span(&plain, "ipsum").0, 384.0, "it takes its width");
    let (x, _, w, h) = bounds_of(&the_mark(&v, true, "#0070c0").points);
    assert_px(x, word_span(&line, "Lorem").1, "drawn where it stands, after Lorem");
    assert_px(w, 384.0, "drawn its length");
    assert_px(h, 0.0, "level");
}

/// An anchored shape with no text keeps text out of its box as a text box
/// does when it wraps square (§20.4.2.17), and keeps nothing out with no
/// wrapping (§20.4.2.15). Both measured in Word.
#[test]
fn a_square_wrapped_shape_without_text_keeps_text_beside_it() {
    let text = "Text beside the shape ".repeat(80);
    let body = |wrap: &str| p("", &format!("{}{}", bare_shape(Some(wrap), (200, 300), "", &filled_rect("C00000"), ""), r("", text.trim_end())));
    let none = layout(shape_docx(&body("<wp:wrapNone/>")));
    let square = layout(shape_docx(&body(r#"<wp:wrapSquare wrapText="bothSides"/>"#)));
    let left = body_lines(&none)[0].content_left;
    for l in body_lines(&none).iter().take(3) {
        assert_px(l.segments[0].x_start, left, "wrapNone keeps no text out");
    }
    for l in body_lines(&square).iter().take(3) {
        assert!(l.segments[0].x_start >= left + 200.0 - 0.01, "wrapSquare keeps the text beside the shape: {}", l.segments[0].x_start);
    }
    assert_eq!(the_mark(&square, false, "#c00000").points.len(), 4, "the shape is drawn");
}

/// The points of a shape-local path, each `MoveTo` and `LineTo` and each
/// curve's end, moved to the frame at `(x, y)`.
fn path_points(cmds: &[crate::engine::geom::PathCmd], (x, y): (f64, f64)) -> Vec<(f64, f64)> {
    use crate::engine::geom::PathCmd as P;
    cmds.iter().filter_map(|c| match *c {
        P::MoveTo { x: px, y: py } | P::LineTo { x: px, y: py } | P::Cubic { x: px, y: py, .. } | P::Quad { x: px, y: py, .. } => Some((x + px, y + py)),
        _ => None,
    }).collect()
}

/// Where page 0 of `v` places its one floating shape: its frame's top-left.
fn shape_at(v: &Viewer) -> (f64, f64) {
    let pages = v.pages.borrow();
    assert_eq!(pages[0].positioned_text_boxes.len(), 1, "one shape is placed");
    (pages[0].positioned_text_boxes[0].x, pages[0].positioned_text_boxes[0].y)
}

/// A shape with no text fills and outlines its preset's silhouette
/// (§20.1.9.18): a block arrow, and a callout with its tail.
#[test]
fn a_shape_without_text_draws_its_preset_geometry() {
    for preset in ["rightArrow", "wedgeRectCallout"] {
        let sp = format!(r#"<a:prstGeom prst="{preset}"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FFC000"/></a:solidFill><a:ln w="9525"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln>"#);
        let v = layout(shape_docx(&p("", &bare_shape(Some("<wp:wrapNone/>"), (200, 100), "", &sp, ""))));
        let fill = the_mark(&v, false, "#ffc000");
        let outline = the_mark(&v, true, "#000000");
        let want = path_points(&crate::engine::geom::preset_path(preset, 200.0, 100.0, &[]).expect("a tier-1 preset"), shape_at(&v));
        assert!(same_points(&fill.points, &want), "{preset}: filled as the preset: {:?}, want {want:?}", fill.points);
        assert!(same_points(&outline.points, &want), "{preset}: outlined as the preset: {:?}", outline.points);
    }
}

/// A shape's hand-drawn geometry (`a:custGeom`, §20.1.9.8) fills its path,
/// scaled from the path's own size to the frame.
#[test]
fn a_freeform_shape_without_text_draws_its_path() {
    let cust = r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="100"/></a:moveTo><a:lnTo><a:pt x="50" y="0"/></a:lnTo><a:lnTo><a:pt x="100" y="100"/></a:lnTo><a:close/></a:path></a:pathLst></a:custGeom><a:solidFill><a:srgbClr val="00B050"/></a:solidFill>"#;
    let v = layout(shape_docx(&p("", &bare_shape(Some("<wp:wrapNone/>"), (200, 100), "", cust, ""))));
    let (x, y) = shape_at(&v);
    let fill = the_mark(&v, false, "#00b050");
    assert!(same_points(&fill.points, &[(x, y + 100.0), (x + 100.0, y), (x + 200.0, y + 100.0)]), "the path at the frame: {:?}", fill.points);
}

/// A line's `a:tailEnd` (§20.1.8.57) draws an arrowhead in the line's colour
/// whose tip is the line's end, pointing on along it: a straight connector
/// as drawn, flipped (`flipV`, its end then the frame's top right), and a
/// hand-drawn open path.
#[test]
fn a_line_with_a_tail_end_draws_an_arrowhead_at_its_end() {
    let ln = r#"<a:ln w="12700"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill><a:tailEnd type="triangle"/></a:ln>"#;
    let connector = format!(r#"<a:prstGeom prst="straightConnector1"><a:avLst/></a:prstGeom><a:noFill/>{ln}"#);
    let freeform = format!(r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="21600" h="21600"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="21600" y="21600"/></a:lnTo></a:path></a:pathLst></a:custGeom><a:noFill/>{ln}"#);
    for (what, xfrm, sp, end) in [
        ("as drawn", "", &connector, (200.0, 100.0)),
        ("flipped", r#"flipV="1""#, &connector, (200.0, 0.0)),
        ("a freeform", "", &freeform, (200.0, 100.0)),
    ] {
        let v = layout(shape_docx(&p("", &bare_shape(Some("<wp:wrapNone/>"), (200, 100), xfrm, sp, ""))));
        let (x, y) = shape_at(&v);
        let tail = (x + end.0, y + end.1);
        let line = the_mark(&v, true, "#ff0000");
        assert_px(line.width, 12_700.0 / 9_525.0, &format!("{what}: a 1 pt line"));
        let last = *line.points.last().expect("a line");
        assert!((last.0 - tail.0).abs() < 1e-6 && (last.1 - tail.1).abs() < 1e-6, "{what}: the line ends at {tail:?}: {:?}", line.points);
        let head = the_mark(&v, false, "#ff0000");
        assert_eq!(head.points.len(), 3, "{what}: a triangle: {:?}", head.points);
        let tip = head.points[0];
        assert!((tip.0 - tail.0).abs() < 1e-6 && (tip.1 - tail.1).abs() < 1e-6, "{what}: its tip is the line's end: {:?}", head.points);
        // Its base lies back along the line, toward the line's start.
        let start = line.points[0];
        let along = |pt: (f64, f64)| (pt.0 - tail.0) * (start.0 - tail.0) + (pt.1 - tail.1) * (start.1 - tail.1);
        assert!(along(head.points[1]) > 0.0 && along(head.points[2]) > 0.0, "{what}: it points along the line: {:?}", head.points);
    }
}

/// The canvas transform in force at `ops[at]`.
fn transform_before(ops: &[crate::engine::displaylist::DrawCmd], at: usize) -> crate::engine::displaylist::Matrix {
    crate::engine::displaylist::transform_at_each_cmd(ops)[at].1
}

/// A shape filled with a picture (`a:blipFill`, §20.1.8.14) draws its
/// picture once, cropped by its `a:srcRect` (§20.1.8.55), inside its
/// silhouette: not as a separate picture stretched over its frame.
#[test]
fn a_picture_filled_shape_draws_its_picture_inside_its_silhouette_once() {
    use crate::engine::displaylist::DrawCmd as C;
    let sp = r#"<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom><a:blipFill><a:blip r:embed="rId40"/><a:srcRect l="25000" r="25000"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#;
    let v = layout(unzip_add(picture_docx(&p("", &bare_shape(Some("<wp:wrapNone/>"), (200, 100), "", sp, ""))), "word/theme/theme1.xml", SHAPE_THEME));
    let ops = page_ops(&v, 0, None);
    let draws: Vec<usize> = ops.iter().enumerate()
        .filter(|(_, c)| matches!(c, C::DrawImage { key, .. } | C::DrawImageCrop { key, .. } if key == "rId40"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(draws.len(), 1, "the picture is drawn once: {ops:?}");
    let (x, y) = shape_at(&v);
    let C::DrawImageCrop { sx, sw, dx, dy, dw, dh, .. } = ops[draws[0]] else { panic!("drawn cropped: {:?}", ops[draws[0]]) };
    assert_eq!((sx, sw), (0.25, 0.5), "the middle half of the bitmap");
    let (left, top) = crate::engine::displaylist::landed(&transform_before(&ops, draws[0]), (dx, dy));
    assert!((left - x).abs() < 1e-6 && (top - y).abs() < 1e-6 && (dw, dh) == (200.0, 100.0), "over the frame: {:?}", ops[draws[0]]);
    // Clipped to the ellipse, a clip still in force when it draws.
    let clip = ops[..draws[0]].iter().rposition(|c| matches!(c, C::Clip)).expect("a clip before the picture");
    let path_start = ops[..clip].iter().rposition(|c| matches!(c, C::BeginPath)).expect("its path");
    assert!(ops[path_start..clip].iter().any(|c| matches!(c, C::Ellipse { .. })), "the clip is the ellipse: {:?}", &ops[path_start..clip]);
    let mut depth = 0i32;
    for c in &ops[clip..draws[0]] {
        depth += match c { C::Save => 1, C::Restore => -1, _ => 0 };
        assert!(depth >= 0, "the clip is restored away before the picture draws");
    }
}

/// A shape with no text in a header is drawn on every page whose header it
/// is in, as a header's text box is.
#[test]
fn a_header_shape_without_text_draws_on_every_page() {
    let shape = bare_shape(Some("<wp:wrapNone/>"), (100, 20), "", &filled_rect("7030A0"), "");
    let v = layout(band_docx(&p("", &shape), "<w:p/>", &n_pages(2), ""));
    for page in 0..2 {
        let fills: Vec<LandedMark> = landed_marks(&page_ops(&v, page, None)).into_iter().filter(|m| !m.stroke && m.paint == "#7030a0").collect();
        assert_eq!(fills.len(), 1, "page {page}: the header's shape is drawn: {fills:?}");
    }
}

/// A shape with no text is drawn where a text box would be: floating in a
/// table cell, and set in a text box's own text.
#[test]
fn a_shape_without_text_in_a_cell_or_a_text_box_is_drawn() {
    let cell = format!(r#"<w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="6000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="6000" w:type="dxa"/></w:tcPr>{}</w:tc></w:tr></w:tbl><w:p/>"#,
        p("", &format!("{}{}", bare_shape(Some("<wp:wrapNone/>"), (50, 20), "", &filled_rect("7030A0"), ""), r("", "In a cell"))));
    let v = layout(shape_docx(&cell));
    assert_px(bounds_of(&the_mark(&v, false, "#7030a0").points).2, 50.0, "the shape in the cell");
    let in_box = story_box_docx("", "", NO_INSETS, &p("", &format!("{}{}", r("", "In a box "), bare_shape(None, (50, 20), "", &filled_rect("00B0F0"), ""))));
    let v = layout(unzip_add(in_box, "word/theme/theme1.xml", SHAPE_THEME));
    assert_px(bounds_of(&the_mark(&v, false, "#00b0f0").points).2, 50.0, "the shape in the text box");
}

/// A hidden shape (`wp:docPr@hidden`, §20.4.2.5) is neither placed nor
/// drawn.
#[test]
fn a_hidden_shape_without_text_is_not_drawn() {
    let shape = bare_shape(Some("<wp:wrapNone/>"), (100, 20), "", &filled_rect("7030A0"), "")
        .replace(r#"name="Shape 9"/>"#, r#"name="Shape 9" hidden="1"/>"#);
    let v = layout(shape_docx(&p("", &format!("{shape}{}", r("", "Text")))));
    assert!(v.pages.borrow()[0].positioned_text_boxes.is_empty(), "not placed");
    assert!(!landed_marks(&page_ops(&v, 0, None)).iter().any(|m| m.paint == "#7030a0"), "not drawn");
}

/// A text box that continues a linked story (`wps:linkedTxbx`, §20.4.2.34)
/// holds no `w:txbxContent` of its own; it still draws its frame.
#[test]
fn a_linked_text_box_continuation_draws_its_frame() {
    let sp = r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FFFF00"/></a:solidFill><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln>"#;
    let v = layout(shape_docx(&p("", &bare_shape(Some("<wp:wrapNone/>"), (200, 100), "", sp, r#"<wps:linkedTxbx id="1" seq="1"/>"#))));
    assert_px(bounds_of(&the_mark(&v, false, "#ffff00").points).2, 200.0, "its fill");
    assert_px(bounds_of(&the_mark(&v, true, "#000000").points).2, 200.0, "its outline");
}

/// A windowed paint keeps a level line when the window's edge cuts its
/// stroke: the frame has no height, and the half of the pen that reaches
/// into the window is drawn.
#[test]
fn a_level_line_is_drawn_in_a_window_its_stroke_reaches() {
    let ln = r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="38100"><a:solidFill><a:srgbClr val="0070C0"/></a:solidFill></a:ln>"#;
    let v = layout(shape_docx(&p("", &format!("{}{}", bare_shape(Some("<wp:wrapNone/>"), (300, 0), "", ln, ""), r("", "Text")))));
    let (_, y) = shape_at(&v);
    // The pen is 4 px wide: the stroke reaches 2 px below the frame.
    let window = crate::cull::Rect { x0: 0.0, y0: y + 1.0, x1: 816.0, y1: 1056.0 };
    let strokes = landed_marks(&page_ops(&v, 0, Some(&window))).into_iter().filter(|m| m.stroke && m.paint == "#0070c0").count();
    assert_eq!(strokes, 1, "the line is drawn in the window");
}

/// The body lines of `v` whose items include one `is` picks, and where in
/// its line that item stands: `(line index, item index)`.
fn object_places(v: &Viewer, is: impl Fn(&super::wml::linebreak::Item) -> bool) -> Vec<(usize, usize)> {
    body_lines(v).iter().enumerate()
        .flat_map(|(li, l)| l.segments.iter().flat_map(|s| &s.items).enumerate().filter(|(_, it)| is(it)).map(move |(ii, _)| (li, ii)))
        .collect()
}

/// An inline object too wide for what is left of its line starts the next
/// line, whole, as a picture does (§17.3.1; measured in Word for a shape
/// with no text: a line as wide as the text pushes the words after it to the
/// next line, as a picture does). A shape, a text box and an equation carry
/// no text of their own, and each was dropped at the wrap as if it were a
/// space.
#[test]
fn an_inline_object_too_wide_for_its_line_starts_the_next_one() {
    let words = r("", &"word ".repeat(15));
    let after = r("", " after");
    let shape = layout(shape_docx(&p("", &format!("{words}{}{after}", bare_shape(None, (500, 20), "", &filled_rect("C00000"), "")))));
    let boxed = layout(shape_docx(&p("", &format!("{words}{}{after}", story_box_drawing(false, NO_INSETS, &p("", &r("", "Boxed")))))));
    let equation = r#"<m:oMath><m:r><m:t>abcdefghijklmnopqrstuvwxyz</m:t></m:r></m:oMath>"#;
    let math = layout(math_docx(&p("", &format!("{words}{equation}{after}"))));
    let placed = [
        ("a shape", object_places(&shape, |it| it.text_box.is_some())),
        ("a text box", object_places(&boxed, |it| it.text_box.is_some())),
        ("an equation", object_places(&math, |it| it.math.is_some())),
    ];
    assert_eq!(placed, [("a shape", vec![(1, 0)]), ("a text box", vec![(1, 0)]), ("an equation", vec![(1, 0)])], "each starts the second line");
    assert_px(bounds_of(&the_mark(&shape, false, "#c00000").points).2, 500.0, "the shape is drawn");
    assert_eq!(occurrences(&boxed, "Boxed"), 1, "the text box's text is laid out");
}

// ─── A text box's story (`w:txbxContent`, §20.4.2.38) ───────────────────────

/// The `wps:bodyPr` attributes of a box with no inner margins.
const NO_INSETS: &str = r#"lIns="0" tIns="0" rIns="0" bIns="0""#;

/// The `wp:anchor` (`anchored`) or `wp:inline` drawing of a 200×150 px text
/// box holding `story`, its `w:txbxContent` children, with `body_pr` as its
/// `wps:bodyPr` attributes. An anchored one sits at the column's left edge
/// and its paragraph's top and wraps no text.
fn story_box_drawing(anchored: bool, body_pr: &str, story: &str) -> String {
    let ns = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;
    let (cx, cy) = (200 * 9525, 150 * 9525);
    let graphic = format!(r#"<wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>{}<wp:docPr id="1" name="Text Box 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent>{story}</w:txbxContent></wps:txbx><wps:bodyPr {body_pr}/></wps:wsp></a:graphicData></a:graphic>"#,
        if anchored { "<wp:wrapNone/>" } else { "" });
    if anchored {
        format!(r#"<w:r><w:drawing><wp:anchor {ns} distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>{graphic}</wp:anchor></w:drawing></w:r>"#)
    } else {
        format!(r#"<w:r><w:drawing><wp:inline {ns} distT="0" distB="0" distL="0" distR="0">{graphic}</wp:inline></w:drawing></w:r>"#)
    }
}

/// A document whose first paragraph anchors the [`story_box_drawing`] box,
/// with `styles` and `numbering` in its styles and numbering parts.
fn story_box_docx(styles: &str, numbering: &str, body_pr: &str, story: &str) -> Vec<u8> {
    let body = format!(r#"<w:p>{}<w:r><w:t>Body text.</w:t></w:r></w:p>"#, story_box_drawing(true, body_pr, story));
    numbering_docx(styles, numbering, &body)
}

/// The one text box page 0 of `docx` places.
fn story_box(docx: Vec<u8>) -> PositionedTextBox {
    let v = layout(docx);
    let pages = v.pages.borrow();
    assert_eq!(pages[0].positioned_text_boxes.len(), 1, "one box is placed");
    pages[0].positioned_text_boxes[0].clone()
}

/// Where a line's text starts and ends, box-local.
fn line_span(l: &PagedLine) -> (f64, f64) {
    let start = l.segments[0].x_start;
    (start, start + l.segments.iter().flat_map(|s| &s.items).map(|i| i.width).sum::<f64>())
}

/// A box's paragraphs are aligned between its inner margins (§17.3.1.13):
/// a centred line is centred between them, a right-aligned one ends at the
/// right one.
#[test]
fn a_text_box_aligns_its_paragraphs_between_its_margins() {
    let jc = |val: &str, text: &str| p(&format!(r#"<w:jc w:val="{val}"/>"#), &r("", text));
    let story = format!("{}{}{}", jc("left", "Left"), jc("center", "Centred"), jc("right", "Right"));
    // 20 px on the left, 10 px on the right.
    let tb = story_box(story_box_docx("", "", r#"lIns="190500" rIns="95250""#, &story));
    let (left, right) = (20.0, 200.0 - 10.0);
    let [l, c, rt] = &tb.lines[..] else { panic!("three lines: {}", tb.lines.len()) };
    assert_px(line_span(l).0, left, "a left-aligned line starts at the left margin");
    let (start, end) = line_span(c);
    assert_px((start + end) / 2.0, (left + right) / 2.0, "a centred line is centred between the margins");
    assert_px(line_span(rt).1, right, "a right-aligned line ends at the right margin");
}

/// A first-line indent moves only a paragraph's first line, after its left
/// indent (§17.3.1.12).
#[test]
fn a_text_box_indents_a_paragraphs_first_line() {
    let ind = r#"<w:ind w:left="240" w:firstLine="480"/>"#; // 16 px, then 32 px more
    let tb = story_box(story_box_docx("", "", NO_INSETS, &p(ind, &r("", &"Words in a box ".repeat(8)))));
    assert!(tb.lines.len() >= 2, "the paragraph wraps: {} lines", tb.lines.len());
    assert_px(line_span(&tb.lines[0]).0, 16.0 + 32.0, "the first line");
    assert_px(line_span(&tb.lines[1]).0, 16.0, "the next line");
}

/// A justified paragraph's lines fill the box between its margins, all but
/// the last (§17.3.1.13 `both`).
#[test]
fn a_justified_line_in_a_text_box_fills_its_width() {
    let story = p(r#"<w:jc w:val="both"/>"#, &r("", &"Words in a box ".repeat(12)));
    let tb = story_box(story_box_docx("", "", "", &story));
    let (left, right) = (9.6, 200.0 - 9.6);
    let (last, filled) = tb.lines.split_last().expect("lines");
    assert!(filled.len() >= 2, "the paragraph wraps: {} lines", tb.lines.len());
    for l in filled {
        let (start, end) = line_span(l);
        assert_px(start, left, "a justified line starts at the left margin");
        assert_px(end, right, "and ends at the right one");
    }
    assert!(line_span(last).1 < right - 1.0, "the last line is not stretched");
}

/// Word applies a box's first paragraph's space-before at the top of the box,
/// as it does at the top of a header (measured in Word 16.109: 24 pt on
/// screen).
#[test]
fn a_text_box_keeps_its_first_paragraphs_space_before() {
    let baseline = |ppr: &str| story_box(story_box_docx("", "", NO_INSETS, &p(ppr, &r("", "First")))).lines[0].baseline_y;
    assert_px(baseline(r#"<w:spacing w:before="480"/>"#) - baseline(""), 32.0, "24 pt of space-before");
}

/// Two paragraphs of one style with contextual spacing have no space between
/// them in a box, as in the body (§17.3.1.9); without it they keep the
/// larger of the first's space-after and the second's space-before
/// (§17.3.1.33).
#[test]
fn a_text_box_drops_contextual_spacing_between_paragraphs_of_one_style() {
    let style = |contextual: &str| format!(r#"<w:style w:type="paragraph" w:styleId="Boxed"><w:name w:val="Boxed"/><w:pPr>{contextual}<w:spacing w:before="240" w:after="480"/></w:pPr></w:style>"#);
    let pitch = |contextual: &str| {
        let para = p(r#"<w:pStyle w:val="Boxed"/>"#, &r("", "Same"));
        let tb = story_box(story_box_docx(&style(contextual), "", NO_INSETS, &format!("{para}{para}")));
        let [a, b] = &tb.lines[..] else { panic!("two lines: {}", tb.lines.len()) };
        (b.baseline_y - a.baseline_y, a.line_height)
    };
    let (contextual, line) = pitch("<w:contextualSpacing/>");
    assert_px(contextual, line, "no space between the paragraphs");
    let (spaced, line) = pitch("");
    assert_px(spaced, line + 32.0, "the larger spacing, 24 pt after");
}

/// A numbered paragraph in a box keeps its list marker (§17.9), hanging
/// left of its text.
#[test]
fn a_text_box_keeps_its_list_markers() {
    let numbering = r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#;
    let item = |text: &str| p(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#, &r("", text));
    let tb = story_box(story_box_docx("", numbering, NO_INSETS, &format!("{}{}", item("One"), item("Two"))));
    let markers: Vec<String> = tb.lines.iter().map(|l| l.segments[0].items[0].text.clone()).collect();
    assert_eq!(markers, ["1.", "2."]);
    assert_px(line_span(&tb.lines[0]).0, 24.0, "the marker hangs 24 px left of the text at 48 px");
}

/// A two-row, three-column table with single blue borders round and between
/// its cells, the first cell shaded red, then `after`.
fn box_table(after: &str) -> String {
    let cell = |shade: &str, text: &str| format!(r#"<w:tc><w:tcPr><w:tcW w:w="800" w:type="dxa"/>{shade}</w:tcPr>{}</w:tc>"#, p("", &r("", text)));
    let red = r#"<w:shd w:val="clear" w:color="auto" w:fill="FF0000"/>"#;
    let edges: String = ["top", "left", "bottom", "right", "insideH", "insideV"].iter()
        .map(|e| format!(r#"<w:{e} w:val="single" w:sz="8" w:color="0000FF"/>"#)).collect();
    format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="2400" w:type="dxa"/><w:tblBorders>{edges}</w:tblBorders></w:tblPr><w:tblGrid><w:gridCol w:w="800"/><w:gridCol w:w="800"/><w:gridCol w:w="800"/></w:tblGrid><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr></w:tbl>{after}"#,
        cell(red, "A1"), cell("", "A2"), cell("", "A3"), cell("", "B1"), cell("", "B2"), cell("", "B3"),
    )
}

/// A table in a box is laid out at the box's inner width and placed below
/// the paragraph before it, as rows of cells with their borders and shading
/// (§17.4), which the box paints inside itself.
#[test]
fn a_text_box_lays_out_its_tables() {
    let story = format!("{}{}", p("", &r("", "Title")), box_table(&p("", &r("", "After"))));
    let v = layout(story_box_docx("", "", "", &story));
    let tb = v.pages.borrow()[0].positioned_text_boxes[0].clone();
    let texts: Vec<Vec<String>> = tb.rows.iter().map(|row| row.cells.iter().map(|c| c.lines.iter().map(line_text).collect()).collect()).collect();
    assert_eq!(texts, [["A1", "A2", "A3"], ["B1", "B2", "B3"]], "two rows of three cells");
    let [title, after] = &tb.lines[..] else { panic!("two lines: {}", tb.lines.len()) };
    let (first, second) = (&tb.rows[0], &tb.rows[1]);
    assert_px(first.cells[0].x, 9.6, "the table starts at the left margin");
    assert!(first.y_top > title.baseline_y, "the table is below the title");
    assert_px(second.y_top, first.y_top + first.height_px, "the second row under the first");
    assert!(after.baseline_y > second.y_top + second.height_px, "the paragraph after is below the table");
    for cell in tb.rows.iter().flat_map(|r| &r.cells) {
        for edge in [&cell.border_top, &cell.border_bottom, &cell.border_left, &cell.border_right] {
            assert_eq!(edge.as_ref().map(|e| e.color.as_str()), Some("#0000FF"), "every cell edge is ruled");
        }
    }
    assert_eq!(first.cells[0].fill_color.as_deref(), Some("#FF0000"), "the first cell is shaded");

    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint page 0");
    let want = DrawCmd::FillRect { x: tb.x + first.cells[0].x, y: tb.y + first.y_top, w: first.cells[0].width_px, h: first.height_px };
    assert!(rec.take().contains(&want), "the box paints the red cell on the page at {want:?}");
}

/// A box floating in a table cell, and a box set in the text, lay out their
/// tables too.
#[test]
fn every_kind_of_text_box_lays_out_its_tables() {
    let story = box_table("<w:p/>");
    let in_cell = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="6000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="6000" w:type="dxa"/></w:tcPr><w:p>{}</w:p></w:tc></w:tr></w:tbl><w:p/>"#,
        story_box_drawing(true, "", &story),
    );
    let v = layout(numbering_docx("", "", &in_cell));
    let rows: Vec<usize> = v.pages.borrow()[0].positioned_text_boxes.iter().map(|tb| tb.rows.len()).collect();
    assert_eq!(rows, [2], "the box floating in a cell");
    let inline = format!("<w:p>{}</w:p>", story_box_drawing(false, "", &story));
    let tb = body_lines(&layout(numbering_docx("", "", &inline)))
        .into_iter()
        .flat_map(|l| l.segments.into_iter().flat_map(|s| s.items))
        .find_map(|it| it.text_box)
        .expect("an inline text box");
    assert_eq!(tb.rows.len(), 2, "the box in the text");
}

/// Search finds the text of a table in a box, floating or set in the text,
/// and highlights it inside the box.
#[test]
fn search_finds_the_text_of_a_text_boxs_table() {
    let story = box_table("<w:p/>");
    for (what, body) in [
        ("floating", format!("<w:p>{}<w:r><w:t>Body text.</w:t></w:r></w:p>", story_box_drawing(true, "", &story))),
        ("in the text", format!("<w:p>{}</w:p>", story_box_drawing(false, "", &story))),
    ] {
        let v = layout(numbering_docx("", "", &body));
        let page = v.pages.borrow()[0].clone();
        let hits = v.collect_search_rects(0, &page, "B2", crate::SearchOpts::default());
        assert_eq!(hits.len(), 1, "{what}: one hit");
        // The box's left edge is the 96 px page margin; it is 200 px wide.
        let r = hits[0].rects[0];
        assert!(r.x > 96.0 && r.x + r.w < 96.0 + 200.0, "{what}: the hit is inside the box: x {} w {}", r.x, r.w);
    }
}

/// A box anchored to its centre centres everything it holds, its table
/// included (§20.4.2.22 `anchor="ctr"`): as much space below the stack as
/// above it.
#[test]
fn a_centred_text_box_centres_its_tables_too() {
    let story = format!("{}{}", p("", &r("", "Title")), box_table(""));
    let at = |anchor: &str| story_box(story_box_docx("", "", &format!(r#"{NO_INSETS} anchor="{anchor}""#), &story));
    let (top, centred) = (at("t"), at("ctr"));
    let above = centred.lines[0].baseline_y - top.lines[0].baseline_y;
    assert_px(centred.rows[0].y_top - top.rows[0].y_top, above, "the table moves with the title");
    let last = centred.rows.last().expect("rows");
    assert_px(150.0 - (last.y_top + last.height_px), above, "as much space below the stack as above it");
}

// ─── Paragraph content at any depth (wml/content_walk.rs) ───────────────────

/// Lay out one paragraph whose content is `inner`, and return its text items.
fn walk_items(inner: &str) -> Vec<Item> {
    text_items(&layout(numbering_docx("", "", &format!("<w:p>{inner}</w:p>"))))
}

fn run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

#[test]
fn text_inside_smart_tags_and_custom_xml_is_laid_out() {
    let items = walk_items(&format!(
        r#"{}<w:smartTag w:uri="urn:schemas-microsoft-com:office:smarttags" w:element="City">{}</w:smartTag><w:customXml w:element="name">{}</w:customXml>"#,
        run("Visit "), run("Seattle "), run("today")
    ));
    let text: String = items.iter().map(|it| it.text.as_str()).collect();
    assert_eq!(text, "Visit Seattle today");
}

#[test]
fn wrappers_nest_and_keep_their_context() {
    // A hyperlink inside a run-level content control keeps its link.
    let items = walk_items(&format!(
        r#"<w:sdt><w:sdtContent><w:hyperlink w:anchor="target">{}</w:hyperlink></w:sdtContent></w:sdt><w:bookmarkStart w:id="0" w:name="target"/>"#,
        run("Linked")
    ));
    assert_eq!(items[0].text, "Linked");
    assert_eq!(items[0].link.as_deref(), Some("anchor:target"));
}

#[test]
fn moves_and_nested_wrappers_inside_revisions_draw_as_revisions() {
    let items = walk_items(&format!(
        r#"<w:moveFrom w:id="1" w:author="A">{}</w:moveFrom><w:moveTo w:id="2" w:author="A">{}</w:moveTo><w:ins w:id="3" w:author="B"><w:smartTag w:element="x">{}</w:smartTag></w:ins>"#,
        run("Gone "), run("Moved "), run("Tagged")
    ));
    let by_text = |t: &str| items.iter().find(|it| it.text.trim() == t).unwrap_or_else(|| panic!("{t} missing"));
    assert!(by_text("Gone").style.strikethrough, "moveFrom draws as deleted");
    assert_ne!(by_text("Moved").style.underline, crate::engine::paint::Underline::None, "moveTo draws as inserted");
    assert_ne!(by_text("Tagged").style.underline, crate::engine::paint::Underline::None, "a smart tag inside an insertion is inserted");
}

#[test]
fn a_font_used_only_inside_a_smart_tag_reaches_the_font_plan() {
    let v = layout(numbering_docx("", "", &format!(
        r#"<w:p><w:smartTag w:element="x"><w:r><w:rPr><w:rFonts w:ascii="Tinos" w:hAnsi="Tinos"/></w:rPr><w:t>Serif</w:t></w:r></w:smartTag></w:p>"#
    )));
    assert!(v.families_used_native().iter().any(|f| f == "Tinos"));
}

/// All text laid out on page 1, body and tables, in dump order.
fn all_text(v: &Viewer) -> String {
    content_dumps(v).0.lines().filter_map(|l| {
        let a = l.find(" \"")? + 2;
        let b = a + l[a..].find('"')?;
        Some(l[a..b].to_string())
    }).collect::<Vec<_>>().join("")
}

fn tbl(rows: &str) -> String {
    format!(r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>{rows}</w:tbl>"#)
}

fn tc(inner: &str) -> String {
    format!(r#"<w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr>{inner}</w:tc>"#)
}

fn para(text: &str) -> String {
    format!("<w:p>{}</w:p>", run(text))
}

fn sdt(inner: &str) -> String {
    format!("<w:sdt><w:sdtPr/><w:sdtContent>{inner}</w:sdtContent></w:sdt>")
}

#[test]
fn rows_and_cells_inside_content_controls_are_laid_out() {
    let rows = format!(
        "<w:tr>{}</w:tr>{}",
        tc(&para("Plain")),
        sdt(&sdt(&format!("<w:tr>{}</w:tr>", sdt(&sdt(&tc(&para("Deep")))))))
    );
    let text = all_text(&layout(numbering_docx("", "", &(tbl(&rows) + "<w:p/>"))));
    assert!(text.contains("Plain") && text.contains("Deep"), "{text}");
}

#[test]
fn a_table_inside_a_content_control_in_a_cell_is_laid_out() {
    let inner = tbl(&format!("<w:tr>{}</w:tr>", tc(&para("Nested"))));
    let outer = tbl(&format!("<w:tr>{}</w:tr>", tc(&(sdt(&inner) + "<w:p/>"))));
    let text = all_text(&layout(numbering_docx("", "", &(outer + "<w:p/>"))));
    assert!(text.contains("Nested"), "{text}");
}

#[test]
fn block_level_custom_xml_is_laid_out() {
    let body = format!(r#"<w:customXml w:element="section">{}</w:customXml>"#, para("Wrapped"));
    let text = all_text(&layout(numbering_docx("", "", &body)));
    assert!(text.contains("Wrapped"), "{text}");
}

/// Content-survival probe: is a given word laid out? The line-geometry oracle
/// cannot see text, and every fixture here is synthetic, so missing content in
/// real files is found by picking, per file, a word that occurs only inside a
/// wrapper under test (a text box, content control, smart tag, …) and looking
/// for it in the laid-out content. Run on demand:
///
///   CONTENT_NEEDLES=/abs/needles.tsv CONTENT_ROOT=/abs/corpus-root \
///     cargo test --release -p parasma-wasm --features sml,pml,emf \
///       probe_content_survival -- --ignored --nocapture
///
/// Each line of the list is `path<TAB>kind<TAB>word[<TAB>note]`, the path
/// relative to `CONTENT_ROOT`. Prints one line per entry:
///   CONTENT <SHOWN|MISSING|PARSEFAIL|LAYOUTFAIL|PANIC> <kind> <word> <path>
/// Matching is case-sensitive, so a word drawn in all caps reads as MISSING.
#[test]
#[ignore]
fn probe_content_survival() {
    let list = std::fs::read_to_string(std::env::var("CONTENT_NEEDLES").expect("CONTENT_NEEDLES"))
        .expect("read the needle list");
    let root = std::env::var("CONTENT_ROOT").unwrap_or_default();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split('\t').collect();
        let (path, kind, word) = (f[0], f.get(1).copied().unwrap_or("-"), f.get(2).copied().unwrap_or(""));
        let bytes = std::fs::read(format!("{root}/{path}")).expect("read the document");
        let verdict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Parse through the same passes `load_docx` runs, first: its own
            // error path needs a browser to report and aborts natively.
            let resolved = crate::wml::markup_compat::resolve_package(bytes.clone());
            if crate::repair::load_docx_tolerant(resolved).is_err() {
                return "PARSEFAIL";
            }
            let mut viewer = Viewer::new().unwrap_or_else(|_| panic!("Viewer::new failed"));
            load_test_fonts(&mut viewer);
            if viewer.load_docx(bytes).is_err() || viewer.run_layout_native().is_err() {
                return "LAYOUTFAIL";
            }
            if content_dumps(&viewer).0.contains(word) { "SHOWN" } else { "MISSING" }
        }))
        .unwrap_or("PANIC");
        println!("CONTENT\t{verdict}\t{kind}\t{word}\t{path}");
    }
}

/// A paragraph run holding a floating text box (`wps`, anchored) with `text`,
/// positioned `pos_v` EMU below its paragraph and wrapped by `wrap`.
fn floating_text_box_run(text: &str, wrap: &str, pos_v: i64) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>{pos_v}</wp:posOffset></wp:positionV><wp:extent cx="1828800" cy="457200"/>{wrap}<wp:docPr id="1" name="Text Box 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:prstGeom prst="rect"/></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    )
}

fn drawing_body_docx(body: &str) -> Vec<u8> {
    let ns = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;
    let docx = numbering_docx("", "", body);
    unzip_replace(docx, "word/document.xml", "<w:body>", &format!("<w:body {ns}>"))
}

#[test]
fn a_float_that_does_not_wrap_text_is_drawn_in_a_table_cell() {
    let cell = format!("<w:p>{}{}</w:p>", run("Cell text"), floating_text_box_run("Overlay", "<wp:wrapNone/>", 0));
    let body = tbl(&format!("<w:tr>{}</w:tr>", tc(&cell))) + "<w:p/>";
    let v = layout(drawing_body_docx(&body));
    let pages = v.pages.borrow();
    assert_eq!(pages[0].positioned_text_boxes.len(), 1, "the in-front-of-text box is drawn");
    drop(pages);
    let text = all_text(&v);
    assert!(text.contains("Overlay") && text.contains("Cell text"), "{text}");
}

// ─── W2 wrap-up: hyperlink look, hidden objects, shape text colour, sections ─

#[test]
fn a_hyperlink_takes_its_look_from_its_runs_not_from_the_link() {
    // A table-of-contents entry: an internal hyperlink whose run has no style.
    let plain = walk_items(&format!(r#"<w:hyperlink w:anchor="t">{}</w:hyperlink>"#, run("Entry")));
    assert_eq!(plain[0].style.color, crate::DEFAULT_TEXT_COLOR);
    assert_eq!(plain[0].style.underline, crate::engine::paint::Underline::None);
    // A run naming the Hyperlink style the document does not define: Word's
    // built-in look.
    let styled = walk_items(&format!(
        r#"<w:hyperlink w:anchor="t"><w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr><w:t>Linked</w:t></w:r></w:hyperlink>"#
    ));
    assert_eq!(styled[0].style.color, "#0563C1");
    assert_eq!(styled[0].style.underline, crate::engine::paint::Underline::Single);
}

#[test]
fn a_toc_entry_drops_the_hyperlink_style_as_word_draws_it() {
    // Word writes each TOC entry as a hyperlink to a `_Toc` bookmark whose run
    // carries the Hyperlink style, and draws it in the TOC paragraph style.
    let hyperlink_style = r#"<w:style w:type="character" w:styleId="Hiperhivatkozs"><w:name w:val="Hyperlink"/><w:rPr><w:color w:val="0563C1"/><w:u w:val="single"/></w:rPr></w:style>"#;
    let entry = |anchor: &str| format!(
        r#"<w:p><w:hyperlink w:anchor="{anchor}"><w:r><w:rPr><w:rStyle w:val="Hiperhivatkozs"/></w:rPr><w:t>Chapter</w:t></w:r></w:hyperlink></w:p>"#
    );
    let toc = text_items(&layout(numbering_docx(hyperlink_style, "", &entry("_Toc123"))));
    assert_eq!(toc[0].style.color, crate::DEFAULT_TEXT_COLOR, "a TOC entry is not blue");
    assert_eq!(toc[0].style.underline, crate::engine::paint::Underline::None);
    let link = text_items(&layout(numbering_docx(hyperlink_style, "", &entry("elsewhere"))));
    assert_eq!(link[0].style.color, "#0563C1", "control: an ordinary link keeps the (localized) style");
}

#[test]
fn hidden_drawings_are_not_drawn() {
    let shown = layout(wrapped_text_box_docx("wps", "Visible", "Fallbackbranch"));
    assert_eq!(occurrences(&shown, "Visible"), 1);
    let hidden = unzip_replace(
        wrapped_text_box_docx("wps", "Visible", "Fallbackbranch"),
        "word/document.xml",
        r#"<wp:docPr id="1" name="Text Box 1"/>"#,
        r#"<wp:docPr id="1" name="Text Box 1" hidden="1"/>"#,
    );
    assert_eq!(occurrences(&layout(hidden), "Visible"), 0);
}

#[test]
fn text_in_a_styled_shape_takes_the_style_font_colour() {
    let docx = unzip_replace(
        wrapped_text_box_docx("wps", "Onshape", "Fallbackbranch"),
        "word/document.xml",
        "<wps:bodyPr/>",
        r#"<wps:style><a:lnRef idx="2"><a:srgbClr val="000000"/></a:lnRef><a:fillRef idx="1"><a:srgbClr val="4472C4"/></a:fillRef><a:effectRef idx="0"><a:srgbClr val="000000"/></a:effectRef><a:fontRef idx="minor"><a:srgbClr val="FFFFFF"/></a:fontRef></wps:style><wps:bodyPr/>"#,
    );
    let tb = body_lines(&layout(docx))
        .into_iter()
        .flat_map(|l| l.segments.into_iter().flat_map(|s| s.items))
        .find_map(|it| it.text_box)
        .expect("a text box");
    let item = tb.lines[0].segments[0].items.iter().find(|i| i.text.contains("Onshape")).expect("text");
    assert!(item.style.color.eq_ignore_ascii_case("#FFFFFF"), "white: {}", item.style.color);
}

#[test]
fn a_section_break_inside_a_content_control_still_splits_the_document() {
    let section_end = r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:pPr><w:r><w:t>First section</w:t></w:r></w:p>"#;
    let body = sdt(section_end) + &para("Second section");
    let v = layout(numbering_docx("", "", &body));
    assert_eq!(v.wml().expect("wml").sections.len(), 2);
    assert_eq!(v.pages.borrow().len(), 2, "a next-page section break");
}

/// §17.6.23: a section's `vAlign` places its pages' text vertically between
/// the top and bottom margins, as cover pages use.
#[test]
fn a_section_aligned_to_the_centre_or_bottom_moves_its_text_down() {
    let first_baseline = |valign: &str, page: usize| {
        let cover = format!(
            r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>{valign}</w:sectPr></w:pPr><w:r><w:t>Cover</w:t></w:r></w:p>"#
        );
        let v = layout(numbering_docx("", "", &(cover + &para("Body"))));
        let pages = v.pages.borrow();
        pages[page].elements.iter().find_map(|e| match e {
            PageElement::Line(l) => Some(l.baseline_y),
            _ => None,
        }).expect("a line")
    };
    // Content area: 96 px to 960 px.
    let top = first_baseline("", 0);
    assert!(top < 130.0, "top-aligned by default: {top}");
    let centre = first_baseline(r#"<w:vAlign w:val="center"/>"#, 0);
    assert!((500.0..560.0).contains(&centre), "centred: {centre}");
    let bottom = first_baseline(r#"<w:vAlign w:val="bottom"/>"#, 0);
    assert!((920.0..960.0).contains(&bottom), "bottom: {bottom}");
    // The next section is not aligned.
    assert!(first_baseline(r#"<w:vAlign w:val="center"/>"#, 1) < 130.0);
}

/// §17.2.1: the document's page colour fills every page, under its content.
/// A page colour given as a theme colour takes the theme's value.
#[test]
fn the_page_colour_fills_the_page() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let first_fill = |background: &str| {
        let docx = numbering_docx("", "", &para("Text"));
        let docx = unzip_replace(docx, "word/document.xml", "<w:body>", &format!("{background}<w:body>"));
        let v = layout(docx);
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint");
        let cmds = rec.cmds();
        let fill = cmds.iter().find_map(|c| match c {
            DrawCmd::SetFillStyle(f) => Some(f.clone()),
            _ => None,
        });
        let strokes = cmds.iter().filter(|c| matches!(c, DrawCmd::StrokeRect { .. })).count();
        (fill.expect("a fill"), strokes)
    };
    assert_eq!(first_fill(""), ("#ffffff".to_owned(), 0), "white, and no margin box");
    assert_eq!(first_fill(r#"<w:background w:color="FFF2CC"/>"#).0, "#FFF2CC");
}

/// §17.3.2.6: automatic text is black, and white over a dark background:
/// cell, paragraph or run shading, or the page colour. An explicit black
/// stays black.
#[test]
fn automatic_text_turns_white_on_dark_backgrounds() {
    fn colours(docx: Vec<u8>) -> Vec<(String, String)> {
        let v = layout(docx);
        let pages = v.pages.borrow();
        let mut out = Vec::new();
        let mut take = |l: &PagedLine| {
            for it in l.segments.iter().flat_map(|s| &s.items) {
                if !it.text.trim().is_empty() {
                    out.push((it.text.trim().to_owned(), it.style.color.clone()));
                }
            }
        };
        for e in &pages[0].elements {
            match e {
                PageElement::Line(l) => take(l),
                PageElement::TableRow(r) => r.cells.iter().flat_map(|c| &c.lines).for_each(&mut take),
            }
        }
        out
    }
    let cell = |fill: &str, run: &str| format!(
        r#"<w:tr><w:tc><w:tcPr><w:tcW w:w="3000" w:type="dxa"/><w:shd w:val="clear" w:color="auto" w:fill="{fill}"/></w:tcPr><w:p>{run}</w:p></w:tc></w:tr>"#
    );
    let table = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="3000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid>{}{}{}</w:tbl>"#,
        cell("1F3864", "<w:r><w:t>DarkCell</w:t></w:r>"),
        cell("1F3864", r#"<w:r><w:rPr><w:color w:val="000000"/></w:rPr><w:t>Explicit</w:t></w:r>"#),
        cell("D9E2F3", "<w:r><w:t>LightCell</w:t></w:r>"),
    );
    let body = format!(
        r#"<w:p><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="404040"/></w:pPr><w:r><w:t>DarkPara</w:t></w:r></w:p><w:p><w:r><w:rPr><w:shd w:val="clear" w:color="auto" w:fill="000000"/></w:rPr><w:t>DarkRun</w:t></w:r></w:p><w:p><w:r><w:t>Plain</w:t></w:r></w:p>{table}"#
    );
    let got = colours(numbering_docx("", "", &body));
    let colour = |t: &str| got.iter().find(|(x, _)| x == t).map(|(_, c)| c.as_str()).unwrap_or("missing");
    assert_eq!(colour("Plain"), "#000000");
    assert_eq!(colour("DarkPara"), "#FFFFFF");
    assert_eq!(colour("DarkRun"), "#FFFFFF");
    assert_eq!(colour("DarkCell"), "#FFFFFF");
    assert_eq!(colour("Explicit"), "#000000");
    assert_eq!(colour("LightCell"), "#000000");

    // A dark page colour turns the plain paragraph white too.
    let dark_page = unzip_replace(numbering_docx("", "", &para("Plain")), "word/document.xml", "<w:body>", r#"<w:background w:color="202020"/><w:body>"#);
    assert_eq!(colours(dark_page)[0].1, "#FFFFFF");
}

/// §17.3.5 shading: the pattern lays its foreground over the fill, theme
/// colours win, and an explicit clear shading hides the style's. §17.3.4:
/// borders take their theme colour.
#[test]
fn shading_patterns_and_theme_colours() {
    let theme = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="T"><a:themeElements><a:clrScheme name="T"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="T"><a:majorFont><a:latin typeface="Arimo"/></a:majorFont><a:minorFont><a:latin typeface="Arimo"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#;
    let p = |ppr: &str, text: &str| format!("<w:p><w:pPr>{ppr}</w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>");
    let shaded_style = r#"<w:style w:type="paragraph" w:styleId="Shaded"><w:name w:val="Shaded"/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="FF0000"/></w:pPr></w:style>"#;
    let body = [
        p(r#"<w:shd w:val="solid" w:color="00B050" w:fill="auto"/>"#, "Solid"),
        p(r#"<w:shd w:val="pct25" w:color="auto" w:fill="auto"/>"#, "Pct25"),
        p(r#"<w:shd w:val="clear" w:color="auto" w:fill="FF0000" w:themeFill="accent1"/>"#, "ThemeFill"),
        p(r#"<w:pStyle w:val="Shaded"/><w:shd w:val="clear" w:color="auto" w:fill="auto"/>"#, "Cleared"),
        p(r#"<w:pStyle w:val="Shaded"/>"#, "Inherited"),
        p(r#"<w:pBdr><w:top w:val="single" w:sz="8" w:space="1" w:themeColor="accent2"/></w:pBdr>"#, "Border"),
    ].concat();
    let docx = numbering_docx(shaded_style, "", &body);
    let docx = unzip_add(docx, "word/theme/theme1.xml", theme);
    let v = layout(docx);
    let lines = body_lines(&v);
    let line = |t: &str| lines.iter().find(|l| l.segments.iter().flat_map(|s| &s.items).any(|i| i.text.contains(t))).unwrap_or_else(|| panic!("{t}"));
    assert_eq!(line("Solid").para_shading.as_deref(), Some("#00B050"), "solid is the foreground");
    assert_eq!(line("Pct25").para_shading.as_deref(), Some("#BFBFBF"), "25 % black over white");
    assert_eq!(line("ThemeFill").para_shading.as_deref(), Some("#4472C4"), "the theme fill wins");
    assert_eq!(line("Cleared").para_shading, None, "clear over auto hides the style's shading");
    assert_eq!(line("Inherited").para_shading.as_deref(), Some("#FF0000"));
    assert_eq!(line("Border").border_top.as_ref().map(|b| b.line.color.as_str()), Some("#ED7D31"));
}

/// §17.3.2.40 underlines: an underlined tab is a fill-in blank and is drawn;
/// dotted and dashed styles are dash patterns, wavy ones curves, and the
/// underline takes its own colour.
#[test]
fn underlines_draw_tabs_styles_and_their_own_colour() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let strokes_for = |run: &str| {
        let v = layout(numbering_docx("", "", &format!("<w:p>{run}</w:p>")));
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint");
        let cmds: Vec<DrawCmd> = rec.cmds().to_vec();
        cmds
    };
    let u = |val: &str, extra: &str, content: &str| format!(r#"<w:r><w:rPr><w:u w:val="{val}"{extra}/></w:rPr>{content}</w:r>"#);
    // "Name:" then two underlined tabs: the blank must be ruled.
    let tab = strokes_for(&format!("<w:r><w:t>Name:</w:t></w:r>{}", u("single", "", "<w:tab/><w:tab/>")));
    let lines: Vec<_> = tab.windows(2).filter_map(|w| match (&w[0], &w[1]) {
        (DrawCmd::MoveTo { x: x0, .. }, DrawCmd::LineTo { x: x1, .. }) => Some(x1 - x0),
        _ => None,
    }).collect();
    assert!(lines.iter().any(|w| *w > 40.0), "the tabs are underlined: {lines:?}");

    let dotted = strokes_for(&u("dotted", r#" w:color="FF0000""#, "<w:t>Dotted</w:t>"));
    assert!(dotted.iter().any(|c| matches!(c, DrawCmd::SetLineDash(d) if d == &vec![1.0, 2.0])));
    assert!(dotted.iter().any(|c| matches!(c, DrawCmd::SetStrokeStyle(s) if s == "#FF0000")), "its own colour");
    assert!(dotted.iter().any(|c| matches!(c, DrawCmd::ClearLineDash)), "the dash is cleared after");

    let wavy = strokes_for(&u("wave", "", "<w:t>Wavy</w:t>"));
    assert!(wavy.iter().any(|c| matches!(c, DrawCmd::QuadraticCurveTo { .. })));
}

/// A document with a default header (`header1.xml`, its picture in a table
/// cell) and a first-page header (`header2.xml`), whose pictures both use
/// `rId1` in their own part. `title_pg` sets `w:titlePg`; `first` includes the
/// first-page header reference.
fn two_header_docx(title_pg: bool, first: bool, settings: Option<&str>) -> Vec<u8> {
    const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#;
    let picture = r#"<w:r><w:drawing><wp:inline><wp:extent cx="457200" cy="457200"/><wp:docPr id="1" name="Logo"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="Logo"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId1"/></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="457200" cy="457200"/></a:xfrm><a:prstGeom prst="rect"/></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#;
    let header1 = format!(r#"<w:hdr {NS}><w:tbl><w:tblPr><w:tblW w:w="3000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="3000" w:type="dxa"/></w:tcPr><w:p>{picture}</w:p></w:tc></w:tr></w:tbl><w:p/></w:hdr>"#);
    let header2 = format!(r#"<w:hdr {NS}><w:p>{picture}</w:p></w:hdr>"#);
    let rels = |target: &str| format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{target}"/></Relationships>"#);
    let refs = format!(
        r#"<w:headerReference w:type="default" r:id="rId10"/>{}<w:pgSz"#,
        if first { r#"<w:headerReference w:type="first" r:id="rId11"/>"# } else { "" },
    );
    let body = format!(r#"{}<w:p><w:r><w:br w:type="page"/></w:r></w:p>{}"#, para("Page one"), para("Page two"));
    let mut docx = numbering_docx("", "", &body);
    docx = unzip_replace(docx, "word/document.xml", "<w:pgSz", &refs);
    if title_pg {
        docx = unzip_replace(docx, "word/document.xml", "</w:sectPr>", "<w:titlePg/></w:sectPr>");
    }
    docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>",
        r#"<Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="rId11" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/></Relationships>"#);
    docx = unzip_add(docx, "word/header1.xml", &header1);
    docx = unzip_add(docx, "word/header2.xml", &header2);
    docx = unzip_add(docx, "word/_rels/header1.xml.rels", &rels("media/a.png"));
    docx = unzip_add(docx, "word/_rels/header2.xml.rels", &rels("media/b.png"));
    docx = unzip_add(docx, "word/media/a.png", "A");
    docx = unzip_add(docx, "word/media/b.png", "B");
    if let Some(xml) = settings {
        docx = unzip_add(docx, "word/settings.xml", xml);
    }
    docx
}

/// An EMF picture in a header is drawn from its decoded metafile, as one in
/// the body is. Header pictures were loaded but never decoded, so they drew
/// as a placeholder.
#[cfg(feature = "emf")]
#[test]
fn an_emf_picture_in_a_header_is_drawn() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let docx = unzip_replace(two_header_docx(false, false, None), "word/_rels/header1.xml.rels", "media/a.png", "media/a.emf");
    let v = layout(unzip_add(docx, "word/media/a.emf", crate::emf::tests::synth_emf()));
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint");
    let keys: Vec<String> = rec.cmds().iter().filter_map(|c| match c {
        DrawCmd::DrawImage { key, .. } => Some(key.clone()),
        _ => None,
    }).collect();
    assert!(keys.iter().any(|k| k.starts_with("emf-pic:")), "the header's EMF draws from its metafile: {keys:?}");
}

/// The picture ids in a page's header, at any depth.
fn header_pictures(v: &Viewer, page: usize) -> Vec<String> {
    let pages = v.pages.borrow();
    let p = &pages[page];
    p.header_lines.iter()
        .chain(p.header_rows.iter().flat_map(|r| r.cells.iter().flat_map(|c| c.lines.iter())))
        .flat_map(|l| l.segments.iter().flat_map(|s| s.items.iter()))
        .filter_map(|i| i.image.as_ref().map(|im| im.rel_id.clone()))
        .collect()
}

/// §17.10: each header's pictures are read against its own part, also
/// inside a header table; two parts that both use `rId1` keep their own.
#[test]
fn header_pictures_resolve_against_their_own_part() {
    let v = layout(two_header_docx(true, true, None));
    assert_eq!(header_pictures(&v, 0), vec!["word/header2.xml::rId1".to_owned()], "first page");
    assert_eq!(header_pictures(&v, 1), vec!["word/header1.xml::rId1".to_owned()], "in the header table");
}

/// §17.10.5: with a different first page and no first-page header, the
/// first page's header is blank, not the default one.
#[test]
fn an_omitted_first_page_header_is_blank() {
    let v = layout(two_header_docx(true, false, None));
    assert!(header_pictures(&v, 0).is_empty(), "first page blank");
    assert_eq!(header_pictures(&v, 1).len(), 1, "default header on page two");
    // evenAndOddHeaders w:val="0" is off: page two keeps the default header.
    let settings = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders w:val="0"/></w:settings>"#;
    let v = layout(two_header_docx(false, false, Some(settings)));
    assert_eq!(header_pictures(&v, 1).len(), 1, "val=0 is off");
}

/// §17.3.1.9 contextual spacing: between two paragraphs of one style, each
/// one's spacing is dropped by its own flag; paragraphs with no style share
/// the default one; and it applies in table cells too.
#[test]
fn contextual_spacing_drops_spacing_between_paragraphs_of_one_style() {
    // 12 pt after-spacing = 16 px.
    let styles = |flag: &str| format!(
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:spacing w:before="0" w:after="240"/>{flag}</w:pPr></w:style><w:style w:type="paragraph" w:styleId="LP"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:pPr>{flag}</w:pPr></w:style>"#
    );
    let gaps = |styles: &str, body: &str| {
        let lines = body_lines(&layout(numbering_docx(styles, "", body)));
        lines.windows(2).map(|w| w[1].baseline_y - w[0].baseline_y).collect::<Vec<_>>()
    };
    let lp = |text: &str, extra: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="LP"/>{extra}</w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#);
    let flag = "<w:contextualSpacing/>";

    let list = [lp("a", ""), lp("b", ""), lp("c", "")].concat();
    let (on, off) = (gaps(&styles(flag), &list), gaps(&styles(""), &list));
    assert!((off[0] - on[0] - 16.0).abs() < 0.01, "list items lose their gap: {on:?} vs {off:?}");

    // Only the earlier paragraph has the flag: its after-spacing still goes.
    let earlier_only = [lp("a", ""), lp("b", r#"<w:contextualSpacing w:val="0"/>"#)].concat();
    let g = gaps(&styles(flag), &earlier_only);
    assert!((off[0] - g[0] - 16.0).abs() < 0.01, "the earlier flag drops its own after-spacing: {g:?}");

    // Paragraphs with no style share the default style.
    let plain = [para("a"), para("b")].concat();
    let (on, off) = (gaps(&styles(flag), &plain), gaps(&styles(""), &plain));
    assert!((off[0] - on[0] - 16.0).abs() < 0.01, "default-style paragraphs: {on:?} vs {off:?}");

    // In a table cell, the row is shorter by the dropped gaps.
    let cell = |body: &str| format!(r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="5000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="5000" w:type="dxa"/></w:tcPr>{body}</w:tc></w:tr></w:tbl>"#);
    let row_height = |styles: &str| {
        let v = layout(numbering_docx(styles, "", &cell(&list)));
        let pages = v.pages.borrow();
        pages[0].elements.iter().find_map(|e| match e {
            PageElement::TableRow(r) => Some(r.height_px),
            _ => None,
        }).expect("a row")
    };
    assert!((row_height(&styles("")) - row_height(&styles(flag)) - 32.0).abs() < 0.01, "two gaps of 16 px");
}

/// The page x of each text item's start on the first body line.
fn item_xs(v: &Viewer) -> Vec<(String, f64)> {
    let line = body_lines(v).into_iter().next().expect("a line");
    let mut out = Vec::new();
    for seg in &line.segments {
        let mut x = seg.x_start;
        for it in &seg.items {
            if !it.text.trim().is_empty() {
                out.push((it.text.trim().to_owned(), x));
            }
            x += it.width;
        }
    }
    out
}

/// §17.3.1.12 and §17.15.1.25: hanging wins over a style's first-line
/// indent; a hanging indent's implicit stop takes the first line's tab; and
/// automatic stops are counted from the margin, not the indent.
#[test]
fn indents_and_tab_stops_follow_word() {
    let x_of = |styles: &str, ppr: &str, runs: &str, word: &str| {
        let v = layout(numbering_docx(styles, "", &format!("<w:p><w:pPr>{ppr}</w:pPr>{runs}</w:p>")));
        item_xs(&v).into_iter().find(|(t, _)| t == word).map(|(_, x)| x - 96.0).expect(word)
    };
    let t = |s: &str| format!(r#"<w:r><w:t xml:space="preserve">{s}</w:t></w:r>"#);
    let tab = "<w:r><w:tab/></w:r>";

    // A style indents the first line by 0.5"; the paragraph hangs by 0.25".
    let style = r#"<w:style w:type="paragraph" w:styleId="Ind"><w:name w:val="Ind"/><w:pPr><w:ind w:left="1440" w:firstLine="720"/></w:pPr></w:style>"#;
    let x = x_of(style, r#"<w:pStyle w:val="Ind"/><w:ind w:hanging="360"/>"#, &t("Start"), "Start");
    assert!((x - 72.0).abs() < 0.5, "1in - 0.25in = 72 px, not 1.5in - 0.25in: {x}");

    // Hanging 1.5" with no custom stops: the tab goes to the left indent.
    let x = x_of("", r#"<w:ind w:left="2160" w:hanging="2160"/>"#, &[t("T"), tab.into(), t("Def")].concat(), "Def");
    assert!((x - 144.0).abs() < 0.5, "the implicit stop at the 1.5in indent: {x}");

    // Indented 0.25": the default 0.5" stops are at 0.5", 1", ... from the margin.
    let x = x_of("", r#"<w:ind w:left="360"/>"#, &[t("a"), tab.into(), t("b")].concat(), "b");
    assert!((x - 48.0).abs() < 0.5, "first automatic stop at 0.5in from the margin: {x}");
}

/// Page and column geometry: columns balance only before a continuous
/// section break (§17.6.22); an explicit column's space defaults to 0; the
/// gutter widens the binding margin; a negative top margin is measured from
/// the page edge.
#[test]
fn page_and_column_geometry() {
    let sect = |cols: &str, mar: &str| format!(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar {mar} w:header="720" w:footer="720"/>{cols}</w:sectPr>"#
    );
    let mar = r#"w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:gutter="0""#;
    let firsts = |v: &Viewer| -> Vec<(f64, f64)> {
        body_lines(v).iter().map(|l| (l.segments[0].x_start, l.baseline_y)).collect()
    };
    let two = r#"<w:cols w:num="2" w:space="720"/>"#;
    let paras = (0..4).map(|i| para(&format!("Line {i}"))).collect::<String>();

    // At the end of the document: the columns fill in order, no balancing.
    let docx = unzip_replace(numbering_docx("", "", &paras), "word/document.xml", "</w:sectPr>", &format!("{two}</w:sectPr>"));
    let xs: Vec<f64> = firsts(&layout(docx)).iter().map(|p| p.0).collect();
    assert!(xs.iter().all(|x| (x - xs[0]).abs() < 0.5), "all in the first column: {xs:?}");

    // Before a continuous section: balanced across both columns.
    let body = format!(
        r#"{paras}<w:p><w:pPr>{}</w:pPr></w:p>{}"#,
        sect(two, mar),
        para("After"),
    );
    // The section after it starts continuously (its own sectPr says so).
    let docx = unzip_replace(numbering_docx("", "", &body), "word/document.xml", "<w:sectPr>\n  <w:pgSz", r#"<w:sectPr><w:type w:val="continuous"/><w:pgSz"#);
    let xs: Vec<f64> = firsts(&layout(docx)).iter().map(|p| p.0).collect();
    assert!(xs.iter().any(|x| *x > 300.0), "some lines in the second column: {xs:?}");

    // Explicit columns with no space: the second starts where the first ends.
    let explicit = r#"<w:cols w:equalWidth="0"><w:col w:w="3000"/><w:col w:w="3000"/></w:cols>"#;
    let docx = unzip_replace(numbering_docx("", "", &para("One")), "word/document.xml", "</w:sectPr>", &format!("{explicit}</w:sectPr>"));
    let v = layout(docx);
    let wml = v.wml().expect("wml");
    let cols = &wml.sections[0].geometry.columns;
    assert!((cols[1].x_offset_px - (96.0 + 200.0)).abs() < 0.5, "3000 twips = 200 px, no gap: {}", cols[1].x_offset_px);

    // A 0.5" gutter moves the text 48 px right.
    let gutter = unzip_replace(numbering_docx("", "", &para("G")), "word/document.xml", r#"w:gutter="0""#, r#"w:gutter="720""#);
    assert!((firsts(&layout(gutter))[0].0 - 144.0).abs() < 0.5);

    // A negative top margin starts the text that far down, under a tall header.
    let neg = unzip_replace(numbering_docx("", "", &para("N")), "word/document.xml", r#"w:top="1440""#, r#"w:top="-720""#);
    let y = firsts(&layout(neg))[0].1;
    assert!(y > 48.0 && y < 80.0, "body starts 0.5in from the top edge: {y}");
}

/// A SmartArt diagram takes its space in the text flow (§21.4): the text
/// after a 2-inch diagram starts below it.
#[test]
fn a_smartart_diagram_takes_its_space() {
    let diagram = r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="2743200" cy="1828800"/><wp:docPr id="7" name="Diagram 7"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram"><dgm:relIds xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" r:dm="rId20" r:lo="rId21" r:qs="rId22" r:cs="rId23"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let v = layout(numbering_docx("", "", &format!("{}{diagram}{}", para("Before"), para("After"))));
    let lines = body_lines(&v);
    let y = |t: &str| lines.iter().find(|l| l.segments.iter().flat_map(|s| &s.items).any(|i| i.text.contains(t))).map(|l| l.baseline_y).expect(t);
    assert!(y("After") - y("Before") > 192.0, "2 in = 192 px between them: {} -> {}", y("Before"), y("After"));
}

const MINIMAL_CHART: &str = r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:plotArea><c:barChart><c:barDir val="col"/><c:grouping val="clustered"/><c:ser><c:idx val="0"/><c:order val="0"/><c:val><c:numLit><c:ptCount val="1"/><c:pt idx="0"><c:v>1</c:v></c:pt></c:numLit></c:val></c:ser><c:axId val="1"/><c:axId val="2"/></c:barChart></c:plotArea></c:chart></c:chartSpace>"#;

fn chart_drawing(anchored: bool, rel: &str) -> String {
    let graphic = format!(r#"<wp:extent cx="2743200" cy="1828800"/>{}<wp:docPr id="3" name="Chart"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{rel}"/></a:graphicData></a:graphic>"#,
        if anchored { r#"<wp:wrapSquare wrapText="bothSides"/>"# } else { "" });
    let wp = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing""#;
    if anchored {
        format!(r#"<w:r><w:drawing><wp:anchor {wp} distL="114300" distR="114300" behindDoc="0" simplePos="0" relativeHeight="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>{graphic}</wp:anchor></w:drawing></w:r>"#)
    } else {
        format!(r#"<w:r><w:drawing><wp:inline {wp}>{graphic}</wp:inline></w:drawing></w:r>"#)
    }
}

/// §20.4.2.3: a floating chart is positioned like a floating picture, not
/// laid out in the line.
#[test]
fn a_floating_chart_floats() {
    let body = format!("<w:p>{}<w:r><w:t>Beside the chart</w:t></w:r></w:p>", chart_drawing(true, "rId30"));
    let docx = unzip_replace(numbering_docx("", "", &body), "word/_rels/document.xml.rels", "</Relationships>",
        r#"<Relationship Id="rId30" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/></Relationships>"#);
    let v = layout(unzip_add(docx, "word/charts/chart1.xml", MINIMAL_CHART));
    assert!(v.chart_xml.borrow().contains_key("chart::rId30"));
    let pages = v.pages.borrow();
    assert!(pages[0].anchored_images.iter().any(|a| a.rel_id == "chart::rId30"), "anchored, not inline");
}

/// A chart in a header loads from the header part's own relationships.
#[test]
fn a_header_chart_loads_from_its_own_part() {
    let header = format!(r#"<w:hdr {W_NS} {R_NS}><w:p>{}</w:p></w:hdr>"#, chart_drawing(false, "rId1"));
    let docx = numbering_docx("", "", &para("Body"));
    let docx = unzip_replace(docx, "word/document.xml", "<w:pgSz", r#"<w:headerReference w:type="default" r:id="rId10"/><w:pgSz"#);
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>",
        r#"<Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#);
    let docx = unzip_add(docx, "word/header1.xml", &header);
    let docx = unzip_add(docx, "word/_rels/header1.xml.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart2.xml"/></Relationships>"#);
    let v = layout(unzip_add(docx, "word/charts/chart2.xml", MINIMAL_CHART));
    let key = "chart::word/header1.xml::rId1";
    assert!(v.chart_xml.borrow().contains_key(key), "loaded under its namespaced key");
    assert_eq!(header_pictures(&v, 0), vec![key.to_owned()], "the header item names it");
}

#[test]
fn a_font_inside_a_block_content_control_reaches_the_font_plan() {
    let body = sdt(r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="Tinos" w:hAnsi="Tinos"/></w:rPr><w:t>Cover</w:t></w:r></w:p>"#);
    let v = layout(numbering_docx("", "", &body));
    assert!(v.families_used_native().iter().any(|f| f == "Tinos"));
}

#[test]
fn a_watermark_inside_a_content_control_is_found() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/watermark/watermark-text.docx");
    let docx = std::fs::read(path).expect("watermark fixture");
    let drawn = |docx: Vec<u8>| -> bool {
        use crate::engine::displaylist::{DrawCmd, RecordingPainter};
        let v = layout(docx);
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint");
        let found = rec.cmds().iter().any(|c| matches!(c, DrawCmd::FillText { text, .. } if text == "CONFIDENTIAL"));
        found
    };
    assert!(drawn(docx.clone()), "control: the plain fixture draws one");
    // Word's watermark gallery wraps the header paragraph in a content control.
    let wrapped = unzip_replace(docx, "word/header1.xml", "<w:p>", "<w:sdt><w:sdtPr/><w:sdtContent><w:p>");
    let wrapped = unzip_replace(wrapped, "word/header1.xml", "</w:p>", "</w:p></w:sdtContent></w:sdt>");
    assert!(drawn(wrapped));
}

// ── Watermarks: a page draws the one its own header holds ───────────────────

/// A header paragraph holding Word's WordArt watermark showing `mark` (the
/// gallery's VML, as in `fixtures/watermark/watermark-text.docx`).
fn wm_text(mark: &str) -> String {
    format!(
        r##"<w:p><w:r><w:pict><v:shape id="PowerPlusWaterMarkObject1" type="#_x0000_t136" style="position:absolute;margin-left:0;margin-top:0;width:468pt;height:140pt;rotation:315;z-index:-251658240;mso-position-horizontal:center;mso-position-horizontal-relative:margin;mso-position-vertical:center;mso-position-vertical-relative:margin" fillcolor="silver" stroked="f"><v:fill opacity=".5"/><v:textpath style="font-family:&quot;Calibri&quot;;font-size:1pt" string="{mark}"/></v:shape></w:pict></w:r></w:p>"##
    )
}

/// A header paragraph holding Word's picture watermark, its image `rId1` in
/// the header's own relationships.
const WM_IMAGE: &str = r##"<w:p><w:r><w:pict><v:shape id="WordPictureWatermark1" type="#_x0000_t75" style="position:absolute;margin-left:0;margin-top:0;width:300pt;height:200pt;z-index:-251657216;mso-position-horizontal:center;mso-position-horizontal-relative:margin;mso-position-vertical:center;mso-position-vertical-relative:margin"><v:imagedata r:id="rId1" o:title="" gain="19661f" blacklevel="22938f"/></v:shape></w:pict></w:r></w:p>"##;

/// A section's properties: header references `(type, n)` to
/// `word/header{n}.xml`, then `ty` (a `w:type`) before the page size and
/// `after` (pgNumType, titlePg) after the margins.
fn wm_sect(refs: &[(&str, usize)], ty: &str, after: &str) -> String {
    let refs: String = refs.iter().map(|(t, n)| format!(r#"<w:headerReference w:type="{t}" r:id="rIdH{n}"/>"#)).collect();
    format!("<w:sectPr>{refs}{ty}{PG}{after}</w:sectPr>")
}

/// A paragraph ending a section with `sect` (from `wm_sect`).
fn wm_section_end(text: &str, sect: &str) -> String {
    format!("<w:p><w:pPr>{sect}</w:pPr>{}</w:p>", r("", text))
}

/// A document whose header parts hold `headers` — the n-th (1-based) is
/// `word/header{n}.xml`, related as `rIdH{n}`, with its own `rId1` image
/// `word/media/header{n}.png` — around `body`, which ends with the final
/// section's `last` (from `wm_sect`).
fn wm_docx(headers: &[String], body: &str, last: &str, settings: Option<&str>) -> Vec<u8> {
    const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office""#;
    let styles = format!(
        r#"<w:styles {W_NS}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arimo" w:hAnsi="Arimo" w:cs="Arimo"/><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );
    let document = format!(r#"<w:document {NS}><w:body>{body}{last}</w:body></w:document>"#);
    let header_rels: String = (1..=headers.len()).map(|n| format!(
        r#"<Relationship Id="rIdH{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header{n}.xml"/>"#
    )).collect();
    let doc_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>{header_rels}</Relationships>"#
    );
    let mut parts: Vec<(String, String)> = vec![
        ("[Content_Types].xml".into(), r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.into()),
        ("_rels/.rels".into(), r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.into()),
        ("word/document.xml".into(), document),
        ("word/_rels/document.xml.rels".into(), doc_rels),
        ("word/styles.xml".into(), styles),
    ];
    for (i, inner) in headers.iter().enumerate() {
        let n = i + 1;
        parts.push((format!("word/header{n}.xml"), format!("<w:hdr {NS}>{inner}</w:hdr>")));
        parts.push((format!("word/_rels/header{n}.xml.rels"), format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/header{n}.png"/></Relationships>"#
        )));
        parts.push((format!("word/media/header{n}.png"), format!("image {n}")));
    }
    if let Some(xml) = settings {
        parts.push(("word/settings.xml".into(), xml.into()));
    }
    let refs: Vec<(&str, &str)> = parts.iter().map(|(n, c)| (n.as_str(), c.as_str())).collect();
    build_docx(&refs)
}

/// `count` body pages, "Body 1" … "Body {count}", split by page breaks.
fn wm_pages(count: usize) -> String {
    std::iter::once(para("Body 1")).chain((2..=count).map(|i| page_break_p(&format!("Body {i}")))).collect()
}

/// The watermarks a page draws: each WordArt text (the marks end in `MARK`)
/// and each image's key (only a watermark draws an image in these documents).
fn watermarks(v: &Viewer, page: usize) -> Vec<String> {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let rec = RecordingPainter::new();
    v.paint_wml_page(page as u32, &rec, None).expect("paint");
    let found = rec.cmds().iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } if text.ends_with("MARK") => Some(text.clone()),
        DrawCmd::DrawImage { key, .. } => Some(key.clone()),
        _ => None,
    }).collect();
    found
}

fn all_watermarks(v: &Viewer) -> Vec<Vec<String>> {
    let pages = v.pages.borrow().len();
    (0..pages).map(|i| watermarks(v, i)).collect()
}

const WM_EVEN_ODD: &str = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders/></w:settings>"#;

/// §17.10.6: under titlePg the first page uses the first-page header, so it
/// draws that header's watermark; the pages after it draw the default one's.
#[test]
fn a_watermark_is_drawn_by_the_header_that_holds_it() {
    let headers = [wm_text("DEFAULTMARK"), wm_text("FIRSTMARK")];
    let last = wm_sect(&[("default", 1), ("first", 2)], "", "<w:titlePg/>");
    let v = layout(wm_docx(&headers, &wm_pages(3), &last, None));
    assert_eq!(all_watermarks(&v), [vec!["FIRSTMARK"], vec!["DEFAULTMARK"], vec!["DEFAULTMARK"]]);
}

/// §17.10.6: a first-page header without a watermark draws none, and a
/// first page whose header is omitted is blank, never the default header.
#[test]
fn a_first_page_header_without_a_watermark_draws_none() {
    let headers = [wm_text("DRAFTMARK"), para("Plain first-page header")];
    let last = wm_sect(&[("default", 1), ("first", 2)], "", "<w:titlePg/>");
    let v = layout(wm_docx(&headers, &wm_pages(2), &last, None));
    assert_eq!(all_watermarks(&v), [vec![], vec!["DRAFTMARK"]]);

    let last = wm_sect(&[("default", 1)], "", "<w:titlePg/>");
    let v = layout(wm_docx(&headers[..1], &wm_pages(2), &last, None));
    assert_eq!(all_watermarks(&v), [vec![], vec!["DRAFTMARK"]], "omitted first-page header");
}

/// §17.10.6 / §17.10.1: with titlePg and evenAndOddHeaders both off, the
/// first-page and even-page headers are ignored, and their watermarks with
/// them; without a default header no page draws one.
#[test]
fn unused_first_and_even_headers_lend_no_watermark() {
    let headers = [wm_text("FIRSTMARK"), wm_text("EVENMARK")];
    let last = wm_sect(&[("first", 1), ("even", 2)], "", "");
    let v = layout(wm_docx(&headers, &wm_pages(3), &last, None));
    assert_eq!(all_watermarks(&v), [Vec::<String>::new(), vec![], vec![]]);
}

/// §17.10.1: under evenAndOddHeaders an even-NUMBERED page draws the even
/// header's watermark, counted from the section's starting number.
#[test]
fn even_pages_draw_the_even_header_watermark() {
    let headers = [wm_text("ODDMARK"), wm_text("EVENMARK")];
    let last = wm_sect(&[("default", 1), ("even", 2)], "", "");
    let v = layout(wm_docx(&headers, &wm_pages(3), &last, Some(WM_EVEN_ODD)));
    assert_eq!(all_watermarks(&v), [vec!["ODDMARK"], vec!["EVENMARK"], vec!["ODDMARK"]]);

    let last = wm_sect(&[("default", 1), ("even", 2)], "", r#"<w:pgNumType w:start="2"/>"#);
    let v = layout(wm_docx(&headers, &wm_pages(3), &last, Some(WM_EVEN_ODD)));
    assert_eq!(all_watermarks(&v), [vec!["EVENMARK"], vec!["ODDMARK"], vec!["EVENMARK"]], "numbering starts at 2");
}

/// §17.10.5: a later section draws its own header's watermark — none when
/// that header has none — and a section that omits its references inherits
/// the previous section's header, watermark included.
#[test]
fn a_later_section_draws_its_own_headers_watermark() {
    let headers = [wm_text("DRAFTMARK"), para("Plain header")];
    let body = format!(
        "{}{}{}",
        wm_section_end("One", &wm_sect(&[("default", 1)], "", "")),
        wm_section_end("Two", &wm_sect(&[("default", 2)], "", "")),
        para("Three"),
    );
    let v = layout(wm_docx(&headers, &body, &wm_sect(&[], "", ""), None));
    assert_eq!(all_watermarks(&v), [vec!["DRAFTMARK"], vec![], vec![]], "the third section inherits the second's");

    let body = format!("{}{}", wm_section_end("One", &wm_sect(&[("default", 1)], "", "")), para("Two"));
    let v = layout(wm_docx(&headers[..1], &body, &wm_sect(&[], "", ""), None));
    assert_eq!(all_watermarks(&v), [vec!["DRAFTMARK"], vec!["DRAFTMARK"]], "inherited");
}

/// §17.10: a picture watermark's image id is read against the relationships
/// of the header part that holds it; two headers that both use `rId1` keep
/// their own pictures.
#[test]
fn an_image_watermark_reads_its_own_parts_relationship() {
    let headers = [WM_IMAGE.to_owned(), WM_IMAGE.to_owned()];
    let last = wm_sect(&[("first", 1), ("default", 2)], "", "<w:titlePg/>");
    let v = layout(wm_docx(&headers, &wm_pages(2), &last, None));
    assert_eq!(all_watermarks(&v), [vec!["word/header1.xml::rId1"], vec!["word/header2.xml::rId1"]]);
}

/// Two sections, the second starting on an odd page after a one-page first
/// section, both under a default header holding `DRAFTMARK`.
fn wm_odd_page_docx() -> Vec<u8> {
    let body = format!("{}{}", wm_section_end("One", &wm_sect(&[("default", 1)], "", "")), para("Two"));
    wm_docx(&[wm_text("DRAFTMARK")], &body, &wm_sect(&[], r#"<w:type w:val="oddPage"/>"#, ""), None)
}

/// §17.6.22: the blank page before an oddPage section has no header, so it
/// draws no watermark. Declared: whether Word draws a header (and so a
/// watermark) on that blank page is not measured.
#[test]
fn a_blank_parity_page_draws_no_watermark() {
    let v = layout(wm_odd_page_docx());
    assert_eq!(all_watermarks(&v), [vec!["DRAFTMARK"], vec![], vec!["DRAFTMARK"]]);
}

/// The blank parity page, and which header each page uses, survive a resume
/// from every checkpoint.
#[test]
fn restart_odd_page_section_keeps_its_header_slots() {
    let (_, skipped) = assert_restartable("restart_odd_page_section", wm_odd_page_docx());
    assert_eq!(skipped, 0);
}

// ── Lists: indent precedence, marker suffix, label substitution ─────────────

/// One abstract list (numId 1) whose levels are given as raw `<w:lvl>` XML.
fn list_docx(levels: &str, styles_extra: &str, body: &str) -> Vec<u8> {
    let numbering = format!(
        r#"<w:abstractNum w:abstractNumId="0">{levels}</w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#
    );
    numbering_docx(styles_extra, &numbering, body)
}

/// A decimal level `%1.`-style level at `left`/`hanging` twips.
fn lvl(ilvl: u8, fmt: &str, text: &str, left: i64, hanging: i64, extra: &str) -> String {
    format!(
        r#"<w:lvl w:ilvl="{ilvl}"><w:start w:val="1"/><w:numFmt w:val="{fmt}"/><w:lvlText w:val="{text}"/>{extra}<w:pPr><w:ind w:left="{left}" w:hanging="{hanging}"/></w:pPr></w:lvl>"#
    )
}

fn list_p(ilvl: u8, ppr: &str, text: &str) -> String {
    p(
        &format!(r#"{ppr}<w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="1"/></w:numPr>"#),
        &r("", text),
    )
}

/// Where the paragraph text starts: the line start plus the marker slot.
fn text_start(line: &PagedLine) -> f64 {
    let seg = &line.segments[0];
    seg.x_start + seg.items[0].width
}

/// §17.7.2: with a DIRECT numPr the numbering level's indent sits above the
/// paragraph style's. ListParagraph (ind left=720) must not collapse a
/// level-1 item onto level 0.
#[test]
fn nested_levels_indent_past_list_paragraph_style() {
    let levels = format!(
        "{}{}",
        lvl(0, "decimal", "%1.", 720, 360, ""),
        lvl(1, "lowerLetter", "%2.", 1440, 360, "")
    );
    let style = r#"<w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:pPr><w:ind w:left="720"/></w:pPr></w:style>"#;
    let sty = r#"<w:pStyle w:val="ListParagraph"/>"#;
    let body = format!("{}{}", list_p(0, sty, "Outer"), list_p(1, sty, "Inner"));
    let lines = body_lines(&layout(list_docx(&levels, style, &body)));
    // Margin 96 + left − hanging: 96+48−24 = 120 and 96+96−24 = 168.
    assert!((lines[0].segments[0].x_start - 120.0).abs() < 0.5, "level 0 at {}", lines[0].segments[0].x_start);
    assert!((lines[1].segments[0].x_start - 168.0).abs() < 0.5, "level 1 at {}", lines[1].segments[0].x_start);
    assert_eq!(lines[1].segments[0].items[0].text, "a.");
}

/// §17.7.2: document defaults sit BELOW numbering, so a docDefaults indent
/// does not move a numbered paragraph.
#[test]
fn doc_defaults_indent_does_not_beat_the_list_level() {
    let docx = list_docx(&lvl(0, "decimal", "%1.", 720, 360, ""), "", &list_p(0, "", "Item"));
    let docx = unzip_replace(
        docx,
        "word/styles.xml",
        "<w:pPrDefault><w:pPr/></w:pPrDefault>",
        r#"<w:pPrDefault><w:pPr><w:ind w:left="2880"/></w:pPr></w:pPrDefault>"#,
    );
    let lines = body_lines(&layout(docx));
    assert!((lines[0].segments[0].x_start - 120.0).abs() < 0.5, "at {}", lines[0].segments[0].x_start);
}

/// §17.3.1.12: firstLine and hanging are ONE setting. A direct hanging=0
/// replaces the level's hang; it is not "absent".
#[test]
fn explicit_zero_hanging_cancels_the_level_hang() {
    let body = list_p(0, r#"<w:ind w:hanging="0"/>"#, "Flush");
    let lines = body_lines(&layout(list_docx(&lvl(0, "decimal", "%1.", 720, 360, ""), "", &body)));
    assert!((lines[0].segments[0].x_start - 144.0).abs() < 0.5, "at {}", lines[0].segments[0].x_start);
}

/// A style firstLine under a direct hanging: the hang wins outright rather
/// than the two adding up.
#[test]
fn direct_hanging_replaces_a_style_first_line() {
    let style = r#"<w:style w:type="paragraph" w:styleId="Body"><w:name w:val="Body"/><w:pPr><w:ind w:firstLine="720"/></w:pPr></w:style>"#;
    let body = p(r#"<w:pStyle w:val="Body"/><w:ind w:left="720" w:hanging="360"/>"#, &r("", "Entry"));
    let lines = body_lines(&layout(numbering_docx(style, "", &body)));
    assert!((lines[0].segments[0].x_start - 120.0).abs() < 0.5, "at {}", lines[0].segments[0].x_start);
}

/// §17.9.28: suff=space and suff=nothing set the text right after the
/// marker (a space is a character of the marker); only suff=tab pads to a
/// tab stop.
#[test]
fn space_and_nothing_suffixes_are_not_padded_to_the_hang() {
    let mut widths = Vec::new();
    for (suff, text) in [("space", "1.\u{a0}"), ("nothing", "1.")] {
        let level = lvl(0, "decimal", "%1.", 1440, 1080, &format!(r#"<w:suff w:val="{suff}"/>"#));
        let lines = body_lines(&layout(list_docx(&level, "", &list_p(0, "", "Text"))));
        let marker = &lines[0].segments[0].items[0];
        assert_eq!(marker.text, text, "{suff}");
        assert!(marker.width < 30.0, "{suff}: slot {} padded towards the 72px hang", marker.width);
        widths.push(marker.width);
    }
    assert!(widths[0] > widths[1] + 1.0, "the space suffix adds a gap: {widths:?}");
}

/// §17.9.11 lvlText@null: no label, but the tab suffix still sets the text
/// at the hang stop (an empty lvlText gives no slot at all).
#[test]
fn null_level_text_keeps_its_tab_slot() {
    let level = r#"<w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="" w:null="1"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>"#;
    let lines = body_lines(&layout(list_docx(level, "", &list_p(0, "", "Text"))));
    let x = text_start(&lines[0]);
    assert!((x - 144.0).abs() < 0.5, "text at {x}, expected the hang stop 144");
}

/// §17.9.28 + §17.15.1.25: a tab suffix follows tab rules. A marker wider
/// than the hang skips the implicit hanging stop and lands on the next
/// default stop, instead of sitting one space after the marker.
#[test]
fn wide_marker_tabs_to_the_next_default_stop() {
    let level = lvl(0, "decimal", "Article %1.", 720, 360, "");
    let lines = body_lines(&layout(list_docx(&level, "", &list_p(0, "", "Text"))));
    // Marker starts 24px into the text area; default stops every 48px from
    // the margin: the hang stop (48) is passed, so the text sits at 96.
    let x = text_start(&lines[0]);
    assert!((x - (96.0 + 96.0)).abs() < 0.5, "text at {x}");
}

/// §17.9.4: isLgl draws every level reference in decimal.
#[test]
fn legal_numbering_writes_ancestors_in_decimal() {
    let levels = format!(
        "{}{}",
        lvl(0, "upperRoman", "%1.", 720, 360, ""),
        lvl(1, "decimal", "%1.%2.", 1440, 720, r#"<w:isLgl/>"#)
    );
    let body = format!("{}{}", list_p(0, "", "Part"), list_p(1, "", "Clause"));
    let lines = body_lines(&layout(list_docx(&levels, "", &body)));
    assert_eq!(lines[0].segments[0].items[0].text, "I.");
    assert_eq!(lines[1].segments[0].items[0].text, "1.1.");
}

/// §17.9.11: a %n naming a level deeper than the current one is dropped.
#[test]
fn deeper_level_references_are_dropped() {
    let lines = body_lines(&layout(list_docx(&lvl(0, "decimal", "%1.%2", 720, 360, ""), "", &list_p(0, "", "Item"))));
    assert_eq!(lines[0].segments[0].items[0].text, "1.");
}

/// An empty lvlText draws no marker, bullet level or not: no synthesized •.
#[test]
fn empty_level_text_draws_no_marker() {
    let lines = body_lines(&layout(list_docx(&lvl(0, "bullet", "", 720, 360, ""), "", &list_p(0, "", "Bare"))));
    let marker = &lines[0].segments[0].items[0];
    assert!(marker.text.is_empty() && marker.width == 0.0, "marker {:?} w{}", marker.text, marker.width);
    assert!((text_start(&lines[0]) - 120.0).abs() < 0.5, "text at {}", text_start(&lines[0]));
}

/// §17.18.59 formats reach list markers through the shared counter.
#[test]
fn list_markers_use_the_shared_counter_formats() {
    for (fmt, want) in [("decimalZero", "01."), ("ordinal", "1st."), ("cardinalText", "One."), ("decimalEnclosedCircle", "\u{2460}.")] {
        let lines = body_lines(&layout(list_docx(&lvl(0, fmt, "%1.", 720, 360, ""), "", &list_p(0, "", "Item"))));
        assert_eq!(lines[0].segments[0].items[0].text, want, "{fmt}");
    }
}

// ── Lists: counters per abstract list, numPr resolution (measured in Word) ──

/// Decimal levels 0-2 ("%1.", "%1.%2.", "%1.%2.%3."), each optionally bound
/// to a paragraph style.
fn abstract_list(id: i64, binds: &[(u8, &str)]) -> String {
    let levels: String = (0u8..3)
        .map(|i| {
            let text: Vec<String> = (1..=i + 1).map(|k| format!("%{k}")).collect();
            let bind = binds.iter().find(|(l, _)| *l == i)
                .map(|(_, s)| format!(r#"<w:pStyle w:val="{s}"/>"#)).unwrap_or_default();
            format!(
                r#"<w:lvl w:ilvl="{i}"><w:start w:val="1"/>{bind}<w:numFmt w:val="decimal"/><w:lvlText w:val="{}."/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
                text.join("."), 720 * (i as i64 + 1)
            )
        })
        .collect();
    format!(r#"<w:abstractNum w:abstractNumId="{id}">{levels}</w:abstractNum>"#)
}

fn num_instance(num_id: i64, abstract_id: i64, start_override: Option<i64>) -> String {
    let ov = start_override
        .map(|v| format!(r#"<w:lvlOverride w:ilvl="0"><w:startOverride w:val="{v}"/></w:lvlOverride>"#))
        .unwrap_or_default();
    format!(r#"<w:num w:numId="{num_id}"><w:abstractNumId w:val="{abstract_id}"/>{ov}</w:num>"#)
}

fn numbered_style(id: &str, num_pr: &str, based_on: Option<&str>) -> String {
    let based = based_on.map(|b| format!(r#"<w:basedOn w:val="{b}"/>"#)).unwrap_or_default();
    format!(r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{id}"/>{based}<w:pPr>{num_pr}</w:pPr></w:style>"#)
}

fn num_pr(num_id: Option<i64>, ilvl: Option<i64>) -> String {
    let ilvl = ilvl.map(|i| format!(r#"<w:ilvl w:val="{i}"/>"#)).unwrap_or_default();
    let num = num_id.map(|n| format!(r#"<w:numId w:val="{n}"/>"#)).unwrap_or_default();
    format!("<w:numPr>{ilvl}{num}</w:numPr>")
}

/// Each paragraph's marker, or "-" for a paragraph without one.
fn markers(docx: Vec<u8>, texts: &[&str]) -> Vec<String> {
    let lines = body_lines(&layout(docx));
    assert_eq!(lines.len(), texts.len());
    lines.iter().zip(texts)
        .map(|(l, t)| {
            let first = &l.segments[0].items[0].text;
            if first.starts_with(t) { "-".to_string() } else { first.clone() }
        })
        .collect()
}

/// §17.9.26, the sequences Word shows: instances of one abstract list
/// continue one count; a startOverride resets it once, on its instance's
/// first use, and every instance then continues from there.
#[test]
fn num_instances_continue_their_abstract_list() {
    let numbering = [
        abstract_list(1, &[]), abstract_list(2, &[]), abstract_list(3, &[]),
        num_instance(5, 1, None), num_instance(6, 1, Some(1)),
        num_instance(7, 2, None), num_instance(8, 2, None),
        num_instance(9, 3, None), num_instance(10, 3, Some(5)),
    ].concat();
    let paras = [(5, "a"), (5, "b"), (6, "c"), (5, "d"), (7, "e"), (8, "f"), (7, "g"), (9, "h"), (10, "i"), (10, "j"), (9, "k")];
    let body: String = paras.iter().map(|(n, t)| p(&num_pr(Some(*n), Some(0)), &r("", t))).collect();
    let texts: Vec<&str> = paras.iter().map(|(_, t)| *t).collect();
    assert_eq!(
        markers(numbering_docx("", &numbering, &body), &texts),
        ["1.", "2.", "1.", "2.", "1.", "2.", "3.", "1.", "5.", "6.", "7."]
    );
}

/// numId and ilvl resolve separately, through the paragraph and its style
/// chain; numId 0 removes numbering; a style's ilvl beats a pStyle binding;
/// a style numId with no ilvl numbers at level 0 only when bound. Every
/// expectation is what Word shows for the same document.
#[test]
fn num_pr_resolves_each_attribute_as_word_does() {
    let numbering = [
        abstract_list(1, &[(2, "Bound")]), abstract_list(2, &[]), abstract_list(3, &[(0, "Picky")]),
        num_instance(1, 1, None), num_instance(2, 2, None), num_instance(3, 3, None),
    ].concat();
    let styles = [
        numbered_style("Bound", &num_pr(Some(1), None), None),
        numbered_style("Unbound", &num_pr(Some(1), None), None),
        numbered_style("Child", &num_pr(None, Some(2)), Some("Bound")),
        numbered_style("List", &num_pr(Some(2), Some(0)), None),
        numbered_style("Picky", &num_pr(Some(3), Some(1)), None),
    ].concat();
    let sp = |s: &str| format!(r#"<w:pStyle w:val="{s}"/>"#);
    let paras: Vec<(String, &str)> = vec![
        (num_pr(Some(1), Some(0)), "a"),               // 1.
        (sp("Bound"), "b"),                            // bound to level 2, numbered at 0: 2.
        (sp("Unbound"), "c"),                          // no ilvl, no binding: none
        (sp("Child"), "d"),                            // numId from Bound, ilvl 2: 2.1.1.
        (format!("{}{}", sp("List"), num_pr(Some(0), None)), "e"), // numId 0 removes it
        (num_pr(Some(2), None), "f"),                  // direct numId alone: level 0
        (format!("{}{}", sp("List"), num_pr(None, Some(1))), "g"), // direct ilvl, style numId: 1.1.
        (num_pr(Some(3), Some(0)), "h"),               // 1.
        (sp("Picky"), "i"),                            // style ilvl 1 beats the level-0 binding: 1.1.
    ];
    let body: String = paras.iter().map(|(ppr, t)| p(ppr, &r("", t))).collect();
    let texts: Vec<&str> = paras.iter().map(|(_, t)| *t).collect();
    assert_eq!(
        markers(numbering_docx(&styles, &numbering, &body), &texts),
        ["1.", "2.", "-", "2.1.1.", "-", "1.", "1.1.", "1.", "1.1."]
    );
}

/// §17.9.22: the level's own tab stops join the paragraph's. A `num` stop
/// inside the hang sets the text there, before the implicit hang stop.
#[test]
fn level_num_tab_sets_the_text_after_the_marker() {
    let level = lvl(0, "decimal", "%1.", 1440, 720, "")
        .replace("<w:pPr>", r#"<w:pPr><w:tabs><w:tab w:val="num" w:pos="1080"/></w:tabs>"#);
    let lines = body_lines(&layout(list_docx(&level, "", &list_p(0, "", "Text"))));
    let x = text_start(&lines[0]);
    assert!((x - (96.0 + 72.0)).abs() < 0.5, "text at {x}, expected the num stop at 168");
}

/// Word writes a custom number format inside AlternateContent, with a plain
/// decimal fallback; the numbering part takes the custom choice, and Word
/// shows "001." (measured).
#[test]
fn custom_padded_number_format_is_read_through_alternate_content() {
    let fmt = r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><mc:Choice Requires="w14"><w:numFmt w:val="custom" w:format="001, 002, 003, ..."/></mc:Choice><mc:Fallback><w:numFmt w:val="decimal"/></mc:Fallback></mc:AlternateContent>"#;
    let level = lvl(0, "decimal", "%1.", 720, 360, "").replace(r#"<w:numFmt w:val="decimal"/>"#, fmt);
    let body = format!("{}{}", list_p(0, "", "One"), list_p(0, "", "Two"));
    let lines = body_lines(&layout(list_docx(&level, "", &body)));
    assert_eq!(lines[0].segments[0].items[0].text, "001.");
    assert_eq!(lines[1].segments[0].items[0].text, "002.");
}

/// §17.9.22 + §17.7.2: a level's own pPr applies to its paragraphs below
/// their style. Its spacing and justification take effect; a paragraph
/// style that sets justification still wins over the level's.
#[test]
fn level_paragraph_properties_apply_below_the_style() {
    let level = lvl(0, "decimal", "%1.", 720, 360, "")
        .replace("<w:pPr>", r#"<w:pPr><w:spacing w:after="480"/><w:jc w:val="right"/>"#);
    let style = r#"<w:style w:type="paragraph" w:styleId="Left"><w:name w:val="Left"/><w:pPr><w:jc w:val="left"/></w:pPr></w:style>"#;
    let body = format!(
        "{}{}{}",
        list_p(0, "", "One"),
        list_p(0, "", "Two"),
        list_p(0, r#"<w:pStyle w:val="Left"/>"#, "Three"),
    );
    let lines = body_lines(&layout(list_docx(&level, style, &body)));
    let gap = lines[1].baseline_y - lines[0].baseline_y - lines[0].line_height;
    assert!((gap - 32.0).abs() < 0.5, "level spacing after = 32px, gap {gap}");
    let right_aligned = lines[0].segments[0].x_start;
    let style_aligned = lines[2].segments[0].x_start;
    assert!(right_aligned > 400.0, "the level's jc=right moves the line: x {right_aligned}");
    assert!((style_aligned - 120.0).abs() < 0.5, "the style's jc=left wins: x {style_aligned}");
}

/// §17.9.7 lvlJc: a right-aligned number ends at the first line's position
/// (here 120), a centred one is centred on it; the text still tabs to the
/// hang stop (144).
#[test]
fn level_justification_aligns_the_number_on_the_first_line_position() {
    let start_of = |jc: &str| {
        let level = lvl(0, "lowerRoman", "%1.", 720, 360, "")
            .replace(r#"<w:lvlText w:val="%1."/>"#, &format!(r#"<w:lvlText w:val="%1."/><w:lvlJc w:val="{jc}"/>"#));
        let body: String = (0..4).map(|i| list_p(0, "", &format!("Item{i}"))).collect();
        let lines = body_lines(&layout(list_docx(&level, "", &body)));
        assert_eq!(lines[3].segments[0].items[0].text, "iv.");
        (lines[3].segments[0].x_start, text_start(&lines[3]))
    };
    let (left, left_text) = start_of("left");
    let (right, right_text) = start_of("right");
    let (center, center_text) = start_of("center");
    assert!((left - 120.0).abs() < 0.5, "left starts at 120: {left}");
    assert!(right < 110.0, "right-aligned iv. hangs left of 120: {right}");
    assert!(((120.0 - center) * 2.0 - (120.0 - right)).abs() < 0.5, "centre leads by half: {center} vs {right}");
    for x in [left_text, right_text, center_text] {
        assert!((x - 144.0).abs() < 0.5, "text tabs to 144: {x}");
    }
}

// ── Lists in headers, footers and notes (§17.9, §17.10, §17.11) ─────────────
// A band or a note is a story (§17.2) and numbers its list paragraphs from
// the document's lists, as the body does. Each story counts its lists afresh:
// the spec names no story for a list's count (§17.9.11), and Word has not been
// measured on it, so the per-story scope is declared, not verified.

/// `list_docx` around `body` with one decimal level, "%1." at ind left=1440
/// hanging=720 (the marker 48 px into the paragraph, its text 96 px in; the
/// synthesized default bullet, left 720 hanging 360, would put them at 24
/// and 48), a default header and footer, and footnotes and endnotes holding
/// the given notes after the separator notes.
fn story_lists_docx(header: &str, footer: &str, footnotes: &str, endnotes: &str, body: &str) -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const CT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let docx = list_docx(&lvl(0, "decimal", "%1.", 1440, 720, ""), "", body);
    let docx = unzip_replace(docx, "word/document.xml", "<w:sectPr>",
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rId3"/><w:footerReference w:type="default" r:id="rId4"/>"#);
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>", &format!(
        r#"<Relationship Id="rId3" Type="{REL}/header" Target="header1.xml"/><Relationship Id="rId4" Type="{REL}/footer" Target="footer1.xml"/><Relationship Id="rId5" Type="{REL}/footnotes" Target="footnotes.xml"/><Relationship Id="rId6" Type="{REL}/endnotes" Target="endnotes.xml"/></Relationships>"#));
    let docx = unzip_replace(docx, "[Content_Types].xml", "</Types>", &format!(
        r#"<Override PartName="/word/header1.xml" ContentType="{CT}.header+xml"/><Override PartName="/word/footer1.xml" ContentType="{CT}.footer+xml"/><Override PartName="/word/footnotes.xml" ContentType="{CT}.footnotes+xml"/><Override PartName="/word/endnotes.xml" ContentType="{CT}.endnotes+xml"/></Types>"#));
    let separators = |kind: &str| format!(
        r#"<w:{kind} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:{kind}><w:{kind} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{kind}>"#);
    let part = |root: &str, inner: &str| format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{root} {W_NS}>{inner}</w:{root}>"#);
    let docx = unzip_add(docx, "word/header1.xml", &part("hdr", header));
    let docx = unzip_add(docx, "word/footer1.xml", &part("ftr", footer));
    let docx = unzip_add(docx, "word/footnotes.xml", &part("footnotes", &(separators("footnote") + footnotes)));
    unzip_add(docx, "word/endnotes.xml", &part("endnotes", &(separators("endnote") + endnotes)))
}

/// The x of the first item of `items` whose text is `text`.
fn item_x(items: &[(String, f64, f64)], text: &str) -> f64 {
    items.iter().find(|(t, _, _)| t == text).unwrap_or_else(|| panic!("item {text:?} not in {items:?}")).1
}

/// A footer's list paragraph draws its level's marker at its level's
/// indents: the marker at 96 + 48 px, the text at 96 + 96 px. Laid out
/// without the lists, the footer drew "Foot" at the margin and no marker.
#[test]
fn a_footer_list_paragraph_draws_its_marker_and_indent() {
    let v = layout(story_lists_docx("<w:p/>", &list_p(0, "", "Foot"), "", "", &p("", &r("", "body"))));
    let pages = v.pages.borrow();
    let items = line_item_positions(pages[0].footer_lines.first().expect("footer line"));
    assert_eq!(items[0].0, "1.", "the footer line opens with the list's marker: {items:?}");
    assert!((items[0].1 - 144.0).abs() < 0.5, "marker at {} != 144 (ind left 1440 - hanging 720)", items[0].1);
    let foot = item_x(&items, "Foot");
    assert!((foot - 192.0).abs() < 0.5, "text at {foot} != 192 (ind left 1440)");
}

/// A footer list paragraph holding only a PAGE field, and a two-page body.
fn page_field_list_footer_docx() -> Vec<u8> {
    let footer = p(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#, concat!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>9</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
    ));
    let body = format!("{}{}", p("", &r("", "one")), p("<w:pageBreakBefore/>", &r("", "two")));
    story_lists_docx("<w:p/>", &footer, "", "", &body)
}

/// A footer that holds a PAGE field is laid out again for each page once
/// the page count is known. That second layout keeps the list's marker, and
/// the number reads each page's own.
#[test]
fn a_footer_list_with_a_page_field_keeps_its_marker_on_every_page() {
    let v = layout(page_field_list_footer_docx());
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 2);
    for (i, page) in pages.iter().enumerate() {
        let items = line_item_positions(page.footer_lines.first().expect("footer line"));
        let number = (i + 1).to_string();
        let texts: Vec<&str> = items.iter().map(|(t, _, _)| t.as_str()).filter(|t| !t.trim().is_empty()).collect();
        assert_eq!(texts, ["1.", number.as_str()], "page {i}: the marker, then the page's number: {items:?}");
        assert!((item_x(&items, &number) - 192.0).abs() < 0.5, "page {i}: number at the list's indent: {items:?}");
    }
}

/// The per-page relayout of a field-holding band keeps automatic text
/// colour: on a dark page the marker and the page number turn white, as
/// the band's first layout did. The relaid band used to keep the default
/// black.
#[test]
fn a_relaid_footer_keeps_automatic_white_on_a_dark_page() {
    let docx = unzip_replace(page_field_list_footer_docx(), "word/document.xml", "<w:body>", r#"<w:background w:color="202020"/><w:body>"#);
    let v = layout(docx);
    let pages = v.pages.borrow();
    for (i, page) in pages.iter().enumerate() {
        let line = page.footer_lines.first().expect("footer line");
        let colours: Vec<(&str, &str)> = line.segments.iter().flat_map(|s| &s.items)
            .filter(|it| !it.text.trim().is_empty())
            .map(|it| (it.text.as_str(), it.style.color.as_str()))
            .collect();
        assert_eq!(colours.len(), 2, "page {i}: the marker and the number: {colours:?}");
        assert!(colours.iter().all(|(_, c)| *c == "#FFFFFF"), "page {i}: white on the dark page: {colours:?}");
    }
}

/// A numbered paragraph in a header's table draws its own level: "1." with
/// the text 48 px after the marker (hanging 720), not the synthesized
/// default bullet with its text 24 px after (hanging 360).
#[test]
fn a_numbered_paragraph_in_a_header_table_draws_its_level() {
    let header = format!("{}<w:p/>", tbl(&format!("<w:tr>{}</w:tr>", tc(&list_p(0, "", "Cell")))));
    let v = layout(story_lists_docx(&header, "<w:p/>", "", "", &p("", &r("", "body"))));
    let pages = v.pages.borrow();
    let line = pages[0].header_rows.first().expect("header row").cells[0].lines.first().expect("cell line");
    let items = line_item_positions(line);
    assert_eq!(items[0].0, "1.", "the cell line opens with the level's marker, not the default bullet: {items:?}");
    let gap = item_x(&items, "Cell") - items[0].1;
    assert!((gap - 48.0).abs() < 0.5, "text {gap} px after the marker != 48 (hanging 720)");
}

/// A header counts its lists within itself, apart from the body: its two
/// items read 1 and 2 on every page, and the body's first item reads 1.
/// Declared, not measured against Word: whether a header shares a count with
/// the body or with another header.
#[test]
fn a_header_list_counts_within_its_story_apart_from_the_body() {
    let header = format!("{}{}", list_p(0, "", "Ha"), list_p(0, "", "Hb"));
    let body = format!("{}{}", list_p(0, "", "Ba"), p("<w:pageBreakBefore/>", &r("", "next")));
    let v = layout(story_lists_docx(&header, "<w:p/>", "", "", &body));
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 2);
    for page in pages.iter() {
        let markers: Vec<String> = page.header_lines.iter().map(|l| l.segments[0].items[0].text.clone()).collect();
        assert_eq!(markers, ["1.", "2."]);
    }
    drop(pages);
    assert_eq!(body_lines(&v)[0].segments[0].items[0].text, "1.", "the body counts apart from the header");
}

/// A footnote's and an endnote's list paragraphs draw their markers at the
/// level's indents when the page paints its note band.
#[test]
fn list_paragraphs_in_notes_draw_their_markers() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let footnotes = format!(r#"<w:footnote w:id="1">{}</w:footnote>"#, list_p(0, "", "Noted"));
    let endnotes = format!(r#"<w:endnote w:id="1">{}</w:endnote>"#, list_p(0, "", "Ended"));
    let body = format!(
        "<w:p>{}{}{}</w:p>",
        r("", "body"), note_ref("footnote", 1, false), note_ref("endnote", 1, false),
    );
    let v = layout(story_lists_docx("<w:p/>", "<w:p/>", &footnotes, &endnotes, &body));
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint page 0");
    let texts: Vec<(String, f64)> = rec.take().into_iter().filter_map(|c| match c {
        DrawCmd::FillText { text, x, .. } => Some((text.replace('\u{200c}', ""), x)),
        _ => None,
    }).collect();
    let x_of = |t: &str| texts.iter().find(|(s, _)| s == t).map(|&(_, x)| x)
        .unwrap_or_else(|| panic!("{t:?} not drawn: {texts:?}"));
    for text in ["Noted", "Ended"] {
        assert!((x_of(text) - 192.0).abs() < 0.5, "{text} at {} != 192 (ind left 1440)", x_of(text));
    }
    let markers: Vec<f64> = texts.iter().filter(|(s, _)| s == "1.").map(|&(_, x)| x).collect();
    assert_eq!(markers.len(), 2, "one marker per note: {texts:?}");
    assert!(markers.iter().all(|x| (x - 144.0).abs() < 0.5), "markers at 144: {markers:?}");
}

// ── Headers and footers lay out as the body does (§17.10) ───────────────────
// A band is a story laid out by the body's paragraph and table layout, so
// what the body draws a band draws too. These pin what a band must keep.

/// A table nested in a header table's cell keeps its text: the header row's
/// cell carries the nested table's cell text, below the outer cell's own.
#[test]
fn a_table_nested_in_a_header_cell_keeps_its_text() {
    let nested = tbl(&format!("<w:tr>{}</w:tr>", tc(&p("", &r("", "Innercell")))));
    let header = format!("{}<w:p/>", tbl(&format!("<w:tr>{}</w:tr>", tc(&format!("{}{nested}<w:p/>", p("", &r("", "Outercell")))))));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, &header, "<w:p/>", &p("", &r("", "body"))));
    let pages = v.pages.borrow();
    let row = pages[0].header_rows.first().expect("the header's table row");
    let texts: Vec<(String, f64)> = row.cells[0].lines.iter().map(|l| (line_text(l), l.baseline_y)).collect();
    let at = |t: &str| texts.iter().find(|(s, _)| s.contains(t)).map(|&(_, y)| y)
        .unwrap_or_else(|| panic!("{t:?} missing from the header cell: {texts:?}"));
    assert!(at("Innercell") > at("Outercell"), "the nested table sits below the outer cell's paragraph: {texts:?}");
    assert!(at("Innercell") < 96.0, "and in the header band, above the top margin: {texts:?}");
}

/// A header spans the page's text width whatever the section's columns:
/// §17.6.4 sets the columns of the section's text, and a header is not in
/// them. A line wider than one of two columns but narrower than the text
/// width stays one line, running past the first column's right edge.
#[test]
fn a_header_spans_the_text_width_in_a_two_column_section() {
    let head = "The running head of this report spans both of its columns";
    let docx = hf_docx(HF_STYLES_NO_HEADER, &p("", &r("", head)), "<w:p/>", &p("", &r("", "body")));
    let docx = unzip_replace(docx, "word/document.xml", r#"w:gutter="0"/>"#, r#"w:gutter="0"/><w:cols w:num="2" w:space="720"/>"#);
    let v = layout(docx);
    let pages = v.pages.borrow();
    let lines = &pages[0].header_lines;
    assert_eq!(lines.len(), 1, "one header line: {:?}", lines.iter().map(line_text).collect::<Vec<_>>());
    let items = line_item_positions(&lines[0]);
    let right = items.iter().map(|(_, x, w)| x + w).fold(0.0, f64::max);
    // Two columns of (624 - 48) / 2 = 288 px: the first ends at 96 + 288.
    assert!(right > 384.0 + 24.0, "the line runs past the first column (right edge {right})");
    assert!(right <= 720.5, "and stays within the text width (right edge {right})");
}

// ── Inline text boxes in every story (txbxContent, §20.4.2.38) ─────────────
// A text box set in a line draws its content wherever the line is: a header,
// a footer, a note, a table cell, another text box. Only body paragraphs laid
// a box's content out before, so a box anywhere else drew as an empty frame.

/// A run holding a VML text box 144 pt by 36 pt set in the line, whose
/// content is `content` (paragraphs).
fn inline_vml_box(content: &str) -> String {
    format!(r#"<w:r><w:pict xmlns:v="urn:schemas-microsoft-com:vml"><v:shape style="width:144pt;height:36pt"><v:textbox><w:txbxContent>{content}</w:txbxContent></v:textbox></v:shape></w:pict></w:r>"#)
}

/// The text of the lines of every text box set in `lines`, one string per box.
fn inline_box_texts(lines: &[PagedLine]) -> Vec<String> {
    lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).filter_map(|i| i.text_box.as_ref())
        .map(|tb| tb.lines.iter().map(line_text).collect::<String>())
        .collect()
}

/// Each text drawn on page `idx` with its baseline y.
fn drawn_texts(v: &Viewer, idx: u32) -> Vec<(String, f64)> {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let rec = RecordingPainter::new();
    v.paint_wml_page(idx, &rec, None).expect("paint");
    rec.take().into_iter().filter_map(|c| match c {
        DrawCmd::FillText { text, y, .. } => Some((text.replace('\u{200c}', ""), y)),
        _ => None,
    }).collect()
}

/// A text box set in a header line draws its text, in the header band.
#[test]
fn an_inline_text_box_in_a_header_draws_its_text() {
    let header = p("", &inline_vml_box(&p("", &r("", "Boxed"))));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, &header, "<w:p/>", &p("", &r("", "body"))));
    assert_eq!(inline_box_texts(&v.pages.borrow()[0].header_lines), ["Boxed"]);
    let drawn = drawn_texts(&v, 0);
    let y = drawn.iter().find(|(t, _)| t == "Boxed").map(|&(_, y)| y)
        .unwrap_or_else(|| panic!("the box's text is not drawn: {drawn:?}"));
    // The header starts 48 px down (w:header 720) and the box is 48 px tall.
    assert!(y > 48.0 && y < 96.0, "drawn at y {y}, inside the box in the header band");
}

/// A text box in a footer holding only a PAGE field shows each page's number:
/// the footer is laid out again for each page because the field sits in its
/// text box, and the box's content takes the page's value.
#[test]
fn an_inline_text_box_in_a_footer_takes_the_page_number() {
    let page_field = concat!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>9</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
    );
    let footer = p("", &inline_vml_box(&p("", page_field)));
    let body = format!("{}{}", p("", &r("", "one")), p("<w:pageBreakBefore/>", &r("", "two")));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, "<w:p/>", &footer, &body));
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 2);
    for (i, page) in pages.iter().enumerate() {
        assert_eq!(inline_box_texts(&page.footer_lines), [(i + 1).to_string()], "page {i}");
    }
}

/// A text box in a table cell draws its text, in the body and in a header.
#[test]
fn an_inline_text_box_in_a_table_cell_draws_its_text() {
    let cell_table = |text: &str| tbl(&format!("<w:tr>{}</w:tr>", tc(&p("", &inline_vml_box(&p("", &r("", text)))))));
    let header = format!("{}<w:p/>", cell_table("Headcell"));
    let body = format!("{}<w:p/>", cell_table("Bodycell"));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, &header, "<w:p/>", &body));
    let pages = v.pages.borrow();
    let body_row = pages[0].elements.iter().find_map(|e| match e {
        PageElement::TableRow(row) => Some(row),
        PageElement::Line(_) => None,
    }).expect("the body table's row");
    assert_eq!(inline_box_texts(&body_row.cells[0].lines), ["Bodycell"]);
    assert_eq!(inline_box_texts(&pages[0].header_rows[0].cells[0].lines), ["Headcell"]);
    drop(pages);
    let drawn = drawn_texts(&v, 0);
    for text in ["Bodycell", "Headcell"] {
        assert!(drawn.iter().any(|(t, _)| t == text), "{text} is drawn: {drawn:?}");
    }
}

/// A text box in a footnote draws its text when the page paints its notes.
#[test]
fn an_inline_text_box_in_a_footnote_draws_its_text() {
    let footnotes = format!(r#"<w:footnote w:id="1">{}</w:footnote>"#, p("", &inline_vml_box(&p("", &r("", "Noteboxed")))));
    let body = format!("<w:p>{}{}</w:p>", r("", "body"), note_ref("footnote", 1, false));
    let v = layout(story_lists_docx("<w:p/>", "<w:p/>", &footnotes, "", &body));
    let drawn = drawn_texts(&v, 0);
    assert!(drawn.iter().any(|(t, _)| t == "Noteboxed"), "the footnote's box text is drawn: {drawn:?}");
}

/// A text box inside a text box draws its text, which search finds; one
/// nested a level deeper still draws its frame but not its content
/// (declared: nesting is non-conformant, and one level is tolerated, a limit
/// that keeps a box-in-box chain from recursing without bound).
#[test]
fn a_text_box_draws_one_nested_box_and_no_deeper() {
    let innermost = inline_vml_box(&p("", &r("", "Third")));
    let middle = inline_vml_box(&format!("{}{}", p("", &r("", "Second")), p("", &innermost)));
    let outer = inline_vml_box(&format!("{}{}", p("", &r("", "First")), p("", &middle)));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, "<w:p/>", "<w:p/>", &p("", &outer)));
    let lines = body_lines(&v);
    let first = lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).find_map(|i| i.text_box.as_ref()).expect("the outer box");
    assert_eq!(inline_box_texts(&lines), ["First"]);
    let second = first.lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).find_map(|i| i.text_box.as_ref()).expect("the middle box");
    assert_eq!(inline_box_texts(&first.lines), ["Second"]);
    assert_eq!(inline_box_texts(&second.lines), [""], "the third level keeps its frame and draws no content");

    // The text of the box inside the box can be found, where it is drawn:
    // inside the outer box, which sits at the 96 px margin and is 192 px wide.
    let page = v.pages.borrow()[0].clone();
    let hits = v.collect_search_rects(0, &page, "Second", crate::SearchOpts::default());
    assert_eq!(hits.len(), 1, "the nested box's text is found: {}", hits.len());
    let r = hits[0].rects[0];
    assert!(r.x > 96.0 && r.x + r.w < 96.0 + 192.0, "the hit is inside the outer box: x {} w {}", r.x, r.w);
    assert!(v.collect_search_rects(0, &page, "Third", crate::SearchOpts::default()).is_empty(), "the undrawn level is not found");
}

/// A right-to-left paragraph that wraps around a float, or sits in columns
/// of unequal width, is packed again from its items in logical order, not
/// from its laid lines. A text box set in it still draws its text after that
/// re-pack: in the body, in unequal columns and in a table cell.
#[test]
fn an_inline_text_box_keeps_its_text_when_a_right_to_left_paragraph_is_packed_again() {
    let boxed = |floats: &str| format!(
        "<w:p><w:pPr><w:bidi/></w:pPr>{floats}{}{}</w:p>",
        inline_vml_box(&p("", &r("", "Boxed"))),
        r("", "after the box"),
    );
    let para = boxed(&slab("paragraph"));
    let v = layout(wps_docx(&format!("{para}{SECT_BASES}")));
    assert_eq!(inline_box_texts(&body_lines(&v)), ["Boxed"], "in the body");

    let unequal = SECT_BASES.replace(
        r#"<w:cols w:num="1"/>"#,
        r#"<w:cols w:num="2" w:space="720" w:equalWidth="0"><w:col w:w="5040" w:space="720"/><w:col w:w="2880"/></w:cols>"#,
    );
    let v = layout(wps_docx(&format!("{}{unequal}", boxed(""))));
    assert_eq!(inline_box_texts(&body_lines(&v)), ["Boxed"], "in columns of unequal width");

    let table = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="7000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="7000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="7000" w:type="dxa"/></w:tcPr>{para}</w:tc></w:tr></w:tbl><w:p/>{SECT_BASES}"#
    );
    let v = layout(wps_docx(&table));
    let pages = v.pages.borrow();
    let row = pages[0].elements.iter()
        .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .expect("a table row");
    assert_eq!(inline_box_texts(&row.cells[0].lines), ["Boxed"], "in a table cell");
}

/// Automatic text in a text box set in a line takes its colour from what is
/// behind it (§17.3.2.6), as floating boxes do: the box's own fill, or the
/// page under a box with none. A dark fill turns it white, a light fill on a
/// dark page keeps it black, and a box inside a box resolves the same way.
#[test]
fn automatic_text_in_an_inline_text_box_reads_the_box_fill() {
    // The box's own shape comes first: `content` may hold shapes of its own.
    let filled = |fill: &str, content: &str| inline_vml_box(content)
        .replacen("<v:shape ", &format!(r##"<v:shape fillcolor="#{fill}" "##), 1);
    let colours = |docx: Vec<u8>| -> Vec<(String, String)> {
        let v = layout(docx);
        let mut out = Vec::new();
        fn walk(lines: &[PagedLine], out: &mut Vec<(String, String)>) {
            for it in lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items) {
                if let Some(tb) = &it.text_box {
                    walk(&tb.lines, out);
                } else if !it.text.trim().is_empty() {
                    out.push((it.text.trim().to_owned(), it.style.color.clone()));
                }
            }
        }
        walk(&body_lines(&v), &mut out);
        out
    };
    let body = format!(
        "{}{}{}",
        p("", &filled("1F3864", &p("", &r("", "DarkFill")))),
        p("", &filled("1F3864", &p("", &filled("D9E2F3", &p("", &r("", "LightInDark")))))),
        p("", &inline_vml_box(&p("", &r("", "NoFill")))),
    );
    let docx = hf_docx(HF_STYLES_NO_HEADER, "<w:p/>", "<w:p/>", &body);
    let got = colours(docx.clone());
    let colour = |got: &[(String, String)], t: &str| got.iter().find(|(x, _)| x == t).map(|(_, c)| c.clone()).unwrap_or_else(|| format!("missing: {got:?}"));
    assert_eq!(colour(&got, "DarkFill"), "#FFFFFF");
    assert_eq!(colour(&got, "LightInDark"), "#000000", "the inner box's own light fill");
    assert_eq!(colour(&got, "NoFill"), "#000000");
    let dark_page = unzip_replace(docx, "word/document.xml", "<w:body>", r#"<w:background w:color="202020"/><w:body>"#);
    let got = colours(dark_page);
    assert_eq!(colour(&got, "NoFill"), "#FFFFFF", "a box with no fill shows the dark page");
    assert_eq!(colour(&got, "LightInDark"), "#000000");
}

// ── Links in headers and footers (§17.16.22 hyperlink, §17.10) ──────────────
// A header or footer is its own part, with its own relationships: a link's
// r:id names a relationship of the part it is written in, not of the main
// document. And a link anywhere the page draws text can be clicked.

const HYPERLINK_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";

/// `hf_docx` in which the document, the header and the footer each give rId9
/// an external link of their own (`https://body.example/`,
/// `https://header.example/`, `https://footer.example/`), the document gives
/// rId8 one too, and the header and footer give rId8 an internal target.
fn part_links_docx(header: &str, footer: &str, body: &str) -> Vec<u8> {
    let docx = hf_docx(HF_STYLES_NO_HEADER, header, footer, body);
    let docx = unzip_replace(docx, "word/header1.xml", &format!("<w:hdr {W_NS}>"), &format!("<w:hdr {W_NS} {R_NS}>"));
    let docx = unzip_replace(docx, "word/footer1.xml", &format!("<w:ftr {W_NS}>"), &format!("<w:ftr {W_NS} {R_NS}>"));
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>", &format!(
        r#"<Relationship Id="rId9" Type="{HYPERLINK_REL}" Target="https://body.example/" TargetMode="External"/><Relationship Id="rId8" Type="{HYPERLINK_REL}" Target="https://body-eight.example/" TargetMode="External"/></Relationships>"#));
    let rels = |part: &str| format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId9" Type="{HYPERLINK_REL}" Target="https://{part}.example/" TargetMode="External"/><Relationship Id="rId8" Type="{HYPERLINK_REL}" Target="{part}-notes.xml"/></Relationships>"#);
    let docx = unzip_add(docx, "word/_rels/header1.xml.rels", &rels("header"));
    unzip_add(docx, "word/_rels/footer1.xml.rels", &rels("footer"))
}

/// A link through relationship `id` around one run of `text`.
fn link_run(id: &str, text: &str) -> String {
    format!(r#"<w:hyperlink {R_NS} r:id="{id}">{}</w:hyperlink>"#, r("", text))
}

/// The link of the first item of `lines` whose text is `text`.
fn link_of(lines: &[PagedLine], text: &str) -> Option<String> {
    lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).find(|i| i.text == text)
        .unwrap_or_else(|| panic!("{text:?} not in the lines")).link.clone()
}

/// A header's and a footer's links go to their own part's targets: the
/// document's rId9 is a different link, and the parts' rId8 is internal (a
/// part in the package, not a link), so it is no link at all even though the
/// document has an external rId8.
#[test]
fn a_header_or_footer_link_goes_to_its_own_parts_target() {
    let header = p("", &format!("{}{}", link_run("rId9", "Headlink"), link_run("rId8", "Headinternal")));
    let footer = p("", &link_run("rId9", "Footlink"));
    let body = p("", &format!("{}{}", link_run("rId9", "Bodylink"), link_run("rId8", "Bodyeight")));
    let v = layout(part_links_docx(&header, &footer, &body));
    let pages = v.pages.borrow();
    assert_eq!(link_of(&pages[0].header_lines, "Headlink").as_deref(), Some("url:https://header.example/"));
    assert_eq!(link_of(&pages[0].header_lines, "Headinternal"), None, "an internal target is not a link");
    assert_eq!(link_of(&pages[0].footer_lines, "Footlink").as_deref(), Some("url:https://footer.example/"));
    drop(pages);
    let body = body_lines(&v);
    assert_eq!(link_of(&body, "Bodylink").as_deref(), Some("url:https://body.example/"));
    assert_eq!(link_of(&body, "Bodyeight").as_deref(), Some("url:https://body-eight.example/"));
}

/// A header's and a footer's links can be clicked where they are drawn: in
/// the header band above the top margin and in the footer band below the
/// bottom one, beside the body's link.
#[test]
fn header_and_footer_links_are_clickable() {
    let header = p("", &link_run("rId9", "Headlink"));
    let footer = p("", &link_run("rId9", "Footlink"));
    let v = layout(part_links_docx(&header, &footer, &p("", &link_run("rId9", "Bodylink"))));
    let rects = v.pages.borrow()[0].link_rects();
    let rect = |target: &str| rects.iter().find(|r| r.target == target)
        .unwrap_or_else(|| panic!("no rect for {target}: {rects:?}")).clone();
    let head = rect("url:https://header.example/");
    assert!(head.y > 40.0 && head.y + head.h <= 96.0, "the header link sits in the header band: {head:?}");
    assert!(head.x >= 96.0 - 0.5 && head.w > 0.0, "{head:?}");
    let foot = rect("url:https://footer.example/");
    assert!(foot.y >= 1056.0 - 96.0 && foot.y + foot.h <= 1056.0 - 48.0, "the footer link sits in the footer band: {foot:?}");
    let body = rect("url:https://body.example/");
    assert!(body.y > 80.0 && body.y + body.h < 1056.0 - 96.0, "{body:?}");
    assert_eq!(rects.len(), 3, "one rect per link: {rects:?}");
}

/// A link in a text box can be clicked where the box draws it: in a header's
/// inline box (resolved against the header's own part), in a body paragraph's
/// inline box, and in a floating box.
#[test]
fn a_link_in_a_text_box_is_clickable_where_the_box_draws_it() {
    let header = p("", &inline_vml_box(&p("", &link_run("rId9", "Boxlink"))));
    let inline = p("", &inline_vml_box(&p("", &link_run("rId9", "Inlinebodylink"))));
    let floating = format!("<w:p>{}</w:p>", story_box_drawing(true, NO_INSETS, &p("", &link_run("rId8", "Floatlink"))));
    let v = layout(part_links_docx(&header, "<w:p/>", &format!("{floating}{inline}")));
    let pages = v.pages.borrow();
    let page = &pages[0];
    // Each inline box's frame on the page, with the text of its links.
    let mut frames = Vec::new();
    for line in page.header_lines.iter().chain(page.elements.iter().filter_map(|e| match e {
        PageElement::Line(l) => Some(l),
        PageElement::TableRow(_) => None,
    })) {
        let mut x = line.segments[0].x_start;
        for item in &line.segments[0].items {
            if let Some(tb) = &item.text_box {
                frames.push((tb.painted_frame(x, line.baseline_y - line.line_height), link_of(&tb.lines, &line_text(&tb.lines[0]))));
            }
            x += item.width;
        }
    }
    let tb = &page.positioned_text_boxes[0];
    frames.push(((tb.x, tb.y, tb.width_px, tb.height_px), link_of(&tb.lines, "Floatlink")));
    let targets: Vec<Option<&str>> = frames.iter().map(|(_, t)| t.as_deref()).collect();
    assert_eq!(targets, [Some("url:https://header.example/"), Some("url:https://body.example/"), Some("url:https://body-eight.example/")]);
    let rects = page.link_rects();
    for ((fx, fy, fw, fh), target) in &frames {
        let target = target.as_deref().expect("a link");
        let r = rects.iter().find(|r| r.target == target).unwrap_or_else(|| panic!("no rect for {target}: {rects:?}"));
        // A link's rect reaches a little above its line (the rect is a line
        // tall from 0.85 of it above the baseline), so its centre is checked.
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert!(r.w > 0.0 && cx > *fx && cx < fx + fw && cy > *fy && cy < fy + fh,
            "{target}'s rect {r:?} lies in its box ({fx}, {fy}, {fw}, {fh})");
    }
}

// ── Page numbering: section restarts and formats, page fields ───────────────

/// A complex field with a one-character cached result.
fn complex_field(code: &str) -> String {
    format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> {code} </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#
    )
}

const PG: &str = r#"<w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>"#;

/// A paragraph that ends a section with `sect` (type, pgNumType), the
/// standard page and the shared footer.
fn section_end(text: &str, sect: &str) -> String {
    format!(r#"<w:p><w:pPr><w:sectPr><w:footerReference w:type="default" r:id="rId3"/>{sect}{PG}</w:sectPr></w:pPr>{}</w:p>"#, r("", text))
}

fn page_break_p(text: &str) -> String {
    format!(r#"<w:p><w:r><w:br w:type="page"/></w:r>{}</w:p>"#, r("", text))
}

/// `hf_docx` with `last` (type, pgNumType) added to the final section,
/// which alone has a header reference.
fn numbered_docx(footer: &str, body: &str, last: &str) -> Vec<u8> {
    let docx = hf_docx(HF_STYLES_NO_HEADER, "<w:p/>", footer, body);
    unzip_replace(docx, "word/document.xml", "<w:headerReference", &format!("{last}<w:headerReference"))
}

fn footer_texts(v: &Viewer) -> Vec<String> {
    v.pages.borrow().iter()
        .map(|p| p.footer_lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).map(|i| i.text.as_str()).collect())
        .collect()
}

/// §17.6.12: roman front matter, then the body restarts at 1 in decimal.
#[test]
fn sections_restart_and_format_their_page_numbers() {
    let footer = format!("<w:p>{}</w:p>", complex_field("PAGE"));
    let body = format!(
        "{}{}{}{}",
        p("", &r("", "Front A")),
        section_end("Front B", r#"<w:pgNumType w:fmt="lowerRoman" w:start="1"/>"#)
            .replacen("<w:p><w:pPr>", r#"<w:p><w:pPr><w:pageBreakBefore/>"#, 1),
        p("", &r("", "Body 1")),
        page_break_p("Body 2"),
    );
    let v = layout(numbered_docx(&footer, &body, r#"<w:pgNumType w:start="1"/>"#));
    assert_eq!(footer_texts(&v), ["i", "ii", "1", "2"]);
}

/// A right-aligned "Page X of Y" built on a right tab stop keeps its right
/// edge on the margin once the numbers gain a digit: the footer is laid out
/// for each page with that page's values, so the tab places the real text.
#[test]
fn page_x_of_y_on_a_right_tab_stays_inside_the_margin() {
    let footer = format!(
        r#"<w:p><w:pPr><w:tabs><w:tab w:val="right" w:pos="9360"/></w:tabs></w:pPr><w:r><w:tab/><w:t xml:space="preserve">Page </w:t></w:r>{}<w:r><w:t xml:space="preserve"> of </w:t></w:r>{}</w:p>"#,
        complex_field("PAGE"),
        complex_field("NUMPAGES"),
    );
    let body: String = std::iter::once(p("", &r("", "p1"))).chain((2..=12).map(|i| page_break_p(&format!("p{i}")))).collect();
    let v = layout(numbered_docx(&footer, &body, ""));
    assert_eq!(footer_texts(&v)[9], "\tPage 10 of 12");
    let pages = v.pages.borrow();
    let line = &pages[9].footer_lines[0];
    let seg = line.segments.last().unwrap();
    let right = seg.x_start + seg.items.iter().map(|i| i.width).sum::<f64>();
    assert!((right - 720.0).abs() < 0.5, "right edge {right}, margin at 720");
}

/// §17.6.22: an oddPage section that would start on an even number is
/// preceded by a blank page; one that restarts at 1 needs none.
#[test]
fn odd_page_sections_start_on_an_odd_number() {
    let footer = format!("<w:p>{}</w:p>", complex_field("PAGE"));
    let body = format!("{}{}", section_end("One", ""), p("", &r("", "Two")));
    let v = layout(numbered_docx(&footer, &body, r#"<w:type w:val="oddPage"/>"#));
    {
        let pages = v.pages.borrow();
        assert_eq!(pages.len(), 3, "a blank page pads to page 3");
        assert!(pages[1].elements.is_empty(), "the padding page is blank");
        assert_eq!((pages[1].section_idx, pages[2].number), (0, 3));
    }
    let v = layout(numbered_docx(&footer, &body, r#"<w:type w:val="oddPage"/><w:pgNumType w:start="1"/>"#));
    assert_eq!(v.pages.borrow().len(), 2, "a restart at 1 is already odd");
}

/// SECTION, SECTIONPAGES and PAGE \* ArabicDash (§17.16.5, §17.16.4.3).
#[test]
fn section_fields_and_dashed_page_numbers() {
    let footer = format!(
        r#"<w:p><w:r><w:t>S</w:t></w:r>{}<w:r><w:t xml:space="preserve"> of </w:t></w:r>{}<w:r><w:t xml:space="preserve"> </w:t></w:r>{}</w:p>"#,
        complex_field("SECTION"),
        complex_field("SECTIONPAGES"),
        complex_field(r"PAGE \* ArabicDash"),
    );
    let body = format!("{}{}{}", p("", &r("", "a")), section_end("b", "").replacen("<w:p><w:pPr>", "<w:p><w:pPr><w:pageBreakBefore/>", 1), p("", &r("", "c")));
    let v = layout(numbered_docx(&footer, &body, ""));
    assert_eq!(footer_texts(&v), ["S1 of 2 - 1 -", "S1 of 2 - 2 -", "S2 of 1 - 3 -"]);
}

// ── Breaks: position inside a run, column breaks, breaks in columns ─────────

/// Each page's body text, item texts joined.
fn page_texts(v: &Viewer) -> Vec<String> {
    v.pages.borrow().iter()
        .map(|p| p.elements.iter().filter_map(|e| match e {
            PageElement::Line(l) => Some(l.segments.iter().flat_map(|s| &s.items).map(|i| i.text.as_str()).collect::<String>()),
            _ => None,
        }).collect::<Vec<_>>().join("|"))
        .collect()
}

/// A body of `runs` in one paragraph, in `cols` columns.
fn breaks_docx(runs: &str, cols: u32) -> Vec<u8> {
    let docx = numbering_docx("", "", &format!("<w:p>{runs}</w:p>"));
    if cols < 2 {
        return docx;
    }
    unzip_replace(docx, "word/document.xml", r#"<w:pgSz w:w="12240" w:h="15840"/>"#,
        &format!(r#"<w:pgSz w:w="12240" w:h="15840"/><w:cols w:num="{cols}" w:space="720"/>"#))
}

/// Text after a page break in the same run starts the next page; two breaks
/// make two pages (§17.3.3.1).
#[test]
fn a_page_break_inside_a_run_splits_it_where_it_stands() {
    let v = layout(breaks_docx(r#"<w:r><w:t>before</w:t><w:br w:type="page"/><w:t>after</w:t></w:r>"#, 1));
    assert_eq!(page_texts(&v), ["before", "after"]);
    let v = layout(breaks_docx(r#"<w:r><w:t>a</w:t><w:br w:type="page"/><w:br w:type="page"/><w:t>c</w:t></w:r>"#, 1));
    assert_eq!(page_texts(&v).len(), 3, "two breaks, three pages: {:?}", page_texts(&v));
}

/// A break in a run of its own, as Word writes it, breaks wherever the text
/// before it ends (§17.3.3.1). The words grow by one letter at a time, so that
/// one of them fills its line and only the space after it runs past the end.
#[test]
fn a_break_after_a_full_line_still_breaks() {
    let broken = |br: &str| -> Vec<usize> {
        (150..230).filter(|&n| {
            let word = "i".repeat(n);
            let v = layout(breaks_docx(&format!(r#"{}<w:r><w:br w:type="{br}"/></w:r>{}"#, r("", &format!("{word} ")), r("", "after")), 1));
            page_texts(&v).len() != 2
        }).collect()
    };
    assert_eq!(broken("page"), [0_usize; 0], "word lengths whose page break is lost");
    assert_eq!(broken("column"), [0_usize; 0], "word lengths whose column break is lost");
}

/// The same beside a floating object, whose lines another packer breaks.
#[test]
fn a_break_after_a_full_line_beside_a_float_still_breaks() {
    let pages = |n: usize, tail: &str| layout(floated_para_docx("", &format!("{} ", "i".repeat(n)), tail)).pages.borrow().len();
    let lost: Vec<usize> = (60..230)
        .filter(|&n| pages(n, r#"<w:r><w:br w:type="page"/></w:r><w:r><w:t>after</w:t></w:r>"#) != pages(n, "") + 1)
        .collect();
    assert_eq!(lost, [0_usize; 0], "word lengths whose page break is lost");
}

/// §17.18.4: a column break moves to the next column; in a single-column
/// section it starts a new page. A page break in a multi-column section
/// starts a new page, not the next column.
#[test]
fn column_and_page_breaks_in_columns() {
    let two_col = |br: &str| layout(breaks_docx(&format!(r#"<w:r><w:t>left</w:t><w:br w:type="{br}"/><w:t>right</w:t></w:r>"#), 2));
    let v = two_col("column");
    assert_eq!(page_texts(&v), ["left|right"], "both columns on one page");
    {
        let pages = v.pages.borrow();
        let xs: Vec<f64> = pages[0].elements.iter().filter_map(|e| match e {
            PageElement::Line(l) => Some(l.segments[0].x_start),
            _ => None,
        }).collect();
        assert!(xs[1] > xs[0] + 200.0, "the text after the break is in column 2: {xs:?}");
    }
    assert_eq!(page_texts(&two_col("page")), ["left", "right"]);
    let one_col = layout(breaks_docx(r#"<w:r><w:t>one</w:t><w:br w:type="column"/><w:t>two</w:t></w:r>"#, 1));
    assert_eq!(page_texts(&one_col), ["one", "two"]);
}

/// `docx`, a [`breaks_docx`] in two columns, with the columns at the same
/// distance but of unequal width.
fn unequal(docx: Vec<u8>) -> Vec<u8> {
    unzip_replace(docx, "word/document.xml", r#"<w:cols w:num="2" w:space="720"/>"#,
        r#"<w:cols w:num="2" w:space="720" w:equalWidth="0"><w:col w:w="2800" w:space="720"/><w:col w:w="5840"/></w:cols>"#)
}

/// Columns of unequal width break as equal ones do, also where the break ends
/// its paragraph.
#[test]
fn column_and_page_breaks_in_unequal_columns() {
    let t = |t: &str| format!("<w:r><w:t>{t}</w:t></w:r>");
    let br = |kind: &str| format!(r#"<w:r><w:br w:type="{kind}"/></w:r>"#);
    for then in ["", "</w:p><w:p>"] {
        let doc = |kind: &str| layout(unequal(breaks_docx(&[&t("left"), &br(kind), then, &t("right")].concat(), 2)));
        let v = doc("column");
        let pages = v.pages.borrow();
        assert_eq!(pages.len(), 1, "both columns on one page");
        let lines: Vec<(String, f64)> = pages[0].elements.iter().filter_map(|e| match e {
            PageElement::Line(l) => Some((l.segments.iter().flat_map(|s| &s.items).map(|i| i.text.trim()).collect(), l.segments[0].x_start)),
            _ => None,
        }).collect();
        assert_eq!(lines.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["left", "right"]);
        assert!(lines[1].1 > lines[0].1 + 200.0, "the text after the break is in column 2: {lines:?}");
        assert_eq!(page_texts(&doc("page")), ["left", "right"]);
    }
}

/// An empty paragraph is a line high (§17.3.1.29) in columns of any width.
#[test]
fn an_empty_paragraph_keeps_its_height_in_unequal_columns() {
    let drop = |docx: Vec<u8>| {
        let ys: Vec<f64> = body_lines(&layout(docx)).iter().filter(|l| !l.segments.iter().all(|s| s.items.is_empty())).map(|l| l.baseline_y).collect();
        ys[1] - ys[0]
    };
    let equal = breaks_docx("<w:r><w:t>above</w:t></w:r></w:p><w:p/><w:p><w:r><w:t>below</w:t></w:r>", 2);
    assert_eq!(drop(unequal(equal.clone())), drop(equal));
}

/// Columns before a continuous section are balanced, and the last is not left
/// with the lines the mean height did not divide into.
#[test]
fn balanced_columns_share_the_lines_out() {
    let sect = |n: u32| format!(r#"<w:sectPr><w:type w:val="continuous"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="{n}" w:space="720"/></w:sectPr>"#);
    let t = |i: usize| format!("<w:r><w:t>l{i}</w:t></w:r>");
    for (lines, cols, want) in [(7, 4, vec![2, 2, 2, 1]), (6, 2, vec![3, 3]), (6, 3, vec![2, 2, 2])] {
        let body: String = (1..lines).map(|i| p("", &t(i))).collect();
        let docx = unzip_replace(
            numbering_docx("", "", &format!("{body}<w:p><w:pPr>{}</w:pPr>{}</w:p><w:p/>", sect(cols), t(lines))), "word/document.xml",
            "<w:p/><w:sectPr>", r#"<w:p/><w:sectPr><w:type w:val="continuous"/>"#);
        let mut held: std::collections::BTreeMap<i64, usize> = Default::default();
        for l in body_lines(&layout(docx)).iter().filter(|l| l.segments.iter().any(|s| !s.items.is_empty())) {
            *held.entry(l.segments[0].x_start as i64).or_default() += 1;
        }
        assert_eq!(held.into_values().collect::<Vec<_>>(), want, "{lines} lines in {cols} columns");
    }
}

/// A continuous section starts below all the text above it on the page
/// (§17.6.22), so below the tallest column of the section before it and not
/// below the last one.
#[test]
fn a_continuous_section_starts_below_the_tallest_column() {
    const TWO: &str = r#"<w:cols w:num="2" w:space="720"/>"#;
    let sect = |cols: &str| format!(r#"<w:sectPr><w:type w:val="continuous"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>{cols}</w:sectPr>"#);
    let t = |t: &str| format!("<w:r><w:t>{t}</w:t></w:r>");
    let br = r#"<w:r><w:br w:type="column"/></w:r>"#;
    let ends = |cols: &str, last: &str| format!("<w:p><w:pPr>{}</w:pPr>{last}</w:p>", sect(cols));
    let l = |n: usize| (0..n).map(|i| p("", &t(&format!("l{i}")))).collect::<String>();
    let mut wrong = Vec::new();
    for (what, sections) in [
        ("a column break", [l(4), format!("<w:p>{}{br}</w:p>", t("l4")), ends(TWO, &t("r"))].concat()),
        ("a column break that ends the section", [l(4), ends(TWO, &[&t("l4"), br].concat())].concat()),
        ("balanced columns", [l(6), ends(TWO, &t("l6"))].concat()),
        ("balanced columns under a title", [ends("", &t("title")), l(6), ends(TWO, &t("l6"))].concat()),
    ] {
        let docx = unzip_replace(
            numbering_docx("", "", &(sections + &p("", &t("after")))), "word/document.xml",
            "after</w:t></w:r></w:p><w:sectPr>", r#"after</w:t></w:r></w:p><w:sectPr><w:type w:val="continuous"/>"#);
        let v = layout(docx);
        assert_eq!(v.pages.borrow().len(), 1, "{what}");
        let lines = body_lines(&v);
        let (after, above) = lines.split_last().expect("lines");
        let lowest = above.iter().map(|l| l.baseline_y).fold(0.0, f64::max);
        if (after.baseline_y - lowest - after.line_height).abs() > 0.5 {
            wrong.push(format!("{what}: the text after is at {:.1}, the lowest line above at {lowest:.1}", after.baseline_y));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

// ── Spaces that fall at a wrap, when the lines are broken again ─────────────

/// `n` numbered words of uneven length, each word and each space a run of its
/// own, as an edited document often has them.
fn spaced_runs(n: usize) -> String {
    (0..n).map(|i| format!("{}{}", r("", &format!("w{i}{}", "x".repeat(i * i % 13 + i % 5))), r("", " "))).collect()
}

/// The pairs of words `lines` set side by side with no space between them.
fn joined_words<'a>(lines: impl Iterator<Item = &'a PagedLine>) -> Vec<String> {
    let mut joined = Vec::new();
    for items in lines.flat_map(|l| &l.segments).map(|s| &s.items) {
        for (a, b) in items.iter().zip(items.iter().skip(1)) {
            if [a, b].iter().all(|i| !i.is_only_whitespace()) && !a.text.ends_with(' ') {
                joined.push(format!("{}{}", a.text, b.text));
            }
        }
    }
    joined
}

fn assert_no_joined_words(what: &str, docx: Vec<u8>, pages_at_least: usize) {
    let v = layout(docx);
    let pages = v.pages.borrow();
    assert!(pages.len() >= pages_at_least, "{what}: {} pages", pages.len());
    let joined: Vec<String> = pages.iter().flat_map(|p| joined_words(p.elements.iter().filter_map(|e| if let PageElement::Line(l) = e { Some(l) } else { None }))).collect();
    assert_eq!(joined, Vec::<String>::new(), "{what}");
}

/// Text set in columns of unequal width is broken again at each column's own
/// width (§17.6.4), and again where it runs on to the next one.
#[test]
fn unequal_columns_keep_the_spaces_between_words() {
    let docx = unzip_replace(
        breaks_docx(&spaced_runs(2500), 1),
        "word/document.xml",
        r#"<w:pgSz w:w="12240" w:h="15840"/>"#,
        r#"<w:pgSz w:w="12240" w:h="15840"/><w:cols w:num="2" w:space="720" w:equalWidth="0"><w:col w:w="2800" w:space="720"/><w:col w:w="5840"/></w:cols>"#,
    );
    assert_no_joined_words("unequal columns", docx, 3);
}

/// Text beside a floating object is broken again around it (§20.4.2.17), and
/// again on the page it runs on to.
#[test]
fn text_around_a_float_keeps_the_spaces_between_words() {
    assert_no_joined_words("around a float", floated_para_docx("", "", &spaced_runs(2500)), 3);
}

/// The same for a floating object in a table cell.
#[test]
fn text_around_a_float_in_a_cell_keeps_the_spaces_between_words() {
    let docx = unzip_replace(
        cell_float_nested_table_docx(false, r#"<wp:wrapSquare wrapText="right"/>"#, "1"),
        "word/document.xml", &r("", &filler(0, 6)), &spaced_runs(400),
    );
    let v = layout(docx);
    let pages = v.pages.borrow();
    let cells: Vec<String> = pages.iter().flat_map(|p| &p.elements)
        .filter_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .flat_map(|r| &r.cells).flat_map(|c| joined_words(c.lines.iter())).collect();
    assert!(cell_has_text(&only_row(&pages[0]).cells[0], "w10"), "the cell holds the words");
    assert_eq!(cells, Vec::<String>::new());
}

/// Right-to-left text that runs on to another column or page goes on with the
/// words that follow (UAX #9 orders the words of a line, not the lines), also
/// where its lines are broken again there.
#[test]
fn right_to_left_text_broken_again_goes_on_where_it_stopped() {
    let hebrew = |n: usize| r("", &"שלום עולם ובדיקה נוספת ".repeat(n));
    let columns = unzip_replace(
        breaks_docx(&hebrew(300), 1), "word/document.xml",
        r#"<w:pgSz w:w="12240" w:h="15840"/>"#,
        r#"<w:pgSz w:w="12240" w:h="15840"/><w:cols w:num="2" w:space="720" w:equalWidth="0"><w:col w:w="2800" w:space="720"/><w:col w:w="5840"/></w:cols>"#,
    );
    let float = floated_para_docx("<w:bidi/>", "", &hebrew(400));
    // The picture does not fit under its anchor, so it waits for the page the
    // paragraph runs on to, and the lines there are broken again around it.
    let late_float = unzip_replace(deferred_image_docx(), "word/document.xml", &r("", &filler(6, 6)), &hebrew(80));

    for (route, docx) in [("columns", columns), ("float", float), ("late float", late_float)] {
        let v = layout(docx);
        let mut last: Option<(u32, u32)> = None;
        let mut lines = 0;
        for l in body_lines(&v) {
            let at: Vec<u32> = l.segments.iter().flat_map(|s| &s.items)
                .filter(|i| i.text.contains(|c| ('א'..='ת').contains(&c))).map(|i| i.char_start).collect();
            let (Some(&first), Some(&end)) = (at.iter().min(), at.iter().max()) else { continue };
            if let Some((page_line, before)) = last {
                assert!(first > before, "{route}: line {} starts at {first}, after {before}", page_line + 1);
            }
            last = Some((lines, end));
            lines += 1;
        }
        assert!(lines > 20, "{route}: {lines} lines");
    }
}

// ── Absolute position tabs (§17.3.3.23) ─────────────────────────────────────

/// Where each item of a line starts and ends.
fn item_spans(line: &PagedLine) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for seg in &line.segments {
        let mut x = seg.x_start;
        for i in &seg.items {
            out.push((i.text.clone(), x, x + i.width));
            x += i.width;
        }
    }
    out
}

/// Word's three-part header: text, a centre tab and a right tab relative to
/// the margins. No tab stops are defined; the tabs still reach the centre
/// (408 = 96 + 624/2) and the right margin (720).
#[test]
fn absolute_tabs_reach_the_centre_and_the_right_margin() {
    let ptab = |a: &str| format!(r#"<w:r><w:ptab w:relativeTo="margin" w:alignment="{a}" w:leader="none"/></w:r>"#);
    let footer = format!(
        "<w:p>{}{}{}{}{}</w:p>",
        r("", "Title"), ptab("center"), r("", "Mid"), ptab("right"), r("", "End"),
    );
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, "<w:p/>", &footer, &p("", &r("", "body"))));
    let pages = v.pages.borrow();
    let spans = item_spans(&pages[0].footer_lines[0]);
    let find = |t: &str| spans.iter().find(|(s, ..)| s == t).unwrap().clone();
    let (_, mid_l, mid_r) = find("Mid");
    let (_, _, end_r) = find("End");
    assert!(((mid_l + mid_r) / 2.0 - 408.0).abs() < 0.5, "Mid centred at 408: {mid_l}..{mid_r}");
    assert!((end_r - 720.0).abs() < 0.5, "End ends at the margin: {end_r}");
}

/// An absolute tab whose position the pen has passed moves to it on the
/// next line.
#[test]
fn an_absolute_tab_behind_the_pen_goes_to_the_next_line() {
    let ptab = r#"<w:r><w:ptab w:relativeTo="margin" w:alignment="left" w:leader="none"/></w:r>"#;
    let body = p("", &format!("{}{ptab}{}", r("", "Long enough to pass the left margin"), r("", "Next")));
    let v = layout(numbering_docx("", "", &body));
    let lines = body_lines(&v);
    assert_eq!(lines.len(), 2, "the tab wraps");
    let spans = item_spans(&lines[1]);
    let next = spans.iter().find(|(s, ..)| s == "Next").unwrap();
    assert!((next.1 - 96.0).abs() < 0.5, "Next starts at the margin: {}", next.1);
}

// ── Complex fields: one-run fields, missing results, nesting, field links ───

fn fld_char(kind: &str) -> String {
    format!(r#"<w:fldChar w:fldCharType="{kind}"/>"#)
}

fn instr(code: &str) -> String {
    format!(r#"<w:instrText xml:space="preserve"> {code} </w:instrText>"#)
}

/// python-docx's page-number recipe puts begin, the instruction and end in
/// one run with no stored result; the footer still shows the number.
#[test]
fn a_one_run_page_field_without_a_result_shows_the_number() {
    let footer = format!("<w:p><w:r>{}{}{}</w:r></w:p>", fld_char("begin"), instr("PAGE"), fld_char("end"));
    let body = format!("{}{}", p("", &r("", "one")), page_break_p("two"));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, "<w:p/>", &footer, &body));
    assert_eq!(footer_texts(&v), ["1", "2"]);
}

/// A field nested in another field's instruction is part of that code: in
/// { IF { PAGE } < { NUMPAGES } "Continued" "" } only the outer result shows.
#[test]
fn a_field_nested_in_an_instruction_shows_nothing() {
    let nested = |code: &str| format!(
        "<w:r>{}</w:r><w:r>{}</w:r><w:r>{}</w:r><w:r><w:t>9</w:t></w:r><w:r>{}</w:r>",
        fld_char("begin"), instr(code), fld_char("separate"), fld_char("end"),
    );
    let runs = format!(
        r#"<w:r>{}</w:r><w:r>{}</w:r>{}<w:r>{}</w:r>{}<w:r>{}</w:r><w:r>{}</w:r><w:r><w:t>Continued</w:t></w:r><w:r>{}</w:r>"#,
        fld_char("begin"), instr("IF"), nested("PAGE"), instr("&lt;"), nested("NUMPAGES"),
        instr(r#""Continued" """#), fld_char("separate"), fld_char("end"),
    );
    let v = layout(numbering_docx("", "", &format!("<w:p>{runs}</w:p>")));
    assert_eq!(page_texts(&v), ["Continued"]);
}

/// HYPERLINK fields and \h references link like w:hyperlink does.
#[test]
fn hyperlink_and_page_reference_fields_are_links() {
    let field = |code: &str, text: &str| format!(
        "<w:r>{}</w:r><w:r>{}</w:r><w:r>{}</w:r><w:r><w:t>{text}</w:t></w:r><w:r>{}</w:r>",
        fld_char("begin"), instr(code), fld_char("separate"), fld_char("end"),
    );
    let body = format!(
        "<w:p>{}</w:p><w:p>{}</w:p>",
        field(r#"HYPERLINK "https://example.com""#, "site"),
        field(r"PAGEREF _Toc1 \h", "3"),
    );
    let v = layout(numbering_docx("", "", &body));
    let lines = body_lines(&v);
    let link_of = |l: &PagedLine| l.segments[0].items[0].link.clone();
    assert_eq!(link_of(&lines[0]).as_deref(), Some("url:https://example.com"));
    assert_eq!(link_of(&lines[1]).as_deref(), Some("anchor:_Toc1"));
}

// ── Pagination controls: keepNext chains, orphans (§17.3.1.15, §17.3.1.44) ──

/// Lines of exactly 16px and no paragraph spacing: 54 lines fill a page.
fn paged_docx(body: &str) -> Vec<u8> {
    let docx = numbering_docx("", "", body);
    unzip_replace(
        docx,
        "word/styles.xml",
        "<w:pPrDefault><w:pPr/></w:pPrDefault>",
        r#"<w:pPrDefault><w:pPr><w:widowControl/><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="exact"/></w:pPr></w:pPrDefault>"#,
    )
}

fn fillers(n: usize) -> String {
    (0..n).map(|i| p("", &r("", &format!("f{i}")))).collect()
}

/// Which page the line starting with `text` lands on.
fn page_of(v: &Viewer, text: &str) -> usize {
    page_texts(v).iter().position(|t| t.split('|').any(|l| l.starts_with(text))).unwrap_or(usize::MAX)
}

/// A keepNext chain moves together: Heading 1 and Heading 2 fit at the foot
/// of page 1, the body's first line does not, so all three start page 2.
#[test]
fn a_keep_with_next_chain_moves_together() {
    let keep = "<w:keepNext/>";
    let body = format!("{}{}{}{}", fillers(52), p(keep, &r("", "H1")), p(keep, &r("", "H2")), p("", &r("", "Body")));
    let v = layout(paged_docx(&body));
    assert_eq!((page_of(&v, "H1"), page_of(&v, "H2"), page_of(&v, "Body")), (1, 1, 1));
}

/// An orphan: only the first of a two-line paragraph's lines fits, so the
/// paragraph starts the next page.
#[test]
fn widow_control_prevents_an_orphaned_first_line() {
    let body = format!("{}{}", fillers(53), p("", r#"<w:r><w:t>first</w:t><w:br/><w:t>second</w:t></w:r>"#));
    let v = layout(paged_docx(&body));
    assert_eq!((page_of(&v, "first"), page_of(&v, "second")), (1, 1));
}

/// keepNext cannot hold a paragraph to one that starts a new page anyway;
/// the heading, on the last line of page 1, stays where it is.
#[test]
fn keep_with_next_does_not_follow_a_page_break_before() {
    let body = format!("{}{}{}", fillers(53), p("<w:keepNext/>", &r("", "Heading")), p("<w:pageBreakBefore/>", &r("", "Next")));
    let v = layout(paged_docx(&body));
    assert_eq!((page_of(&v, "Heading"), page_of(&v, "Next")), (0, 1));
}

// ── Note numbering (§17.11) ─────────────────────────────────────────────────

fn note_ref(kind: &str, id: i64, custom: bool) -> String {
    let custom = if custom { r#" w:customMarkFollows="1""# } else { "" };
    format!(r#"<w:r><w:{kind}Reference w:id="{id}"{custom}/></w:r>"#)
}

/// The note marks the body shows, in order.
fn note_marks(v: &Viewer) -> Vec<String> {
    body_lines(v).iter().flat_map(|l| l.segments.iter().flat_map(|s| &s.items))
        .filter(|i| i.footnote_id.is_some() || i.endnote_id.is_some())
        .map(|i| i.text.clone())
        .collect()
}

/// Footnotes count on across paragraphs; endnotes count separately, in
/// lower-case roman; a custom mark takes no number and does not advance it.
#[test]
fn notes_number_through_the_document() {
    let body = format!(
        "<w:p>{}</w:p><w:p>{}{}</w:p><w:p>{}{}</w:p>",
        note_ref("footnote", 1, false),
        note_ref("footnote", 2, true), note_ref("endnote", 1, false),
        note_ref("footnote", 3, false), note_ref("endnote", 2, false),
    );
    let v = layout(numbering_docx("", "", &body));
    assert_eq!(note_marks(&v), ["1", "i", "2", "ii"]);
}

/// A section's footnotePr overrides the document: here eachSect restarts and
/// a chicago format (§17.11.19, §17.11.17).
#[test]
fn a_section_restarts_and_formats_its_footnotes() {
    let fpr = r#"<w:footnotePr><w:numFmt w:val="chicago"/><w:numRestart w:val="eachSect"/></w:footnotePr>"#;
    let body = format!(
        r#"<w:p>{}{}</w:p><w:p><w:pPr><w:sectPr>{fpr}{PG}</w:sectPr></w:pPr></w:p><w:p>{}</w:p>"#,
        note_ref("footnote", 1, false), note_ref("footnote", 2, false), note_ref("footnote", 3, false),
    );
    let docx = numbering_docx("", "", &body);
    let docx = unzip_replace(docx, "word/document.xml", "<w:sectPr>\n  <w:pgSz", &format!("<w:sectPr>{fpr}\n  <w:pgSz"));
    assert_eq!(note_marks(&layout(docx)), ["*", "\u{2020}", "*"]);
}

/// A note's own mark (footnoteRef) writes the number its reference shows.
#[test]
fn a_note_writes_its_own_mark() {
    use crate::wml::notes::{within_note, NoteKind};
    let para: ooxml_wml::types::Paragraph = {
        let xml = format!(r#"<w:p {W_NS}><w:r><w:footnoteRef/></w:r><w:r><w:t>Note text</w:t></w:r></w:p>"#);
        let mut reader = quick_xml::Reader::from_reader(std::io::Cursor::new(xml.as_bytes()));
        let mut buf = Vec::new();
        loop {
            if let Ok(quick_xml::events::Event::Start(e)) = reader.read_event_into(&mut buf) {
                break <ooxml_wml::types::Paragraph as ooxml_xml::FromXml>::from_xml(&mut reader, &e, false).unwrap();
            }
        }
    };
    let (items, ..) = within_note(NoteKind::Foot, Some("7".into()), || {
        crate::wml::linebreak::collect_items(
            &crate::engine::fonts::FontCache::new(), &para, &ooxml_wml::ext::StyleContext::default(),
            &crate::engine::fonts::ThemeFonts::empty(), &[],
        ).unwrap()
    });
    assert_eq!(items[0].text, "7");
}

/// The note band draws each note's text below a black separator rule (the
/// note is laid out as a block band; separator notes are not drawn as notes).
#[test]
fn the_note_band_draws_the_note_below_a_black_separator() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/footnote/footnote-basic.docx"))
        .expect("fixture");
    let v = layout(bytes);
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint page 0");
    let cmds = rec.take();
    // Text is drawn with zero-width non-joiners between letters (kerning off).
    let texts: Vec<String> = cmds.iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } => Some(text.replace('\u{200c}', "")),
        _ => None,
    }).collect();
    assert!(texts.iter().any(|t| t.contains("Footnote")), "note text drawn: {texts:?}");
    assert!(cmds.iter().any(|c| matches!(c, DrawCmd::SetStrokeStyle(s) if s == "#000000")), "black separator");
}

// ── Comment anchoring and card text (§17.13.4) ──────────────────────────────

fn comment_docx(body: &str, comments: &str) -> Vec<u8> {
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W_NS} {R_NS}><w:body>{body}<w:sectPr>{PG}</w:sectPr></w:body></w:document>"#
    );
    let comments = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments {W_NS}>{comments}</w:comments>"#);
    build_docx(&[
        ("[Content_Types].xml", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/></Types>"#.to_string()),
        ("_rels/.rels", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string()),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/></Relationships>"#.to_string()),
        ("word/comments.xml", comments),
    ])
}

fn comment(id: i64, body: &str) -> String {
    format!(r#"<w:comment w:id="{id}" w:author="A" w:initials="A">{body}</w:comment>"#)
}

/// A range start with no end anchors its comment without shading the rest
/// of the document; a reference alone, or an end alone, still anchors one;
/// a repeated id is one comment.
#[test]
fn comment_anchors_survive_broken_ranges() {
    let body = format!(
        "<w:p>{}{}</w:p><w:p>{}</w:p><w:p>{}<w:r><w:commentReference w:id=\"6\"/></w:r></w:p><w:p>{}<w:commentRangeEnd w:id=\"7\"/></w:p>",
        r#"<w:commentRangeStart w:id="5"/>"#, r("", "opened"), r("", "later text"), r("", "point"), r("", "end only"),
    );
    let comments = [comment(5, "<w:p/>"), comment(6, "<w:p/>"), comment(7, "<w:p/>"), comment(7, "<w:p/>")].concat();
    let v = layout(comment_docx(&body, &comments));
    let shaded = body_lines(&v).iter().flat_map(|l| l.segments.iter().flat_map(|s| &s.items))
        .any(|i| !i.comment_ids.is_empty());
    assert!(!shaded, "an unclosed range shades nothing");
    let ids: Vec<i64> = v.resolve_comments().iter().map(|(m, ..)| m.id).collect();
    assert_eq!(ids, [5, 6, 7]);
}

/// The card's text comes from every paragraph, inside tables too, with the
/// runs of a hyperlink.
#[test]
fn comment_text_reads_wrappers_and_tables() {
    let body = format!("<w:p>{}{}<w:commentRangeEnd w:id=\"1\"/></w:p>", r#"<w:commentRangeStart w:id="1"/>"#, r("", "x"));
    let card = format!(
        r#"<w:p><w:hyperlink w:anchor="a">{}</w:hyperlink></w:p><w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl><w:p/>"#,
        r("", "linked words"), r("", "cell words"),
    );
    let v = layout(comment_docx(&body, &comment(1, &card)));
    let text = v.resolve_comments()[0].0.text.clone();
    assert_eq!(text, "linked words\ncell words\n", "the empty paragraph after the table is a line too");
}

/// §17.6.22: a continuous section in two columns, starting below a
/// full-width title and running onto the next page, starts its second
/// column below the title too, not at the page top over it.
#[test]
fn continuous_columns_start_below_the_band_above_them() {
    let body = format!("{}{}", section_end("Title of the newsletter", ""), fillers(150));
    let docx = numbering_docx("", "", &body);
    let docx = unzip_replace(docx, "word/document.xml", "<w:sectPr>\n  <w:pgSz",
        r#"<w:sectPr><w:type w:val="continuous"/><w:cols w:num="2" w:space="720"/>
  <w:pgSz"#);
    let v = layout(docx);
    let pages = v.pages.borrow();
    assert!(pages.len() > 1, "the columns run onto page 2");
    let lines: Vec<(f64, f64)> = pages[0].elements.iter().filter_map(|e| match e {
        PageElement::Line(l) => Some((l.segments[0].x_start, l.baseline_y)),
        _ => None,
    }).collect();
    let title_y = lines[0].1;
    let col2_top = lines.iter().filter(|(x, _)| *x > 400.0).map(|(_, y)| *y).fold(f64::INFINITY, f64::min);
    assert!(col2_top > title_y, "column 2 starts at {col2_top}, below the title at {title_y}");
}

// ── Table borders: outer frame, conflicts, regions, diagonals (§17.4) ───────

/// A table from rows of raw `<w:tc>` XML, on a two-column grid, with
/// `tbl_pr` inside its tblPr.
fn bordered_table_docx(tbl_pr: &str, rows: &[&str], styles: &str) -> Vec<u8> {
    let rows: String = rows.iter().map(|r| format!("<w:tr>{r}</w:tr>")).collect();
    let body = format!(
        r#"<w:tbl><w:tblPr>{tbl_pr}<w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>{rows}</w:tbl><w:p/>"#
    );
    numbering_docx(styles, "", &body)
}

fn bcell(props: &str, text: &str) -> String {
    format!(r#"<w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/>{props}</w:tcPr>{}</w:tc>"#, p("", &r("", text)))
}

const GRID: &str = r#"<w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="thick" w:sz="24" w:color="FF0000"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="dotted" w:sz="4"/></w:tblBorders>"#;

fn table_rows_of(v: &Viewer) -> Vec<PagedTableRow> {
    v.pages.borrow()[0].elements.iter().filter_map(|e| match e {
        PageElement::TableRow(r) => Some(r.clone()),
        _ => None,
    }).collect()
}

/// The last cell of a row whose cell spans both grid columns still takes
/// the table's right border, not insideV.
#[test]
fn a_spanning_cell_keeps_the_table_frame() {
    let span = bcell(r#"<w:gridSpan w:val="2"/>"#, "wide").replace(r#"w:w="2000" w:type="dxa"/>"#, r#"w:w="4000" w:type="dxa"/>"#);
    let v = layout(bordered_table_docx(GRID, &[&format!("{}{}", bcell("", "a"), bcell("", "b")), &span], ""));
    let rows = table_rows_of(&v);
    let right = rows[1].cells[0].border_right.as_ref().expect("a right border");
    assert_eq!(right.color, "#FF0000", "the table's thick red right border");
}

/// §17.4.66: a cell's own border beats the table's inside border it meets;
/// both cells draw the winner.
#[test]
fn a_cell_border_wins_its_shared_edge() {
    let red = r#"<w:tcBorders><w:right w:val="single" w:sz="18" w:color="C00000"/></w:tcBorders>"#;
    let v = layout(bordered_table_docx(GRID, &[&format!("{}{}", bcell(red, "a"), bcell("", "b"))], ""));
    let rows = table_rows_of(&v);
    let (a, b) = (&rows[0].cells[0], &rows[0].cells[1]);
    assert_eq!(a.border_right.as_ref().map(|e| e.color.as_str()), Some("#C00000"));
    assert_eq!(b.border_left, a.border_right, "the neighbour draws the same winning line");
}

/// A table-style header region's borders draw its outline; its insideV
/// (nil here) governs the edges between header cells.
#[test]
fn a_style_region_draws_its_outline_not_every_cell() {
    let style = r#"<w:style w:type="table" w:styleId="Grid"><w:name w:val="Grid"/><w:tblPr><w:tblBorders><w:insideV w:val="single" w:sz="4"/></w:tblBorders></w:tblPr><w:tblStylePr w:type="firstRow"><w:tcPr><w:tcBorders><w:left w:val="single" w:sz="12"/><w:right w:val="single" w:sz="12"/><w:insideV w:val="nil"/></w:tcBorders></w:tcPr></w:tblStylePr></w:style>"#;
    let tbl_pr = r#"<w:tblStyle w:val="Grid"/><w:tblLook w:firstRow="1" w:noHBand="1"/>"#;
    let v = layout(bordered_table_docx(tbl_pr, &[&format!("{}{}", bcell("", "h1"), bcell("", "h2")), &format!("{}{}", bcell("", "a"), bcell("", "b"))], style));
    let rows = table_rows_of(&v);
    assert!(rows[0].cells[0].border_left.is_some() && rows[0].cells[1].border_right.is_some(), "the outline");
    assert!(rows[0].cells[0].border_right.is_none() && rows[0].cells[1].border_left.is_none(), "no rule between header cells");
}

/// §17.4.74: a diagonal cell border is carried to the page.
#[test]
fn diagonal_cell_borders_are_drawn() {
    let diag = r#"<w:tcBorders><w:tl2br w:val="single" w:sz="4"/></w:tcBorders>"#;
    let v = layout(bordered_table_docx(GRID, &[&format!("{}{}", bcell(diag, "x"), bcell("", "y"))], ""));
    let rows = table_rows_of(&v);
    assert!(rows[0].cells[0].diagonals.as_ref().is_some_and(|d| d.down.is_some() && d.up.is_none()));
}

// ── Paragraph border boxes (§17.3.1.24) ─────────────────────────────────────

const BOX: &str = r#"<w:pBdr><w:top w:val="single" w:sz="8"/><w:left w:val="single" w:sz="8"/><w:bottom w:val="single" w:sz="8"/><w:right w:val="single" w:sz="8"/><w:between w:val="dashed" w:sz="4"/></w:pBdr>"#;

/// Three paragraphs with the same borders share one box: the top on the
/// first, the bottom on the last, the between rule above each follower, and
/// the followers' sides reaching up across the gap.
#[test]
fn identically_bordered_paragraphs_share_one_box() {
    let body = format!("{}{}{}", p(BOX, &r("", "one")), p(BOX, &r("", "two")), p(BOX, &r("", "three")));
    let lines = body_lines(&layout(numbering_docx("", "", &body)));
    use crate::engine::border::LineStyle;
    let style = |b: &Option<Box<crate::wml::border::BorderEdge>>| b.as_ref().map(|b| b.line.style);
    assert_eq!(
        lines.iter().map(|l| (style(&l.border_top), style(&l.border_bottom))).collect::<Vec<_>>(),
        [(Some(LineStyle::Single), None), (Some(LineStyle::Dashed), None), (Some(LineStyle::Dashed), Some(LineStyle::Single))],
    );
    assert!(lines[1].border_left.as_ref().is_some_and(|b| b.reach_up > 0.0));
}

/// Each edge inherits on its own: a direct pBdr that sets only the left
/// keeps the style's top and bottom.
#[test]
fn paragraph_border_edges_inherit_one_by_one() {
    let style = r#"<w:style w:type="paragraph" w:styleId="Boxed"><w:name w:val="Boxed"/><w:pPr><w:pBdr><w:top w:val="single" w:sz="4"/><w:bottom w:val="double" w:sz="4"/></w:pBdr></w:pPr></w:style>"#;
    let body = p(r#"<w:pStyle w:val="Boxed"/><w:pBdr><w:left w:val="single" w:sz="4"/></w:pBdr>"#, &r("", "x"));
    let lines = body_lines(&layout(numbering_docx(style, "", &body)));
    let l = &lines[0];
    assert!(l.border_top.is_some() && l.border_bottom.is_some() && l.border_left.is_some());
}

/// Paragraph borders and shading draw outside the body too: the rule under
/// a header, a shaded and boxed paragraph in a table cell.
#[test]
fn headers_and_cells_keep_paragraph_borders_and_shading() {
    let ruled = r#"<w:pBdr><w:bottom w:val="single" w:sz="6"/></w:pBdr>"#;
    let header = p(ruled, &r("", "Report title"));
    let v = layout(hf_docx(HF_STYLES_NO_HEADER, &header, "<w:p/>", &p("", &r("", "body"))));
    assert!(v.pages.borrow()[0].header_lines[0].border_bottom.is_some(), "the header's rule");

    let shaded = r#"<w:pBdr><w:top w:val="single" w:sz="4"/></w:pBdr><w:shd w:val="clear" w:fill="FFF2CC"/>"#;
    let cell = format!(r#"<w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>{}</w:tc>"#, p(shaded, &r("", "note")));
    let v = layout(bordered_table_docx("", &[&format!("{cell}{}", bcell("", "plain"))], ""));
    let rows = table_rows_of(&v);
    let line = &rows[0].cells[0].lines[0];
    assert_eq!(line.para_shading.as_deref(), Some("#FFF2CC"));
    assert!(line.border_top.is_some() && line.is_first_line);
}

/// §17.3.2.4: two neighbouring runs with the same border share one box —
/// four sides drawn once, in the border's colour.
#[test]
fn neighbouring_runs_with_one_border_share_a_box() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let bdr = r#"<w:bdr w:val="single" w:sz="4" w:color="00B0F0"/>"#;
    let body = p("", &format!("{}{}{}", r(bdr, "boxed "), r(bdr, "words"), r("", " plain")));
    let v = layout(numbering_docx("", "", &body));
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint");
    let mut in_box = false;
    let mut sides = 0;
    for c in rec.take() {
        match c {
            DrawCmd::SetStrokeStyle(s) => in_box = s == "#00B0F0",
            DrawCmd::Stroke if in_box => sides += 1,
            _ => {}
        }
    }
    assert_eq!(sides, 4, "one box of four sides");
}

// ── Table look (§17.4.55): which style regions a table uses ─────────────────

/// A table style with a fill per region, for reading which region won.
const LOOK_STYLE: &str = r#"<w:style w:type="table" w:styleId="Look"><w:name w:val="Look"/><w:tblPr><w:tblStyleRowBandSize w:val="1"/></w:tblPr><w:tblStylePr w:type="firstRow"><w:tcPr><w:shd w:val="clear" w:fill="111111"/></w:tcPr></w:tblStylePr><w:tblStylePr w:type="lastRow"><w:rPr><w:b/></w:rPr></w:tblStylePr><w:tblStylePr w:type="firstCol"><w:tcPr><w:shd w:val="clear" w:fill="333333"/></w:tcPr></w:tblStylePr><w:tblStylePr w:type="band1Horz"><w:tcPr><w:shd w:val="clear" w:fill="AAAAAA"/></w:tcPr></w:tblStylePr><w:tblStylePr w:type="band2Horz"><w:tcPr><w:shd w:val="clear" w:fill="BBBBBB"/></w:tcPr></w:tblStylePr></w:style>"#;

/// The fill of every cell of a four-row, two-column table that uses
/// `LOOK_STYLE` with the given tblLook.
fn look_fills(tbl_look: &str) -> Vec<[Option<String>; 2]> {
    let row = format!("{}{}", bcell("", "a"), bcell("", "b"));
    let tbl_pr = format!(r#"<w:tblStyle w:val="Look"/>{tbl_look}"#);
    let v = layout(bordered_table_docx(&tbl_pr, &[&row, &row, &row, &row], LOOK_STYLE));
    table_rows_of(&v).iter().map(|r| [r.cells[0].fill_color.clone(), r.cells[1].fill_color.clone()]).collect()
}

fn fill(hex: &str) -> Option<String> {
    Some(format!("#{hex}"))
}

/// Word 2007 writes only the hex bitmask: 0x0020 first row, 0x0080 first
/// column, 0x0400 no column bands.
#[test]
fn a_hex_table_look_selects_the_style_regions() {
    let fills = look_fills(r#"<w:tblLook w:val="04A0"/>"#);
    assert_eq!(fills[0], [fill("111111"), fill("111111")], "the header row");
    assert_eq!(fills[1], [fill("333333"), fill("AAAAAA")], "first column, then band 1");
    assert_eq!(fills[2], [fill("333333"), fill("BBBBBB")], "first column, then band 2");
}

/// The named attributes decide when both forms are present, and
/// Transitional's `on` is true.
#[test]
fn table_look_attributes_override_the_hex_value() {
    let fills = look_fills(r#"<w:tblLook w:val="0000" w:firstRow="on" w:firstColumn="0" w:noHBand="1"/>"#);
    assert_eq!(fills[0], [fill("111111"), fill("111111")]);
    assert_eq!(fills[1], [None, None], "no first column and no bands");
}

/// The header and total rows are not banded: a band's fill must not show
/// through a region that sets no fill of its own, and the first band starts
/// under the header.
#[test]
fn header_and_total_rows_are_left_out_of_the_bands() {
    let fills = look_fills(r#"<w:tblLook w:firstRow="1" w:lastRow="1"/>"#);
    assert_eq!(fills[1], [fill("AAAAAA"), fill("AAAAAA")], "band 1 starts under the header");
    assert_eq!(fills[2], [fill("BBBBBB"), fill("BBBBBB")]);
    assert_eq!(fills[3], [None, None], "the total row sets no fill and takes none from a band");
    let plain = look_fills(r#"<w:tblLook w:firstRow="0" w:lastRow="0"/>"#);
    assert_eq!(plain[0], [fill("AAAAAA"), fill("AAAAAA")], "with no header, band 1 is the first row");
    assert_eq!(plain[3], [fill("BBBBBB"), fill("BBBBBB")]);
}

// ── Cell margins per edge and width units (§17.4.42, §17.4.68, §17.18.90) ───

const PX_PER_TWIP: f64 = 96.0 / 1440.0;

/// The first row of a one-row table whose first cell holds `text`; both
/// cells carry `tc_pr`.
fn margin_row(tbl_pr: &str, tc_pr: &str, styles: &str, text: &str) -> PagedTableRow {
    let v = layout(bordered_table_docx(tbl_pr, &[&format!("{}{}", bcell(tc_pr, text), bcell(tc_pr, "b"))], styles));
    table_rows_of(&v).remove(0)
}

fn assert_px(got: f64, want: f64, what: &str) {
    assert!((got - want).abs() < 0.01, "{what}: got {got}, want {want}");
}

/// The table's bottom and right default margins are read; they were taken
/// from top and left.
#[test]
fn table_cell_margins_are_read_per_edge() {
    let plain = margin_row(r#"<w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar>"#, "", "", "a");
    let padded = margin_row(r#"<w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="0" w:type="dxa"/><w:bottom w:w="300" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar>"#, "", "", "a");
    assert_px(padded.height_px - plain.height_px, 300.0 * PX_PER_TWIP, "bottom padding");
    // A wide right margin leaves room for one word a line.
    let narrow = margin_row(r#"<w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="1400" w:type="dxa"/></w:tblCellMar>"#, "", "", "aaaa bbbb cccc");
    assert_eq!(narrow.cells[0].lines.len(), 3, "the text wraps inside the right margin");
    assert_px(narrow.cells[0].lines[0].content_left - narrow.cells[0].x, 0.0, "the left margin stays 0");
}

/// A direct tblCellMar that names one edge keeps the style's other edges.
#[test]
fn table_cell_margins_inherit_from_the_style_edge_by_edge() {
    let style = r#"<w:style w:type="table" w:styleId="Pad"><w:name w:val="Pad"/><w:tblPr><w:tblCellMar><w:left w:w="500" w:type="dxa"/><w:bottom w:w="200" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>"#;
    let styled = margin_row(r#"<w:tblStyle w:val="Pad"/>"#, "", style, "a");
    let direct = margin_row(r#"<w:tblStyle w:val="Pad"/><w:tblCellMar><w:top w:w="100" w:type="dxa"/></w:tblCellMar>"#, "", style, "a");
    assert_px(direct.cells[0].lines[0].content_left - direct.cells[0].x, 500.0 * PX_PER_TWIP, "the style's left margin");
    assert_px(direct.height_px - styled.height_px, 100.0 * PX_PER_TWIP, "the direct top is added to the style's bottom");
}

/// A cell margin edge the cell does not set falls back to the SAME edge of
/// the table; a bottom-less tcMar took the table's top.
#[test]
fn a_cell_margin_falls_back_to_the_same_table_edge() {
    let tbl = r#"<w:tblCellMar><w:top w:w="300" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/></w:tblCellMar>"#;
    let plain = margin_row("", "", "", "a");
    let cell = margin_row(tbl, r#"<w:tcMar><w:left w:w="20" w:type="dxa"/></w:tcMar>"#, "", "a");
    assert_px(cell.height_px - plain.height_px, 300.0 * PX_PER_TWIP, "top 300 and bottom 0, as the table says");
}

/// §17.4.42: a pct or auto margin is ignored, nil is zero, and an edge with
/// no width is zero.
#[test]
fn margin_width_types_are_honoured() {
    let base = margin_row("", "", "", "a");
    let ignored = margin_row(r#"<w:tblCellMar><w:top w:w="2500" w:type="pct"/><w:bottom w:w="700" w:type="auto"/></w:tblCellMar>"#, "", "", "a");
    assert_px(ignored.height_px, base.height_px, "pct and auto margins");
    let tbl = r#"<w:tblCellMar><w:top w:w="300" w:type="dxa"/><w:bottom w:w="300" w:type="dxa"/></w:tblCellMar>"#;
    let zeroed = margin_row(tbl, r#"<w:tcMar><w:top w:w="300" w:type="nil"/><w:bottom w:type="dxa"/></w:tcMar>"#, "", "a");
    assert_px(zeroed.height_px, base.height_px, "nil and width-less cell margins");
}

/// The width of a two-column table whose tblW is `tbl_w`, and the width of
/// the same table at 100% of the text width.
fn table_width_px(tbl_w: &str) -> (f64, f64) {
    let row = format!("<w:tr>{}{}</w:tr>", bcell("", "a"), bcell("", "b"));
    let table = |w: &str| format!(r#"<w:tbl><w:tblPr>{w}</w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>{row}</w:tbl><w:p/>"#);
    let width = |w: &str| {
        let v = layout(numbering_docx("", "", &table(w)));
        table_rows_of(&v)[0].cells.iter().map(|c| c.width_px).sum::<f64>()
    };
    (width(tbl_w), width(r#"<w:tblW w:w="5000" w:type="pct"/>"#))
}

/// §17.18.90: a width written as a percentage ("50%") is a share of the
/// text width whatever its type says.
#[test]
fn a_percent_sign_table_width_is_a_share_of_the_text_width() {
    let (half, full) = table_width_px(r#"<w:tblW w:w="50%" w:type="pct"/>"#);
    assert_px(half, full / 2.0, "50%");
    let (mistyped, _) = table_width_px(r#"<w:tblW w:w="50%" w:type="dxa"/>"#);
    assert_px(mistyped, full / 2.0, "the percent sign overrides the type");
}

/// A table width with no type is in twentieths of a point, and a measure
/// with a unit is that length.
#[test]
fn an_untyped_or_unit_table_width_is_a_length() {
    let (untyped, _) = table_width_px(r#"<w:tblW w:w="3000"/>"#);
    assert_px(untyped, 3000.0 * PX_PER_TWIP, "no type means dxa");
    let (inches, _) = table_width_px(r#"<w:tblW w:w="1.5in" w:type="dxa"/>"#);
    assert_px(inches, 144.0, "1.5in");
}

// ── Rows that skip grid columns (§17.4.15 gridBefore, §17.4.14 gridAfter) ───

/// A row that skips a leading grid column starts under the second column
/// of the rows around it, and its cells take that column's widths.
#[test]
fn a_row_with_grid_before_starts_at_its_grid_column() {
    let cell = |w: u32, text: &str| format!(r#"<w:tc><w:tcPr><w:tcW w:w="{w}" w:type="dxa"/></w:tcPr>{}</w:tc>"#, p("", &r("", text)));
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="2000"/><w:gridCol w:w="3000"/></w:tblGrid><w:tr>{a}{b}{c}</w:tr><w:tr><w:trPr><w:gridBefore w:val="1"/><w:wBefore w:w="1000" w:type="dxa"/></w:trPr>{b}{c}</w:tr><w:tr><w:trPr><w:gridAfter w:val="1"/></w:trPr>{a}{b}</w:tr><w:tr><w:trPr><w:gridBefore w:val="7"/></w:trPr>{a}{b}{c}</w:tr></w:tbl><w:p/>"#,
        a = cell(1000, "a"), b = cell(2000, "b"), c = cell(3000, "c"),
    );
    let v = layout(numbering_docx("", "", &body));
    let rows = table_rows_of(&v);
    let geometry = |r: usize| rows[r].cells.iter().map(|c| ((c.x - rows[0].cells[0].x).round(), c.width_px.round())).collect::<Vec<_>>();
    let px = |twips: f64| (twips * PX_PER_TWIP).round();
    assert_eq!(geometry(0), [(0.0, px(1000.0)), (px(1000.0), px(2000.0)), (px(3000.0), px(3000.0))]);
    assert_eq!(geometry(1), [(px(1000.0), px(2000.0)), (px(3000.0), px(3000.0))], "one grid column skipped");
    assert_eq!(geometry(2), [(0.0, px(1000.0)), (px(1000.0), px(2000.0))], "a trailing column left empty");
    assert_eq!(geometry(3), geometry(0), "a gridBefore wider than the grid is ignored");
}

// ── Grids that do not cover their rows (§17.4.48 tblGrid, §17.4.17 gridSpan) ─

/// A cell holding `text`, with `tc_pr` in its tcPr.
fn gcell(tc_pr: &str, text: &str) -> String {
    format!(r#"<w:tc><w:tcPr>{tc_pr}</w:tcPr>{}</w:tc>"#, p("", &r("", text)))
}

/// A cell whose preferred width (tcW) is `w` twentieths of a point.
fn gcell_w(w: u32, text: &str) -> String {
    gcell(&format!(r#"<w:tcW w:w="{w}" w:type="dxa"/>"#), text)
}

/// Lay out a body table with `tbl_pr` in its tblPr, `grid` in its tblGrid
/// and one `<w:tr>` per entry of `rows`. Each row's cells as (x from the
/// left margin, width), px. The text is 624 px wide. The document has no
/// settings, so it is laid out in Word's legacy mode, where a table is laid
/// out in the text width plus its two side cell margins: 638.4 px.
fn grid_geometry(tbl_pr: &str, grid: &str, rows: &[String]) -> Vec<Vec<(f64, f64)>> {
    grid_geometry_in(None, tbl_pr, grid, rows)
}

/// `grid_geometry` in a document whose settings name `compatibilityMode`
/// `mode`, when there is one.
fn grid_geometry_in(mode: Option<u32>, tbl_pr: &str, grid: &str, rows: &[String]) -> Vec<Vec<(f64, f64)>> {
    let rows: String = rows.iter().map(|r| format!("<w:tr>{r}</w:tr>")).collect();
    let body = format!(r#"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{grid}</w:tblGrid>{rows}</w:tbl><w:p/>"#);
    let v = layout(in_compat_mode(mode, numbering_docx("", "", &body)));
    let left = 1440.0 * PX_PER_TWIP;
    table_rows_of(&v).iter().map(|r| r.cells.iter().map(|c| (c.x - left, c.width_px)).collect()).collect()
}

/// `docx` with settings naming `compatibilityMode` `mode`, when there is one.
fn in_compat_mode(mode: Option<u32>, docx: Vec<u8>) -> Vec<u8> {
    match mode {
        Some(mode) => in_compat(&compat_mode(mode), docx),
        None => docx,
    }
}

/// The compatibility setting that names `compatibilityMode` `mode`.
fn compat_mode(mode: u32) -> String {
    format!(r#"<w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="{mode}"/>"#)
}

/// `docx` with `compat` in its settings' `w:compat`.
fn in_compat(compat: &str, docx: Vec<u8>) -> Vec<u8> {
    unzip_add(docx, "word/settings.xml", format!(r#"<w:settings {W_NS}><w:compat>{compat}</w:compat></w:settings>"#))
}

fn assert_cells(got: &[(f64, f64)], want: &[(f64, f64)], what: &str) {
    let close = got.len() == want.len()
        && got.iter().zip(want).all(|(g, w)| (g.0 - w.0).abs() < 0.01 && (g.1 - w.1).abs() < 0.01);
    assert!(close, "{what}: got {got:?}, want {want:?}");
}

/// §17.4.48: an empty grid is built from the rows, one column per cell,
/// each as wide as the text in it.
#[test]
fn an_empty_grid_gives_each_cell_a_column() {
    let row = format!("{}{}{}", gcell("", "r0c0"), gcell("", "r0c1"), gcell("", "r0c2"));
    let got = grid_geometry("", "", &[row.clone(), row]);
    let col = content_width("", &r("", "r0c0")).1 + 14.4;
    for cells in &got {
        assert_cells(cells, &three_columns(0.0, col), "three columns as wide as their cells");
    }
}

/// §17.4.63: the table's preferred width sizes a built grid as it sizes a
/// stored one.
#[test]
fn an_empty_grid_honours_the_table_width() {
    let tbl_w = r#"<w:tblW w:w="8640" w:type="dxa"/>"#;
    assert_cells(&grid_geometry(tbl_w, "", &[gcell("", "wide table")])[0], &[(0.0, 576.0)], "one cell");
    let two = format!("{}{}", gcell("", "a"), gcell("", "b"));
    assert_cells(&grid_geometry(tbl_w, "", &[two])[0], &[(0.0, 288.0), (288.0, 288.0)], "two cells");
}

/// §17.4.17, §17.18.87: a row with more cells than the grid has columns
/// adds columns, each as wide as the preferred width (tcW) of its cell.
#[test]
fn a_short_grid_gains_columns_sized_by_the_cells_tcw() {
    let grid = r#"<w:gridCol w:w="2000"/><w:gridCol w:w="2000"/>"#;
    let row = format!("{}{}{}", gcell_w(2000, "a"), gcell_w(2000, "b"), gcell_w(3000, "c"));
    let (a, c) = (2000.0 * PX_PER_TWIP, 3000.0 * PX_PER_TWIP);
    assert_cells(&grid_geometry("", grid, &[row])[0], &[(0.0, a), (a, a), (2.0 * a, c)], "the third column from its tcW");
}

/// §17.4.17: a cell spanning past the grid augments it. The new column
/// takes what the cell's tcW asks beyond the column it already covers, and
/// the next row's cells sit on it.
#[test]
fn a_span_past_the_grid_augments_it() {
    let grid = r#"<w:gridCol w:w="3000"/>"#;
    let wide = gcell(r#"<w:tcW w:w="6000" w:type="dxa"/><w:gridSpan w:val="2"/>"#, "wide");
    let got = grid_geometry("", grid, &[wide, format!("{}{}", gcell_w(3000, "a"), gcell_w(3000, "b"))]);
    assert_cells(&got[0], &[(0.0, 400.0)], "the spanning cell");
    assert_cells(&got[1], &[(0.0, 200.0), (200.0, 200.0)], "the cells under it");
}

/// §17.4.16: a gridCol with no width was saved at width 0, so it is sized
/// like an added column, by the tcW of the cell in it.
#[test]
fn a_grid_column_without_a_width_takes_the_cell_tcw() {
    let grid = r#"<w:gridCol w:w="2000"/><w:gridCol/>"#;
    let row = format!("{}{}", gcell_w(2000, "a"), gcell_w(4000, "b"));
    let (a, b) = (2000.0 * PX_PER_TWIP, 4000.0 * PX_PER_TWIP);
    assert_cells(&grid_geometry("", grid, &[row])[0], &[(0.0, a), (a, b)], "the width-less column");
}

/// §17.4.71: a pct tcW is a share of the table's width: its preferred
/// width when it has one, else the available width (638.4 px).
#[test]
fn a_pct_tcw_is_a_share_of_the_table_width() {
    let row = format!("{}{}", gcell(r#"<w:tcW w:w="1250" w:type="pct"/>"#, "a"), gcell(r#"<w:tcW w:w="3750" w:type="pct"/>"#, "b"));
    let sized = grid_geometry(r#"<w:tblW w:w="6000" w:type="dxa"/>"#, "", &[row.clone()]);
    assert_cells(&sized[0], &[(0.0, 100.0), (100.0, 300.0)], "a quarter and three quarters of 400 px");
    let auto = grid_geometry("", "", &[row]);
    assert_cells(&auto[0], &[(0.0, 159.6), (159.6, 478.8)], "a quarter and three quarters of the available width");
}

/// §17.4.86 wBefore and §17.4.85 wAfter size the grid columns a row leaves
/// empty (§17.4.15 gridBefore, §17.4.14 gridAfter) when no cell sizes them.
#[test]
fn wbefore_and_wafter_size_the_columns_a_row_skips() {
    let skipping = format!(
        r#"<w:trPr><w:gridBefore w:val="1"/><w:gridAfter w:val="1"/><w:wBefore w:w="1500" w:type="dxa"/><w:wAfter w:w="1000" w:type="dxa"/></w:trPr>{}{}"#,
        gcell_w(2000, "b"), gcell_w(2000, "c"),
    );
    let full = format!("{}{}{}{}", gcell("", "a"), gcell("", "b"), gcell("", "c"), gcell("", "d"));
    let got = grid_geometry("", "", &[skipping, full]);
    let (before, cell, after) = (1500.0 * PX_PER_TWIP, 2000.0 * PX_PER_TWIP, 1000.0 * PX_PER_TWIP);
    assert_cells(&got[0], &[(before, cell), (before + cell, cell)], "the row that skips");
    assert_cells(&got[1], &[(0.0, before), (before, cell), (before + cell, cell), (before + 2.0 * cell, after)], "the full row");
}

/// The columns of a fixed table (§17.4.52) that neither its grid nor a tcW
/// sizes share evenly what the sized columns leave of the available width
/// (638.4 px). When nothing is left, each takes an even share of the whole.
/// Declared: not measured in Word.
#[test]
fn fixed_columns_nothing_sizes_share_the_rest_evenly() {
    let fixed = r#"<w:tblLayout w:type="fixed"/>"#;
    let three = format!("{}{}{}", gcell("", "a"), gcell("", "b"), gcell("", "c"));
    let got = grid_geometry(fixed, r#"<w:gridCol w:w="3000"/>"#, &[three]);
    assert_cells(&got[0], &[(0.0, 200.0), (200.0, 219.2), (419.2, 219.2)], "the rest of the available width");
    let two = format!("{}{}", gcell("", "a"), gcell("", "b"));
    let full = grid_geometry(fixed, r#"<w:gridCol w:w="9600"/>"#, &[two]);
    assert_cells(&full[0], &[(0.0, 640.0), (640.0, 319.2)], "half the width");
}

/// §17.4.16: an all-zero grid is unsized, so a preferred table width gives
/// it finite columns; it used to divide by a zero total.
#[test]
fn an_all_zero_grid_with_a_table_width_has_finite_widths() {
    let grid = r#"<w:gridCol w:w="0"/><w:gridCol w:w="0"/>"#;
    let row = format!("{}{}", gcell("", "a"), gcell("", "b"));
    let got = grid_geometry(r#"<w:tblW w:w="5000" w:type="pct"/>"#, grid, &[row]);
    assert_cells(&got[0], &[(0.0, 319.2), (319.2, 319.2)], "two halves of the available width");
}

// ── The width a table is laid out in, and fixed tables (§17.4.63, §17.4.52) ─
//
// Word's widths, measured in Word 16.109 with Arial 11 pt in a 468 pt text
// width and Word's default 108 tw side cell margins.

/// Three cells of `tc_pr` in their tcPr.
fn three_cells(tc_pr: [&str; 3]) -> String {
    tc_pr.iter().map(|pr| gcell(pr, "x")).collect()
}

/// tcW `w` twentieths of a point.
fn tcw(w: u32) -> String {
    format!(r#"<w:tcW w:w="{w}" w:type="dxa"/>"#)
}

/// `count` gridCols of `w` twentieths of a point.
fn grid_of(count: usize, w: u32) -> String {
    format!(r#"<w:gridCol w:w="{w}"/>"#).repeat(count)
}

/// Three equal columns `w` px wide from the table's left edge `x`.
fn three_columns(x: f64, w: f64) -> [(f64, f64); 3] {
    [(x, w), (x + w, w), (x + 2.0 * w, w)]
}

/// §17.4.63: a pct tblW is a share of the width the table is laid out in.
/// Below compatibilityMode 15 Word lays a table out in the text width plus
/// its two side cell margins, so a 100% table is 9360 + 216 tw wide (mode
/// 14, measured). The margins are the table's own: with none, it is the
/// text width.
#[test]
fn legacy_pct_table_is_the_text_width_plus_its_side_margins() {
    let row = three_cells([""; 3]);
    let pct = r#"<w:tblW w:w="5000" w:type="pct"/>"#;
    let col = 9576.0 / 3.0 * PX_PER_TWIP;
    for mode in [Some(14), Some(12), None] {
        assert_cells(&grid_geometry_in(mode, pct, &grid_of(3, 3120), std::slice::from_ref(&row))[0], &three_columns(0.0, col), &format!("mode {mode:?}"));
    }
    assert_cells(&grid_geometry_in(Some(15), pct, &grid_of(3, 3120), std::slice::from_ref(&row))[0], &three_columns(0.0, 208.0), "mode 15: the text width");
    let no_margins = format!(r#"{pct}<w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar>"#);
    assert_cells(&grid_geometry_in(Some(14), &no_margins, &grid_of(3, 3120), &[row])[0], &three_columns(0.0, 208.0), "no side margins");
}

/// A grid of the text width plus the side margins (3 x 3192 tw) is kept as
/// it is in compatibilityMode 14: Word draws 3 x 159.6 pt (measured).
#[test]
fn legacy_grid_up_to_the_side_margins_is_kept() {
    let row = three_cells([&tcw(3192), &tcw(3192), &tcw(3192)]);
    let got = grid_geometry_in(Some(14), r#"<w:tblW w:w="0" w:type="auto"/>"#, &grid_of(3, 3192), &[row]);
    assert_cells(&got[0], &three_columns(0.0, 3192.0 * PX_PER_TWIP), "3 x 159.6 pt");
}

/// §17.4.52: a fixed table keeps its widths where they run past the
/// margin. Word draws 3 x 300 pt in a 468 pt text width (measured).
#[test]
fn fixed_table_is_never_shrunk() {
    let row = three_cells([&tcw(6000), &tcw(6000), &tcw(6000)]);
    let fixed = r#"<w:tblW w:w="0" w:type="auto"/><w:tblLayout w:type="fixed"/>"#;
    assert_cells(&grid_geometry_in(Some(15), fixed, &grid_of(3, 6000), &[row])[0], &three_columns(0.0, 400.0), "3 x 300 pt");
}

/// §17.4.71: a fixed table's columns take their cells' preferred widths
/// over the grid: tcW 1440 / 6480 / 1440 on a 3 x 3120 grid draws 72 / 324
/// / 72 pt (measured).
#[test]
fn fixed_tcw_beats_grid() {
    let row = three_cells([&tcw(1440), &tcw(6480), &tcw(1440)]);
    let fixed = r#"<w:tblW w:w="0" w:type="auto"/><w:tblLayout w:type="fixed"/>"#;
    let got = grid_geometry_in(Some(15), fixed, &grid_of(3, 3120), &[row]);
    assert_cells(&got[0], &[(0.0, 96.0), (96.0, 432.0), (528.0, 96.0)], "72 / 324 / 72 pt");
}

/// §17.4.16: a fixed table reads its grid for a column no tcW sizes: a
/// 3 x 3120 grid without tcW draws 3 x 156 pt (measured). With tcW on the
/// outer columns only, the middle one keeps its gridCol.
#[test]
fn fixed_grid_without_tcw_is_used() {
    let fixed = r#"<w:tblW w:w="0" w:type="auto"/><w:tblLayout w:type="fixed"/>"#;
    let got = grid_geometry_in(Some(15), fixed, &grid_of(3, 3120), &[three_cells([""; 3])]);
    assert_cells(&got[0], &three_columns(0.0, 208.0), "3 x 156 pt");
    let outer = three_cells([&tcw(1440), "", &tcw(1440)]);
    let got = grid_geometry_in(Some(15), fixed, &grid_of(3, 3120), &[outer]);
    assert_cells(&got[0], &[(0.0, 96.0), (96.0, 208.0), (304.0, 96.0)], "the middle column from the grid");
}

/// §17.4.63: a fixed table is scaled to its preferred width, up or down, in
/// proportion to its columns: 3 x 156 pt draws 3 x 180 under 540 pt, 3 x 120
/// under 360 pt and 3 x 78 under half the text width, whether tcW or the
/// grid sizes the columns (measured).
#[test]
fn fixed_table_scales_to_tblw_both_ways() {
    let sized = three_cells([&tcw(3120), &tcw(3120), &tcw(3120)]);
    let fixed = |w: u32, unit: &str| format!(r#"<w:tblW w:w="{w}" w:type="{unit}"/><w:tblLayout w:type="fixed"/>"#);
    for (tbl_pr, row, pt, what) in [
        (fixed(10800, "dxa"), &sized, 180.0, "540 pt"),
        (fixed(7200, "dxa"), &sized, 120.0, "360 pt"),
        (fixed(2500, "pct"), &sized, 78.0, "half the text width"),
        (fixed(7200, "dxa"), &three_cells([""; 3]), 120.0, "360 pt, sized by the grid"),
    ] {
        let got = grid_geometry_in(Some(15), &tbl_pr, &grid_of(3, 3120), std::slice::from_ref(row));
        assert_cells(&got[0], &three_columns(0.0, pt / 0.75), what);
    }
    let uneven = format!("{}{}", gcell(&tcw(1440), "a"), gcell(&tcw(2880), "b"));
    let got = grid_geometry_in(Some(15), &fixed(8640, "dxa"), &grid_of(2, 1440), &[uneven]);
    assert_cells(&got[0], &[(0.0, 192.0), (192.0, 384.0)], "tcW 1440 / 2880 doubled to 8640");
}

/// The column widths, pt, of a table with `tbl_pr` in its tblPr, `grid` in
/// its tblGrid and the one row `row`, which stands in the only cell (468 pt,
/// so 457.2 pt between its side margins) of a table with `outer_pr` in its
/// tblPr, in compatibilityMode `mode`.
fn nested_widths_pt(mode: u32, outer_pr: &str, tbl_pr: &str, grid: &str, row: &str) -> Vec<f64> {
    let body = format!(
        r#"<w:tbl><w:tblPr>{outer_pr}</w:tblPr><w:tblGrid>{}</w:tblGrid><w:tr><w:tc><w:tcPr>{}</w:tcPr><w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{grid}</w:tblGrid><w:tr>{row}</w:tr></w:tbl><w:p/></w:tc></w:tr></w:tbl><w:p/>"#,
        grid_of(1, 9360), tcw(9360),
    );
    let outer = table_cache_in(Some(mode), &body);
    let nested = outer.rows[0].cells[0].blocks.iter().find_map(|b| match b {
        super::CellBlock::Table(t) => Some(t.col_widths_px.iter().map(|w| w * 0.75).collect()),
        super::CellBlock::Paragraph(_) => None,
    });
    nested.expect("a nested table")
}

fn assert_widths_pt(got: &[f64], want: &[f64], what: &str) {
    let close = got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.05);
    assert!(close, "{what}: got {got:?} pt, want {want:?} pt");
}

/// A table nested in a fixed table is laid out as fixed, whatever its own
/// tblLayout: its tcW, else its grid, stand where they run past the cell, and
/// its own preferred width scales them in proportion (measured, the first in
/// compatibilityMode 14 and 15).
#[test]
fn a_table_nested_in_a_fixed_table_is_fixed() {
    let fixed = r#"<w:tblLayout w:type="fixed"/>"#;
    let autofit = r#"<w:tblLayout w:type="autofit"/>"#;
    let sized = |w: u32| three_cells([&tcw(w), &tcw(w), &tcw(w)]);
    for mode in [14, 15] {
        let over = nested_widths_pt(mode, fixed, "", &grid_of(3, 3600), &sized(3600));
        assert_widths_pt(&over, &[180.0; 3], &format!("540 pt in a 457.2 pt cell, mode {mode}"));
    }
    assert_widths_pt(&nested_widths_pt(15, fixed, autofit, &grid_of(3, 6000), &sized(6000)), &[300.0; 3], "900 pt, itself autofit");
    let pct = r#"<w:tblW w:w="5000" w:type="pct"/>"#;
    assert_widths_pt(&nested_widths_pt(15, fixed, pct, &grid_of(3, 3600), &sized(3600)), &[152.4; 3], "100% of the cell");
    assert_widths_pt(&nested_widths_pt(15, fixed, "", &grid_of(3, 3120), &three_cells([""; 3])), &[156.0; 3], "sized by its grid");
}

/// §17.4.50: a table with no preferred width fits the available width less
/// its indent, so a table of the text width indented 1 in shrinks, and one
/// indented -0.5 in may be wider than the text. A pct tblW is a share of
/// the available width whatever the indent (measured).
#[test]
fn auto_width_table_fits_the_text_width_less_its_indent() {
    let row = |w: u32| three_cells([&tcw(w), &tcw(w), &tcw(w)]);
    let auto = |ind: i32| format!(r#"<w:tblW w:w="0" w:type="auto"/><w:tblInd w:w="{ind}" w:type="dxa"/>"#);
    let got = grid_geometry_in(Some(15), &auto(1440), &grid_of(3, 3120), &[row(3120)]);
    assert_cells(&got[0], &three_columns(96.0, 176.0), "396 pt in three");
    let got = grid_geometry_in(Some(15), &auto(-720), &grid_of(3, 3360), &[row(3360)]);
    assert_cells(&got[0], &three_columns(-48.0, 224.0), "kept at 3 x 168 pt");
    let pct = r#"<w:tblW w:w="5000" w:type="pct"/><w:tblInd w:w="1440" w:type="dxa"/>"#;
    let got = grid_geometry_in(Some(15), pct, &grid_of(3, 3120), &[row(3120)]);
    assert_cells(&got[0], &three_columns(96.0, 208.0), "100% of 468 pt");
}

// ── Tables sized by their cells' preferred widths and content (§17.4.52) ────
//
// Word's widths again, with its probe sentence in one cell and a short word in
// the others: each expected width is the one Word's line counts pinned, to
// within 0.6 pt.

/// Word's probe sentence: 2203.3 pt on one line, and no word wider than
/// "shadows".
const PROBE_SENTENCE: &str = "The quick brown fox jumps over the lazy dog while seven bright orange birds sing softly near the stone bridge and a tall farmer walks slowly across the green field carrying a heavy basket of fresh apples pears and plums toward the small wooden house where his family waits patiently for supper as the warm evening sun sinks behind the distant purple hills and long shadows stretch over the quiet valley below while children laugh and play near the water";

const AUTO: &str = r#"<w:tblW w:w="0" w:type="auto"/>"#;

/// tblW 100 %.
const FULL: &str = r#"<w:tblW w:w="5000" w:type="pct"/>"#;

/// tcW `w` fiftieths of a percent.
fn tcw_pct(w: u32) -> String {
    format!(r#"<w:tcW w:w="{w}" w:type="pct"/>"#)
}

/// A row of cells, each its tcPr and its text.
fn row_of(cells: &[(&str, &str)]) -> String {
    cells.iter().map(|(pr, text)| gcell(pr, text)).collect()
}

/// The compatibility settings of a document in compatibilityMode `mode`,
/// with Word 97's growAutofit on.
fn growing(mode: u32) -> String {
    format!(r#"<w:growAutofit/>{}"#, compat_mode(mode))
}

/// The column widths, pt, of a body table in a 468 pt text width, with
/// `compat` in its document's compatibility settings.
fn widths_pt(compat: &str, tbl_pr: &str, grid: &str, rows: &[String]) -> Vec<f64> {
    let rows: String = rows.iter().map(|r| format!("<w:tr>{r}</w:tr>")).collect();
    let body = format!(r#"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{grid}</w:tblGrid>{rows}</w:tbl><w:p/>"#);
    let t = table_cache_of(in_compat(compat, numbering_docx("", "", &body)));
    t.col_widths_px.iter().map(|w| w * 0.75).collect()
}

/// [`widths_pt`] in compatibilityMode 15, for a table of one row.
fn row_widths_pt(tbl_pr: &str, grid: &str, cells: &[(&str, &str)]) -> Vec<f64> {
    widths_pt(&compat_mode(15), tbl_pr, grid, &[row_of(cells)])
}

/// §17.4.71: a cell's preferred width beats the stored grid in an autofit
/// table too, and where rows disagree the widest sizes the column, whichever
/// row it is in: 234 + 396 pt, shrunk to 170.96 + 297.04 (measured).
#[test]
fn autofit_tcw_beats_the_grid() {
    let p = PROBE_SENTENCE;
    let got = row_widths_pt(AUTO, &grid_of(3, 3120), &[(&tcw(1440), "x"), (&tcw(6480), p), (&tcw(1440), "x")]);
    assert_widths_pt(&got, &[72.0, 324.0, 72.0], "tcW 1440 / 6480 / 1440 on a 3 x 3120 grid");
    let odd = row_of(&[(&tcw(1440), "x"), (&tcw(7920), p)]);
    let even = row_of(&[(&tcw(4680), "x"), (&tcw(4680), p)]);
    for rows in [[odd.clone(), even.clone()], [even, odd]] {
        assert_widths_pt(&widths_pt(&compat_mode(15), AUTO, &grid_of(2, 4680), &rows), &[170.96, 297.04], "rows that disagree");
    }
}

/// An autofit table does not read its grid: a column no tcW sizes is as wide
/// as its content, and a tcW of type auto sizes none. The sentence takes what
/// the short words leave, whether the grid is stored, empty or all zero
/// (measured).
#[test]
fn columns_without_a_preferred_width_are_sized_by_their_content() {
    let p = PROBE_SENTENCE;
    let auto = r#"<w:tcW w:w="0" w:type="auto"/>"#;
    for pr in ["", auto] {
        let got = row_widths_pt(AUTO, &grid_of(3, 3120), &[(pr, "x"), (pr, p), (pr, "x")]);
        assert_widths_pt(&got, &[16.3, 435.4, 16.3], "the grid alone");
    }
    for grid in ["", r#"<w:gridCol w:w="0"/><w:gridCol w:w="0"/>"#, &grid_of(2, 6000)] {
        assert_widths_pt(&row_widths_pt("", grid, &[("", p), ("", "x")]), &[451.7, 16.3], "no usable grid");
        let legacy = widths_pt(&compat_mode(14), "", grid, &[row_of(&[("", p), ("", "x")])]);
        assert_widths_pt(&legacy, &[462.5, 16.3], "in compatibilityMode 14");
    }
    assert_widths_pt(&row_widths_pt(AUTO, &grid_of(1, 6000), &[("", "x")]), &[16.3], "a table narrower than its room stays so");
}

/// Preferred widths past the table's room shrink, each towards its content's
/// minimum by the same part of what it has above it: not in proportion, which
/// would give 3 x 156 pt in the first case. The room is the text width, plus
/// the side margins below compatibilityMode 15, less the indent, or else the
/// table's own preferred width (measured).
#[test]
fn preferred_widths_past_the_room_shrink_towards_their_minimums() {
    let p = PROBE_SENTENCE;
    let three = |w: u32, text: &str, rest: &str| row_of(&[(&tcw(w), text), (&tcw(w), rest), (&tcw(w), rest)]);
    let ind = |tw: i32| format!(r#"{AUTO}<w:tblInd w:w="{tw}" w:type="dxa"/>"#);
    for (mode, tbl_pr, w, rest, want, what) in [
        (15, AUTO.to_string(), 6000, "x", [169.43, 149.29, 149.29], "3 x 300 pt"),
        (15, AUTO.to_string(), 6000, "", [171.17, 148.41, 148.41], "the same beside empty cells"),
        (14, AUTO.to_string(), 6000, "x", [172.69, 153.06, 153.06], "the same in compatibilityMode 14"),
        (15, AUTO.to_string(), 3192, "", [156.78, 155.61, 155.61], "3 x 159.6 pt beside empty cells"),
        (15, ind(1440), 3120, "x", [136.77, 129.61, 129.61], "3 x 156 pt indented 1 in"),
        (15, ind(-720), 3360, "x", [168.0, 168.0, 168.0], "3 x 168 pt indented -0.5 in"),
        (15, FULL.to_string(), 3600, "x", [160.0, 154.0, 154.0], "3 x 180 pt in a 100% table"),
    ] {
        let got = widths_pt(&compat_mode(mode), &tbl_pr, &grid_of(3, w), &[three(w, p, rest)]);
        assert_widths_pt(&got, &want, what);
    }
    let two = |tbl_pr: &str, first: &str| {
        let first = format!("<w:tc><w:tcPr>{}</w:tcPr>{}{}</w:tc>", tcw(2880), p_of("x"), p_of(first));
        widths_pt(&compat_mode(15), tbl_pr, &grid_of(2, 4680), &[first + &gcell(&tcw(7200), p)])
    };
    let tbl_w = |w: u32| format!(r#"<w:tblW w:w="{w}" w:type="dxa"/>"#);
    assert_widths_pt(&two(&tbl_w(9360), "x"), &[133.39, 334.61], "144 + 360 pt in a 468 pt table");
    assert_widths_pt(&two(FULL, "x"), &[133.39, 334.61], "the same in a 100% table");
    assert_widths_pt(&two(&tbl_w(9360), "WWWWWWWWWWWx"), &[142.48, 325.52], "with a 119.7 pt word in the first column");
    assert_widths_pt(&two(&tbl_w(7200), "x"), &[101.58, 258.42], "in a 360 pt table, narrower than the text");
}

/// A paragraph holding `text`.
fn p_of(text: &str) -> String {
    p("", &r("", text))
}

/// A column is widened to its longest word and no further: text that can be
/// broken never widens a column that has a preferred width (measured).
#[test]
fn a_preferred_column_widens_to_its_longest_word() {
    let cells = |text: &str| row_widths_pt(AUTO, &grid_of(2, 1440), &[(&tcw(1440), text), (&tcw(1440), "x")]);
    assert_widths_pt(&cells(&"W".repeat(30)), &[322.27, 72.0], "a 311.5 pt word");
    assert_widths_pt(&cells(&["x"; 72].join(" ")), &[72.0, 72.0], "72 short words");
}

/// Words too wide for the table's room leave it its width, split by the
/// columns' minimums. With growAutofit (Part 4 §14.8.3.22), below
/// compatibilityMode 15, it grows to hold them, past the page's edge where it
/// has to (measured), but not without a limit. Declared: the limit, between
/// 841 and 1672 pt in Word, is taken to be Word's widest table, 1584 pt.
#[test]
fn words_wider_than_the_room_split_it_or_grow_the_table() {
    let pair = |compat: &str, n: usize| {
        let w = "W".repeat(n);
        widths_pt(compat, AUTO, &grid_of(2, 1440), &[row_of(&[(&tcw(1440), &w), (&tcw(1440), &w)])])
    };
    assert_widths_pt(&pair(&compat_mode(15), 24), &[234.0; 2], "2 x 260 pt in 468");
    assert_widths_pt(&pair(&compat_mode(14), 24), &[239.4; 2], "in 478.8 pt, compatibilityMode 14");
    assert_widths_pt(&pair(&growing(15), 24), &[234.0; 2], "growAutofit does nothing in compatibilityMode 15");
    for mode in [11, 12, 14] {
        assert_widths_pt(&pair(&growing(mode), 24), &[259.98; 2], &format!("growAutofit in compatibilityMode {mode}"));
    }
    assert_widths_pt(&pair(&growing(14), 36), &[384.56; 2], "2 x 384.6 pt, past the page's edge");
    let one = |n: usize| widths_pt(&growing(14), AUTO, &grid_of(1, 1440), &[row_of(&[(&tcw(1440), &"W".repeat(n))])]);
    assert_widths_pt(&one(60), &[633.74], "a 623 pt word");
    assert_widths_pt(&one(160), &[1584.0], "a 1661 pt word");
    let over = row_of(&[(&tcw(6000), PROBE_SENTENCE), (&tcw(6000), "x"), (&tcw(6000), "x")]);
    let got = widths_pt(&growing(14), AUTO, &grid_of(3, 6000), &[over]);
    assert_widths_pt(&got, &[172.69, 153.06, 153.06], "growAutofit keeps no preferred width past the room");
}

/// §17.4.63: a table widened to its preferred width scales its columns'
/// preferred widths in proportion (measured). Columns without one take all of
/// it, in proportion to their content. Declared: that is read from tables
/// Word saved, not measured.
#[test]
fn a_wider_preferred_table_width_is_shared_out() {
    let tbl_w = r#"<w:tblW w:w="9360" w:type="dxa"/>"#;
    let (p, one, two) = (PROBE_SENTENCE, tcw(1440), tcw(2880));
    assert_widths_pt(&row_widths_pt(tbl_w, &grid_of(2, 1440), &[(&one, p), (&one, "x")]), &[234.0; 2], "72 + 72 pt in 468");
    assert_widths_pt(&row_widths_pt(tbl_w, &grid_of(2, 1440), &[(&one, p), (&two, p)]), &[156.0, 312.0], "72 + 144 pt in 468");
    let got = row_widths_pt(tbl_w, "", &[(&two, "a"), ("", "x"), ("", "long shadows")]);
    assert_px(got[0], 144.0, "the column with a tcW keeps it");
    assert_px(got.iter().sum(), 468.0, "the table is as wide as its tblW");
    let natural = |text: &str| content_width("", &r("", text)).1 * 0.75 + 10.8;
    assert_px(got[2] / got[1], natural("long shadows") / natural("x"), "the others share the rest by their content");
}

/// Percentages are served before any other preferred width: in column order,
/// each its share of the table's width (its tblW, else the room) or what is
/// left of it. A column below its minimum is raised to it, and the other
/// percentages give that up in equal parts. The columns without a percentage
/// then fit what is left, as any columns fit their room (measured).
#[test]
fn percentages_are_served_first_in_column_order() {
    let p = PROBE_SENTENCE;
    let (p30, p60, p80) = (tcw_pct(1500), tcw_pct(3000), tcw_pct(4000));
    for (tbl_pr, cells, want, what) in [
        (FULL, &[(&*p30, "x"), (&*p80, p)][..], &[140.4, 327.6][..], "30 / 80%"),
        (FULL, &[(&*p80, p), (&*p30, "x")], &[374.4, 93.6], "80 / 30%"),
        (AUTO, &[(&*p30, "x"), (&*p80, p)], &[140.4, 327.6], "30 / 80% without a tblW"),
        (FULL, &[(&*p60, "x"), (&*p60, p), (&*p30, "x")], &[272.65, 179.05, 16.3], "60 / 60 / 30%"),
        (FULL, &[(&*p60, "x"), (&*p60, "x"), (&*p30, p)], &[253.7, 160.09, 54.21], "the sentence in the last column"),
        (AUTO, &[(&*p30, "x"), (&*tcw_pct(2000), p)], &[200.57, 267.43], "30 / 40% fill the room"),
        (FULL, &[(&*tcw(2808), "x"), (&*p80, p)], &[93.6, 374.4], "a length before 80%"),
        (FULL, &[(&*p30, "x"), (&*tcw(7488), p)], &[140.4, 327.6], "30% before a length"),
        (FULL, &[(&*p30, "x"), (&*tcw(4680), p), (&*tcw(4680), "x")], &[140.4, 170.5, 157.1], "30% before two lengths"),
    ] {
        assert_widths_pt(&row_widths_pt(tbl_pr, &grid_of(cells.len(), 3120), cells), want, what);
    }
    // The third column's word needs 41.8 pt over its 20%. From left to right,
    // the first gives a third of it, the second the 10.1 pt it can, and the
    // last the rest. Declared: the order is read from a Word-saved file.
    let (p20, w7, w12) = (tcw_pct(1000), "W".repeat(7), "W".repeat(12));
    let got = row_widths_pt(FULL, "", &[(&p30, "x"), (&p20, &w7), (&p20, &w12), (&p30, "x")]);
    assert_widths_pt(&got, &[126.47, 83.48, 135.39, 122.67], "a column that can give little");
}

/// A preferred width over several columns that have none of their own sizes
/// none of them: the columns stay as wide as their content (measured).
#[test]
fn a_spanning_tcw_sizes_no_two_columns() {
    let body = row_of(&[("", "x"), ("", PROBE_SENTENCE), ("", "x")]);
    for pr in [tcw(9360), tcw(7200), String::new()] {
        let span = gcell(&format!(r#"{pr}<w:gridSpan w:val="3"/>"#), "x");
        let got = widths_pt(&compat_mode(15), AUTO, &grid_of(3, 3120), &[span, body.clone()]);
        assert_widths_pt(&got, &[16.3, 435.4, 16.3], &format!("a spanning cell with {pr:?}"));
    }
}

/// A cell spanning columns widens them, in proportion to what they have, when
/// they cannot hold its longest word. Declared: not measured in Word.
#[test]
fn a_spanning_cell_widens_its_columns() {
    let span = gcell(&format!(r#"{}<w:gridSpan w:val="2"/>"#, tcw(2880)), &"W".repeat(30));
    let cells = row_of(&[(&tcw(720), "x"), (&tcw(2160), "x"), (&tcw(1440), "x")]);
    let got = widths_pt(&compat_mode(15), AUTO, &grid_of(3, 1440), &[span + &gcell(&tcw(1440), "x"), cells]);
    assert_px(got[0] + got[1], 322.27, "the spanned columns hold the word");
    assert_px(got[2], 72.0, "the third column keeps its tcW");
    let above = |j: usize, w: f64| (got[j] - 16.3) / w;
    assert!((above(0, 36.0) - above(1, 108.0)).abs() < 0.01, "what they gain is in proportion to 36 and 108 pt: {got:?}");
}

/// §17.4.29 noWrap: a cell that does not wrap makes its column as wide as its
/// text, unless it has a preferred length. Declared: §17.4.29 then keeps the
/// length until the other columns are at their minimums, which is not done.
#[test]
fn a_nowrap_cell_needs_its_whole_line() {
    let text = "long shadows stretch over";
    let line = content_width("", &r("", text)).1 * 0.75 + 10.8;
    let pct = format!("{}<w:noWrap/>", tcw_pct(500));
    let got = row_widths_pt(FULL, "", &[(&pct, text), ("", PROBE_SENTENCE)]);
    assert_widths_pt(&got, &[line, 468.0 - line], "10% and noWrap");
    let length = |no_wrap: &str| row_widths_pt(FULL, "", &[(&format!("{}{no_wrap}", tcw(1440)), text), ("", PROBE_SENTENCE)]);
    assert_eq!(length("<w:noWrap/>"), length(""), "1 in, with noWrap and without");
}

/// A nested autofit table is sized in its cell's content width, 457.2 pt
/// here, by the same rules and in every compatibilityMode (measured).
#[test]
fn a_nested_table_is_sized_in_its_cell() {
    let row = row_of(&[(&tcw(3600), PROBE_SENTENCE), (&tcw(3600), "x"), (&tcw(3600), "x")]);
    for mode in [14, 15] {
        for tbl_pr in [AUTO, FULL] {
            let got = nested_widths_pt(mode, "", tbl_pr, &grid_of(3, 3600), &row);
            assert_widths_pt(&got, &[157.0, 150.1, 150.1], &format!("3 x 180 pt, tblPr {tbl_pr}, mode {mode}"));
        }
    }
    let free = row_of(&[("", PROBE_SENTENCE), ("", "x"), ("", "x")]);
    assert_widths_pt(&nested_widths_pt(15, "", AUTO, &grid_of(3, 3120), &free), &[424.6, 16.3, 16.3], "sized by its content");
}

/// A table in a header or a text box is sized by the same rules in the width
/// it has there: the page's text width, or the box's between its insets.
#[test]
fn a_table_in_a_header_or_a_text_box_is_sized_in_its_own_room() {
    let wide = tcw(6000);
    let table = format!(r#"<w:tbl><w:tblPr>{AUTO}</w:tblPr><w:tblGrid/><w:tr>{}</w:tr></w:tbl><w:p/>"#, three_cells([&wide, &wide, &wide]));
    let boxed = text_box_body(true, (200, 50), (0, 0), "", "").replace("<w:p><w:r><w:t>Boxed.</w:t></w:r></w:p>", &table);
    let docx = unzip_replace(picture_docx(&boxed), "word/document.xml", "<w:pgSz", r#"<w:headerReference w:type="default" r:id="rId41"/><w:pgSz"#);
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>",
        r#"<Relationship Id="rId41" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#);
    let v = layout(in_compat_mode(Some(15), unzip_add(docx, "word/header1.xml", format!("<w:hdr {W_NS}>{table}</w:hdr>"))));
    let pages = v.pages.borrow();
    let in_box = &pages[0].positioned_text_boxes[0].rows[0];
    for (row, room, what) in [(&pages[0].header_rows[0], 624.0, "the header"), (in_box, 200.0 - 2.0 * 9.6, "the box")] {
        for cell in &row.cells {
            assert_px(cell.width_px, room / 3.0, what);
        }
    }
}

/// A nested table makes its cell as wide as it needs: at the least its
/// columns' longest words, whatever the cell's preferred width, and in a cell
/// without one its own preferred width. It is then sized in the cell that
/// gives it. Declared: not measured in Word; the second case is how the files
/// Word saved have it.
#[test]
fn a_nested_table_widens_its_cell() {
    let outer = |tc_pr: &str, tbl_pr: &str, text: &str| {
        let nested = format!(r#"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{}</w:tblGrid><w:tr>{}</w:tr></w:tbl><w:p/>"#, grid_of(1, 1440), gcell(&tcw(1440), text));
        let body = format!(r#"<w:tbl><w:tblPr>{AUTO}</w:tblPr><w:tblGrid/><w:tr><w:tc><w:tcPr>{tc_pr}</w:tcPr>{nested}</w:tc>{}</w:tr></w:tbl><w:p/>"#, gcell(&tcw(1440), "x"));
        let t = table_cache_in(Some(15), &body);
        let super::CellBlock::Table(nested) = &t.rows[0].cells[0].blocks[0] else { panic!("a nested table") };
        (t.col_widths_px[0] * 0.75, nested.col_widths_px[0] * 0.75)
    };
    let (cell, nested) = outer(&tcw(1440), AUTO, &"W".repeat(30));
    assert_px(nested, 322.27, "the nested column holds its word");
    assert_px(cell, 333.07, "the cell holds the nested table and its own margins");
    let (cell, nested) = outer("", r#"<w:tblW w:w="4000" w:type="dxa"/>"#, "x");
    assert_px(nested, 200.0, "the nested table's preferred width");
    assert_px(cell, 210.8, "a cell without one is as wide as it asks");
}

/// Tables nested 32 deep, each with a 120 pt tcW, widen every cell around them
/// for the innermost word and fill it. Each table is settled once; doing it
/// again at every level would take 2^32 times as long.
#[test]
fn deeply_nested_tables_are_each_sized_once() {
    let depth = 32;
    let body = (0..depth).fold(p_of("shadows"), |inner, _| format!(
        r#"<w:tbl><w:tblPr>{AUTO}</w:tblPr><w:tblGrid>{}</w:tblGrid><w:tr><w:tc><w:tcPr>{}</w:tcPr>{inner}</w:tc></w:tr></w:tbl>{}"#,
        grid_of(1, 2400), tcw(2400), p_of("x"),
    ));
    let mut t = &table_cache_in(Some(15), &body);
    for level in (1..=depth).rev() {
        let want = SHADOWS * 0.75 + 10.8 * level as f64;
        assert_px(t.col_widths_px[0] * 0.75, want, &format!("{level} tables from the innermost word"));
        if let Some(super::CellBlock::Table(nested)) = t.rows[0].cells[0].blocks.first() {
            t = nested;
        }
    }
}

/// A two-page table whose cells hold everything that depends on their width:
/// numbered, centred and justified text, tabs, floats, a nested table, rows
/// of an exact height and hidden end-of-cell marks, inside a comment's range.
/// Its columns are autofit and narrower than their words, or, with `widths`
/// (its own and its nested table's, pt), fixed at those.
fn busy_table_docx(widths: Option<(&[f64], &[f64])>) -> Vec<u8> {
    let layout = if widths.is_some() { r#"<w:tblLayout w:type="fixed"/>"# } else { "" };
    let tc_w = |nested: bool, col: usize, narrow: u32| match widths {
        Some((outer, inner)) => format!(r#"<w:tcW w:w="{}pt" w:type="dxa"/>"#, if nested { inner[col] } else { outer[col] }),
        None => tcw(narrow),
    };
    let cell = |col: usize, pr: &str, blocks: &str| format!("<w:tc><w:tcPr>{}{pr}</w:tcPr>{blocks}</w:tc>", tc_w(false, col, 1200 + 900 * col as u32));
    let list = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;
    let nested = format!(
        r#"<w:tbl><w:tblPr>{layout}</w:tblPr><w:tblGrid/><w:tr><w:tc><w:tcPr>{}</w:tcPr>{}</w:tc><w:tc><w:tcPr>{}</w:tcPr>{}</w:tc></w:tr></w:tbl>"#,
        tc_w(true, 0, 400), p(list, &r("", "nested item")), tc_w(true, 1, 600), p_of("incomprehensibilities of it"),
    );
    let rows: String = (0..8).map(|i| {
        let float = if i % 2 == 0 { picture_body(true, "") } else { text_box_body(true, (60, 30), (0, 0), "", "").replace(&"Text beside the box ".repeat(40), "") };
        format!(
            r#"<w:tr>{}{}{}</w:tr><w:tr><w:trPr><w:trHeight w:val="500" w:hRule="exact"/></w:trPr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr>"#,
            cell(0, "", &p(list, &r("", &filler(i, 1)))),
            cell(1, "", &(nested.clone() + &p(r#"<w:jc w:val="both"/>"#, &r("", &filler(i + 1, 2))))),
            cell(2, "", &float),
            cell(0, "", &p(r#"<w:jc w:val="center"/>"#, &r("", "straightforwardly"))),
            cell(1, "", &p(r#"<w:tabs><w:tab w:val="right" w:pos="2000"/></w:tabs>"#, "<w:r><w:t>left</w:t><w:tab/><w:t>right</w:t></w:r>")),
            cell(2, "", &p_of("exact")),
            cell(0, "<w:hideMark/>", "<w:p/>"), cell(1, "<w:hideMark/>", "<w:p/>"), cell(2, "<w:hideMark/>", "<w:p/>"),
        )
    }).collect();
    let body = format!(
        r#"<w:p><w:commentRangeStart w:id="1"/>{}</w:p><w:tbl><w:tblPr>{AUTO}{layout}</w:tblPr><w:tblGrid/>{rows}</w:tbl><w:p><w:pPr>{list}</w:pPr>{}<w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r></w:p>"#,
        r("", "before"), r("", "the list goes on"),
    );
    let docx = unzip_replace(picture_docx(&body), "word/numbering.xml", "</w:numbering>", &format!("{REPACK_LISTS}</w:numbering>"));
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>",
        r#"<Relationship Id="rId41" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/></Relationships>"#);
    let comments = format!(r#"<w:comments {W_NS}>{}</w:comments>"#, comment(1, &p_of("note")));
    in_compat_mode(Some(15), unzip_add(docx, "word/comments.xml", comments))
}

/// What `v` lays out, page by page, its numbers rounded to a millionth of a
/// pixel.
fn rounded_dump(v: &Viewer) -> String {
    let pages: String = v.push_records.borrow().iter().map(|r| restart_dump(&r.page, &r.open_comment_ids, r.section_page_idx)).collect();
    let mut out = String::new();
    let mut rest = pages.as_str();
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let len = rest[at..].find(|c: char| !matches!(c, '0'..='9' | '.' | 'e' | '-')).unwrap_or(rest.len() - at);
        out.push_str(&rest[..at]);
        match rest[at..at + len].parse::<f64>() {
            Ok(n) => out.push_str(&format!("{n:.6}")),
            Err(_) => out.push_str(&rest[at..at + len]),
        }
        rest = &rest[at + len..];
    }
    out + rest
}

/// An autofit table draws what a fixed table of the widths it comes to draws,
/// to the last line break, list number, comment mark, float and row height:
/// nothing is left of the widths its cells were first laid out at, and
/// nothing that runs on through the document has run twice.
#[test]
fn an_autofit_table_draws_what_a_fixed_table_of_its_widths_draws() {
    let autofit = layout(busy_table_docx(None));
    let table = body_caches(&autofit, 624.0).into_iter().find_map(|b| match b {
        super::BlockCache::Table(t) => Some(t),
        super::BlockCache::Paragraph(_) => None,
    }).expect("a table");
    let super::CellBlock::Table(nested) = &table.rows[0].cells[1].blocks[0] else { panic!("a nested table") };
    let pt = |widths: &[f64]| widths.iter().map(|w| w * 0.75).collect::<Vec<_>>();
    let (outer, inner) = (pt(&table.col_widths_px), pt(&nested.col_widths_px));
    assert!(outer[0] > 60.5 && outer[1] > 105.5, "the columns are widened by their words: {outer:?}");
    let fixed = layout(busy_table_docx(Some((&outer, &inner))));
    assert!(autofit.page_count() > 1, "the table spans pages");
    let (got, want) = (rounded_dump(&autofit), rounded_dump(&fixed));
    if got != want {
        let (at, got, want) = first_diff_line(&got, &want);
        panic!("dump line {at}\n  autofit {got}\n  fixed   {want}");
    }
    let texts = |v: &Viewer| v.para_meta.borrow().iter().map(|m| (m.para_id, m.logical_text.clone())).collect::<Vec<_>>();
    assert_eq!(texts(&autofit), texts(&fixed), "the paragraphs captured for selection");
}

/// Pages that start inside an autofit table are laid out again the same.
#[test]
fn restart_inside_an_autofit_table() {
    let (log, skipped) = assert_restartable("restart_autofit_table", busy_table_docx(None));
    assert_eq!(skipped, 0);
    assert!(log.len() > 1, "a page starts inside the table");
}

// ── Breaking a laid-out paragraph's lines again at another width ────────────
//
// An autofit table is sized from its cells' content (§17.4.52, §17.18.87), so
// its cells are laid out before their final width is known. Breaking a
// paragraph's lines again must then give what laying it out at that width
// from the start gives.

/// The body of `v`, a document already laid out, as the layout caches it
/// before any page is made: each block laid out on its own in
/// `content_width`.
fn body_caches(v: &Viewer, content_width: f64) -> Vec<super::BlockCache> {
    use super::wml::content_walk::{flatten_blocks, FlatBlock};
    let super::LoadedDoc::Wml(w) = &v.loaded else { panic!("a Word document") };
    let mut counters = super::wml::numbering::ListCounters::default();
    let mut blocks = Vec::new();
    for section in &w.sections {
        flatten_blocks(&section.blocks, &mut blocks);
    }
    blocks.iter().map(|block| match block {
        FlatBlock::Para(para) => {
            let marker = super::wml::numbering::resolve_numbering_marker(para, &w.numbering_levels, &mut counters, &w.style_ctx);
            let mut cache = super::layout_paragraph(
                &v.font_cache, para, content_width, marker.as_ref(), &w.style_ctx, w.default_ppr.as_ref(),
                w.default_tab_stop_px, &w.theme_fonts, &[], &[], None, false, None,
            ).expect("layout_paragraph");
            super::wml::render::layout_inline_text_boxes(
                &mut cache, &v.font_cache, &w.style_ctx, w.default_ppr.as_ref(), w.default_tab_stop_px, &w.theme_fonts, &w.numbering_levels,
            ).expect("layout_inline_text_boxes");
            super::BlockCache::Paragraph(cache)
        }
        FlatBlock::Table(table) => super::BlockCache::Table(super::layout_table(
            &v.font_cache, table, content_width, &w.style_ctx, w.default_ppr.as_ref(), w.default_tab_stop_px,
            &w.theme_fonts, &w.numbering_levels, &mut counters, None,
        ).expect("layout_table")),
    }).collect()
}

/// The paragraphs among [`body_caches`].
fn para_caches(v: &Viewer, content_width: f64) -> Vec<super::ParagraphCache> {
    body_caches(v, content_width).into_iter().filter_map(|b| match b {
        super::BlockCache::Paragraph(pc) => Some(pc),
        super::BlockCache::Table(_) => None,
    }).collect()
}

/// Everything the lines of `pc` hold, every number to its last bit: the line
/// boxes, the items with their glyphs, and the edges its tabs aim at.
fn lines_dump(pc: &super::ParagraphCache) -> String {
    use std::fmt::Write;
    let (mut styles, mut glyphs) = (Vec::new(), GlyphStream::default());
    let mut out = format!("{:?}\n", pc.tab_stops.edges);
    for line in &pc.lines {
        glyphs.begin_line("", "L");
        let _ = writeln!(out, "L w{:?} a{:?} d{:?} f{:?} i{:?} end{}", line.width(), line.max_ascent,
            line.max_descent, line.max_font_pt, line.max_image_height, line.ends_with as u8);
        for item in &line.items {
            let _ = write!(out, "  w{:?} cw{:?} ", item.width, item.content_width);
            item.dump_into(&mut out, &mut styles, &mut glyphs);
            out.push('\n');
        }
        glyphs.end_line();
    }
    out + &styles.join("\n") + &glyphs.finish()
}

/// Assert that `got` holds the lines `want` holds, or show the first
/// difference.
fn assert_same_lines(got: &super::ParagraphCache, want: &super::ParagraphCache, what: &str) {
    let (got, want) = (lines_dump(got), lines_dump(want));
    if got != want {
        let (at, got, want) = first_diff_line(&got, &want);
        panic!("{what}: dump line {at}\n   got {got}\n  want {want}");
    }
}

/// A list with a hanging decimal number, one whose number ends at its
/// position (§17.9.7 lvlJc), and one with a space after it (§17.9.28 suff).
const REPACK_LISTS: &str = r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="98"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%1."/><w:lvlJc w:val="right"/><w:pPr><w:ind w:left="1080" w:hanging="180"/></w:pPr></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="2"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:suff w:val="space"/><w:lvlText w:val="Article %1"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="0" w:firstLine="240"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num><w:num w:numId="3"><w:abstractNumId w:val="2"/></w:num>"#;

/// Paragraphs whose lines depend on the width in every way the line packer
/// knows, each named by what it tries.
fn repack_paragraphs() -> Vec<(&'static str, String)> {
    let text = filler(0, 3);
    // Every word and every space a run of its own: the space at a wrap is
    // then an item the packer drops.
    let spaced: String = text.split_whitespace().map(|w| r("", w) + &r("", " ")).collect();
    let hebrew = "שלום עולם ואלה הדברים אשר דבר אל כל העם בעבר הירדן ";
    let tabs = r#"<w:tabs><w:tab w:val="left" w:pos="900"/><w:tab w:val="center" w:pos="2400"/><w:tab w:val="decimal" w:pos="4000"/><w:tab w:val="right" w:leader="dot" w:pos="6000"/><w:tab w:val="bar" w:pos="300"/></w:tabs>"#;
    let tabbed = format!(r#"{}<w:r><w:tab/></w:r>{}<w:r><w:tab/></w:r>{}<w:r><w:tab/></w:r>{}<w:r><w:tab/></w:r>{}"#,
        r("", "a"), r("", "centred words"), r("", "12.345"), r("", "ends at the right"), r("", "and runs on past it"));
    let ptab = |to: &str, jc: &str| format!(r#"<w:r><w:ptab w:relativeTo="{to}" w:alignment="{jc}" w:leader="dot"/></w:r>"#);
    let absolute = format!("{}{}{}{}{}{}{}", r("", "start "), ptab("margin", "center"), r("", "middle"), ptab("margin", "right"), r("", "margin"), ptab("indent", "right"), r("", "indent"));
    let num = |id: u32| format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#);
    let rtl = r#"<w:bidi/>"#;
    vec![
        ("plain text", p("", &r("", &text))),
        ("a run per word and per space", p("", &spaced)),
        ("centred", p(r#"<w:jc w:val="center"/>"#, &spaced)),
        ("justified, first line indented", p(r#"<w:ind w:left="200" w:right="300" w:firstLine="400"/><w:jc w:val="both"/>"#, &r("", &text))),
        ("hanging", p(r#"<w:ind w:left="720" w:hanging="720"/>"#, &format!("{}<w:r><w:tab/></w:r>{spaced}", r("", "Term")))),
        ("tab stops", p(tabs, &tabbed)),
        ("tab stops, indented", p(&format!(r#"{tabs}<w:ind w:left="500" w:hanging="250"/>"#), &tabbed)),
        ("default tab stops", p("", &format!("{}<w:r><w:tab/></w:r>{}<w:r><w:tab/></w:r>{}", r("", "one"), r("", &text), r("", "two")))),
        ("absolute tabs", p(r#"<w:ind w:left="300" w:right="600"/>"#, &absolute)),
        ("a numbered item", p(&num(1), &r("", &text))),
        ("a number that ends at its place", p(&num(2), &spaced)),
        ("a number and a space", p(&num(3), &r("", &text))),
        ("right to left", p(rtl, &r("", &hebrew.repeat(3)))),
        ("right to left, indented, with tabs", p(&format!(r#"{tabs}{rtl}<w:ind w:left="300" w:right="700" w:firstLine="200"/>"#), &format!("{}<w:r><w:tab/></w:r>{}", r("", hebrew), r("", "שלום Latin words 12.5 עולם")))),
        ("right to left, absolute tabs", p(&format!(r#"{rtl}<w:ind w:left="300" w:right="600"/>"#), &format!("{}{}{}", r("", hebrew), ptab("margin", "right"), r("", "שלום")))),
        ("right-to-left words in left-to-right text", p("", &format!("{}{}{}{}", r("", "The words "), r("", " "), r("", hebrew), r("", &text)))),
        ("East Asian text", p("", &r("", "日本語の文章。「引用」とLatin 123の混在、行末の処理を確認する。"))),
        ("East Asian text, break anywhere", p(r#"<w:wordWrap w:val="0"/>"#, &r("", "日本語 unbreakable words 123の混在。"))),
        ("line, column and page breaks", p("", &format!(r#"{}{}<w:r><w:br/></w:r>{spaced}<w:r><w:br w:type="column"/></w:r>{}<w:r><w:br w:type="page"/></w:r>{}"#, r("", &text), r("", "  "), r("", &text), r("", "last")))),
        ("inline objects", p("", &format!("{}{}{}{}{}", spaced, picture_drawing(false, ""), r("", " "), story_box_drawing(false, NO_INSETS, &p("", &r("", "Boxed text that wraps in its box"))), r("", &text)))),
        ("a box in right-to-left text", p(rtl, &format!("{}{}{}", r("", hebrew), story_box_drawing(false, NO_INSETS, &p("", &r("", "Boxed"))), r("", hebrew)))),
        ("nothing", p(r#"<w:ind w:left="400"/><w:rPr><w:sz w:val="40"/></w:rPr>"#, "")),
        ("nothing, right to left", p(&format!(r#"{rtl}<w:rPr><w:sz w:val="40"/></w:rPr>"#), "")),
    ]
}

/// Breaking a laid-out paragraph's lines again at another width gives the
/// lines of laying it out at that width from the start, bit for bit, after
/// any number of widths before it.
#[test]
fn a_repacked_paragraph_is_the_paragraph_laid_out_at_that_width() {
    let (names, paras): (Vec<&str>, Vec<String>) = repack_paragraphs().into_iter().unzip();
    for mode in [None, Some(15)] {
        let docx = unzip_replace(picture_docx(&paras.concat()), "word/numbering.xml", "</w:numbering>", &format!("{REPACK_LISTS}</w:numbering>"));
        let v = layout(in_compat_mode(mode, docx));
        let mut repacked = para_caches(&v, 624.0);
        assert_eq!(repacked.len(), names.len(), "one cache per paragraph");
        for width in [624.0, 411.3, 250.0, 97.7, 20.0, 333.3, 624.0] {
            for ((name, got), want) in names.iter().zip(&mut repacked).zip(&para_caches(&v, width)) {
                got.repack(width, &v.font_cache);
                assert_same_lines(got, want, &format!("{name}, {width} px wide, mode {mode:?}"));
            }
        }
    }
}

/// Every cell of a whole document's table keeps its lines, bit for bit, when
/// they are broken again at the width they were laid out in, and takes a
/// narrower table's lines at that table's width.
#[test]
fn a_repacked_table_cell_is_the_cell_laid_out_at_that_width() {
    // Each cell's content width and its one paragraph.
    let cells = |v: &Viewer| -> Vec<(f64, super::ParagraphCache)> {
        body_caches(v, 624.0).into_iter()
            .filter_map(|b| match b { super::BlockCache::Table(t) => Some(t), super::BlockCache::Paragraph(_) => None })
            .flat_map(|t| t.rows).flat_map(|r| r.cells)
            .map(|mut c| match c.blocks.remove(0) {
                super::CellBlock::Paragraph(pc) => (c.width_px - c.mar_left - c.mar_right, pc),
                super::CellBlock::Table(_) => panic!("the table's cells hold text"),
            })
            .collect()
    };
    let wide = layout(oracle_flow_docx());
    let narrow = layout(unzip_replace(oracle_flow_docx(), "word/document.xml", r#"<w:tblW w:w="9360""#, r#"<w:tblW w:w="3000""#));
    let mut repacked = cells(&wide);
    assert_eq!(repacked.len(), 36 * 3, "every cell of the 36-row table");
    for (what, fixed) in [("the same width", cells(&wide)), ("a narrower table", cells(&narrow)), ("and back", cells(&wide))] {
        for ((_, got), (width, want)) in repacked.iter_mut().zip(&fixed) {
            got.repack(*width, &wide.font_cache);
            assert_same_lines(got, want, what);
        }
    }
}

// ── The width a cell's content needs (§17.18.87) ────────────────────────────
//
// The minimum is the widest content that cannot be broken, the maximum the
// widest paragraph on one line. The documents' text is Arimo 11 pt, whose
// advances are Arial's, so a word's width here is the width Word gave the
// column it was measured in.

/// Word's probe paragraph: its widest word is "shadows".
const PROBE_TEXT: &str = "The evening sun sinks behind the distant purple hills and long shadows stretch over";

/// "shadows" at 11 pt, px.
const SHADOWS: f64 = 57.886;

/// The minimum and maximum content width of each paragraph of `body`, laid
/// out 100 px wide in compatibilityMode `mode`.
fn content_widths_in(mode: Option<u32>, body: &str) -> Vec<(f64, f64)> {
    let docx = unzip_replace(picture_docx(body), "word/numbering.xml", "</w:numbering>", &format!("{REPACK_LISTS}</w:numbering>"));
    let v = layout(in_compat_mode(mode, docx));
    para_caches(&v, 100.0).iter().map(|pc| pc.content_px()).map(|w| (w.min, w.max)).collect()
}

/// The one paragraph's content widths.
fn content_width(ppr: &str, runs: &str) -> (f64, f64) {
    content_widths_in(None, &p(ppr, runs))[0]
}

/// The least content width is the widest word's, whatever width the
/// paragraph is laid out in and without the space after the word. Word
/// keeps a column that wide (measured: 43.4 pt for "shadows", 311.5 pt for 30
/// of "W", in compatibilityMode 14 and 15 alike).
#[test]
fn the_widest_word_is_the_minimum() {
    for mode in [None, Some(14), Some(15)] {
        let body: String = [PROBE_TEXT, "x", &"W".repeat(30), &"W".repeat(24)].iter().map(|t| p("", &r("", t))).collect();
        let widths = content_widths_in(mode, &body);
        for ((min, _), want) in widths.iter().zip([SHADOWS, 7.333, 415.293, 332.234]) {
            assert_px(*min, want, &format!("mode {mode:?}"));
        }
    }
}

/// The greatest content width is the widest line the paragraph has when only
/// its own line breaks end one.
#[test]
fn the_widest_unbroken_line_is_the_maximum() {
    let one_line = |text: &str| content_width("", &r("", text)).1;
    let sum = content_width("", &r("", &PROBE_TEXT.replace(' ', "\u{A0}"))).0;
    assert_px(one_line(PROBE_TEXT), sum, "the same text with no place to break");
    let broken = content_width("", &format!("{}<w:r><w:br/></w:r>{}", r("", "x"), r("", PROBE_TEXT))).1;
    assert_px(broken, sum, "the wider of two lines");
    assert_px(one_line("x"), 7.333, "a word");
}

/// A word split across runs is one word (UAX #14 finds no break in it), and
/// so is one with a no-break space in it; a hyphen or a space at the seam
/// still ends one.
#[test]
fn a_word_split_across_runs_is_one_minimum() {
    let min = |runs: &str| content_width("", runs).0;
    assert_px(min(&format!("{}{}", r("", "long sha"), r("", "dows stretch"))), SHADOWS, "two runs");
    assert_px(min(&format!("{}{}{}", r("", "s"), r("", "hadow"), r("", "s "))), SHADOWS, "three runs");
    let bold = r("<w:b/>", "dows");
    assert_px(min(&format!("{}{bold}", r("", "sha"))), min(&r("", "sha")) + min(&bold), "two faces");
    let (ten, nbsp, km) = (min(&r("", "10")), min(&r("", "x\u{A0}x")) - 2.0 * 7.333, min(&r("", "km")));
    assert_px(min(&format!("{}{}", r("", "10\u{A0}"), r("", "km"))), ten + nbsp + km, "a no-break space at the seam");
    assert_px(min(&format!("{}{}", r("", "shadows-"), r("", "xx"))), min(&r("", "shadows-")), "a hyphen at the seam");
    assert_px(min(&format!("{}{}{}", r("", "shadows"), r("", " "), r("", "xx"))), SHADOWS, "a space of its own");
    assert_px(min(&format!("{}{}", r("", "xx"), r("", "  shadows"))), SHADOWS, "spaces before the word");
    assert_px(min(&format!("{}{}", r("", "( "), r("", "shadows"))), SHADOWS, "a space after a parenthesis, where UAX #14 finds no break");
    assert_px(min(&format!("{}{}", r("", "shadows"), r("", " / x"))), SHADOWS, "a space before a slash, where it finds none either");
    let marked: String = (1..=2).map(|i| format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#)).collect();
    assert_px(min(&format!("{}{marked}{}", r("", "sha"), r("", "dows"))), SHADOWS, "bookmarks inside the word");
}

/// The side indents add to the minimum, and the first-line indent to the
/// first word alone (§17.3.1.12): a hanging indent lets that word be wider
/// than the others, a first-line indent leaves it less room.
#[test]
fn hanging_indent_lowers_the_first_minimum() {
    let min = |ind: &str, text: &str| content_width(ind, &r("", text)).0;
    let hanging = r#"<w:ind w:left="720" w:right="360" w:hanging="720"/>"#;
    assert_px(min(hanging, "shadows x"), 72.0 + SHADOWS - 48.0, "the first word hangs");
    assert_px(min(hanging, "x shadows"), 72.0 + SHADOWS, "the second does not");
    assert_px(content_width(hanging, &r("", "x shadows")).1, 72.0 + SHADOWS, "nor is the maximum less, though one line would be");
    let first = r#"<w:ind w:firstLine="360"/>"#;
    assert_px(min(first, "shadows x"), SHADOWS + 24.0, "the first word is indented");
    assert_px(min(first, "x shadows"), SHADOWS, "the second can start a line");
    assert_px(min(hanging, "x x"), 72.0 + 7.333, "narrower than the hang");
    assert_px(min(hanging, ""), 72.0, "no text: the indents");
    // Every bookmark but a paragraph's first is an item of no width before
    // its text; the first word is still the first.
    let bookmarks: String = (1..=3).map(|i| format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#)).collect();
    assert_px(content_width(hanging, &format!("{bookmarks}{}", r("", "shadows x"))).0, 72.0 + SHADOWS - 48.0, "bookmarks before the first word");
}

/// A tab takes no room in the minimum, as the text after it can start a
/// line, and its advance to its stop in the maximum (§17.3.1.37).
#[test]
fn tab_counts_zero_in_the_minimum() {
    let tab = "<w:r><w:tab/></w:r>";
    let runs = format!("{}{tab}{}", r("", "x"), r("", "shadows"));
    let (min, max) = content_width("", &runs);
    assert_px(min, SHADOWS, "the minimum");
    assert_px(max, 48.0 + SHADOWS, "to the default stop and on");
    let right = content_width(r#"<w:tabs><w:tab w:val="right" w:leader="dot" w:pos="4500"/></w:tabs>"#, &runs);
    assert_px(right.0, SHADOWS, "the minimum before a right tab");
    assert_px(right.1, 300.0, "the text ends at the right tab stop");
    let absolute = r#"<w:r><w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"/></w:r>"#;
    assert_px(content_width("", &format!("{}{absolute}{}", r("", "x"), r("", "shadows"))).1, 7.333 + SHADOWS, "an absolute tab has no place of its own");
}

/// An inline object is not broken and no word runs through it: a picture, a
/// shape, a text box and an equation are minimums of their own.
#[test]
fn inline_picture_is_its_own_minimum() {
    let between = |object: &str| format!("{}{object}{}", r("", "shadows"), r("", "shadows"));
    let (min, max) = content_width("", &between(&picture_drawing(false, "")));
    assert_px(min, 100.0, "a 100 px picture");
    assert_px(max, 100.0 + 2.0 * SHADOWS, "on one line with the words beside it");
    let boxed = content_width("", &between(&story_box_drawing(false, NO_INSETS, &p("", &r("", &"W".repeat(30))))));
    assert_px(boxed.0, 200.0, "a 200 px text box, whatever it holds");
    assert_px(content_width("", &between(&bare_shape(None, (150, 20), "", &filled_rect("C00000"), ""))).0, 150.0, "a shape");
    let v = layout(math_docx(&p("", &between("<m:oMath><m:r><m:t>abcdefghijklmnop</m:t></m:r></m:oMath>"))));
    let math = &para_caches(&v, 100.0)[0];
    let equation = math.lines.iter().flat_map(|l| &l.items).find(|it| it.math.is_some()).expect("the equation").width;
    assert!(equation > SHADOWS, "wider than the words");
    assert_px(math.content_px().min, equation, "an equation");
    assert_px(content_width("", &format!("{}{}", picture_drawing(true, ""), r("", "x"))).0, 7.333, "a floating picture is not in the line");
}

/// A list number and the word after it can stand on lines of their own, and
/// the number's slot ends where the text's lines begin (§17.9.28).
#[test]
fn a_list_number_adds_its_indent_to_the_minimum() {
    let (min, max) = content_width(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#, &r("", "shadows x"));
    assert_px(min, 48.0 + SHADOWS, "the text's indent and the word");
    assert_px(max, 48.0 + content_width("", &r("", "shadows x")).1, "the number stands in the hanging indent");
    // "Article 1" and a space, 16 px in: wider than the word, and not joined
    // to it.
    let number = content_width("", &r("", "Article\u{A0}1\u{A0}x")).0 - 7.333;
    let spaced = content_width(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr>"#, &r("", "shadows"));
    assert_px(spaced.0, 16.0 + number, "a number and a space");
    assert_px(spaced.1, 16.0 + number + SHADOWS, "on one line with the word");
}

/// East Asian text breaks between most characters and not before closing
/// punctuation (UAX #14, §17.3.1.16 kinsoku), unless the paragraph turns the
/// rule off; with §17.3.1.45 wordWrap off, words break anywhere.
#[test]
fn east_asian_minimums_follow_the_paragraphs_break_rules() {
    let min = |ppr: &str, text: &str| content_width(ppr, &r("", text)).0;
    let (one, two) = (min("", "語"), min("", "語。"));
    assert!(two > one * 1.5, "the full stop stays with its character: {two} over {one}");
    assert_px(min("", "日本語"), one, "one character");
    assert_px(min(r#"<w:kinsoku w:val="0"/>"#, "日本語。"), one, "kinsoku off");
    assert_px(min(r#"<w:wordWrap w:val="0"/>"#, "WxxxWxxx"), min("", "W"), "wordWrap off");
    let split = format!("{}{}", r("", "日本語"), r("", "。"));
    assert_px(content_width("", &split).0, two, "a full stop in the next run stays too");
}

/// A paragraph given its maximum keeps every line it would not break itself
/// whole, and given its minimum it has no item wider than its line: the
/// widths are the ones the line packer goes by, trailing spaces included
/// (which count in part below compatibilityMode 15).
#[test]
fn a_paragraph_at_its_content_widths_breaks_as_they_say() {
    let trailing = [("a trailing space", p("", &r("", "three short words "))), ("trailing runs of spaces", p("", &format!("{}{}", r("", "three short words"), r("", " ").repeat(3))))];
    let cases: Vec<_> = repack_paragraphs().into_iter().chain(trailing)
        // An absolute tab's place depends on the width itself, so there is no
        // width of its own to ask for.
        .filter(|(name, _)| !name.contains("absolute tabs"))
        .collect();
    let body: String = cases.iter().map(|(_, p)| p.as_str()).collect();
    for mode in [None, Some(15)] {
        let docx = unzip_replace(picture_docx(&body), "word/numbering.xml", "</w:numbering>", &format!("{REPACK_LISTS}</w:numbering>"));
        let v = layout(in_compat_mode(mode, docx));
        for ((name, _), mut pc) in cases.iter().zip(para_caches(&v, 333.0)) {
            let super::wml::content_width::ContentWidth { min, max } = pc.content_px();
            pc.repack(max, &v.font_cache);
            let own_breaks = pc.lines.iter().filter(|l| l.ends_with != super::BreakAfter::Allowed).count();
            assert_eq!(pc.lines.len(), own_breaks + 1, "{name}, mode {mode:?}: one line but for its own breaks at {max} px");
            let same = pc.content_px();
            assert_eq!((same.min, same.max), (min, max), "{name}, mode {mode:?}: the same at any width");
            pc.repack(min, &v.font_cache);
            let room = min - pc.layout.indent_left_px - pc.layout.indent_right_px;
            for (i, line) in pc.lines.iter().enumerate() {
                let room = room - if i == 0 { pc.layout.indent_first_line_px } else { 0.0 };
                for item in line.items.iter().filter(|it| it.tab.is_none()) {
                    assert!(item.content_width <= room + 1e-6, "{name}, mode {mode:?}: {:?} is {} px wide in {room}", item.text, item.content_width);
                }
            }
        }
    }
}

/// The one table of `body`, laid out in the page's text width.
fn table_cache(body: &str) -> super::wml::table::TableCache {
    table_cache_in(None, body)
}

/// [`table_cache`] in a document whose settings name `compatibilityMode`
/// `mode`, when there is one.
fn table_cache_in(mode: Option<u32>, body: &str) -> super::wml::table::TableCache {
    table_cache_of(in_compat_mode(mode, numbering_docx("", "", body)))
}

/// The first table in the body of `docx`, laid out in a 468 pt text width.
fn table_cache_of(docx: Vec<u8>) -> super::wml::table::TableCache {
    body_caches(&layout(docx), 624.0).into_iter().find_map(|b| match b {
        super::BlockCache::Table(t) => Some(t),
        super::BlockCache::Paragraph(_) => None,
    }).expect("a table")
}

/// A cell needs its widest block and its side margins (§17.4.42, 108
/// twentieths of a point each by default, 14.4 px together): its whole lines
/// where there is room, and its widest words in a table only that wide.
#[test]
fn a_cell_needs_its_widest_block_and_its_margins() {
    let cell = |tc_pr: &str, blocks: &str| format!(r#"<w:tc><w:tcPr>{tc_pr}</w:tcPr>{blocks}</w:tc>"#);
    let words = p("", &r("", "x")) + &p("", &r("", "long shadows"));
    let margins = r#"<w:tcMar><w:left w:w="300" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tcMar>"#;
    let widths = |tbl_pr: &str| table_cache(&format!(r#"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid/><w:tr>{}{}{}</w:tr></w:tbl><w:p/>"#,
        cell("", &words), cell(margins, &words), cell("", "<w:p/>"))).col_widths_px;
    let line = content_width("", &r("", "long shadows")).1;
    let least: f64 = 2.0 * SHADOWS + 14.4 + 20.0 + 14.4;
    let squeezed = format!(r#"<w:tblW w:w="{}pt" w:type="dxa"/>"#, least * 0.75);
    for (tbl_pr, text) in [("", line), (&*squeezed, SHADOWS)] {
        let got = widths(tbl_pr);
        for ((got, want), what) in got.iter().zip([14.4 + text, 20.0 + text, 14.4]).zip(["default margins", "its own margins", "an empty cell"]) {
            assert_px(*got, want, what);
        }
    }
}

/// A nested table needs the room its columns need together, each its widest
/// cell, and more when a cell spanning them needs it (§17.4.17). It would
/// take its preferred width (§17.4.63).
#[test]
fn nested_table_minimum_is_its_columns() {
    let row = |cells: &[String]| format!("<w:tr>{}</w:tr>", cells.concat());
    let span = |n: u32, text: &str| gcell(&format!(r#"<w:gridSpan w:val="{n}"/>"#), text);
    // The cell's column is as narrow as the nested table lets it be with a
    // tcW next to nothing, and as wide as it would take without one.
    let nested = |rows: &str| {
        let cell_px = |tc_pr: &str| table_cache(&format!(
            r#"<w:tbl><w:tblPr/><w:tblGrid>{}</w:tblGrid><w:tr><w:tc><w:tcPr>{tc_pr}</w:tcPr><w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/></w:tblPr><w:tblGrid>{}</w:tblGrid>{rows}</w:tbl>{}</w:tc></w:tr></w:tbl><w:p/>"#,
            grid_of(1, 9360), grid_of(3, 2000), p("", &r("", "x")),
        )).col_widths_px[0] - 14.4;
        (cell_px(&tcw(1)), cell_px(""))
    };
    let words = [row(&[gcell("", "x"), gcell("", "long shadows"), gcell("", "x")]), row(&[gcell("", "x x"), gcell("", "x"), gcell("", "")])].concat();
    let columns = 3.0 * 14.4 + 7.333 + SHADOWS + 7.333;
    let (min, max) = nested(&words);
    assert_px(min, columns, "the columns' widest words and margins");
    assert_px(max, 400.0, "its preferred width");
    let w30 = "W".repeat(30);
    assert_px(nested(&(words.clone() + &row(&[span(2, &w30), gcell("", "x")]))).0, 415.293 + 14.4 + 7.333 + 14.4, "a wide word over two columns");
    assert_px(nested(&(words.clone() + &row(&[span(3, "shadows")]))).0, columns, "a word the columns hold");
    assert_px(nested(&(words + &row(&[gcell("", "x"), span(2, &w30)]))).1, 415.293 + 2.0 * 14.4 + 7.333, "never less than the minimum");
    assert_px(nested(&row(&[gcell("", "x"), gcell("", "shadows")])).0, 2.0 * 14.4 + 7.333 + SHADOWS, "a column no cell covers needs nothing");
}

// ── Rows taller than a page (§17.4.6 cantSplit) ─────────────────────────────

/// A one-cell table whose single row holds 80 one-line paragraphs: taller
/// than the 864px text area. `lead` goes before the table.
fn tall_row_docx(tr_pr: &str, lead: &str) -> Vec<u8> {
    styled_tall_row_docx("", "", tr_pr, lead)
}

/// `tall_row_docx` with `styles` in the styles part and `tbl_pr` in the
/// table's tblPr.
fn styled_tall_row_docx(styles: &str, tbl_pr: &str, tr_pr: &str, lead: &str) -> Vec<u8> {
    let paras: String = (0..80).map(|k| p("", &r("", &format!("line {k}")))).collect();
    let body = format!(
        r#"{lead}<w:tbl><w:tblPr>{tbl_pr}<w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid><w:tr><w:trPr>{tr_pr}</w:trPr><w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr>{paras}</w:tc></w:tr></w:tbl><w:p/>"#
    );
    numbering_docx(styles, "", &body)
}

/// The page's row fragments as (page, bottom edge, line count).
fn row_fragments(v: &Viewer) -> Vec<(usize, f64, usize)> {
    v.pages.borrow().iter().enumerate().flat_map(|(pi, page)| {
        page.elements.iter().filter_map(move |e| match e {
            PageElement::TableRow(r) => Some((pi, r.y_top + r.height_px, r.cells[0].lines.len())),
            _ => None,
        }).collect::<Vec<_>>()
    }).collect()
}

/// The bottom of the text area: a 1056px page with 96px margins.
const TEXT_BOTTOM_PX: f64 = 960.0;

fn assert_row_stays_on_its_pages(frags: &[(usize, f64, usize)]) {
    assert_eq!(frags.iter().map(|f| f.2).sum::<usize>(), 80, "every line is placed once: {frags:?}");
    for (page, bottom, _) in frags {
        assert!(*bottom <= TEXT_BOTTOM_PX + 0.5, "the fragment on page {page} ends at {bottom}, past the text area");
    }
}

/// A row taller than a page that opens its page still splits.
#[test]
fn a_tall_row_at_the_top_of_a_page_splits() {
    let v = layout(tall_row_docx("", ""));
    let frags = row_fragments(&v);
    assert_row_stays_on_its_pages(&frags);
    assert_eq!(frags.iter().map(|f| f.0).collect::<Vec<_>>(), [0, 1]);
}

/// A cantSplit row that cannot fit on any page moves to a fresh page, as
/// the setting asks, and then splits rather than running off the bottom.
#[test]
fn a_cant_split_row_taller_than_a_page_splits_from_a_fresh_page() {
    let v = layout(tall_row_docx("<w:cantSplit/>", &p("", &r("", "before"))));
    let frags = row_fragments(&v);
    assert_row_stays_on_its_pages(&frags);
    assert_eq!(frags.iter().map(|f| f.0).collect::<Vec<_>>(), [1, 2], "it starts on the page after the lead paragraph");
}

#[test]
fn restart_cant_split_row_taller_than_a_page() {
    let (log, skipped) = assert_restartable("restart_cant_split_tall_row", tall_row_docx("<w:cantSplit/>", &p("", &r("", "before"))));
    assert_eq!(skipped, 0);
    assert!(log_has(&log, |r| matches!(r, super::ResumeAt::RowWhole { .. })), "the row is pushed whole first");
    assert!(log_has(&log, |r| matches!(r, super::ResumeAt::RowSplit { .. })), "and then splits");
}

// ── Table style inheritance (§17.7.6, §17.7.4.3 basedOn) ────────────────────

const ALL_SINGLE: &str = r#"<w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders>"#;

/// `Base` rules a grid, pads the left side, enlarges the text, fills the
/// header and sets the band size; `Derived` is based on it and adds only a
/// first band.
fn derived_styles() -> String {
    format!(
        r#"<w:style w:type="table" w:styleId="Base"><w:name w:val="Base"/><w:pPr><w:spacing w:after="400"/></w:pPr><w:rPr><w:sz w:val="48"/></w:rPr><w:tblPr><w:tblStyleRowBandSize w:val="1"/>{ALL_SINGLE}<w:tblCellMar><w:left w:w="500" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblStylePr w:type="firstRow"><w:tcPr><w:shd w:val="clear" w:fill="111111"/></w:tcPr></w:tblStylePr></w:style><w:style w:type="table" w:styleId="Derived"><w:name w:val="Derived"/><w:basedOn w:val="Base"/><w:tblStylePr w:type="band1Horz"><w:tcPr><w:shd w:val="clear" w:fill="AAAAAA"/></w:tcPr></w:tblStylePr></w:style>"#
    )
}

fn two_rows(tbl_pr: &str, styles: &str) -> Vec<PagedTableRow> {
    let row = format!("{}{}", bcell("", "a"), bcell("", "b"));
    table_rows_of(&layout(bordered_table_docx(tbl_pr, &[&row, &row], styles)))
}

/// A table style takes everything it does not set from the style it is
/// based on: borders, cell margins, conditional regions, text formatting.
#[test]
fn a_table_style_inherits_through_based_on() {
    let rows = two_rows(r#"<w:tblStyle w:val="Derived"/><w:tblLook w:firstRow="1"/>"#, &derived_styles());
    let plain = two_rows("", "");
    let cell = &rows[0].cells[0];
    assert!(cell.border_top.is_some() && cell.border_right.is_some(), "the base style's grid");
    assert_px(cell.lines[0].content_left - cell.x, 500.0 * PX_PER_TWIP, "the base style's left margin");
    assert_eq!(cell.fill_color, fill("111111"), "the base style's header fill");
    assert_eq!(rows[1].cells[0].fill_color, fill("AAAAAA"), "the derived style's own band");
    assert!(cell.lines[0].line_height > plain[0].cells[0].lines[0].line_height * 1.5, "the base style's 24pt text");
    assert!(rows[0].height_px > cell.lines[0].line_height + 20.0, "the base style's space after the paragraph");
}

/// §17.7.4.17: a table that names no style uses the default table style.
#[test]
fn a_table_without_a_style_uses_the_default_table_style() {
    let styles = derived_styles().replace(r#"w:styleId="Derived""#, r#"w:default="1" w:styleId="Derived""#);
    let rows = two_rows("", &styles);
    assert!(rows[0].cells[0].border_top.is_some(), "the default style's grid");
    assert_eq!(rows[1].cells[0].fill_color, fill("AAAAAA"), "its band");
}

/// A direct tblBorders that names one edge keeps the style's other edges.
#[test]
fn direct_table_borders_override_the_style_edge_by_edge() {
    let direct = r#"<w:tblStyle w:val="Derived"/><w:tblBorders><w:insideH w:val="nil"/><w:top w:val="single" w:sz="24" w:color="FF0000"/></w:tblBorders>"#;
    let rows = two_rows(direct, &derived_styles());
    let cell = &rows[0].cells[0];
    assert_eq!(cell.border_top.as_ref().map(|e| e.color.as_str()), Some("#FF0000"), "the direct top");
    assert!(cell.border_bottom.is_none(), "the direct nil removes the rule between rows");
    assert!(cell.border_left.is_some() && cell.border_right.is_some(), "the style's left and insideV stay");
    assert!(rows[1].cells[0].border_bottom.is_some(), "the style's bottom stays");
}

// ── Style regions as Word applies them (measured in Word, not §17.7.6) ──────

/// A table style from `regions` (pairs of region type and fill) and the
/// contents of its tblPr.
fn region_style(tbl_pr: &str, regions: &[(&str, &str)]) -> String {
    let regions: String = regions.iter()
        .map(|(t, f)| format!(r#"<w:tblStylePr w:type="{t}"><w:tcPr><w:shd w:val="clear" w:fill="{f}"/></w:tcPr></w:tblStylePr>"#))
        .collect();
    format!(r#"<w:style w:type="table" w:styleId="R"><w:name w:val="R"/><w:tblPr>{tbl_pr}</w:tblPr>{regions}</w:style>"#)
}

/// Every cell's fill, as the two hex digits its test colour repeats, in a
/// table of `rows` x 4 one-letter cells that uses style `R`; `--` is no fill.
/// The first `header_rows` rows are marked tblHeader.
fn region_map(style: &str, tbl_look: &str, rows: usize, header_rows: usize) -> Vec<String> {
    let cell = r#"<w:tc><w:tcPr><w:tcW w:w="1000" w:type="dxa"/></w:tcPr><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc>"#.repeat(4);
    let trs: String = (0..rows)
        .map(|r| format!("<w:tr>{}{cell}</w:tr>", if r < header_rows { "<w:trPr><w:tblHeader/></w:trPr>" } else { "" }))
        .collect();
    let grid = r#"<w:gridCol w:w="1000"/>"#.repeat(4);
    let body = format!(r#"<w:tbl><w:tblPr><w:tblStyle w:val="R"/><w:tblW w:w="4000" w:type="dxa"/>{tbl_look}</w:tblPr><w:tblGrid>{grid}</w:tblGrid>{trs}</w:tbl><w:p/>"#);
    let v = layout(numbering_docx(style, "", &body));
    table_rows_of(&v).iter()
        .map(|r| r.cells.iter().map(|c| c.fill_color.as_deref().map_or("--".to_string(), |f| f[1..3].to_string())).collect::<Vec<_>>().join(" "))
        .collect()
}

const BAND_SIZES: &str = r#"<w:tblStyleRowBandSize w:val="1"/><w:tblStyleColBandSize w:val="1"/>"#;
const BANDS: [(&str, &str); 4] = [("band1Horz", "111111"), ("band2Horz", "222222"), ("band1Vert", "AAAAAA"), ("band2Vert", "BBBBBB")];
const NO_EDGES: &str = r#"<w:tblLook w:firstRow="0" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="0"/>"#;
const ALL_EDGES: &str = r#"<w:tblLook w:firstRow="1" w:lastRow="1" w:firstColumn="1" w:lastColumn="1" w:noHBand="0" w:noVBand="0"/>"#;

/// Bands show only on an axis whose band size the style sets.
#[test]
fn bands_need_a_band_size() {
    assert_eq!(region_map(&region_style("", &BANDS), NO_EDGES, 2, 0), ["-- -- -- --", "-- -- -- --"]);
    let rows_only = region_style(r#"<w:tblStyleRowBandSize w:val="1"/>"#, &BANDS);
    assert_eq!(region_map(&rows_only, NO_EDGES, 2, 0), ["11 11 11 11", "22 22 22 22"]);
}

/// Column bands lie over row bands, and a band is as many rows or columns
/// wide as its size.
#[test]
fn column_bands_lie_over_row_bands() {
    assert_eq!(region_map(&region_style(BAND_SIZES, &BANDS), NO_EDGES, 2, 0), ["AA BB AA BB", "AA BB AA BB"]);
    let wide = region_style(r#"<w:tblStyleRowBandSize w:val="2"/><w:tblStyleColBandSize w:val="2"/>"#, &BANDS[..2]);
    assert_eq!(region_map(&wide, NO_EDGES, 5, 0), ["11 11 11 11", "11 11 11 11", "22 22 22 22", "22 22 22 22", "11 11 11 11"]);
    let wide_cols = region_style(r#"<w:tblStyleColBandSize w:val="2"/>"#, &BANDS[2..]);
    assert_eq!(region_map(&wide_cols, NO_EDGES, 1, 0), ["AA AA BB BB"]);
}

/// Row regions lie over column regions, corner cells over both. A band
/// skips the edge rows or columns of its own axis that the style formats,
/// and still shows through the other axis's edges.
#[test]
fn edge_regions_and_corners_lie_over_the_bands() {
    let mut regions = BANDS.to_vec();
    regions.extend([("firstRow", "F0F0F0"), ("lastRow", "E0E0E0"), ("firstCol", "C0C0C0"), ("lastCol", "D0D0D0")]);
    assert_eq!(
        region_map(&region_style(BAND_SIZES, &regions), ALL_EDGES, 4, 0),
        ["F0 F0 F0 F0", "C0 AA BB D0", "C0 AA BB D0", "E0 E0 E0 E0"],
    );
    // With edges that set no fill, the bands show where Word puts them.
    let mut bare = BANDS.to_vec();
    bare.extend([("firstRow", ""), ("lastRow", ""), ("firstCol", ""), ("lastCol", "")]);
    let bare = region_style(BAND_SIZES, &bare).replace(r#"<w:shd w:val="clear" w:fill=""/>"#, "<w:noWrap/>");
    assert_eq!(
        region_map(&bare, ALL_EDGES, 4, 0),
        ["-- AA BB --", "11 AA BB 11", "22 AA BB 22", "-- AA BB --"],
    );
    regions.extend([("nwCell", "010101"), ("neCell", "020202"), ("swCell", "030303"), ("seCell", "040404")]);
    let cornered = region_map(&region_style(BAND_SIZES, &regions), ALL_EDGES, 4, 0);
    assert_eq!((cornered[0].as_str(), cornered[3].as_str()), ("01 F0 F0 02", "03 E0 E0 04"));
}

/// A header or total row the style does not format is banded like any row.
#[test]
fn an_unformatted_header_row_is_banded() {
    let style = region_style(BAND_SIZES, &BANDS[..2]);
    assert_eq!(region_map(&style, ALL_EDGES, 3, 0), ["11 11 11 11", "22 22 22 22", "11 11 11 11"]);
}

/// Every leading "repeat as header row" row is a header row, and band 1
/// starts under the last of them.
#[test]
fn every_leading_header_row_takes_the_header_region() {
    let mut regions = BANDS[..2].to_vec();
    regions.push(("firstRow", "F0F0F0"));
    let look = r#"<w:tblLook w:firstRow="1" w:noVBand="1"/>"#;
    assert_eq!(
        region_map(&region_style(BAND_SIZES, &regions), look, 4, 2),
        ["F0 F0 F0 F0", "F0 F0 F0 F0", "11 11 11 11", "22 22 22 22"],
    );
}

/// A table with no tblLook has a header row and a first column and no
/// column bands, and a wholeTable region formats nothing.
#[test]
fn a_missing_table_look_and_the_whole_table_region() {
    let mut regions = BANDS.to_vec();
    regions.extend([("firstRow", "F0F0F0"), ("lastRow", "E0E0E0"), ("firstCol", "C0C0C0"), ("lastCol", "D0D0D0")]);
    assert_eq!(
        region_map(&region_style(BAND_SIZES, &regions), "", 3, 0),
        ["F0 F0 F0 F0", "C0 11 11 11", "C0 22 22 22"],
    );
    let whole = region_style("", &[("wholeTable", "999999")]);
    assert_eq!(region_map(&whole, NO_EDGES, 1, 0), ["-- -- -- --"]);
}

// ── What a table style sets on every cell, row and the table (§17.7.6) ──────

fn plain_style(inner: &str) -> String {
    format!(r#"<w:style w:type="table" w:styleId="S"><w:name w:val="S"/>{inner}</w:style>"#)
}

/// A style's own tcPr formats every cell: fill, padding, vertical
/// alignment and borders. A region or the cell itself still overrides it.
#[test]
fn a_table_style_formats_every_cell() {
    let style = plain_style(r#"<w:tblPr><w:tblStyleRowBandSize w:val="1"/></w:tblPr><w:tcPr><w:tcBorders><w:insideV w:val="single" w:sz="8" w:color="FF0000"/></w:tcBorders><w:shd w:val="clear" w:fill="CCCCCC"/><w:tcMar><w:left w:w="400" w:type="dxa"/></w:tcMar><w:vAlign w:val="bottom"/></w:tcPr><w:tblStylePr w:type="band2Horz"><w:tcPr><w:shd w:val="clear" w:fill="222222"/><w:tcMar><w:left w:w="700" w:type="dxa"/></w:tcMar></w:tcPr></w:tblStylePr>"#);
    let tall = r#"<w:trPr><w:trHeight w:val="1500"/></w:trPr>"#;
    let rows_xml = [
        format!("{tall}{}{}", bcell("", "a"), bcell(r#"<w:shd w:val="clear" w:fill="00FF00"/><w:vAlign w:val="top"/>"#, "b")),
        format!("{}{}", bcell("", "a"), bcell("", "b")),
    ];
    let v = layout(bordered_table_docx(r#"<w:tblStyle w:val="S"/><w:tblLook w:firstRow="0" w:firstColumn="0"/>"#, &[&rows_xml[0], &rows_xml[1]], &style));
    let rows = table_rows_of(&v);
    let (a, b) = (&rows[0].cells[0], &rows[0].cells[1]);
    assert_eq!(a.fill_color, fill("CCCCCC"), "the style's fill");
    assert_eq!(b.fill_color, fill("00FF00"), "the cell's own fill");
    assert_eq!(rows[1].cells[0].fill_color, fill("222222"), "a band's fill over the style's");
    assert_px(a.lines[0].content_left - a.x, 400.0 * PX_PER_TWIP, "the style's left padding");
    assert_px(rows[1].cells[0].lines[0].content_left - rows[1].cells[0].x, 700.0 * PX_PER_TWIP, "a band's padding over the style's");
    assert!(a.lines[0].baseline_y > b.lines[0].baseline_y + 50.0, "bottom-aligned by the style, beside a top-aligned cell");
    assert_eq!(a.border_right.as_ref().map(|e| e.color.as_str()), Some("#FF0000"), "the style's rule between columns");
    assert!(a.border_left.is_none(), "which is not drawn on the table's outline");
}

/// A style's tblPr places the table: alignment and indent. The table's own
/// alignment overrides the style's.
#[test]
fn a_table_style_aligns_and_indents_the_table() {
    let x = |style_tbl_pr: &str, direct: &str| {
        let style = plain_style(&format!("<w:tblPr>{style_tbl_pr}</w:tblPr>"));
        two_rows(&format!(r#"<w:tblStyle w:val="S"/>{direct}"#), &style)[0].cells[0].x
    };
    let left = x("", "");
    let text_width = 9360.0 * PX_PER_TWIP;
    let table_width = 4000.0 * PX_PER_TWIP;
    assert_px(x(r#"<w:jc w:val="center"/>"#, "") - left, (text_width - table_width) / 2.0, "centred by the style");
    assert_px(x(r#"<w:tblInd w:w="720" w:type="dxa"/>"#, "") - left, 48.0, "indented by the style");
    assert_px(x(r#"<w:jc w:val="center"/>"#, r#"<w:jc w:val="left"/>"#), left, "the table's own alignment");
    assert_px(x(r#"<w:tblInd w:w="50%" w:type="pct"/>"#, ""), left, "a percentage indent is ignored");
}

/// A style's trPr keeps its rows whole: the row moves to the next page
/// before it splits.
#[test]
fn a_table_style_keeps_rows_from_splitting() {
    let lead = p("", &r("", "before"));
    let style = plain_style("<w:trPr><w:cantSplit/></w:trPr>");
    let free = row_fragments(&layout(styled_tall_row_docx(&plain_style(""), r#"<w:tblStyle w:val="S"/>"#, "", &lead)));
    assert_eq!(free[0].0, 0, "without the setting the row starts under the lead paragraph");
    let kept = row_fragments(&layout(styled_tall_row_docx(&style, r#"<w:tblStyle w:val="S"/>"#, "", &lead)));
    assert_eq!(kept[0].0, 1, "the style's cantSplit moves it to a fresh page");
    let direct = row_fragments(&layout(styled_tall_row_docx(&style, r#"<w:tblStyle w:val="S"/>"#, r#"<w:cantSplit w:val="0"/>"#, &lead)));
    assert_eq!(direct[0].0, 0, "the row's own setting overrides the style's");
}

// ── Header rows repeat on every page (§17.4.49 tblHeader) ───────────────────

/// A one-column table of `header_rows` red "repeat as header row" rows and
/// then `body_rows` plain rows; `mark` names the 0-based rows that carry
/// tblHeader. The third body row is `tall` paragraphs high.
fn header_table_docx_with(mark: &[usize], header_rows: usize, body_rows: usize, tall: usize) -> Vec<u8> {
    let row = |i: usize| {
        let tr_pr = if mark.contains(&i) { "<w:trPr><w:tblHeader/></w:trPr>" } else { "" };
        let shd = if i < header_rows { r#"<w:shd w:val="clear" w:fill="FF0000"/>"# } else { "" };
        let n = if i == header_rows + 2 { tall } else { 1 };
        let paras: String = (0..n).map(|k| p("", &r("", &format!("r{i} l{k}")))).collect();
        format!(r#"<w:tr>{tr_pr}<w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/>{shd}</w:tcPr>{paras}</w:tc></w:tr>"#)
    };
    let rows: String = (0..header_rows + body_rows).map(row).collect();
    let body = format!(r#"<w:tbl><w:tblPr><w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>{rows}</w:tbl><w:p/>"#);
    numbering_docx("", "", &body)
}

/// Each page's rows as `H` (a red header row) or `b` (a body row or a
/// fragment of one).
fn row_kinds(v: &Viewer) -> Vec<String> {
    v.pages.borrow().iter().map(|page| {
        page.elements.iter().filter_map(|e| match e {
            PageElement::TableRow(r) => Some(if r.cells[0].fill_color.is_some() { 'H' } else { 'b' }),
            _ => None,
        }).collect()
    }).collect()
}

/// The header rows are drawn again at the top of every page the table
/// continues onto, and nowhere else; the body rows are each placed once.
#[test]
fn header_rows_repeat_on_every_page() {
    let v = layout(header_table_docx_with(&[0, 1], 2, 120, 1));
    let kinds = row_kinds(&v);
    assert!(kinds.len() >= 3, "the table runs over three pages: {kinds:?}");
    for page in &kinds {
        assert!(page.starts_with("HHb"), "each page opens with both header rows: {page}");
        assert_eq!(page.matches('H').count(), 2, "and has them once: {page}");
    }
    assert_eq!(kinds.concat().matches('b').count(), 120, "every body row once");
    // A repeated row is drawn where the page's text starts, and the rows
    // under it follow without a gap or an overlap.
    let pages = v.pages.borrow();
    let rows: Vec<&PagedTableRow> = pages[1].elements.iter().filter_map(|e| match e {
        PageElement::TableRow(r) => Some(r),
        _ => None,
    }).collect();
    assert_px(rows[0].y_top, 96.0, "the first repeated row");
    for pair in rows.windows(2) {
        assert_px(pair[1].y_top, pair[0].y_top + pair[0].height_px, "rows stack");
    }
    assert!(rows.last().is_some_and(|r| r.y_top + r.height_px <= TEXT_BOTTOM_PX + 0.5), "the page still ends inside the text area");
}

/// Only the run of marked rows that starts at the first row repeats.
#[test]
fn only_leading_header_rows_repeat() {
    let later = row_kinds(&layout(header_table_docx_with(&[1], 2, 120, 1)));
    assert_eq!(later[1].matches('H').count(), 0, "a marked row under an unmarked one does not repeat: {}", later[1]);
    let first_only = row_kinds(&layout(header_table_docx_with(&[0], 2, 120, 1)));
    assert!(first_only[1].starts_with("Hb"), "only the marked first row repeats: {}", first_only[1]);
    let none = row_kinds(&layout(header_table_docx_with(&[], 2, 120, 1)));
    assert_eq!(none[1].matches('H').count(), 0);
}

/// The header repeats above the rest of a row that splits across the page.
#[test]
fn header_rows_repeat_above_a_split_row() {
    let v = layout(header_table_docx_with(&[0], 1, 4, 70));
    let kinds = row_kinds(&v);
    assert_eq!(kinds[0], "Hbbb", "the header, two rows and the start of the tall row");
    assert!(kinds[1].starts_with("Hb"), "the header, then the rest of the tall row: {}", kinds[1]);
    let lines: usize = v.pages.borrow().iter().flat_map(|pg| pg.elements.iter()).map(|e| match e {
        PageElement::TableRow(r) if r.cells[0].fill_color.is_none() => r.cells[0].lines.len(),
        _ => 0,
    }).sum();
    assert_eq!(lines, 70 + 3, "every body line once");
}

/// A repeated header is display only: its lines belong to no paragraph, so
/// selection and copy see the header once.
#[test]
fn repeated_header_rows_are_not_selectable() {
    let v = layout(header_table_docx_with(&[0], 1, 120, 1));
    let pages = v.pages.borrow();
    let header_para = |page: usize| pages[page].elements.iter().find_map(|e| match e {
        PageElement::TableRow(r) => Some(r.cells[0].lines[0].para),
        _ => None,
    }).unwrap();
    assert_ne!(header_para(0), crate::wml::page::PARA_SENTINEL, "the header itself");
    assert_eq!(header_para(1), crate::wml::page::PARA_SENTINEL, "its repeat");
}

#[test]
fn restart_repeated_header_rows() {
    let (log, skipped) = assert_restartable("restart_repeated_header_whole", header_table_docx_with(&[0, 1], 2, 120, 1));
    assert_eq!(skipped, 0);
    assert!(log_has(&log, |r| matches!(r, super::ResumeAt::RowWhole { .. })));
    let (log, skipped) = assert_restartable("restart_repeated_header_split", header_table_docx_with(&[0], 1, 4, 70));
    assert_eq!(skipped, 0);
    assert!(log_has(&log, |r| matches!(r, super::ResumeAt::RowSplit { .. })));
}

/// A table in balanced columns keeps its cells' vertical alignment.
#[test]
fn a_balanced_table_keeps_cell_vertical_alignment() {
    let cell = |v_align: &str| format!(r#"<w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/>{v_align}</w:tcPr>{}</w:tc>"#, p("", &r("", "x")));
    let table = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:trPr><w:trHeight w:val="1500"/></w:trPr>{}{}</w:tr></w:tbl>"#,
        cell(""), cell(r#"<w:vAlign w:val="bottom"/>"#),
    );
    let sect = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720"/></w:sectPr>"#;
    let body = format!(r#"{table}<w:p><w:pPr>{sect}</w:pPr></w:p>{}"#, para("After"));
    let docx = unzip_replace(numbering_docx("", "", &body), "word/document.xml", "<w:sectPr>\n  <w:pgSz", r#"<w:sectPr><w:type w:val="continuous"/><w:pgSz"#);
    let v = layout(docx);
    let row = table_rows_of(&v).remove(0);
    let (top, bottom) = (row.cells[0].lines[0].baseline_y, row.cells[1].lines[0].baseline_y);
    assert!(bottom > top + 50.0, "the bottom-aligned cell's text sits lower: {top} vs {bottom}");
}

// ── Spacer and hidden rows (§17.4.21 hideMark, §17.4.20 hidden) ─────────────

/// An empty cell with hideMark adds no line to its row's height, so a thin
/// spacer row stays thin; a cell with text is unaffected.
#[test]
fn hide_mark_keeps_an_empty_row_thin() {
    let empty = |tc_pr: &str| format!(r#"<w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/>{tc_pr}</w:tcPr><w:p/></w:tc>"#);
    let spacer = |tc_pr: &str| format!(r#"<w:trPr><w:trHeight w:val="60"/></w:trPr>{0}{0}"#, empty(tc_pr));
    let height = |row: &str| table_rows_of(&layout(bordered_table_docx("", &[row], "")))[0].height_px;
    assert!(height(&spacer("")) > 12.0, "the paragraph mark sets the height without hideMark");
    assert_px(height(&spacer("<w:hideMark/>")), 60.0 * PX_PER_TWIP, "the row height alone with hideMark");
    let with_text = format!("{}{}", bcell("<w:hideMark/>", "text"), empty("<w:hideMark/>"));
    assert!(height(&with_text) > 12.0, "a cell with text still counts");
}

/// A hidden row is not laid out: the rows around it close up.
#[test]
fn a_hidden_row_takes_no_space() {
    let row = format!("{}{}", bcell("", "a"), bcell("", "b"));
    let hidden = format!("<w:trPr><w:hidden/></w:trPr>{row}");
    let shown = table_rows_of(&layout(bordered_table_docx(GRID, &[&row, &row], "")));
    let with_hidden = table_rows_of(&layout(bordered_table_docx(GRID, &[&row, &hidden, &row], "")));
    assert_eq!(with_hidden.len(), 2);
    assert_px(with_hidden[1].y_top, shown[1].y_top, "the row after the hidden one");
    assert!(with_hidden[1].cells[0].border_bottom.is_some(), "which is the table's last row");
}

// ── Right-to-left tables and row alignment (§17.4.1, §17.4.27, §17.4.60) ────

/// The first row of a 1000 + 3000 twip table: each cell's left edge and
/// width, and the row itself.
fn uneven_row(tbl_pr: &str, tr_extra: &str) -> PagedTableRow {
    let cell = |w: u32, text: &str| format!(r#"<w:tc><w:tcPr><w:tcW w:w="{w}" w:type="dxa"/></w:tcPr>{}</w:tc>"#, p("", &r("", text)));
    let body = format!(
        r#"<w:tbl><w:tblPr>{tbl_pr}<w:tblW w:w="4000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="3000"/></w:tblGrid><w:tr>{tr_extra}{}{}</w:tr></w:tbl><w:p/>"#,
        cell(1000, "a"), cell(3000, "b"),
    );
    table_rows_of(&layout(numbering_docx("", "", &body))).remove(0)
}

/// The left and right edges of the text area: a 12240 twip page with 1440
/// twip margins.
const TEXT_LEFT_PX: f64 = 96.0;
const TEXT_RIGHT_PX: f64 = 720.0;

/// §17.4.1: a visually right-to-left table shows its first cell on the
/// right, sits at the right margin, and mirrors its borders and indent.
#[test]
fn a_right_to_left_table_is_mirrored() {
    let row = uneven_row(&format!("<w:bidiVisual/>{GRID}"), "");
    let (a, b) = (&row.cells[0], &row.cells[1]);
    assert_px(a.x + a.width_px, TEXT_RIGHT_PX, "the first cell ends at the right margin");
    assert_px(b.x + b.width_px, a.x, "the second cell is to its left");
    assert_px(a.width_px, 1000.0 * PX_PER_TWIP, "and keeps its own width");
    assert_eq!(a.border_right.as_ref().map(|e| e.color.as_str()), Some("#000000"), "the table's left border, on the right");
    assert_eq!(b.border_left.as_ref().map(|e| e.color.as_str()), Some("#FF0000"), "the table's right border, on the left");
    assert_eq!(a.border_left, b.border_right, "one line between the two cells");
    let indented = uneven_row(r#"<w:bidiVisual/><w:tblInd w:w="720" w:type="dxa"/>"#, "");
    assert_px(indented.cells[0].x + indented.cells[0].width_px, TEXT_RIGHT_PX - 48.0, "the indent is from the right");
    let ended = uneven_row(r#"<w:bidiVisual/><w:jc w:val="end"/>"#, "");
    assert_px(ended.cells[1].x, TEXT_LEFT_PX, "the trailing edge is the left margin");
}

/// A row's own alignment (§17.4.27), or its table-level exception's
/// (§17.4.26), places that row.
#[test]
fn a_row_can_set_its_own_alignment() {
    let table_right = TEXT_RIGHT_PX - 4000.0 * PX_PER_TWIP;
    assert_px(uneven_row("", "").cells[0].x, TEXT_LEFT_PX, "the table's default");
    assert_px(uneven_row("", r#"<w:trPr><w:jc w:val="right"/></w:trPr>"#).cells[0].x, table_right, "the row's jc");
    assert_px(uneven_row("", r#"<w:tblPrEx><w:jc w:val="right"/></w:tblPrEx>"#).cells[0].x, table_right, "the row's exception");
    assert_px(uneven_row(r#"<w:jc w:val="right"/>"#, r#"<w:trPr><w:jc w:val="left"/></w:trPr>"#).cells[0].x, TEXT_LEFT_PX, "the row over the table");
    assert_px(uneven_row("", r#"<w:tblPrEx><w:tblInd w:w="720" w:type="dxa"/></w:tblPrEx>"#).cells[0].x, TEXT_LEFT_PX + 48.0, "an exception's indent");
}

/// §17.4.60: a row's table-level exceptions override the table's borders
/// and default cell margins for that row, edge by edge.
#[test]
fn a_row_exception_overrides_borders_and_margins() {
    let ex = r#"<w:tblPrEx><w:tblBorders><w:left w:val="single" w:sz="12" w:color="00B050"/></w:tblBorders><w:tblCellMar><w:left w:w="600" w:type="dxa"/></w:tblCellMar></w:tblPrEx>"#;
    let row = uneven_row(GRID, ex);
    let a = &row.cells[0];
    assert_eq!(a.border_left.as_ref().map(|e| e.color.as_str()), Some("#00B050"), "the exception's left border");
    assert!(a.border_top.is_some(), "the table's other borders stay");
    assert_px(a.lines[0].content_left - a.x, 600.0 * PX_PER_TWIP, "the exception's left padding");
}

// ── Picture outline (`pic:spPr/a:ln`, §20.1.2.2.24) ─────────────────────────

const RED_LINE: &str = r#"<a:ln w="19050"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln>"#;

/// A 100×50 px picture of `rId40` with `ln` in its `pic:spPr`: inline, or
/// anchored at the column and paragraph origin with square wrap.
fn picture_drawing(anchored: bool, ln: &str) -> String {
    let ns = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#;
    let graphic = format!(r#"<wp:extent cx="952500" cy="476250"/>{}<wp:docPr id="5" name="Picture 5"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="5" name="Picture 5"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId40"/></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="952500" cy="476250"/></a:xfrm><a:prstGeom prst="rect"/>{ln}</pic:spPr></pic:pic></a:graphicData></a:graphic>"#,
        if anchored { r#"<wp:wrapSquare wrapText="bothSides"/>"# } else { "" });
    if anchored {
        format!(r#"<w:r><w:drawing><wp:anchor {ns} distT="0" distB="0" distL="114300" distR="114300" behindDoc="0" simplePos="0" relativeHeight="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>{graphic}</wp:anchor></w:drawing></w:r>"#)
    } else {
        format!(r#"<w:r><w:drawing><wp:inline {ns} distT="0" distB="0" distL="0" distR="0">{graphic}</wp:inline></w:drawing></w:r>"#)
    }
}

/// A document of `body` that carries the picture part `rId40`.
fn picture_docx(body: &str) -> Vec<u8> {
    let docx = unzip_replace(numbering_docx("", "", body), "word/_rels/document.xml.rels", "</Relationships>",
        r#"<Relationship Id="rId40" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/></Relationships>"#);
    unzip_add(docx, "word/media/pic.png", "P")
}

/// A paragraph holding the picture, with text after it.
fn picture_body(anchored: bool, ln: &str) -> String {
    format!("<w:p>{}<w:r><w:t>Text beside the picture</w:t></w:r></w:p>", picture_drawing(anchored, ln))
}

/// A one-cell table whose paragraph holds the picture.
fn picture_in_cell_body(ln: &str) -> String {
    format!(r#"<w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="6000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="6000" w:type="dxa"/></w:tcPr>{}</w:tc></w:tr></w:tbl><w:p/>"#,
        picture_body(true, ln))
}

/// What page 0 draws for the picture: its one image draw, whole or cropped,
/// and each rectangle stroked after it with the stroke colour (in lower
/// case) and width in force.
fn picture_draw(body: &str) -> (crate::engine::displaylist::DrawCmd, Vec<(String, f64, (f64, f64, f64, f64))>) {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let v = layout(picture_docx(body));
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint page 0");
    let (mut image, mut frames) = (None, Vec::new());
    let (mut color, mut width) = (String::new(), 1.0);
    for c in rec.take() {
        match c {
            DrawCmd::DrawImage { ref key, .. } | DrawCmd::DrawImageCrop { ref key, .. } if key == "rId40" => {
                assert!(image.is_none(), "the picture is drawn once");
                image = Some(c);
            }
            DrawCmd::SetStrokeStyle(s) => color = s.to_ascii_lowercase(),
            DrawCmd::SetLineWidth(w) => width = w,
            DrawCmd::StrokeRect { x, y, w, h } if image.is_some() => frames.push((color.clone(), width, (x, y, w, h))),
            _ => {}
        }
    }
    (image.expect("the picture is drawn"), frames)
}

/// [`picture_draw`] of a picture drawn whole: its image rect, and the frames.
fn picture_paint(body: &str) -> ((f64, f64, f64, f64), Vec<(String, f64, (f64, f64, f64, f64))>) {
    let (draw, frames) = picture_draw(body);
    let crate::engine::displaylist::DrawCmd::DrawImage { dx, dy, dw, dh, .. } = draw else {
        panic!("the picture is drawn whole: {draw:?}");
    };
    ((dx, dy, dw, dh), frames)
}

/// A picture's `a:ln` draws a frame over the picture, centred on its edge:
/// inline, floating, and floating in a table cell.
#[test]
fn a_picture_draws_its_outline() {
    for (what, body) in [
        ("inline", picture_body(false, RED_LINE)),
        ("anchored", picture_body(true, RED_LINE)),
        ("in a cell", picture_in_cell_body(RED_LINE)),
    ] {
        let (image, frames) = picture_paint(&body);
        assert_px(image.2, 100.0, what);
        assert_eq!(frames, [("#ff0000".to_owned(), 2.0, image)], "{what}: one red 1.5 pt frame on the picture's edge");
    }
    // `a:ln` without `w` is drawn one pixel wide.
    let (image, frames) = picture_paint(&picture_body(false, r#"<a:ln><a:solidFill><a:srgbClr val="0000FF"/></a:solidFill></a:ln>"#));
    assert_eq!(frames, [("#0000ff".to_owned(), 1.0, image)]);
}

/// A line with no fill, or no line at all, draws no frame.
#[test]
fn a_picture_without_a_line_draws_no_outline() {
    let none = r#"<a:ln w="19050"><a:noFill/></a:ln>"#;
    for anchored in [false, true] {
        for ln in [none, ""] {
            let (_, frames) = picture_paint(&picture_body(anchored, ln));
            assert_eq!(frames, [], "anchored {anchored}, ln {ln:?}");
        }
    }
    let (_, frames) = picture_paint(&picture_in_cell_body(none));
    assert_eq!(frames, [], "in a cell");
}

// ── Picture cropped to a shape (`pic:spPr/a:prstGeom`, §20.1.9.18) ──────────

/// [`picture_body`] with the picture's geometry replaced by `geom`, inline
/// and floating.
fn shaped_picture_bodies(geom: &str) -> [(bool, String); 2] {
    [false, true].map(|anchored| {
        let body = picture_body(anchored, "");
        let rect = r#"<a:prstGeom prst="rect"/>"#;
        assert!(body.contains(rect), "the picture has a rect geometry to replace");
        (anchored, body.replace(rect, geom))
    })
}

/// A picture's `a:prstGeom` reaches the paint, inline and floating (Word's
/// Crop to Shape): an `ellipse` clips the bitmap to the ellipse inscribed in
/// the picture's frame, and a `roundRect`'s `a:avLst` guide reaches the
/// corner it rounds (half the shortest side at `val 50000`, where the
/// preset's own default is a sixth).
#[test]
fn a_shaped_picture_clips_to_its_shape() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    // The last path opened before the bitmap draws, which draw_picture traces
    // and clips to, with the frame the bitmap landed in.
    let clip_path = |body: &str| {
        let v = layout(picture_docx(body));
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint page 0");
        let cmds = rec.take();
        let at = cmds.iter().position(|c| matches!(c, DrawCmd::DrawImage { key, .. } if key == "rId40")).expect("the picture draws");
        let DrawCmd::DrawImage { dx, dy, dw, dh, .. } = cmds[at] else { unreachable!() };
        let from = cmds[..at].iter().rposition(|c| matches!(c, DrawCmd::BeginPath)).expect("the clip opens a path");
        assert!(cmds[from..at].contains(&DrawCmd::Clip), "the bitmap draws inside the path's clip");
        ((dx, dy, dw, dh), cmds[from..at].to_vec())
    };

    for (anchored, body) in shaped_picture_bodies(r#"<a:prstGeom prst="ellipse"/>"#) {
        let ((x, y, w, h), path) = clip_path(&body);
        let Some(DrawCmd::Ellipse { x: ex, y: ey, rx, ry, .. }) = path.iter().find(|c| matches!(c, DrawCmd::Ellipse { .. })) else {
            panic!("anchored {anchored}: the clip traces an ellipse: {path:?}");
        };
        assert_eq!((*ex, *ey, *rx, *ry), (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0), "anchored {anchored}");
    }

    let round = r#"<a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 50000"/></a:avLst></a:prstGeom>"#;
    for (anchored, body) in shaped_picture_bodies(round) {
        let ((x, y, w, h), path) = clip_path(&body);
        let Some(DrawCmd::MoveTo { x: mx, y: my }) = path.iter().find(|c| matches!(c, DrawCmd::MoveTo { .. })) else {
            panic!("anchored {anchored}: the clip path opens with a move: {path:?}");
        };
        assert_eq!((*mx, *my), (x + w.min(h) / 2.0, y), "anchored {anchored}: the corner radius is the guide's, clamped to the frame");
    }
}

// ── Picture casting a shadow (`pic:spPr/a:effectLst`, §20.1.8.45) ───────────

/// A Word picture's `a:outerShdw` reaches the paint, inline and floating: the
/// bitmap casts it, so a logo with transparent pixels casts the shadow of
/// what you can see of it, and the picture's outline, drawn over the bitmap,
/// casts nothing. 10 pt at 135° is 9.428 px left and down; 4 pt of blur is
/// the canvas blur the engine makes of it.
#[test]
fn a_shadowed_picture_casts_it_from_its_bitmap() {
    use crate::engine::displaylist::{shadowed_draws, DrawCmd, RecordingPainter};
    use crate::engine::units::emu_to_px;
    let shadow = r#"<a:effectLst><a:outerShdw blurRad="50800" dist="127000" dir="8100000" rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="40000"/></a:srgbClr></a:outerShdw></a:effectLst>"#;
    let red_line = r#"<a:ln w="19050"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln>"#;
    let diagonal = emu_to_px(127_000) * std::f64::consts::FRAC_1_SQRT_2;
    let want = ("rgba(0,0,0,0.400)".to_string(), -diagonal, diagonal, crate::engine::effect::blur_px(50_800));
    for anchored in [false, true] {
        let v = layout(picture_docx(&picture_body(anchored, &format!("{red_line}{shadow}"))));
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint page 0");
        let cmds = rec.take();
        let cast = shadowed_draws(&cmds);
        assert_eq!(cast.len(), 1, "anchored {anchored}: one shadow on the page: {cast:?}");
        assert_eq!(cast[0].0, want, "anchored {anchored}");
        assert!(matches!(cast[0].1, DrawCmd::DrawImage { .. }), "anchored {anchored}: the bitmap casts it: {:?}", cast[0].1);
    }
}

/// An outline is drawn over the layout: the picture keeps its size and
/// place, and every line and float stays where it was.
#[test]
fn a_picture_outline_moves_nothing() {
    for (what, plain, lined) in [
        ("inline", picture_body(false, ""), picture_body(false, RED_LINE)),
        ("anchored", picture_body(true, ""), picture_body(true, RED_LINE)),
        ("in a cell", picture_in_cell_body(""), picture_in_cell_body(RED_LINE)),
    ] {
        assert_eq!(geometry_dump(&layout(picture_docx(&lined))), geometry_dump(&layout(picture_docx(&plain))), "{what}");
        assert_eq!(picture_paint(&lined).0, picture_paint(&plain).0, "{what}: the image rect");
    }
}

// ── Picture crop (`pic:blipFill`: `a:srcRect` §20.1.8.55, `a:fillRect` §20.1.8.30) ──

/// Half the bitmap's width cut away, a quarter from each side, as Word writes it.
const SIDE_CROP: &str = r#"<a:srcRect l="25000" r="25000"/><a:stretch><a:fillRect/></a:stretch>"#;

/// `body` with `blip_fill` after the picture's `a:blip`, in its `pic:blipFill`.
fn with_blip_fill(body: String, blip_fill: &str) -> String {
    body.replace(r#"<a:blip r:embed="rId40"/>"#, &format!(r#"<a:blip r:embed="rId40"/>{blip_fill}"#))
}

/// The same picture inline, floating, and floating in a table cell, each with
/// `ln` in its shape properties.
fn picture_bodies(ln: &str) -> [(&'static str, String); 3] {
    [("inline", picture_body(false, ln)), ("anchored", picture_body(true, ln)), ("in a cell", picture_in_cell_body(ln))]
}

/// A crop of a quarter from the left and the right draws the middle half of
/// the bitmap's width over the whole frame.
#[test]
fn a_cropped_picture_draws_the_part_its_source_rectangle_keeps() {
    use crate::engine::displaylist::DrawCmd;
    for (what, body) in picture_bodies("") {
        let ((dx, dy, dw, dh), _) = picture_paint(&body);
        let (draw, _) = picture_draw(&with_blip_fill(body, SIDE_CROP));
        assert_eq!(
            draw,
            DrawCmd::DrawImageCrop { key: "rId40".into(), sx: 0.25, sy: 0.0, sw: 0.5, sh: 1.0, dx, dy, dw, dh },
            "{what}",
        );
    }
}

/// A picture with no crop, or one whose rectangles are all zero as Word
/// writes for every uncropped picture, draws the whole bitmap as before.
#[test]
fn an_uncropped_picture_draws_the_whole_bitmap() {
    for blip_fill in [
        "",
        r#"<a:stretch><a:fillRect/></a:stretch>"#,
        r#"<a:srcRect/><a:stretch><a:fillRect/></a:stretch>"#,
        r#"<a:srcRect l="0" t="0" r="0" b="0"/><a:stretch><a:fillRect l="0"/></a:stretch>"#,
    ] {
        for (what, body) in picture_bodies("") {
            let (draw, _) = picture_draw(&with_blip_fill(body, blip_fill));
            assert!(matches!(draw, crate::engine::displaylist::DrawCmd::DrawImage { .. }), "{what}, {blip_fill:?}: {draw:?}");
        }
    }
}

/// A crop changes what fills the frame, not the frame: every line and float
/// stays where it was, and the outline is drawn on the frame's edge, also
/// when the bitmap draws smaller than the frame (the negative source edges
/// Word's "Fit" writes).
#[test]
fn a_crop_moves_nothing_and_keeps_the_outline_on_the_frame() {
    let fit = r#"<a:srcRect t="-25000" b="-25000"/><a:stretch><a:fillRect/></a:stretch>"#;
    for crop in [SIDE_CROP, fit] {
        for (what, plain) in picture_bodies(RED_LINE) {
            let cropped = with_blip_fill(plain.clone(), crop);
            assert_eq!(geometry_dump(&layout(picture_docx(&cropped))), geometry_dump(&layout(picture_docx(&plain))), "{what}");
            let (frame, _) = picture_paint(&plain);
            let (_, frames) = picture_draw(&cropped);
            assert_eq!(frames, [("#ff0000".to_owned(), 2.0, frame)], "{what}, {crop}");
        }
    }
}

// ── Picture transparency (`a:blip/a:alphaModFix`, §20.1.8.6) ───────────────

/// Word's Picture Transparency at 60 %: the bitmap at 40 % opacity.
const ALPHA_40: &str = r#"<a:alphaModFix amt="40000"/>"#;

/// `body` with `effects` inside the picture's `a:blip`.
fn with_blip_effects(body: String, effects: &str) -> String {
    let blip = r#"<a:blip r:embed="rId40"/>"#;
    assert!(body.contains(blip), "the picture's blip is empty");
    body.replace(blip, &format!(r#"<a:blip r:embed="rId40">{effects}</a:blip>"#))
}

/// Everything page 0 of `body` records.
fn page_cmds(body: &str) -> Vec<crate::engine::displaylist::DrawCmd> {
    let v = layout(picture_docx(body));
    let rec = crate::engine::displaylist::RecordingPainter::new();
    v.paint_wml_page(0, &rec, None).expect("paint page 0");
    rec.take()
}

/// The global alpha page 0 draws its picture at, and the alpha of the next
/// thing it draws.
fn picture_alpha(body: &str) -> (f64, Option<f64>) {
    use crate::engine::displaylist::{alpha_at_each_draw, DrawCmd};
    let cmds = page_cmds(body);
    let draws = alpha_at_each_draw(&cmds);
    let at = draws
        .iter()
        .position(|(c, _)| matches!(c, DrawCmd::DrawImage { key, .. } | DrawCmd::DrawImageCrop { key, .. } if key == "rId40"))
        .expect("the picture is drawn");
    (draws[at].1, draws.get(at + 1).map(|(_, alpha)| *alpha))
}

/// `a:alphaModFix amt="40000"` draws the picture at 40 % opacity, and only
/// the picture: its outline, drawn next, is opaque. Cropped or whole, inline,
/// floating, and floating in a table cell.
#[test]
fn a_translucent_picture_draws_at_its_opacity() {
    for (what, body) in picture_bodies(RED_LINE) {
        for crop in ["", SIDE_CROP] {
            let body = with_blip_effects(with_blip_fill(body.clone(), crop), ALPHA_40);
            assert_eq!(picture_alpha(&body), (0.4, Some(1.0)), "{what}, crop {crop:?}");
        }
    }
}

/// Transparency moves nothing, and a picture at full opacity (no
/// `a:alphaModFix`, one at 100 %, or one without `amt`, which defaults to
/// 100 %) draws exactly what a picture without one draws.
#[test]
fn transparency_moves_nothing_and_an_opaque_picture_draws_as_before() {
    for (what, plain) in picture_bodies(RED_LINE) {
        let translucent = with_blip_effects(plain.clone(), ALPHA_40);
        assert_eq!(geometry_dump(&layout(picture_docx(&translucent))), geometry_dump(&layout(picture_docx(&plain))), "{what}");
        for opaque in [r#"<a:alphaModFix amt="100000"/>"#, "<a:alphaModFix/>"] {
            assert_eq!(page_cmds(&with_blip_effects(plain.clone(), opaque)), page_cmds(&plain), "{what}, {opaque}");
        }
    }
}

// ── Turned pictures (`pic:spPr/a:xfrm`: `rot`, `flipH`, `flipV`, §20.1.7.6) ─

/// A quarter turn clockwise, and an eighth.
const QUARTER_TURN: &str = r#"rot="5400000""#;
const EIGHTH_TURN: &str = r#"rot="2700000""#;

/// `body` with `attrs` on its picture's `a:xfrm`.
fn with_xfrm(body: &str, attrs: &str) -> String {
    assert_eq!(body.matches("<a:xfrm>").count(), 1, "one picture transform");
    body.replace("<a:xfrm>", &format!("<a:xfrm {attrs}>"))
}

/// Where the corners of `frame` (top-left, top-right, bottom-right,
/// bottom-left) land a quarter turn clockwise about its centre.
fn quarter_turned((x, y, w, h): (f64, f64, f64, f64)) -> [(f64, f64); 4] {
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    [(cx + h / 2.0, cy - w / 2.0), (cx + h / 2.0, cy + w / 2.0), (cx - h / 2.0, cy + w / 2.0), (cx - h / 2.0, cy - w / 2.0)]
}

fn assert_corners(got: &[(f64, f64); 4], want: &[(f64, f64); 4], what: &str) {
    let near = got.iter().zip(want).all(|(g, w)| (g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6);
    assert!(near, "{what}: corners land at {got:?}, want {want:?}");
}

/// The rect a draw records, before any transform.
fn recorded_rect(cmd: &crate::engine::displaylist::DrawCmd) -> (f64, f64, f64, f64) {
    use crate::engine::displaylist::DrawCmd;
    match *cmd {
        DrawCmd::DrawImage { dx, dy, dw, dh, .. } | DrawCmd::DrawImageCrop { dx, dy, dw, dh, .. } => (dx, dy, dw, dh),
        DrawCmd::FillRect { x, y, w, h } | DrawCmd::StrokeRect { x, y, w, h } => (x, y, w, h),
        _ => panic!("not a rect: {cmd:?}"),
    }
}

/// Each rect in `cmds` that `keep` keeps, as recorded and with where its
/// corners land on the page.
fn rects_where(
    cmds: &[crate::engine::displaylist::DrawCmd],
    keep: impl Fn(&crate::engine::displaylist::DrawCmd) -> bool,
) -> Vec<((f64, f64, f64, f64), [(f64, f64); 4])> {
    crate::engine::displaylist::corners_of_each_rect(cmds)
        .into_iter()
        .filter(|(c, _)| keep(c))
        .map(|(c, corners)| (recorded_rect(c), corners))
        .collect()
}

/// Page 0 of `body`'s draw of picture `rId40`, and the outline stroked
/// right after it, each as recorded and with where its corners land.
fn picture_rects(body: &str) -> Vec<((f64, f64, f64, f64), [(f64, f64); 4])> {
    use crate::engine::displaylist::{corners_of_each_rect, DrawCmd};
    let cmds = page_cmds(body);
    let rects = corners_of_each_rect(&cmds);
    let at = rects
        .iter()
        .position(|(c, _)| matches!(c, DrawCmd::DrawImage { key, .. } if key == "rId40"))
        .expect("the picture is drawn");
    let outline = rects.get(at + 1).filter(|(c, _)| matches!(c, DrawCmd::StrokeRect { .. }));
    std::iter::once(&rects[at]).chain(outline).map(|(c, corners)| (recorded_rect(c), *corners)).collect()
}

/// `rot="5400000"` turns the picture a quarter clockwise about its frame's
/// centre, the bitmap and its outline alike: inline, floating, and floating
/// in a table cell. A floating picture's frame stays where it was; an inline
/// one's is centred in the 50 px wide box it now takes in its line.
#[test]
fn a_quarter_turned_picture_draws_turned_about_its_centre() {
    for (what, plain) in picture_bodies(RED_LINE) {
        let upright = picture_rects(&plain)[0].0;
        let turned = picture_rects(&with_xfrm(&plain, QUARTER_TURN));
        assert_eq!(turned.len(), 2, "{what}: the bitmap and its outline");
        let frame = turned[0].0;
        assert_eq!((frame.2, frame.3), (upright.2, upright.3), "{what}: the frame's size");
        for (rect, corners) in &turned {
            assert_eq!(*rect, frame, "{what}: the outline is on the frame");
            assert_corners(corners, &quarter_turned(frame), what);
        }
        if what == "inline" {
            assert_px(frame.0 + frame.2 / 2.0, upright.0 + 25.0, "inline: the frame's centre");
        } else {
            assert_eq!(frame, upright, "{what}: the frame stays");
        }
    }
}

/// `flipH="1"` mirrors the picture left to right in its frame, its left edge
/// drawn on the frame's right, and `flipV="1"` top to bottom; nothing moves.
#[test]
fn a_flipped_picture_draws_mirrored_in_its_frame() {
    for (what, plain) in picture_bodies(RED_LINE) {
        let frame = picture_rects(&plain)[0].0;
        let (x, y, w, h) = frame;
        for (flip, want) in [
            (r#"flipH="1""#, [(x + w, y), (x, y), (x, y + h), (x + w, y + h)]),
            (r#"flipV="true""#, [(x, y + h), (x + w, y + h), (x + w, y), (x, y)]),
        ] {
            let body = with_xfrm(&plain, flip);
            assert_eq!(geometry_dump(&layout(picture_docx(&body))), geometry_dump(&layout(picture_docx(&plain))), "{what}, {flip}");
            let drawn = picture_rects(&body);
            assert_eq!(drawn.len(), 2, "{what}, {flip}: the bitmap and its outline");
            for (rect, corners) in drawn {
                assert_eq!(rect, frame, "{what}, {flip}");
                assert_corners(&corners, &want, &format!("{what}, {flip}"));
            }
        }
    }
}

/// A picture that does not turn (`rot="0"`, a whole turn, flips set off)
/// records exactly what one without a rotation records, and lays out alike;
/// and an upright picture moves the canvas nowhere, as before pictures could
/// turn.
#[test]
fn an_upright_picture_records_what_it_did_before() {
    for ln in ["", RED_LINE] {
        for (what, plain) in picture_bodies(ln) {
            assert!(!crate::engine::displaylist::moves_the_canvas(&page_cmds(&plain)), "{what}, ln {ln:?}");
            for attrs in [r#"rot="0""#, r#"rot="21600000""#, r#"flipH="0" flipV="false""#] {
                let body = with_xfrm(&plain, attrs);
                assert_eq!(page_cmds(&body), page_cmds(&plain), "{what}, ln {ln:?}, {attrs}");
                assert_eq!(geometry_dump(&layout(picture_docx(&body))), geometry_dump(&layout(picture_docx(&plain))), "{what}, {attrs}");
            }
        }
    }
}

/// A paragraph holding a `w`×`h` px picture turned by `xfrm`: inline, or
/// floating with square wrap at `(x, y)` px from the column and the
/// paragraph, then text enough to wrap well past it.
fn sized_picture_body(anchored: bool, (w, h): (i64, i64), (x, y): (i64, i64), xfrm: &str) -> String {
    let at = r#"<wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>"#;
    let text = "Text beside the picture ".repeat(60);
    let body = picture_body(anchored, "")
        .replace(r#"cx="952500" cy="476250""#, &format!(r#"cx="{}" cy="{}""#, w * 9525, h * 9525))
        .replace(at, &format!(r#"<wp:positionH relativeFrom="column"><wp:posOffset>{}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>{}</wp:posOffset></wp:positionV>"#, x * 9525, y * 9525))
        .replace("Text beside the picture", text.trim_end());
    if xfrm.is_empty() { body } else { with_xfrm(&body, xfrm) }
}

/// `paragraph` alone in a one-cell table, then an empty paragraph.
fn in_one_cell(paragraph: &str) -> String {
    format!(r#"<w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="6000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="6000" w:type="dxa"/></w:tcPr>{paragraph}</w:tc></w:tr></w:tbl><w:p/>"#)
}

/// The line and row geometry of `body`'s pages, without the floating
/// pictures' frames.
fn text_geometry(body: &str) -> String {
    geometry_dump(&layout(picture_docx(body))).lines().filter(|l| !l.starts_with("A ")).collect::<Vec<_>>().join("\n")
}

/// A turned picture keeps text out of the upright box its turned frame
/// covers, and takes that box in its line: a 200×50 px picture turned a
/// quarter wraps and holds text exactly as an upright 50×200 px one standing
/// where it lands. Inline, floating (its frame at (0, 100), so the box it
/// covers stands at (75, 25)), and floating in a table cell.
#[test]
fn a_turned_picture_wraps_text_around_the_box_it_covers() {
    let cases = [
        ("inline", false, (0, 0), (0, 0)),
        ("anchored", true, (0, 100), (75, 25)),
    ];
    for (what, anchored, at, standing_at) in cases {
        let turned = sized_picture_body(anchored, (200, 50), at, QUARTER_TURN);
        let standing = sized_picture_body(anchored, (50, 200), standing_at, "");
        let lying = sized_picture_body(anchored, (200, 50), at, "");
        assert_ne!(text_geometry(&lying), text_geometry(&standing), "{what}: the turn matters");
        assert_eq!(text_geometry(&turned), text_geometry(&standing), "{what}");
        if anchored {
            let (turned, standing) = (in_one_cell(&turned), in_one_cell(&standing));
            assert_eq!(text_geometry(&turned), text_geometry(&standing), "in a cell");
        }
    }
    // The inline picture's line is as tall as the turned picture.
    let lines = body_lines(&layout(picture_docx(&sized_picture_body(false, (200, 50), (0, 0), QUARTER_TURN))));
    assert!(lines[0].line_height >= 200.0, "the picture's line is {} tall", lines[0].line_height);
}

/// A click on a turned picture hits it, and the hit's box is the upright box
/// it covers; a click in a corner of that box the picture leaves bare, or in
/// a corner of its unturned frame, misses. Inline and floating.
#[test]
fn a_turned_picture_is_hit_only_where_it_draws() {
    use crate::wml::select::hit_test_object_impl;
    for (what, plain) in [("inline", picture_body(false, "")), ("anchored", picture_body(true, ""))] {
        let body = with_xfrm(&plain, EIGHTH_TURN);
        let (x, y, w, h) = picture_rects(&body)[0].0;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        // Half the side of the square a 100×50 frame turned 45° stands in.
        let half = (w + h) / 2f64.sqrt() / 2.0;
        let v = layout(picture_docx(&body));
        let pages = v.pages.borrow();
        let hit = |px: f64, py: f64| hit_test_object_impl(&pages[0], px, py, &|r: &str| r == "rId40", &|_: &str| false);
        let got = hit(cx, cy).unwrap_or_else(|| panic!("{what}: the centre hits"));
        for (g, want) in [(got.rect.x, cx - half), (got.rect.y, cy - half), (got.rect.w, 2.0 * half), (got.rect.h, 2.0 * half)] {
            assert_px(g, want, &format!("{what}: the hit box"));
        }
        assert!(hit(cx, y - 5.0).is_some(), "{what}: above the unturned frame, on the turned picture");
        assert!(hit(x + 1.0, y + 1.0).is_none(), "{what}: the unturned frame's corner");
        assert!(hit(cx - half + 1.0, cy - half + 1.0).is_none(), "{what}: the box's corner");
    }
}

/// A selected turned picture is tinted and outlined along the picture, under
/// its turn: inline (the text selection's tint) and floating (the anchored
/// tint), with the selected-object outline of each. The selection rects the
/// viewer reports keep the upright box the picture covers.
#[test]
fn a_selected_turned_picture_is_tinted_and_outlined_turned() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    use crate::wml::select::{selection_rects_impl, TextPos};
    for (what, plain) in [("inline", picture_body(false, "")), ("anchored", picture_body(true, ""))] {
        let v = layout(picture_docx(&with_xfrm(&plain, QUARTER_TURN)));
        let (start, end) = (TextPos::new(0, 0), TextPos::new(0, 4));
        v.selection.set(Some((start, end)));
        *v.selected_object.borrow_mut() = Some("rId40".into());
        let rec = RecordingPainter::new();
        v.paint_wml_page(0, &rec, None).expect("paint page 0");
        let cmds = rec.take();
        let frame = rects_where(&cmds, |c| matches!(c, DrawCmd::DrawImage { key, .. } if key == "rId40"))[0].0;
        let tint = rects_where(&cmds, |c| matches!(c, DrawCmd::FillRect { .. }) && recorded_rect(c) == frame);
        let outline = rects_where(&cmds, |c| matches!(c, DrawCmd::StrokeRect { .. }) && recorded_rect(c) == frame);
        assert_eq!((tint.len(), outline.len()), (1, 1), "{what}: one tint and one outline on the frame");
        for (_, corners) in tint.iter().chain(&outline) {
            assert_corners(corners, &quarter_turned(frame), what);
        }
        if what == "inline" {
            let (cx, cy) = (frame.0 + 50.0, frame.1 + 25.0);
            let rects = selection_rects_impl(&v.pages.borrow()[0], start, end);
            let upright = rects.iter().any(|r| (r.x - (cx - 25.0)).abs() < 1e-6 && (r.y - (cy - 50.0)).abs() < 1e-6 && (r.w - 50.0).abs() < 1e-6 && (r.h - 100.0).abs() < 1e-6);
            assert!(upright, "inline: the reported rect is the upright box: {rects:?}");
        }
    }
}

/// A windowed paint draws a turned picture whose turned box reaches into the
/// window although its unturned frame does not: a 100×50 floating picture
/// turned a quarter stands 25 px above and below its frame.
#[test]
fn a_window_over_a_turned_picture_draws_it() {
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    let body = with_xfrm(&picture_body(true, ""), QUARTER_TURN);
    let (x, y, w, h) = picture_rects(&body)[0].0;
    let v = layout(picture_docx(&body));
    let window = crate::cull::Rect { x0: x + w / 2.0 - 5.0, y0: y + h + 5.0, x1: x + w / 2.0 + 5.0, y1: y + h + 15.0 };
    let rec = RecordingPainter::new();
    v.paint_wml_page(0, &rec, Some(&window)).expect("paint the window");
    assert!(rec.take().iter().any(|c| matches!(c, DrawCmd::DrawImage { key, .. } if key == "rId40")), "the picture is drawn");
}

/// A copy carries no turn: a turned picture, inline or floating, is copied
/// at its frame's size, 100×50, not the 50×100 box it covers.
#[test]
fn a_copied_turned_picture_keeps_its_frame_size() {
    use crate::engine::fragment::Block;
    use crate::wml::select::{extract_range_impl, TextPos};
    for (what, plain) in [("inline", picture_body(false, "")), ("anchored", picture_body(true, ""))] {
        let v = layout(picture_docx(&with_xfrm(&plain, QUARTER_TURN)));
        let frag = extract_range_impl(&v.para_meta.borrow(), &v.table_meta.borrow(), TextPos::new(0, 0), TextPos::new(0, 4));
        let images: Vec<_> = frag
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Para(p) => Some(p),
                _ => None,
            })
            .flat_map(|p| p.runs.iter().filter_map(|r| r.image.as_ref()))
            .map(|i| (i.w_px, i.h_px))
            .collect();
        assert_eq!(images.len(), 1, "{what}: the picture is copied");
        assert_px(images[0].0, 100.0, what);
        assert_px(images[0].1, 50.0, what);
    }
}

/// A turned floating picture whose box runs off the page bottom moves to the
/// top of the next page as the box it covers: a 200×50 px picture turned a
/// quarter lands and wraps exactly as an upright 50×200 px one standing where
/// it lands, its box's top at the top of the page.
#[test]
fn a_turned_picture_deferred_to_the_next_page_lands_by_its_box() {
    let filler = "<w:p><w:r><w:t>Filler line</w:t></w:r></w:p>".repeat(44);
    let turned = format!("{filler}{}", sized_picture_body(true, (200, 50), (0, 0), QUARTER_TURN));
    let standing = format!("{filler}{}", sized_picture_body(true, (50, 200), (75, -75), ""));
    assert_eq!(text_geometry(&turned), text_geometry(&standing));
    let frame_on = |body: &str| {
        let v = layout(picture_docx(body));
        let pages = v.pages.borrow();
        let (page, ai) = pages
            .iter()
            .enumerate()
            .find_map(|(i, p)| p.anchored_images.first().map(|ai| (i, ai.transform().bounds(ai.frame()))))
            .expect("the picture is placed");
        (page, ai, v.page_size.margin_top_px)
    };
    let ((page, (x, y, w, h), top), (standing_page, standing_box, _)) = (frame_on(&turned), frame_on(&standing));
    assert_eq!((page, standing_page), (1, 1), "deferred to the second page");
    for (got, want) in [(x, standing_box.0), (y, standing_box.1), (w, 50.0), (h, 200.0), (y, top)] {
        assert_px(got, want, "the box the turned picture covers");
    }
}

// ── Turned text boxes (`wps:spPr/a:xfrm`: `rot`, `flipH`, `flipV`, §20.1.7.6) ─

/// A paragraph holding a `w`×`h` px text box filled green and outlined blue,
/// saying `Boxed.`, with `xfrm` on its `a:xfrm` and `body` on its
/// `wps:bodyPr`: inline, or floating with square wrap at `(x, y)` px from the
/// column and the paragraph; then text enough to wrap well past it.
fn text_box_body(anchored: bool, (w, h): (i64, i64), (x, y): (i64, i64), xfrm: &str, body: &str) -> String {
    let ns = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;
    let (cx, cy) = (w * 9525, h * 9525);
    let graphic = format!(r#"<wp:extent cx="{cx}" cy="{cy}"/>{}<wp:docPr id="7" name="Text Box 7"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm {xfrm}><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill><a:ln w="9525"><a:solidFill><a:srgbClr val="0000FF"/></a:solidFill></a:ln></wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:t>Boxed.</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr {body}/></wps:wsp></a:graphicData></a:graphic>"#,
        if anchored { r#"<wp:wrapSquare wrapText="bothSides"/>"# } else { "" });
    let drawing = if anchored {
        format!(r#"<w:r><w:drawing><wp:anchor {ns} distT="0" distB="0" distL="114300" distR="114300" behindDoc="0" simplePos="0" relativeHeight="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>{}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>{}</wp:posOffset></wp:positionV>{graphic}</wp:anchor></w:drawing></w:r>"#, x * 9525, y * 9525)
    } else {
        format!(r#"<w:r><w:drawing><wp:inline {ns} distT="0" distB="0" distL="0" distR="0">{graphic}</wp:inline></w:drawing></w:r>"#)
    };
    let text = "Text beside the box ".repeat(60);
    format!(r#"<w:p>{drawing}<w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, text.trim_end())
}

/// What page 0 of `body` draws for its 200×50 text box: the corners of its
/// fill and of its outline, each as recorded and where they land, and each
/// piece of its text with the canvas transform it draws under and where its
/// anchor lands.
struct TextBoxDrawn {
    fill: ((f64, f64, f64, f64), [(f64, f64); 4]),
    outline: ((f64, f64, f64, f64), [(f64, f64); 4]),
    text: Vec<(String, crate::engine::displaylist::Matrix, (f64, f64))>,
}

fn text_box_drawn(body: &str) -> TextBoxDrawn {
    use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd};
    let cmds = page_cmds(body);
    let of_box = |stroke: bool| {
        let rects: Vec<_> = box_marks(&cmds).into_iter().filter(|(s, r, _)| *s == stroke && (r.2, r.3) == (200.0, 50.0)).map(|(_, r, c)| (r, c)).collect();
        assert_eq!(rects.len(), 1, "one on the box: {rects:?}");
        rects[0]
    };
    let (fill, outline) = (of_box(false), of_box(true));
    let text = transform_at_each_cmd(&cmds)
        .into_iter()
        .filter_map(|(c, m)| match c {
            // Word pages block ligatures with a zero-width non-joiner between letters.
            DrawCmd::FillText { text, x, y } if text.replace('\u{200c}', "").contains("Boxed") => Some((text.clone(), m, landed(&m, (*x, *y)))),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(!text.is_empty(), "the box's text is drawn");
    TextBoxDrawn { fill, outline, text }
}

/// Each fill and stroke `cmds` make of a rectangle, or of a path, which a
/// shape draws at the origin of a translate to its frame's corner
/// (`ShapePaint`): whether it strokes, the rectangle (the path's bounds) as
/// it lies on the page before any turn, and where its corners land.
fn box_marks(cmds: &[crate::engine::displaylist::DrawCmd]) -> Vec<(bool, (f64, f64, f64, f64), [(f64, f64); 4])> {
    use crate::engine::displaylist::{landed, transform_at_each_cmd, DrawCmd as C};
    let (mut at, mut bounds, mut out) = ((0.0, 0.0), None::<(f64, f64, f64, f64)>, Vec::new());
    for (c, m) in transform_at_each_cmd(cmds) {
        let mut mark = |stroke: bool, (x, y, w, h): (f64, f64, f64, f64), origin: (f64, f64)| {
            let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|pt| landed(&m, pt));
            out.push((stroke, (origin.0 + x, origin.1 + y, w, h), corners));
        };
        match *c {
            C::Translate { x, y } => at = (x, y),
            C::BeginPath => bounds = None,
            C::MoveTo { x, y } | C::LineTo { x, y } => {
                let (x0, y0, x1, y1) = bounds.unwrap_or((x, y, x, y));
                bounds = Some((x0.min(x), y0.min(y), x1.max(x), y1.max(y)));
            }
            C::Fill | C::Stroke => {
                if let Some((x0, y0, x1, y1)) = bounds {
                    mark(matches!(c, C::Stroke), (x0, y0, x1 - x0, y1 - y0), at);
                }
            }
            C::FillRect { x, y, w, h } => mark(false, (x, y, w, h), (0.0, 0.0)),
            C::StrokeRect { x, y, w, h } => mark(true, (x, y, w, h), (0.0, 0.0)),
            _ => {}
        }
    }
    out
}

/// `(x, y)` turned a quarter clockwise about the centre of `frame`.
fn quarter_about((fx, fy, fw, fh): (f64, f64, f64, f64), (x, y): (f64, f64)) -> (f64, f64) {
    let (cx, cy) = (fx + fw / 2.0, fy + fh / 2.0);
    (cx - (y - cy), cy + (x - cx))
}

/// A text box turned a quarter (`rot="5400000"`) draws its fill, its
/// outline and its text turned about its frame's centre, inline and
/// floating: each piece of text lands where its upright anchor turns to.
#[test]
fn a_quarter_turned_text_box_draws_its_frame_and_text_turned() {
    for anchored in [false, true] {
        let what = if anchored { "anchored" } else { "inline" };
        let upright = text_box_drawn(&text_box_body(anchored, (200, 50), (0, 0), "", ""));
        let turned = text_box_drawn(&text_box_body(anchored, (200, 50), (0, 0), QUARTER_TURN, ""));
        let frame = turned.fill.0;
        for (rect, corners) in [turned.fill, turned.outline] {
            assert_eq!(rect, frame, "{what}: the outline is on the frame");
            assert_corners(&corners, &quarter_turned(frame), what);
        }
        if anchored {
            assert_eq!(frame, upright.fill.0, "anchored: the frame stays");
        }
        let shift = (frame.0 - upright.fill.0 .0, frame.1 - upright.fill.0 .1);
        assert_eq!(turned.text.len(), upright.text.len(), "{what}: the same text");
        for ((text, m, at), (_, _, at_upright)) in turned.text.iter().zip(&upright.text) {
            let near = m[..4].iter().zip([0.0, 1.0, -1.0, 0.0]).all(|(g, w)| (g - w).abs() < 1e-9);
            assert!(near, "{what}: {text} draws under {m:?}");
            let want = quarter_about(frame, (at_upright.0 + shift.0, at_upright.1 + shift.1));
            assert!((at.0 - want.0).abs() < 1e-6 && (at.1 - want.1).abs() < 1e-6, "{what}: {text} lands at {at:?}, want {want:?}");
        }
    }
}

/// A flipped text box mirrors its frame but not its text: `flipH` draws the
/// text exactly as unflipped, `flipV` turns it half round. `bodyPr
/// upright="1"` keeps the text of a turned box upright and in place.
#[test]
fn a_flipped_or_upright_text_box_keeps_its_text_unmirrored() {
    let upright = text_box_drawn(&text_box_body(true, (200, 50), (0, 0), "", ""));
    let frame = upright.fill.0;
    assert_eq!(text_box_drawn(&text_box_body(true, (200, 50), (0, 0), r#"flipH="1""#, "")).text, upright.text, "flipH");
    assert_eq!(text_box_drawn(&text_box_body(true, (200, 50), (0, 0), QUARTER_TURN, r#"upright="1""#)).text, upright.text, "upright");
    let flipped = text_box_drawn(&text_box_body(true, (200, 50), (0, 0), r#"flipV="1""#, ""));
    for ((text, m, at), (_, _, at_upright)) in flipped.text.iter().zip(&upright.text) {
        let near = m[..4].iter().zip([-1.0, 0.0, 0.0, -1.0]).all(|(g, w)| (g - w).abs() < 1e-9);
        assert!(near, "flipV: {text} draws under {m:?}");
        let want = quarter_about(frame, quarter_about(frame, *at_upright));
        assert!((at.0 - want.0).abs() < 1e-6 && (at.1 - want.1).abs() < 1e-6, "flipV: {text} lands at {at:?}, want {want:?}");
    }
}

/// The body text geometry of `body`'s pages, without floating pictures' and
/// text boxes' own frames and lines.
fn body_text_geometry(body: &str) -> String {
    geometry_dump(&layout(picture_docx(body)))
        .lines()
        .filter(|l| !(l.starts_with("A ") || l.starts_with("B ") || l.starts_with("  BL")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A turned floating text box keeps text out of the upright box its turned
/// frame covers, exactly as a turned picture does: a 200×50 px box turned a
/// quarter wraps text as an upright 50×200 px one standing where it lands
/// (its frame at (0, 100), so the box it covers stands at (75, 25)), also in
/// a table cell. A turned inline box takes that box in its line.
#[test]
fn a_turned_text_box_wraps_text_around_the_box_it_covers() {
    let turned = text_box_body(true, (200, 50), (0, 100), QUARTER_TURN, "");
    let standing = text_box_body(true, (50, 200), (75, 25), "", "");
    let lying = text_box_body(true, (200, 50), (0, 100), "", "");
    assert_ne!(body_text_geometry(&lying), body_text_geometry(&standing), "the turn matters");
    assert_eq!(body_text_geometry(&turned), body_text_geometry(&standing), "floating");
    assert_eq!(body_text_geometry(&in_one_cell(&turned)), body_text_geometry(&in_one_cell(&standing)), "in a cell");
    // The inline box's line is as tall as the turned box.
    let lines = body_lines(&layout(picture_docx(&text_box_body(false, (200, 50), (0, 0), QUARTER_TURN, ""))));
    assert!(lines[0].line_height >= 200.0, "the box's line is {} tall", lines[0].line_height);
}

/// A text box that does not turn (`rot="0"`, a whole turn, flips set off, a
/// body turned nowhere or held upright) records exactly what one without
/// them records and lays out alike; an upright text box neither rotates nor
/// mirrors the canvas. Inline and floating.
#[test]
fn an_upright_text_box_records_what_it_did_before() {
    use crate::engine::displaylist::DrawCmd;
    for anchored in [false, true] {
        let plain = text_box_body(anchored, (200, 50), (0, 0), "", "");
        let cmds = page_cmds(&plain);
        assert!(!cmds.iter().any(|c| matches!(c, DrawCmd::Rotate { .. } | DrawCmd::Scale { .. })), "anchored {anchored}");
        for (xfrm, body) in [(r#"rot="0""#, ""), (r#"rot="21600000""#, ""), (r#"flipH="0" flipV="false""#, ""), ("", r#"upright="1""#), ("", r#"rot="0""#)] {
            let same = text_box_body(anchored, (200, 50), (0, 0), xfrm, body);
            assert_eq!(page_cmds(&same), cmds, "anchored {anchored}, xfrm {xfrm:?}, bodyPr {body:?}");
            assert_eq!(geometry_dump(&layout(picture_docx(&same))), geometry_dump(&layout(picture_docx(&plain))), "anchored {anchored}, {xfrm:?}");
        }
    }
}

// ─── Floating-object position bases (§20.4.3.4 ST_RelFromH, §20.4.3.5 ST_RelFromV) ───
//
// Every base measures from its own box, and the page's margins are ASYMMETRIC
// in these fixtures so each edge is a distinct number. `SECT_BASES` gives, in
// px at 96 dpi:
//
//   page            816 × 1056       (12240 × 15840 twips)
//   left margin       0 ..  48       (720 twips)
//   right margin    624 .. 816       (2880 twips)
//   top margin        0 ..  96       (1440 twips)
//   bottom margin   979.2 .. 1056    (1152 twips)
//   margin box (H)   48 .. 624   (extent 576)
//   margin box (V)   96 .. 979.2 (extent 883.2)
//
// The probe box is 0.5in square, so an object aligned to a span's far edge
// sits at `start + extent - 48`.

const SECT_BASES: &str = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="2880" w:bottom="1152" w:left="720" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="1"/></w:sectPr>"#;
/// `SECT_BASES` in two equal columns: content 576 px, gutter 48 px, so the
/// columns are 264 px wide at x = 48 and x = 360.
const SECT_BASES_2COL: &str = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="2880" w:bottom="1152" w:left="720" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:num="2" w:space="720"/></w:sectPr>"#;

const PROBE_EMU: i64 = 457_200; // the probe box: 0.5in square, so 48 px

/// An anchored, non-wrapping text box labelled with `label`, positioned by the
/// raw `positionH`/`positionV` children given (a `<wp:posOffset>` or a
/// `<wp:align>`). `wrapNone` so several probes can share a paragraph without
/// excluding each other's text or moving one another.
fn probe_box(label: &str, h_rel: &str, h_pos: &str, v_rel: &str, v_pos: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="{h_rel}">{h_pos}</wp:positionH>
  <wp:positionV relativeFrom="{v_rel}">{v_pos}</wp:positionV>
  <wp:extent cx="{PROBE_EMU}" cy="{PROBE_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapNone/>
  <wp:docPr id="1" name="{label}"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{PROBE_EMU}" cy="{PROBE_EMU}"/></a:xfrm>
      <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr>
      <wps:txbx><w:txbxContent><w:p><w:r><w:t xml:space="preserve">{label}</w:t></w:r></w:p></w:txbxContent></wps:txbx>
      <wps:bodyPr/></wps:wsp>
  </a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    )
}

fn offset_emu(emu: i64) -> String { format!("<wp:posOffset>{emu}</wp:posOffset>") }
fn align_to(edge: &str) -> String { format!("<wp:align>{edge}</wp:align>") }

/// The label a probe text box holds: its text, trimmed.
fn box_label(tb: &PositionedTextBox) -> String {
    let text: String =
        tb.lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).map(|i| i.text.as_str()).collect();
    text.trim().to_owned()
}

/// Every probe box on `page`, keyed by the label inside it, as `(x, y)` page px.
fn probe_positions(page: &PageLayout) -> std::collections::HashMap<String, (f64, f64)> {
    page.positioned_text_boxes.iter().map(|tb| (box_label(tb), (tb.x, tb.y))).collect()
}

/// `(label, x, y)` for the probes on each page of a one-paragraph-per-page doc.
fn probe_pages(docx: Vec<u8>) -> Vec<std::collections::HashMap<String, (f64, f64)>> {
    let viewer = layout(docx);
    let pages = viewer.pages.borrow();
    pages.iter().map(probe_positions).collect()
}

fn near(got: f64, want: f64, what: &str) {
    assert!(
        (got - want).abs() < 0.05,
        "{what}: got {got:.2}, want {want:.2}"
    );
}

/// The six horizontal bases of §20.4.3.4 each measure from their own box. Each
/// is probed twice — once at offset 0 (which pins the box's START) and once
/// aligned right (which pins its far edge, and so its EXTENT) — because
/// several of the boxes share a start: `page` and `leftMargin` both begin at
/// the page's left edge and differ only in how far they run.
#[test]
fn horizontal_bases_measure_from_their_own_box() {
    const BASES: [&str; 6] = ["page", "margin", "leftMargin", "rightMargin", "insideMargin", "outsideMargin"];
    let mut body = String::new();
    let mut probes = String::new();
    for b in BASES {
        probes.push_str(&probe_box(&format!("{b}-start"), b, &offset_emu(0), "paragraph", &offset_emu(0)));
        probes.push_str(&probe_box(&format!("{b}-far"), b, &align_to("right"), "paragraph", &offset_emu(0)));
    }
    body.push_str(&format!("<w:p>{probes}{}</w:p>", r("", &filler(0, 2))));
    body.push_str(SECT_BASES);
    let pages = probe_pages(wps_docx(&body));
    let at = &pages[0];
    assert_eq!(at.len(), 12, "every probe is drawn: {:?}", at.keys());

    // (start, far edge) — the pair identifies each base uniquely.
    for (base, start, far) in [
        ("page", 0.0, 768.0),         // the sheet: 0 .. 816
        ("margin", 48.0, 576.0),      // between the margins: 48 .. 624
        ("leftMargin", 0.0, 0.0),     // the left strip: 0 .. 48, too narrow for the box
        ("rightMargin", 624.0, 768.0),// the right strip: 624 .. 816
        // Page 1 displays an odd number, so inside is the left margin and
        // outside the right one (§20.4.3.4).
        ("insideMargin", 0.0, 0.0),
        ("outsideMargin", 624.0, 768.0),
    ] {
        near(at[&format!("{base}-start")].0, start, &format!("{base} offset 0 → x"));
        near(at[&format!("{base}-far")].0, far, &format!("{base} align right → x"));
    }
}

/// The six vertical bases of §20.4.3.5, probed the same way: offset 0 for the
/// start, `bottom` alignment for the far edge.
#[test]
fn vertical_bases_measure_from_their_own_box() {
    const BASES: [&str; 6] = ["page", "margin", "topMargin", "bottomMargin", "insideMargin", "outsideMargin"];
    let mut probes = String::new();
    for b in BASES {
        probes.push_str(&probe_box(&format!("{b}-start"), "column", &offset_emu(0), b, &offset_emu(0)));
        probes.push_str(&probe_box(&format!("{b}-far"), "column", &offset_emu(0), b, &align_to("bottom")));
    }
    let body = format!("<w:p>{probes}{}</w:p>{SECT_BASES}", r("", &filler(0, 2)));
    let pages = probe_pages(wps_docx(&body));
    let at = &pages[0];
    assert_eq!(at.len(), 12, "every probe is drawn: {:?}", at.keys());

    for (base, start, far) in [
        ("page", 0.0, 1008.0),           // the sheet: 0 .. 1056
        ("margin", 96.0, 931.2),         // between the margins: 96 .. 979.2
        ("topMargin", 0.0, 48.0),        // the top strip: 0 .. 96
        ("bottomMargin", 979.2, 1008.0), // the bottom strip: 979.2 .. 1056
        // Odd page: inside is the top strip, outside the bottom one.
        ("insideMargin", 0.0, 48.0),
        ("outsideMargin", 979.2, 1008.0),
    ] {
        near(at[&format!("{base}-start")].1, start, &format!("{base} offset 0 → y"));
        near(at[&format!("{base}-far")].1, far, &format!("{base} align bottom → y"));
    }
}

/// `insideMargin`/`outsideMargin` and the `inside`/`outside` alignments name
/// the binding edge of a spread, so they swap on an even-numbered page while
/// `leftMargin`, `rightMargin` and a plain offset stay put (§20.4.3.4).
#[test]
fn inside_and_outside_swap_on_an_even_page() {
    let probes = |page: &str| {
        let mut s = String::new();
        // The parity-sensitive bases, at offset 0.
        s.push_str(&probe_box(&format!("in-{page}"), "insideMargin", &offset_emu(0), "paragraph", &offset_emu(0)));
        s.push_str(&probe_box(&format!("out-{page}"), "outsideMargin", &offset_emu(0), "paragraph", &offset_emu(0)));
        // The same, vertically.
        s.push_str(&probe_box(&format!("vin-{page}"), "column", &offset_emu(0), "insideMargin", &offset_emu(0)));
        s.push_str(&probe_box(&format!("vout-{page}"), "column", &offset_emu(0), "outsideMargin", &offset_emu(0)));
        // The parity-blind controls.
        s.push_str(&probe_box(&format!("left-{page}"), "leftMargin", &offset_emu(0), "paragraph", &offset_emu(0)));
        s.push_str(&probe_box(&format!("align-in-{page}"), "margin", &align_to("inside"), "paragraph", &offset_emu(0)));
        s.push_str(&probe_box(&format!("align-out-{page}"), "margin", &align_to("outside"), "paragraph", &offset_emu(0)));
        s
    };
    let body = format!(
        "<w:p>{}{}</w:p><w:p><w:r><w:br w:type=\"page\"/></w:r></w:p><w:p>{}{}</w:p>{SECT_BASES}",
        probes("odd"), r("", &filler(0, 2)),
        probes("even"), r("", &filler(1, 2)),
    );
    let pages = probe_pages(wps_docx(&body));
    assert!(pages.len() >= 2, "the page break must make a second page, got {}", pages.len());
    let (odd, even) = (&pages[0], &pages[1]);

    // Page 1: inside = the left margin, outside = the right one.
    near(odd["in-odd"].0, 0.0, "insideMargin on page 1 → the left strip");
    near(odd["out-odd"].0, 624.0, "outsideMargin on page 1 → the right strip");
    near(odd["vin-odd"].1, 0.0, "V insideMargin on page 1 → the top strip");
    near(odd["vout-odd"].1, 979.2, "V outsideMargin on page 1 → the bottom strip");
    // Page 2: the pair has swapped.
    near(even["in-even"].0, 624.0, "insideMargin on page 2 → the right strip");
    near(even["out-even"].0, 0.0, "outsideMargin on page 2 → the left strip");
    near(even["vin-even"].1, 979.2, "V insideMargin on page 2 → the bottom strip");
    near(even["vout-even"].1, 0.0, "V outsideMargin on page 2 → the top strip");

    // A named edge does not mirror: leftMargin is the left margin on both.
    near(odd["left-odd"].0, 0.0, "leftMargin on page 1");
    near(even["left-even"].0, 0.0, "leftMargin on page 2");

    // The ALIGNMENT mirrors the same way, within the margin box 48 .. 624.
    near(odd["align-in-odd"].0, 48.0, "align inside on page 1 → the box's left edge");
    near(odd["align-out-odd"].0, 576.0, "align outside on page 1 → its right edge");
    near(even["align-in-even"].0, 576.0, "align inside on page 2 → its right edge");
    near(even["align-out-even"].0, 48.0, "align outside on page 2 → its left edge");
}

/// In a two-column section `margin` is the whole box between the page's
/// margins — not the column the anchor happens to sit in, which is what
/// `column` is for (§20.4.3.4). The two are indistinguishable in a
/// single-column section, where the column IS the margin box.
#[test]
fn the_margin_base_spans_both_columns() {
    let probes = format!(
        "{}{}{}",
        probe_box("margin-far", "margin", &align_to("right"), "paragraph", &offset_emu(0)),
        probe_box("column-far", "column", &align_to("right"), "paragraph", &offset_emu(0)),
        probe_box("margin-start", "margin", &offset_emu(0), "paragraph", &offset_emu(0)),
    );
    let body = format!("<w:p>{probes}{}</w:p>{SECT_BASES_2COL}", r("", &filler(0, 2)));
    let at = &probe_pages(wps_docx(&body))[0];
    // The anchor is in column 0 (x 48, width 264).
    near(at["column-far"].0, 264.0, "column align right → the first column's right edge");
    near(at["margin-far"].0, 576.0, "margin align right → the page's right margin");
    near(at["margin-start"].0, 48.0, "margin offset 0 → the page's left margin");
}

/// A header taller than the top margin pushes the body text down, and the
/// `margin` base FOLLOWS it: measured in Word, a float on that base at offset
/// 0 lands at the top of the pushed-down body, not on the `w:pgMar/@w:top`
/// line. It is the one base named after a page margin that is not a margin
/// line of the page, so it is pinned here by the contrast that measured it —
/// the same probes with and without a tall header, where only `margin` moves.
#[test]
fn the_vertical_margin_base_follows_a_tall_header() {
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr {W_NS}>{}{}{}</w:hdr>"#,
        p(r#"<w:spacing w:after="0"/>"#, &r(r#"<w:sz w:val="80"/>"#, "Tall header line one")),
        p(r#"<w:spacing w:after="0"/>"#, &r(r#"<w:sz w:val="80"/>"#, "Tall header line two")),
        p(r#"<w:spacing w:after="0"/>"#, &r(r#"<w:sz w:val="80"/>"#, "Tall header line three")),
    );
    let probes = format!(
        "{}{}{}",
        probe_box("at-margin", "column", &offset_emu(0), "margin", &offset_emu(0)),
        // The margin STRIPS are page lines and stay put whatever the header
        // holds — only `margin` moves. Both ends of the band are checked.
        probe_box("at-top-strip", "column", &offset_emu(0), "topMargin", &offset_emu(0)),
        probe_box("at-bottom-strip", "column", &offset_emu(0), "bottomMargin", &offset_emu(0)),
    );
    let doc = |hdr: Option<&str>| {
        let sect = match hdr {
            Some(_) => SECT_BASES.replace(
                "<w:cols",
                r#"<w:headerReference r:id="rId2" w:type="default"/><w:cols"#,
            ),
            None => SECT_BASES.to_owned(),
        };
        let body = format!("<w:p>{probes}{}</w:p>{sect}", r("", &filler(0, 2)));
        probe_pages(wps_docx_hdr(&body, hdr)).remove(0)
    };
    let plain = doc(None);
    let pushed = doc(Some(&header));

    // With no header the body band starts on the pgMar line, so the base is
    // the 96 px top margin and the two readings agree.
    near(plain["at-margin"].1, 96.0, "no header: the margin base is the top margin line");
    // A header taller than its 48 px gap moves the band, and the base with it.
    assert!(
        pushed["at-margin"].1 > 96.0 + 1.0,
        "a tall header must move the margin base off the 96 px pgMar line, but it is \
         at y{:.2} — either the base stopped following the body, or this fixture's \
         header no longer outgrows its margin and tests nothing",
        pushed["at-margin"].1
    );
    // The strips do not move: they are lines of the page, not of the body.
    for strip in ["at-top-strip", "at-bottom-strip"] {
        near(pushed[strip].1, plain[strip].1, &format!("{strip} is unmoved by the header"));
    }
    near(pushed["at-top-strip"].1, 0.0, "the top strip starts at the page edge");
    near(pushed["at-bottom-strip"].1, 979.2, "the bottom strip starts at the bottom margin");
}

/// The page-fixpoint layout's tier rule, through the behaviour it buys: a
/// wrapping float whose vertical base is a margin of the PAGE has a y that
/// does not depend on the text cursor, so text laid out BEFORE the engine
/// reached its anchor must still be kept out of its band. A float filed in the
/// cursor-dependent tier instead would be laid over that earlier text.
///
/// Every base's offset is chosen to put the band in the SAME place, y 240 to
/// 432, so one float position tests five bases and the band is pinned as well
/// as the exclusion.
#[test]
fn a_float_on_any_page_margin_base_excludes_text_above_its_anchor() {
    const BOX: i64 = 1_828_800; // 2in square: a band with a usable strip beside it
    const BAND_TOP: f64 = 240.0;
    for (base, off) in [
        ("margin", 1_371_600_i64),     // 144 px below the top margin at 96
        ("topMargin", 2_286_000),      // 240 px below the page top
        ("bottomMargin", -7_040_880),  // 739.2 px above the bottom margin at 979.2
        ("insideMargin", 2_286_000),   // page 1 is odd: the top strip
        ("outsideMargin", -7_040_880), // page 1 is odd: the bottom strip
    ] {
        // The probe wraps for this test, and is 2in rather than 0.5in.
        let tb = probe_box(base, "column", &offset_emu(0), base, &offset_emu(off))
            .replace("<wp:wrapNone/>", r#"<wp:wrapSquare wrapText="right"/>"#)
            .replace(&format!(r#"cx="{PROBE_EMU}" cy="{PROBE_EMU}""#), &format!(r#"cx="{BOX}" cy="{BOX}""#))
            .replace(&format!(r#"<a:ext cx="{PROBE_EMU}" cy="{PROBE_EMU}"/>"#), &format!(r#"<a:ext cx="{BOX}" cy="{BOX}"/>"#));
        // Two paragraphs are laid BEFORE the anchor paragraph, and the anchor
        // paragraph is long enough to carry text past the band's bottom.
        let body = format!(
            "{}{}<w:p>{tb}{}</w:p>{SECT_BASES}",
            p("", &r("", &filler(0, 4))),
            p("", &r("", &filler(1, 4))),
            r("", &filler(2, 14)),
        );
        let viewer = layout(wps_docx(&body));
        let pages = viewer.pages.borrow();
        let page = &pages[0];
        assert_eq!(page.positioned_text_boxes.len(), 1, "{base}: the float is drawn once");
        let f = &page.positioned_text_boxes[0];
        near(f.y, BAND_TOP, &format!("{base}: the float's top"));
        let (band_bottom, band_right) = (f.y + f.height_px, f.x + f.width_px);
        let mut in_band = 0;
        for el in &page.elements {
            if let PageElement::Line(l) = el {
                if l.baseline_y > f.y && l.baseline_y < band_bottom {
                    in_band += 1;
                    let first_x = l.segments.first().map(|s| s.x_start).unwrap_or(l.content_left);
                    assert!(
                        first_x >= band_right - 0.5,
                        "{base}: a line at y{:.2} inside the float's band [{:.2}, {band_bottom:.2}] \
                         starts at x{first_x:.2}, left of the float's right edge x{band_right:.2} — \
                         text laid before the anchor is under the float (§20.4.2.17)",
                        l.baseline_y, f.y
                    );
                }
            }
        }
        assert!(in_band >= 2, "{base}: expected at least 2 lines in the band, got {in_band}");
    }
}

// ─── a wrapNone float measures from the same place a wrapping one does ──────
// A float that keeps no text out — the "in front of text" and "behind text"
// logos, stamps, pictures and overlay boxes — used to be resolved AFTER its
// paragraph's text was laid out, against a cursor that had walked past every
// line of it and its bottom border, and drawn into whichever page the
// paragraph ENDED on. So it sat a paragraph height too low, and a paragraph
// that broke across pages carried its float to the last page. The wrap mode
// decides whether a float keeps text out, not what it measures from, so every
// body float now resolves at one site against the cursor at its paragraph's
// top, as the wrapping ones already did and as a float in a table cell already
// did (`build_cell_float_layout`).
//
// Measured in Word 16.109 (2026-11-28). Word serves no shape geometry over
// AppleScript on this build, so a wrapping float was used as a ruler — a slab
// that narrows only the lines it overlaps, over a page filled to one spare
// line, which makes the page count a threshold test on the slab's top — and
// `page`-based controls with known offsets calibrated the threshold:
//
//   * the `paragraph` base is the anchor paragraph's own top EDGE: a 36 pt
//     space-before and a 24 pt and a 30 pt top-border reserve each sat BELOW
//     it, inside the paragraph's box, while the PREVIOUS paragraph's 36 pt
//     space-after sat above it. Reading the base as the first line's top is
//     excluded by the plain-paragraph family;
//   * a paragraph that BREAKS across pages measures from its top on the page
//     where it STARTS, not from its continuation and not from its bottom.
//
// `wrapNone` itself cannot be measured this way, because it moves no text and
// so drives no ruler. That it shares the `paragraph` base with a wrapping
// float is INFERRED.
//
// `a_wrapnone_float_measures_from_its_paragraphs_edge` pins the edge for a
// wrapNone float, and the section after this one pins it for wrapping floats,
// which are what Word was measured with.

/// A `wrapNone` anchored PICTURE, 48 px square, positioned by the raw
/// `positionH`/`positionV` children given: `probe_box`'s twin for the other
/// kind of float, since the two take different paths through layout.
fn probe_pic(h_rel: &str, h_pos: &str, v_rel: &str, v_pos: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
  <wp:simplePos x="0" y="0"/>
  <wp:positionH relativeFrom="{h_rel}">{h_pos}</wp:positionH>
  <wp:positionV relativeFrom="{v_rel}">{v_pos}</wp:positionV>
  <wp:extent cx="{PROBE_EMU}" cy="{PROBE_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>
  <wp:wrapNone/>
  <wp:docPr id="7" name="Logo"/>
  <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
    <pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
      <pic:nvPicPr><pic:cNvPr id="7" name="Logo"/><pic:cNvPicPr/></pic:nvPicPr>
      <pic:blipFill><a:blip r:embed="rId40"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>
      <pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{PROBE_EMU}" cy="{PROBE_EMU}"/></a:xfrm>
        <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr>
    </pic:pic>
  </a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    )
}

/// `wps_docx` carrying the picture part `rId40`, so `probe_pic` resolves.
fn wps_pic_docx(body: &str) -> Vec<u8> {
    with_probe_pic(wps_docx(body))
}

/// `docx` with the picture part `rId40` added, so `probe_pic` resolves.
fn with_probe_pic(docx: Vec<u8>) -> Vec<u8> {
    let docx = unzip_replace(
        docx,
        "word/_rels/document.xml.rels",
        "</Relationships>",
        r#"<Relationship Id="rId40" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/></Relationships>"#,
    );
    unzip_add(docx, "word/media/pic.png", "P")
}

/// Every page's floats as `(name, y)` in page px: an anchored picture by its
/// rel id, a text box by the label it holds. Counting the rows across pages is
/// how "drawn exactly once" is asserted.
fn float_ys(viewer: &Viewer) -> Vec<Vec<(String, f64)>> {
    viewer
        .pages
        .borrow()
        .iter()
        .map(|page| {
            let mut out: Vec<(String, f64)> = page
                .anchored_images
                .iter()
                .map(|ai| (ai.rel_id.clone(), ai.y))
                .collect();
            out.extend(page.positioned_text_boxes.iter().map(|tb| (box_label(tb), tb.y)));
            out.sort_by(|a, b| a.0.cmp(&b.0));
            out
        })
        .collect()
}

/// A three-line paragraph by explicit breaks, so its line count owes nothing
/// to font metrics or to the column width.
const THREE_LINES: &str = r#"<w:r><w:t>Line one</w:t><w:br/><w:t>Line two</w:t><w:br/><w:t>Line three</w:t></w:r>"#;

/// The float's paragraph is the body's FIRST, so the paragraph's top is the
/// body band's top at y 96 px and no font metric enters the expected number.
fn first_para_float_body(probe: &str) -> String {
    format!("<w:p>{probe}{THREE_LINES}</w:p>{SECT_BASES}")
}

/// Every float row on every page, flattened, for the "drawn once" count.
fn all_floats(viewer: &Viewer) -> Vec<(usize, String, f64)> {
    float_ys(viewer)
        .into_iter()
        .enumerate()
        .flat_map(|(i, rows)| rows.into_iter().map(move |(n, y)| (i, n, y)))
        .collect()
}

#[test]
fn a_wrapnone_picture_measures_from_its_paragraphs_top() {
    let v = layout(wps_pic_docx(&first_para_float_body(&probe_pic(
        "column",
        &offset_emu(0),
        "paragraph",
        &offset_emu(0),
    ))));
    let floats = all_floats(&v);
    assert_eq!(floats.len(), 1, "the picture is drawn exactly once: {floats:?}");
    assert_eq!(floats[0].0, 0, "on the page its paragraph is on");
    near(floats[0].2, 96.0, "the picture's top is the paragraph's top");
    // The bug's signature was a float laid BELOW its paragraph's text, so the
    // three lines must all sit under it, not over it.
    let pages = v.pages.borrow();
    let mut lines = 0;
    for el in &pages[0].elements {
        if let PageElement::Line(l) = el {
            lines += 1;
            assert!(
                l.baseline_y > 96.0,
                "line {lines} baseline y{:.2} is above the float's top y96 — the \
                 paragraph's text must sit below its own top",
                l.baseline_y
            );
        }
    }
    assert_eq!(lines, 3, "the anchor paragraph laid its three lines");
}

#[test]
fn a_wrapnone_text_box_measures_from_its_paragraphs_top() {
    let v = layout(wps_docx(&first_para_float_body(&probe_box(
        "overlay",
        "column",
        &offset_emu(0),
        "paragraph",
        &offset_emu(0),
    ))));
    let floats = all_floats(&v);
    assert_eq!(floats.len(), 1, "the box is drawn exactly once: {floats:?}");
    assert_eq!(floats[0].0, 0, "on the page its paragraph is on");
    near(floats[0].2, 96.0, "the box's top is the paragraph's top");
}

/// Exact 16 px lines and no spacing, so a paragraph's height is its line count
/// times 16 and every expected y below is page px with no font metric in it.
const EXACT_16: &str = r#"<w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="exact"/>"#;

#[test]
fn a_wrapnone_float_measures_from_its_paragraphs_edge() {
    // The anchor paragraph's edge is 96 body top + 16 (the filler's one line)
    // = 112. Its 36 pt (48 px) space-before and its top border's 32 px reserve
    // (a 24 px space and an 8 px rule) lie below the edge, inside its box, so
    // its first line starts at 112 + 48 + 32 = 192.
    //
    // `paragraph` measures from the edge, as Word does (this section's head
    // comment). `line` measures from the first line, and must not move with it.
    const EDGE_PX: f64 = 96.0 + 16.0;
    const FIRST_LINE_PX: f64 = EDGE_PX + 48.0 + 32.0;
    let anchor_ppr = format!(
        r#"<w:spacing w:before="720" w:after="0" w:line="240" w:lineRule="exact"/>{}"#,
        r#"<w:pBdr><w:top w:val="single" w:sz="48" w:space="18" w:color="000000"/></w:pBdr>"#
    );
    let probes = format!(
        "{}{}",
        probe_box("para", "column", &offset_emu(0), "paragraph", &offset_emu(0)),
        probe_box("line", "column", &offset_emu(0), "line", &offset_emu(0)),
    );
    let body = format!(
        "{}<w:p><w:pPr>{anchor_ppr}</w:pPr>{probes}{THREE_LINES}</w:p>{SECT_BASES}",
        p(EXACT_16, &r("", "Filler")),
    );
    let v = layout(wps_docx(&body));
    let floats = all_floats(&v);
    assert_eq!(floats.len(), 2, "each box is drawn exactly once: {floats:?}");
    for (_, name, y) in floats {
        match name.as_str() {
            "para" => near(y, EDGE_PX, "`paragraph`: the edge, above the space-before and border"),
            "line" => near(y, FIRST_LINE_PX, "`line`: the first line, below both"),
            other => panic!("unexpected float {other}"),
        }
    }
}

/// A paragraph of `lines` explicit 16 px lines, widow control off so the line
/// count on each page is the arithmetic and nothing else.
fn exact_lines_para(probe: &str, lines: usize) -> String {
    let text: Vec<String> = (0..lines).map(|i| format!("<w:t>L{i}</w:t>")).collect();
    format!(
        r#"<w:p><w:pPr><w:widowControl w:val="0"/>{EXACT_16}</w:pPr>{probe}<w:r>{}</w:r></w:p>"#,
        text.join("<w:br/>")
    )
}

#[test]
fn a_split_paragraphs_wrapnone_floats_stay_on_the_page_it_starts_on() {
    // The body band is y 96..979.2, so 50 exact 16 px lines of filler reach
    // y 896 and the anchor paragraph starts there, fits five of its ten lines
    // and runs onto page 2. Its `paragraph`-based float measures from y 896 on
    // page 1 (measured in Word: the page the paragraph STARTS on), and its
    // `page`-based one keeps the 200 px it names, on the same page.
    const PAGE_OFF_PX: f64 = 200.0;
    let probes = format!(
        "{}{}",
        probe_box("para", "column", &offset_emu(0), "paragraph", &offset_emu(0)),
        probe_box(
            "page",
            "column",
            &offset_emu(0),
            "page",
            &offset_emu((PAGE_OFF_PX / 96.0 * 914_400.0) as i64)
        ),
    );
    let body = format!(
        "{}{}{SECT_BASES}",
        exact_lines_para("", 50),
        exact_lines_para(&probes, 10),
    );
    let v = layout(wps_docx(&body));
    let floats = all_floats(&v);
    assert!(v.pages.borrow().len() >= 2, "the anchor paragraph must split across pages");
    assert_eq!(floats.len(), 2, "each float is drawn exactly once: {floats:?}");
    for (page, name, y) in floats {
        assert_eq!(page, 0, "{name}: drawn on the page its anchor is on");
        match name.as_str() {
            "para" => near(y, 896.0, "the paragraph-based float's top"),
            "page" => near(y, PAGE_OFF_PX, "the page-based float keeps its own offset"),
            other => panic!("unexpected float {other}"),
        }
    }
}

#[test]
fn a_wrapnone_float_on_a_relaid_page_is_drawn_once() {
    // A wrapping float whose vertical base is a margin of the PAGE makes the
    // per-page fixpoint re-lay the page, which runs every block on it a second
    // time. A float that resolves and draws itself at its paragraph's top must
    // still appear exactly once after that.
    const BOX: i64 = 1_828_800; // 2in square: an inset band, not full width
    let wrapping = probe_box("band", "column", &offset_emu(0), "margin", &offset_emu(1_371_600))
        .replace("<wp:wrapNone/>", r#"<wp:wrapSquare wrapText="right"/>"#)
        .replace(
            &format!(r#"cx="{PROBE_EMU}" cy="{PROBE_EMU}""#),
            &format!(r#"cx="{BOX}" cy="{BOX}""#),
        )
        .replace(
            &format!(r#"<a:ext cx="{PROBE_EMU}" cy="{PROBE_EMU}"/>"#),
            &format!(r#"<a:ext cx="{BOX}" cy="{BOX}"/>"#),
        );
    let overlay = probe_box("overlay", "column", &offset_emu(0), "paragraph", &offset_emu(0));
    let body = format!(
        "<w:p>{overlay}{}</w:p>{}<w:p>{wrapping}{}</w:p>{SECT_BASES}",
        r("", &filler(0, 4)),
        p("", &r("", &filler(1, 4))),
        r("", &filler(2, 14)),
    );
    let v = layout(wps_docx(&body));
    assert!(
        v.layout_stats().pages_relaid > 0,
        "the fixture must make the fixpoint re-lay a page, else this proves nothing"
    );
    let overlays: Vec<(usize, String, f64)> =
        all_floats(&v).into_iter().filter(|(_, n, _)| n == "overlay").collect();
    assert_eq!(overlays.len(), 1, "the overlay is drawn exactly once: {overlays:?}");
    assert_eq!(overlays[0].0, 0, "on its own page");
    near(overlays[0].2, 96.0, "at its paragraph's top");
}

// ─── a `paragraph` float measures from its paragraph's top EDGE ─────────────
// §20.4.3.5 says only "relative to the paragraph which contains the drawing
// anchor". Measured in Word 16.109 (2026-11-28) with the slab ruler described
// in the section above, and pinned by the tests below:
//
//   * the anchor paragraph's space-before and its top border's reserve lie
//     BELOW the base, inside the paragraph's box;
//   * the previous paragraph's space-after lies ABOVE it. Word lays the gap
//     between two paragraphs as the larger of the two (measured too: a page
//     sized for that rule held and one line more tipped it, for every pair
//     tried), so the base is where the previous paragraph's after ends: 12 pt
//     above the text after an after of 24 pt and a before of 36 pt, and at the
//     text after an after of 36 pt and a before of 24 pt;
//   * a paragraph that opens the document keeps its space-before, and its base
//     is the body top above it.
//
// A wrapping float is the ruler here as it was in Word, so each test checks
// the text it moves as well as where it sits. Every line is an exact 16 px and
// the slab is 400 px wide from the column's left edge and 88 px tall, five and
// a half lines, so no line's edge meets the slab's bottom. A line beside it
// starts at the slab's right edge, a line below it at the slab's own x.

const SLAB_W_PX: f64 = 400.0;
const SLAB_H_PX: f64 = 88.0;

fn px_emu(px: f64) -> i64 { (px / 96.0 * 914_400.0).round() as i64 }

/// A wrapping text box, `SLAB_W_PX` × `SLAB_H_PX`, at the column's left edge
/// and `v_rel` offset 0.
fn slab(v_rel: &str) -> String {
    slab_float(Kind::TextBox, v_rel, 0, WRAP_RIGHT)
}

const WRAP_RIGHT: &str = r#"<wp:wrapSquare wrapText="right"/>"#;

/// Which of the two float paths through layout a slab takes.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Picture,
    TextBox,
}

/// A slab, `SLAB_W_PX` × `SLAB_H_PX` at the column's left edge: a picture or a
/// text box labelled `slab`, at `v_rel` offset `off_emu`, wrapping as `wrap`
/// (a `<wp:wrap*>` element) says.
fn slab_float(kind: Kind, v_rel: &str, off_emu: i64, wrap: &str) -> String {
    let raw = match kind {
        Kind::Picture => probe_pic("column", &offset_emu(0), v_rel, &offset_emu(off_emu)),
        Kind::TextBox => probe_box("slab", "column", &offset_emu(0), v_rel, &offset_emu(off_emu)),
    };
    raw.replace("<wp:wrapNone/>", wrap).replace(
        &format!(r#"cx="{PROBE_EMU}" cy="{PROBE_EMU}""#),
        &format!(r#"cx="{}" cy="{}""#, px_emu(SLAB_W_PX), px_emu(SLAB_H_PX)),
    )
}

/// A one-line filler paragraph with `after` twips of space-after.
fn filler_after(after: u32) -> String {
    p(
        &format!(r#"<w:spacing w:before="0" w:after="{after}" w:line="240" w:lineRule="exact"/>"#),
        &r("", "Filler"),
    )
}

/// The anchor paragraph: eight exact 16 px lines `L0`..`L7`, `before` twips of
/// space-before, the `border` given (a `<w:pBdr>` or nothing) and `floats`.
fn edge_anchor(before: u32, border: &str, floats: &str) -> String {
    let text: Vec<String> = (0..8).map(|i| format!("<w:t>L{i}</w:t>")).collect();
    format!(
        r#"<w:p><w:pPr><w:widowControl w:val="0"/>{border}<w:spacing w:before="{before}" w:after="0" w:line="240" w:lineRule="exact"/></w:pPr>{floats}<w:r>{}</w:r></w:p>"#,
        text.join("<w:br/>")
    )
}

/// A top border with a 24 px space and an 8 px rule: a 32 px reserve.
const TOP_BORDER_32: &str =
    r#"<w:pBdr><w:top w:val="single" w:sz="48" w:space="18" w:color="000000"/></w:pBdr>"#;

/// Assert the slab's top and which of the anchor paragraph's lines it narrows:
/// the first `narrowed` sit beside it, every later one below it. `slab` is its
/// `(x, y)`.
fn assert_slab_and_lines<'a>(
    slab: (f64, f64),
    lines: impl Iterator<Item = &'a PagedLine>,
    top: f64,
    narrowed: usize,
    what: &str,
) {
    let (slab_x, slab_y) = slab;
    near(slab_y, top, &format!("{what}: the slab's top"));
    let xs: Vec<(String, f64)> = lines
        .filter_map(|l| {
            let text: String = l.segments.iter().flat_map(|s| &s.items).map(|i| i.text.as_str()).collect();
            let text = text.trim().to_owned();
            text.starts_with('L')
                .then(|| (text, l.segments.first().map_or(l.content_left, |s| s.x_start)))
        })
        .collect();
    assert_eq!(xs.len(), 8, "{what}: the anchor paragraph's eight lines: {xs:?}");
    for (i, (label, x)) in xs.iter().enumerate() {
        if i < narrowed {
            assert!(
                *x >= slab_x + SLAB_W_PX - 0.5,
                "{what}: {label} starts at x{x:.2}, but the slab covers it and ends at x{:.2}: {xs:?}",
                slab_x + SLAB_W_PX
            );
        } else {
            near(*x, slab_x, &format!("{what}: {label} is below the slab, at full width ({xs:?})"));
        }
    }
}

/// The one slab on `page`, picture or text box, as `(x, y)`.
fn page_slab(page: &PageLayout, what: &str) -> (f64, f64) {
    let mut slabs: Vec<(f64, f64)> = page.anchored_images.iter().map(|ai| (ai.x, ai.y)).collect();
    slabs.extend(page.positioned_text_boxes.iter().filter(|tb| box_label(tb) == "slab").map(|tb| (tb.x, tb.y)));
    assert_eq!(slabs.len(), 1, "{what}: the slab is drawn once: {slabs:?}");
    slabs[0]
}

/// The one slab on page 1, and page 1's body lines.
fn body_slab_check(body: &str, top: f64, narrowed: usize, what: &str) {
    slab_check(&layout(wps_pic_docx(&format!("{body}{SECT_BASES}"))), top, narrowed, what);
}

/// `body_slab_check` for a document already laid out.
fn slab_check(v: &Viewer, top: f64, narrowed: usize, what: &str) {
    let pages = v.pages.borrow();
    let page = &pages[0];
    let lines = page.elements.iter().filter_map(|el| match el {
        PageElement::Line(l) => Some(l),
        _ => None,
    });
    assert_slab_and_lines(page_slab(page, what), lines, top, narrowed, what);
}

#[test]
fn a_wrapping_float_measures_from_above_its_paragraphs_space_before() {
    // The edge is 96 + 16 = 112, the text 48 px below it at 160. The slab
    // covers 112..200, so L0..L2 (160..208) sit beside it and L3 (208) is free.
    body_slab_check(
        &format!("{}{}", filler_after(0), edge_anchor(720, "", &slab("paragraph"))),
        112.0,
        3,
        "a 36 pt space-before",
    );
}

#[test]
fn a_wrapping_float_measures_from_above_its_paragraphs_top_border() {
    // The edge is 112, the text 32 px below it at 144. The slab covers
    // 112..200, so L0..L3 (144..208) sit beside it and L4 (208) is free.
    body_slab_check(
        &format!("{}{}", filler_after(0), edge_anchor(0, TOP_BORDER_32, &slab("paragraph"))),
        112.0,
        4,
        "a 32 px top-border reserve",
    );
}

#[test]
fn a_wrapping_float_measures_from_below_the_previous_paragraphs_space_after() {
    // The filler ends at 112. Gap = max(after, before) = 48 px either way, so
    // the text starts at 160 either way; the edge is where the after ends.
    //
    // after 24 pt (32 px), before 36 pt (48 px): edge 144, slab 144..232,
    // L0..L4 (160..240) beside it.
    body_slab_check(
        &format!("{}{}", filler_after(480), edge_anchor(720, "", &slab("paragraph"))),
        144.0,
        5,
        "after 24 pt then before 36 pt",
    );
    // after 36 pt, before 24 pt: edge 160, the text top, slab 160..248, L0..L5
    // (160..256) beside it.
    body_slab_check(
        &format!("{}{}", filler_after(720), edge_anchor(480, "", &slab("paragraph"))),
        160.0,
        6,
        "after 36 pt then before 24 pt",
    );
}

#[test]
fn a_wrapping_float_at_the_top_of_the_document_measures_from_the_body_top() {
    // The document's first paragraph keeps its space-before, so its text
    // starts at 96 + 48 = 144, and its edge is the body top, 96. The slab
    // covers 96..184, so L0..L2 (144..192) sit beside it and L3 (192) is free.
    body_slab_check(&edge_anchor(720, "", &slab("paragraph")), 96.0, 3, "the document's top");
}

#[test]
fn a_wrapping_float_in_a_table_cell_measures_from_above_its_paragraphs_space_before() {
    // The same paragraph as the body's space-before test, in a one-cell table
    // whose content starts at the row's top. The edge is the filler's bottom,
    // 16 px down the cell; the text is 48 px below that. A `line` float in the
    // same paragraph stays on the first line.
    let floats = format!(
        "{}{}",
        slab("paragraph"),
        probe_box("line", "column", &offset_emu(0), "line", &offset_emu(0)),
    );
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="7000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="7000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="7000" w:type="dxa"/></w:tcPr>{}{}</w:tc></w:tr></w:tbl><w:p/>{SECT_BASES}"#,
        filler_after(0),
        edge_anchor(720, "", &floats),
    );
    let v = layout(wps_docx(&body));
    let pages = v.pages.borrow();
    let page = &pages[0];
    let row = page
        .elements
        .iter()
        .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
        .expect("a table row");
    let slab = page.positioned_text_boxes.iter().find(|tb| box_label(tb) == "slab").expect("the slab");
    let line = page.positioned_text_boxes.iter().find(|tb| box_label(tb) == "line").expect("the line box");
    // The slab covers 16..104 down the cell: L0..L2 (64..112) beside it.
    assert_slab_and_lines((slab.x, slab.y), row.cells[0].lines.iter(), row.y_top + 16.0, 3, "in a table cell");
    near(line.y, row.y_top + 16.0 + 48.0, "in a table cell: `line` is the first line's top");
}

// ─── a wrapping float is held at the top of the body ────────────────────────
// §20.4.2.11 places a float at an offset from its base, and §20.4.3.5 sets no
// bound on where that puts it. Word sets one. Measured in Word 16.109
// (2026-11-28), by the slab ruler above and by reading Word's own window: a
// float that wraps text and measures from its paragraph or its line is never
// drawn above the top of the body. An offset that would lift it higher leaves
// it on the body's top line, mid-page as well as at a page top, and that line
// is the body's top below a header that pushes it, not the `w:pgMar` top. In a
// table cell it is held at the cell's top. A float that does not wrap is not
// held, nor is one on the `margin` base.
//
// The slab is the ruler again, so each test checks the lines it narrows as
// well as where it sits.

/// Fifty points up: the offset Word was measured with.
const UP_50_PT_EMU: i64 = -635_000;
/// Where a float at that offset from the body's first paragraph lands unheld:
/// 66.67 px above the body top at 96.
const UNHELD_PX: f64 = 96.0 - 50.0 * 96.0 / 72.0;

#[test]
fn a_wrapping_float_is_held_at_the_body_top() {
    // Unheld, the slab would cover 29.33..117.33, beside L0 and L1 only. Held,
    // it covers the body's top 96..184, so L0..L5 (96..192) sit beside it.
    for kind in [Kind::Picture, Kind::TextBox] {
        for v_rel in ["paragraph", "line"] {
            body_slab_check(
                &edge_anchor(0, "", &slab_float(kind, v_rel, UP_50_PT_EMU, WRAP_RIGHT)),
                96.0,
                6,
                &format!("a {kind:?} on `{v_rel}`"),
            );
        }
    }
}

#[test]
fn every_wrapping_kind_is_held_at_the_body_top() {
    const RING: &str = r#"<wp:wrapPolygon edited="0"><wp:start x="0" y="0"/><wp:lineTo x="0" y="21600"/><wp:lineTo x="21600" y="21600"/><wp:lineTo x="21600" y="0"/><wp:lineTo x="0" y="0"/></wp:wrapPolygon>"#;
    for wrap in [
        r#"<wp:wrapSquare wrapText="bothSides"/>"#.to_owned(),
        format!(r#"<wp:wrapTight wrapText="bothSides">{RING}</wp:wrapTight>"#),
        format!(r#"<wp:wrapThrough wrapText="bothSides">{RING}</wp:wrapThrough>"#),
        "<wp:wrapTopAndBottom/>".to_owned(),
    ] {
        let anchor = edge_anchor(0, "", &slab_float(Kind::Picture, "paragraph", UP_50_PT_EMU, &wrap));
        let v = layout(wps_pic_docx(&format!("{anchor}{SECT_BASES}")));
        let pages = v.pages.borrow();
        near(page_slab(&pages[0], &wrap).1, 96.0, &format!("{wrap}: held at the body top"));
    }
}

#[test]
fn a_wrapping_float_below_the_page_top_is_held_at_the_body_top() {
    // The anchor follows a one-line filler, so its edge is at 112, and an
    // offset of -190 pt (253.33 px) would lift the slab to y -141.33, off the
    // page. Held, it covers 96..184, beside L0..L4 (112..192).
    let anchor = edge_anchor(0, "", &slab_float(Kind::Picture, "paragraph", -2_413_000, WRAP_RIGHT));
    body_slab_check(&format!("{}{anchor}", filler_after(0)), 96.0, 5, "below the page top");
}

#[test]
fn a_wrapping_float_is_held_at_the_body_top_below_a_tall_header() {
    // A 150 pt header pushes the body down to `body-top`, a `margin` probe at
    // offset 0 (that base is the body top, measured). The slab is held there.
    // Unheld it would sit 66.67 px higher, and that is still below the 96 px
    // `w:pgMar` line, so a hold at that line would leave it unheld.
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr {W_NS}>{}</w:hdr>"#,
        p(r#"<w:spacing w:before="0" w:after="0" w:line="3000" w:lineRule="exact"/>"#, &r("", "A tall header")),
    );
    let sect = SECT_BASES.replace("<w:cols", r#"<w:headerReference r:id="rId2" w:type="default"/><w:cols"#);
    for kind in [Kind::Picture, Kind::TextBox] {
        let floats = format!(
            "{}{}",
            slab_float(kind, "paragraph", UP_50_PT_EMU, WRAP_RIGHT),
            probe_box("body-top", "column", &offset_emu(0), "margin", &offset_emu(0)),
        );
        let body = format!("{}{sect}", edge_anchor(0, "", &floats));
        let v = layout(with_probe_pic(wps_docx_hdr(&body, Some(&header))));
        let body_top = probe_positions(&v.pages.borrow()[0])["body-top"].1;
        assert!(
            body_top - (96.0 - UNHELD_PX) > 96.0 + 1.0,
            "the header must push the body top far enough that the unheld slab sits below \
             the pgMar line, but the body top is y{body_top:.2}"
        );
        slab_check(&v, body_top, 6, &format!("a {kind:?} under a tall header"));
    }
}

#[test]
fn a_wrapping_float_in_a_table_cell_is_held_at_the_cells_top() {
    // A one-line filler puts the table's top at 112, below the body top, so
    // the cell's top, the body's top and the unheld slab are three lines.
    // Held, the slab covers the cell's top 88 px, beside L0..L5.
    for kind in [Kind::Picture, Kind::TextBox] {
        let body = format!(
            r#"{}<w:tbl><w:tblPr><w:tblW w:w="7000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="7000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="7000" w:type="dxa"/></w:tcPr>{}</w:tc></w:tr></w:tbl><w:p/>{SECT_BASES}"#,
            filler_after(0),
            edge_anchor(0, "", &slab_float(kind, "paragraph", UP_50_PT_EMU, WRAP_RIGHT)),
        );
        let v = layout(wps_pic_docx(&body));
        let pages = v.pages.borrow();
        let page = &pages[0];
        let row = page
            .elements
            .iter()
            .find_map(|e| if let PageElement::TableRow(r) = e { Some(r) } else { None })
            .expect("a table row");
        near(row.y_top, 112.0, "the table starts below the filler");
        let what = format!("a {kind:?} in a table cell");
        assert_slab_and_lines(page_slab(page, &what), row.cells[0].lines.iter(), row.y_top, 6, &what);
    }
}

#[test]
fn a_float_that_does_not_wrap_is_not_held() {
    // Measured in Word: a picture in front of the text and one behind it, a
    // text box in front and one behind, and a `line`-based picture each sat
    // where its offset put it, above the body, as a letterhead logo does.
    let up = offset_emu(UP_50_PT_EMU);
    let behind = |s: String| s.replace(r#"behindDoc="0""#, r#"behindDoc="1""#);
    let floats = [
        probe_pic("column", &offset_emu(0), "paragraph", &up),
        behind(probe_pic("column", &offset_emu(0), "paragraph", &up)),
        probe_pic("column", &offset_emu(0), "line", &up),
        probe_box("front", "column", &offset_emu(0), "paragraph", &up),
        behind(probe_box("behind", "column", &offset_emu(0), "paragraph", &up)),
    ]
    .concat();
    let v = layout(wps_pic_docx(&first_para_float_body(&floats)));
    let floats = all_floats(&v);
    assert_eq!(floats.len(), 5, "each float is drawn once: {floats:?}");
    for (page, name, y) in floats {
        assert_eq!(page, 0, "{name}: on its paragraph's page");
        near(y, UNHELD_PX, &format!("{name}: where its offset puts it"));
    }
}

#[test]
fn a_wrapping_float_on_the_margin_base_is_not_held() {
    // `margin` measures from the body top as well, and Word let a float on it
    // rise above the body. Unheld, the slab covers 29.33..117.33, beside L0
    // and L1.
    body_slab_check(
        &edge_anchor(0, "", &slab_float(Kind::Picture, "margin", UP_50_PT_EMU, WRAP_RIGHT)),
        UNHELD_PX,
        2,
        "on `margin`",
    );
}

// ─── Floats in headers and footers (§17.10, §20.4.2.3) ──────────────────────
//
// A header or footer anchors pictures and text boxes as the body does, and
// every page that uses the band draws them, placed against that page: the
// `paragraph` and `line` bases in the band, the page's own boxes for the
// page bases, its body band for `margin`, and a cell for a float in a band's
// table. They used to be laid out with the band and never drawn.
//
// The page is `SECT_BASES`'s: 816 × 1056 px, margins left 48, right 192, top
// 96, bottom 76.8, the header from 48 down and the footer up to 1008.

/// The DrawingML namespaces a header or footer part's floats need.
const DML_NS: &str = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;

/// A `SECT_BASES` document with `body`, a default header and footer holding
/// `header` and `footer` (their parts' children) and `sect` added to the
/// section's properties. The document and both parts give `probe_pic`'s
/// picture as their own `rId40`, and the header gives `rId9` the external
/// link `https://header.example/`.
fn band_docx(header: &str, footer: &str, body: &str, sect: &str) -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let part = |root: &str, inner: &str| format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{root} {W_NS} {R_NS} {DML_NS}>{inner}</w:{root}>"#
    );
    let sect_pr = SECT_BASES
        .replace("<w:sectPr>", r#"<w:sectPr><w:headerReference w:type="default" r:id="rId2"/><w:footerReference w:type="default" r:id="rId3"/>"#)
        .replace("</w:sectPr>", &format!("{sect}</w:sectPr>"));
    let docx = with_probe_pic(wps_docx_hdr(&format!("{body}{sect_pr}"), Some(&part("hdr", header))));
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>", &format!(
        r#"<Relationship Id="rId3" Type="{REL}/footer" Target="footer1.xml"/></Relationships>"#));
    let docx = unzip_replace(docx, "[Content_Types].xml", "</Types>",
        r#"<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/></Types>"#);
    let docx = unzip_add(docx, "word/footer1.xml", &part("ftr", footer));
    let rels = |extra: &str| format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId40" Type="{REL}/image" Target="media/pic.png"/>{extra}</Relationships>"#);
    let docx = unzip_add(docx, "word/_rels/header1.xml.rels", &rels(&format!(
        r#"<Relationship Id="rId9" Type="{HYPERLINK_REL}" Target="https://header.example/" TargetMode="External"/>"#)));
    unzip_add(docx, "word/_rels/footer1.xml.rels", &rels(""))
}

/// `n` one-line paragraphs, each on a page of its own.
fn n_pages(n: usize) -> String {
    (0..n).map(|i| p(if i == 0 { "" } else { "<w:pageBreakBefore/>" }, &r("", &format!("Page {}", i + 1)))).collect()
}

/// Page `idx`'s recorded paint stream, through the window `clip` if any.
fn page_ops(v: &Viewer, idx: u32, clip: Option<&crate::cull::Rect>) -> Vec<crate::engine::displaylist::DrawCmd> {
    let rec = crate::engine::displaylist::RecordingPainter::new();
    v.paint_wml_page(idx, &rec, clip).expect("paint");
    rec.take()
}

/// Where `ops` draw the picture `key`: each draw's `(x, y)`.
fn picture_draws(ops: &[crate::engine::displaylist::DrawCmd], key: &str) -> Vec<(f64, f64)> {
    use crate::engine::displaylist::DrawCmd;
    ops.iter().filter_map(|c| match c {
        DrawCmd::DrawImage { key: k, dx, dy, .. } if k == key => Some((*dx, *dy)),
        _ => None,
    }).collect()
}

/// A `probe_pic` picture `w` × `h` px, wrapping as `wrap` (a `<wp:wrap*>`).
fn sized_pic(h_rel: &str, h_off_px: f64, v_rel: &str, v_off_px: f64, w: f64, h: f64, wrap: &str) -> String {
    probe_pic(h_rel, &offset_emu(px_emu(h_off_px)), v_rel, &offset_emu(px_emu(v_off_px)))
        .replace("<wp:wrapNone/>", wrap)
        .replace(&format!(r#"cx="{PROBE_EMU}" cy="{PROBE_EMU}""#), &format!(r#"cx="{}" cy="{}""#, px_emu(w), px_emu(h)))
}

/// A paragraph of one exact 16 px line holding `runs`, no space around it.
fn exact_p(runs: &str) -> String {
    p(r#"<w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="exact"/>"#, runs)
}

const HEADER_PIC: &str = "word/header1.xml::rId40";

/// A header's picture is drawn on every page that uses the header, at the
/// same page position, and not on a page whose header slot is empty: under
/// `w:titlePg` (§17.10.6) with no first-page header the first page of the
/// first section gets a new blank header (§17.10.5).
#[test]
fn a_header_picture_floats_on_every_page_that_uses_its_slot() {
    let pic = probe_pic("page", &offset_emu(px_emu(100.0)), "page", &offset_emu(px_emu(20.0)));
    let v = layout(band_docx(&p("", &pic), "<w:p/>", &n_pages(3), "<w:titlePg/>"));
    {
        let pages = v.pages.borrow();
        assert_eq!(pages.len(), 3);
        assert!(pages[0].header_floats.images.is_empty(), "the first page's header is blank");
        for (i, page) in pages.iter().enumerate().skip(1) {
            let imgs = &page.header_floats.images;
            assert_eq!(imgs.len(), 1, "page {i}: the header's picture is placed once");
            assert_eq!(imgs[0].rel_id, HEADER_PIC, "page {i}: read against the header's own part");
            near(imgs[0].x, 100.0, &format!("page {i}: x"));
            near(imgs[0].y, 20.0, &format!("page {i}: y"));
            assert!(page.anchored_images.is_empty(), "page {i}: not a body float");
        }
    }
    assert!(picture_draws(&page_ops(&v, 0, None), HEADER_PIC).is_empty(), "nothing drawn on the first page");
    for i in 1..3 {
        let draws = picture_draws(&page_ops(&v, i, None), HEADER_PIC);
        assert_eq!(draws.len(), 1, "page {i}: drawn once: {draws:?}");
        near(draws[0].0, 100.0, "drawn x");
        near(draws[0].1, 20.0, "drawn y");
    }
}

/// A text box floating in a header is drawn with its text, where its
/// anchor puts it: `margin` across, 10 px down the page.
#[test]
fn a_header_text_box_draws_its_text() {
    let tb = probe_box("Headbox", "margin", &offset_emu(0), "page", &offset_emu(px_emu(10.0)));
    let v = layout(band_docx(&p("", &tb), "<w:p/>", &n_pages(1), ""));
    {
        let pages = v.pages.borrow();
        let boxes = &pages[0].header_floats.text_boxes;
        assert_eq!(boxes.len(), 1, "the header's text box is placed");
        assert_eq!(box_label(&boxes[0]), "Headbox");
        near(boxes[0].x, 48.0, "x: the left margin");
        near(boxes[0].y, 10.0, "y: 10 px down the page");
    }
    let drawn = drawn_texts(&v, 0);
    let y = drawn.iter().find(|(t, _)| t == "Headbox").map(|&(_, y)| y)
        .unwrap_or_else(|| panic!("the box's text is drawn: {drawn:?}"));
    assert!(y > 10.0 && y < 58.0, "drawn at y {y}, inside the 48 px box at 10");
}

/// Automatic text in a header's text box reads the box's own fill
/// (§17.3.2.6): white on a dark box.
#[test]
fn automatic_text_in_a_header_text_box_reads_its_fill() {
    let dark = probe_box("Dark", "margin", &offset_emu(0), "page", &offset_emu(0))
        .replace("</a:prstGeom>", r#"</a:prstGeom><a:solidFill><a:srgbClr val="1F3864"/></a:solidFill>"#);
    let v = layout(band_docx(&p("", &dark), "<w:p/>", &n_pages(1), ""));
    let pages = v.pages.borrow();
    let tb = &pages[0].header_floats.text_boxes[0];
    let item = tb.lines.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items).find(|i| i.text.trim() == "Dark").expect("the box's text");
    assert_eq!(item.style.color, "#FFFFFF", "automatic text on a dark fill");
}

/// A header float on `paragraph` measures from its paragraph's top edge in
/// the header, below the previous paragraph's space-after and above its own
/// space-before, as in the body; `line` from its first line. The header
/// starts at 48; the first paragraph's line ends at 64 and its 32 px after
/// puts the edge at 96; the second's 48 px before puts its line at 112.
#[test]
fn a_paragraph_based_header_float_measures_from_the_header_paragraphs_top_edge() {
    let first = p(r#"<w:spacing w:before="0" w:after="480" w:line="240" w:lineRule="exact"/>"#, &r("", "First"));
    let probes = format!(
        "{}{}",
        probe_box("para", "margin", &offset_emu(0), "paragraph", &offset_emu(0)),
        probe_box("line", "margin", &offset_emu(0), "line", &offset_emu(0)),
    );
    let second = p(r#"<w:spacing w:before="720" w:after="0" w:line="240" w:lineRule="exact"/>"#, &format!("{probes}{}", r("", "Second")));
    let v = layout(band_docx(&format!("{first}{second}"), "<w:p/>", &n_pages(1), ""));
    let pages = v.pages.borrow();
    let at: std::collections::HashMap<String, (f64, f64)> =
        pages[0].header_floats.text_boxes.iter().map(|tb| (box_label(tb), (tb.x, tb.y))).collect();
    near(at["para"].1, 96.0, "`paragraph`: the second paragraph's top edge");
    near(at["line"].1, 112.0, "`line`: its first line");
}

/// A header float on `margin` lands on the body's top, which a tall header
/// pushes down: the same line a body float on `margin` measures from.
#[test]
fn a_margin_based_header_float_follows_the_pushed_body_top() {
    let header = p(
        r#"<w:spacing w:before="0" w:after="0" w:line="3000" w:lineRule="exact"/>"#,
        &format!("{}{}", probe_box("hdr-margin", "column", &offset_emu(0), "margin", &offset_emu(0)), r("", "A tall header")),
    );
    let body = p("", &format!("{}{}", probe_box("body-margin", "column", &offset_emu(0), "margin", &offset_emu(0)), r("", "Body")));
    let v = layout(band_docx(&header, "<w:p/>", &body, ""));
    let pages = v.pages.borrow();
    let header_y = pages[0].header_floats.text_boxes[0].y;
    let body_y = probe_positions(&pages[0])["body-margin"].1;
    assert!(body_y > 96.0 + 1.0, "the header must push the body down for this to test anything: {body_y}");
    near(header_y, body_y, "the header's `margin` float sits on the pushed body top");
}

/// A footer float measures from the footer: on `paragraph`, its
/// paragraph's top edge, the footer's top at 1008 less its one 16 px line;
/// on `bottomMargin`, the bottom margin strip of the page at 979.2. The
/// footer's picture is drawn there, read against the footer's own part.
#[test]
fn footer_floats_measure_from_the_footer_band_and_the_bottom_margin_strip() {
    let footer = exact_p(&format!(
        "{}{}{}{}",
        probe_box("foot-para", "margin", &offset_emu(0), "paragraph", &offset_emu(0)),
        probe_box("foot-strip", "margin", &offset_emu(0), "bottomMargin", &offset_emu(0)),
        probe_pic("margin", &offset_emu(px_emu(100.0)), "bottomMargin", &offset_emu(0)),
        r("", "Footer"),
    ));
    let v = layout(band_docx("<w:p/>", &footer, &n_pages(1), ""));
    {
        let pages = v.pages.borrow();
        let at: std::collections::HashMap<String, (f64, f64)> =
            pages[0].footer_floats.text_boxes.iter().map(|tb| (box_label(tb), (tb.x, tb.y))).collect();
        near(at["foot-para"].1, 1056.0 - 48.0 - 16.0, "`paragraph`: the footer paragraph's top");
        near(at["foot-strip"].1, 979.2, "`bottomMargin`: the bottom margin strip");
        assert!(pages[0].header_floats.text_boxes.is_empty(), "the footer's floats are not the header's");
    }
    let draws = picture_draws(&page_ops(&v, 0, None), "word/footer1.xml::rId40");
    assert_eq!(draws.len(), 1, "the footer's picture is drawn once: {draws:?}");
    near(draws[0].0, 48.0 + 100.0, "drawn x: 100 px into the left margin's edge");
    near(draws[0].1, 979.2, "drawn y: the bottom margin strip");
}

/// A header float on `insideMargin` mirrors with the page's displayed
/// number (§20.4.3.4): the left margin strip on page 1, the right one on
/// page 2, both pages using the same header.
#[test]
fn an_inside_margin_header_float_mirrors_by_displayed_parity() {
    let tb = probe_box("inside", "insideMargin", &offset_emu(0), "page", &offset_emu(0));
    let v = layout(band_docx(&p("", &tb), "<w:p/>", &n_pages(2), ""));
    let pages = v.pages.borrow();
    near(pages[0].header_floats.text_boxes[0].x, 0.0, "page 1: the left margin strip");
    near(pages[1].header_floats.text_boxes[0].x, 816.0 - 192.0, "page 2: the right margin strip");
}

/// A header table cell with no margins, `text_width_twips` wide, holding
/// `content`.
fn header_cell_table(text_width_twips: u32, content: &str) -> String {
    format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="{text_width_twips}" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="0" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="{text_width_twips}"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="{text_width_twips}" w:type="dxa"/></w:tcPr>{content}</w:tc></w:tr></w:tbl><w:p/>"#
    )
}

/// A picture floating in a header's table cell is drawn at the cell, every
/// base being the cell's (`FrameCtx::h_span`): 10 px right of its left
/// edge and 5 px below its top, and the cell keeps its text.
#[test]
fn a_float_in_a_header_table_cell_is_drawn_at_the_cell() {
    let pic = probe_pic("column", &offset_emu(px_emu(10.0)), "paragraph", &offset_emu(px_emu(5.0)));
    let header = header_cell_table(5000, &p("", &format!("{pic}{}", r("", "Cell"))));
    let v = layout(band_docx(&header, "<w:p/>", &n_pages(2), ""));
    for i in 0..2 {
        let (cell_x, row_y) = {
            let pages = v.pages.borrow();
            let page = &pages[i];
            let row = &page.header_rows[0];
            assert_eq!(row.cells[0].lines.iter().map(line_text).collect::<String>().trim(), "Cell", "page {i}: the cell keeps its text");
            let imgs = &page.header_floats.images;
            assert_eq!(imgs.len(), 1, "page {i}: the cell's picture is placed");
            near(imgs[0].x, row.cells[0].x + 10.0, &format!("page {i}: x from the cell's left"));
            near(imgs[0].y, row.y_top + 5.0, &format!("page {i}: y from the cell's top"));
            (row.cells[0].x, row.y_top)
        };
        assert_eq!(picture_draws(&page_ops(&v, i as u32, None), HEADER_PIC), [(cell_x + 10.0, row_y + 5.0)], "page {i}: drawn");
    }
}

/// A picture that wraps in a header's table cell keeps the cell's text out
/// of its box (§20.4.2.17), as it does in a body cell: the lines beside it
/// start at its right edge, the lines below it at the cell's left.
#[test]
fn a_wrapping_float_in_a_header_table_cell_wraps_the_cells_text() {
    let pic = sized_pic("column", 0.0, "paragraph", 0.0, 200.0, 40.0, WRAP_RIGHT);
    let text: Vec<String> = (0..12).map(|i| format!("Word{i}")).collect();
    let header = header_cell_table(5000, &exact_p(&format!("{pic}{}", r("", &text.join(" ")))));
    let v = layout(band_docx(&header, "<w:p/>", &n_pages(1), ""));
    let pages = v.pages.borrow();
    let row = &pages[0].header_rows[0];
    let cell = &row.cells[0];
    assert!(cell.lines.len() > 3, "the text runs past the picture: {} lines", cell.lines.len());
    for l in &cell.lines {
        let top = l.baseline_y - row.y_top;
        let x = l.segments[0].x_start;
        if top < 40.0 {
            assert!(x >= cell.x + 200.0 - 0.5, "a line beside the picture starts at its right edge: x {x}");
        }
    }
    let last = cell.lines.last().expect("a line");
    near(last.segments[0].x_start, cell.x, "a line below the picture starts at the cell's left");
}

/// A text box floating in a footer holding a PAGE field shows each page's
/// own number (§17.16.5): the footer is laid out again for each page because
/// the field sits in its floating box, and the box takes the page's value
/// where the footer placed it.
#[test]
fn a_page_field_in_a_footer_text_box_shows_each_pages_number() {
    let page_field = concat!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>9</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
    );
    let footer = p("", &story_box_drawing(true, NO_INSETS, &p("", page_field)));
    let v = layout(band_docx("<w:p/>", &footer, &n_pages(3), ""));
    let pages = v.pages.borrow();
    let first = (pages[0].footer_floats.text_boxes[0].x, pages[0].footer_floats.text_boxes[0].y);
    for (i, page) in pages.iter().enumerate() {
        let tb = &page.footer_floats.text_boxes[0];
        assert_eq!(box_label(tb), (i + 1).to_string(), "page {i}: the box shows the page's number");
        near(tb.x, first.0, &format!("page {i}: x"));
        near(tb.y, first.1, &format!("page {i}: y"));
    }
}

/// A text box in the body, set in a line or floating, shows its page's number
/// in a PAGE field (§17.16.5), as one in a header or footer does. The body's
/// field pass rewrote only the page's own lines and table cells, so a box on
/// page 2 kept the number saved in the file.
#[test]
fn a_page_field_in_a_body_text_box_shows_its_pages_number() {
    let page_field = concat!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>9</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
    );
    let boxes = format!("{}{}", inline_vml_box(&p("", page_field)), story_box_drawing(true, NO_INSETS, &p("", page_field)));
    let body = format!("{}{}", p("", &r("", "one")), p("<w:pageBreakBefore/>", &boxes));
    let v = layout(band_docx("<w:p/>", "<w:p/>", &body, ""));
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 2, "fixture: the boxes are on page 2");
    let lines: Vec<PagedLine> = pages[1].elements.iter().filter_map(|e| match e {
        PageElement::Line(l) => Some(l.clone()),
        PageElement::TableRow(_) => None,
    }).collect();
    assert_eq!(inline_box_texts(&lines), ["2"], "the box set in the line");
    let floating: Vec<String> = pages[1].positioned_text_boxes.iter().map(box_label).collect();
    assert_eq!(floating, ["2"], "the floating box");
}

/// A band's floats take their side of the text by `behindDoc` (§20.4.2.3),
/// as the body's do: a header picture behind the text paints before the
/// body's behind it and before any text, one in front of the text after all
/// text, before the body's in front of it.
#[test]
fn band_floats_paint_behind_or_in_front_of_the_text_by_behind_doc() {
    use crate::engine::displaylist::DrawCmd;
    let behind = |s: String| s.replace(r#"behindDoc="0""#, r#"behindDoc="1""#);
    let at = |y: f64| probe_pic("page", &offset_emu(px_emu(600.0)), "page", &offset_emu(px_emu(y)));
    let header = p("", &format!("{}{}{}", behind(at(10.0)), at(200.0), r("", "Headtext")));
    let body = p("", &format!("{}{}{}", behind(at(300.0)), at(400.0), r("", "Bodytext")));
    let v = layout(band_docx(&header, "<w:p/>", &body, ""));
    let ops = page_ops(&v, 0, None);
    let pos = |what: &dyn Fn(&DrawCmd) -> bool, name: &str| ops.iter().position(what).unwrap_or_else(|| panic!("{name} is drawn: {ops:?}"));
    let pic = |key: &'static str, y: f64| move |c: &DrawCmd| matches!(c, DrawCmd::DrawImage { key: k, dy, .. } if k == key && (dy - y).abs() < 0.05);
    let text = |t: &'static str| move |c: &DrawCmd| matches!(c, DrawCmd::FillText { text, .. } if text.replace('\u{200c}', "").contains(t));
    let order = [
        pos(&pic(HEADER_PIC, 10.0), "the header's behind picture"),
        pos(&pic("rId40", 300.0), "the body's behind picture"),
        pos(&text("Headtext"), "the header's text"),
        pos(&text("Bodytext"), "the body's text"),
        pos(&pic(HEADER_PIC, 200.0), "the header's front picture"),
        pos(&pic("rId40", 400.0), "the body's front picture"),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "paint order {order:?}");
}

/// A windowed paint draws a header's float only when the window can see it.
#[test]
fn a_header_float_is_culled_with_the_window() {
    let pic = probe_pic("page", &offset_emu(px_emu(100.0)), "page", &offset_emu(px_emu(20.0)));
    let v = layout(band_docx(&p("", &pic), "<w:p/>", &n_pages(1), ""));
    let window = |y0: f64, y1: f64| crate::cull::Rect { x0: 0.0, y0, x1: 816.0, y1 };
    assert_eq!(picture_draws(&page_ops(&v, 0, Some(&window(0.0, 100.0))), HEADER_PIC).len(), 1, "a window over it draws it");
    assert!(picture_draws(&page_ops(&v, 0, Some(&window(500.0, 1056.0))), HEADER_PIC).is_empty(), "a window below it does not");
}

/// Search finds the text of a header's or footer's floating text box, where
/// the box draws it.
#[test]
fn search_finds_text_in_header_and_footer_text_boxes() {
    let tb = |label: &str| probe_box(label, "margin", &offset_emu(px_emu(100.0)), "page", &offset_emu(px_emu(10.0)));
    let footer = p("", &probe_box("Footbox", "margin", &offset_emu(px_emu(100.0)), "page", &offset_emu(px_emu(1000.0))));
    let v = layout(band_docx(&p("", &tb("Headbox")), &footer, &n_pages(1), ""));
    let page = v.pages.borrow()[0].clone();
    for (needle, y0) in [("Headbox", 10.0), ("Footbox", 1000.0)] {
        let hits = v.collect_search_rects(0, &page, needle, crate::SearchOpts::default());
        assert_eq!(hits.len(), 1, "{needle} is found once");
        // The label is wider than the 48 px box and runs out of it, so the
        // hit's start is what lies in the box.
        let r = hits[0].rects[0];
        assert!(r.x > 148.0 && r.x < 196.0 && r.y > y0 && r.y + r.h < y0 + 48.0,
            "{needle}'s hit starts in its box at (148, {y0}): {:?}", (r.x, r.y, r.w, r.h));
    }
}

/// A link in a header's floating text box can be clicked where the box
/// draws it, and goes to the header part's own target.
#[test]
fn a_link_in_a_header_text_box_is_clickable() {
    let tb = story_box_drawing(true, NO_INSETS, &p("", &link_run("rId9", "Boxlink")))
        .replace(r#"<wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset>"#,
                 r#"<wp:positionH relativeFrom="page"><wp:posOffset>952500</wp:posOffset>"#);
    let v = layout(band_docx(&p("", &tb), "<w:p/>", &n_pages(1), ""));
    let pages = v.pages.borrow();
    let tb = &pages[0].header_floats.text_boxes[0];
    near(tb.x, 100.0, "the box sits 100 px across the page");
    let rects = pages[0].link_rects();
    let r = rects.iter().find(|r| r.target == "url:https://header.example/")
        .unwrap_or_else(|| panic!("the box's link has a rect: {rects:?}"));
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    assert!(r.w > 0.0 && cx > tb.x && cx < tb.x + tb.width_px && cy > tb.y && cy < tb.y + tb.height_px,
        "the link's rect {r:?} lies in the box at ({}, {})", tb.x, tb.y);
}

/// A picture floating in a table cell inside a text box is drawn at its
/// cell, inside the box and clipped to it: in a floating box in the body, in
/// a box set in a body line, and in a floating box in a header. The cell's
/// float is placed box-local, 10 px right of the cell's left edge and 5 px
/// below its top, which here are the box's own (no insets, no cell
/// margins), and moves down with the box's content under a 10 px top inset.
#[test]
fn a_float_in_a_cell_inside_a_text_box_is_drawn() {
    use crate::engine::displaylist::DrawCmd;
    let pic = probe_pic("column", &offset_emu(px_emu(10.0)), "paragraph", &offset_emu(px_emu(5.0)));
    let cell = header_cell_table(2000, &p("", &format!("{pic}{}", r("", "Cell"))));
    let floating = |story: &str| story_box_drawing(true, NO_INSETS, story);
    let top_inset = story_box_drawing(true, r#"lIns="0" tIns="95250" rIns="0" bIns="0""#, &cell);
    // Each case: the document, the picture's key, and its box-local top.
    let body_float = band_docx("<w:p/>", "<w:p/>", &p("", &format!("{}{}", floating(&cell), r("", "Body"))), "");
    let inline = band_docx("<w:p/>", "<w:p/>", &p("", &story_box_drawing(false, NO_INSETS, &cell)), "");
    let header_float = band_docx(&p("", &floating(&cell)), "<w:p/>", &n_pages(1), "");
    let inset = band_docx("<w:p/>", "<w:p/>", &p("", &format!("{top_inset}{}", r("", "Body"))), "");
    for (what, docx, key, local_y) in [
        ("a floating box", body_float, "rId40", 5.0),
        ("a box set in a line", inline, "rId40", 5.0),
        ("a header's floating box", header_float, HEADER_PIC, 5.0),
        ("a box with a top inset", inset, "rId40", 15.0),
    ] {
        let v = layout(docx);
        let (frame, local) = {
            let pages = v.pages.borrow();
            let page = &pages[0];
            if let Some(tb) = page.positioned_text_boxes.first().or(page.header_floats.text_boxes.first()) {
                let ai = tb.floats.images.first().unwrap_or_else(|| panic!("{what}: the cell's picture is placed in the box"));
                ((tb.x, tb.y, tb.width_px, tb.height_px), (ai.x, ai.y))
            } else {
                let line = page.elements.iter().find_map(|e| match e { PageElement::Line(l) => Some(l), _ => None }).expect("a body line");
                let items = &line.segments[0].items;
                let at = items.iter().position(|i| i.text_box.is_some()).expect("the box in the line");
                let x = line.segments[0].x_start + items[..at].iter().map(|i| i.width).sum::<f64>();
                let tb = items[at].text_box.as_ref().expect("the box");
                let ai = tb.floats.images.first().unwrap_or_else(|| panic!("{what}: the cell's picture is placed in the box"));
                (tb.painted_frame(x, line.baseline_y - line.line_height), (ai.x, ai.y))
            }
        };
        near(local.0, 10.0, &format!("{what}: box-local x"));
        near(local.1, local_y, &format!("{what}: box-local y"));
        // The picture is drawn once, at its own 48 px size: the box's
        // drawing does not take the picture in its content for its own.
        let ops = page_ops(&v, 0, None);
        let draws: Vec<usize> = ops.iter().enumerate()
            .filter(|(_, c)| matches!(c, DrawCmd::DrawImage { key: k, .. } if k == key)).map(|(i, _)| i).collect();
        let [at] = draws[..] else { panic!("{what}: the picture is drawn once: {ops:?}") };
        let DrawCmd::DrawImage { dw, .. } = &ops[at] else { unreachable!() };
        near(*dw, 48.0, &format!("{what}: drawn width"));
        let DrawCmd::DrawImage { dx, dy, .. } = &ops[at] else { unreachable!() };
        near(*dx, frame.0 + 10.0, &format!("{what}: drawn x"));
        near(*dy, frame.1 + local_y, &format!("{what}: drawn y"));
        // Inside the box's clip: after its clip rectangle, which no restore
        // has closed yet.
        let clip = ops[..at].iter().rposition(|c| matches!(c, DrawCmd::Rect { x, y, w, h }
            if (x - frame.0).abs() < 0.05 && (y - frame.1).abs() < 0.05 && (w - frame.2).abs() < 0.05 && (h - frame.3).abs() < 0.05))
            .unwrap_or_else(|| panic!("{what}: the box clips its content"));
        let depth = ops[clip..at].iter().fold(0i32, |d, c| match c {
            DrawCmd::Save => d + 1,
            DrawCmd::Restore => d - 1,
            _ => d,
        });
        assert!(depth >= 0, "{what}: drawn inside the box's clip (depth {depth})");
    }
}

// ─── Body text around header and footer floats (§20.4.2.17) ─────────────────
//
// Measured in Word 16.109 by page counts: the body's text wraps around a
// header's or footer's wrapping float exactly as it wraps around a body float
// of the same geometry and wrap mode, `behindDoc` or not, and a `wrapNone`
// float keeps nothing out. That holds only on the pages that use the header
// or footer holding the float (`w:titlePg` measured), and only in the column
// the float overlaps. A wrapping float on its header paragraph's `paragraph`
// or `line` base is not held at the band's top, as a body float is held at
// the body's: it sits where its offset puts it, above the page top included.
//
// The body is `ruled_lines`, exact 16 px lines with no space around them, so
// the line `k` lines into a page's body band tops at 96 + 16k.

/// A paragraph of `n` exact 16 px lines, `{tag}0` to `{tag}{n-1}`, with `ppr`
/// added to its properties, no space around it and no widow control.
fn ruled_lines(tag: &str, n: usize, ppr: &str) -> String {
    let text: Vec<String> = (0..n).map(|i| format!("<w:t>{tag}{i}</w:t>")).collect();
    format!(
        r#"<w:p><w:pPr>{ppr}<w:widowControl w:val="0"/><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="exact"/></w:pPr><w:r>{}</w:r></w:p>"#,
        text.join("<w:br/>")
    )
}

/// Three pages of eight ruled lines, `L0` to `L7` on each.
fn three_ruled_pages() -> String {
    (0..3).map(|i| ruled_lines("L", 8, if i == 0 { "" } else { "<w:pageBreakBefore/>" })).collect()
}

/// A header paragraph holding a picture 400 × 88 px at the margin's left
/// edge and the body's top, wrapping as `wrap`: it covers x 48..448 and the
/// first six ruled lines, y 96..192.
fn header_slab(wrap: &str) -> String {
    p("", &sized_pic("margin", 0.0, "page", 96.0, 400.0, 88.0, wrap))
}

const BESIDE_SLAB: [&str; 6] = ["L0", "L1", "L2", "L3", "L4", "L5"];

/// Each body line on `page`: its text, and the x its first segment starts at.
fn line_starts(page: &PageLayout) -> Vec<(String, f64)> {
    page.elements.iter().filter_map(|e| match e {
        PageElement::Line(l) => Some((line_text(l).trim().to_owned(), l.segments.first().map_or(l.content_left, |s| s.x_start))),
        PageElement::TableRow(_) => None,
    }).collect()
}

/// Assert that the lines of `page` named in `narrowed` start at or right of
/// `edge`, and every other one at `left`.
fn assert_narrowed(page: &PageLayout, narrowed: &[&str], edge: f64, left: f64, what: &str) {
    let lines = line_starts(page);
    assert!(!lines.is_empty(), "{what}: the page has lines");
    for (text, x) in &lines {
        if narrowed.contains(&text.as_str()) {
            assert!(*x >= edge - 0.5, "{what}: {text} starts at x{x:.2}, under the float, which ends at x{edge:.2}: {lines:?}");
        } else {
            near(*x, left, &format!("{what}: {text} is clear of the float ({lines:?})"));
        }
    }
}

/// Every body line's text, baseline and segment starts, to compare layouts.
fn body_geometry(v: &Viewer) -> Vec<String> {
    body_lines(v).iter().map(|l| {
        let xs: Vec<f64> = l.segments.iter().map(|s| s.x_start).collect();
        format!("{} {:?} {xs:?}", line_text(l), l.baseline_y)
    }).collect()
}

/// A header's picture that wraps keeps the body's text out of its box on
/// every page that uses the header, whether it is in front of the text or
/// behind it.
#[test]
fn body_text_wraps_around_a_wrapping_header_float_on_every_page() {
    let behind = |s: String| s.replace(r#"behindDoc="0""#, r#"behindDoc="1""#);
    for (what, header) in [("in front of the text", header_slab(WRAP_RIGHT)), ("behind the text", behind(header_slab(WRAP_RIGHT)))] {
        let v = layout(band_docx(&header, "<w:p/>", &three_ruled_pages(), ""));
        let pages = v.pages.borrow();
        assert_eq!(pages.len(), 3, "{what}: one page per paragraph");
        for (i, page) in pages.iter().enumerate() {
            assert_eq!(page.header_floats.images.len(), 1, "{what}, page {i}: the header's picture is placed");
            assert_narrowed(page, &BESIDE_SLAB, 448.0, 48.0, &format!("{what}, page {i}"));
        }
    }
}

/// A header or footer picture keeps no text out when it does not wrap, or
/// when it wraps but stays out of the body: in the top or bottom margin
/// (measured in Word), or in a side margin beside the column, even with the
/// text on its far side only. The body lays out as it does with no picture
/// at all. Its last paragraph, `B`, keeps widow control and straddles the
/// page break: `B4` moves on with `B5`, which only the plain route does, so
/// a picture in the bottom margin must not send it down the float route.
#[test]
fn a_band_float_that_keeps_no_text_out_moves_no_body_text() {
    let square = r#"<wp:wrapSquare wrapText="bothSides"/>"#;
    let pic = |h_off: f64, v_off: f64, w: f64, h: f64, wrap: &str| p("", &sized_pic("page", h_off, "page", v_off, w, h, wrap));
    let widowed = ruled_lines("B", 6, "").replace(r#"<w:widowControl w:val="0"/>"#, "<w:widowControl/>");
    let body = format!("{}{widowed}", ruled_lines("A", 50, ""));
    let bare = layout(band_docx("<w:p/>", "<w:p/>", &body, ""));
    {
        let pages = bare.pages.borrow();
        let firsts: Vec<String> = pages.iter().map(|pg| line_starts(pg)[0].0.clone()).collect();
        assert_eq!(firsts, ["A0", "B4"], "fixture: widow control moves B4 on with B5");
    }
    for (what, header, footer) in [
        ("not wrapping, over the body", header_slab("<wp:wrapNone/>"), "<w:p/>".to_owned()),
        ("in the top margin", pic(48.0, 10.0, 400.0, 50.0, square), "<w:p/>".to_owned()),
        ("in the bottom margin", "<w:p/>".to_owned(), pic(48.0, 990.0, 400.0, 50.0, square)),
        ("in the left margin, text on its left", pic(0.0, 96.0, 40.0, 200.0, r#"<wp:wrapSquare wrapText="left"/>"#), "<w:p/>".to_owned()),
        ("in the right margin, text on its right", pic(630.0, 96.0, 150.0, 200.0, WRAP_RIGHT), "<w:p/>".to_owned()),
    ] {
        let v = layout(band_docx(&header, &footer, &body, ""));
        let pages = v.pages.borrow();
        assert_eq!(pages[0].header_floats.images.len() + pages[0].footer_floats.images.len(), 1, "{what}: the picture is placed");
        drop(pages);
        assert_eq!(body_geometry(&v), body_geometry(&bare), "{what}");
    }
}

/// `docx`, a `band_docx`, with a first-page header holding `header`, whose
/// part gives `probe_pic`'s picture as its own `rId40`.
fn with_first_header(docx: Vec<u8>, header: &str) -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let docx = unzip_replace(
        docx,
        "word/document.xml",
        r#"<w:headerReference w:type="default" r:id="rId2"/>"#,
        r#"<w:headerReference w:type="default" r:id="rId2"/><w:headerReference w:type="first" r:id="rId5"/>"#,
    );
    let docx = unzip_replace(docx, "word/_rels/document.xml.rels", "</Relationships>", &format!(
        r#"<Relationship Id="rId5" Type="{REL}/header" Target="header2.xml"/></Relationships>"#));
    let docx = unzip_replace(docx, "[Content_Types].xml", "</Types>",
        r#"<Override PartName="/word/header2.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#);
    let docx = unzip_add(docx, "word/header2.xml", format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr {W_NS} {R_NS} {DML_NS}>{header}</w:hdr>"#));
    unzip_add(docx, "word/_rels/header2.xml.rels", format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId40" Type="{REL}/image" Target="media/pic.png"/></Relationships>"#))
}

/// Under `w:titlePg` (§17.10.6) a float in the first-page header wraps the
/// first page's text alone, and one in the default header every page but the
/// first.
#[test]
fn a_header_float_wraps_only_the_pages_that_use_its_header() {
    let first = layout(with_first_header(
        band_docx("<w:p/>", "<w:p/>", &three_ruled_pages(), "<w:titlePg/>"),
        &header_slab(WRAP_RIGHT),
    ));
    let default = layout(band_docx(&header_slab(WRAP_RIGHT), "<w:p/>", &three_ruled_pages(), "<w:titlePg/>"));
    for (what, v, wrapped) in [("first-page header", &first, [true, false, false]), ("default header", &default, [false, true, true])] {
        let pages = v.pages.borrow();
        assert_eq!(pages.len(), 3, "{what}: one page per paragraph");
        for (i, page) in pages.iter().enumerate() {
            let narrowed: &[&str] = if wrapped[i] { &BESIDE_SLAB } else { &[] };
            assert_eq!(page.header_floats.images.len(), usize::from(wrapped[i]), "{what}, page {i}: the picture");
            assert_narrowed(page, narrowed, 448.0, 48.0, &format!("{what}, page {i}"));
        }
    }
}

/// Two equal columns, 264 px wide at 48 and 360, holding `header` and 63
/// ruled lines: fifty-five fill the first column, so `N55` opens the second.
fn two_column_band_doc(header: &str) -> Viewer {
    let docx = band_docx(header, "<w:p/>", &ruled_lines("N", 63, ""), "");
    layout(unzip_replace(docx, "word/document.xml", r#"<w:cols w:num="1"/>"#, r#"<w:cols w:num="2" w:space="720"/>"#))
}

/// A header float over one column of two keeps text out of that column only
/// (measured in Word), and still does once the text has moved on to it. The
/// picture, 150 px wide, covers the second column's left side, x 360..510,
/// and the body's top, y 96..184, so `N55` to `N60` sit beside it.
#[test]
fn a_header_float_wraps_only_the_column_it_overlaps() {
    let v = two_column_band_doc(&p("", &sized_pic("page", 360.0, "page", 96.0, 150.0, 88.0, r#"<wp:wrapSquare wrapText="bothSides"/>"#)));
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 1, "two columns hold the 63 lines");
    let lines = line_starts(&pages[0]);
    assert_eq!(lines.len(), 63);
    for (text, x) in &lines {
        let k: usize = text[1..].parse().expect("a ruled line");
        if k < 55 {
            near(*x, 48.0, &format!("{text}, in the first column, is clear of the float"));
        } else if k <= 60 {
            assert!(*x >= 510.0 - 0.5, "{text} starts at x{x:.2}, under the float: {lines:?}");
        } else {
            near(*x, 360.0, &format!("{text}, below the float, is at the second column's left"));
        }
    }
}

/// A top-and-bottom header float over one column pushes that column's text
/// below it, across the column's full width, and leaves the other column
/// alone (inferred from the square wrap measured in Word).
#[test]
fn a_top_and_bottom_header_float_pushes_only_the_column_it_overlaps() {
    let pushed = two_column_band_doc(&p("", &sized_pic("page", 400.0, "page", 96.0, 100.0, 88.0, "<wp:wrapTopAndBottom/>")));
    let bare = two_column_band_doc("<w:p/>");
    let (pushed, bare) = (body_lines(&pushed), body_lines(&bare));
    assert_eq!(pushed.len(), 63);
    for (a, b) in pushed.iter().zip(&bare) {
        let text = line_text(a).trim().to_owned();
        let k: usize = text[1..].parse().expect("a ruled line");
        near(a.segments[0].x_start, b.segments[0].x_start, &format!("{text} spans its column"));
        let drop = if k < 55 { 0.0 } else { 88.0 };
        near(a.baseline_y - b.baseline_y, drop, &format!("{text}: below the float in the second column only"));
    }
}

/// A footer's wrapping float that reaches up into the body narrows the lines
/// it overlaps: from 900 down, `L50` (896..912) to `L54` (960..976), the last
/// line above the body's bottom at 979.2. The next page's lines are clear.
#[test]
fn a_footer_float_narrows_the_body_lines_it_reaches() {
    let footer = p("", &sized_pic("margin", 0.0, "page", 900.0, 400.0, 100.0, WRAP_RIGHT));
    let v = layout(band_docx("<w:p/>", &footer, &ruled_lines("L", 60, ""), ""));
    let pages = v.pages.borrow();
    assert_eq!(pages.len(), 2, "55 lines fill the first page");
    assert_eq!(pages[0].footer_floats.images.len(), 1, "the footer's picture is placed");
    assert_narrowed(&pages[0], &["L50", "L51", "L52", "L53", "L54"], 448.0, 48.0, "page 1");
    assert_narrowed(&pages[1], &[], 448.0, 48.0, "page 2");
}

/// A header float wrapping top and bottom pushes the body's text below it,
/// with no text beside it.
#[test]
fn a_top_and_bottom_header_float_pushes_the_body_below_it() {
    let header = p("", &sized_pic("margin", 0.0, "page", 96.0, 200.0, 40.0, "<wp:wrapTopAndBottom/>"));
    let pushed = layout(band_docx(&header, "<w:p/>", &ruled_lines("L", 8, ""), ""));
    let bare = layout(band_docx("<w:p/>", "<w:p/>", &ruled_lines("L", 8, ""), ""));
    let (pushed, bare) = (body_lines(&pushed), body_lines(&bare));
    assert_eq!(pushed.len(), 8);
    for (a, b) in pushed.iter().zip(&bare) {
        near(a.baseline_y - b.baseline_y, 40.0, &format!("{} sits below the picture", line_text(a)));
        near(a.segments[0].x_start, 48.0, &format!("{} spans the column", line_text(a)));
    }
}

/// A header float that wraps and measures from its paragraph or its line is
/// not held at the header's top: 50 pt up from the paragraph at 48 puts it at
/// -18.67, above the page. An 88 px one then ends at 69.33, above the body,
/// and keeps no text out; a 150 px one ends at 131.33 and narrows `L0` to
/// `L2` (96..144). Held at the header's top, both would reach the body.
#[test]
fn a_wrapping_header_float_on_its_paragraph_is_not_held() {
    const UP: f64 = -50.0 * 96.0 / 72.0;
    for v_rel in ["paragraph", "line"] {
        for (height, narrowed) in [(88.0, &[][..]), (150.0, &["L0", "L1", "L2"][..])] {
            let header = p("", &sized_pic("margin", 0.0, v_rel, UP, 400.0, height, WRAP_RIGHT));
            let v = layout(band_docx(&header, "<w:p/>", &ruled_lines("L", 8, ""), ""));
            let pages = v.pages.borrow();
            let what = format!("{height} px on `{v_rel}`");
            near(pages[0].header_floats.images[0].y, 48.0 + UP, &format!("{what}: where its offset puts it"));
            assert_narrowed(&pages[0], narrowed, 448.0, 48.0, &what);
        }
    }
}

/// Declared: a header float that leaves no room for the body's text on an
/// empty page is ignored for that page, and the text runs under it. It would
/// leave no room on any page using the header, so the text would otherwise
/// move on page after page, off the bottom of each.
#[test]
fn a_header_float_over_the_whole_body_leaves_the_text_under_it_declared() {
    let header = p("", &sized_pic("page", 0.0, "page", 0.0, 816.0, 1056.0, "<wp:wrapTopAndBottom/>"));
    let body = [ruled_lines("A", 3, ""), ruled_lines("B", 3, ""), ruled_lines("C", 3, "")].concat();
    let covered = layout(band_docx(&header, "<w:p/>", &body, ""));
    let bare = layout(band_docx("<w:p/>", "<w:p/>", &body, ""));
    assert_eq!(covered.pages.borrow().len(), 1, "the text stays on one page");
    assert_eq!(body_geometry(&covered), body_geometry(&bare), "laid out as if the float were absent");
}

/// Restartability: a page re-entered from its checkpoint wraps around the
/// header's float again. One paragraph runs from the first page's top over two
/// page breaks beside the float on each page, so its pages start mid-paragraph
/// through the float-aware path.
#[test]
fn restart_header_float_wraps_body() {
    let body = format!("{}{}", p("", &r("", &filler(0, 110))), p("", &r("", &filler(1, 20))));
    let docx = band_docx(&header_slab(WRAP_RIGHT), "<w:p/>", &body, "");
    let (log, skipped) = assert_restartable("restart_header_float_wraps_body", docx);
    assert_eq!(skipped, 0);
    assert!(log.iter().filter(|(pi, _)| *pi > 0).count() >= 2, "the fixture spans three pages or more");
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::ParaItems { src: super::ParaItemsSrc::FloatAware, .. })),
        "the fixture must re-enter a page mid-paragraph through the float-aware path"
    );
}

/// Restartability with a fixpoint rollback on a page that carries a header
/// float: a body float on `margin` pins page 2's top above its anchor, which
/// rolls page 2 back, while the header's float, low on the right, narrows
/// lines on every page. The re-laid page must wrap around both.
#[test]
fn restart_header_float_with_a_page_float_rollback() {
    let header = p("", &sized_pic("page", 448.0, "page", 600.0, 176.0, 88.0, r#"<wp:wrapSquare wrapText="left"/>"#));
    let body = format!(
        "{}{}{}",
        p("", &r("", &format!("{} ENDLONGPARA.", filler(0, 55)))),
        p("", &r("", "Between-marker paragraph on page two.")),
        format!("<w:p>{}{}</w:p>", w62_anchor_textbox(2, "margin", 1_828_800, 2_743_200), r("", "Anchor paragraph text.")),
    );
    let docx = band_docx(&header, "<w:p/>", &body, "");
    let v = layout(docx.clone());
    assert!(v.layout_stats().pages_relaid >= 1, "page 2 must roll back");
    assert!(!v.rollback_log.borrow().is_empty(), "a rollback re-entered a checkpoint");
    for (i, page) in v.pages.borrow().iter().enumerate() {
        let beside = page.elements.iter().filter_map(|e| match e {
            PageElement::Line(l) if l.baseline_y > 600.0 && l.baseline_y < 688.0 => Some(l),
            _ => None,
        });
        for l in beside {
            // A segment's ink ends at its last item's content; a trailing
            // space may hang past the float's edge.
            let ink_end = |s: &crate::wml::linebreak::LineSegment| match s.items.split_last() {
                Some((last, rest)) => s.x_start + rest.iter().map(|i| i.width).sum::<f64>() + last.content_width,
                None => s.x_start,
            };
            let right = l.segments.iter().map(ink_end).fold(0.0, f64::max);
            assert!(right <= 448.0 + 0.5, "page {i}: {} ends at x{right:.2}, under the header's float", line_text(l));
        }
    }
    let (_, skipped) = assert_restartable("restart_header_float_with_a_page_float_rollback", docx);
    assert_eq!(skipped, 0);
}

// ─── Running heads (STYLEREF in a header or footer, §17.16.5.59) ────────────
//
// Which paragraph a running head shows was measured in Word: the first
// paragraph of the style on the page (the last with `\l`), else the last one
// before the page, else the first one after it; the argument names the
// style by its name, ignoring case, and `1` names heading 1.

/// Normal, a "heading 1" paragraph style (id Heading1), a custom paragraph
/// style named "Chapter Title" (id MyHead) and a character style.
fn rh_styles() -> String {
    format!(
        r#"{HF_STYLES_NO_HEADER}
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/></w:style>
<w:style w:type="paragraph" w:styleId="MyHead"><w:name w:val="Chapter Title"/><w:basedOn w:val="Normal"/></w:style>
<w:style w:type="character" w:styleId="Strong"><w:name w:val="Strong"/><w:rPr><w:b/></w:rPr></w:style>"#
    )
}

/// A complex STYLEREF field whose stored result is `cached` (already runs).
fn styleref_runs(args: &str, cached: &str) -> String {
    format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> STYLEREF {args} \* MERGEFORMAT </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{cached}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#
    )
}

/// [`styleref_runs`] with a one-run stored result.
fn styleref(args: &str, cached: &str) -> String {
    styleref_runs(args, &r("", cached))
}

/// A paragraph of `style` holding `text`, starting a page when `new_page`.
fn styled(style: &str, text: &str, new_page: bool) -> String {
    let brk = if new_page { "<w:pageBreakBefore/>" } else { "" };
    p(&format!(r#"<w:pStyle w:val="{style}"/>{brk}"#), &r("", text))
}

fn heading(text: &str, new_page: bool) -> String {
    styled("Heading1", text, new_page)
}

fn plain(text: &str, new_page: bool) -> String {
    p(if new_page { "<w:pageBreakBefore/>" } else { "" }, &r("", text))
}

/// Each page's header (`header`) or footer lines, as text.
fn band_texts(v: &Viewer, header: bool) -> Vec<Vec<String>> {
    v.pages.borrow().iter().map(|page| page.band(header).0.iter().map(|l| line_text(l).trim_end().to_owned()).collect()).collect()
}

/// A header STYLEREF shows the first heading on each page, even one under
/// text of the previous heading's section, and a page with no heading shows
/// the last one before it, never the stored result. The page draws it.
#[test]
fn a_running_head_shows_the_first_heading_on_its_page() {
    let header = p("", &styleref(r#""heading 1""#, "Cached"));
    let body = [heading("Alpha", false), plain("One", false), plain("Two", true), heading("Beta", false), plain("Three", true)].concat();
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true), [["Alpha"], ["Beta"], ["Beta"]]);
    use crate::engine::displaylist::DrawCmd;
    let drawn: String = page_ops(&v, 1, None).iter().filter_map(|c| match c {
        DrawCmd::FillText { text, .. } => Some(text.replace('\u{200c}', "")),
        _ => None,
    }).collect();
    assert!(drawn.contains("Beta") && !drawn.contains("Cached"), "page 2 draws its running head: {drawn:?}");
}

/// With `\l` the head is the last heading on the page; on a page with none,
/// the last one before it, as without the switch.
#[test]
fn a_running_head_with_l_shows_the_last_heading_on_its_page() {
    let header = [p("", &styleref(r#""heading 1""#, "Cached")), p("", &styleref(r#""heading 1" \l"#, "Cached"))].concat();
    let body = [
        heading("A", false), heading("B", false), plain("x", false),
        plain("y", true),
        plain("z", true), heading("C", false), heading("D", false),
    ].concat();
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true), [["A", "B"], ["B", "B"], ["C", "D"]]);
}

/// A page before the first heading shows the first heading after it, even
/// two pages on, with or without `\l`.
#[test]
fn a_page_before_the_first_heading_shows_the_next_one() {
    let header = [p("", &styleref(r#""heading 1""#, "Cached")), p("", &styleref(r#""heading 1" \l"#, "Cached"))].concat();
    let body = [plain("Front", false), plain("More", true), heading("Gamma", true), plain("End", true)].concat();
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true), vec![vec!["Gamma", "Gamma"]; 4]);
}

/// A simple field in a footer's table cell is a running head too, and a
/// heading in a body table cell counts.
#[test]
fn a_footer_cell_running_head_finds_a_heading_in_a_table() {
    let field = r#"<w:p><w:fldSimple w:instr=" STYLEREF &quot;heading 1&quot; \* MERGEFORMAT "><w:r><w:t>Cached</w:t></w:r></w:fldSimple></w:p>"#;
    let footer = header_cell_table(9360, field);
    let body = [header_cell_table(9360, &heading("Cellhead", false)), heading("Bodyhead", true)].concat();
    let v = layout(hf_docx(&rh_styles(), "<w:p/>", &footer, &body));
    let cells: Vec<String> = v.pages.borrow().iter()
        .map(|page| page.footer_rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.lines).map(line_text).collect())
        .collect();
    assert_eq!(cells, ["Cellhead", "Bodyhead"]);
}

/// A running head whose stored result already reads as the page's text keeps
/// its runs and their formatting; one that changes takes the first run's.
#[test]
fn an_unchanged_running_head_keeps_its_runs() {
    let cached = [r(r#"<w:sz w:val="20"/>"#, "Alp"), r(r#"<w:sz w:val="28"/>"#, "ha")].concat();
    let header = p("", &styleref_runs(r#""heading 1""#, &cached));
    let footer = format!(r#"<w:p><w:fldSimple w:instr=" STYLEREF &quot;heading 1&quot; ">{cached}</w:fldSimple></w:p>"#);
    let body = [heading("Alpha", false), heading("Beta", true)].concat();
    let v = layout(hf_docx(&rh_styles(), &header, &footer, &body));
    let pages = v.pages.borrow();
    for header in [true, false] {
        let runs = |page: &PageLayout| -> Vec<(String, f64)> {
            page.band(header).0.iter().flat_map(|l| &l.segments).flat_map(|s| &s.items)
                .filter(|i| !i.text.is_empty()).map(|i| (i.text.clone(), i.style.font_pt)).collect()
        };
        assert_eq!(runs(&pages[0]), [("Alp".to_owned(), 10.0), ("ha".to_owned(), 14.0)], "header {header}: page 1 keeps the stored runs");
        assert_eq!(runs(&pages[1]), [("Beta".to_owned(), 10.0)], "header {header}: page 2 shows Beta in the first run's size");
    }
}

/// The argument names a paragraph style by its name, ignoring case, or by a
/// number for that heading level; a `\*` case word sets the head's case. A
/// name ending in a capital sigma matches itself: both sides are lowered by
/// one rule, so the argument's final sigma is not lowered apart.
#[test]
fn a_running_head_names_its_style_by_name_or_heading_level() {
    let styles = format!(r#"{}
<w:style w:type="paragraph" w:styleId="Greek"><w:name w:val="ΘΈΜΑΣ"/></w:style>"#, rh_styles());
    let header = [
        p("", &styleref(r#""Heading 1""#, "Cached")),
        p("", &styleref(r#""chapter title""#, "Cached")),
        p("", &styleref("1", "Cached")),
        p("", &styleref(r#""heading 1" \* Upper"#, "Cached")),
        p("", &styleref("ΘΈΜΑΣ", "Cached")),
    ].concat();
    let body = [heading("Headtext", false), styled("MyHead", "Chaptext", false), styled("Greek", "Greektext", false)].concat();
    let v = layout(hf_docx(&styles, &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true), [["Headtext", "Chaptext", "Headtext", "HEADTEXT", "Greektext"]]);
}

/// What the running head does not evaluate keeps its stored result: a style
/// named by its id, a localized name an English Word does not know, a style
/// that is absent or has no paragraph, a character style, a field asking for
/// a paragraph number, a locked field; and a STYLEREF in the body.
#[test]
fn a_running_head_that_names_no_paragraph_keeps_its_stored_result() {
    let styles = format!(r#"{}
<w:style w:type="paragraph" w:styleId="berschrift1"><w:name w:val="heading 2"/></w:style>
<w:style w:type="paragraph" w:styleId="Unused"><w:name w:val="Unused"/></w:style>"#, rh_styles());
    let locked = styleref(r#""heading 1""#, "Locked").replacen(r#"w:fldCharType="begin""#, r#"w:fldCharType="begin" w:fldLock="1""#, 1);
    let header = [
        p("", &styleref("MyHead", "By id")),
        p("", &styleref(r#""Überschrift 2""#, "Localized")),
        p("", &styleref(r#""Centered Heading""#, "Absent")),
        p("", &styleref("Unused", "No paragraph")),
        p("", &styleref("Strong", "Character")),
        p("", &styleref(r#""heading 1" \n"#, "Numbered")),
        p("", &locked),
    ].concat();
    let footer = r#"<w:p><w:fldSimple w:instr=" STYLEREF &quot;heading 1&quot; " w:fldLock="true"><w:r><w:t>Locked simple</w:t></w:r></w:fldSimple></w:p>"#;
    // "Misused" names the character style as its paragraph style: still no
    // running head.
    let body = [
        heading("Headtext", false), styled("MyHead", "Chaptext", false), styled("berschrift1", "Second", false),
        styled("Strong", "Misused", false),
        p("", &format!("{}{}", r(r#"<w:rStyle w:val="Strong"/>"#, "Bold"), styleref(r#""heading 1""#, "Body cached"))),
    ].concat();
    let v = layout(hf_docx(&styles, &header, footer, &body));
    assert_eq!(band_texts(&v, true), [["By id", "Localized", "Absent", "No paragraph", "Character", "Numbered", "Locked"]]);
    assert_eq!(band_texts(&v, false), [["Locked simple"]]);
    assert!(body_lines(&v).iter().any(|l| line_text(l).contains("Body cached")), "a body STYLEREF keeps its stored result");
}

/// The header is laid out for each page with the page's running head, so a
/// right tab stop puts the head's right edge on the margin whatever its
/// length, beside the page's number.
#[test]
fn a_running_head_on_a_right_tab_stays_on_the_margin() {
    let header = p(
        r#"<w:tabs><w:tab w:val="right" w:pos="9360"/></w:tabs>"#,
        &format!(r#"{}{}<w:r><w:tab/></w:r>{}"#, r("", "Page "), complex_field("PAGE"), styleref(r#""heading 1""#, "Cached")),
    );
    let body = [heading("A", false), heading("A much longer chapter title", true)].concat();
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true), [["Page 1\tA"], ["Page 2\tA much longer chapter title"]]);
    for page in v.pages.borrow().iter() {
        let seg = page.header_lines[0].segments.last().expect("a segment");
        let right = seg.x_start + seg.items.iter().map(|i| i.width).sum::<f64>();
        assert!((right - 720.0).abs() < 0.5, "page {}: right edge {right}, margin at 720", page.page_number);
    }
}

/// A line break in the heading breaks the running head's line, as Word keeps it.
#[test]
fn a_line_break_in_the_heading_breaks_the_running_head() {
    let header = p("", &styleref(r#""heading 1""#, "Cached"));
    let body = p(r#"<w:pStyle w:val="Heading1"/>"#, r#"<w:r><w:t>One</w:t><w:br/><w:t>Two</w:t></w:r>"#);
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true), [["One", "Two"]]);
}

// ─── Running heads: the band's height, page by page ─────────────────────────
//
// Measured in Word (page counts): a band is laid out from the page's running
// head, so the head's own height pushes the body, page by page, in both
// directions; a page whose tall head pushes its heading on keeps the tall
// height and does not take the room back.
//
// The bands below use `hf_docx`'s Letter page: the header starts 48 px from
// the top and the body 96 px, so a band taller than 48 px pushes the body.

/// A header or footer paragraph 48 px wide (a right indent of 8640 twips in
/// the 9360-twip text width), so each three-letter word of a running head
/// takes a line of its own, as in the Word measurements.
fn narrow(runs: &str) -> String {
    p(r#"<w:ind w:right="8640"/>"#, runs)
}

/// Six words: one line of body text, six lines of a [`narrow`] band.
const TALL_HEAD: &str = "mmm mmm mmm mmm mmm mmm";

/// The top and the height of a page's body band, as its frame records them.
fn body_band(page: &PageLayout) -> (f64, f64) {
    let frame = page.band_frame.expect("a page with a band frame");
    (frame.body_top, frame.body_height)
}

/// The height of a page's header (`header`) or footer lines.
fn band_height(page: &PageLayout, header: bool) -> f64 {
    page.band(header).0.iter().map(|l| l.line_height).sum()
}

/// A page's body lines.
fn page_lines(page: &PageLayout) -> Vec<&PagedLine> {
    page.elements.iter().filter_map(|e| match e {
        PageElement::Line(l) => Some(l),
        PageElement::TableRow(_) => None,
    }).collect()
}

/// Where a page's last body line ends, for a page whose lines all share one
/// ascent and whose first line sits at the top of its body band.
fn last_line_bottom(page: &PageLayout) -> f64 {
    let lines = page_lines(page);
    let (first, last) = (lines[0], lines[lines.len() - 1]);
    let ascent = first.baseline_y - body_band(page).0;
    last.baseline_y - ascent + last.line_height
}

/// Every page's text ends inside its body band.
fn assert_text_ends_in_its_band(pages: &[PageLayout]) {
    for (i, page) in pages.iter().enumerate() {
        let (top, height) = body_band(page);
        let bottom = last_line_bottom(page);
        assert!(bottom <= top + height + 0.01, "page {}: the text ends at {bottom:.2}, past the body's bottom {:.2}", i + 1, top + height);
    }
}

/// A running head that takes more lines than its stored result pushes the
/// body down on its own page, below the band; a page whose head fits the
/// gap keeps the margin.
#[test]
fn a_taller_running_head_moves_the_body_down_on_its_page() {
    let header = narrow(&styleref(r#""heading 1""#, "Short"));
    let body = [
        heading("Short", false), plain("Body one", false),
        heading(TALL_HEAD, true), plain("Body two", false),
        heading("Again", true), plain("Body three", false),
    ].concat();
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true)[1].len(), 6, "page 2's running head takes six lines");
    let pages = v.pages.borrow();
    let tall = band_height(&pages[1], true);
    assert!(tall > 48.0 + 10.0, "page 2's band outgrows the gap: {tall:.2}");
    near(body_band(&pages[0]).0, 96.0, "page 1's body starts at the margin");
    near(body_band(&pages[1]).0, 48.0 + tall, "page 2's body starts below its band");
    near(body_band(&pages[2]).0, 96.0, "page 3's body starts at the margin");
    let first = |page: &PageLayout| page_lines(page)[0].baseline_y;
    near(first(&pages[1]) - first(&pages[0]), tall - 48.0, "page 2's text moves down with its band");
    near(first(&pages[2]), first(&pages[0]), "page 3's text stays");
}

/// Page 1 shows its first heading, "Short", over a tall heading and a long
/// paragraph that runs on; every later page opens in that paragraph and shows
/// the tall heading, the last before it.
fn mid_paragraph_heads_docx() -> Vec<u8> {
    let header = narrow(&styleref(r#""heading 1""#, "Short"));
    let body = [heading("Short", false), plain("One", false), heading(TALL_HEAD, false), plain(&filler(0, 100), false)].concat();
    hf_docx(&rh_styles(), &header, "<w:p/>", &body)
}

/// A page that opens in the middle of a paragraph and whose running head
/// grows holds fewer lines: its text still ends at its body's bottom.
#[test]
fn a_grown_running_head_shortens_a_page_that_opens_mid_paragraph() {
    let v = layout(mid_paragraph_heads_docx());
    let heads = band_texts(&v, true);
    let pages = v.pages.borrow();
    assert!(pages.len() >= 3, "the paragraph runs over two pages or more");
    assert_eq!(heads[0], ["Short"]);
    assert_eq!(heads[1].len(), 6, "page 2 shows the tall heading");
    near(body_band(&pages[0]).0, 96.0, "page 1's body starts at the margin");
    near(body_band(&pages[1]).0, 48.0 + band_height(&pages[1], true), "page 2's body starts below its band");
    assert_text_ends_in_its_band(&pages);
    assert!(page_lines(&pages[1]).len() < page_lines(&pages[0]).len(), "page 2 holds fewer lines than page 1");
}

/// Restartability: a page re-entered from its checkpoint shows the running
/// head of the pages before it (page 2 shows the last heading of page 1, not
/// the first), and settles to the same height.
#[test]
fn restart_running_head_grows_a_mid_paragraph_page() {
    let docx = mid_paragraph_heads_docx();
    let v = layout(docx.clone());
    assert!(v.layout_stats().pages_relaid >= 1, "a page rolls back for its running head");
    assert!(!v.rollback_log.borrow().is_empty(), "a rollback re-entered a checkpoint");
    let (log, skipped) = assert_restartable("restart_running_head_grows_a_mid_paragraph_page", docx);
    assert_eq!(skipped, 0);
    assert!(
        log_has(&log, |r| matches!(r, super::ResumeAt::ParaLines { .. })),
        "a page must be re-entered mid-paragraph"
    );
}

/// Page 2 is filled with one-line paragraphs so that a heading ends it under
/// a short running head; the heading's own head is tall, and leaves no room
/// for it.
fn pushed_heading_docx() -> Vec<u8> {
    let header = narrow(&styleref(r#""heading 1""#, "A"));
    let probe = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &plain("x", false)));
    let line = page_lines(&probe.pages.borrow()[0])[0].line_height;
    // The heading is the last line that fits the 864 px body band with a
    // line to spare (a band of whole lines would tip by the sums' rounding).
    let fill = (864.0 / line).floor() as usize - 2;
    let body = [
        heading("A", false), plain("x", false), plain("x", true),
        (1..fill).map(|_| plain("x", false)).collect::<String>(),
        heading(TALL_HEAD, false), plain("After", false),
    ].concat();
    hf_docx(&rh_styles(), &header, "<w:p/>", &body)
}

/// Settling, as Word does (measured page counts): the heading that ends page
/// 2 under a short running head makes the head tall, which pushes it to page
/// 3. Page 2 keeps the tall band's height though it now shows the heading
/// before it, so the heading does not come back, and the layout ends: a
/// page's bands only grow once it has been laid out with its own heads.
#[test]
fn a_running_head_that_pushes_its_heading_on_keeps_its_height() {
    let docx = pushed_heading_docx();
    let v = layout(docx);
    let heads = band_texts(&v, true);
    let pages = v.pages.borrow();
    assert_eq!(heads[1], ["A"], "page 2 shows the heading before it");
    assert_eq!(heads[2].len(), 6, "page 3 shows the tall heading");
    assert!(
        page_lines(&pages[2]).iter().any(|l| line_text(l).starts_with(TALL_HEAD)),
        "the tall heading is on page 3"
    );
    near(body_band(&pages[1]).0, body_band(&pages[2]).0, "page 2 keeps the tall head's body top");
    assert!(body_band(&pages[1]).0 > 96.0 + 10.0, "below the margin");
    assert_text_ends_in_its_band(&pages);
    let relaid = v.layout_stats().pages_relaid;
    assert!((1..=2 * pages.len() as u32).contains(&relaid), "a few rollbacks settle it: {relaid}");
}

/// Restartability of the settled page: re-entered, page 2 is laid with the
/// heading on it, grows, rolls back and keeps the height again.
#[test]
fn restart_running_head_pushes_its_heading_on() {
    let (_, skipped) = assert_restartable("restart_running_head_pushes_its_heading_on", pushed_heading_docx());
    assert_eq!(skipped, 0);
}

/// A running head in the footer that grows lifts the bottom of the body on
/// its page, the footer's top edge moving up with it (inferred from the
/// header's measurement), and a page opening mid-paragraph holds less.
#[test]
fn a_taller_running_head_in_the_footer_lifts_the_body_bottom() {
    let footer = narrow(&styleref(r#""heading 1""#, "Short"));
    let body = [heading("Short", false), plain(&filler(0, 50), false), heading(TALL_HEAD, true), plain(&filler(1, 70), false)].concat();
    let v = layout(hf_docx(&rh_styles(), "<w:p/>", &footer, &body));
    let heads = band_texts(&v, false);
    let pages = v.pages.borrow();
    let tall: Vec<usize> = (0..pages.len()).filter(|&i| heads[i].len() == 6).collect();
    assert!(tall.len() >= 2, "two pages or more show the tall heading: {heads:?}");
    let (top, height) = body_band(&pages[0]);
    near(top + height, 960.0, "page 1's body ends at the margin");
    for &i in &tall {
        let (top, height) = body_band(&pages[i]);
        near(top + height, 1056.0 - 48.0 - band_height(&pages[i], false), "the body ends at the tall footer");
    }
    assert_text_ends_in_its_band(&pages);
}

/// The stored result's height does not count: Word lays the band out from
/// the page's running head (measured), so a head shorter than the stored
/// result leaves the body at the margin.
#[test]
fn a_running_head_shorter_than_its_stored_result_leaves_the_body_at_the_margin() {
    let stored: String = (0..8).map(|_| r#"<w:r><w:t>x</w:t><w:br/></w:r>"#).collect();
    let header = narrow(&styleref_runs(r#""heading 1""#, &stored));
    let body = [heading("Short", false), plain(&filler(0, 60), false)].concat();
    let v = layout(hf_docx(&rh_styles(), &header, "<w:p/>", &body));
    assert_eq!(band_texts(&v, true)[0], ["Short"]);
    let pages = v.pages.borrow();
    near(body_band(&pages[0]).0, 96.0, "the body starts at the margin");
    assert_text_ends_in_its_band(&pages);
}

/// Declared: a band whose height changes only by a page field keeps the
/// height its stored result reserved. Here a page number in words takes
/// three lines of an 80 px footer where its stored "one" took one, and the
/// body ends where a footer of "one" leaves it.
#[test]
fn a_page_number_that_wraps_its_footer_does_not_move_the_body_declared() {
    let footer = |runs: &str| p(r#"<w:ind w:right="8160"/>"#, runs);
    let field = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE \* CardText </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>one</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let start = |docx| unzip_replace(docx, "word/document.xml", "</w:sectPr>", r#"<w:pgNumType w:start="105"/></w:sectPr>"#);
    let body = plain(&filler(0, 60), false);
    let v = layout(start(hf_docx(&rh_styles(), "<w:p/>", &footer(field), &body)));
    let plain_footer = layout(start(hf_docx(&rh_styles(), "<w:p/>", &footer(&r("", "one")), &body)));
    assert_eq!(band_texts(&v, false)[0], ["one", "hundred", "five"]);
    assert!(band_height(&v.pages.borrow()[0], false) > 48.0, "the page's footer outgrows its gap");
    assert_eq!(body_band(&v.pages.borrow()[0]), body_band(&plain_footer.pages.borrow()[0]));
}

/// A simple field's instruction is read with its quotes, which Word writes
/// as `&quot;` in the attribute: a quoted HYPERLINK target is the URL alone.
#[test]
fn a_simple_field_reads_its_quoted_argument() {
    let body = r#"<w:p><w:fldSimple w:instr=" HYPERLINK &quot;https://quoted.example/&quot; "><w:r><w:t>Quoted</w:t></w:r></w:fldSimple></w:p>"#;
    let v = layout(hf_docx(&rh_styles(), "<w:p/>", "<w:p/>", body));
    assert_eq!(link_of(&body_lines(&v), "Quoted").as_deref(), Some("url:https://quoted.example/"));
}

