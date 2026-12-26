//! The links of a slide (`a:hlinkClick`, §21.1.2.3.5): on its shapes, its
//! pictures and the words in its shapes and tables.
//!
//! A link opens what its relationship leads to, or it has an action, which PowerPoint
//! spells as an address of its own (`ppaction://`, §21.1.2.3.5 `@action`). Of these, the
//! jumps to another slide are followed. All others are no link: those that run a program
//! or a macro, that open a file or another presentation, and that end or start a show.
//!
//! Declared: a link on a group, on a line, on a table or on a chart is not read, nor is
//! one that a pointer only has to pass over (`a:hlinkHover`, `a:hlinkMouseOver`).

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_dml::types::CTHyperlink;
use ooxml_opc::Relationships;

use super::select::{self, PmlTarget};
use super::shape::SlidePage;
use super::REL_SLIDE;
use crate::engine::fonts::FontCache;
use crate::engine::link::{link_target, link_to};
use crate::engine::opc;
use crate::engine::text_body::BodyParagraph;

/// What the links of one slide, or of a diagram on it, are read with.
pub(super) struct SlideLinks<'a> {
    /// The part that they are in, and its relationships.
    pub(super) part: &'a str,
    pub(super) rels: &'a Relationships,
    /// Which slide each slide part is, how many slides there are, and which of them this is.
    pub(super) slides: &'a HashMap<String, usize>,
    pub(super) count: usize,
    pub(super) place: usize,
}

impl SlideLinks<'_> {
    /// Where `click` leads.
    pub(super) fn of(&self, click: &CTHyperlink) -> Option<Rc<str>> {
        let rel = click.id.as_deref().and_then(|id| self.rels.get(id));
        let slide = match click.action.as_deref().unwrap_or("") {
            "" | "ppaction://hlinksldjump" if rel.is_some_and(|rel| rel.relationship_type == REL_SLIDE) => {
                *self.slides.get(&opc::resolve_target(self.part, &rel?.target))?
            }
            "" => return link_to(Some(&rel?.target), None),
            action => match action.strip_prefix("ppaction://hlinkshowjump?jump=")? {
                "nextslide" => self.place + 1,
                "previousslide" => self.place.checked_sub(1)?,
                "firstslide" => 0,
                "lastslide" => self.count - 1,
                _ => return None,
            },
        };
        (slide < self.count).then(|| link_target("anchor", &format!("{SLIDE}{}", slide + 1)))?
    }
}

/// How a slide is named as a place in the presentation, before its number from 1.
const SLIDE: &str = "slide:";

/// The slide that the anchor `name` names, from 0.
pub(crate) fn slide_named(name: &str, slides: usize) -> Option<usize> {
    let number: usize = name.strip_prefix(SLIDE)?.parse().ok()?;
    number.checked_sub(1).filter(|&slide| slide < slides)
}

/// The link that a click at a point of a slide follows, by what lies on top there: that of
/// the words, else that of the shape or picture. One that has none covers those below.
pub(crate) fn link_at(page: &SlidePage, (x, y): (f64, f64), fonts: &FontCache) -> Option<Rc<str>> {
    if page.charts.iter().any(|chart| chart.transform.contains(chart.frame(), x, y)) {
        return None;
    }
    let words = |text: &[BodyParagraph], target| {
        let has_links = text.iter().flat_map(|p| &p.runs).any(|run| run.link.is_some());
        has_links.then(|| select::link_at(page, target, (x, y), fonts)).flatten()
    };
    for (table, on_it) in page.tables.iter().enumerate().rev() {
        let under = |cell: &super::table::TableCell| x >= cell.x && x < cell.x + cell.w && y >= cell.y && y < cell.y + cell.h;
        if let Some(cell) = on_it.cells.iter().position(under) {
            return words(&on_it.cells[cell].paragraphs, PmlTarget::TableCell { table, cell });
        }
    }
    for (i, shape) in page.shapes.iter().enumerate().rev() {
        let is_there = shape.transform.contains(shape.frame(), x, y);
        let link = words(&shape.paragraphs, PmlTarget::Shape(i)).or_else(|| shape.link.clone().filter(|_| is_there));
        if link.is_some() || (is_there && shape.paint.fill.is_some()) {
            return link;
        }
    }
    page.pictures.iter().rev().find(|picture| picture.transform().contains(picture.frame(), x, y))?.link.clone()
}
