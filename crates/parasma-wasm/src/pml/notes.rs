//! What people wrote to the slides of a deck: the notes of its speaker (§13.3.5) and the
//! comments on them (§13.3.2). No slide draws them.
//!
//! The parts for them are kept, still packed, and read when someone asks. A deck without any
//! keeps nothing.
//!
//! Declared: a slide has no mark where a comment stands, and a comment that is marked as
//! resolved looks like any other. An equation in the notes is missing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ooxml_dml::types::{CTTextListStyle, EGTextRun, TextParagraph};
use ooxml_opc::rels_path_for;
use ooxml_xml::{RawXmlElement, RawXmlNode};

use super::deck::Slide;
use super::inherit::rules;
use super::links::SlideLinks;
use super::select::whole_paragraph;
use super::tree::{each_element, ph_of, Files};
use super::REL_SLIDE;
use crate::engine::fonts::FontCache;
use crate::engine::fragment::FragPara;
use crate::engine::opc::{part_key, OpcPackage};
use crate::engine::raw_xml::{child, decode_char_refs, elements, first_chars, raw_attr, raw_children, xml_local_name};
use crate::engine::repack::keep_parts;
use crate::engine::text_body::{read_blank_too, settle_links, BodyTheme, TextStyleChain};
use crate::engine::typed_xml::parse_as;
use crate::engine::units::emu_to_px;

const REL_NOTES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";
const REL_NOTES_MASTER: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster";
const REL_COMMENTS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const REL_AUTHORS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentAuthors";
// Those of the newer comments, with threads (MS-PPTX).
const REL_NEW_COMMENTS: &str = "http://schemas.microsoft.com/office/2018/10/relationships/comments";
const REL_NEW_AUTHORS: &str = "http://schemas.microsoft.com/office/2018/10/relationships/authors";

/// The most letters that the notes of a slide have, where each paragraph and each run of
/// letters that look the same counts as [`PIECE`] more. Each of those is an object in the
/// page. Declared: the text ends there.
pub(super) const MAX_LETTERS: usize = 1_000_000;
const PIECE: usize = 100;

/// The most comments that a deck has, answers among them. Declared: those after them are
/// left out.
pub(super) const MAX_COMMENTS: usize = 100_000;

/// The most letters of the name of an author, which each of their comments has with it.
/// Declared: those after them are left out.
const MAX_NAME: usize = 255;

/// The notes and the comments of a deck, as its package has them.
pub(super) struct Written {
    /// A package with their parts and nothing else.
    package: Vec<u8>,
    /// The parts of each slide. One that is listed twice has the same twice.
    slides: Vec<Rc<PartsOf>>,
    /// The master of the notes, and the lists of the authors.
    master: Option<String>,
    authors: Vec<String>,
    /// Which slide each slide part is.
    places: HashMap<String, usize>,
    /// The notes that were read last, by their part. A hostile deck has large ones that all
    /// of its slides share.
    last: RefCell<Option<(String, Option<Rc<Notes>>)>>,
}

/// The parts for one slide.
struct PartsOf {
    notes: Option<String>,
    comments: Vec<(Kind, String)>,
}

/// The older comments (§19.4) and the newer ones, with threads (MS-PPTX).
#[derive(Clone, Copy)]
enum Kind {
    Old,
    New,
}

/// The notes of a slide: its paragraphs, each with its level, from 0.
pub(crate) type Notes = Vec<(usize, FragPara)>;

/// A comment on a slide (`p:cm`, §19.4.1), or an answer to one.
#[derive(Debug, PartialEq)]
pub(crate) struct SlideComment {
    pub(crate) slide: usize,
    /// Where it stands on the slide, px (`p:pos`, §19.4.5).
    pub(crate) at: (f64, f64),
    pub(crate) author: Rc<Author>,
    /// When it was written, as the file says it.
    pub(crate) date: Option<String>,
    pub(crate) text: String,
    /// Which one of the deck it answers.
    pub(crate) answers: Option<usize>,
}

/// Who wrote a comment (`p:cmAuthor`, §19.4.2). One who is missing has no name.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Author {
    pub(crate) name: String,
    pub(crate) initials: Option<String>,
}

/// The text in the placeholder for it on a page of notes, or on their master.
#[derive(Default)]
struct Body {
    list: Option<CTTextListStyle>,
    paragraphs: Vec<TextParagraph>,
    /// `p:notesStyle` (§19.3.1.28) of a master.
    style: Option<CTTextListStyle>,
}

impl Written {
    /// What people wrote to the slides that are the parts `slides`, `None` if that is nothing.
    /// `bytes` is the package that `files` has open.
    pub(super) fn find(files: &mut Files, bytes: &[u8], presentation: &str, slides: &[String]) -> Option<Written> {
        let pkg = &mut files.pkg;
        let mut read: HashMap<&str, Rc<PartsOf>> = HashMap::new();
        let slides: Vec<_> = (slides.iter())
            .map(|slide| read.entry(slide).or_insert_with(|| Rc::new(PartsOf::find(pkg, slide))).clone())
            .collect();
        let mut kept: HashSet<String> = HashSet::new();
        for of in read.values() {
            kept.extend(of.notes.iter().chain(of.comments.iter().map(|(_, part)| part)).cloned());
        }
        if kept.is_empty() {
            return None;
        }
        // A presentation has one master for its notes (§13.3.4).
        let master = pkg.related(presentation, REL_NOTES_MASTER).into_iter().next();
        let authors = [REL_AUTHORS, REL_NEW_AUTHORS].map(|kind| pkg.related(presentation, kind)).concat();
        // The notes have links, by relationships of their own.
        kept.extend(slides.iter().filter_map(|of| of.notes.as_deref()).map(rels_path_for).collect::<Vec<_>>());
        kept.extend(master.iter().chain(&authors).cloned());
        let kept: HashSet<_> = kept.iter().map(|part| part_key(part)).collect();
        Some(Written {
            package: keep_parts(bytes, &|key| key == "[content_types].xml" || kept.contains(key))?,
            slides,
            master,
            authors,
            places: std::mem::take(&mut files.slides),
            last: RefCell::default(),
        })
    }

    fn open(&self) -> Option<Files<'_>> {
        OpcPackage::open(&self.package).map(Files::new)
    }

    /// Whether any slide has notes. `slides` are those of the deck.
    pub(super) fn has_notes(&self, slides: &[Slide], fonts: &FontCache) -> bool {
        let Some(mut files) = self.open() else { return false };
        let master = self.notes_master(&mut files);
        let mut seen = HashSet::new();
        let parts = self.slides.iter().enumerate().filter_map(|(place, of)| Some((place, of.notes.as_deref()?)));
        parts.filter(|(_, part)| seen.insert(*part)).any(|(place, part)| {
            let notes = self.read_notes(&mut files, &master, part, place, slides, fonts).map(Rc::new);
            self.last.replace(Some((part.to_string(), notes.clone())));
            notes.is_some()
        })
    }

    /// The notes of the slide `place` from 0, `None` if it has none or no text in them.
    pub(super) fn notes(&self, place: usize, slides: &[Slide], fonts: &FontCache) -> Option<Rc<Notes>> {
        let part = self.slides.get(place)?.notes.as_deref()?;
        if let Some((_, notes)) = self.last.borrow().as_ref().filter(|(last, _)| last == part) {
            return notes.clone();
        }
        let mut files = self.open()?;
        let master = self.notes_master(&mut files);
        let notes = self.read_notes(&mut files, &master, part, place, slides, fonts).map(Rc::new);
        self.last.replace(Some((part.to_string(), notes.clone())));
        notes
    }

    /// The notes in `part`. They are those of the slide that they name themselves, else of
    /// `asked`: the number of the slide and the links to the next one go by it.
    fn read_notes(&self, files: &mut Files, master: &Body, part: &str, asked: usize, slides: &[Slide], fonts: &FontCache) -> Option<Notes> {
        let own = files.pkg.related(part, REL_SLIDE).into_iter().find_map(|slide| self.places.get(&slide).copied());
        let place = own.unwrap_or(asked);
        let mut body = Body::read(&files.pkg.read_part(part)?, "notes")?;
        let rels = files.pkg.rels(part);
        let links = SlideLinks { part, rels: &rels, slides: &self.places, count: self.slides.len(), place };
        settle_links(&mut body.paragraphs, &|click| links.of(click));
        // Guessed: the order of the list styles is that of a placeholder on a slide.
        let layers = [&body.list, &master.list, &master.style].into_iter().flatten().map(std::borrow::Cow::Borrowed).collect();
        let (read, _) = read_blank_too(&body.paragraphs, &rules(None, slides.get(place)?), &TextStyleChain { layers }, &BodyTheme::default(), fonts);
        let has_text = read.iter().flat_map(|p| &p.runs).any(|run| !run.text.trim().is_empty());
        let level = |p: &TextParagraph| p.p_pr.as_ref().and_then(|pr| pr.lvl).unwrap_or(0).clamp(0, 8) as usize;
        has_text.then(|| body.paragraphs.iter().map(level).zip(read.iter().map(whole_paragraph)).collect())
    }

    /// The styles for the notes.
    fn notes_master(&self, files: &mut Files) -> Body {
        let xml = self.master.as_ref().and_then(|part| files.pkg.read_part(part));
        xml.and_then(|xml| Body::read(&xml, "notesMaster")).unwrap_or_default()
    }

    /// The comments of all slides, of the size `slide_px`: slide by slide, each with its
    /// answers after it.
    pub(super) fn comments(&self, slide_px: (f64, f64)) -> Vec<SlideComment> {
        let mut all = Vec::new();
        let Some(mut files) = self.open() else { return all };
        let mut authors = HashMap::new();
        for part in &self.authors {
            let xml = files.pkg.read_part(part).unwrap_or_default();
            each_element(&xml, &["cmAuthorLst", "authorLst"], &[], &mut |author| {
                let name = |attr| raw_attr(&author, attr).map(|name| first_chars(&decode_char_refs(name), MAX_NAME).to_string());
                if let Some(id) = raw_attr(&author, "id") {
                    authors.insert(id.to_string(), Rc::new(Author { name: name("name").unwrap_or_default(), initials: name("initials") }));
                }
            });
        }
        for (slide, of) in self.slides.iter().enumerate() {
            for (kind, part) in &of.comments {
                let left = MAX_COMMENTS - all.len();
                if left == 0 {
                    return all;
                }
                let threads = files.read(part).map(|xml| read_threads(&xml, &authors, left)).unwrap_or_default();
                for thread in threads {
                    let first = all.len();
                    let (x, y) = thread[0].at;
                    let at = (kind.to_px(x).clamp(0.0, slide_px.0), kind.to_px(y).clamp(0.0, slide_px.1));
                    let placed = thread.into_iter().enumerate();
                    all.extend(placed.map(|(n, comment)| SlideComment { slide, at, answers: (n > 0).then_some(first), ..comment }));
                }
            }
        }
        all
    }
}

impl PartsOf {
    fn find(pkg: &mut OpcPackage, slide: &str) -> PartsOf {
        let mut comments = |kind, rel| pkg.related(slide, rel).into_iter().map(move |part| (kind, part)).collect::<Vec<_>>();
        let comments = [comments(Kind::Old, REL_COMMENTS), comments(Kind::New, REL_NEW_COMMENTS)].concat();
        PartsOf { notes: pkg.related(slide, REL_NOTES).into_iter().next(), comments }
    }
}

impl Kind {
    /// Guessed: a position counts 576 to the inch, as the standard names no unit, and in the
    /// newer comments it is in EMU.
    fn to_px(self, at: f64) -> f64 {
        match self {
            Kind::Old => at / 6.0,
            Kind::New => emu_to_px(at as i64),
        }
    }
}

impl Body {
    /// That of the page or the master `xml`, whose root is `root`. The first placeholder for
    /// the text is taken, also one of two that stand in for each other
    /// (`mc:AlternateContent`), which PowerPoint writes for a text with an equation.
    fn read(xml: &[u8], root: &str) -> Option<Body> {
        let mut body = Body::default();
        let (mut is_found, mut is_in_it, mut left) = (false, false, MAX_LETTERS);
        let open = ["cSld", "spTree", "AlternateContent", "Choice", "Fallback", "sp", "txBody"];
        each_element(xml, &[root], &open, &mut |element| match xml_local_name(&element.name) {
            "nvSpPr" => {
                is_in_it = !is_found && ph_of(&element).is_some_and(|ph| ph.kind() == "body");
                is_found |= is_in_it;
            }
            "lstStyle" if is_in_it => body.list = parse_as(&element),
            "p" if is_in_it && left > 0 => body.paragraphs.extend(parse_as(&element).map(|p| cut(p, &mut left))),
            "notesStyle" => body.style = parse_as(&element),
            _ => {}
        })?;
        Some(body)
    }
}

/// What the `left` letters that a text can still have leave of `p`.
fn cut(mut p: TextParagraph, left: &mut usize) -> TextParagraph {
    *left = left.saturating_sub(PIECE);
    p.text_run.retain_mut(|run| {
        let has_room = *left > 0;
        *left = left.saturating_sub(PIECE);
        let text = match run {
            EGTextRun::R(run) => Some(&mut run.t),
            EGTextRun::Fld(field) => field.t.as_mut(),
            EGTextRun::Br(_) => None,
        };
        if let Some(text) = text {
            text.truncate(first_chars(text, *left).len());
            *left -= text.chars().count();
        }
        has_room
    });
    p
}

/// The threads in the part `xml`, at most `most` comments: each the comment that began it and
/// its answers. Their places are as the file counts them.
///
/// An answer of the older kind (`p:cmLst`, §19.4.4) is a comment that names the one before it
/// by its author and its number (`p15:parentCm`, MS-PPTX), one of the newer kind is in it
/// (`p188:replyLst`).
fn read_threads(xml: &[u8], authors: &HashMap<String, Rc<Author>>, most: usize) -> Vec<Vec<SlideComment>> {
    let mut threads: Vec<Vec<SlideComment>> = Vec::new();
    let mut thread_of = HashMap::new();
    let mut left = most;
    let name = |cm: &RawXmlElement| Some((raw_attr(cm, "authorId")?.to_string(), raw_attr(cm, "idx")?.to_string()));
    // What is read of a list whose markup breaks off is kept.
    let _ = each_element(xml, &["cmLst"], &[], &mut |cm| {
        let answers = child(&cm, "replyLst").into_iter().flat_map(|list| raw_children(list, "reply"));
        let mut read = std::iter::once(&cm).chain(answers).map(|cm| read_comment(cm, authors)).take(left).peekable();
        if read.peek().is_none() {
            return;
        }
        let parent = child(&cm, "extLst").and_then(|list| raw_children(list, "ext").find_map(|ext| child(child(ext, "threadingInfo")?, "parentCm")));
        let thread = parent.and_then(name).and_then(|parent| thread_of.get(&parent).copied()).unwrap_or(threads.len());
        if thread == threads.len() {
            threads.push(Vec::new());
        }
        let before = threads[thread].len();
        threads[thread].extend(read);
        left -= threads[thread].len() - before;
        thread_of.extend(name(&cm).map(|name| (name, thread)));
    });
    threads
}

/// The comment or the answer `cm`.
fn read_comment(cm: &RawXmlElement, authors: &HashMap<String, Rc<Author>>) -> SlideComment {
    let pos = child(cm, "pos");
    let at = |axis| pos.and_then(|pos| raw_attr(pos, axis)?.trim().parse().ok()).filter(|at: &f64| at.is_finite()).unwrap_or(0.0);
    let date = raw_attr(cm, "dt").or(raw_attr(cm, "created"));
    SlideComment {
        slide: 0,
        at: (at("x"), at("y")),
        author: raw_attr(cm, "authorId").and_then(|id| authors.get(id)).cloned().unwrap_or_default(),
        date: date.map(|date| first_chars(&decode_char_refs(date), MAX_NAME).to_string()),
        text: child(cm, "text").map(own_text).or_else(|| child(cm, "txBody").map(body_text)).unwrap_or_default(),
        answers: None,
    }
}

fn own_text(element: &RawXmlElement) -> String {
    let text = |node: &RawXmlNode| if let RawXmlNode::Text(text) = node { Some(text.clone()) } else { None };
    element.children.iter().filter_map(text).collect()
}

/// The letters of a text in DrawingML (`a:p`, §21.1.2.2.6), a line for each paragraph.
fn body_text(body: &RawXmlElement) -> String {
    let run = |run: &RawXmlElement| match xml_local_name(&run.name) {
        "br" => "\n".to_string(),
        _ => child(run, "t").map(own_text).unwrap_or_default(),
    };
    let lines: Vec<String> = raw_children(body, "p").map(|p| elements(p).map(run).collect()).collect();
    lines.join("\n")
}
