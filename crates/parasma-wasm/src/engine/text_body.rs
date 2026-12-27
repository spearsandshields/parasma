//! The text of a drawing (`a:CT_TextBody`, §21.1.2.1): what its paragraphs say. Slides with
//! their tables have it, and the shapes on sheets. [`super::text_lines`] breaks it into lines
//! and paints it.
//!
//! The host brings what is its own: the styles that the text inherits, its box, and
//! [`BodyRules`] for the rest.
//!
//! Deviations, declared: warped text (`a:prstTxWarp`), letters with an outline or without a plain
//! fill, and math (`a14:m`) are not read.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use ooxml_dml::types::{
    CTFontReference, CTHyperlink, CTTextBodyProperties, CTTextField, CTTextListStyle, CTTextSpacing, CTTextTabStop, EGFillProperties, EGTextBullet, EGTextBulletColor, EGTextBulletSize,
    EGTextBulletTypeface, EGTextRun, STFontCollectionIndex, STSchemeColorVal, STTextAlignType, STTextAnchoringType, STTextCapsType, STTextFontAlignType, STTextTabAlignType,
    STTextVerticalType, STTextWrappingType, SolidColorFill, TextCharacterProperties, TextFont, TextParagraph, TextParagraphProperties,
};

use super::color::parse_dml_pct;
use super::counter::{self, CounterStyle};
use super::fonts::{self, font_slot_class, FontCache, FontSlot, DEFAULT_FONT_FAMILY};
use super::geom::Insets;
use super::raw_xml::{first_chars, scan_attr_str};
use super::symbol_font::{SymbolFace, SymbolFont};
use super::units::{emu_to_px, length_px, pt_to_px};

// ─── The theme ─────────────────────────────────────────────────────────────────

/// What a text takes from its theme, and slides for all they draw: the 12-slot `clrScheme`
/// (§20.1.6.2 — `dk1 lt1 dk2 lt2 accent1-6 hlink folHlink`, each already a
/// `#rrggbb`/`RRGGBB` hex with `dk1/lt1` sysClr resolved via `lastClr`) plus the
/// colour mapping, on slides `<p:clrMap>` (§19.3.1.6), of the names
/// `bg1`, `tx1`, `accent1` and so on to scheme slots (possibly SWAPPED). A `<a:schemeClr>`
/// resolves against this ([`resolve_scheme_color`]). A workbook has one, and
/// in a presentation each master has one, whose mapping a layout or a slide can change.
/// An empty theme (parse miss) yields `None` for every
/// `schemeClr` (scheme colours then drop out).
#[derive(Debug, Clone, Default)]
pub(crate) struct BodyTheme {
    /// slot name (`dk1`/`lt1`/`accent1`/…) → `RRGGBB` (no `#`).
    pub scheme: HashMap<String, String>,
    /// name of the mapping (`bg1`/`tx1`/`bg2`/`tx2`/…) → scheme slot name.
    pub clrmap: HashMap<String, String>,
    /// The theme `<a:fontScheme>` typefaces (§20.1.4.1.18). Runs whose
    /// `rPr` names a `+mj-…`/`+mn-…` theme ref (or no font at all) resolve
    /// through here.
    pub fonts: ThemeFontScheme,
}

impl BodyTheme {
    /// The theme part `xml` as the texts of a document or a workbook use it. Neither has a
    /// `p:clrMap`: the names of text and background are the first four slots, and the settings
    /// of a document can map each name anew
    /// ([`ThemeFonts::mapping`](crate::engine::fonts::ThemeFonts::mapping)).
    pub(crate) fn read(xml: &str) -> Self {
        let mapped = [("tx1", "dk1"), ("bg1", "lt1"), ("tx2", "dk2"), ("bg2", "lt2")];
        BodyTheme {
            scheme: fonts::theme_colors(xml),
            clrmap: mapped.map(|(name, slot)| (name.to_string(), slot.to_string())).into(),
            fonts: ThemeFontScheme::read(xml),
        }
    }

    /// Resolve a scheme slot name (`dk1`/`accent1`/…) to its `#rrggbb` hex.
    pub(crate) fn slot_hex(&self, slot: &str) -> Option<String> {
        self.scheme.get(slot).map(|h| format!("#{}", h.to_lowercase()))
    }
}

/// The six theme fontScheme typefaces (§20.1.4.1.24/.25 majorFont/minorFont ×
/// latin/ea/cs). Each is `None` when the theme part was missing/garbled, and
/// `Some("")` when the theme writes an EMPTY typeface (PowerPoint's CJK themes
/// write `<a:ea typeface=""/>` and delegate EA to the latin face via the
/// script-supplemental table — we approximate that delegation by falling back
/// to the latin slot, see [`Styles::faces`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct ThemeFontScheme {
    pub major_latin: Option<String>,
    pub minor_latin: Option<String>,
    pub major_ea: Option<String>,
    pub minor_ea: Option<String>,
    pub major_cs: Option<String>,
    pub minor_cs: Option<String>,
}

impl ThemeFontScheme {
    /// Read the `<a:fontScheme>` of a theme part (§20.1.4.1.18). An attribute that is
    /// there but empty (`<a:ea typeface=""/>`) is kept as `Some("")`: a theme that
    /// delegates EA to latin is not a missing one (see [`Styles::faces`]).
    pub(crate) fn read(xml: &str) -> Self {
        let scan_slot = |container: &str, tag: &str| -> Option<String> {
            let start = xml.find(&format!("<a:{container}"))?;
            let chunk = &xml[start..];
            let end = chunk
                .find(&format!("</a:{container}"))
                .unwrap_or(chunk.len());
            let chunk = &chunk[..end];
            let t = chunk.find(&format!("<a:{tag} "))?;
            scan_attr_str(&chunk[t..], "typeface")
        };
        Self {
            major_latin: scan_slot("majorFont", "latin"),
            major_ea: scan_slot("majorFont", "ea"),
            major_cs: scan_slot("majorFont", "cs"),
            minor_latin: scan_slot("minorFont", "latin"),
            minor_ea: scan_slot("minorFont", "ea"),
            minor_cs: scan_slot("minorFont", "cs"),
        }
    }

    /// Resolve a DML theme-font reference (`+mj-lt`/`+mn-ea`/… — §20.1.4.1) to
    /// its typeface, or pass a literal name through. Returns `None` for an
    /// empty/unfilled slot (callers then apply their slot-specific fallback).
    pub(crate) fn resolve_ref(&self, name: &str) -> Option<String> {
        let mapped = match name {
            "+mj-lt" => self.major_latin.as_deref(),
            "+mn-lt" => self.minor_latin.as_deref(),
            "+mj-ea" => self.major_ea.as_deref(),
            "+mn-ea" => self.minor_ea.as_deref(),
            "+mj-cs" => self.major_cs.as_deref(),
            "+mn-cs" => self.minor_cs.as_deref(),
            other => Some(other),
        };
        mapped.filter(|s| !s.is_empty()).map(str::to_owned)
    }
}

/// The CSS colour of an `EGFillProperties` that is a `solidFill` (see
/// [`color_choice_css`]); gradient and pattern fills return `None`.
pub(crate) fn solid_fill_hex(
    fill: Option<&ooxml_dml::types::EGFillProperties>,
    theme: &BodyTheme,
) -> Option<String> {
    use ooxml_dml::types::EGFillProperties;
    let EGFillProperties::SolidFill(sf) = fill? else {
        return None;
    };
    color_choice_css(sf.color_choice.as_deref(), theme)
}

/// Resolve any `EGColorChoice` as CSS (`#rrggbb`, or `rgba()` when the colour
/// is translucent), a `schemeClr` through the theme and its colour map
/// ([`resolve_scheme_color`]); see [`crate::engine::shape::color_css`].
pub(crate) fn color_choice_css(
    choice: Option<&ooxml_dml::types::EGColorChoice>,
    theme: &BodyTheme,
) -> Option<String> {
    crate::engine::shape::color_css(choice, &|v| resolve_scheme_color(v, theme))
}

/// Resolve a `<a:schemeClr@val>` to a base `#rrggbb` against the theme. The names of
/// `<p:clrMap>` (§19.3.1.6) go through it, those that it lacks standing for themselves, and
/// `dk1`, `lt1`, `dk2` and `lt2` are colours of the theme itself. `phClr` is one only where
/// a style of the theme is drawn (§20.1.4.1.7).
pub(crate) fn resolve_scheme_color(
    val: &ooxml_dml::types::STSchemeColorVal,
    theme: &BodyTheme,
) -> Option<String> {
    use ooxml_dml::types::STSchemeColorVal as V;
    let name = val.to_string();
    match val {
        V::PhClr => None,
        V::Dk1 | V::Lt1 | V::Dk2 | V::Lt2 => theme.slot_hex(&name),
        _ => theme.slot_hex(theme.clrmap.get(&name).unwrap_or(&name)),
    }
}

// ─── List styles ───────────────────────────────────────────────────────────────

/// The list styles that a text takes from where it says nothing itself, the strongest first:
/// that of its own body (`a:lstStyle`, §21.1.2.4.12), and what its host puts under it. Where
/// none of them says something either, the host has a size for it, and it has no bullet, no
/// indent and the colour `tx1`.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextStyleChain<'a> {
    pub(crate) layers: Vec<Cow<'a, CTTextListStyle>>,
}

impl TextStyleChain<'_> {
    /// What they say of the paragraphs of `level`, from 0, the strongest first: each the
    /// properties of the level, then those for all of them (`a:defPPr`, §21.1.2.2.2).
    fn at(&self, level: usize) -> Vec<&TextParagraphProperties> {
        let of = |list| level_of(list, level).into_iter().chain(list.def_p_pr.as_deref());
        self.layers.iter().flat_map(|list| of(list)).collect()
    }
}

fn level_of(list: &CTTextListStyle, level: usize) -> Option<&TextParagraphProperties> {
    let CTTextListStyle { lvl1p_pr, lvl2p_pr, lvl3p_pr, lvl4p_pr, lvl5p_pr, lvl6p_pr, lvl7p_pr, lvl8p_pr, lvl9p_pr, .. } = list;
    [lvl1p_pr, lvl2p_pr, lvl3p_pr, lvl4p_pr, lvl5p_pr, lvl6p_pr, lvl7p_pr, lvl8p_pr, lvl9p_pr][level.min(8)].as_deref()
}

/// The fonts and the colour that the style of a shape or of a table names for a text
/// (`a:fontRef`, §20.1.4.1.17), as a list style.
pub(crate) fn named_by(font: &CTFontReference) -> CTTextListStyle {
    let faces = match font.idx {
        STFontCollectionIndex::Major => ["+mj-lt", "+mj-ea", "+mj-cs"].map(Some),
        STFontCollectionIndex::Minor => ["+mn-lt", "+mn-ea", "+mn-cs"].map(Some),
        STFontCollectionIndex::None => [None; 3],
    };
    let [latin, ea, cs] = faces.map(|name| {
        name.map(|name| Box::new(TextFont { typeface: name.to_string(), panose: None, pitch_family: None, charset: None, extra_attrs: Default::default() }))
    });
    let solid = |color| Box::new(EGFillProperties::SolidFill(Box::new(SolidColorFill { color_choice: Some(color), ..Default::default() })));
    let props = TextCharacterProperties {
        latin,
        ea,
        cs,
        fill_properties: font.color_choice.clone().map(solid),
        ..Default::default()
    };
    let all = TextParagraphProperties { def_r_pr: Some(Box::new(props)), ..Default::default() };
    CTTextListStyle { def_p_pr: Some(Box::new(all)), ..Default::default() }
}

/// The properties of a paragraph: its own (`a:pPr`, §21.1.2.2.7), then those that it inherits.
///
/// Guessed: its own `a:defRPr` (§21.1.2.3.2) is not for its runs.
struct Styles<'a> {
    own: Option<&'a TextParagraphProperties>,
    under: Vec<&'a TextParagraphProperties>,
}

impl<'a> Styles<'a> {
    fn of(p: &'a TextParagraph, chain: &'a TextStyleChain) -> Self {
        Styles { own: p.p_pr.as_deref(), under: chain.at(outline_level(p)) }
    }

    /// The first that `get` finds in the properties of the paragraph.
    fn p<T>(&self, get: impl Fn(&'a TextParagraphProperties) -> Option<T>) -> Option<T> {
        self.own.into_iter().chain(self.under.iter().copied()).find_map(get)
    }

    /// The first that `get` finds in `own`, those of a run, and under them.
    fn r<T>(&self, own: RunProps<'a>, get: impl Fn(&'a TextCharacterProperties) -> Option<T>) -> Option<T> {
        own.into_iter().chain(self.under.iter().filter_map(|p| p.def_r_pr.as_deref())).find_map(get)
    }

    /// The faces of `text` in a run for Latin, East Asian and complex scripts (`a:latin`,
    /// `a:ea` and `a:cs`, §21.1.2.3.7, .3 and .1), as the file has them. Where nothing names
    /// one it is that of the minor font of the theme. A theme that names none for a script
    /// (`<a:ea typeface=""/>`, as Office writes it where the Latin face has those letters)
    /// means its Latin one.
    fn faces(&self, own: RunProps<'a>, text: &str, theme: &BodyTheme) -> Faces {
        let named = |face: Option<&'a str>| face.map(|name| theme.fonts.resolve_ref(name));
        let latin = named(self.r(own, |r| Some(r.latin.as_deref()?.typeface.as_str()))).flatten();
        let latin = latin.or_else(|| theme.fonts.resolve_ref("+mn-lt")).unwrap_or_else(|| DEFAULT_FONT_FAMILY.to_string());
        let other = |face: Option<&'a str>, minor: &Option<String>, none: &str| match (named(face), minor) {
            (Some(Some(name)), _) => name,
            (_, None) => none.to_string(),
            (None, Some(minor)) if !minor.is_empty() => minor.clone(),
            (_, Some(_)) => latin.clone(),
        };
        let ea = other(self.r(own, |r| Some(r.ea.as_deref()?.typeface.as_str())), &theme.fonts.minor_ea, fonts::DEFAULT_EAST_ASIA_FAMILY);
        let cs = other(self.r(own, |r| Some(r.cs.as_deref()?.typeface.as_str())), &theme.fonts.minor_cs, fonts::DEFAULT_COMPLEX_FAMILY);
        // A sign that was put in from a symbol font (`a:sym`, §21.1.2.3.10) has its code there:
        // one from U+F020 on, or, as PowerPoint writes an arrow that it makes of `-->`, the
        // letter of Latin-1 with that number. Guessed: the latter only if the run is nothing
        // else, as text after such a sign keeps its `a:sym`.
        let sym = self.r(own, |r| Some(r.sym.as_deref()?.typeface.as_str())).and_then(SymbolFont::from_family);
        let is_sign = !text.trim().is_empty() && text.trim().chars().all(|c| ('\u{80}'..='\u{ff}').contains(&c));
        let all = SymbolFont::from_family(&latin);
        Faces { names: [latin, ea, cs], signs: Signs { all: all.or(sym.filter(|_| is_sign)), private: sym.or(all) } }
    }
}

/// The faces of a run: their names for Latin, East Asian and complex scripts, and its symbol
/// fonts.
struct Faces {
    names: [String; 3],
    signs: Signs,
}

/// The symbol fonts of a run: that of all its letters, and that of those from U+F020 on, which
/// no other font has.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Signs {
    all: Option<SymbolFont>,
    private: Option<SymbolFont>,
}

impl Signs {
    /// The sign that `c` is, and the face that has it. [`super::symbol_font`] has the tables.
    fn map(self, c: char) -> Option<(char, SymbolFace)> {
        let font = if ('\u{f020}'..='\u{f0ff}').contains(&c) { self.private } else { self.all };
        font?.map(c)
    }
}

// ─── The box ───────────────────────────────────────────────────────────────────

/// Where a text is held in its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VAnchor {
    Top,
    Center,
    Bottom,
}

/// Whether the lines of a text end at the side of its box, or only where its paragraphs do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapMode {
    Square,
    None,
}

/// Where a text is held in its box: in a shape by `bodyPr@anchor` (§21.1.2.1.1), in a cell by
/// `tcPr@anchor` (§21.1.3.17). `just` and `dist`, which spread its lines, are the top.
pub(crate) fn text_anchor(own: Option<STTextAnchoringType>) -> VAnchor {
    match own {
        Some(STTextAnchoringType::Ctr) => VAnchor::Center,
        Some(STTextAnchoringType::B) => VAnchor::Bottom,
        _ => VAnchor::Top,
    }
}

/// Whether a text wraps at the side of its box (`bodyPr@wrap`, §21.1.2.1.1): it does if
/// nothing says it.
pub(crate) fn text_wrap(body: &CTTextBodyProperties) -> WrapMode {
    if body.wrap == Some(STTextWrappingType::None) { WrapMode::None } else { WrapMode::Square }
}

/// The insets of a shape's text (`bodyPr@lIns/tIns/rIns/bIns`, §21.1.2.1.1); one
/// that is absent or no number is its default.
pub(crate) fn text_insets(body: &CTTextBodyProperties) -> Insets {
    let default = Insets::text_default();
    let px = |own: &Option<String>, default| own.as_deref().and_then(coordinate_px).unwrap_or(default);
    Insets {
        left: px(&body.l_ins, default.left),
        top: px(&body.t_ins, default.top),
        right: px(&body.r_ins, default.right),
        bottom: px(&body.b_ins, default.bottom),
    }
}

/// By how much a text turns in its box, in 60,000ths of a degree, and which inset of the box is
/// on each side of it then.
pub(crate) type Quarter = (i64, fn(Insets) -> Insets);

/// How a text that does not run across its box stands in it (`bodyPr@vert`, §20.1.10.83).
/// `None` for one that runs across. East Asian, Mongolian and stacked vertical text turns as
/// `vert` does, and its [`Flow`] says which of its letters stand upright.
pub(crate) fn text_quarter(body: &CTTextBodyProperties) -> Option<Quarter> {
    match body.vert? {
        STTextVerticalType::Horz => None,
        STTextVerticalType::Vert270 => Some((16_200_000, Insets::turned_left)),
        _ => Some((5_400_000, Insets::turned_right)),
    }
}

// ─── Paragraphs and runs ───────────────────────────────────────────────────────

/// How the lines of a paragraph stand between the sides of the box (`pPr@algn`, §20.1.10.59).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParaAlign {
    Left,
    Center,
    Right,
    /// From one side to the other, with wider gaps between the words, but for a line that is
    /// short. Declared: `justLow`, which is to make the joins between Arabic letters longer, is
    /// the same, as Word lengthens none for it.
    Justify,
    /// The same with the line that is short (`dist`).
    Distribute,
    /// As [`Self::Justify`], but with wider gaps between all letters (`thaiDist`).
    DistributeLetters,
}

/// How the lines of a text lie in its box (`a:bodyPr`, §21.1.2.1.1): in how many columns, how
/// far apart these are, px, and whether the first one is at the right.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Flow {
    pub columns: usize,
    pub gap: f64,
    pub from_right: bool,
    /// Which letters stand upright in a text that goes down its box (`@vert`, §20.1.10.83).
    pub upright: Upright,
    /// Whether each line is above the one before it. In a box on its end it is at the right then.
    pub is_upwards: bool,
}

impl Default for Flow {
    fn default() -> Self {
        Flow { columns: 1, gap: 0.0, from_right: false, upright: Upright::None, is_upwards: false }
    }
}

/// Which letters stand upright in a line that goes down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Upright {
    #[default]
    None,
    EastAsian,
    /// All of them, one below the other.
    All,
}

impl Upright {
    /// Whether `c` does. East Asian signs that point along the line turn with it: brackets,
    /// dashes, colons (UAX #50, the values R and Tr).
    pub(crate) fn has(self, c: char) -> bool {
        let turns = matches!(c, '\u{3008}'..='\u{3011}' | '\u{3014}'..='\u{301f}' | '\u{3030}' | '\u{30a0}' | '\u{30fc}' | '\u{fe59}'..='\u{fe5e}'
            | '\u{ff08}' | '\u{ff09}' | '\u{ff0d}' | '\u{ff1a}'..='\u{ff1e}' | '\u{ff3b}' | '\u{ff3d}' | '\u{ff3f}' | '\u{ff5b}'..='\u{ffdf}' | '\u{ffe3}');
        match self {
            Upright::None => false,
            Upright::EastAsian => font_slot_class(c) == FontSlot::EastAsia && !turns,
            Upright::All => true,
        }
    }

    /// How far to the right and up `c` moves where it stands upright, as a share of its size: a
    /// full stop and a comma stand at the foot of their square, on the left, and in a text that
    /// goes down at its head, on the right.
    pub(crate) fn aside(c: char) -> f64 {
        if matches!(c, '、' | '。' | '，' | '．') { 0.6 } else { 0.0 }
    }
}

impl Flow {
    pub(crate) fn of(body: &CTTextBodyProperties) -> Self {
        Flow {
            // The most that there can be (`ST_TextColumnCount`, §20.1.10.65).
            columns: body.num_col.unwrap_or(1).clamp(1, 16) as usize,
            gap: body.spc_col.map_or(0.0, |gap| emu_to_px(gap.into())),
            from_right: body.rtl_col.unwrap_or(false),
            upright: match body.vert {
                Some(STTextVerticalType::EaVert | STTextVerticalType::MongolianVert) => Upright::EastAsian,
                Some(STTextVerticalType::WordArtVert | STTextVerticalType::WordArtVertRtl) => Upright::All,
                _ => Upright::None,
            },
            // "Lines" of Mongolian text are "displayed left to right", as stacked ones are.
            is_upwards: matches!(body.vert, Some(STTextVerticalType::MongolianVert | STTextVerticalType::WordArtVert)),
        }
    }
}

/// A tab stop (`a:tab`, §21.1.2.2.13): how far in it is, px, and what part of the text that
/// follows the tab stands there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TabStop {
    pub at: f64,
    pub align: STTextTabAlignType,
}

/// A height that a paragraph has for its lines or beside them (`a:CT_TextSpacing`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Height {
    /// A share of how high the line is.
    Share(f64),
    Px(f64),
}

impl Height {
    /// It in px, `line` being how high the line is.
    pub(crate) fn of(self, line: f64) -> f64 {
        match self {
            Height::Share(share) => share * line,
            Height::Px(px) => px,
        }
    }

    /// `None` for one without a number. A share is of a line that is not changed itself, which
    /// is guessed for the spaces: the standard has "the size of the largest text on each line"
    /// (§21.1.2.2.11).
    fn read(own: &CTTextSpacing) -> Option<Height> {
        let points = own.spc_pts.as_ref().map(|points| Height::Px(pt_to_px(f64::from(points.value.clamp(0, 158_400)) / 100.0)));
        points.or_else(|| Some(Height::Share(parse_dml_pct(&own.spc_pct.as_ref()?.value)?.clamp(0.0, 132.0))))
    }
}

/// One paragraph: its runs, and how its lines are set.
#[derive(Debug, Clone)]
pub(crate) struct BodyParagraph {
    pub runs: Vec<BodyRun>,
    pub align: ParaAlign,
    pub bullet: Option<Box<Bullet>>,
    /// How far into the box its first line begins (`pPr@marL` and `@indent` together,
    /// §21.1.2.2.7), and the others (`@marL`), px. A bullet stands at the nearer of the two, and
    /// the first letter after it at the further one.
    pub indent_first_px: f64,
    pub indent_rest_px: f64,
    /// How high its lines are (`a:lnSpc`, §21.1.2.2.5).
    pub line: Height,
    /// What is above and below it (`a:spcBef` and `a:spcAft`, §21.1.2.2.10 and .9).
    pub before: Height,
    pub after: Height,
    /// Whether it runs from right to left (`pPr@rtl`, §21.1.2.2.7). Its indents and its tab
    /// stops count from the right then.
    pub is_rtl: bool,
    /// Its tab stops, from the side of the box where its lines begin, and how far apart those
    /// after them are, px.
    pub tabs: Vec<TabStop>,
    pub tab_every: f64,
    /// Where the letters stand in a line that has larger ones (`pPr@fontAlgn`, §20.1.10.66).
    pub font_align: STTextFontAlignType,
}

impl BodyParagraph {
    /// Its letters as they were typed: a place in it is a byte of this text. Its bullet is no
    /// part of it.
    pub(crate) fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }
}

/// The bullet or the number of a paragraph (§21.1.2.4).
#[derive(Debug, Clone)]
pub(crate) struct Bullet {
    /// It as a text, in a face, a size and a colour of its own.
    pub run: BodyRun,
    /// The level of its list, from 0.
    pub level: usize,
    /// Which one it is in a numbered list, and how that counts, by the names of
    /// `ST_NumberFormat` (§17.18.59).
    pub number: Option<(i32, &'static str)>,
}

/// Which letters of a run show as capitals (`rPr@cap`, §21.1.2.3.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Capitals {
    #[default]
    None,
    All,
    /// All, the small letters as small capitals.
    Small,
}

/// How large a small capital is by the size of its run, and a raised or lowered letter. Both
/// guessed: the standard has no number for them.
const SMALL_CAPITAL: f64 = 0.8;
const RAISED: f64 = 2.0 / 3.0;

/// Letters that look the same.
#[derive(Debug, Clone, Default)]
pub(crate) struct BodyRun {
    /// They as they were typed.
    pub text: String,
    /// The size of its letters, points, and the one that counts for the height of its line,
    /// which a raised letter does not lower.
    pub font_pt: f64,
    pub line_pt: f64,
    pub bold: bool,
    pub italic: bool,
    /// Its faces for Latin, East Asian and complex scripts, or those that stand in for them.
    pub family: String,
    pub family_east_asia: String,
    pub family_complex: String,
    /// The faces for the Hebrew and Arabic letters of it that `family_complex` does not have.
    pub stand_ins: Vec<&'static str>,
    pub signs: Signs,
    pub capitals: Capitals,
    /// How much is between its letters (`rPr@spc`), px.
    pub spacing: f64,
    /// How far they stand above the line (`rPr@baseline`), px.
    pub rise: f64,
    pub color: String,
    /// How many lines are under it and through it (`rPr@u`, `@strike`), up to two each.
    pub lines_under: u8,
    pub lines_through: u8,
    /// The colour behind its letters (`a:highlight`, §21.1.2.3.4).
    pub mark: Option<String>,
    /// Where a click on it goes, as [`settle_links`] has put it.
    pub link: Option<Rc<str>>,
}

impl BodyRun {
    /// The face and the size, points, in which `c` is drawn.
    pub(crate) fn look(&self, c: char) -> (&str, f64) {
        if let Some((_, face)) = self.signs.map(c) {
            return (face.family().unwrap_or(&self.family), self.font_pt);
        }
        let is_small = self.capitals == Capitals::Small && c.is_lowercase();
        (self.family_of(c), if is_small { self.font_pt * SMALL_CAPITAL } else { self.font_pt })
    }

    /// The face for `c` as a letter of its script.
    pub(crate) fn family_of(&self, c: char) -> &str {
        match slot_of(c) {
            FontSlot::EastAsia => &self.family_east_asia,
            FontSlot::ComplexScript => fonts::script_face(c).filter(|own| self.stand_ins.contains(own)).unwrap_or(&self.family_complex),
            FontSlot::Ascii | FontSlot::HighAnsi => &self.family,
        }
    }

    /// Whether something besides its letters is drawn: a line, or a colour behind it.
    pub(crate) fn has_lines(&self) -> bool {
        self.lines_under + self.lines_through > 0 || self.mark.is_some()
    }

    /// Add to `shown` what is drawn for `c`.
    pub(crate) fn show(&self, c: char, shown: &mut String) {
        match self.signs.map(c) {
            Some((sign, _)) => shown.push(sign),
            None if c.is_control() => shown.push(' '),
            None if self.capitals != Capitals::None => shown.extend(c.to_uppercase()),
            None => shown.push(c),
        }
    }

    /// Letters that look like these, with the text `text`.
    pub(crate) fn writing(&self, text: String, fonts: &FontCache) -> BodyRun {
        BodyRun { stand_ins: stand_ins(&text, &self.family_complex, fonts), text, ..self.clone() }
    }

    /// All of it as it is drawn.
    pub(crate) fn shown(&self) -> String {
        let mut shown = String::new();
        self.text.chars().for_each(|c| self.show(c, &mut shown));
        shown
    }
}

/// Which of the faces of a run has `c`. A run of a drawing does not say that it is one of a
/// complex script, so its letters do.
pub(crate) fn slot_of(c: char) -> FontSlot {
    match font_slot_class(c) {
        // Thai, Lao, Tibetan, Burmese and Khmer are complex scripts as well (§21.1.2.3.1).
        _ if matches!(c, '\u{e00}'..='\u{109f}' | '\u{1780}'..='\u{17ff}') => FontSlot::ComplexScript,
        FontSlot::HighAnsi => FontSlot::Ascii,
        slot => slot,
    }
}

/// What a line break (`a:br`, §21.1.2.2.1) has for a letter. It is one that XML cannot have.
pub(crate) const BREAK: char = '\u{b}';
const BREAK_TEXT: &str = "\u{b}";

/// The properties of a run (`a:rPr`, §21.1.2.3.9), `None` if it has none.
type RunProps<'a> = Option<&'a TextCharacterProperties>;

/// What the host of a text decides about how it is read.
#[derive(Default)]
pub(crate) struct BodyRules<'a> {
    /// The size of a run that neither it nor a list style names, points.
    pub default_pt: f64,
    /// Whether links have the colour that the theme has for them, and a line under them.
    pub shows_links: bool,
    /// How much smaller its letters are than the file has them, to fit in their box
    /// (`a:normAutofit@fontScale`, §21.1.2.1.3), and what that takes off the share of each line
    /// (`@lnSpcReduction`).
    pub scale: Option<f64>,
    pub tighter: f64,
    /// What a field with the number of the slide shows.
    pub number: Option<&'a str>,
}

impl BodyRules<'_> {
    /// The runs of `p` that have letters. A line break is one, as [`BREAK`], a field is one
    /// with the text that it had when the file was saved, and the line that nothing stands on
    /// has an empty one, for its height (`a:endParaRPr`, §21.1.2.2.3).
    ///
    /// Of the fields (`a:fld`, §21.1.2.2.4) the number of the slide is counted anew. Declared:
    /// a date is that of when the file was saved, and not of today.
    pub(crate) fn runs<'p>(&'p self, p: &'p TextParagraph) -> Vec<(RunProps<'p>, &'p str)> {
        let text = |field: &'p CTTextField| if is_slide_number(field) { self.number.or(field.t.as_deref()) } else { field.t.as_deref() };
        let mut runs: Vec<_> = (p.text_run.iter())
            .filter_map(|run| match run {
                EGTextRun::R(run) => Some((run.r_pr.as_deref(), run.t.as_str())),
                EGTextRun::Br(br) => Some((br.r_pr.as_deref(), BREAK_TEXT)),
                EGTextRun::Fld(field) => Some((field.r_pr.as_deref(), text(field)?)),
            })
            .filter(|(_, text)| !text.is_empty())
            .collect();
        if runs.last().is_none_or(|&(_, text)| text == BREAK_TEXT) {
            let before = runs.last().and_then(|&(props, _)| props);
            runs.push((p.end_para_r_pr.as_deref().or(before), ""));
        }
        runs
    }
}

/// Whether `field` shows the number of the slide that it is on.
fn is_slide_number(field: &CTTextField) -> bool {
    field.r#type.as_deref() == Some("slidenum")
}

/// Whether a field in `p` does, so that the text is another one on each slide.
pub(crate) fn shows_slide_number(p: &TextParagraph) -> bool {
    p.text_run.iter().any(|run| matches!(run, EGTextRun::Fld(field) if is_slide_number(field)))
}

/// How many lines `rPr@u` puts under a text, and `@strike` through it. Declared: of the
/// kinds of underline (§20.1.10.82) the double one is two lines, and each of the others is
/// a plain one.
fn lines_of<'a>(styles: &Styles<'a>, props: RunProps<'a>) -> (u8, u8) {
    use ooxml_dml::types::{STTextStrikeType as Strike, STTextUnderlineType as Under};
    let under = match styles.r(props, |r| r.u) {
        None | Some(Under::None) => 0,
        Some(Under::Dbl) => 2,
        Some(_) => 1,
    };
    let through = match styles.r(props, |r| r.strike) {
        None | Some(Strike::NoStrike) => 0,
        Some(Strike::SngStrike) => 1,
        Some(Strike::DblStrike) => 2,
    };
    (under, through)
}

/// The faces that the letters of a text ask for, by the names that the file has: those that
/// [`read_paragraphs`] sets it in. The ones for East Asian and complex scripts are among them
/// only where it has such letters, and in the place of a symbol font the faces that have its
/// signs.
pub(crate) fn faces_of(paragraphs: &[TextParagraph], rules: &BodyRules, chain: &TextStyleChain, theme: &BodyTheme, mut add: impl FnMut(String)) {
    let mut add_all = |Faces { names: [latin, ea, cs], signs }: Faces, text: &str| {
        text.chars().filter_map(|c| signs.map(c)?.1.family()).for_each(|face| add(face.to_string()));
        if signs.all.is_none() {
            add(latin);
        }
        if fonts::text_has_east_asia(text) {
            add(ea);
        }
        if text.chars().any(|c| slot_of(c) == FontSlot::ComplexScript) {
            add(cs);
            text.chars().filter_map(fonts::script_face).for_each(|face| add(face.to_string()));
        }
    };
    for p in paragraphs {
        let styles = Styles::of(p, chain);
        for (props, text) in rules.runs(p) {
            add_all(styles.faces(props, text, theme), text);
        }
        if let (Some(faces), Some(EGTextBullet::BuChar(bullet))) = (styles.bullet_faces(theme), styles.p(|p| p.text_bullet.as_deref())) {
            add_all(faces, bullet_text(&bullet.char));
        }
    }
}

/// The 0-based outline level of a paragraph (`pPr@lvl`, §21.1.2.2.7; absent → 0).
fn outline_level(p: &TextParagraph) -> usize {
    p.p_pr.as_ref().and_then(|pr| pr.lvl).unwrap_or(0).clamp(0, 8) as usize
}

/// Leaves out what comes after the first `left` letters of `paragraphs`, and takes from
/// `left` those that they have. Each paragraph and each break counts as one.
pub(crate) fn keep_letters(paragraphs: &mut Vec<TextParagraph>, left: &mut usize) {
    paragraphs.retain_mut(|p| {
        let is_kept = *left > 0;
        *left = left.saturating_sub(1);
        p.text_run.retain_mut(|run| {
            let is_kept = *left > 0;
            let text = match run {
                EGTextRun::R(run) => Some(&mut run.t),
                EGTextRun::Fld(field) => field.t.as_mut(),
                EGTextRun::Br(_) => {
                    *left = left.saturating_sub(1);
                    None
                }
            };
            if let Some(text) = text {
                text.truncate(first_chars(text, *left).len());
                *left -= text.chars().count();
            }
            is_kept
        });
        is_kept
    });
}

/// Puts where the links of the runs of `paragraphs` lead (`a:hlinkClick`, §21.1.2.3.5) in the
/// place of the ids of their relationships, which mean nothing without the part that they
/// are in. `link` says where. One for which it does not still looks like a link.
pub(crate) fn settle_links(paragraphs: &mut [TextParagraph], link: &dyn Fn(&CTHyperlink) -> Option<Rc<str>>) {
    for run in paragraphs.iter_mut().flat_map(|p| &mut p.text_run) {
        let props = match run {
            EGTextRun::R(run) => &mut run.r_pr,
            EGTextRun::Br(line_break) => &mut line_break.r_pr,
            EGTextRun::Fld(field) => &mut field.r_pr,
        };
        if let Some(click) = props.as_mut().and_then(|props| props.hlink_click.as_mut()) {
            click.id = link(click).map(|to| to.to_string());
        }
    }
}

/// The extension of a link that keeps the colour of its text (`ahyp:hlinkClr`, MS-ODRAWXML).
/// Declared: it is taken to say `tx`, which programs write it for, as the parser has no more of
/// it than its name.
const KEEPS_COLOR: &str = "{A12FA001-AC4F-418D-AE19-62706E023703}";

/// Whether a link takes the colour that the theme has for links.
fn takes_link_color(click: &CTHyperlink) -> bool {
    !click.ext_lst.iter().flat_map(|list| &list.extents).any(|own| own.uri.eq_ignore_ascii_case(KEEPS_COLOR))
}

/// The most tab stops that a paragraph has. Declared: those after them are left out.
/// PowerPoint has room for as many.
const MAX_TABS: usize = 32;

/// How far apart the tab stops are where nothing says it, px: an inch, as PowerPoint writes it
/// in each file. The standard names none.
const TAB_EVERY: f64 = 96.0;

/// A number of points (`ST_TextPoint`, §20.1.10.74), px: hundredths of one, or a length with its
/// unit.
fn points_px(own: &str) -> Option<f64> {
    match own.trim().parse::<f64>() {
        Ok(hundredths) => Some(pt_to_px(hundredths / 100.0)).filter(|px| px.is_finite()),
        Err(_) => length_px(own),
    }
}

/// A coordinate (`ST_Coordinate32`, §20.1.10.17), px: EMU, or a length with its unit.
fn coordinate_px(own: &str) -> Option<f64> {
    own.trim().parse().map(emu_to_px).ok().or_else(|| length_px(own))
}

/// Reads the paragraphs of a text, by the `rules` of its host and the list styles in `chain`.
/// There are none in one without a letter.
pub(crate) fn read_paragraphs(paragraphs: &[TextParagraph], rules: &BodyRules, chain: &TextStyleChain, theme: &BodyTheme, fonts: &FontCache) -> Vec<BodyParagraph> {
    let (read, is_blank) = read_blank_too(paragraphs, rules, chain, theme, fonts);
    if is_blank { Vec::new() } else { read }
}

/// The same with those of a text without a letter, which has a height as well, and whether it is
/// one.
pub(crate) fn read_blank_too(paragraphs: &[TextParagraph], rules: &BodyRules, chain: &TextStyleChain, theme: &BodyTheme, fonts: &FontCache) -> (Vec<BodyParagraph>, bool) {
    let mut numbers = Numbers::default();
    let mut is_blank = true;
    let read = |p: &TextParagraph| {
        let styles = Styles::of(p, chain);
        let own = rules.runs(p);
        let runs: Vec<BodyRun> = own.iter().map(|&(props, text)| read_run(&styles, props, text, rules, theme, fonts)).collect();
        // A blank paragraph has no bullet, and a number does not count it.
        let has_letters = runs.iter().any(|run| !run.text.is_empty() && run.text != BREAK_TEXT);
        is_blank &= !has_letters;
        let bullet = has_letters.then(|| read_bullet(&styles, outline_level(p), own[0].0, &mut numbers, rules, theme, fonts)).flatten();
        // `marL` is where the text stands, and `marL` and `indent` together where its first
        // line begins (§21.1.2.2.7).
        let margin = i64::from(styles.p(|p| p.mar_l).unwrap_or(0));
        let indent = i64::from(styles.p(|p| p.indent).unwrap_or(0));
        let line = styles.p(|p| Height::read(p.ln_spc.as_deref()?)).unwrap_or(Height::Share(1.0));
        let stops = styles.p(|p| p.tab_lst.as_deref()).into_iter().flat_map(|list| &list.tab);
        let stop = |tab: &CTTextTabStop| Some(TabStop { at: coordinate_px(tab.pos.as_deref()?)?, align: tab.algn.unwrap_or(STTextTabAlignType::L) });
        BodyParagraph {
            align: paragraph_align(styles.p(|p| p.algn)),
            bullet: bullet.map(Box::new),
            indent_first_px: emu_to_px(margin + indent).max(0.0),
            indent_rest_px: emu_to_px(margin).max(0.0),
            line: match line {
                Height::Share(share) => Height::Share((share - rules.tighter).max(0.0)),
                exact => exact,
            },
            before: styles.p(|p| Height::read(p.spc_bef.as_deref()?)).unwrap_or(Height::Px(0.0)),
            after: styles.p(|p| Height::read(p.spc_aft.as_deref()?)).unwrap_or(Height::Px(0.0)),
            is_rtl: styles.p(|p| p.rtl).unwrap_or(false),
            tabs: stops.take(MAX_TABS).filter_map(stop).collect(),
            font_align: styles.p(|p| p.font_algn).unwrap_or(STTextFontAlignType::Auto),
            tab_every: styles.p(|p| coordinate_px(p.def_tab_sz.as_deref()?)).filter(|every| *every >= 1.0).unwrap_or(TAB_EVERY),
            runs,
        }
    };
    let read = paragraphs.iter().map(read).collect();
    (read, is_blank)
}

/// The size of letters that have `own` points in the file. As measured in PowerPoint, a shrunk
/// one has whole points.
fn scaled(own: f64, rules: &BodyRules) -> f64 {
    rules.scale.map_or(own, |scale| (own * scale).round().max(1.0))
}

/// `text` of a run with the properties `props` as it looks.
fn read_run<'a>(styles: &Styles<'a>, props: RunProps<'a>, text: &str, rules: &BodyRules, theme: &BodyTheme, fonts: &FontCache) -> BodyRun {
    let Faces { names, signs } = styles.faces(props, text, theme);
    let [family, family_east_asia, family_complex] = names.map(|name| fonts::resolve_font_with_fallbacks(&name, fonts));
    let click = props.and_then(|props| props.hlink_click.as_deref());
    let link_look = click.filter(|_| rules.shows_links);
    let named = |name| resolve_scheme_color(&name, theme);
    let color = (link_look.filter(|click| takes_link_color(click)).and_then(|_| named(STSchemeColorVal::Hlink)))
        .or_else(|| solid_fill_hex(props?.fill_properties.as_deref(), theme))
        .or_else(|| styles.r(None, |r| solid_fill_hex(r.fill_properties.as_deref(), theme)))
        .or_else(|| named(STSchemeColorVal::Tx1));
    let (lines_under, lines_through) = lines_of(styles, props);
    let line_pt = scaled(styles.r(props, |r| r.sz).map_or(rules.default_pt, |sz| f64::from(sz) / 100.0), rules);
    let raised = styles.r(props, |r| parse_dml_pct(r.baseline.as_deref()?)).unwrap_or(0.0).clamp(-10.0, 10.0);
    BodyRun {
        text: text.to_string(),
        font_pt: if raised == 0.0 { line_pt } else { line_pt * RAISED },
        line_pt,
        bold: styles.r(props, |r| r.b).unwrap_or(false),
        italic: styles.r(props, |r| r.i).unwrap_or(false),
        family,
        family_east_asia,
        stand_ins: stand_ins(text, &family_complex, fonts),
        family_complex,
        signs,
        capitals: match styles.r(props, |r| r.cap) {
            Some(STTextCapsType::All) => Capitals::All,
            Some(STTextCapsType::Small) => Capitals::Small,
            Some(STTextCapsType::None) | None => Capitals::None,
        },
        spacing: styles.r(props, |r| points_px(r.spc.as_deref()?)).unwrap_or(0.0).clamp(-5_333.0, 5_333.0),
        rise: raised * pt_to_px(line_pt),
        color: color.unwrap_or_else(|| "#000000".to_string()),
        lines_under: if link_look.is_some() { lines_under.max(1) } else { lines_under },
        lines_through,
        mark: styles.r(props, |r| color_choice_css(r.highlight.as_deref()?.color_choice.as_deref(), theme)),
        link: click.and_then(|click| Some(click.id.as_deref()?.into())),
    }
}

/// The faces that set the Hebrew and the Arabic letters of `text` in the place of `family`, as in
/// Word documents: where that has none of them and the other is there.
fn stand_ins(text: &str, family: &str, fonts: &FontCache) -> Vec<&'static str> {
    let mut first: Vec<(&str, char)> = Vec::new();
    for (own, c) in text.chars().filter(|c| c.is_alphabetic()).filter_map(|c| Some((fonts::script_face(c)?, c))) {
        if !first.iter().any(|(face, _)| *face == own) {
            first.push((own, c));
        }
    }
    let has = |c| fonts.resolve(family, 400, false).is_some_and(|face| fonts::FaceCache::new().has_glyph(face, c));
    first.into_iter().filter(|&(own, c)| fonts.has_family(own) && !has(c)).map(|(own, _)| own).collect()
}

/// The alignment that `pPr@algn` says, left if it says none.
fn paragraph_align(own: Option<STTextAlignType>) -> ParaAlign {
    match own {
        Some(STTextAlignType::Ctr) => ParaAlign::Center,
        Some(STTextAlignType::R) => ParaAlign::Right,
        Some(STTextAlignType::Just | STTextAlignType::JustLow) => ParaAlign::Justify,
        Some(STTextAlignType::Dist) => ParaAlign::Distribute,
        Some(STTextAlignType::ThaiDist) => ParaAlign::DistributeLetters,
        Some(STTextAlignType::L) | None => ParaAlign::Left,
    }
}

impl<'a> Styles<'a> {
    /// The faces that a bullet has of its own (`a:buFont`, §21.1.2.4.6), `None` if it has those
    /// of the text.
    fn bullet_faces(&self, theme: &BodyTheme) -> Option<Faces> {
        let EGTextBulletTypeface::BuFont(font) = self.p(|p| p.text_bullet_typeface.as_deref())? else { return None };
        let name = theme.fonts.resolve_ref(&font.typeface)?;
        let signs = SymbolFont::from_family(&name);
        Some(Faces { names: [name.clone(), name.clone(), name], signs: Signs { all: signs, private: signs } })
    }
}

/// Counts the numbers of the lists of a text: for each level how its list counts (its kind and
/// `@startAt`) and the last number of it.
#[derive(Default)]
struct Numbers(Vec<Option<((String, i32), i32)>>);

impl Numbers {
    /// The number of the next paragraph, which has `level`, or `None` for one in no numbered
    /// list.
    ///
    /// Guessed: a list goes on as long as the paragraphs of its level count in the same way.
    /// Another one of its level ends it, and so does any above it, but none of those under it.
    fn next(&mut self, level: usize, list: Option<(String, i32)>) -> Option<i32> {
        self.0.resize(level + 1, None);
        let own = &mut self.0[level];
        *own = list.map(|list| match own.take() {
            Some((before, last)) if before == list => (before, last.saturating_add(1)),
            _ => (list.clone(), list.1),
        });
        own.as_ref().map(|own| own.1)
    }
}

/// What is drawn of `a:buChar@char`, the character of a bullet (§21.1.2.4.3). It is any text,
/// and that of a list style stands before each of its paragraphs, where the letters that a
/// body may have do not count it. Declared: at most 16, room for a sign of several characters.
fn bullet_text(char: &str) -> &str {
    crate::engine::raw_xml::first_chars(char, 16)
}

/// The bullet or the number of a paragraph of `level` (§21.1.2.4), `None` where nothing names
/// one. It looks like the run after it, whose properties `first` are, but for what it has of its
/// own: a face, a colour (`a:buClr`, §21.1.2.4.4) and a size (`a:buSzPct` and `a:buSzPts`,
/// §21.1.2.4.9 and .10). Guessed: it does not take the colour of a link. Declared: a picture
/// (`a:buBlip`, §21.1.2.4.2) is a round bullet.
fn read_bullet<'a>(styles: &Styles<'a>, level: usize, first: RunProps<'a>, numbers: &mut Numbers, rules: &BodyRules, theme: &BodyTheme, fonts: &FontCache) -> Option<Bullet> {
    let own = styles.p(|p| p.text_bullet.as_deref());
    let list = match own {
        Some(EGTextBullet::BuAutoNum(list)) => Some((list.r#type.to_string(), list.start_at.unwrap_or(1))),
        _ => None,
    };
    let number = numbers.next(level, list.clone());
    let (text, number) = match own? {
        EGTextBullet::BuNone(_) => return None,
        EGTextBullet::BuChar(bullet) => (bullet_text(&bullet.char).to_string(), None),
        EGTextBullet::BuAutoNum(_) => {
            let number = number?;
            let (text, counts) = format_autonum(&list?.0, number);
            (text, Some((number, counts)))
        }
        EGTextBullet::BuBlip(_) => ("\u{2022}".to_string(), None),
    };
    if text.is_empty() {
        return None;
    }
    let like = read_run(styles, first, &text, &BodyRules { shows_links: false, ..*rules }, theme, fonts);
    let mut run = BodyRun { font_pt: like.line_pt, capitals: Capitals::None, spacing: 0.0, rise: 0.0, lines_under: 0, lines_through: 0, link: None, ..like };
    if let Some(Faces { names, signs }) = styles.bullet_faces(theme) {
        [run.family, run.family_east_asia, run.family_complex] = names.map(|name| fonts::resolve_font_with_fallbacks(&name, fonts));
        run.signs = signs;
    }
    match styles.p(|p| p.text_bullet_size.as_deref()) {
        Some(EGTextBulletSize::BuSzPct(size)) => run.font_pt *= parse_dml_pct(&size.value).unwrap_or(1.0).clamp(0.25, 4.0),
        // Guessed: it shrinks as the text does.
        Some(EGTextBulletSize::BuSzPts(size)) => run.font_pt = scaled(f64::from(size.value.clamp(100, 400_000)) / 100.0, rules),
        Some(EGTextBulletSize::BuSzTx(_)) | None => {}
    }
    if let Some(EGTextBulletColor::BuClr(color)) = styles.p(|p| p.text_bullet_color.as_deref()) {
        run.color = color_choice_css(color.color_choice.as_deref(), theme).unwrap_or(run.color);
    }
    Some(Bullet { run, level, number })
}

/// The number `n` of a list of the kind `scheme` (§20.1.10.61), and how that kind counts, by the
/// names of `ST_NumberFormat`. Declared: the East Asian, Arabic, Hebrew, Hindi and Thai kinds and
/// those in circles are `arabicPeriod`.
fn format_autonum(scheme: &str, n: i32) -> (String, &'static str) {
    const KINDS: [(&str, &str, CounterStyle); 5] = [
        ("arabic", "decimal", CounterStyle::Decimal),
        // Letters repeat past 26: 27 is aa, 28 bb.
        ("alphaLc", "lowerLetter", CounterStyle::LowerLetter),
        ("alphaUc", "upperLetter", CounterStyle::UpperLetter),
        ("romanLc", "lowerRoman", CounterStyle::LowerRoman),
        ("romanUc", "upperRoman", CounterStyle::UpperRoman),
    ];
    let known = KINDS.iter().find_map(|kind| Some((kind, scheme.strip_prefix(kind.0)?)));
    let known = known.filter(|(_, ends)| matches!(*ends, "Period" | "ParenR" | "ParenBoth" | "Plain"));
    let ((_, counts, style), ends) = known.unwrap_or((&KINDS[0], "Period"));
    let number = counter::format(n.max(1).into(), *style);
    let text = match ends {
        "ParenBoth" => format!("({number})"),
        "ParenR" => format!("{number})"),
        "Plain" => number,
        _ => format!("{number}."),
    };
    (text, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_the_fonts_of_a_theme_are_read_with_their_references() {
        let xml = r#"<a:majorFont><a:latin typeface="R&amp;D"/><a:ea typeface="&#x5B8B;&#20307;"/><a:cs typeface=""/></a:majorFont>"#;
        let fonts = ThemeFontScheme::read(xml);
        assert_eq!(fonts.major_latin.as_deref(), Some("R&D"));
        assert_eq!(fonts.major_ea.as_deref(), Some("宋体"));
        assert_eq!((fonts.major_cs.as_deref(), fonts.minor_latin), (Some(""), None));
    }

    #[test]
    fn a_number_of_a_list_reads_as_its_kind_says() {
        let kinds = [
            ("arabicPeriod", 1, "1."),
            ("arabicParenR", 2, "2)"),
            ("arabicParenBoth", 3, "(3)"),
            ("arabicPlain", 4, "4"),
            ("alphaLcPeriod", 27, "aa."),
            ("alphaUcParenR", 2, "B)"),
            ("romanLcPeriod", 9, "ix."),
            ("romanUcParenBoth", 14, "(XIV)"),
            // Kinds that are not known are `arabicPeriod` as a whole.
            ("circleNumDbPlain", 3, "3."),
            ("arabicDbPeriod", 2, "2."),
            ("thaiAlphaParenR", 1, "1."),
        ];
        for (scheme, n, shown) in kinds {
            assert_eq!(format_autonum(scheme, n).0, shown, "{scheme}");
        }
        assert_eq!(format_autonum("alphaLcPeriod", 1).1, "lowerLetter");
    }
}
