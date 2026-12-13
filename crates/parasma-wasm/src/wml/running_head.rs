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
//! those styles are listed in [`RunningHeads`] as their caches are built.
//! Where a page falls among them ([`PageHeads`]) is known once its body is
//! laid out, and [`PageHeads::show`] publishes the page's heads while one of
//! its bands is laid out, for the line breaker to read through
//! [`field_text`]. That happens twice: as the page is laid out, to give its
//! bands the height its heads take (`LaidOutHdrFtr::band_height`), and in the
//! field pass, which lays them out for good.
//!
//! The text is the paragraph's as it is laid out, without its list number. A
//! line break in it breaks the head's line, as in Word (measured). A field
//! locked with `w:fldLock` keeps its stored result, as in Word (measured).
//!
//! The band takes the height of the page's own head, as in Word (measured):
//! a head taller or shorter than the stored result moves the body on its
//! page. A page whose bands change height is laid out again with them, and
//! from then on its bands never shrink, so a heading that its own tall head
//! pushes to the next page does not come back, as in Word (measured; which
//! head such a page then shows, the one now on it or before it, is not).
//!
//! Declared:
//! - A band is measured with its page's number and section, but with
//!   NUMPAGES and SECTIONPAGES at their stored results: the field pass lays
//!   it out with the counts and gives it no more room if they make it taller.
//! - A page before the first paragraph of the style, laid out before the
//!   section that holds that paragraph, has no head to show yet: its band
//!   takes the stored result's height, and the head the field pass shows
//!   there overlaps the body if it is taller.
//! - A page two sections share (a continuous break) keeps the height the
//!   stored result reserved.
//! - A page laid out again as many times as the layout allows
//!   (`run_layout_impl`'s `hard_cap`), or one it cannot go back to (a
//!   paragraph too long for a page checkpoint runs across its start), keeps
//!   the heights it was last laid out with, and a taller head may then
//!   overlap its body.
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
use crate::wml::page::{BlockCache, CellBlock, PageElement, PARA_SENTINEL};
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
        .filter(|(_, s)| {
            s.name
                .as_ref()
                .is_some_and(|n| lower(&n.value).eq(name.chars()))
        })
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

/// The body's running-head paragraphs: those of the styles the running heads
/// name, in document order, and the text of each. It grows section by
/// section, as the body's caches are built.
pub(crate) struct RunningHeads {
    styles: Vec<String>,
    /// The paragraphs as (paragraph id, index in `styles`), and their texts.
    paras: Vec<(u32, usize)>,
    texts: Vec<String>,
}

impl RunningHeads {
    /// The list for `styles`, the styles the running heads name
    /// ([`mark_sections`]); none when they name none.
    pub(crate) fn new(styles: &[String]) -> Option<Self> {
        (!styles.is_empty()).then(|| RunningHeads {
            styles: styles.to_vec(),
            paras: Vec::new(),
            texts: Vec::new(),
        })
    }

    /// How many paragraphs are listed.
    pub(crate) fn len(&self) -> usize {
        self.paras.len()
    }

    /// List the paragraphs of `block` (a table's at any depth) whose style
    /// is a running head's, with their text from `metas`, the captured
    /// metadata of the paragraphs laid out so far.
    pub(crate) fn collect(&mut self, block: &BlockCache, metas: &[ParaMeta]) {
        fn paragraph(heads: &mut RunningHeads, pc: &ParagraphCache, metas: &[ParaMeta]) {
            let style = pc.layout.style_id.as_deref();
            if let (Some(id), Some(s)) = (
                pc.para_id,
                heads.styles.iter().position(|s| Some(s.as_str()) == style),
            ) {
                let text = metas
                    .get(id as usize)
                    .map_or_else(String::new, |m| m.logical_text.clone());
                heads.push(id, s, text);
            }
        }
        fn table(heads: &mut RunningHeads, tc: &TableCache, metas: &[ParaMeta]) {
            for block in tc
                .rows
                .iter()
                .flat_map(|r| &r.cells)
                .flat_map(|c| &c.blocks)
            {
                match block {
                    CellBlock::Paragraph(pc) => paragraph(heads, pc, metas),
                    CellBlock::Table(tc) => table(heads, tc, metas),
                }
            }
        }
        match block {
            BlockCache::Paragraph(pc) => paragraph(self, pc, metas),
            BlockCache::Table(tc) => table(self, tc, metas),
        }
    }

    fn push(&mut self, id: u32, style: usize, text: String) {
        // Paragraph ids are handed out in document order, and `collect` is
        // called on each body block once, after it is laid out, and walks a
        // table's rows, cells and nested tables in the order the ids went
        // out (a right-to-left table only mirrors where its cells are drawn).
        debug_assert!(
            self.paras.last().is_none_or(|&(last, _)| last < id),
            "running-head paragraphs listed out of document order"
        );
        self.paras.push((id, style));
        self.texts.push(text);
    }

    /// Where the page whose body is `elements` falls among the paragraphs,
    /// after pages whose largest paragraph id is `seen` ([`seen_through`]).
    pub(crate) fn page(&self, elements: &[PageElement], seen: Option<u32>) -> PageHeads<'_> {
        let before = self.paras.partition_point(|&(id, _)| Some(id) <= seen);
        let mut on = Vec::new();
        for id in page_paras(elements) {
            if let Ok(i) = self.paras.binary_search_by_key(&id, |&(id, _)| id) {
                if let Err(at) = on.binary_search(&i) {
                    on.insert(at, i);
                }
            }
        }
        PageHeads {
            heads: self,
            on,
            before,
        }
    }
}

/// The paragraphs a page's body lines and table cells belong to.
fn page_paras(elements: &[PageElement]) -> impl Iterator<Item = u32> + '_ {
    elements
        .iter()
        .flat_map(|el| {
            let (line, row) = match el {
                PageElement::Line(l) => (Some(l), None),
                PageElement::TableRow(row) => (None, Some(row)),
            };
            line.into_iter().chain(
                row.into_iter()
                    .flat_map(|r| r.cells.iter().flat_map(|c| &c.lines)),
            )
        })
        .map(|l| l.para)
        .filter(|&id| id != PARA_SENTINEL)
}

/// The largest paragraph id on the pages so far, which is `seen` before the
/// page whose body is `elements`.
pub(crate) fn seen_through(elements: &[PageElement], seen: Option<u32>) -> Option<u32> {
    page_paras(elements).fold(seen, |seen, id| seen.max(Some(id)))
}

/// Where one page falls among the running-head paragraphs.
pub(crate) struct PageHeads<'a> {
    heads: &'a RunningHeads,
    /// The paragraphs on the page, as indices into `paras`, ascending.
    on: Vec<usize>,
    /// How many of `paras` come before the page: those up to the last
    /// paragraph on an earlier page.
    before: usize,
}

impl PageHeads<'_> {
    /// The text a running head of `heads.styles[style]` shows on the page,
    /// with `\l` (`last`) or without. The search forward reaches only the
    /// paragraphs listed so far.
    fn text(&self, style: usize, last: bool) -> Option<&str> {
        let paras = &self.heads.paras;
        let of_style = |i: &usize| paras[*i].1 == style;
        let mut here = self.on.iter().copied().filter(of_style);
        let i = match if last { here.next_back() } else { here.next() } {
            Some(i) => i,
            // The last before the page, else the first after it.
            None => (0..self.before)
                .rev()
                .find(of_style)
                .or_else(|| (self.before..paras.len()).find(of_style))?,
        };
        Some(&self.heads.texts[i])
    }

    /// Run `f` with the page's running heads published for [`field_text`].
    pub(crate) fn show<T>(&self, f: impl FnOnce() -> T) -> T {
        let shown = (0..self.heads.styles.len())
            .map(|s| {
                let texts = [false, true].map(|last| self.text(s, last).map(str::to_owned));
                (self.heads.styles[s].clone(), texts)
            })
            .collect();
        let previous = SHOWN.with(|c| c.replace(Some(shown)));
        let out = f();
        SHOWN.with(|c| c.replace(previous));
        out
    }
}

/// A page's running heads: each style the heads name, and the text a head
/// of it shows there, without `\l` and with it.
type Shown = Vec<(String, [Option<String>; 2])>;

thread_local! {
    /// The running heads of the page whose header or footer is being laid
    /// out ([`PageHeads::show`]).
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

/// The text the field `instr` shows when it is a running head whose style
/// has a paragraph, on the page whose heads [`PageHeads::show`] publishes;
/// `None` anywhere else, where the field keeps its stored result.
pub(crate) fn field_text(instr: &str, ctx: &StyleContext) -> Option<String> {
    SHOWN.with(|shown| {
        let shown = shown.borrow();
        let shown = shown.as_ref()?;
        let r = reference(instr, ctx)?;
        let (_, texts) = shown.iter().find(|(style, _)| style == r.style)?;
        let text = texts[usize::from(r.last)].as_deref()?;
        Some(r.case.map_or_else(|| text.to_owned(), |c| c.apply(text)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wml::page::PagedLine;

    /// The heads of style `style` (without `\l`, and with it) on pages laid
    /// out as `pages` (each page's paragraph ids): of style H, the
    /// paragraphs 10, 20, 30, 40; of style K, paragraph 21.
    fn heads_on(pages: &[&[u32]], style: usize) -> Vec<[Option<String>; 2]> {
        let mut heads = RunningHeads::new(&["H".to_owned(), "K".to_owned()]).expect("styles");
        for (id, s) in [(10, 0), (20, 0), (21, 1), (30, 0), (40, 0)] {
            heads.push(id, s, format!("H{id}"));
        }
        let mut seen = None;
        pages
            .iter()
            .map(|ids| {
                let elements: Vec<PageElement> = ids
                    .iter()
                    .map(|&para| {
                        PageElement::Line(PagedLine {
                            para,
                            ..Default::default()
                        })
                    })
                    .collect();
                let page = heads.page(&elements, seen);
                seen = seen_through(&elements, seen);
                [false, true].map(|last| page.text(style, last).map(str::to_owned))
            })
            .collect()
    }

    #[test]
    fn the_page_picks_its_first_or_last_head_else_the_one_before_else_the_one_after() {
        let pages: [&[u32]; 6] = [
            &[1, 2],
            &[3, 10, 11, 20],
            &[21, 22],
            &[],
            &[23, 30, 31],
            &[41, 42, 40],
        ];
        let h = heads_on(&pages, 0);
        let at = |last: bool| {
            h.iter()
                .map(|t| t[usize::from(last)].as_deref())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            at(false),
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
            at(true),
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
            heads_on(&pages[..4], 1)
                .iter()
                .map(|t| t[0].as_deref())
                .collect::<Vec<_>>(),
            [Some("H21"), Some("H21"), Some("H21"), Some("H21")],
            "K's one paragraph, ahead of, on and before the pages"
        );
    }
}
