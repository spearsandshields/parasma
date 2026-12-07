//! Headers & footers (§17.10) — which band a page uses, and laying each
//! band out as a story (`wml::story`).
//!
//! `run_layout_impl` (which stays in `lib.rs`) lays a section's bands out via
//! `layout_section_hdr_ftr`, then places them on each page with
//! `wml::story::position_story` in the page's margins; `render_page` (also in
//! `lib.rs`) only reads the resulting `header_lines`/`footer_lines` and
//! `header_rows`/`footer_rows`.
//!
//! A band draws its list paragraphs' markers from the document's lists.
//! Declared: each header or footer part counts its lists afresh, apart from
//! the body's and from every other part's (`wml::story::layout_story`).

use std::collections::HashMap;

use wasm_bindgen::JsValue;

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::{BlockContent, STHdrFtr};

use crate::engine::fonts::{FontCache, ThemeFonts};
use crate::wml::linebreak::{with_page_fields, PageFields};
use crate::wml::loader::SectionHdrFtr;
use crate::wml::numbering::NumberingLevelDef;
use crate::wml::page::{PagedLine, PagedTableRow};
use crate::wml::story::{layout_story, StoryCache};
use crate::wml::watermark::Watermark;

// ─── Per-page layout (the streaming output) ──────────────────────────────────

pub(crate) struct LaidOutHdrFtr {
    pub(crate) default_header: Option<StoryCache>,
    pub(crate) first_header: Option<StoryCache>,
    pub(crate) even_header: Option<StoryCache>,
    pub(crate) default_footer: Option<StoryCache>,
    pub(crate) first_footer: Option<StoryCache>,
    pub(crate) even_footer: Option<StoryCache>,
    pub(crate) title_pg: bool,
    pub(crate) even_odd: bool,
    /// The displayed number of the section's page at index 0 (§17.6.12), so
    /// page `i` shows `page_base + i`. Set when the section's pages begin.
    pub(crate) page_base: i64,
}

/// Which of a section's headers and footers a page uses (§17.10.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HdrFtrSlot {
    First,
    Even,
    Default,
}

impl HdrFtrSlot {
    /// The slot a header or footer reference of `kind` fills (§17.10.5).
    pub(crate) fn of(kind: STHdrFtr) -> Self {
        match kind {
            STHdrFtr::Default => HdrFtrSlot::Default,
            STHdrFtr::First => HdrFtrSlot::First,
            STHdrFtr::Even => HdrFtrSlot::Even,
        }
    }
    /// Every slot, in `index` order.
    pub(crate) const ALL: [HdrFtrSlot; 3] = [HdrFtrSlot::Default, HdrFtrSlot::First, HdrFtrSlot::Even];
    /// The slot's place in a section's per-slot arrays: default, first, even.
    pub(crate) fn index(self) -> usize {
        match self {
            HdrFtrSlot::Default => 0,
            HdrFtrSlot::First => 1,
            HdrFtrSlot::Even => 2,
        }
    }
    /// The header's or footer's place in `SectionHdrFtr::slot_parts`, which
    /// holds the three headers, then the three footers.
    pub(crate) fn part_index(self, header: bool) -> usize {
        if header { self.index() } else { 3 + self.index() }
    }
}

impl LaidOutHdrFtr {
    /// The number a page of this section DISPLAYS (§17.6.12): the section's
    /// base plus the page's index within it. Every rule keyed to the page's
    /// number rather than to its position reads it here — the even/odd header
    /// slot below, the number painted on the page, and the page parity that
    /// an `inside`/`outside` anchored object mirrors on (§20.4.3.4).
    pub(crate) fn page_number(&self, section_page_idx: usize) -> i64 {
        self.page_base + section_page_idx as i64
    }
    /// The slot for a page of the section: the first page under titlePg, an
    /// even-NUMBERED page under evenAndOddHeaders (the displayed number
    /// decides, as in Word, not the page's position in the section), else
    /// the default. A first or even slot never falls back to the default
    /// one: still empty after inheritance (§17.10.5, §17.10.2), it is blank.
    pub(crate) fn slot_for_page(&self, section_page_idx: usize) -> HdrFtrSlot {
        if section_page_idx == 0 && self.title_pg {
            HdrFtrSlot::First
        } else if self.even_odd && self.page_number(section_page_idx).rem_euclid(2) == 0 {
            HdrFtrSlot::Even
        } else {
            HdrFtrSlot::Default
        }
    }
    pub(crate) fn header_for_page(&self, section_page_idx: usize) -> Option<&StoryCache> {
        match self.slot_for_page(section_page_idx) {
            HdrFtrSlot::First => self.first_header.as_ref(),
            HdrFtrSlot::Even => self.even_header.as_ref(),
            HdrFtrSlot::Default => self.default_header.as_ref(),
        }
    }
    pub(crate) fn footer_for_page(&self, section_page_idx: usize) -> Option<&StoryCache> {
        match self.slot_for_page(section_page_idx) {
            HdrFtrSlot::First => self.first_footer.as_ref(),
            HdrFtrSlot::Even => self.even_footer.as_ref(),
            HdrFtrSlot::Default => self.default_footer.as_ref(),
        }
    }
}

impl SectionHdrFtr {
    /// A slot's blocks, header or footer.
    pub(crate) fn slot_blocks(&self, header: bool, slot: HdrFtrSlot) -> Option<&Vec<BlockContent>> {
        match (header, slot) {
            (true, HdrFtrSlot::First) => self.first_header.as_ref(),
            (true, HdrFtrSlot::Even) => self.even_header.as_ref(),
            (true, HdrFtrSlot::Default) => self.default_header.as_ref(),
            (false, HdrFtrSlot::First) => self.first_footer.as_ref(),
            (false, HdrFtrSlot::Even) => self.even_footer.as_ref(),
            (false, HdrFtrSlot::Default) => self.default_footer.as_ref(),
        }
    }
    /// The part a slot's blocks came from, header or footer (inherited with
    /// the blocks, §17.10.5).
    pub(crate) fn slot_part(&self, header: bool, slot: HdrFtrSlot) -> Option<&str> {
        self.slot_parts[slot.part_index(header)].as_deref()
    }
    /// The watermark a header slot's part holds. A page draws the one of the
    /// slot it uses, so a first-page or even-page header that titlePg or
    /// evenAndOddHeaders leaves unused lends its watermark to no page
    /// (§17.10.6, §17.10.1).
    pub(crate) fn watermark(&self, slot: HdrFtrSlot) -> Option<&Watermark> {
        self.watermarks[slot.index()].as_ref()
    }
}

// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_section_hdr_ftr(
    hdr_ftr: &SectionHdrFtr,
    font_cache: &FontCache,
    content_width: f64,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<LaidOutHdrFtr, JsValue> {
    let lay = |blocks: &Option<Vec<BlockContent>>| -> Result<Option<StoryCache>, JsValue> {
        match blocks {
            Some(b) if !b.is_empty() => Ok(Some(layout_story(
                b, font_cache, content_width, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering,
            )?)),
            _ => Ok(None),
        }
    };
    Ok(LaidOutHdrFtr {
        default_header: lay(&hdr_ftr.default_header)?,
        first_header: lay(&hdr_ftr.first_header)?,
        even_header: lay(&hdr_ftr.even_header)?,
        default_footer: lay(&hdr_ftr.default_footer)?,
        first_footer: lay(&hdr_ftr.first_footer)?,
        even_footer: lay(&hdr_ftr.even_footer)?,
        title_pg: hdr_ftr.title_pg,
        even_odd: hdr_ftr.even_odd,
        page_base: 1,
    })
}

/// Whether a band laid out for a page shows something that depends on the
/// page: a page-dependent field (PAGE, NUMPAGES, SECTION, SECTIONPAGES,
/// §17.16.5) in its lines or its table cells, or in a text box set in them,
/// at any depth. The field pass lays such a band out again for each page
/// ([`layout_page_hdr_ftr`]).
pub(crate) fn band_depends_on_page(lines: &[PagedLine], rows: &[PagedTableRow]) -> bool {
    let cell_lines = rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.lines);
    lines.iter().chain(cell_lines).flat_map(|l| &l.segments).flat_map(|s| &s.items).any(|i| {
        i.field.is_some() || i.text_box.as_ref().is_some_and(|tb| band_depends_on_page(&tb.lines, &tb.rows))
    })
}

/// One header or footer laid out for a page, its page-dependent fields
/// (PAGE, NUMPAGES, SECTION, SECTIONPAGES) set to the page's values before
/// its lines break, so a tab stop or alignment places the real number.
// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_page_hdr_ftr(
    blocks: &[BlockContent],
    fields: PageFields,
    font_cache: &FontCache,
    content_width: f64,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<StoryCache, JsValue> {
    with_page_fields(fields, || {
        layout_story(blocks, font_cache, content_width, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering)
    })
}

#[cfg(test)]
mod footer_parse_tests {
    use super::*;
    use crate::wml::content_walk::{flatten_blocks, FlatBlock};
    use ooxml_wml::ext::{BodyExt, ParagraphExt};
    use std::io::Cursor;

    // A SYNTHETIC minimum-repro docx (built in-test, no external fixture) whose
    // footer wraps its "N | Page" field in a block-level <w:sdt> content control
    // — the structure some apps emit that originally surfaced as a blank footer.
    // flatten_blocks must descend into the sdt so the page-number paragraph is
    // laid out (previously the sdt was dropped and only a trailing empty <w:p>
    // remained → blank footer).
    fn footer_sdt_docx() -> Vec<u8> {
        use std::io::Write;
        const CT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#;
        const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
        const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r><w:t>Body</w:t></w:r></w:p>
    <w:sectPr>
      <w:footerReference w:type="default" r:id="rIdF1"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720" w:header="432" w:footer="576" w:gutter="0"/>
    </w:sectPr>
  </w:body>
</w:document>"#;
        const DOC_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdF1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
</Relationships>"#;
        // The page-number paragraph lives INSIDE the sdt; a trailing empty <w:p>
        // is the only DIRECT block (mirrors the real-world blank-footer case).
        const FOOTER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:sdt><w:sdtPr/><w:sdtContent>
    <w:p><w:r><w:t xml:space="preserve">1 | Page</w:t></w:r></w:p>
  </w:sdtContent></w:sdt>
  <w:p/>
</w:ftr>"#;
        let parts: &[(&str, &str)] = &[
            ("[Content_Types].xml", CT),
            ("_rels/.rels", ROOT_RELS),
            ("word/document.xml", DOC),
            ("word/_rels/document.xml.rels", DOC_RELS),
            ("word/footer1.xml", FOOTER),
        ];
        let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts: zip::write::SimpleFileOptions =
            zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, content) in parts {
            zw.start_file(*name, opts).expect("zip start_file");
            zw.write_all(content.as_bytes()).expect("zip write");
        }
        zw.finish().expect("zip finish").into_inner()
    }

    #[test]
    fn footer_sdt_is_unwrapped_to_page_number() {
        let mut doc = ooxml_wml::Document::from_reader(Cursor::new(footer_sdt_docx())).expect("parse");
        let footer_id = doc.body().section_properties().and_then(|sp| {
            sp.header_footer_refs.iter().find_map(|r| match r {
                ooxml_wml::types::HeaderFooterRef::FooterReference(f) => Some(f.id.clone()),
                _ => None,
            })
        }).expect("footer reference");
        let ftr = doc.get_footer(&footer_id).expect("get_footer");

        // Without unwrapping, no direct paragraph carries the field/text.
        let direct_text: String = ftr.block_content.iter().filter_map(|b| match b {
            BlockContent::P(p) => Some(p.text()),
            _ => None,
        }).collect();
        assert!(!direct_text.contains("Page"), "test premise: field is inside the sdt, not a direct paragraph");

        // After flattening, the page-number paragraph (with the " | Page" run)
        // is reachable.
        let mut flat = Vec::new();
        flatten_blocks(&ftr.block_content, &mut flat);
        let has_page_text = flat.iter().any(|b| matches!(b, FlatBlock::Para(p) if p.text().contains("Page")));
        assert!(has_page_text, "flatten_blocks should surface the sdt-wrapped 'Page' paragraph");
    }
}

#[cfg(test)]
mod slot_tests {
    use super::{HdrFtrSlot, LaidOutHdrFtr};

    /// §17.10.1 with evenAndOddHeaders: the displayed number's parity picks
    /// the even header, so a section restarting at 2 opens on it.
    #[test]
    fn even_headers_follow_the_displayed_number() {
        let hf = LaidOutHdrFtr {
            default_header: None, first_header: None, even_header: None,
            default_footer: None, first_footer: None, even_footer: None,
            title_pg: false, even_odd: true, page_base: 2,
        };
        use HdrFtrSlot::{Default, Even, First};
        assert_eq!([0, 1, 2].map(|i| hf.slot_for_page(i)), [Even, Default, Even]);
        let hf = LaidOutHdrFtr { title_pg: true, page_base: 1, ..hf };
        assert_eq!([0, 1].map(|i| hf.slot_for_page(i)), [First, Even]);
    }
}
