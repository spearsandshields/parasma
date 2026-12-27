//! A presentation as the file has it (`p:presentation`, §19.2.1.26): its slides in their
//! order, each with the layout and the master that it is made from. Each layout and each
//! master is read once, and its slides share it.

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_dml::types::{CTStyleMatrix, CTTextListStyle};
use ooxml_pml::types::CTSlideMasterTextStyles;
use ooxml_xml::RawXmlElement;

use super::notes::Written;
use super::table_styles::TableStyles;
use super::tree::{each_element, Bg, Files, Item, Part, Reader, Sp};
use super::{DEFAULT_SLD_CX_EMU, DEFAULT_SLD_CY_EMU, REL_SLIDE};
use crate::engine::fonts::{format_scheme, theme_colors};
use crate::engine::images::{ImageBytes, PartBytes};
use crate::engine::opc::{rel_type, resolve_part_path, OpcPackage};
use crate::engine::raw_xml::{child, raw_attr, xml_local_name};
use crate::engine::shape::{explicit_fill, style_fill, ShapeFill};
use crate::engine::text_body::{resolve_scheme_color, BodyTheme, ThemeFontScheme};
use crate::engine::typed_xml::parse_as;

/// The relationship from a slide to its layout (§13.3.8).
const REL_SLIDE_LAYOUT: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout";
/// The relationship from a layout to its master (§13.3.9).
const REL_SLIDE_MASTER: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster";
const REL_TABLE_STYLES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles";

/// The most slides that a deck shows. Declared: those after them are left out.
pub(super) const MAX_SLIDES: usize = 20_000;

pub(super) struct Deck {
    /// The size of a slide, EMU (`p:sldSz`, §19.2.1.39).
    pub(super) size: (i64, i64),
    pub(super) slides: Vec<Slide>,
    pub(super) images: Vec<(String, ImageBytes)>,
    pub(super) charts: Vec<(String, PartBytes)>,
    pub(super) table_styles: TableStyles,
    /// The slides that are blank because they cannot be read, from 0.
    pub(super) unread: Vec<usize>,
    pub(super) written: Option<Written>,
}

/// A master (`p:sldMaster`, §19.3.1.42), as far as its slides take from it.
#[derive(Default)]
pub(super) struct Master {
    pub(super) theme: Rc<BodyTheme>,
    /// Its placeholders.
    pub(super) places: Vec<Sp>,
    /// `p:txStyles` (§19.3.1.52).
    pub(super) text: CTSlideMasterTextStyles,
    /// The fills, lines and effects of the theme (`a:fmtScheme`, §20.1.4.1.14).
    pub(super) format: Option<Box<CTStyleMatrix>>,
    bg: Option<Bg>,
    art: Vec<Item>,
}

/// A layout (`p:sldLayout`, §19.3.1.39), the same.
#[derive(Default)]
pub(super) struct Layout {
    pub(super) master: Rc<Master>,
    pub(super) places: Vec<Sp>,
    theme: Rc<BodyTheme>,
    bg: Option<Bg>,
    hides_master: bool,
    art: Vec<Item>,
}

/// A slide (`p:sld`, §19.3.1.38). One that cannot be read is blank, so that those after it
/// keep their numbers.
#[derive(Default)]
pub(super) struct Slide {
    pub(super) items: Vec<Item>,
    pub(super) layout: Rc<Layout>,
    /// That of its master, with the colour mapping of the slide.
    pub(super) theme: Rc<BodyTheme>,
    pub(super) bg: Option<ShapeFill>,
    /// What the presentation says of its texts (`p:defaultTextStyle`, §19.2.1.8).
    pub(super) default_text: Option<Rc<CTTextListStyle>>,
    /// What a field with the number of the slide shows (`a:fld` of the type `slidenum`,
    /// §21.1.2.2.4).
    pub(super) number: String,
    /// Whether a show passes over it (`@show`).
    pub(super) is_hidden: bool,
    hides_master: bool,
}

impl Slide {
    /// What its master and what its layout draw on it, each object over those before it, and
    /// under all of its own.
    ///
    /// Guessed: the standard names no order, and of the switch (`@showMasterSp`) it only says
    /// that it is for the shapes of the master. A slide that hides them hides those of its
    /// layout as well here, as PowerPoint has one switch for all graphics in the background,
    /// and a layout that does hides those of its master.
    pub(super) fn artwork(&self) -> [&[Item]; 2] {
        let layout = &self.layout;
        let shown = |art, hides| if hides { &[][..] } else { art };
        [shown(&layout.master.art[..], self.hides_master || layout.hides_master), shown(&layout.art[..], self.hides_master)]
    }
}

impl Deck {
    /// The deck in the package `bytes`, `None` if it is none.
    pub(super) fn read(bytes: &[u8]) -> Option<Deck> {
        let mut files = Files::new(OpcPackage::open(bytes)?);
        let path = files.pkg.office_document()?;
        let xml = files.read(&path)?;
        let mut size = (DEFAULT_SLD_CX_EMU, DEFAULT_SLD_CY_EMU);
        let mut ids = Vec::new();
        let mut made = Made::default();
        let root = each_element(&xml, &["presentation"], &["sldIdLst"], &mut |element| match xml_local_name(&element.name) {
            "sldSz" => {
                let emu = |name, or| raw_attr(&element, name).and_then(|v| v.trim().parse().ok()).filter(|&emu| emu > 0).unwrap_or(or);
                size = (emu("cx", size.0), emu("cy", size.1));
            }
            // It has an `id` for a number of its own, too.
            "sldId" => ids.extend(element.attributes.into_iter().find(|(name, _)| name.ends_with(":id")).map(|(_, id)| id)),
            "defaultTextStyle" => made.default_text = parse_as(&element).map(Rc::new),
            _ => {}
        })?;
        // `p:presentation@firstSlideNum` (§19.2.1.26).
        let first: i64 = raw_attr(&root, "firstSlideNum").and_then(|n| n.trim().parse::<i32>().ok()).unwrap_or(1).into();

        let parts = slide_parts(&mut files.pkg, &path, &ids);
        files.count = parts.len();
        for (place, part) in parts.iter().enumerate() {
            files.slides.entry(part.clone()).or_insert(place);
        }
        let table_styles = files.pkg.related(&path, REL_TABLE_STYLES).into_iter().next().unwrap_or_else(|| "ppt/tableStyles.xml".to_string());
        let table_styles = files.pkg.read_part_string(&table_styles).map(|xml| TableStyles::read(&xml)).unwrap_or_default();

        let mut unread = Vec::new();
        let slides = parts.iter().enumerate().map(|(place, path)| {
            made.slide(&mut files, path, place).unwrap_or_else(|| {
                unread.push(place);
                Slide::default()
            })
        });
        let slides = slides.zip(first..).map(|(slide, number)| Slide { number: number.to_string(), ..slide });
        let slides = slides.collect();
        let written = Written::find(&mut files, bytes, &path, &parts);
        Some(Deck { size, slides, images: files.images, charts: files.charts, table_styles, unread, written })
    }
}

/// The parts of the slides of the presentation `path`: those that its list names by the
/// relationships `ids`, in its order (`p:sldIdLst`, §19.2.1.34).
///
/// The standard says nothing of the rest, which is guessed. An id that leads to no slide is
/// passed over, a slide that is listed twice shows twice, and where the list has none, the
/// slides that the presentation has show by the numbers in their names.
fn slide_parts(pkg: &mut OpcPackage, path: &str, ids: &[String]) -> Vec<String> {
    let rels = pkg.rels(path);
    let listed = ids.iter().filter_map(|id| rels.get(id)).filter(|rel| rel.relationship_type == REL_SLIDE);
    let mut slides: Vec<String> = listed.map(|rel| resolve_part_path(path, &rel.target)).take(MAX_SLIDES).collect();
    if slides.is_empty() {
        slides = pkg.related(path, REL_SLIDE);
        let number = |part: &str| {
            let digits: String = part.rsplit('/').next()?.chars().filter(char::is_ascii_digit).collect();
            digits.parse::<u64>().ok()
        };
        slides.sort_by_cached_key(|part| (number(part).unwrap_or(u64::MAX), part.clone()));
        slides.truncate(MAX_SLIDES);
    }
    slides
}

/// What the slides share: the layouts and masters that were read, by their parts, and what
/// the presentation says.
#[derive(Default)]
struct Made {
    default_text: Option<Rc<CTTextListStyle>>,
    layouts: HashMap<String, Rc<Layout>>,
    masters: HashMap<String, Rc<Master>>,
}

impl Made {
    fn slide(&mut self, files: &mut Files, path: &str, place: usize) -> Option<Slide> {
        let xml = files.read(path)?;
        let part = Reader::of(files, path, Some(place)).part(&xml)?;
        let layout = first(files, path, REL_SLIDE_LAYOUT).map(|path| self.layout(files, path)).unwrap_or_default();
        let theme = mapped(&layout.theme, &part);
        // Its own background, else that of its layout, else that of its master (§19.3.1.1).
        // Guessed: that of a layout or a master has the colours of the slide's mapping, too.
        let scheme = |color: &_| resolve_scheme_color(color, &theme);
        let bg = match [&part.bg, &layout.bg, &layout.master.bg].into_iter().flatten().next() {
            Some(Bg::Own(fill)) => explicit_fill(fill, &scheme),
            Some(Bg::Style(style)) => style_fill(style, layout.master.format.as_deref(), &scheme),
            None => None,
        };
        let Part { items, is_hidden, hides_master, .. } = part;
        Some(Slide { items, theme, bg, layout, default_text: self.default_text.clone(), number: String::new(), is_hidden, hides_master })
    }

    fn layout(&mut self, files: &mut Files, path: String) -> Rc<Layout> {
        if let Some(layout) = self.layouts.get(&path) {
            return layout.clone();
        }
        let master = first(files, &path, REL_SLIDE_MASTER).map(|path| self.master(files, path)).unwrap_or_default();
        let part = shared_part(files, &path);
        let theme = mapped(&master.theme, &part);
        let layout = Rc::new(Layout { theme, places: part.places, bg: part.bg, hides_master: part.hides_master, art: part.items, master });
        self.layouts.insert(path, layout.clone());
        layout
    }

    fn master(&mut self, files: &mut Files, path: String) -> Rc<Master> {
        if let Some(master) = self.masters.get(&path) {
            return master.clone();
        }
        let part = shared_part(files, &path);
        let theme_part = first(files, &path, rel_type::THEME).unwrap_or_default();
        let theme = files.read(&theme_part).and_then(|xml| String::from_utf8(xml).ok()).unwrap_or_default();
        let mut pictures = Reader::of(files, &theme_part, None);
        let format = format_scheme(&theme, &mut |id| pictures.fill_picture(id));
        let clrmap = part.clr_map.as_ref().map(mapping).unwrap_or_default();
        let theme = Rc::new(BodyTheme { scheme: theme_colors(&theme), clrmap, fonts: ThemeFontScheme::read(&theme) });
        let text = part.tx_styles.as_ref().and_then(parse_as).unwrap_or_default();
        let master = Rc::new(Master { theme, places: part.places, text, format, bg: part.bg, art: part.items });
        self.masters.insert(path, master.clone());
        master
    }
}

/// The part that the relationship `kind` of the part `path` leads to.
fn first(files: &mut Files, path: &str, kind: &str) -> Option<String> {
    files.pkg.related(path, kind).into_iter().next()
}

/// The layout or master `path`, an empty one if it cannot be read.
fn shared_part(files: &mut Files, path: &str) -> Part {
    files.read(path).and_then(|xml| Reader::of(files, path, None).part(&xml)).unwrap_or_default()
}

/// Which colours of the theme the names `bg1`, `tx1` and so on stand for (§19.3.1.6).
fn mapping(map: &RawXmlElement) -> HashMap<String, String> {
    map.attributes.iter().cloned().collect()
}

/// `theme` with the colour mapping that a layout or a slide has in the place of that of its
/// master (`p:clrMapOvr`, §19.3.1.7).
///
/// Guessed: a slide that asks for its master's (`a:masterClrMapping`) has that of its layout
/// if the layout has one of its own, for whose colours its background and texts are made.
fn mapped(theme: &Rc<BodyTheme>, part: &Part) -> Rc<BodyTheme> {
    match part.clr_map_ovr.as_ref().and_then(|own| child(own, "overrideClrMapping")) {
        Some(own) => Rc::new(BodyTheme { clrmap: mapping(own), ..BodyTheme::clone(theme) }),
        None => theme.clone(),
    }
}
