//! Headers & footers (§17.10) — which band a page uses, laying each band out
//! as a story (`wml::story`), and placing it on a page.
//!
//! `run_layout_impl` (which stays in `lib.rs`) lays a section's bands out via
//! `layout_section_hdr_ftr`, then places them on each page with
//! [`Band::place`]: the lines and table rows in the page's margins, the
//! floats, the text frames and the floating tables against the page. `render_page` (also in
//! `lib.rs`) reads the resulting `header_*` and `footer_*` fields of the page.
//! The floats that wrap keep the body's text out from the page's start
//! ([`Band::body_exclusions`]).
//!
//! A band draws its list paragraphs' markers from the document's lists.
//! Declared: each header or footer part counts its lists afresh, apart from
//! the body's and from every other part's (`wml::story::layout_story`).
//!
//! A band holding a page field, or a running head (STYLEREF,
//! `wml::running_head`) outside its text boxes, is laid out again for each
//! page once the pages are known ([`layout_page_hdr_ftr`]). Declared: a band
//! whose only running head is in a text box is not.
//!
//! A band holding a running head is laid out for its page as the page is
//! laid out, too, and takes the height the page's head gives it
//! ([`LaidOutHdrFtr::band_height`]), so the body moves for it on that page.
//! Declared: a band whose height only a page field changes keeps the height
//! of its stored result.

use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::JsValue;

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::{BlockContent, STHdrFtr};

use crate::engine::fonts::{FontCache, ThemeFonts};
use crate::wml::float::{build_active_float, ActiveFloat};
use crate::wml::float_resolve::{Anchor, FrameCtx, PageFrame};
use crate::wml::floating_table::Host;
use crate::wml::linebreak::{with_page_fields, PageFields};
use crate::wml::loader::{HdrFtrPart, SectionHdrFtr};
use crate::wml::numbering::NumberingLevelDef;
use crate::wml::page::{PagedLine, PagedTableRow, PlacedStory, StoryFloats};
use crate::wml::render::layout_text_box;
use crate::wml::section::PageGeometry;
use crate::wml::story::{layout_story, position_story, StoryCache};
use crate::wml::text_frame::{exclusion, AT_TOP_PX};

// ─── Per-page layout (the streaming output) ──────────────────────────────────

/// A header or footer laid out at its section's text width: its story, and
/// the content of each text box floating in it (§20.4.2.38), laid out once
/// here so that every page placing the band reuses it.
pub(crate) struct Band {
    pub(crate) story: StoryCache,
    /// The content of the text boxes the story's paragraphs anchor, box-local,
    /// in block order and then anchor order.
    boxes: Vec<PlacedStory>,
    /// Whether a paragraph of the story anchors a float that keeps text out,
    /// as every wrap mode but `wrapNone` does (§20.4.2.15), or a table in it
    /// floats: only such a band can keep text out of a page's body
    /// ([`Band::body_exclusions`]).
    wraps: bool,
}

pub(crate) struct LaidOutHdrFtr {
    /// The section's headers and footers, in the order of `SectionHdrFtr::slots`.
    bands: Bands,
    pub(crate) title_pg: bool,
    pub(crate) even_odd: bool,
    /// The displayed number of the section's page at index 0 (§17.6.12), so
    /// page `i` shows `page_base + i`. Set when the section's pages begin.
    pub(crate) page_base: i64,
    /// The heights of a page's header and footer, by the page's index in the
    /// section, once its running heads have set them ([`Self::band_height`]).
    page_heights: Vec<Option<[Option<f64>; 2]>>,
}

type Bands = [Option<Rc<Band>>; 6];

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
    /// The slot's place in a section's per-slot arrays: default, first, even.
    pub(crate) fn index(self) -> usize {
        match self {
            HdrFtrSlot::Default => 0,
            HdrFtrSlot::First => 1,
            HdrFtrSlot::Even => 2,
        }
    }
    /// The header's or footer's place in `SectionHdrFtr::slots`, which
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
    pub(crate) fn header_for_page(&self, section_page_idx: usize) -> Option<&Band> {
        self.bands[self.slot_for_page(section_page_idx).part_index(true)].as_deref()
    }
    pub(crate) fn footer_for_page(&self, section_page_idx: usize) -> Option<&Band> {
        self.bands[self.slot_for_page(section_page_idx).part_index(false)].as_deref()
    }
    /// The height a page's header (`header`) or footer takes: the one its
    /// running heads set ([`Self::set_heights`]), else its band's, laid out
    /// with the stored field results. None where the page has no such band,
    /// which is not one 0 high (`band_margin`).
    pub(crate) fn band_height(&self, header: bool, section_page_idx: usize) -> Option<f64> {
        match self.page_heights.get(section_page_idx).copied().flatten() {
            Some(heights) => heights[usize::from(!header)],
            None => {
                let band = if header {
                    self.header_for_page(section_page_idx)
                } else {
                    self.footer_for_page(section_page_idx)
                };
                band.map(|b| b.story.total_height)
            }
        }
    }
    /// Whether running heads have set the heights of a page's bands.
    pub(crate) fn resized(&self, section_page_idx: usize) -> bool {
        self.page_heights.get(section_page_idx).is_some_and(Option::is_some)
    }
    /// The heights a page's header and footer take once their running heads
    /// measure `live` (`None` for a band that holds none). The first measure
    /// stands, above or below the stored result's height; later ones only
    /// raise it, so a page keeps the room it gave a head, as Word does
    /// (measured), and the page's heights settle.
    pub(crate) fn next_heights(&self, section_page_idx: usize, live: [Option<f64>; 2]) -> [Option<f64>; 2] {
        let first = !self.resized(section_page_idx);
        let now = [true, false].map(|header| self.band_height(header, section_page_idx));
        [0, 1].map(|i| match live[i] {
            Some(h) => Some(now[i].filter(|_| !first).map_or(h, |was| was.max(h))),
            None => now[i],
        })
    }
    /// Give a page's header and footer the heights `heights`.
    pub(crate) fn set_heights(&mut self, section_page_idx: usize, heights: [Option<f64>; 2]) {
        if self.page_heights.len() <= section_page_idx {
            self.page_heights.resize(section_page_idx + 1, None);
        }
        self.page_heights[section_page_idx] = Some(heights);
    }
}

impl SectionHdrFtr {
    /// A slot's blocks, header or footer.
    pub(crate) fn slot_blocks(&self, header: bool, slot: HdrFtrSlot) -> Option<&[BlockContent]> {
        self.slots[slot.part_index(header)].as_ref().map(|part| part.blocks.as_slice())
    }
    /// Whether a slot's header or footer holds a running head (STYLEREF,
    /// §17.16.5.59).
    pub(crate) fn holds_running_head(&self, header: bool, slot: HdrFtrSlot) -> bool {
        self.running_heads[slot.part_index(header)]
    }
}

/// The bands of the sections before the one that is laid out, each with its part
/// and its page's box, which are all that a band depends on. A section that shows
/// the header of the one before it on a page of that size takes its band.
#[derive(Default)]
pub(crate) struct LastBands(Vec<(Rc<HdrFtrPart>, [f64; 8], Rc<Band>)>);

// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_section_hdr_ftr(
    hdr_ftr: &SectionHdrFtr,
    last: &mut LastBands,
    font_cache: &FontCache,
    geo: &PageGeometry,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<LaidOutHdrFtr, JsValue> {
    let before = std::mem::take(&mut last.0);
    let mut bands = Bands::default();
    for (slot, (band, part)) in bands.iter_mut().zip(&hdr_ftr.slots).enumerate() {
        let Some(part) = part else { continue };
        let laid = before.iter().chain(&last.0).find(|(p, page, _)| Rc::ptr_eq(p, part) && *page == geo.page_box());
        let laid = match laid {
            Some((.., laid)) => laid.clone(),
            None => Rc::new(Band::lay_out(
                &part.blocks, slot < 3, font_cache, geo, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering,
            )?),
        };
        last.0.push((part.clone(), geo.page_box(), laid.clone()));
        *band = Some(laid);
    }
    Ok(LaidOutHdrFtr { bands, title_pg: hdr_ftr.title_pg, even_odd: hdr_ftr.even_odd, page_base: 1, page_heights: Vec::new() })
}

/// Whether a band laid out for a page shows something that depends on the
/// page: a page-dependent field (PAGE, NUMPAGES, SECTION, SECTIONPAGES,
/// §17.16.5) in its lines or its table cells, or in a text box set in them
/// or among its `floats`, and so on through the boxes those hold. The field
/// pass lays such a band out again for each page ([`layout_page_hdr_ftr`]),
/// as it does a band whose slot holds a running head
/// ([`SectionHdrFtr::holds_running_head`]): its stored result is plain text in
/// the laid lines, with nothing to find here.
pub(crate) fn band_depends_on_page(lines: &[PagedLine], rows: &[PagedTableRow], floats: &StoryFloats) -> bool {
    let cell_lines = rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.lines);
    let in_lines = lines.iter().chain(cell_lines).flat_map(|l| &l.segments).flat_map(|s| &s.items).any(|i| {
        i.field.is_some() || i.text_box.as_ref().is_some_and(|tb| band_depends_on_page(&tb.lines, &tb.rows, &tb.floats))
    });
    in_lines || floats.boxes().any(|tb| band_depends_on_page(&tb.lines, &tb.rows, &tb.floats))
}

/// One header or footer laid out for a page, its page-dependent fields
/// (PAGE, NUMPAGES, SECTION, SECTIONPAGES) set to `fields` and its running
/// heads (STYLEREF) to those the caller shows for the page
/// (`running_head::PageHeads::show`) before its lines break, so a tab stop
/// or alignment places the real text. The text boxes floating in it take the
/// page's values too.
// Positional orchestrator args; struct-ification deferred to a dedicated pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_page_hdr_ftr(
    blocks: &[BlockContent],
    header: bool,
    fields: PageFields,
    font_cache: &FontCache,
    geo: &PageGeometry,
    style_ctx: &StyleContext,
    default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
    default_tab_stop_px: f64,
    theme_fonts: &ThemeFonts,
    numbering: &HashMap<(i64, i64), NumberingLevelDef>,
) -> Result<Band, JsValue> {
    with_page_fields(fields, || {
        Band::lay_out(blocks, header, font_cache, geo, style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering)
    })
}

impl Band {
    /// Lay the `blocks` of a header (`header`) or a footer out at the section's
    /// text width (`layout_story`), around its floating tables, and the content of each text box its paragraphs
    /// anchor in its frame (`layout_text_box`), with the document's lists.
    #[allow(clippy::too_many_arguments)] // positional orchestrator args (deferred)
    fn lay_out(
        blocks: &[BlockContent],
        header: bool,
        font_cache: &FontCache,
        geo: &PageGeometry,
        style_ctx: &StyleContext,
        default_ppr: Option<&ooxml_wml::types::CTPPrGeneral>,
        default_tab_stop_px: f64,
        theme_fonts: &ThemeFonts,
        numbering: &HashMap<(i64, i64), NumberingLevelDef>,
    ) -> Result<Band, JsValue> {
        crate::wml::linked::begin_pass();
        let mut story = layout_story(
            blocks, font_cache, geo.content_width_px(), style_ctx, default_ppr, default_tab_stop_px, theme_fonts, numbering,
            Some(geo), None,
        )?;
        // The margins the tables count from are the page's own, whatever the
        // header takes of them (`wml::floating_table`).
        let [above, below] = [true, false].map(|header| crate::band_margin(geo, header, None));
        story.set_around_tables(&Host {
            pages: [1, 2].map(|number| Some(PageFrame::of(geo, number, above, geo.height_px - above - below))),
            left: geo.margin_left_px,
            top: if header { geo.header_margin_px } else { geo.height_px - geo.footer_margin_px },
            width: geo.content_width_px(),
            is_footer: !header,
        }, font_cache);
        let mut boxes = Vec::new();
        let mut wraps = story.floating_tables().next().is_some();
        for block in &story.blocks {
            let crate::wml::page::BlockCache::Paragraph(pc) = block else { continue };
            wraps |= pc.anchors().any(Anchor::wraps);
            for tb in &pc.anchored_text_boxes {
                boxes.push(layout_text_box(
                    tb.raw.as_ref(), tb.anchor.width_px, tb.anchor.height_px, &tb.frame, font_cache, style_ctx, default_ppr,
                    default_tab_stop_px, theme_fonts, numbering,
                )?);
            }
        }
        Ok(Band { story, boxes, wraps })
    }

    /// Place the band on a page whose frame is `page`: a header (`header`)
    /// from `w:pgMar/@w:header` down, a footer up to `w:pgMar/@w:footer`
    /// (§17.6.11), its lines and table rows across the text width, its floating
    /// tables where [`Band::lay_out`] found their places, and its text frames
    /// (`wml::text_frame`) and the floats its paragraphs and table cells
    /// anchor resolved against the page (§20.4.3.4, §20.4.3.5). A paragraph's
    /// `paragraph` and `line` bases are its top edge and first line in the band,
    /// by the body's rule; the page bases are the page's, `margin` its body band.
    ///
    /// MEASURED IN WORD, unlike the body (`Anchor::resolve_held`): a
    /// wrapping float on `paragraph` or `line` is not held at the band's top.
    /// It sits where its offset puts it, above the page top included.
    /// Measured in a header; a footer's is inferred.
    ///
    /// Declared:
    /// - The band's own text wraps around its floating tables and around no
    ///   other float, so those leave the band the height of its text
    ///   (`effective_margin_top`). Word wraps that text around them too, and a
    ///   band its wrapped text makes taller pushes the body (measured). A float
    ///   on its own does not grow the band in Word either (measured).
    /// - The `column` and `character` bases are the band's text width (not
    ///   measured).
    ///
    /// The lines and rows a page's height or more above or below the page are
    /// left out: every page keeps its own, and a header of a hundred pages of
    /// text would cost each of them all that.
    pub(crate) fn place(&self, header: bool, geo: &PageGeometry, page: PageFrame) -> PlacedStory {
        let mut placed = self.place_into(header, geo, page, None);
        let near = |top: f64, height: f64| top < 2.0 * geo.height_px && top + height > -geo.height_px;
        placed.lines.retain(|line| near(line.top(), line.line_height));
        placed.rows.retain(|row| near(row.y_top, row.height_px));
        placed
    }

    /// Add to `out` what the band's wrapping floats keep out of the body of
    /// a page whose frame is `page` (§20.4.2.17), where [`Band::place`] puts
    /// them: as Word does, the body's text wraps around them as around body
    /// floats of the same geometry and wrap mode, `behindDoc` or not
    /// (measured). See [`body_exclusion`] for which floats reach the body.
    ///
    /// Declared: a float in a cell of the band's tables keeps nothing out
    /// (not measured), and the floats are where the band's stored field
    /// results put them, before the field pass lays the band out again for
    /// the page ([`layout_page_hdr_ftr`]); the page's frame is the page's
    /// own, with the room its running heads take.
    pub(crate) fn body_exclusions(&self, header: bool, geo: &PageGeometry, page: PageFrame, out: &mut Vec<ActiveFloat>) {
        if self.wraps {
            self.place_into(header, geo, page, Some(out));
        }
    }

    /// [`Band::place`], adding each float's [`body_exclusion`] to
    /// `exclusions` when there is one.
    fn place_into(&self, header: bool, geo: &PageGeometry, page: PageFrame, mut exclusions: Option<&mut Vec<ActiveFloat>>) -> PlacedStory {
        let top = if header {
            geo.header_margin_px
        } else {
            geo.height_px - geo.footer_margin_px - self.story.total_height
        };
        let mut boxes = self.boxes.iter();
        // The frames and the floating tables are drawn last, over the shading of
        // what is beside them.
        let mut framed = PlacedStory::default();
        let mut place_anchors = |pc: &crate::wml::paragraph::ParagraphCache, edge: f64, first_line: f64, placed: &mut PlacedStory| {
            let ctx = FrameCtx {
                page: Some(page),
                col_x_offset: geo.margin_left_px,
                col_width: geo.content_width_px(),
                story_top: top,
                para_top: edge - top,
                first_line_top: first_line - top,
                content_height: page.body_height,
            };
            for ai in &pc.anchored_images {
                let (x, y) = ai.anchor.resolve(&ctx);
                if let Some(out) = exclusions.as_deref_mut() {
                    out.extend(body_exclusion(&ai.anchor, (x, y), geo, &page));
                }
                placed.floats.images.push(ai.placed(x, y, None));
            }
            for tb in &pc.anchored_text_boxes {
                let (x, y) = tb.anchor.resolve(&ctx);
                if let Some(out) = exclusions.as_deref_mut() {
                    out.extend(body_exclusion(&tb.anchor, (x, y), geo, &page));
                }
                let content = boxes.next().cloned().unwrap_or_default();
                placed.floats.text_boxes.push(tb.placed(content, x, y));
            }
            for frame in &pc.frames {
                let at = frame.anchor.resolve(&ctx);
                if let Some(out) = exclusions.as_deref_mut() {
                    out.extend(body_exclusion(&frame.anchor, at, geo, &page));
                }
                framed.append(frame.placed(at));
            }
        };
        let mut placed = position_story(&self.story, top, geo.width_px, geo.margin_left_px, geo.margin_right_px, Some(&mut place_anchors));
        for (table, floating) in self.story.floating_tables() {
            // One in a footer that the page places does not move with its text.
            let below = if header || !floating.page_fixed() { 0.0 } else { self.story.total_height };
            let at = floating.stands_at((geo.margin_left_px, top + below), page.odd_page);
            if let Some(out) = exclusions.as_deref_mut() {
                out.extend(body_exclusion(&floating.anchor, at, geo, &page));
            }
            table.place_whole(at, &mut framed);
        }
        placed.append(framed);
        placed
    }
}

/// What a band float placed by `anchor`, its frame's top-left at `at`, keeps
/// out of the body of the page whose frame is `page`: the exclusion a body
/// float of that geometry makes
/// (`build_active_float`), when it reaches into the body band and into one of
/// the body's columns.
///
/// Measured in Word: a float above or below the body band keeps nothing out,
/// and one over a column of two keeps text out of that column alone. So a
/// top-and-bottom float keeps text out of the full width of the columns its
/// box overlaps, not of every column (inferred: Word was measured with that
/// wrap in one column only). A float beside every column keeps nothing out,
/// whichever side it lets the text take (not measured).
///
/// A text frame (§17.3.1.11) and a floating table (§17.4.57) are such floats too
/// (declared, not measured).
fn body_exclusion(anchor: &Anchor, at: (f64, f64), geo: &PageGeometry, page: &PageFrame) -> Option<ActiveFloat> {
    if anchor.is_frame() {
        return exclusion(anchor, at, &geo.columns)
            .filter(|af| af.overlaps_band(page.body_top + AT_TOP_PX, page.body_top + page.body_height));
    }
    let (wrap, (x, y, w, h)) = (&anchor.wrap, anchor.wrap_box(at.0, at.1));
    let (left, right) = (x - wrap.dist_l, x + w + wrap.dist_r);
    let (dom_left, dom_right) = geo.columns.iter()
        .filter(|c| right > c.x_offset_px && left < c.x_offset_px + c.width_px)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, r), c| (l.min(c.x_offset_px), r.max(c.x_offset_px + c.width_px)));
    if dom_left > dom_right {
        return None;
    }
    let af = build_active_float(wrap, x, y, w, h, dom_left, dom_right)?;
    af.overlaps_band(page.body_top, page.body_top + page.body_height).then_some(af)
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
            bands: [const { None }; 6], title_pg: false, even_odd: true, page_base: 2, page_heights: Vec::new(),
        };
        use HdrFtrSlot::{Default, Even, First};
        assert_eq!([0, 1, 2].map(|i| hf.slot_for_page(i)), [Even, Default, Even]);
        let hf = LaidOutHdrFtr { title_pg: true, page_base: 1, ..hf };
        assert_eq!([0, 1].map(|i| hf.slot_for_page(i)), [First, Even]);
    }
}
