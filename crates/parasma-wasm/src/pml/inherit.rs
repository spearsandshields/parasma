//! What an object of a slide takes from the placeholder that it stands for in its layout, and
//! from that in the master (`p:ph`, §19.3.1.36): its place, its look, how its text stands and
//! the list styles of that. Where they say nothing, the text styles of the master do
//! (`p:txStyles`, §19.3.1.52), and for a text in no placeholder those of the presentation
//! (`p:defaultTextStyle`, §19.2.1.8).

use std::borrow::Cow;

use ooxml_dml::types::{CTTextBodyProperties, CTTextListStyle, EGTextAutofit, ShapeStyle, TextBody};

use super::deck::{Layout, Slide};
use super::tree::{Ph, Sp};
use crate::engine::shape::ShapeProps;
use crate::engine::color::parse_dml_pct;
use crate::engine::text_body::{named_by, BodyRules, TextStyleChain};
use crate::engine::transform::EmuBox;

/// The most placeholders of a layout or a master that one can stand for. Declared: a layout has
/// at most some tens, and those after them are not looked at.
pub(super) const MAX_PLACEHOLDERS: usize = 256;

/// The size of a text for which nothing names one, points. The standard names none.
const DEFAULT_PT: f64 = 18.0;

/// What a placeholder is for, as far as that says which one it stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Title,
    Date,
    Footer,
    Number,
    Header,
    /// All that have content of the slide: text, pictures, tables and so on.
    Content,
}

impl Role {
    fn of(ph: &Ph) -> Role {
        match ph.kind() {
            "title" | "ctrTitle" => Role::Title,
            "dt" => Role::Date,
            "ftr" => Role::Footer,
            "sldNum" => Role::Number,
            "hdr" => Role::Header,
            _ => Role::Content,
        }
    }
}

/// The one of `places` that `ph` stands for.
///
/// Guessed, as the standard only has the attributes. Titles, dates, footers, numbers and
/// headers go by their kind alone. All others are content: on a layout the one with the same
/// `@idx`, else the first of the same `@type`, and on a master the first of all, as it has one
/// body for whatever a layout makes of it.
fn stands_for<'a>(places: &'a [Sp], ph: &Ph, on_master: bool) -> Option<&'a Sp> {
    let role = Role::of(ph);
    let mut alike = places.iter().filter_map(|sp| Some((sp, sp.ph.as_ref()?))).filter(|(_, other)| Role::of(other) == role);
    let found = if on_master || role != Role::Content {
        alike.next()
    } else {
        let same = |(_, other): &(_, &Ph)| other.idx == ph.idx;
        alike.clone().find(same).or_else(|| alike.find(|(_, other)| other.kind() == ph.kind()))
    };
    found.map(|(sp, _)| sp)
}

/// The placeholders that an object takes from, the nearest first: that of the layout, then that
/// of the master. It has none if it is no placeholder.
#[derive(Default)]
pub(super) struct Under<'a>([Option<&'a Sp>; 2]);

impl<'a> Under<'a> {
    pub(super) fn of(ph: Option<&Ph>, layout: &'a Layout) -> Self {
        let Some(ph) = ph else { return Under::default() };
        let on_layout = stands_for(&layout.places, ph, false);
        // What the layout says of its kind counts for the master.
        let kind = on_layout.and_then(|sp| sp.ph.as_ref()).unwrap_or(ph);
        Under([on_layout, stands_for(&layout.master.places, kind, true)])
    }

    fn each(&self) -> impl Iterator<Item = &'a Sp> + use<'a> {
        self.0.into_iter().flatten()
    }

    /// The box `own` of an object and its properties, completed: its place with how it turns,
    /// its outline, its fill, its line and its effects, each as a whole.
    pub(super) fn dress<'o>(&self, mut own: Option<EmuBox>, props: &'o ShapeProps) -> (Option<EmuBox>, Cow<'o, ShapeProps>) {
        let mut props = Cow::Borrowed(props);
        for other in self.each() {
            let (all, from) = (props.to_mut(), &other.props);
            if own.is_none() && other.own.is_some() {
                own = other.own;
                all.typed.transform.clone_from(&from.typed.transform);
            }
            if all.custgeom.is_none() && all.typed.geometry.is_none() {
                all.custgeom.clone_from(&from.custgeom);
                all.typed.geometry.clone_from(&from.typed.geometry);
            }
            let (all, from) = (&mut all.typed, &from.typed);
            all.fill_properties = all.fill_properties.take().or_else(|| from.fill_properties.clone());
            all.line = all.line.take().or_else(|| from.line.clone());
            all.effect_properties = all.effect_properties.take().or_else(|| from.effect_properties.clone());
        }
        (own, props)
    }

    /// The style of `sp`, which names what the theme gives it (`p:style`, §19.3.1.46).
    pub(super) fn style(&self, sp: &'a Sp) -> Option<&'a ShapeStyle> {
        std::iter::once(sp).chain(self.each()).find_map(|sp| sp.style.as_ref())
    }

    /// How the text of `sp` stands (`a:bodyPr`, §21.1.2.1.1), each property for itself.
    ///
    /// Guessed: how much it is shrunk (`a:normAutofit`) is not among them. A program works that
    /// out for one text, and the one on the layout is another.
    pub(super) fn body(&self, sp: &Sp) -> CTTextBodyProperties {
        let mut all = sp.body.as_ref().map(|body| body.pr.clone()).unwrap_or_default();
        for from in self.each().filter_map(|sp| sp.body.as_ref()).map(|body| &body.pr) {
            macro_rules! inherit {
                ($($name:ident)*) => { $(if all.$name.is_none() { all.$name.clone_from(&from.$name); })* };
            }
            inherit!(rot spc_first_last_para vert_overflow horz_overflow vert wrap l_ins t_ins r_ins b_ins num_col spc_col rtl_col anchor anchor_ctr upright);
        }
        all
    }

    /// The list styles that the text of `sp` takes from.
    ///
    /// Deviation, declared: the text of a shape that is no placeholder does not take the
    /// `p:otherStyle` of the master (§19.3.1.35), nor that of a text box its `p:bodyStyle`, as a
    /// note in the standard has it: with the latter each text box would have bullets. Decks in
    /// which the two differ have their own font and size in the style of the presentation.
    pub(super) fn text(&self, sp: &'a Sp, slide: &'a Slide) -> TextStyleChain<'a> {
        let lists = std::iter::once(sp).chain(self.each()).filter_map(|sp| sp.body.as_ref()?.list.as_ref()).map(Cow::Borrowed);
        let named = self.style(sp).map(|style| Cow::Owned(named_by(&style.font_ref)));
        let styles = &slide.layout.master.text;
        let of_master = sp.ph.as_ref().and_then(|ph| match Role::of(ph) {
            Role::Title => styles.title_style.as_deref(),
            Role::Content => styles.body_style.as_deref(),
            _ => styles.other_style.as_deref(),
        });
        TextStyleChain { layers: lists.chain(named).chain(of_master.map(Cow::Borrowed)).chain(slide.default_text.as_deref().map(Cow::Borrowed)).collect() }
    }
}

/// The list styles that the text of a cell takes from: its own, those that the style of its
/// table has for it, and those of the presentation, as in a shape. Guessed: in this order.
pub(super) fn of_cell<'a>(text: &'a TextBody, styled: impl Iterator<Item = &'a CTTextListStyle>, slide: &'a Slide) -> TextStyleChain<'a> {
    let layers = text.lst_style.as_deref().into_iter().chain(styled).chain(slide.default_text.as_deref());
    TextStyleChain { layers: layers.map(Cow::Borrowed).collect() }
}

/// How high a line is by the size of its largest letters. As measured in PowerPoint for Arial,
/// Calibri and Tahoma, whose own tables have other numbers. Guessed for all other faces.
pub(super) const EM_LINE: f64 = 1.2;

/// How the texts of a slide are read, one with the properties `body` if it stands in a shape.
///
/// How much smaller it is than its letters are in the file is as PowerPoint has stored it
/// (`a:normAutofit`, §21.1.2.1.3). Declared: it is not worked out anew.
pub(super) fn rules<'a>(body: Option<&CTTextBodyProperties>, slide: &'a Slide) -> BodyRules<'a> {
    let fit = body.and_then(|body| match body.text_autofit.as_deref()? {
        EGTextAutofit::NormAutofit(fit) => Some(fit),
        _ => None,
    });
    let part = |of: Option<&String>| parse_dml_pct(of?);
    BodyRules {
        default_pt: DEFAULT_PT,
        shows_links: true,
        scale: part(fit.and_then(|fit| fit.font_scale.as_ref())).map(|scale| scale.clamp(0.01, 1.0)),
        tighter: part(fit.and_then(|fit| fit.ln_spc_reduction.as_ref())).unwrap_or(0.0).clamp(0.0, 0.9),
        number: Some(&slide.number),
    }
}
