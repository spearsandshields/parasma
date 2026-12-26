//! What the template of a slide draws on it: the logos, bands and lines of its master
//! (`p:sldMaster`, §19.3.1.42) and of its layout (`p:sldLayout`, §19.3.1.39). Their
//! placeholders are none of it, as they are for the slides to fill.
//!
//! Declared: it is painted and no more. It is not searched, selected or copied, and its links
//! are not followed, as it belongs to the template and is the same on each slide.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::shape::SlideObject;
use super::tree::{Item, What};
use crate::engine::text_body::{shows_slide_number, BodyTheme};

/// The most objects that are kept laid out besides those of the template that was painted
/// last. Each slide can map the colours in a way of its own, and so give one master as many
/// looks: past this number, what was kept goes and is laid out again when a slide with it is
/// painted.
const MAX_KEPT: usize = 20_000;

/// An object of a template, as it is on each slide that has it.
pub(super) enum Kept {
    Laid(SlideObject),
    /// One that shows the number of the slide, by its place in the template: it is laid out
    /// for each slide.
    Numbered(usize),
}

/// The looks of templates, by where the objects of each and the theme that colours them are,
/// which stay there as long as the deck does.
type Looks = HashMap<(*const Item, *const BodyTheme), Rc<[Kept]>>;

/// The objects of the templates of a deck, laid out when the first slide that has them is
/// painted.
#[derive(Default)]
pub(super) struct Artwork {
    kept: RefCell<Looks>,
}

impl Artwork {
    /// Forgets what is kept, as other fonts can have come.
    pub(super) fn clear(&self) {
        self.kept.borrow_mut().clear();
    }

    /// The objects `art` of a template in the colours of `theme`, each laid out by `build`.
    pub(super) fn of(&self, art: &[Item], theme: &Rc<BodyTheme>, build: &dyn Fn(&Item) -> Option<SlideObject>) -> Rc<[Kept]> {
        let key = (art.as_ptr(), Rc::as_ptr(theme));
        if let Some(kept) = self.kept.borrow().get(&key) {
            return kept.clone();
        }
        let lay_out = |(place, item)| if shows_number(item) { Some(Kept::Numbered(place)) } else { build(item).map(Kept::Laid) };
        let laid: Rc<[Kept]> = art.iter().enumerate().filter_map(lay_out).collect();
        let mut kept = self.kept.borrow_mut();
        if kept.values().map(|laid| laid.len()).sum::<usize>() + laid.len() > MAX_KEPT {
            kept.clear();
        }
        kept.insert(key, laid.clone());
        laid
    }
}

fn shows_number(item: &Item) -> bool {
    match &item.what {
        What::Shape(sp) => sp.body.as_ref().is_some_and(|body| body.p.iter().any(shows_slide_number)),
        What::Table(table, _) => {
            let mut cells = table.tr.iter().flat_map(|row| &row.tc).filter_map(|cell| cell.tx_body.as_deref());
            cells.any(|text| text.p.iter().any(shows_slide_number))
        }
        _ => false,
    }
}
