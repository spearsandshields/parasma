//! Running heads: a STYLEREF field (§17.16.5.59) in a header or footer shows
//! the text of a paragraph of the style it names, chosen again for each page.
//!
//! The paragraph, as Word chooses it (measured in Word; the spec's rule for
//! a printed document): the first paragraph of the style on the page, the
//! last one with `\l`; on a page with none, the last one before the page;
//! before the first one, the first one after the page. A paragraph in a
//! table cell counts.
//!
//! At load, [`mark_sections`] finds the styles the headers and footers name
//! and which of their slots hold a running head. The body's paragraphs of
//! those styles are listed as their caches are built ([`collect`]). Once
//! every page is known, the field pass builds [`RunningHeads`] and publishes
//! it ([`publish`]) while it lays out each header and footer again for its
//! page; the line breaker reads the page's text through [`field_text`].
//!
//! The text is the paragraph's as it is laid out, without its list number. A
//! line break in it breaks the head's line, as in Word (measured). A field
//! locked with `w:fldLock` keeps its stored result, as in Word (measured).
//!
//! Declared:
//! - The header or footer keeps the height its stored result reserved
//!   (`run_layout_impl`'s field pass). Word moves the body for a taller
//!   running head, page by page (measured).
//! - Not measured in Word: capitals set by `caps` or `smallCaps` show as
//!   capitals, hidden text is left out, and a tab is a tab.
//! - A STYLEREF naming a character style, one asking for the paragraph's
//!   number or position (`\n`, `\p`, `\r`, `\w`), one whose style has no
//!   paragraph, and one whose argument names no style keep their stored
//!   result. Word shows the head, the number, or an error text (which of
//!   them, and the error's wording, not measured). `\t` on its own shows the
//!   head, as the spec has it (not measured).
//! - A STYLEREF in a text box in a header or footer is not found by the load
//!   scan, so its band is not laid out again for it; a paragraph of the
//!   style in a text box or a note is not looked at.
//! - A STYLEREF in the body, a note or a text box keeps its stored result
//!   (the spec searches back from the field there).

use std::cell::RefCell;

use ooxml_wml::ext::StyleContext;
use ooxml_wml::types::{BlockContent, STStyleType};

use crate::field::{self, FieldInstruction, TextCase};
use crate::wml::content_walk;
use crate::wml::hdr_ftr::HdrFtrSlot;
use crate::wml::loader::Section;
use crate::wml::page::{BlockCache, CellBlock, PageElement, PageLayout, PARA_SENTINEL};
use crate::wml::paragraph::ParagraphCache;
use crate::wml::select::ParaMeta;
use crate::wml::table::TableCache;

/// The paragraph style a STYLEREF argument names: the paragraph style whose
/// name it is, ignoring case, or for a number 1 to 9, the style named
/// "heading N". Measured in Word: "heading 1" and a custom style's name
/// resolve, `1` is heading 1, and neither a style's id nor a localized name
/// ("Überschrift 1" in an English Word) does.
fn paragraph_style<'a>(arg: &str, ctx: &'a StyleContext) -> Option<&'a str> {
    // Both sides are lowered by this one rule, char by char: `str::to_lowercase`
    // lowers a word-final capital sigma to final sigma, which this does not.
    fn lower(s: &str) -> impl Iterator<Item = char> + '_ {
        s.chars().flat_map(char::to_lowercase)
    }
    let name: String = match arg.parse::<u8>() {
        Ok(level @ 1..=9) => format!("heading {level}"),
        _ => lower(arg).collect(),
    };
    // Two styles may share a name: the least id decides, so every run of the
    // layout picks the same one.
    ctx.styles
        .iter()
        .filter(|(_, s)| s.r#type.unwrap_or(STStyleType::Paragraph) == STStyleType::Paragraph)
        .filter(|(_, s)| s.name.as_ref().is_some_and(|n| lower(&n.value).eq(name.chars())))
        .map(|(id, _)| id.as_str())
        .min()
}

/// A field instruction that is a running head: the paragraph style it names,
/// whether it wants the last paragraph on the page (`\l`), and its `\*` case.
struct Reference<'a> {
    style: &'a str,
    last: bool,
    case: Option<TextCase>,
}

fn reference<'a>(instr: &str, ctx: &'a StyleContext) -> Option<Reference<'a>> {
    let FieldInstruction::StyleRef {
        style,
        last,
        numbered: false,
        sw,
    } = field::parse(instr)
    else {
        return None;
    };
    Some(Reference {
        style: paragraph_style(&style, ctx)?,
        last,
        case: sw.text_case(),
    })
}

/// Each field instruction in `blocks`' paragraphs, a simple field's once:
/// the complex fields' instruction text up to their `separate` or `end`
/// mark (§17.16.18), and the simple fields' `instr` (§17.16.19).
///
/// This gathers instruction text as the line breaker's field frames do
/// (`linebreak::collect_items`). It is kept apart because that machine is
/// tied to laying runs out: it resolves each field as it ends and queues
/// what it shows, where this scan runs at load, before any layout, and
/// only wants the instructions.
fn instructions(blocks: &[BlockContent], mut each: impl FnMut(&str)) {
    use ooxml_wml::types::{RunContent, STFldCharType};
    // The open complex fields: their instruction so far, and whether it ended.
    let mut open: Vec<(String, bool)> = Vec::new();
    let mut simple: Option<*const ooxml_wml::types::CTSimpleField> = None;
    for p in content_walk::all_paragraphs(blocks) {
        for (run, ctx) in content_walk::runs_in(&p.paragraph_content, Default::default()) {
            if let Some(fld) = ctx.simple_field.filter(|f| simple != Some(*f as *const _)) {
                simple = Some(fld as *const _);
                each(&field::simple_instr(fld));
            }
            for rc in &run.run_content {
                match rc {
                    RunContent::FldChar(fc) => match fc.fld_char_type {
                        STFldCharType::Begin => open.push((String::new(), false)),
                        STFldCharType::Separate | STFldCharType::End => {
                            if let Some((instr, done)) = open.last_mut().filter(|(_, done)| !done) {
                                *done = true;
                                each(instr);
                            }
                            if fc.fld_char_type == STFldCharType::End {
                                open.pop();
                            }
                        }
                    },
                    RunContent::InstrText(t) => {
                        if let Some((instr, false)) = open.last_mut() {
                            instr.push_str(t.text.as_deref().unwrap_or(""));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Mark each section's header and footer slots that hold a running head,
/// and return the paragraph styles the running heads name, each once.
pub(crate) fn mark_sections(sections: &mut [Section], ctx: &StyleContext) -> Vec<String> {
    let mut styles: Vec<String> = Vec::new();
    for section in sections {
        let hf = &mut section.hdr_ftr;
        for header in [true, false] {
            for slot in HdrFtrSlot::ALL {
                let mut found = false;
                if let Some(blocks) = hf.slot_blocks(header, slot) {
                    instructions(blocks, |instr| {
                        if let Some(r) = reference(instr, ctx) {
                            found = true;
                            if !styles.iter().any(|s| s == r.style) {
                                styles.push(r.style.to_owned());
                            }
                        }
                    });
                }
                hf.running_heads[slot.part_index(header)] = found;
            }
        }
    }
    styles
}

/// List the paragraphs of `block` (a table's at any depth) whose style is
/// one of `styles`, as (paragraph id, index in `styles`).
pub(crate) fn collect(block: &BlockCache, styles: &[String], out: &mut Vec<(u32, usize)>) {
    fn paragraph(pc: &ParagraphCache, styles: &[String], out: &mut Vec<(u32, usize)>) {
        let style = pc.layout.style_id.as_deref();
        if let (Some(id), Some(s)) = (
            pc.para_id,
            styles.iter().position(|s| Some(s.as_str()) == style),
        ) {
            out.push((id, s));
        }
    }
    fn table(tc: &TableCache, styles: &[String], out: &mut Vec<(u32, usize)>) {
        for block in tc
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .flat_map(|c| &c.blocks)
        {
            match block {
                CellBlock::Paragraph(pc) => paragraph(pc, styles, out),
                CellBlock::Table(tc) => table(tc, styles, out),
            }
        }
    }
    if styles.is_empty() {
        return;
    }
    match block {
        BlockCache::Paragraph(pc) => paragraph(pc, styles, out),
        BlockCache::Table(tc) => table(tc, styles, out),
    }
}

/// Where the running-head paragraphs fall on the laid-out pages.
pub(crate) struct RunningHeads {
    styles: Vec<String>,
    /// The running-head paragraphs in document order, as (paragraph id,
    /// index in `styles`), and the text of each.
    paras: Vec<(u32, usize)>,
    texts: Vec<String>,
    pages: Vec<PageHeads>,
}

struct PageHeads {
    /// The paragraphs on the page, as indices into `paras`, ascending.
    on: Vec<usize>,
    /// How many of `paras` come before the page: those up to the last
    /// paragraph on an earlier page.
    before: usize,
}

impl RunningHeads {
    /// The index of `found` (from [`collect`]) over `pages`, the texts read
    /// from the paragraphs' captured metadata.
    pub(crate) fn build(
        styles: &[String],
        found: &[(u32, usize)],
        metas: &[ParaMeta],
        pages: &[PageLayout],
    ) -> Self {
        // Paragraph ids are handed out in document order, and `collect` is
        // called on each body block once, after it is laid out, and walks a
        // table's rows, cells and nested tables in the order the ids went
        // out (a right-to-left table only mirrors where its cells are drawn).
        debug_assert!(
            found.windows(2).all(|w| w[0].0 < w[1].0),
            "running-head paragraphs listed out of document order"
        );
        let paras = found.to_vec();
        let texts = paras
            .iter()
            .map(|&(id, _)| {
                metas
                    .get(id as usize)
                    .map_or_else(String::new, |m| m.logical_text.clone())
            })
            .collect();
        let mut seen: Option<u32> = None;
        let mut heads = Vec::with_capacity(pages.len());
        for page in pages {
            let before = paras.partition_point(|&(id, _)| Some(id) <= seen);
            let mut on = Vec::new();
            let mut note = |id: u32| {
                if id != PARA_SENTINEL {
                    seen = seen.max(Some(id));
                    if let Ok(i) = paras.binary_search_by_key(&id, |&(id, _)| id) {
                        if let Err(at) = on.binary_search(&i) {
                            on.insert(at, i);
                        }
                    }
                }
            };
            for el in &page.elements {
                match el {
                    PageElement::Line(l) => note(l.para),
                    PageElement::TableRow(row) => row
                        .cells
                        .iter()
                        .flat_map(|c| &c.lines)
                        .for_each(|l| note(l.para)),
                }
            }
            heads.push(PageHeads { on, before });
        }
        RunningHeads {
            styles: styles.to_vec(),
            paras,
            texts,
            pages: heads,
        }
    }

    /// The text a running head of `style` shows on page `page` (0-based).
    fn text(&self, style: &str, last: bool, page: usize) -> Option<&str> {
        let s = self.styles.iter().position(|x| x == style)?;
        let at = self.pages.get(page)?;
        let of_style = |i: &usize| self.paras[*i].1 == s;
        let mut here = at.on.iter().copied().filter(of_style);
        let i = match if last { here.next_back() } else { here.next() } {
            Some(i) => i,
            // The last before the page, else the first after it.
            None => (0..at.before)
                .rev()
                .find(of_style)
                .or_else(|| (at.before..self.paras.len()).find(of_style))?,
        };
        Some(&self.texts[i])
    }
}

thread_local! {
    static RUNNING_HEADS: RefCell<Option<RunningHeads>> = const { RefCell::new(None) };
}

/// While the returned guard lives, [`field_text`] reads `heads`.
pub(crate) fn publish(heads: Option<RunningHeads>) -> Published {
    RUNNING_HEADS.with(|h| *h.borrow_mut() = heads);
    Published
}

/// Unpublishes the running heads when dropped.
pub(crate) struct Published;

impl Drop for Published {
    fn drop(&mut self) {
        RUNNING_HEADS.with(|h| h.borrow_mut().take());
    }
}

/// The text the field `instr` shows on page `page` (0-based) when it is a
/// running head and its style has a paragraph; `None` outside the field
/// pass, where it keeps its stored result.
pub(crate) fn field_text(instr: &str, ctx: &StyleContext, page: usize) -> Option<String> {
    let r = reference(instr, ctx)?;
    RUNNING_HEADS.with(|h| {
        let heads = h.borrow();
        let text = heads.as_ref()?.text(r.style, r.last, page)?;
        Some(r.case.map_or_else(|| text.to_owned(), |c| c.apply(text)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Heads on pages laid out as `pages` (each page's paragraph ids): of
    /// style H, the paragraphs 10, 20, 30, 40; of style K, paragraph 21.
    fn heads(pages: &[&[u32]]) -> RunningHeads {
        let found: Vec<(u32, usize)> = vec![(10, 0), (20, 0), (21, 1), (30, 0), (40, 0)];
        let metas = |id: u32| ParaMeta {
            para_id: id,
            logical_text: format!("H{id}"),
            location: crate::wml::select::ParaLocation::Body { sec: 0, block: 0 },
            alignment: ooxml_wml::types::STJc::Start,
            base_rtl: false,
            numbering: None,
            runs: Vec::new(),
            anchored_images: Vec::new(),
        };
        let metas: Vec<ParaMeta> = (0..50).map(metas).collect();
        let pages: Vec<PageLayout> = pages
            .iter()
            .map(|ids| PageLayout {
                elements: ids
                    .iter()
                    .map(|&para| {
                        PageElement::Line(crate::wml::page::PagedLine {
                            para,
                            ..Default::default()
                        })
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        RunningHeads::build(&["H".to_owned(), "K".to_owned()], &found, &metas, &pages)
    }

    #[test]
    fn the_page_picks_its_first_or_last_head_else_the_one_before_else_the_one_after() {
        let h = heads(&[
            &[1, 2],
            &[3, 10, 11, 20],
            &[21, 22],
            &[],
            &[23, 30, 31],
            &[41, 42, 40],
        ]);
        let at = |page, last| h.text("H", last, page);
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|p| at(p, false)),
            [
                Some("H10"),
                Some("H10"),
                Some("H20"),
                Some("H20"),
                Some("H30"),
                Some("H40")
            ]
        );
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|p| at(p, true)),
            [
                Some("H10"),
                Some("H20"),
                Some("H20"),
                Some("H20"),
                Some("H30"),
                Some("H40")
            ]
        );
        assert_eq!(
            [0, 1, 2, 3].map(|p| h.text("K", false, p)),
            [Some("H21"), Some("H21"), Some("H21"), Some("H21")],
            "K's one paragraph, ahead of, on and before the pages"
        );
        assert_eq!(h.text("Other", false, 0), None);
        assert_eq!(at(6, false), None, "past the last page");
    }
}
