//! What people wrote to the slides of a deck: its notes, its comments, and which slides a show
//! passes over.

use super::deck_tests::{slide, Parts, MAP, NAMES};
use crate::engine::fonts::FontCache;
use crate::pml::notes::{Notes, SlideComment, MAX_COMMENTS, MAX_LETTERS};

const NEW: &str = "http://schemas.microsoft.com/office/2018/10/relationships";

/// The placeholder `kind` on a page of notes, with the paragraphs `text`.
fn holder(kind: &str, list: &str, text: &str) -> String {
    format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="N"/><p:cNvSpPr/><p:nvPr><p:ph type="{kind}" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/>{list}{text}</p:txBody></p:sp>"#)
}

fn run(text: &str) -> String {
    format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")
}

/// A page of notes with `objects`.
fn page(objects: &str) -> String {
    format!("<p:notes {NAMES}><p:cSld><p:spTree>{objects}</p:spTree></p:cSld></p:notes>")
}

/// A deck of the slides `slides`, each with the relationships that it has, and `parts`.
fn deck(slides: &[&[(&str, &str, &str)]], parts: &[(&str, &str, &[(&str, &str, &str)])]) -> Parts {
    let names: Vec<String> = (1..=slides.len()).map(|n| format!("slide{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let list: String = names.iter().enumerate().map(|(n, id)| format!(r#"<p:sldId id="{}" r:id="{id}"/>"#, 256 + n)).collect();
    let xml = format!(r#"<p:presentation {NAMES}><p:sldIdLst>{list}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#);
    let targets: Vec<String> = names.iter().map(|name| format!("slides/{name}.xml")).collect();
    let mut rels: Vec<(&str, &str, &str)> = names.iter().zip(&targets).map(|(id, target)| (*id, "slide", target.as_str())).collect();
    let new_authors = format!("{NEW}/authors");
    rels.extend([("nm", "notesMaster", "notesMasters/notesMaster1.xml"), ("ca", "commentAuthors", "commentAuthors.xml"), ("na", &new_authors, "authors.xml")]);
    let deck = Parts::default().part("", "", &[("rId1", "officeDocument", "ppt/presentation.xml")]).part("ppt/presentation.xml", &xml, &rels).master(1, "112233", MAP, "");
    let deck = names.iter().zip(slides).fold(deck, |deck, (name, rels)| {
        let rels = [&[("l", "slideLayout", "../slideLayouts/slideLayout1.xml")], *rels].concat();
        deck.part(&format!("ppt/slides/{name}.xml"), &slide("", ""), &rels)
    });
    parts.iter().fold(deck, |deck, (path, xml, rels)| deck.part(path, xml, rels))
}

const NOTES: &[(&str, &str, &str)] = &[("n", "notesSlide", "../notesSlides/notesSlide1.xml")];
const COMMENTS: &[(&str, &str, &str)] = &[("c", "comments", "../comments/comment1.xml")];

/// The notes `xml` of a deck with one slide.
fn notes_of(xml: &str) -> Option<Notes> {
    let deck = deck(&[NOTES], &[("ppt/notesSlides/notesSlide1.xml", xml, &[])]).load();
    let notes = deck.notes(0, &FontCache::new());
    assert_eq!(deck.has_notes(&FontCache::new()), notes.is_some());
    notes.map(|notes| Notes::clone(&notes))
}

/// The text of each paragraph.
fn lines(notes: &Notes) -> Vec<String> {
    notes.iter().map(|(_, p)| p.runs.iter().map(|run| run.text.as_str()).collect()).collect()
}

// ─── Notes ──────────────────────────────────────────────────────────────────

/// §19.3.1.26: the notes are the text in the placeholder for it. The number of the slide, the
/// header and the picture of the slide stand on the page as well.
#[test]
fn the_notes_are_the_text_of_the_body_placeholder() {
    let others = holder("sldNum", "", &run("7")) + &holder("hdr", "", &run("Header")) + &holder("sldImg", "", "");
    let xml = page(&(others.clone() + &holder("body", "", &(run("Say &lt;b&gt;hello&lt;/b&gt;") + "<a:p/>" + &run("Then stop"))) + &others));
    assert_eq!(lines(&notes_of(&xml).unwrap()), ["Say <b>hello</b>", "", "Then stop"]);
    assert!(notes_of(&page(&others)).is_none(), "a number is not a note");
    assert!(notes_of(&page(&holder("body", "", &(run(" ") + "<a:p/>")))).is_none());
    assert!(notes_of(&page("")).is_none());
    assert!(notes_of("<p:notes").is_none());
}

/// A deck says that it has notes by their text, and each slide shows its own.
#[test]
fn each_slide_has_its_own_notes() {
    let of = |n: usize| format!("../notesSlides/notesSlide{n}.xml");
    let (first, third) = (of(1), of(3));
    let deck = deck(
        &[&[("n", "notesSlide", &first)], &[], &[("n", "notesSlide", &third)]],
        &[
            ("ppt/notesSlides/notesSlide1.xml", &page(""), &[]),
            ("ppt/notesSlides/notesSlide3.xml", &page(&holder("body", "", &run("three"))), &[]),
        ],
    );
    let (deck, fonts) = (deck.load(), FontCache::new());
    assert!(deck.has_notes(&fonts));
    let texts = [0, 1, 2, 3].map(|slide| deck.notes(slide, &fonts).map(|notes| lines(&notes)));
    assert_eq!(texts, [None, None, Some(vec!["three".to_string()]), None]);
}

/// Bold, italic and underlined words, line breaks, bullets, numbers and levels. What a
/// paragraph does not say itself, the master of the notes says (`p:notesStyle`, §19.3.1.28).
#[test]
fn notes_keep_what_their_words_and_paragraphs_look_like() {
    let text = [
        r#"<a:p><a:r><a:rPr b="1"/><a:t>bold</a:t></a:r><a:r><a:rPr i="1" u="sng"/><a:t> both</a:t></a:r><a:br/><a:r><a:t>next</a:t></a:r></a:p>"#,
        r#"<a:p><a:pPr lvl="1"/><a:r><a:t>from the master</a:t></a:r></a:p>"#,
        r#"<a:p><a:pPr><a:buAutoNum type="arabicPeriod"/></a:pPr><a:r><a:t>one</a:t></a:r></a:p>"#,
        r#"<a:p><a:pPr><a:buAutoNum type="arabicPeriod"/></a:pPr><a:r><a:t>two</a:t></a:r></a:p>"#,
    ];
    let master = format!(r#"<p:notesMaster {NAMES}><p:cSld><p:spTree/></p:cSld><p:notesStyle><a:lvl2pPr marL="457200"><a:buChar char="–"/></a:lvl2pPr></p:notesStyle></p:notesMaster>"#);
    let deck = deck(
        &[NOTES],
        &[("ppt/notesSlides/notesSlide1.xml", &page(&holder("body", "", &text.concat())), &[]), ("ppt/notesMasters/notesMaster1.xml", &master, &[])],
    );
    let notes = deck.load().notes(0, &FontCache::new()).unwrap();
    assert_eq!(lines(&notes), ["bold both\nnext", "from the master", "one", "two"]);
    let looks: Vec<_> = notes[0].1.runs.iter().map(|run| (run.bold, run.italic, run.underline)).collect();
    assert_eq!(looks[..2], [(true, false, "none"), (false, true, "single")]);
    let lists: Vec<_> = notes.iter().map(|(level, p)| (*level, p.list.as_ref().map(|list| (list.marker.as_str(), list.ordered)))).collect();
    assert_eq!(lists, [(0, None), (1, Some(("–", false))), (0, Some(("1.", true))), (0, Some(("2.", true)))]);
}

/// A link of the notes goes by their own relationships, and one to the next slide by the slide
/// that they belong to.
#[test]
fn the_links_of_notes_lead_where_those_of_slides_do() {
    let link = |id: &str, action: &str| format!(r#"<a:p><a:r><a:rPr><a:hlinkClick r:id="{id}" action="{action}"/></a:rPr><a:t>x</a:t></a:r></a:p>"#);
    let text = link("web", "") + &link("other", "ppaction://hlinksldjump") + &link("", "ppaction://hlinkshowjump?jump=nextslide") + &link("", "ppaction://program");
    let rels = [("web", "hyperlink", "https://a.test/"), ("other", "slide", "../slides/slide3.xml")];
    let deck = deck(&[&[], NOTES, &[]], &[("ppt/notesSlides/notesSlide1.xml", &page(&holder("body", "", &text)), &rels[..1])]);
    let links = |deck: Parts| -> Vec<Option<String>> {
        let notes = deck.load().notes(1, &FontCache::new()).unwrap();
        notes.iter().map(|(_, p)| p.runs[0].link.as_deref().map(str::to_string)).collect()
    };
    let to = |link: &str| Some(link.to_string());
    assert_eq!(links(deck), [to("url:https://a.test/"), None, to("anchor:slide:3"), None]);
}

/// Of a text with an equation there are two placeholders, of which a program shows the one that
/// it can.
#[test]
fn notes_that_stand_in_for_each_other_are_read_once() {
    let both = format!(
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="a14">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
        holder("body", "", &run("with an equation")),
        holder("body", "", &run("without"))
    );
    assert_eq!(lines(&notes_of(&page(&both)).unwrap()), ["with an equation"]);
}

#[test]
fn notes_end_where_they_are_too_long() {
    let long = "é".repeat(MAX_LETTERS);
    let notes = notes_of(&page(&holder("body", "", &(run("first") + &run(&long) + &run("last"))))).unwrap();
    let letters: Vec<usize> = lines(&notes).iter().map(|line| line.chars().count()).collect();
    assert_eq!(letters.len(), 2);
    assert_eq!(letters[0], 5);
    assert!((MAX_LETTERS - 1000..MAX_LETTERS).contains(&letters[1]), "{}", letters[1]);
    let many = notes_of(&page(&holder("body", "", &(run("first") + &"<a:p/>".repeat(MAX_LETTERS / 5))))).unwrap();
    assert!(many.len() <= MAX_LETTERS / 100);
}

/// A deck with neither keeps nothing of its package.
#[test]
fn a_deck_without_notes_has_none() {
    let deck = deck(&[&[], &[]], &[]).load();
    assert!(!deck.has_notes(&FontCache::new()));
    assert!(deck.notes(0, &FontCache::new()).is_none());
    assert!(deck.comments().is_empty());
}

// ─── Comments ───────────────────────────────────────────────────────────────

/// The comments of a deck of one slide with the list `list` and the authors 0 and 1.
fn comments_of(list: &str) -> Vec<SlideComment> {
    let xml = format!(r#"<p:cmLst {NAMES} xmlns:p15="http://schemas.microsoft.com/office/powerpoint/2012/main">{list}</p:cmLst>"#);
    let authors = format!(r#"<p:cmAuthorLst {NAMES}><p:cmAuthor id="0" name="Mary &amp; Co" initials="mc" lastIdx="3" clrIdx="0"/><p:cmAuthor id="1" name="Peter"/></p:cmAuthorLst>"#);
    deck(&[COMMENTS], &[("ppt/comments/comment1.xml", &xml, &[]), ("ppt/commentAuthors.xml", &authors, &[])]).load().comments()
}

/// What a reader sees of each: its author, its text, and which one it answers.
fn seen(comments: &[SlideComment]) -> Vec<(&str, &str, Option<usize>)> {
    comments.iter().map(|c| (c.author.name.as_str(), c.text.as_str(), c.answers)).collect()
}

/// §19.4.1, §19.4.5 and §19.4.6. The text has no markup, whatever is in it. That a position
/// counts 576 to the inch is guessed.
#[test]
fn a_comment_has_its_author_its_date_its_text_and_its_place() {
    let list = r#"<p:cm authorId="0" dt="2005-11-13T17:00:22.071" idx="1"><p:pos x="576" y="1152"/><p:text>Is &lt;b&gt;this&lt;/b&gt; right?</p:text></p:cm><p:cm authorId="9" idx="1"><p:pos x="-5" y="999999"/><p:text>who?</p:text></p:cm>"#;
    let comments = comments_of(list);
    assert_eq!(seen(&comments), [("Mary & Co", "Is <b>this</b> right?", None), ("", "who?", None)]);
    assert_eq!((comments[0].at, comments[0].date.as_deref(), comments[0].author.initials.as_deref()), ((96.0, 192.0), Some("2005-11-13T17:00:22.071"), Some("mc")));
    assert_eq!((comments[1].at, comments[1].date.as_deref(), comments[1].author.initials.as_deref()), ((0.0, 720.0), None, None), "kept on the slide");
}

#[test]
fn answers_stand_after_their_comment() {
    let cm = |author: usize, idx: usize, text: &str, to: &str| {
        let parent = if to.is_empty() { String::new() } else { format!(r#"<p:extLst><p:ext uri="{{C676402C-5697-4E1C-873F-D02D1690AC5C}}"><p15:threadingInfo timeZoneBias="0">{to}</p15:threadingInfo></p:ext></p:extLst>"#) };
        format!(r#"<p:cm authorId="{author}" idx="{idx}"><p:pos x="10" y="10"/><p:text>{text}</p:text>{parent}</p:cm>"#)
    };
    let to = r#"<p15:parentCm authorId="0" idx="1"/>"#;
    let list = cm(0, 1, "a", "") + &cm(1, 1, "b", "") + &cm(1, 2, "to a", to) + &cm(0, 2, "to a as well", to) + &cm(0, 3, "to none", r#"<p15:parentCm authorId="7" idx="7"/>"#);
    let want = [("Mary & Co", "a", None), ("Peter", "to a", Some(0)), ("Mary & Co", "to a as well", Some(0)), ("Peter", "b", None), ("Mary & Co", "to none", None)];
    assert_eq!(seen(&comments_of(&list)), want);
}

/// The newer comments (MS-PPTX), with their answers in them and their text in paragraphs.
#[test]
fn the_newer_comments_are_read_as_well() {
    let text = |lines: &str| format!("<p188:txBody><a:bodyPr/>{lines}</p188:txBody>");
    let names = format!(r#"{NAMES} xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main""#);
    let list = format!(
        r#"<p188:cmLst {names}><p188:cm id="{{A}}" authorId="{{P}}" created="2024-05-01T10:00:00.000"><p188:pos x="952500" y="1905000"/><p188:replyLst><p188:reply id="{{B}}" authorId="{{Q}}" created="2024-05-02T10:00:00.000">{}</p188:reply></p188:replyLst>{}</p188:cm></p188:cmLst>"#,
        text(&run("yes")),
        text(r#"<a:p><a:r><a:t>one</a:t></a:r><a:br/><a:r><a:t> two</a:t></a:r></a:p><a:p><a:r><a:t>three</a:t></a:r></a:p>"#)
    );
    let authors = format!(r#"<p188:authorLst {names}><p188:author id="{{P}}" name="Ann" initials="A" userId="u" providerId="x"/><p188:author id="{{Q}}" name="Bo"/></p188:authorLst>"#);
    let rel = format!("{NEW}/comments");
    let deck = deck(&[&[], &[("c", &rel, "../comments/modernComment_1.xml")]], &[("ppt/comments/modernComment_1.xml", &list, &[]), ("ppt/authors.xml", &authors, &[])]);
    let comments = deck.load().comments();
    assert_eq!(seen(&comments), [("Ann", "one\n two\nthree", None), ("Bo", "yes", Some(0))]);
    assert_eq!(comments.iter().map(|c| (c.slide, c.at)).collect::<Vec<_>>(), [(1, (100.0, 200.0)); 2]);
}

#[test]
fn a_deck_has_so_many_comments_at_most() {
    let one = r#"<p:cm authorId="0" idx="1"><p:text>x</p:text></p:cm>"#;
    assert_eq!(comments_of(&one.repeat(MAX_COMMENTS + 10)).len(), MAX_COMMENTS);
}

// ─── Hidden slides ──────────────────────────────────────────────────────────

/// §19.3.1.38: `p:sld@show`. The slide stays in its place.
#[test]
fn a_deck_tells_which_slides_are_hidden() {
    let shown = |show: &str| format!(r#"<p:sld {NAMES} {show}><p:cSld><p:spTree/></p:cSld></p:sld>"#);
    let shows = ["", r#"show="0""#, r#"show="1""#, r#"show="false""#];
    let names = ["slide1", "slide2", "slide3", "slide4"];
    let deck = names.iter().zip(shows).fold(Parts::default().presentation(&names, &names), |deck, (name, show)| deck.part(&format!("ppt/slides/{name}.xml"), &shown(show), &[]));
    let deck = deck.load();
    assert_eq!(deck.hidden_slides().collect::<Vec<_>>(), [1, 3]);
    assert_eq!(deck.slide_count(), 4);
}
