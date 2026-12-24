//! WML package-loader plumbing. The helpers `load_docx` calls to
//! walk the parsed `Document` at load time: building the section model
//! (§17.6 `w:sectPr`), loading header/footer parts (§17.10) and their images,
//! building the numbering lookup (§17.9) and loading its pictures, and
//! extracting core-property dates (`docProps/core.xml`). The
//! `Section`/`SectionHdrFtr` model types live here too — they carry
//! header/footer block content (§17.10). Verbatim relocation
//! from `lib.rs`; `load_docx` itself (a `#[wasm_bindgen]` `Viewer` method)
//! stays in `lib.rs` and calls these via `wml::loader::*`.

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_wml::ext::{BodyExt, SectionPropertiesExt};
use ooxml_wml::types::{BlockContent, FootnoteEndnote, HeaderFooterRef, RunContent, STHdrFtr, STNumberFormat};

use crate::engine::fonts::ThemeFonts;
use crate::engine::images::ImageBytes;
use crate::engine::raw_xml::xml_local_name;
use crate::engine::vml::names_imagedata_rel;
use crate::field;
use crate::wml::content_walk::ContentMut;
use crate::wml::hdr_ftr::HdrFtrSlot;
use crate::wml::linebreak::link_target;
use crate::wml::numbering::{MarkerRunOverrides, NumberingLevelDef, PictureBullet, LEVELS};
use crate::wml::section::{PageGeometry, PageNumbering, SectionBreakType};

// ─── Section model ─────────────────────────────────────────────────────────

pub(crate) struct SectionHdrFtr {
    pub(crate) default_header: Option<Vec<BlockContent>>,
    pub(crate) first_header: Option<Vec<BlockContent>>,
    pub(crate) even_header: Option<Vec<BlockContent>>,
    pub(crate) default_footer: Option<Vec<BlockContent>>,
    pub(crate) first_footer: Option<Vec<BlockContent>>,
    pub(crate) even_footer: Option<Vec<BlockContent>>,
    /// Part paths for each loaded header/footer (for resolving part-level rels).
    pub(crate) part_paths: Vec<String>,
    /// The part each slot above came from, in the same order (default, first,
    /// even header; default, first, even footer), so a slot's relationship ids
    /// (pictures, charts, links) are read against its own part's relationships.
    pub(crate) slot_parts: [Option<String>; 6],
    /// Whether each slot, in `slot_parts` order, holds a running head
    /// (STYLEREF, §17.16.5.59), which the field pass lays out again for
    /// each page. Marked once the slots are inherited
    /// (`wml::running_head::mark_sections`).
    pub(crate) running_heads: [bool; 6],
    pub(crate) title_pg: bool,
    pub(crate) even_odd: bool,
}

impl SectionHdrFtr {
    /// A section with no headers or footers of its own (yet).
    fn empty(title_pg: bool, even_odd: bool) -> Self {
        SectionHdrFtr {
            default_header: None, first_header: None, even_header: None,
            default_footer: None, first_footer: None, even_footer: None,
            part_paths: Vec::new(),
            slot_parts: Default::default(),
            running_heads: [false; 6],
            title_pg, even_odd,
        }
    }
}

pub(crate) struct Section {
    pub(crate) blocks: Vec<BlockContent>,
    pub(crate) geometry: PageGeometry,
    pub(crate) hdr_ftr: SectionHdrFtr,
    pub(crate) break_type: SectionBreakType,
    pub(crate) page_numbering: PageNumbering,
    /// How the section numbers and places its footnotes and endnotes (§17.11).
    pub(crate) notes: crate::wml::notes::SectionNotes,
}

/// Extract a core-property date (`dcterms:created`/`dcterms:modified`) from
/// `docProps/core.xml` by local element name, parsing the ISO-8601 value.
/// Minimal substring scan — avoids pulling in a namespaced XML model. A value
/// that names its zone (Word writes `Z`) is shown in the viewer's local time,
/// as the field examples of §17.16.5.11 do; one that names none is taken as
/// wall-clock time.
pub(crate) fn extract_core_date(xml: &str, local_name: &str) -> Option<field::DateTime> {
    let raw = core_date_text(xml, local_name)?;
    match field::DateTime::parse_iso8601_instant(raw) {
        Some(millis) => Some(field::DateTime::local_at(millis, crate::local_utc_offset_minutes(millis))),
        None => field::DateTime::parse_iso8601(raw),
    }
}

fn core_date_text<'a>(xml: &'a str, local_name: &str) -> Option<&'a str> {
    // Match `:created>` or `<created>` to be namespace-agnostic.
    let needle_ns = format!(":{local_name}>");
    let open_end = xml.find(&needle_ns).map(|i| i + needle_ns.len())
        .or_else(|| xml.find(&format!("<{local_name}>")).map(|i| i + local_name.len() + 2))?;
    let rest = &xml[open_end..];
    let close = rest.find("</")?;
    Some(rest[..close].trim())
}

// ─── Numbering helpers ──────────────────────────────────────────────────────

const NUMBERING_PART: &str = "word/numbering.xml";

/// The `(num_id, ilvl)` → level lookup of the numbering part (§17.9), each
/// level with its picture bullet (§17.9.20), whose pictures, the part's own
/// image relationships, are loaded into `images` under their part-unique ids
/// ([`part_rel_id`]): a list in a header reads the numbering part's
/// relationship, never the header's of the same id.
pub(crate) fn build_numbering_lookup<R: std::io::Read + std::io::Seek>(
    doc: &mut ooxml_wml::Document<R>,
    style_ctx: &ooxml_wml::ext::StyleContext,
    theme: &ThemeFonts,
    images: &mut HashMap<String, ImageBytes>,
) -> HashMap<(i64, i64), NumberingLevelDef> {
    let mut map = HashMap::new();

    let numbering_xml = match doc.package_mut().read_part(NUMBERING_PART) {
        Ok(xml) => xml,
        Err(_) => return map,
    };
    let numbering = match ooxml_wml::ext::parse_numbering(&numbering_xml) {
        Ok(n) => n,
        Err(e) => {
            crate::console_warn(&format!("numbering parse failed: {e:?}"));
            return map;
        }
    };

    if let Ok(rels) = doc.package_mut().read_part_relationships(NUMBERING_PART) {
        for rel in rels.iter().filter(|rel| rel.relationship_type.contains("/image")) {
            load_image(doc, &part_target(NUMBERING_PART, &rel.target), part_rel_id(NUMBERING_PART, &rel.id), images);
        }
    }
    let pictures: HashMap<i64, Rc<PictureBullet>> = numbering.num_pic_bullet.iter()
        .filter_map(|b| PictureBullet::read(b, NUMBERING_PART, theme).map(|p| (b.num_pic_bullet_id, Rc::new(p))))
        .collect();

    let abstract_map: HashMap<i64, &ooxml_wml::types::AbstractNumbering> = numbering
        .abstract_num
        .iter()
        .map(|a| (a.abstract_num_id, a))
        .collect();

    // num_id → abstract_num_id, for the §17.9.21 numStyleLink chase below.
    let num_to_abs: HashMap<i64, i64> = numbering.num.iter()
        .map(|n| (n.num_id, n.abstract_num_id.value))
        .collect();

    // Build one `NumberingLevelDef` from a `<w:lvl>` definition (§17.9.6).
    let build_level = |level: &ooxml_wml::types::Level| -> NumberingLevelDef {
        let format = level.num_fmt.as_ref()
            .map(|f| f.value)
            .unwrap_or(STNumberFormat::Decimal);
        let lvl_text = level.lvl_text.as_ref()
            .and_then(|t| t.value.as_deref())
            .unwrap_or("");
        let start = level.start.as_ref().map(|s| s.value).unwrap_or(1);
        // §17.9.6 lvlRestart: 1-based index of the earliest level whose use
        // restarts this level. Omitted → restart on any earlier level (None
        // here, resolved at counter time). 0 → never restart.
        let lvl_restart = level.lvl_restart.as_ref().map(|d| d.value);

        // §17.9.28 w:suff — separator between marker and text; omitted → tab.
        let suffix = level.suff.as_ref()
            .map(|s| s.value)
            .unwrap_or(ooxml_wml::types::STLevelSuffix::Tab);

        NumberingLevelDef {
            format,
            counter: crate::wml::numbering::counter_style(
                &format,
                level.num_fmt.as_ref().and_then(|f| f.format.as_deref()),
            ),
            lvl_text: crate::wml::numbering::level_text(lvl_text),
            list: 0,
            start,
            start_override: None,
            p_style: level.paragraph_style.as_ref().map(|s| s.value.as_str().into()),
            lvl_restart,
            // §17.9.22: the level's paragraph properties, applied in layout.
            p_pr: level.p_pr.as_deref().cloned().map(Rc::new),
            legal: crate::check_toggle(&level.is_lgl).unwrap_or(false),
            jc: level.lvl_jc.as_ref().map_or_else(Default::default, |j| crate::wml::numbering::MarkerJc::from_st(j.value)),
            null_text: level.lvl_text.as_ref().and_then(|t| t.null.as_deref()).is_some_and(crate::on_off),
            suffix,
            // §17.9.24 — the level's own rPr formats the numbering text. This
            // closure receives the already-override-resolved lvl (§17.9.8
            // whole-level replacement), so an override's rPr comes free.
            rpr: Rc::new(level.r_pr.as_ref().map(|r| MarkerRunOverrides::from_rpr(r)).unwrap_or_default()),
            // §17.9.9: a bullet the part does not define, or one that holds
            // no picture, leaves the level its text.
            picture: level.lvl_pic_bullet_id.as_ref().and_then(|id| pictures.get(&id.value)).cloned(),
        }
    };

    // Many instances number with one `w:lvl`, and can with every one there is:
    // each is read once and shared.
    let mut built: HashMap<*const ooxml_wml::types::Level, NumberingLevelDef> = HashMap::new();
    for inst in &numbering.num {
        let abs_id = inst.abstract_num_id.value;
        let Some(mut abs) = abstract_map.get(&abs_id).copied() else { continue };
        // §17.9.21 numStyleLink: this abstractNum is a REFERENCE to a numbering
        // style; the style's pPr/numPr/numId names the num whose abstractNum
        // (carrying the matching w:styleLink, §17.9.27) holds the real levels.
        // Word emits one hop; cap the walk so malformed cycles terminate.
        //
        // Settled semantics (floors — changing any needs a deliberate decision):
        // - ANY chase failure (missing style, no pPr/numPr, target num/abstract
        //   missing) → break → fall back to the current abstract as-is. A
        //   level-less linking abstract then produces no map entries and the
        //   synthesized-bullet default (numbering.rs) keeps a marker — the
        //   §17.9.27 degrade precedent ("references a style which does not
        //   exist → shall not be the underlying properties").
        // - An abstract carrying BOTH numStyleLink and its own lvl children:
        //   the chase wins (§17.9.21 first sentence — a reference abstract
        //   "does not contain the actual numbering properties"); its own lvls
        //   serve only as chase-failure fallback.
        // - w:styleLink (§17.9.27) gets NO code — it is the declaration side /
        //   "friendly name"; its presence must not suppress anything, and on an
        //   abstract that also carries numStyleLink, numStyleLink wins.
        // - The chase reads the named style's OWN pPr/numPr only — no
        //   basedOn-chain walk (Word writes numPr directly on numbering styles).
        // - Depth cap 8, no visited set (the cap alone terminates cycles).
        // - The target must be a NUMBERING style (§17.9.21 "a numbering style
        //   stored in the document"); a wrong-typed styleId match is ignored,
        //   mirroring §17.9.23's sibling rule for wrong-typed references.
        for _ in 0..8 {
            let Some(next) = abs.num_style_link.as_ref()
                .and_then(|l| style_ctx.style(&l.value))
                .filter(|s| s.r#type == Some(ooxml_wml::types::STStyleType::Numbering))
                .and_then(|s| s.p_pr.as_ref())
                .and_then(|p| p.num_pr.as_ref())
                .and_then(|np| np.num_id.as_deref()).map(|n| n.value)
                .and_then(|nid| num_to_abs.get(&nid))
                .and_then(|aid| abstract_map.get(aid)).copied()
            else { break };
            abs = next;
        }

        // §17.9.8/9 instance overrides keyed by ilvl: an optional whole-level
        // `<w:lvl>` replacement and/or a `<w:startOverride>` restart value
        // (§17.9.26). A replacement level's own `w:start` seeds the list's
        // sequence only when this instance is the first to use the level;
        // unlike startOverride it does not reset a running one (not measured
        // in Word).
        // FLOOR: overrides stay keyed on the REFERENCING instance and apply to
        // the (possibly chased) abstract's levels; lvlOverrides on the
        // intermediate/DEFINING num are NOT merged — Word emits bare
        // `<w:num><w:abstractNumId/></w:num>` for style-backing instances, so
        // this is untestable against the corpus.
        let mut override_lvl: HashMap<i64, &ooxml_wml::types::Level> = HashMap::new();
        let mut override_start: HashMap<i64, i64> = HashMap::new();
        for ov in &inst.lvl_override {
            let il = ov.ilvl;
            if let Some(ref l) = ov.lvl {
                override_lvl.insert(il, l.as_ref());
            }
            if let Some(ref s) = ov.start_override {
                override_start.insert(il, s.value);
            }
        }

        for level in abs.lvl.iter().filter(|l| (0..LEVELS).contains(&l.ilvl)).take(LEVELS as usize) {
            // A whole-level override replaces the abstract definition (§17.9.8);
            // a bare startOverride only resets the start value (§17.9.9).
            let il = level.ilvl;
            let src = override_lvl.get(&il).copied().unwrap_or(level);
            let start_ov = override_start.get(&il).copied();
            // Counters belong to the instance's own abstract list, not the one
            // a numStyleLink chase reached (a distinct abstract id).
            let def = built.entry(src).or_insert_with(|| build_level(src)).clone();
            map.insert((inst.num_id, il), NumberingLevelDef { list: abs_id, start_override: start_ov, ..def });
        }
    }

    map
}

// ─── The default paragraph and table styles ─────────────────────────────────

/// Keys under which the document's default paragraph and table styles are
/// registered in the style map. NUL cannot appear in XML, so no real styleId
/// can collide with them.
pub(crate) const DEFAULT_PARAGRAPH_STYLE_KEY: &str = "\u{0}default-paragraph-style";
pub(crate) const DEFAULT_TABLE_STYLE_KEY: &str = "\u{0}default-table-style";

/// §17.7.4.17: the default paragraph style "applies to every paragraph that
/// carries no pStyle", and the default table style to every table with no
/// tblStyle. Each is the style of its type with `w:default` true (an absent
/// `w:type` means paragraph); when several claim it, the last one in the part
/// wins. Word writes Normal paragraphs without a pStyle, so most body text
/// reaches its Normal style only through this rule.
///
/// Registered once at load as alias entries whose `basedOn` is the default
/// style, so a style-chain walk that starts from the key reaches it in one
/// keyed lookup. Picked from `styles.style` (document order), not from the
/// context's map, which has none.
pub(crate) fn register_default_styles(
    ctx: &mut ooxml_wml::ext::StyleContext,
    styles: &ooxml_wml::types::Styles,
) {
    use ooxml_wml::types::{CTString, STStyleType, Style};
    for (key, kind) in [(DEFAULT_PARAGRAPH_STYLE_KEY, STStyleType::Paragraph), (DEFAULT_TABLE_STYLE_KEY, STStyleType::Table)] {
        let default_id = styles
            .style
            .iter()
            .rev()
            .filter(|s| {
                s.r#type.unwrap_or(STStyleType::Paragraph) == kind
                    && s.default.as_deref().is_some_and(crate::on_off)
            })
            .find_map(|s| s.style_id.clone());
        if let Some(id) = default_id {
            ctx.styles.insert(
                key.to_string(),
                Style {
                    based_on: Some(Box::new(CTString { value: id })),
                    ..Default::default()
                },
            );
        }
    }
}

/// The default paragraph style's id, if the document declares one.
pub(crate) fn default_paragraph_style_id(ctx: &ooxml_wml::ext::StyleContext) -> Option<&str> {
    ctx.style(DEFAULT_PARAGRAPH_STYLE_KEY)
        .and_then(|alias| alias.based_on.as_ref())
        .map(|b| b.value.as_str())
}

// ─── Built-in header/footer styles ──────────────────────────────────────────

/// WORD-BEHAVIOR (no ECMA definition — the same precedent as the default for an
/// absent compatibilityMode): real documents reference `<w:pStyle
/// w:val="Header"/>` / `"Footer"` on hdr/ftr paragraphs without defining them
/// in styles.xml; Word then applies its Normal.dotm built-ins (§17.7.4.5/.6
/// acknowledge app-side latent styles but do not define their content): tabs
/// center@4680 + right@9360 twips, spacing after=0 line=240 lineRule=auto,
/// basedOn the document's default paragraph style. The positions are FIXED in
/// the style definition — Word does NOT recompute them per page size (A4 docs
/// from a US template keep 4680/9360; A4-locale templates carry 4819/9638 —
/// no locale detection is attempted, a deliberate floor).
/// Insert-only-when-absent: a styles.xml definition always masks this.
///
/// FLOORS (deliberate): only Header/Footer are synthesized (other latent
/// built-ins — Heading1-9, TOC, ListParagraph, … — still fall back to bare
/// document defaults); matching is by exact styleId "Header"/"Footer" (Word's
/// canonical en emission — localized ids like "Kopfzeile" and name-based
/// latent aliasing are not chased); the linked character styles HeaderChar/
/// FooterChar are not synthesized (no layout effect without an rStyle ref).
pub(crate) fn inject_builtin_hdr_ftr_styles(ctx: &mut ooxml_wml::ext::StyleContext) {
    use ooxml_wml::types::{
        CTPPrGeneral, CTSpacing, CTString, CTTabStop, CTTabs, STLineSpacingRule, STStyleType,
        STTabJc, Style,
    };
    // basedOn target: the document's default paragraph style (Word chains the
    // built-ins off Normal), as `register_default_styles` picked it,
    // which must run first. A missing target breaks safely — the style-chain
    // collector tolerates dangling basedOn ids.
    let default_para_id = default_paragraph_style_id(ctx).unwrap_or("Normal").to_string();
    for (id, name) in [("Header", "header"), ("Footer", "footer")] {
        if ctx.styles.contains_key(id) {
            continue;
        }
        ctx.styles.insert(
            id.to_string(),
            Style {
                r#type: Some(STStyleType::Paragraph),
                style_id: Some(id.to_string()),
                name: Some(Box::new(CTString { value: name.to_string() })),
                based_on: Some(Box::new(CTString { value: default_para_id.clone() })),
                p_pr: Some(Box::new(CTPPrGeneral {
                    tabs: Some(Box::new(CTTabs {
                        tab: vec![
                            CTTabStop { value: STTabJc::Center, leader: None, pos: "4680".into() },
                            CTTabStop { value: STTabJc::Right, leader: None, pos: "9360".into() },
                        ],
                        ..Default::default()
                    })),
                    spacing: Some(Box::new(CTSpacing {
                        after: Some("0".into()),
                        line: Some("240".into()),
                        line_rule: Some(STLineSpacingRule::Auto),
                        ..Default::default()
                    })),
                    ..Default::default()
                })),
                ..Default::default()
            },
        );
    }
}

// ─── Section builder ───────────────────────────────────────────────────────

/// A section ends at a paragraph carrying `w:sectPr` (§17.6.18). When that
/// paragraph sits inside a block-level content control or custom XML element
/// (§17.5.2.29, §17.5.1.6), the wrapper is replaced by its child blocks so the
/// section split below can see the break. Wrappers holding no section break
/// are kept: layout unwraps them anyway.
fn unwrap_section_breaks(blocks: Vec<BlockContent>) -> Vec<BlockContent> {
    use ooxml_wml::types::BlockContentChoice as C;
    fn ends_section(p: &ooxml_wml::types::Paragraph) -> bool {
        p.p_pr.as_ref().and_then(|ppr| ppr.sect_pr.as_ref()).is_some()
    }
    fn holds_break(children: &[C]) -> bool {
        children.iter().any(|c| match c {
            C::P(p) => ends_section(p),
            C::Sdt(s) => s.sdt_content.as_ref().is_some_and(|c| holds_break(&c.block_content)),
            C::CustomXml(c) => holds_break(&c.block_content),
            _ => false,
        })
    }
    fn lift(children: Vec<C>, out: &mut Vec<BlockContent>) {
        for c in children {
            match c {
                C::P(p) => out.push(BlockContent::P(p)),
                C::Tbl(t) => out.push(BlockContent::Tbl(t)),
                C::Sdt(s) if s.sdt_content.as_ref().is_some_and(|c| holds_break(&c.block_content)) => {
                    lift(s.sdt_content.map(|c| c.block_content).unwrap_or_default(), out);
                }
                C::CustomXml(c) if holds_break(&c.block_content) => lift(c.block_content, out),
                C::Sdt(s) => out.push(BlockContent::Sdt(s)),
                C::CustomXml(c) => out.push(BlockContent::CustomXml(c)),
                _ => {}
            }
        }
    }
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            BlockContent::Sdt(s) if s.sdt_content.as_ref().is_some_and(|c| holds_break(&c.block_content)) => {
                lift(s.sdt_content.map(|c| c.block_content).unwrap_or_default(), &mut out);
            }
            BlockContent::CustomXml(c) if holds_break(&c.block_content) => lift(c.block_content, &mut out),
            other => out.push(other),
        }
    }
    out
}

/// Whether the on/off setting `name` (an element of `word/settings.xml`) is
/// on: present with no `w:val`, or `w:val` of `true`, `on` or `1`
/// (§17.17.4 `ST_OnOff`). Absent is off.
pub(crate) fn settings_on_off(settings_xml: &str, name: &str) -> bool {
    settings_value(settings_xml, name).is_some_and(|v| v.as_deref().is_none_or(crate::on_off))
}

/// The `val` of the setting `name`, `Some(None)` where it is there without one.
pub(crate) fn settings_value(settings_xml: &str, name: &str) -> Option<Option<String>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(settings_xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == name.as_bytes() => {
                return Some(e.attributes().flatten()
                    .find(|a| a.key.local_name().as_ref() == b"val")
                    .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned())));
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

pub(crate) fn build_sections<R: std::io::Read + std::io::Seek>(
    doc: &mut ooxml_wml::Document<R>,
    theme: &crate::engine::fonts::ThemeFonts,
) -> Vec<Section> {
    let even_odd = doc.package_mut().read_part_string("word/settings.xml")
        .is_ok_and(|xml| settings_on_off(&xml, "evenAndOddHeaders"));
    let doc_notes = crate::wml::notes::SectionNotes::from_settings(
        doc.package_mut().read_part("word/settings.xml").ok().as_deref(),
    );

    let body_sect_pr = doc.body().section_properties().cloned();
    let blocks = unwrap_section_breaks(std::mem::take(&mut doc.body_mut().block_content));

    let mut sections: Vec<Section> = Vec::new();
    let mut current_blocks: Vec<BlockContent> = Vec::new();

    for block in blocks {
        let is_section_end = matches!(&block, BlockContent::P(para)
            if para.p_pr.as_ref().and_then(|ppr| ppr.sect_pr.as_ref()).is_some());

        current_blocks.push(block);

        if is_section_end {
            let sect_pr = match current_blocks.last() {
                Some(BlockContent::P(para)) => para.p_pr.as_ref()
                    .and_then(|ppr| ppr.sect_pr.as_ref())
                    .map(|sp| sp.as_ref()),
                _ => None,
            };
            if let Some(sect_pr) = sect_pr {
                let geometry = PageGeometry::from_sect_pr(sect_pr, theme);
                let hdr_ftr = load_section_hdr_ftr(doc, &sect_pr.header_footer_refs, sect_pr.has_title_page(), even_odd);
                let (break_type, page_numbering) = (SectionBreakType::of(sect_pr), PageNumbering::of(sect_pr));
                let notes = doc_notes.section(sect_pr);
                sections.push(Section {
                    blocks: std::mem::take(&mut current_blocks),
                    geometry,
                    hdr_ftr,
                    break_type,
                    page_numbering,
                    notes,
                });
            }
        }
    }

    // Remaining blocks belong to the last section (body-level sectPr).
    // The body sectPr's `w:type` describes how this final section *begins*
    // relative to the previous one — so a body-level `continuous` must be
    // honored (it was previously hardcoded to NextPage, dropping that type).
    let (geometry, hdr_ftr, break_type, page_numbering, notes) = if let Some(ref sect_pr) = body_sect_pr {
        let geo = PageGeometry::from_sect_pr(sect_pr, theme);
        let hf = load_section_hdr_ftr(doc, &sect_pr.header_footer_refs, sect_pr.has_title_page(), even_odd);
        (geo, hf, SectionBreakType::of(sect_pr), PageNumbering::of(sect_pr), doc_notes.section(sect_pr))
    } else {
        (PageGeometry::us_letter(), SectionHdrFtr::empty(false, even_odd),
            SectionBreakType::NextPage, PageNumbering::default(), doc_notes)
    };
    sections.push(Section {
        blocks: current_blocks,
        geometry,
        hdr_ftr,
        break_type,
        page_numbering,
        notes,
    });

    // §17.10.1/§17.10.2: a section that omits a header/footer TYPE inherits that
    // type from the RESOLVED previous section (per-type). Processing left→right
    // means sections[i-1] is already fully resolved, so inheritance chains across
    // 3+ sections. Section 0 never inherits (first-section blank-on-omit).
    for i in 1..sections.len() {
        let (left, right) = sections.split_at_mut(i);
        inherit_hdr_ftr(&mut right[0].hdr_ftr, &left[i - 1].hdr_ftr);
    }

    sections
}

pub(crate) fn load_section_hdr_ftr<R: std::io::Read + std::io::Seek>(
    doc: &mut ooxml_wml::Document<R>,
    refs: &[HeaderFooterRef],
    title_pg: bool,
    even_odd: bool,
) -> SectionHdrFtr {
    let mut hf = SectionHdrFtr::empty(title_pg, even_odd);

    for r in refs {
        let hf_rel_id = match r {
            HeaderFooterRef::HeaderReference(h) => &h.id,
            HeaderFooterRef::FooterReference(f) => &f.id,
        };
        let part = doc.doc_relationships().get(hf_rel_id).map(|rel| document_target(&rel.target));
        if let Some(path) = &part {
            if !hf.part_paths.contains(path) {
                hf.part_paths.push(path.clone());
            }
        }
        let slot = match r {
            HeaderFooterRef::HeaderReference(h) => HdrFtrSlot::of(h.r#type).part_index(true),
            HeaderFooterRef::FooterReference(f) => HdrFtrSlot::of(f.r#type).part_index(false),
        };
        hf.slot_parts[slot] = part;

        match r {
            HeaderFooterRef::HeaderReference(href) => {
                let content = doc.get_header(&href.id)
                    .ok()
                    .map(|h| h.block_content);
                match href.r#type {
                    STHdrFtr::Default => hf.default_header = content,
                    STHdrFtr::First => hf.first_header = content,
                    STHdrFtr::Even => hf.even_header = content,
                }
            }
            HeaderFooterRef::FooterReference(fref) => {
                let content = doc.get_footer(&fref.id)
                    .ok()
                    .map(|f| f.block_content);
                match fref.r#type {
                    STHdrFtr::Default => hf.default_footer = content,
                    STHdrFtr::First => hf.first_footer = content,
                    STHdrFtr::Even => hf.even_footer = content,
                }
            }
        }
    }

    hf
}

/// The package path of the main document's relationship target `target`.
fn document_target(target: &str) -> String {
    if target.starts_with('/') {
        target.trim_start_matches('/').to_string()
    } else {
        format!("word/{}", target.trim_start_matches("word/").trim_start_matches('/'))
    }
}

/// Fill each of the 6 hdr/ftr slots this section did NOT define from the
/// previous (already-resolved) section, per-type (§17.10.1/§17.10.2). Only when
/// at least one slot is actually inherited do we union the previous section's
/// `part_paths` (deduped) so the CLONED blocks' relationships still resolve in
/// extract_hdr_ftr_rels. title_pg (per-section, from this section's own flag)
/// and even_odd (doc-global) are left untouched.
fn inherit_hdr_ftr(cur: &mut SectionHdrFtr, prev: &SectionHdrFtr) {
    let mut inherited = false;
    macro_rules! carry { ($field:ident, $slot:ident, $header:expr) => {
        if cur.$field.is_none() {
            if let Some(b) = &prev.$field {
                let i = HdrFtrSlot::$slot.part_index($header);
                cur.$field = Some(b.clone());
                cur.slot_parts[i] = prev.slot_parts[i].clone();
                inherited = true;
            }
        }
    }; }
    carry!(default_header, Default, true); carry!(first_header, First, true); carry!(even_header, Even, true);
    carry!(default_footer, Default, false); carry!(first_footer, First, false); carry!(even_footer, Even, false);
    if inherited {
        for p in &prev.part_paths {
            if !cur.part_paths.contains(p) { cur.part_paths.push(p.clone()); }
        }
    }
}

/// A relationship id of a part other than the main document (a header, a
/// footer, the numbering part), made unique across the package:
/// `<part>::<rId>`. Each part has its own relationships (OPC, ECMA-376 Part
/// 2), so two parts that both use `rId1` mean different targets; every lookup
/// keyed by such a part's relationship goes through this name.
pub(crate) fn part_rel_id(part: &str, id: &str) -> String {
    format!("{part}::{id}")
}

/// The package path of the relationship target `target` of the part `part`:
/// an absolute target without its leading slash, a relative one joined to
/// the part's folder.
///
/// Declared: a `..` in a relative target is not resolved, so its part is
/// not found. The package layer's resolver, which resolves it
/// (`engine::opc::resolve_target`), is built only with the sheet and slide
/// formats.
fn part_target(part: &str, target: &str) -> String {
    if target.starts_with('/') {
        target.trim_start_matches('/').to_string()
    } else if let Some(slash) = part.rfind('/') {
        format!("{}/{}", &part[..slash], target)
    } else {
        target.to_string()
    }
}

/// Load the image part at `path` into `images` under `key`, its type named
/// by its extension. A key already loaded is not read again; a part the
/// package does not hold loads nothing, and its picture draws the
/// placeholder.
fn load_image<R: std::io::Read + std::io::Seek>(
    doc: &mut ooxml_wml::Document<R>,
    path: &str,
    key: String,
    images: &mut HashMap<String, ImageBytes>,
) {
    if images.contains_key(&key) {
        return;
    }
    if let Ok(data) = doc.package_mut().read_part(path) {
        images.insert(key, ImageBytes { mime: crate::engine::images::mime_from_path(path), data });
    }
}

/// The link target ([`link_target`]) of a relationship that is an external
/// hyperlink (§17.16.22), else `None`. Per OPC (ECMA-376 Part 2) an absent TargetMode is
/// Internal, and an Internal target is a package part path resolved relative
/// to its part: reporting it as a URL misled consumers into treating
/// "attachedPart.xml" (or worse) as a navigable href.
pub(crate) fn external_link(rel_type: &str, external: bool, target: &str) -> Option<Rc<str>> {
    (rel_type.contains("/hyperlink") && external).then(|| link_target("url", target)).flatten()
}

/// Where a document keeps what the relationships of its parts name: the pictures
/// and the charts by the ids drawings use, and the URLs of links.
pub(crate) struct RelTargets<'a> {
    pub(crate) images: &'a mut HashMap<String, ImageBytes>,
    pub(crate) charts: &'a mut HashMap<String, Vec<u8>>,
    pub(crate) links: &'a mut HashMap<String, Rc<str>>,
}

impl RelTargets<'_> {
    /// Load what the `.rels` of the part at `part` names, each under its
    /// part-unique id ([`part_rel_id`]); a chart part's XML under
    /// `chart::<part>::<rId>`, the key its drawing resolves to once rewritten.
    /// Returns the image and chart relationships' part-unique ids by their own, or
    /// nothing if the part has no relationships.
    fn load_part<R: std::io::Read + std::io::Seek>(&mut self, doc: &mut ooxml_wml::Document<R>, part: &str) -> HashMap<String, String> {
        let mut remap: HashMap<String, String> = HashMap::new();
        let Ok(part_rels) = doc.package_mut().read_part_relationships(part) else { return remap };
        for rel in part_rels.iter() {
            let namespaced_id = part_rel_id(part, &rel.id);
            if let Some(url) = external_link(&rel.relationship_type, rel.is_external(), &rel.target) {
                self.links.insert(namespaced_id, url);
            } else if rel.relationship_type.ends_with("/chart") {
                remap.insert(rel.id.clone(), namespaced_id.clone());
                if let Ok(xml) = doc.package_mut().read_part(&part_target(part, &rel.target)) {
                    self.charts.insert(format!("chart::{namespaced_id}"), xml);
                }
            } else if rel.relationship_type.contains("/image") {
                remap.insert(rel.id.clone(), namespaced_id.clone());
                load_image(doc, &part_target(part, &rel.target), namespaced_id, self.images);
            }
        }
        remap
    }
}

/// Resolve a section's header and footer parts' relationships against each
/// part's own `.rels`: load what they name into `targets`, and rewrite every
/// reference in the slots' blocks to its part-unique id.
pub(crate) fn extract_hdr_ftr_rels<R: std::io::Read + std::io::Seek>(
    doc: &mut ooxml_wml::Document<R>,
    hdr_ftr: &mut SectionHdrFtr,
    targets: &mut RelTargets,
) {
    let remaps: HashMap<String, HashMap<String, String>> =
        hdr_ftr.part_paths.iter().map(|part| (part.clone(), targets.load_part(doc, part))).collect();

    // Each slot with its own part's ids, not every slot with every part's.
    let slots = [
        (&mut hdr_ftr.default_header, HdrFtrSlot::Default, true),
        (&mut hdr_ftr.first_header, HdrFtrSlot::First, true),
        (&mut hdr_ftr.even_header, HdrFtrSlot::Even, true),
        (&mut hdr_ftr.default_footer, HdrFtrSlot::Default, false),
        (&mut hdr_ftr.first_footer, HdrFtrSlot::First, false),
        (&mut hdr_ftr.even_footer, HdrFtrSlot::Even, false),
    ];
    let no_remap = HashMap::new();
    for (blocks, slot, header) in slots {
        let part = hdr_ftr.slot_parts[slot.part_index(header)].as_ref();
        let (Some(blocks), Some(part)) = (blocks.as_mut(), part) else { continue };
        rewrite_blocks(blocks, part, remaps.get(part).unwrap_or(&no_remap));
    }
}

/// The same for the footnotes or endnotes `notes`, whose part the main document
/// has a relationship of the type `/footnotes` or `/endnotes`, `rel_type`, to.
pub(crate) fn extract_note_rels<R: std::io::Read + std::io::Seek>(
    doc: &mut ooxml_wml::Document<R>,
    rel_type: &str,
    notes: &mut HashMap<i64, FootnoteEndnote>,
    targets: &mut RelTargets,
) {
    if notes.is_empty() {
        return;
    }
    let part = doc.doc_relationships().iter().find(|rel| rel.relationship_type.ends_with(rel_type)).map(|rel| document_target(&rel.target));
    let Some(part) = part else { return };
    let remap = targets.load_part(doc, &part);
    notes.values_mut().for_each(|note| rewrite_blocks(&mut note.block_content, &part, &remap));
}

/// Rewrite the relationship references in `blocks`, which are of the part
/// `part`, at any depth (tables, content controls, hyperlinks, text boxes), as
/// [`rewrite_rel_ids`] does.
fn rewrite_blocks(blocks: &mut [BlockContent], part: &str, remap: &HashMap<String, String>) {
    crate::wml::content_walk::for_each_content_mut(blocks, &mut |content| match content {
        ContentMut::Hyperlink(h) => {
            if let Some(id) = h.id.as_mut() {
                *id = part_rel_id(part, id);
            }
        }
        ContentMut::Run(run) => {
            for rc in &mut run.run_content {
                let children = match rc {
                    RunContent::Drawing(d) => &mut d.extra_children,
                    RunContent::Pict(p) => &mut p.extra_children,
                    RunContent::Object(o) => &mut o.extra_children,
                    _ => continue,
                };
                for child in children {
                    if let ooxml_xml::RawXmlNode::Element(ref mut elem) = child.node {
                        rewrite_rel_ids(elem, part, remap);
                    }
                }
            }
        }
    });
}

/// Rewrite the relationship references in a drawing's or a legacy
/// drawing's markup to their part-unique ids: a picture's `a:blip@r:embed`,
/// a VML picture's `v:imagedata@r:id` or `@o:relid` (Part 4 §19.1.2.11,
/// [`names_imagedata_rel`]) and a chart's `c:chart@r:id` (§21.2.2.27)
/// through `remap`, which holds the part's image and chart relationships,
/// and a hyperlink's `w:hyperlink@r:id` (§17.16.22) in a text box's content
/// always, so that a link the part does not define resolves to nothing
/// rather than to the main document's relationship of the same id.
pub(crate) fn rewrite_rel_ids(elem: &mut ooxml_xml::RawXmlElement, part: &str, remap: &HashMap<String, String>) {
    let local = xml_local_name(&elem.name);
    let references = |attr: &str| match local {
        "blip" => xml_local_name(attr) == "embed",
        "chart" | "hyperlink" => xml_local_name(attr) == "id",
        "imagedata" => names_imagedata_rel(attr),
        _ => false,
    };
    for (attr_name, attr_val) in &mut elem.attributes {
        if !references(attr_name) {
            continue;
        }
        if local == "hyperlink" {
            *attr_val = part_rel_id(part, attr_val);
        } else if let Some(new_id) = remap.get(attr_val.as_str()) {
            *attr_val = new_id.clone();
        }
    }
    for child in &mut elem.children {
        if let ooxml_xml::RawXmlNode::Element(ref mut child_elem) = child {
            rewrite_rel_ids(child_elem, part, remap);
        }
    }
}

#[cfg(test)]
mod rewrite_tests {
    use super::*;

    /// A `v:imagedata`'s relationship, its `r:id` or `o:relid`, takes its
    /// part's id; its `id` with no prefix names the element, and is left as
    /// written even where it reads as a relationship id of the part.
    #[test]
    fn a_vml_pictures_relationship_takes_its_parts_id_and_its_own_id_stays() {
        let mut imagedata = ooxml_xml::RawXmlElement {
            name: "v:imagedata".to_owned(),
            attributes: [("id", "rId1"), ("r:id", "rId1"), ("o:relid", "rId2")]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .to_vec(),
            children: Vec::new(),
            self_closing: true,
        };
        let remap = HashMap::from([("rId1", "hdr::rId1"), ("rId2", "hdr::rId2")].map(|(k, v)| (k.to_owned(), v.to_owned())));
        rewrite_rel_ids(&mut imagedata, "hdr", &remap);
        let got: Vec<(&str, &str)> = imagedata.attributes.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(got, [("id", "rId1"), ("r:id", "hdr::rId1"), ("o:relid", "hdr::rId2")]);
    }
}

#[cfg(test)]
mod inherit_tests {
    use super::*;
    use ooxml_wml::ext::ParagraphExt;
    use std::io::{Cursor, Write};

    // Two sections: section 1 defines a default header+footer via a
    // paragraph-embedded sectPr; section 2 (the body-level sectPr) declares ONLY
    // pgSz+pgMar — no header/footerReference. Per §17.10.1/§17.10.2 section 2
    // inherits section 1's default header+footer.
    fn two_section_omitted_ref_docx() -> Vec<u8> {
        const CT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#;
        const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
        const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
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
  </w:body>
</w:document>"#;
        const DOC_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
</Relationships>"#;
        const HEADER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t>Inherited Header</w:t></w:r></w:p></w:hdr>"#;
        const FOOTER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t>Inherited Footer</w:t></w:r></w:p></w:ftr>"#;
        let parts: &[(&str, &str)] = &[
            ("[Content_Types].xml", CT),
            ("_rels/.rels", ROOT_RELS),
            ("word/document.xml", DOC),
            ("word/_rels/document.xml.rels", DOC_RELS),
            ("word/header1.xml", HEADER),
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

    // §17.10.1/§17.10.2 — section 2 omits ALL hdr/ftr refs; post-fix it inherits
    // section 1's default header+footer (per-type), and section 1's part_paths are
    // unioned in so the cloned blocks' rels still resolve. Pre-fix (no post-pass)
    // section 2's slots stay None → the first `is_some()` assert panics.
    #[test]
    fn section_omitting_refs_inherits_previous_hdr_ftr() {
        let mut doc =
            ooxml_wml::Document::from_reader(Cursor::new(two_section_omitted_ref_docx())).expect("parse");
        let sections = build_sections(&mut doc, &crate::engine::fonts::ThemeFonts::empty());
        assert_eq!(sections.len(), 2, "two sections expected");

        let hf1 = &sections[1].hdr_ftr;
        assert!(hf1.default_header.is_some(), "section 2 must INHERIT section 1's default header");
        assert!(hf1.default_footer.is_some(), "section 2 must INHERIT section 1's default footer");

        // Prove the inherited content is section 1's, via ParagraphExt::text().
        let hdr_text: String = hf1.default_header.as_ref().unwrap().iter()
            .filter_map(|b| match b { BlockContent::P(p) => Some(p.text()), _ => None })
            .collect();
        assert!(hdr_text.contains("Inherited Header"), "inherited header text mismatch: {hdr_text:?}");

        // part_paths must be unioned so the inherited blocks' rels resolve.
        assert!(hf1.part_paths.iter().any(|p| p.contains("header1.xml")),
            "inherited part_paths must include header1.xml: {:?}", hf1.part_paths);

        // Section 1 keeps its OWN refs (unchanged).
        assert!(sections[0].hdr_ftr.default_header.is_some());
    }
}
