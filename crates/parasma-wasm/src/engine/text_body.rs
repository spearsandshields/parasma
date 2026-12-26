//! The text of a drawing (`a:CT_TextBody`, §21.1.2.1): what its paragraphs say, how
//! they break into lines and how they are painted. Slides with their tables have it, and
//! the shapes on sheets.
//!
//! The host brings what is its own: the styles that the text inherits, its box, and
//! [`BodyRules`] for the rest.
//!
//! Deviations, declared: tabs, the space between lines and paragraphs (`a:lnSpc`,
//! `a:spcBef`, `a:spcAft`) and between letters (`@spc`), capitals (`@cap`), raised and
//! lowered text (`@baseline`), marked text (`a:highlight`), columns (`@numCol`), warped
//! text (`a:prstTxWarp`), math (`a14:m`) and text from right to left are not read. A word
//! that is wider than its box is not broken.

// Slides alone paint a stack at once and select in it yet.
#![cfg_attr(not(feature = "pml"), allow(dead_code))]

use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::JsValue;

use ooxml_dml::ext::TextParagraphExt;
use ooxml_dml::types::{CTHyperlink, CTTextBodyProperties, EGTextRun, TextCharacterProperties, TextParagraph};

use super::counter;
use super::fonts::{self, css_font, font_metrics, FaceCache, FontCache, DEFAULT_FONT_FAMILY};
use super::geom::Insets;
use super::paint::Painter;
use super::raw_xml::scan_attr_str;
use super::transform::Xywh;
use super::units::{emu_to_px, pt_to_px};

// ─── The theme ─────────────────────────────────────────────────────────────────

/// What a text takes from its theme, and slides for all they draw: the 12-slot `clrScheme`
/// (§20.1.6.2 — `dk1 lt1 dk2 lt2 accent1-6 hlink folHlink`, each already a
/// `#rrggbb`/`RRGGBB` hex with `dk1/lt1` sysClr resolved via `lastClr`) plus the
/// colour mapping, on slides the master's `<p:clrMap>` (§19.3.1.6), of the placeholder names
/// `bg1/tx1/bg2/tx2` to scheme slots (possibly SWAPPED). A `<a:schemeClr>`
/// resolves against this: `bg1/tx1/bg2/tx2` go through `clrmap` first, every
/// other slot (and `dk1/lt1/dk2/lt2`) reads `scheme` directly. Built once per
/// file: a presentation has the theme of its first master, and a slide's own
/// override is not read. An empty theme (parse miss) yields `None` for every
/// `schemeClr` (scheme colours then drop out).
#[derive(Debug, Clone, Default)]
pub(crate) struct BodyTheme {
    /// slot name (`dk1`/`lt1`/`accent1`/…) → `RRGGBB` (no `#`).
    pub scheme: HashMap<String, String>,
    /// placeholder name (`bg1`/`tx1`/`bg2`/`tx2`/…) → scheme slot name.
    pub clrmap: HashMap<String, String>,
    /// The theme `<a:fontScheme>` typefaces (§20.1.4.1.18). Runs whose
    /// `rPr` names a `+mj-…`/`+mn-…` theme ref (or no font at all) resolve
    /// through here.
    pub fonts: ThemeFontScheme,
}

impl BodyTheme {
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
/// to the latin slot, see [`run_doc_east_asia`]).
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
    /// delegates EA to latin is not a missing one (see [`run_doc_east_asia`]).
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
/// is translucent), a `schemeClr` through the theme (clrMap for
/// `bg/tx`, the scheme slot otherwise); see
/// [`crate::engine::shape::color_css`]. `phClr` has no colour of its own
/// here (style-matrix fills are out of scope).
pub(crate) fn color_choice_css(
    choice: Option<&ooxml_dml::types::EGColorChoice>,
    theme: &BodyTheme,
) -> Option<String> {
    crate::engine::shape::color_css(choice, &|v| resolve_scheme_color(v, theme))
}

/// Resolve a `<a:schemeClr@val>` to a base `#rrggbb` against the theme.
/// `bg1/tx1/bg2/tx2` (and `phClr`) route through the master `<p:clrMap>` to a
/// scheme slot; every other value reads the scheme slot directly. `dk1/lt1`
/// resolve through the theme's sysClr `lastClr` (already baked into `scheme`).
pub(crate) fn resolve_scheme_color(
    val: &ooxml_dml::types::STSchemeColorVal,
    theme: &BodyTheme,
) -> Option<String> {
    use ooxml_dml::types::STSchemeColorVal as V;
    // Map the val to a placeholder name (clrMap-routed) or a direct slot name.
    let via_clrmap = |ph: &str, theme: &BodyTheme| -> Option<String> {
        let slot = theme.clrmap.get(ph).cloned().unwrap_or_else(|| ph.to_string());
        theme.slot_hex(&slot)
    };
    match val {
        V::Bg1 => via_clrmap("bg1", theme),
        V::Tx1 => via_clrmap("tx1", theme),
        V::Bg2 => via_clrmap("bg2", theme),
        V::Tx2 => via_clrmap("tx2", theme),
        V::Dk1 => theme.slot_hex("dk1"),
        V::Lt1 => theme.slot_hex("lt1"),
        V::Dk2 => theme.slot_hex("dk2"),
        V::Lt2 => theme.slot_hex("lt2"),
        V::Accent1 => theme.slot_hex("accent1"),
        V::Accent2 => theme.slot_hex("accent2"),
        V::Accent3 => theme.slot_hex("accent3"),
        V::Accent4 => theme.slot_hex("accent4"),
        V::Accent5 => theme.slot_hex("accent5"),
        V::Accent6 => theme.slot_hex("accent6"),
        V::Hlink => theme.slot_hex("hlink"),
        V::FolHlink => theme.slot_hex("folHlink"),
        // phClr (placeholder/style-matrix colour) is out of scope.
        V::PhClr => None,
    }
}

// ─── List styles ───────────────────────────────────────────────────────────────

/// A resolved bullet directive from a `pPr`/`lvlXpPr` (§21.1.2.4.x): an explicit
/// suppression (`buNone`, §21.1.2.4.8), a character bullet (`buChar`,
/// §21.1.2.4.3), or an auto-numbered bullet (`buAutoNum`, §21.1.2.4.1) with its
/// scheme + `@startAt`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BulletSpec {
    /// `buNone` — the author suppressed the bullet at this level.
    None,
    /// `buChar@char`, XML-entity decoded.
    Char(String),
    /// `buAutoNum@type` (the scheme token, e.g. `arabicPeriod`) + `@startAt`
    /// (spec default 1).
    AutoNum { scheme: String, start_at: i32 },
}

/// One level's inheritable text properties, extracted from a
/// `TextParagraphProperties` (a `lvlXpPr`/`defPPr` in a `lstStyle`/`txStyles`
/// part, or a paragraph's own `pPr`). Every field is `Option` — a `None` falls
/// through to the next chain layer.
#[derive(Debug, Clone, Default)]
pub(crate) struct LevelStyle {
    /// `defRPr@sz` in points (§21.1.2.3.9 — hundredths of a point in XML).
    pub sz_pt: Option<f64>,
    /// `defRPr@b`.
    pub bold: Option<bool>,
    /// `defRPr/latin@typeface` (may be a `+mj-lt`/`+mn-lt` theme ref).
    pub latin: Option<String>,
    /// `@marL` — the level's left margin (text edge) in EMU (§21.1.2.2.7).
    pub mar_l_emu: Option<i64>,
    /// `@indent` — the first-line (bullet) offset relative to `marL`, EMU
    /// (negative = hanging bullet).
    pub indent_emu: Option<i64>,
    /// The level's bullet directive.
    pub bullet: Option<BulletSpec>,
    /// The colour of `defRPr`, resolved.
    pub color: Option<String>,
}

impl LevelStyle {
    /// Overlay `other` UNDER `self`: any field `self` leaves `None` takes
    /// `other`'s value (first-Some-wins chain merge).
    fn or(mut self, other: &LevelStyle) -> LevelStyle {
        self.sz_pt = self.sz_pt.or(other.sz_pt);
        self.bold = self.bold.or(other.bold);
        if self.latin.is_none() {
            self.latin = other.latin.clone();
        }
        self.mar_l_emu = self.mar_l_emu.or(other.mar_l_emu);
        self.indent_emu = self.indent_emu.or(other.indent_emu);
        if self.bullet.is_none() {
            self.bullet = other.bullet.clone();
        }
        if self.color.is_none() {
            self.color = other.color.clone();
        }
        self
    }

    /// Its Latin face, a theme reference resolved.
    fn face(&self, theme: &BodyTheme) -> Option<String> {
        self.latin.as_deref().and_then(|name| theme.fonts.resolve_ref(name))
    }

    fn is_empty(&self) -> bool {
        self.sz_pt.is_none()
            && self.bold.is_none()
            && self.latin.is_none()
            && self.mar_l_emu.is_none()
            && self.indent_emu.is_none()
            && self.bullet.is_none()
            && self.color.is_none()
    }
}

/// A 9-level list style (`lvl1pPr`..`lvl9pPr` + `defPPr`, §21.1.2.4.12) — one
/// layer of the text-property inheritance chain (a shape's own `lstStyle`, a layout
/// placeholder's, or one of the master `txStyles` §19.3.1.52).
#[derive(Debug, Clone, Default)]
pub(crate) struct ListStyle {
    /// `defPPr` — the base every level falls through to within this layer.
    pub def: LevelStyle,
    /// `lvl1pPr`..`lvl9pPr`, indexed by 0-based level.
    pub levels: [Option<LevelStyle>; 9],
}

impl ListStyle {
    /// This layer's contribution for 0-based level `lvl`: the level entry
    /// overlaid on the layer's `defPPr`.
    fn level(&self, lvl: usize) -> LevelStyle {
        match self.levels.get(lvl).and_then(|l| l.as_ref()) {
            Some(l) => l.clone().or(&self.def),
            None => self.def.clone(),
        }
    }
}

/// Extract a [`LevelStyle`] from one `TextParagraphProperties`, its colour in `colors`.
fn level_style_from(p: &ooxml_dml::types::TextParagraphProperties, colors: Option<&BodyTheme>) -> LevelStyle {
    use ooxml_dml::types::EGTextBullet;
    let def = p.def_r_pr.as_deref();
    let bullet = p.text_bullet.as_deref().map(|b| match b {
        EGTextBullet::BuNone(_) => BulletSpec::None,
        EGTextBullet::BuChar(bc) => {
            BulletSpec::Char(crate::engine::raw_xml::decode_char_refs(&bc.char))
        }
        EGTextBullet::BuAutoNum(an) => BulletSpec::AutoNum {
            scheme: an.r#type.to_string(),
            start_at: an.start_at.unwrap_or(1),
        },
        // Image bullets stay the flat round glyph (a documented floor).
        EGTextBullet::BuBlip(_) => BulletSpec::Char(DEFAULT_BODY_BULLET.to_string()),
    });
    LevelStyle {
        sz_pt: def.and_then(|d| d.sz).map(|sz| f64::from(sz) / 100.0),
        bold: def.and_then(|d| d.b),
        latin: def.and_then(|d| d.latin.as_ref()).map(|f| f.typeface.clone()),
        mar_l_emu: p.mar_l.map(i64::from),
        indent_emu: p.indent.map(i64::from),
        bullet,
        color: colors.zip(def).and_then(|(theme, def)| solid_fill_hex(def.fill_properties.as_deref(), theme)),
    }
}

/// Build a [`ListStyle`] from a parsed `CTTextListStyle`. Its colours are read if there
/// is a theme for them, `colors`. Declared: slides give none, and so lose the colours of
/// their list styles.
pub(crate) fn list_style_from(ls: &ooxml_dml::types::CTTextListStyle, colors: Option<&BodyTheme>) -> ListStyle {
    let read = |p: &ooxml_dml::types::TextParagraphProperties| level_style_from(p, colors);
    let lvl = |p: &Option<Box<ooxml_dml::types::TextParagraphProperties>>| {
        p.as_deref().map(read).filter(|l| !l.is_empty())
    };
    ListStyle {
        def: ls.def_p_pr.as_deref().map(read).unwrap_or_default(),
        levels: [
            lvl(&ls.lvl1p_pr),
            lvl(&ls.lvl2p_pr),
            lvl(&ls.lvl3p_pr),
            lvl(&ls.lvl4p_pr),
            lvl(&ls.lvl5p_pr),
            lvl(&ls.lvl6p_pr),
            lvl(&ls.lvl7p_pr),
            lvl(&ls.lvl8p_pr),
            lvl(&ls.lvl9p_pr),
        ],
    }
}

/// The merged text-property chain for ONE shape, layered weakest-last:
/// the shape's own `txBody/lstStyle` → the matching LAYOUT placeholder's
/// `lstStyle` → the master `txStyles` role style. Theme font refs stay
/// UNresolved here (resolved at use through [`ThemeFontScheme::resolve_ref`]);
/// the type-based size default remains the caller's FINAL fallback.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextStyleChain {
    pub(crate) layers: Vec<ListStyle>,
}

impl TextStyleChain {
    /// The merged properties for 0-based level `lvl`: per-field first-Some
    /// across the layers (each layer already overlays its level on its defPPr).
    pub(crate) fn level(&self, lvl: usize) -> LevelStyle {
        let mut acc = LevelStyle::default();
        for layer in &self.layers {
            acc = acc.or(&layer.level(lvl));
        }
        acc
    }
}

// ─── The box ───────────────────────────────────────────────────────────────────

/// Vertical anchoring of a shape's text block within its box (`bodyPr@anchor`,
/// §21.1.2.1.1). Absent → top (the DrawingML default); `ctr` → centred; `b` →
/// bottom. `just`/`dist` collapse to top (no vertical justification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VAnchor {
    Top,
    Center,
    Bottom,
}

/// Text wrapping of a shape's text body (`bodyPr@wrap`, §21.1.2.1.1). `square`
/// (the default when absent) wraps text to the text box (the shape box inset by
/// the bodyPr insets); `none` lays each paragraph on a single line that may
/// overflow the box (no wrapping). Table cells always wrap (their
/// text box is the cell inset by the tcPr margins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapMode {
    Square,
    None,
}

/// A shape's vertical text anchor (`txBody/bodyPr@anchor`, §21.1.2.1.1):
/// absent/`t`/`just`/`dist` → top, `ctr` → centre, `b` → bottom.
pub(crate) fn text_anchor(body: Option<&CTTextBodyProperties>) -> VAnchor {
    use ooxml_dml::types::STTextAnchoringType;
    match body.and_then(|body| body.anchor) {
        Some(STTextAnchoringType::Ctr) => VAnchor::Center,
        Some(STTextAnchoringType::B) => VAnchor::Bottom,
        _ => VAnchor::Top,
    }
}

/// A shape's text wrapping (`txBody/bodyPr@wrap`, §21.1.2.1.1). Absent → `square`
/// (the DrawingML default — text wraps to the text box); `none` → no wrap.
pub(crate) fn text_wrap(body: Option<&CTTextBodyProperties>) -> WrapMode {
    use ooxml_dml::types::STTextWrappingType;
    match body.and_then(|body| body.wrap) {
        Some(STTextWrappingType::None) => WrapMode::None,
        _ => WrapMode::Square,
    }
}

/// The insets of a shape's text (`txBody/bodyPr@lIns/tIns/rIns/bIns`, §21.1.2.1.1); one
/// that is absent or no number is its default.
pub(crate) fn text_insets(body: Option<&CTTextBodyProperties>) -> Insets {
    let default = Insets::text_default();
    let Some(body) = body else { return default };
    let px = |own: &Option<String>, default| own.as_deref().and_then(|own| own.trim().parse().ok()).map_or(default, emu_to_px);
    Insets {
        left: px(&body.l_ins, default.left),
        top: px(&body.t_ins, default.top),
        right: px(&body.r_ins, default.right),
        bottom: px(&body.b_ins, default.bottom),
    }
}

// ─── Paragraphs and runs ───────────────────────────────────────────────────────

/// Horizontal alignment of a paragraph (`pPr@algn`, §21.1.2.2.1).
/// Resolves left/centre/right/justify; `justLow`/`dist`/`thaiDist` collapse to
/// the nearest of these (justify→justify, the script-specific ones→left).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParaAlign {
    Left,
    Center,
    Right,
    Justify,
}

/// One paragraph — a sequence of styled runs, wrapped to the
/// text box per the shape's `bodyPr@wrap` ([`WrapMode`]; auto-fit is not
/// applied). It carries horizontal alignment
/// (`pPr@algn`), an optional bullet, and the first-line / continuation
/// indents.
#[derive(Debug, Clone)]
pub(crate) struct BodyParagraph {
    pub runs: Vec<BodyRun>,
    /// Horizontal alignment within the shape box (§21.1.2.2.1). Defaults to
    /// `Left` when `pPr@algn` is absent.
    pub align: ParaAlign,
    /// Bullet text to draw at the first line's start: a `buChar` glyph
    /// (§21.1.2.4.3) or a FORMATTED `buAutoNum` ordinal (§21.1.2.4.1, e.g.
    /// "1." / "a)"), resolved through the pPr → lstStyle → txStyles chain
    /// (inheritance chain). `None` = no bullet.
    pub bullet: Option<String>,
    /// First-line left offset in px from the text-box edge — `marL + indent`
    /// (§21.1.2.2.7 pPr@marL/@indent, the hanging-bullet line), floored at 0.
    /// 0.0 when the chain provides no indent.
    pub indent_first_px: f64,
    /// Wrapped-continuation-line left offset in px — `marL` (the text edge).
    pub indent_rest_px: f64,
}

/// One styled text run.
#[derive(Debug, Clone)]
pub(crate) struct BodyRun {
    pub text: String,
    pub font_pt: f64,
    pub bold: bool,
    pub italic: bool,
    /// Resolved (substitute-aware) font family for canvas + shaping (the
    /// latin/ascii slot, §21.1.2.3.24 / §17.3.2.26).
    pub family: String,
    /// Resolved East Asian font-slot family (`rPr/ea` → theme `+m?-ea` →
    /// theme-delegated latin → engine CJK default, §17.3.2.26). CJK
    /// segments measure AND paint with this face so measured == painted.
    pub family_east_asia: String,
    /// Resolved Complex Script font-slot family (`rPr/cs` chain, §17.3.2.26).
    pub family_complex: String,
    pub color: String,
    /// How many lines are under it and through it (`rPr@u`, `@strike`), up to two each.
    pub lines_under: u8,
    pub lines_through: u8,
    /// Where a click on it goes, as [`settle_links`] has put it.
    pub link: Option<Rc<str>>,
}

/// The text of a line break (`a:br`, §21.1.2.2.1). It is a letter that XML cannot have.
const BREAK: &str = "\u{b}";

/// The properties of a run (`a:rPr`, §21.1.2.3.9), `None` if it has none.
type RunProps<'a> = Option<&'a TextCharacterProperties>;

/// What the host of a text decides about how it is read.
#[derive(Default)]
pub(crate) struct BodyRules<'a> {
    /// The size of a run that neither it nor a list style names, points.
    pub default_pt: f64,
    /// Whether a paragraph has a bullet for which nothing names one.
    pub bullets: bool,
    /// What a cell gets from the style of its table.
    pub cell: Option<&'a CellTextDefaults>,
    /// Whether blank paragraphs have their height, and line breaks, fields (`a:fld`) and
    /// lines under and through the text are there. Declared: slides and their tables
    /// lose them.
    pub whole: bool,
}

impl BodyRules<'_> {
    /// The runs of `p` that have letters. In a `whole` text a line break is one, as
    /// [`BREAK`], a field is one with the text that it had when the file was saved, and
    /// the line that nothing stands on has an empty one, for its height.
    pub(crate) fn runs<'p>(&self, p: &'p TextParagraph) -> Vec<(RunProps<'p>, &'p str)> {
        let mut runs: Vec<_> = (p.text_run.iter())
            .filter_map(|run| match run {
                EGTextRun::R(run) => Some((run.r_pr.as_deref(), run.t.as_str())),
                EGTextRun::Br(br) if self.whole => Some((br.r_pr.as_deref(), BREAK)),
                EGTextRun::Fld(field) if self.whole => Some((field.r_pr.as_deref(), field.t.as_deref()?)),
                _ => None,
            })
            .filter(|(_, text)| !text.is_empty())
            .collect();
        if self.whole && runs.last().is_none_or(|&(_, text)| text == BREAK) {
            let before = runs.last().and_then(|&(props, _)| props);
            runs.push((p.end_para_r_pr.as_deref().or(before), ""));
        }
        runs
    }
}

/// How many lines `rPr@u` puts under a text, and `@strike` through it. Declared: of the
/// kinds of underline (§20.1.10.82) the double one is two lines, and each of the others is
/// a plain one.
fn lines_of(props: RunProps) -> (u8, u8) {
    use ooxml_dml::types::{STTextStrikeType as Strike, STTextUnderlineType as Under};
    let Some(props) = props else { return (0, 0) };
    let under = match props.u {
        None | Some(Under::None) => 0,
        Some(Under::Dbl) => 2,
        Some(_) => 1,
    };
    let through = match props.strike {
        None | Some(Strike::NoStrike) => 0,
        Some(Strike::SngStrike) => 1,
        Some(Strike::DblStrike) => 2,
    };
    (under, through)
}

/// The faces that the letters of a text ask for, by the names that the file has: those
/// that [`build_paragraphs_from_inner`] sets it in. The ones for East Asian and complex
/// scripts are among them only where it has such letters.
pub(crate) fn faces_of(paragraphs: &[TextParagraph], rules: &BodyRules, chain: &TextStyleChain, theme: &BodyTheme, mut add: impl FnMut(String)) {
    for p in paragraphs {
        let latin = chain.level(outline_level(p)).face(theme);
        for (props, text) in rules.runs(p) {
            add(run_doc_latin_styled(props, theme, latin.as_deref()));
            if fonts::text_has_east_asia(text) {
                add(run_doc_east_asia(props, theme));
            }
            if fonts::text_has_complex(text) {
                add(run_doc_complex(props, theme));
            }
        }
    }
}

/// The 0-based outline level of a paragraph (`pPr@lvl`, §21.1.2.2.7; absent → 0).
fn outline_level(p: &TextParagraph) -> usize {
    p.p_pr.as_ref().and_then(|pr| pr.lvl).unwrap_or(0).clamp(0, 8) as usize
}

/// Default run colour when a run sets no `solidFill` (near-black, matches the
/// SML cell-text tone). PowerPoint's true default comes from the theme/txStyles
/// chain; this constant is the honest final fallback.
const DEFAULT_RUN_COLOR: &str = "#1f2328";

/// Resolved table-style text defaults for a cell (§21.1.3 `tcTxStyle`): the
/// `#rrggbb` colour and bold flag a run inherits when its `rPr` sets neither.
#[derive(Debug, Clone, Default)]
pub(crate) struct CellTextDefaults {
    /// Resolved `tcTxStyle` colour (`schemeClr`/`srgbClr` → `#rrggbb`), or `None`
    /// when the part set no colour (then the bare `DEFAULT_RUN_COLOR` applies).
    pub color: Option<String>,
    /// `tcTxStyle@b="on"` → a run with no explicit `rPr@b` renders bold.
    pub bold: bool,
}

/// Puts where the links of the runs of `paragraphs` lead (`a:hlinkClick`, §21.1.2.3.5) in the
/// place of the ids of their relationships, which mean nothing without the part that they
/// are in. `link` says where, and a run for which it does not has no link.
pub(crate) fn settle_links(paragraphs: &mut [TextParagraph], link: &dyn Fn(&CTHyperlink) -> Option<Rc<str>>) {
    for run in paragraphs.iter_mut().flat_map(|p| &mut p.text_run) {
        let props = match run {
            EGTextRun::R(run) => &mut run.r_pr,
            EGTextRun::Br(line_break) => &mut line_break.r_pr,
            EGTextRun::Fld(field) => &mut field.r_pr,
        };
        let Some(props) = props.as_mut().filter(|props| props.hlink_click.is_some()) else { continue };
        props.hlink_click = props.hlink_click.take().and_then(|mut click| {
            click.id = Some(link(&click)?.to_string());
            Some(click)
        });
    }
}

/// The shared paragraph builder, by the `rules` of the host and the `chain` (empty
/// for table cells / chain-less callers — then every chain lookup is `None`).
pub(crate) fn build_paragraphs_from_inner(
    paragraphs: &[TextParagraph],
    rules: &BodyRules,
    chain: &TextStyleChain,
    theme: &BodyTheme,
    font_cache: &FontCache,
) -> Vec<BodyParagraph> {
    let mut paras = Vec::new();
    // buAutoNum counters, keyed by 0-based level — numbering restarts per text
    // body (this call), `@startAt` seeds the first occurrence (§21.1.2.4.1).
    let mut autonum: HashMap<usize, i32> = HashMap::new();
    for p in paragraphs {
        // The paragraph's outline level selects the chain level to merge.
        let lvl = outline_level(p);
        let ls = chain.level(lvl);
        // The chain's latin typeface for rPr-less runs.
        let chain_latin = ls.face(theme);
        let mut runs = Vec::new();
        for (props, text) in rules.runs(p) {
            // `rPr@sz` is hundredths of a point (§21.1.2.3.9). Explicit rPr →
            // the chain level size → the type-based FINAL fallback.
            let font_pt = props
                .and_then(|props| props.sz)
                .map(|sz| sz as f64 / 100.0)
                .or(ls.sz_pt)
                .unwrap_or(rules.default_pt);
            // Document-level family per font slot (theme refs resolved,
            // chain typeface for rPr-less runs, theme minor fallback),
            // then the substitute chain (font-map aliases + loaded-face
            // check) — mirrors WML's from_resolved.
            let family = fonts::resolve_font_with_fallbacks(
                &run_doc_latin_styled(props, theme, chain_latin.as_deref()),
                font_cache,
            );
            let family_east_asia =
                fonts::resolve_font_with_fallbacks(&run_doc_east_asia(props, theme), font_cache);
            let family_complex =
                fonts::resolve_font_with_fallbacks(&run_doc_complex(props, theme), font_cache);
            // Bold precedence: explicit `rPr@b` → table-style cell default →
            // the chain level `defRPr@b` → non-bold. Same for colour —
            // `run_color` is `None` when the run has no `solidFill`, so the
            // cell style's `tcTxStyle` colour fills in, else that of the chain,
            // else the bare default.
            let bold = run_explicit_bold(props)
                .or_else(|| rules.cell.map(|d| d.bold))
                .or(ls.bold)
                .unwrap_or(false);
            let color = run_color(props, theme)
                .or_else(|| rules.cell.and_then(|d| d.color.clone()))
                .or_else(|| ls.color.clone())
                .unwrap_or_else(|| DEFAULT_RUN_COLOR.to_string());
            let (lines_under, lines_through) = if rules.whole { lines_of(props) } else { (0, 0) };
            runs.push(BodyRun {
                text: text.to_string(),
                font_pt,
                bold,
                italic: props.and_then(|props| props.i).unwrap_or(false),
                family,
                family_east_asia,
                family_complex,
                color,
                lines_under,
                lines_through,
                link: props.and_then(|props| Some(props.hlink_click.as_ref()?.id.as_deref()?.into())),
            });
        }
        if !runs.is_empty() {
            // Indent: explicit pPr@marL/@indent → the chain level →
            // none (0). `marL` positions the text edge (continuation lines);
            // `marL + indent` positions the first (bullet) line — the
            // hanging-bullet layout (§21.1.2.2.7).
            let mar_l = p
                .p_pr
                .as_ref()
                .and_then(|pr| pr.mar_l)
                .map(i64::from)
                .or(ls.mar_l_emu)
                .unwrap_or(0);
            let indent = p
                .p_pr
                .as_ref()
                .and_then(|pr| pr.indent)
                .map(i64::from)
                .or(ls.indent_emu)
                .unwrap_or(0);
            // autoNum restart (§21.1.2.4.1): returning to a
            // shallower level restarts every DEEPER level's counter — a second
            // run of sub-items numbers a. b. again, not c. d.
            autonum.retain(|&k, _| k <= lvl);
            // A blank paragraph has no bullet, and a number does not count it.
            let is_blank = runs.iter().all(|run| run.text.is_empty());
            let bullet = if is_blank { None } else { paragraph_bullet(p, rules.bullets, &ls, lvl, &mut autonum) };
            paras.push(BodyParagraph {
                runs,
                align: paragraph_align(p),
                bullet,
                indent_first_px: emu_to_px(mar_l + indent).max(0.0),
                indent_rest_px: emu_to_px(mar_l).max(0.0),
            });
        }
    }
    paras
}

/// The paragraph's horizontal alignment (`pPr@algn`, §21.1.2.2.1) mapped to
/// [`ParaAlign`]. Absent → `Left` (the PowerPoint default for explicit text).
/// `justLow` collapses to `Justify`; `dist`/`thaiDist` (script-specific
/// distribution) collapse to `Left` (honest — true distribution deferred).
fn paragraph_align(p: &TextParagraph) -> ParaAlign {
    use ooxml_dml::types::STTextAlignType;
    match p.alignment() {
        Some(STTextAlignType::Ctr) => ParaAlign::Center,
        Some(STTextAlignType::R) => ParaAlign::Right,
        Some(STTextAlignType::Just) | Some(STTextAlignType::JustLow) => ParaAlign::Justify,
        _ => ParaAlign::Left,
    }
}

/// The default body bullet glyph applied to a body-placeholder paragraph when
/// NEITHER its explicit `pPr` NOR the lstStyle→txStyles chain provides a
/// bullet (the flat '•' FINAL fallback).
const DEFAULT_BODY_BULLET: &str = "\u{2022}";

/// The paragraph's bullet text (§21.1.2.4.x), resolved through the inheritance chain:
///  - the explicit `pPr` bullet wins (`buChar` → glyph, XML-entity decoded;
///    `buNone` → suppressed; `buAutoNum` → the formatted ordinal, basic
///    schemes; `buBlip` → the flat '•' stand-in);
///  - else the CHAIN level's bullet (`lvlXpPr` from the shape's `lstStyle` →
///    the layout placeholder's → the master `txStyles`), same semantics;
///  - else the flat default '•' WHEN the owning shape is a body placeholder
///    (the pre-chain floor, kept as the FINAL fallback), else `None`.
///
/// `buAutoNum` (§21.1.2.4.1) takes the next ordinal from `counters[lvl]`
/// (seeded by `@startAt`, numbering restarts per text body) and renders it via
/// [`format_autonum`].
///
/// The parser keeps attribute values with their XML entities UNDECODED, so a `char="&#8226;"`
/// arrives literally as the 8-char string. We decode numeric/`amp`/`lt`/`gt`/
/// `quot`/`apos` entities so the painted glyph is the real bullet.
fn paragraph_bullet(
    p: &TextParagraph,
    is_body_ph: bool,
    ls: &LevelStyle,
    lvl: usize,
    counters: &mut HashMap<usize, i32>,
) -> Option<String> {
    use ooxml_dml::types::EGTextBullet;
    // Explicit pPr bullet → BulletSpec (the same mapping level_style_from uses).
    let explicit = p
        .p_pr
        .as_ref()
        .and_then(|pr| pr.text_bullet.as_deref())
        .map(|b| match b {
            EGTextBullet::BuNone(_) => BulletSpec::None,
            EGTextBullet::BuChar(bc) => {
                BulletSpec::Char(crate::engine::raw_xml::decode_char_refs(&bc.char))
            }
            EGTextBullet::BuAutoNum(an) => BulletSpec::AutoNum {
                scheme: an.r#type.to_string(),
                start_at: an.start_at.unwrap_or(1),
            },
            EGTextBullet::BuBlip(_) => BulletSpec::Char(DEFAULT_BODY_BULLET.to_string()),
        });
    let spec = explicit.or_else(|| ls.bullet.clone());
    match spec {
        // The author (or the chain) suppressed the bullet.
        Some(BulletSpec::None) => None,
        Some(BulletSpec::Char(c)) => Some(c),
        Some(BulletSpec::AutoNum { scheme, start_at }) => {
            let n = *counters.entry(lvl).or_insert(start_at);
            counters.insert(lvl, n.saturating_add(1));
            Some(format_autonum(&scheme, n))
        }
        // No bullet anywhere in the chain: body placeholders keep the default
        // round bullet; titles / free text boxes / table cells do not.
        None => is_body_ph.then(|| DEFAULT_BODY_BULLET.to_string()),
    }
}

/// Format an auto-numbered bullet (§21.1.2.4.1) for 1-based ordinal `n` under
/// `scheme`. The BASIC schemes render faithfully (arabic/alpha/roman ×
/// period/parenR/parenBoth/plain); every exotic scheme (CJK/thai/hindi/
/// hebrew/circle…) falls back to `arabicPeriod` — a documented floor.
fn format_autonum(scheme: &str, n: i32) -> String {
    // The BASIC §21.1.2.4.1 set: arabic/alpha/roman × Period/ParenR/ParenBoth
    // (+ arabicPlain). Everything else (CJK/thai/hindi/hebrew/circle…) falls
    // back to `arabicPeriod` — a documented floor.
    let known = matches!(
        scheme,
        "arabicPeriod"
            | "arabicParenR"
            | "arabicParenBoth"
            | "arabicPlain"
            | "alphaLcPeriod"
            | "alphaUcPeriod"
            | "alphaLcParenR"
            | "alphaUcParenR"
            | "alphaLcParenBoth"
            | "alphaUcParenBoth"
            | "romanLcPeriod"
            | "romanUcPeriod"
            | "romanLcParenR"
            | "romanUcParenR"
            | "romanLcParenBoth"
            | "romanUcParenBoth"
    );
    let scheme = if known { scheme } else { "arabicPeriod" };
    let n = n.max(1);
    let body = match scheme {
        // Letters repeat past 26 (§21.1.2.4.1: 27 is aa, 28 bb).
        s if s.starts_with("alphaLc") => counter::format(n.into(), counter::CounterStyle::LowerLetter),
        s if s.starts_with("alphaUc") => counter::format(n.into(), counter::CounterStyle::UpperLetter),
        s if s.starts_with("romanLc") => counter::format(n.into(), counter::CounterStyle::LowerRoman),
        s if s.starts_with("romanUc") => counter::format(n.into(), counter::CounterStyle::UpperRoman),
        _ => n.to_string(),
    };
    // Suffix family: Period → "n.", ParenR → "n)", ParenBoth → "(n)",
    // Plain → bare.
    if scheme.ends_with("ParenBoth") {
        format!("({body})")
    } else if scheme.ends_with("ParenR") {
        format!("{body})")
    } else if scheme.ends_with("Plain") {
        body
    } else {
        format!("{body}.")
    }
}

/// The run's EXPLICIT bold flag (`rPr@b`), or `None` when the run sets no `b`.
/// PowerPoint always writes an explicit `b="1"`/`b="0"` value so the val-less-
/// toggle risk that bites SML does not apply here. The `None` case lets the
/// table-style cell default fill in (an absent `b` inherits the `tcTxStyle`
/// bold); a present `b` always wins (the explicit-text override precedence).
fn run_explicit_bold(props: RunProps) -> Option<bool> {
    props.and_then(|pr| pr.b)
}

/// The run's latin typeface (`rPr/latin@typeface`, §21.1.2.3.24) — the font
/// family slot used for Latin script. May be a `+mj-lt`/`+mn-lt` theme ref or
/// an empty string; callers resolve via [`ThemeFontScheme::resolve_ref`].
fn run_latin_family(props: RunProps) -> Option<String> {
    props.and_then(|p| p.latin.as_ref()).map(|f| f.typeface.clone())
}

/// The run's East Asian typeface (`rPr/ea@typeface`, §21.1.2.3.3) — the EA twin
/// of [`run_latin_family`].
fn run_ea_family(props: RunProps) -> Option<String> {
    props.and_then(|p| p.ea.as_ref()).map(|f| f.typeface.clone())
}

/// The run's Complex Script typeface (`rPr/cs@typeface`, §21.1.2.3.1).
fn run_cs_family(props: RunProps) -> Option<String> {
    props.and_then(|p| p.cs.as_ref()).map(|f| f.typeface.clone())
}

/// The run's DOCUMENT-level latin family: explicit `rPr/latin` (theme
/// `+mj-lt`/`+mn-lt` refs resolved) → the theme MINOR latin → the engine
/// default. Chain-aware callers (the paragraph builder) use
/// [`run_doc_latin_styled`] to slot the lstStyle/txStyles typeface between the
/// explicit and minor tiers. This is the name the JS font plan sees (e.g.
/// `等线`), BEFORE the FontCache substitute chain.
pub(crate) fn run_doc_latin(props: RunProps, theme: &BodyTheme) -> String {
    run_doc_latin_styled(props, theme, None)
}

/// [`run_doc_latin`] with the inheritance-chain typeface: explicit `rPr/latin` (theme
/// refs resolved) → the chain's `defRPr/latin` (`style_latin`, already
/// theme-resolved by the caller) → the theme MINOR latin → the engine default.
fn run_doc_latin_styled(
    props: RunProps,
    theme: &BodyTheme,
    style_latin: Option<&str>,
) -> String {
    run_latin_family(props)
        .and_then(|n| theme.fonts.resolve_ref(&n))
        .or_else(|| style_latin.map(str::to_owned))
        .or_else(|| theme.fonts.minor_latin.clone().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| DEFAULT_FONT_FAMILY.to_string())
}

/// The run's DOCUMENT-level East Asian family (§17.3.2.26 ea slot):
/// explicit `rPr/ea` (theme refs resolved) → theme minor ea → fallbacks. An
/// EMPTY ea typeface (`<a:ea typeface=""/>` — how Office's CJK themes
/// delegate EA to the script-supplemental table) falls back to the LATIN slot
/// family (which in those themes IS the CJK-capable face, e.g. 等线). Only a
/// file with NO theme ea slot at all falls to the engine CJK default
/// (mirroring WML's `DEFAULT_EAST_ASIA_FAMILY` fallback).
pub(crate) fn run_doc_east_asia(props: RunProps, theme: &BodyTheme) -> String {
    if let Some(name) = run_ea_family(props) {
        if let Some(resolved) = theme.fonts.resolve_ref(&name) {
            return resolved;
        }
        // Explicit ea present but empty (or a theme ref whose slot is empty):
        // the theme delegates EA to the latin face.
        return run_doc_latin(props, theme);
    }
    match &theme.fonts.minor_ea {
        Some(ea) if !ea.is_empty() => ea.clone(),
        Some(_) => run_doc_latin(props, theme),
        None => fonts::DEFAULT_EAST_ASIA_FAMILY.to_string(),
    }
}

/// The run's DOCUMENT-level Complex Script family (§17.3.2.26 cs slot) — the
/// cs twin of [`run_doc_east_asia`].
pub(crate) fn run_doc_complex(props: RunProps, theme: &BodyTheme) -> String {
    if let Some(name) = run_cs_family(props) {
        if let Some(resolved) = theme.fonts.resolve_ref(&name) {
            return resolved;
        }
        return run_doc_latin(props, theme);
    }
    match &theme.fonts.minor_cs {
        Some(cs) if !cs.is_empty() => cs.clone(),
        Some(_) => run_doc_latin(props, theme),
        None => fonts::DEFAULT_COMPLEX_FAMILY.to_string(),
    }
}

/// The run's explicit latin name resolved against the theme (`None` when the
/// run sets no latin / it resolves empty) — the `font_families()` collector's
/// per-run latin emission (theme major/minor are seeded separately).
pub(crate) fn run_explicit_latin(
    props: RunProps,
    theme: &BodyTheme,
) -> Option<String> {
    run_latin_family(props).and_then(|n| theme.fonts.resolve_ref(&n))
}

/// The run's explicit `solidFill` colour as `#rrggbb`, if present. Reads
/// `rPr/fill_properties → solidFill → {srgbClr|schemeClr|sysClr}` — this resolves
/// `<a:schemeClr>` against the theme (clrMap + scheme + DML transforms) in
/// addition to the explicit `srgbClr`.
fn run_color(props: RunProps, theme: &BodyTheme) -> Option<String> {
    solid_fill_hex(props?.fill_properties.as_deref(), theme)
}

/// Vertical metrics (ascent/line-height px) for a run, used to stack paragraph
/// baselines. A run containing East Asian text takes the taller of the latin /
/// EA faces (the CJK face paints those glyphs, so it drives the line box).
/// Falls back to a font-pt-proportional estimate when no font is loaded (so
/// layout is sane before the JS font plan arrives).
pub(crate) fn run_line_metrics(run: &BodyRun, font_cache: &FontCache) -> (f64, f64) {
    let weight = if run.bold { 700 } else { 400 };
    let metrics_for = |family: &str| {
        font_cache
            .resolve(family, weight, run.italic)
            .or_else(|| font_cache.resolve(DEFAULT_FONT_FAMILY, 400, false))
            .map(|f| font_metrics(f, run.font_pt))
    };
    let mut m = metrics_for(&run.family);
    if run.family_east_asia != run.family && fonts::text_has_east_asia(&run.text) {
        if let Some(ea) = metrics_for(&run.family_east_asia) {
            m = Some(match m {
                Some(l) => fonts::FontMetrics {
                    ascent: l.ascent.max(ea.ascent),
                    descent: l.descent.max(ea.descent),
                    line_gap: l.line_gap.max(ea.line_gap),
                },
                None => ea,
            });
        }
    }
    match m {
        Some(m) => (m.ascent, m.ascent + m.descent),
        None => {
            let px = pt_to_px(run.font_pt);
            (px * 0.8, px * 1.2)
        }
    }
}

// ─── Lines ─────────────────────────────────────────────────────────────────────

/// Split a run's text into maximal contiguous segments sharing one §17.3.2.26
/// font slot, pairing each with the run's family for that slot (the twin
/// of `wml/linebreak.rs`'s per-segment slot resolution, of which it has only
/// the segmentation, not the line breaker). DrawingML runs carry no `<w:cs/>`/
/// `<w:rtl/>` equivalent, so step 2 resolves with `run_is_complex = false`
/// (EastAsia stays EastAsia; a step-1 ComplexScript char folds into the
/// ascii/default slot per the spec table).
pub(crate) fn run_slot_segments(run: &BodyRun) -> Vec<(String, String)> {
    use crate::engine::fonts::{font_slot_class, resolve_font_slot, FontSlot};
    let mut segs: Vec<(String, FontSlot)> = Vec::new();
    for c in run.text.chars() {
        let slot = match resolve_font_slot(font_slot_class(c), false) {
            FontSlot::EastAsia => FontSlot::EastAsia,
            FontSlot::ComplexScript => FontSlot::ComplexScript,
            // Ascii + HighAnsi both use the run's default/latin family.
            _ => FontSlot::Ascii,
        };
        match segs.last_mut() {
            Some((text, s)) if *s == slot => text.push(c),
            _ => segs.push((c.to_string(), slot)),
        }
    }
    segs.into_iter()
        .map(|(text, slot)| {
            let family = match slot {
                FontSlot::EastAsia => run.family_east_asia.clone(),
                FontSlot::ComplexScript => run.family_complex.clone(),
                _ => run.family.clone(),
            };
            (text, family)
        })
        .collect()
}

/// Paint one run as its font-slot segments: each segment sets ITS slot
/// family on the canvas and advances the pen by the SAME advance the measure
/// path computes — measured == painted, so a latin run never starts inside the
/// preceding CJK run's painted glyphs. Returns the advanced pen x.
fn paint_run_segments<'f>(
    p: &dyn Painter,
    run: &BodyRun,
    mut pen_x: f64,
    baseline_y: f64,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) -> Result<f64, JsValue> {
    for (text, family) in run_slot_segments(run) {
        let mut seg = run.clone();
        seg.text = text;
        seg.family = family;
        p.set_font(&css_font(seg.italic, seg.bold, seg.font_pt, &seg.family));
        p.set_fill_style_str(&seg.color);
        p.fill_text(&seg.text, pen_x, baseline_y)?;
        pen_x += measure_segment_advance(&seg.text, &seg.family, run, font_cache, faces);
    }
    Ok(pen_x)
}

/// Measure a run's painted advance: the sum of its font-slot segments, each
/// shaped with its own slot face.
pub(crate) fn measure_run_advance<'f>(run: &BodyRun, font_cache: &'f FontCache, faces: &FaceCache<'f>) -> f64 {
    run_slot_segments(run)
        .iter()
        .map(|(text, family)| measure_segment_advance(text, family, run, font_cache, faces))
        .sum()
}

/// Width (px) from a run's left edge to byte offset `byte` within its text
/// — re-measures a clone truncated to `byte` (the runs aren't pre-shaped here).
/// Lets the search highlight slice to the matched chars, not the whole word.
/// `byte` must be a char boundary (search match offsets always are).
pub(crate) fn run_width_to_byte<'f>(run: &BodyRun, byte: usize, font_cache: &'f FontCache, faces: &FaceCache<'f>) -> f64 {
    if byte == 0 {
        return 0.0;
    }
    if byte >= run.text.len() {
        return measure_run_advance(run, font_cache, faces);
    }
    let mut prefix = run.clone();
    prefix.text = run.text[..byte].to_string();
    measure_run_advance(&prefix, font_cache, faces)
}

/// Measure one slot-homogeneous segment: shape with the loaded slot face when
/// available (accurate), else estimate — ~1.0 em/char for East Asian segments
/// (CJK glyphs are full-width, and the canvas system-font fallback paints them
/// at ~1 em, so the pen stays aligned with what's on screen even before the
/// CJK face loads) and ~0.5 em/char otherwise (the WML estimate).
pub(crate) fn measure_segment_advance<'f>(
    text: &str,
    family: &str,
    run: &BodyRun,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) -> f64 {
    use crate::engine::fonts::{font_slot_class, FontSlot};
    let weight = if run.bold { 700 } else { 400 };
    if let Some(f) = font_cache
        .resolve(family, weight, run.italic)
        .or_else(|| font_cache.resolve(fonts::DEFAULT_FONT_FAMILY, 400, false))
    {
        if let Some(shaped) = faces.shape(text, f, run.font_pt) {
            return shaped.total_advance;
        }
    }
    let em = pt_to_px(run.font_pt);
    let per_char = if text
        .chars()
        .next()
        .map(|c| matches!(font_slot_class(c), FontSlot::EastAsia))
        .unwrap_or(false)
    {
        1.0
    } else {
        0.5
    };
    text.chars().count() as f64 * em * per_char
}

/// One laid-out visual line: the styled sub-runs painted on a single baseline,
/// plus that line's vertical metrics (tallest run's ascent / natural height)
/// and its left indent (`marL + indent` for the first/bullet line,
/// `marL` for wrapped continuations; 0.0 for un-indented paragraphs, the
/// pre-indent layout). A wrapped paragraph yields several of these; an unwrapped
/// one yields exactly one (the whole paragraph's runs).
pub(crate) struct LineLayout {
    pub(crate) runs: Vec<BodyRun>,
    pub(crate) ascent: f64,
    pub(crate) height: f64,
    /// Left offset in px from the text-box edge (§21.1.2.2.7 marL/indent).
    indent: f64,
}

impl LineLayout {
    /// Total horizontal advance of this line's sub-runs (for alignment).
    fn advance<'f>(&self, font_cache: &'f FontCache, faces: &FaceCache<'f>) -> f64 {
        self.runs.iter().map(|r| measure_run_advance(r, font_cache, faces)).sum()
    }
}

/// A break unit: a maximal chunk of a run that the greedy line filler treats as
/// atomic. `breakable_before` marks whether a line break may be inserted BEFORE
/// this unit (a CJK ideograph, or a Latin word that follows whitespace). The
/// first unit of a paragraph is never breakable-before.
struct BreakUnit {
    text: String,
    breakable_before: bool,
}

/// Tokenize a string into greedy break units per a tier-1 UAX#14 + CJK model:
///   - each East-Asian ideograph is its own unit, breakable before it (CJK text
///     breaks between any two characters);
///   - a run of Latin/other text up to and including its trailing spaces is one
///     unit; a break may occur before a unit that STARTS a new word after
///     whitespace (don't break mid-word). Leading whitespace attaches to the
///     following word so trailing spaces never start a line.
///     `first_overall` suppresses breakable-before on the very first unit so a
///     paragraph never begins with an empty leading line.
fn break_units(text: &str, first_overall: bool) -> Vec<BreakUnit> {
    use crate::engine::fonts::{font_slot_class, FontSlot};
    let mut units: Vec<BreakUnit> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(font_slot_class(c), FontSlot::EastAsia) {
            // One ideograph per unit; break allowed before it (unless first).
            let breakable = !(units.is_empty() && first_overall);
            units.push(BreakUnit { text: c.to_string(), breakable_before: breakable });
            i += 1;
            continue;
        }
        // Latin/other word: optional leading whitespace + the word body up to the
        // next whitespace or CJK boundary, then any trailing whitespace (so the
        // word and its following spaces stay together — a trailing space never
        // starts a line). A break may precede this unit whenever it follows a
        // preceding unit (a real word boundary; the previous unit ended at a
        // space or a CJK glyph) and it is not the paragraph's first unit.
        let word_start = i;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len()
            && !chars[i].is_whitespace()
            && !matches!(font_slot_class(chars[i]), FontSlot::EastAsia)
        {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let unit_text: String = chars[word_start..i].iter().collect();
        let breakable = !(units.is_empty() && first_overall);
        units.push(BreakUnit { text: unit_text, breakable_before: breakable });
    }
    units
}

/// Lay out one paragraph into visual lines. `wrap = Square` greedily fills break
/// units until the next would exceed the line's available width, then breaks at
/// the last valid opportunity (a run may split across lines, each sub-run
/// keeping its parent's style). `wrap = None` (or non-positive `avail_w`) emits
/// a single line of all runs. A [`BREAK`] ends its line in both. The bullet prefix
/// (if any) is prepended to the first line and counts toward its width.
///
/// Indent: the first (bullet) line is inset by `para.indent_first_px`
/// (`marL + indent` — the hanging-bullet position) and wrapped continuation
/// lines by `para.indent_rest_px` (`marL` — the text edge), each reducing that
/// line's available width. Un-indented paragraphs (both 0.0) lay out exactly as
/// before.
pub(crate) fn layout_paragraph_lines<'f>(
    para: &BodyParagraph,
    avail_w: f64,
    wrap: WrapMode,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) -> Vec<LineLayout> {
    layout_first_lines(para, usize::MAX, avail_w, wrap, font_cache, faces)
}

/// The first lines of [`layout_paragraph_lines`], at most `most` and at least one.
fn layout_first_lines<'f>(
    para: &BodyParagraph,
    most: usize,
    avail_w: f64,
    wrap: WrapMode,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) -> Vec<LineLayout> {
    // The bullet (char glyph or formatted autoNum ordinal) is drawn as a prefix
    // run cloned from the first run's style.
    let bullet_prefix = para
        .bullet
        .as_ref()
        .zip(para.runs.first())
        .map(|(glyph, r0)| {
            let mut p = r0.clone();
            p.text = format!("{glyph} ");
            p
        });

    // Clamp the indents so an over-wide authored marL never produces a negative
    // line box (the line then starts at the box edge and overflows honestly).
    let ind_first = para.indent_first_px.clamp(0.0, avail_w.max(0.0));
    let ind_rest = para.indent_rest_px.clamp(0.0, avail_w.max(0.0));

    // No-wrap (or no usable width): a run is not taken apart.
    let unwrapped = wrap == WrapMode::None || avail_w <= 0.0;

    // Greedy fill across all runs. The pen tracks the current line's used width;
    // each run is tokenized into break units that carry their parent style. The
    // first line fills `avail_w - ind_first`; continuations `avail_w - ind_rest`.
    let mut lines: Vec<Vec<BodyRun>> = Vec::new();
    let mut cur: Vec<BodyRun> = Vec::new();
    let mut cur_w = 0.0_f64;
    let mut cur_avail = avail_w - ind_first;
    let mut first_unit = true;

    // Push a unit's text onto the current line as a sub-run of `style`, merging
    // with the trailing sub-run when it shares the same style source.
    let emit = |cur: &mut Vec<BodyRun>, style: &BodyRun, text: &str| {
        cur.push({
            let mut r = style.clone();
            r.text = text.to_string();
            r
        });
    };

    // Seed the line with the bullet prefix (atomic, never broken).
    if let Some(b) = &bullet_prefix {
        cur.push(b.clone());
        cur_w += measure_run_advance(b, font_cache, faces);
        first_unit = false;
    }

    'runs: for run in &para.runs {
        if lines.len() >= most {
            break;
        }
        if run.text == BREAK || run.text.is_empty() {
            // It gives a line its height that has nothing else.
            if cur.is_empty() {
                emit(&mut cur, run, "");
            }
            if run.text == BREAK {
                lines.push(std::mem::take(&mut cur));
                (cur_w, cur_avail, first_unit) = (0.0, avail_w - ind_rest, true);
            }
            continue;
        }
        if unwrapped {
            cur.push(run.clone());
            continue;
        }
        for unit in break_units(&run.text, first_unit) {
            first_unit = false;
            let mut probe = run.clone();
            probe.text = unit.text.clone();
            let uw = measure_run_advance(&probe, font_cache, faces);
            // Break before this unit when it would overflow AND a break is
            // permitted here AND the line already has content (never emit an
            // empty line — an over-long single unit stays put and overflows).
            if unit.breakable_before && !cur.is_empty() && cur_w + uw > cur_avail {
                lines.push(std::mem::take(&mut cur));
                if lines.len() >= most {
                    break 'runs;
                }
                cur_w = 0.0;
                cur_avail = avail_w - ind_rest;
                // A word's leading space is dropped at a line start.
                let trimmed = unit.text.trim_start();
                if !trimmed.is_empty() {
                    let mut p = run.clone();
                    p.text = trimmed.to_string();
                    let tw = measure_run_advance(&p, font_cache, faces);
                    emit(&mut cur, run, trimmed);
                    cur_w += tw;
                }
                continue;
            }
            emit(&mut cur, run, &unit.text);
            cur_w += uw;
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }

    lines
        .into_iter()
        .enumerate()
        .map(|(i, runs)| {
            let (ascent, height) = line_metrics(&runs, para, font_cache);
            let indent = if i == 0 { ind_first } else { ind_rest };
            LineLayout { runs, ascent, height, indent }
        })
        .collect()
}

/// A line's vertical metrics: the tallest sub-run's ascent and natural height.
/// An empty line (e.g. a blank paragraph) falls back to the paragraph's first
/// run, else a zero box — so a blank paragraph still advances by one line.
fn line_metrics(
    runs: &[BodyRun],
    para: &BodyParagraph,
    font_cache: &FontCache,
) -> (f64, f64) {
    let from = |rs: &[BodyRun]| {
        rs.iter()
            .map(|r| run_line_metrics(r, font_cache))
            .fold((0.0_f64, 0.0_f64), |(a, h), (ra, rh)| (a.max(ra), h.max(rh)))
    };
    if !runs.is_empty() {
        from(runs)
    } else {
        from(&para.runs)
    }
}

/// Total stacked height (px) of a paragraph list once wrapped to `box_w` (the
/// sum of every visual line's natural height), used to vertically anchor the
/// text block (shape `bodyPr@anchor` / cell anchor). `wrap = None` collapses to
/// one line per paragraph (no wrapping).
pub(crate) fn stack_height(
    paragraphs: &[BodyParagraph],
    box_w: f64,
    wrap: WrapMode,
    font_cache: &FontCache,
) -> f64 {
    // One shaping scope for the whole measurement.
    let faces = FaceCache::new();
    paragraphs
        .iter()
        .flat_map(|para| layout_paragraph_lines(para, box_w, wrap, font_cache, &faces))
        .map(|line| line.height)
        .sum()
}

/// One painted sub-run's geometry + style within a shape/cell text stack — the
/// shared unit of [`walk_paragraph_stack`]. `byte_start`/`byte_end` index the
/// paragraph's PAINTED logical text (the run-concatenation the search path and
/// the selection reads agree on). `x0`/`x1` are the sub-run's left/right edges,
/// `baseline` its glyph baseline, `top`/`height` its highlight band.
pub(crate) struct WalkRun {
    pub(crate) byte_start: usize,
    pub(crate) byte_end: usize,
    pub(crate) x0: f64,
    pub(crate) x1: f64,
    pub(crate) baseline: f64,
    pub(crate) top: f64,
    pub(crate) height: f64,
    pub(crate) run: BodyRun,
}

/// One paragraph's walked geometry: its PAINTED logical text (post-wrap,
/// bullet-prefixed) plus the per-sub-run boxes in paint (line, then run) order.
pub(crate) struct WalkPara {
    pub(crate) logical: String,
    pub(crate) runs: Vec<WalkRun>,
}

/// Walk a paragraph stack into per-sub-run geometry WITHOUT painting — the
/// geometry half of `paint_paragraph_stack`, extracted so paint and the
/// text-selection reads share one line-layout. The x-advance is
/// `measure_run_advance`, which is EXACTLY what `paint_run_segments` advances the
/// pen by, so the boxes tile the glyphs pixel-for-pixel. Baseline stacking
/// mirrors the paint loop verbatim (`+= ascent`, then `+= height − ascent`).
pub(crate) fn walk_paragraph_stack(
    paragraphs: &[BodyParagraph],
    box_x: f64,
    box_y: f64,
    box_w: f64,
    wrap: WrapMode,
    font_cache: &FontCache,
) -> Vec<WalkPara> {
    walk_down_to(f64::INFINITY, paragraphs, (box_x, box_y, box_w), wrap, font_cache)
}

/// [`walk_paragraph_stack`] for a box that cuts off what is below `foot`: the lines that begin
/// there, which can be most of a long text, are not laid out.
pub(crate) fn walk_down_to(
    foot: f64,
    paragraphs: &[BodyParagraph],
    (box_x, box_y, box_w): (f64, f64, f64),
    wrap: WrapMode,
    font_cache: &FontCache,
) -> Vec<WalkPara> {
    // One built face per (font, walked stack) instead of one per
    // greedy-fill probe: a whole break unit is measured per candidate word.
    let faces = FaceCache::new();
    let mut out = Vec::with_capacity(paragraphs.len());
    let mut baseline_y = box_y;
    for para in paragraphs {
        // As many as there is room for if each is as low as the lowest of its runs.
        let least = para.runs.iter().map(|run| run_line_metrics(run, font_cache).1).fold(f64::INFINITY, f64::min);
        let most = ((foot - baseline_y) / least).ceil() as usize;
        let lines = layout_first_lines(para, most, box_w, wrap, font_cache, &faces);
        let mut logical = String::new();
        let mut runs: Vec<WalkRun> = Vec::new();
        for line in &lines {
            baseline_y += line.ascent;
            let line_top = baseline_y - line.ascent;
            let line_w = line.advance(font_cache, &faces);
            // Indent: the line box starts at `box_x + line.indent` and is
            // `box_w - line.indent` wide; alignment places the line within it.
            // Un-indented lines (indent 0.0) keep the pre-indent geometry.
            let (line_x, line_avail) = (box_x + line.indent, box_w - line.indent);
            let mut pen_x = match para.align {
                ParaAlign::Center => line_x + (line_avail - line_w) / 2.0,
                ParaAlign::Right => line_x + (line_avail - line_w),
                ParaAlign::Left | ParaAlign::Justify => line_x,
            };
            for run in &line.runs {
                let run_x0 = pen_x;
                let run_x1 = pen_x + measure_run_advance(run, font_cache, &faces);
                pen_x = run_x1;
                let bs = logical.len();
                logical.push_str(&run.text);
                runs.push(WalkRun {
                    byte_start: bs,
                    byte_end: logical.len(),
                    x0: run_x0,
                    x1: run_x1,
                    baseline: baseline_y,
                    top: line_top,
                    height: line.height,
                    run: run.clone(),
                });
            }
            baseline_y += line.height - line.ascent;
        }
        out.push(WalkPara { logical, runs });
    }
    out
}

// ─── Painting ──────────────────────────────────────────────────────────────────

/// Search-highlight descriptor for [`paint_paragraph_stack`] (full-text search)
/// — the twin of `sml::render::SearchHighlight`. Paints a
/// translucent `fill` rect (at `alpha`) over every painted RUN whose text
/// matches `needle`/`opts`; the single ACTIVE match (the one next/prev focuses)
/// gets the hotter `crate::SEARCH_ACTIVE_*` emphasis, mirroring WML.
///
/// `active` is the SLIDE-GLOBAL match index of the focused match (`None` when the
/// active match is on another slide). It is global because `search_pml_slide`
/// numbers a slide's matches in ONE flat list across all shapes then all table
/// cells; the paint walk visits shapes/cells one at a time, so it threads a
/// running counter (the `match_base` arg to `paint_paragraph_stack`) in that same
/// shapes-then-cells order to recover the global index per match.
pub(crate) struct BodyHighlight<'a> {
    pub needle: &'a str,
    pub opts: crate::SearchOpts,
    pub fill: &'a str,
    pub alpha: f64,
    pub active: Option<usize>,
}

// Paragraph stacks (shared by slide shapes and table cells — a cell's text is
// the same DML `TextBody`) stack on baselines from the top of a `box_w`-wide
// text box, each visual line placed horizontally per its `align`. `wrap =
// Square` breaks each paragraph's runs into lines that fit `box_w`; `wrap =
// None` keeps one line per paragraph.
/// Count the search matches a paragraph list contributes to the slide-global
/// tally — the SAME per-paragraph `find_matches` over the runs-concatenated
/// logical text that `search_pml_slide` and `paint_paragraph_stack` use. Needed
/// so a window-CULLED shape/cell (whose `paint_paragraph_stack` never runs) still
/// advances the running global match index, keeping it in lockstep with the
/// (cull-blind) `search_pml_slide` numbering. Returns 0 when no search is active.
pub(crate) fn count_paragraph_matches(
    paragraphs: &[BodyParagraph],
    search: Option<&BodyHighlight>,
) -> usize {
    let Some(sh) = search else { return 0 };
    if sh.needle.is_empty() {
        return 0;
    }
    paragraphs
        .iter()
        .map(|para| {
            let logical: String = para.runs.iter().map(|r| r.text.as_str()).collect();
            crate::find_matches(&logical, sh.needle, sh.opts).len()
        })
        .sum()
}

/// Paint a paragraph stack and, when `search` is set, the search highlights over
/// it. `match_base` is the number of slide-global search matches consumed by
/// EARLIER shapes/cells (in `search_pml_slide`'s shapes-then-cells order), so the
/// running per-paragraph match ordinal recovers the slide-global index used by
/// the active-match emphasis. Returns the number of matches this call processed,
/// so the caller can advance its accumulator for the next shape/cell. (Returns 0
/// when `search` is `None`.)
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_paragraph_stack(
    p: &dyn Painter,
    paragraphs: &[BodyParagraph],
    box_x: f64,
    box_y: f64,
    box_w: f64,
    wrap: WrapMode,
    font_cache: &FontCache,
    search: Option<&BodyHighlight>,
    match_base: usize,
) -> Result<usize, JsValue> {
    // This stack's shaping scope (search-highlight x measurement).
    let faces = FaceCache::new();
    // Slide-global running match index: `match_base` + matches seen so far in THIS
    // call. Incremented once per logical match (per `(ms,me)`), NOT per covered
    // sub-run — a multi-run match is ONE match in `search_pml_slide`, and all its
    // rects take the active styling together (the WML invariant).
    let mut global_mi = match_base;
    // The line geometry is the SHARED `walk_paragraph_stack`
    // (the same walk the text-selection reads consume). Paint iterates its
    // per-sub-run boxes in the identical line/run order, and its x-advance is
    // `measure_run_advance` — exactly what `paint_run_segments` advances the pen
    // by — so the glyph draw sequence is byte-identical to a dedicated paint loop.
    let geoms = walk_paragraph_stack(paragraphs, box_x, box_y, box_w, wrap, font_cache);
    for (geom, para) in geoms.iter().zip(paragraphs) {
        // Paint each sub-run's glyphs at its walked left edge + baseline.
        for wr in &geom.runs {
            paint_run_segments(p, &wr.run, wr.x0, wr.baseline, font_cache, &faces)?;
        }
        // ── Search highlight (full-text search) ──────────────────────────────
        // Painted AFTER the glyphs as a marker. The focused (active) match paints
        // hotter — ALL its boxes together. `global_mi` is the slide-global index
        // this match was assigned by `search_pml_slide`.
        if let Some(sh) = search {
            for boxes in found_boxes(para, geom, sh.needle, sh.opts, font_cache, &faces) {
                let (fill, alpha) = if sh.active == Some(global_mi) {
                    (crate::SEARCH_ACTIVE_COLOR, crate::SEARCH_ACTIVE_ALPHA)
                } else {
                    (sh.fill, sh.alpha)
                };
                boxes.into_iter().for_each(|found| paint_found(p, found, fill, alpha));
                global_mi += 1;
            }
        }
    }
    Ok(global_mi - match_base)
}

/// The most letters that [`found_boxes`] measures in a paragraph. A place is measured
/// from the start of its run, and a run that does not wrap can be all of a text.
/// Declared: the places after them have no box.
const MOST_MEASURED: usize = 256 * 1024;

/// Every place in `para` that has `needle`, with the boxes that it covers: one in each
/// piece of a line that it goes through, as wide as the letters that are found.
/// `walked` is `para` walked.
///
/// It is looked for in the text of the runs, as `search_pml_slide` and
/// [`count_paragraph_matches`] do, so that the places have the same numbers. A bullet or
/// the number of a list is no part of it, as in Word and PowerPoint.
pub(crate) fn found_boxes<'f>(
    para: &BodyParagraph,
    walked: &WalkPara,
    needle: &str,
    opts: crate::SearchOpts,
    font_cache: &'f FontCache,
    faces: &FaceCache<'f>,
) -> Vec<Vec<Xywh>> {
    let text: String = para.runs.iter().map(|run| run.text.as_str()).collect();
    let places = crate::find_matches(&text, needle, opts);
    if places.is_empty() {
        return Vec::new();
    }
    // Where each piece begins in the text. The space that a line would begin with is not
    // laid out.
    let mut pieces: Vec<(usize, &WalkRun)> = Vec::with_capacity(walked.runs.len());
    let mut at = 0;
    for piece in walked.runs.iter().skip(usize::from(para.bullet.is_some())) {
        let Some(skipped) = text[at..].find(&piece.run.text) else { break };
        pieces.push((at + skipped, piece));
        at += skipped + piece.run.text.len();
    }
    let mut left = MOST_MEASURED;
    let boxes = |(from, to): (usize, usize)| {
        let first = pieces.partition_point(|(at, piece)| at + piece.run.text.len() <= from);
        let covered = pieces[first..].iter().take_while(|(at, _)| *at < to);
        covered
            .filter_map(|&(at, piece)| {
                let (from, to) = (from.saturating_sub(at), (to - at).min(piece.run.text.len()));
                left = left.checked_sub(to)?;
                let x0 = piece.x0 + run_width_to_byte(&piece.run, from, font_cache, faces);
                let x1 = piece.x0 + run_width_to_byte(&piece.run, to, font_cache, faces);
                (x1 > x0).then_some((x0, piece.top, x1 - x0, piece.height))
            })
            .collect()
    };
    places.into_iter().map(boxes).collect()
}

/// Lay the colour of a found place over the box `found`.
pub(crate) fn paint_found(p: &dyn Painter, (x, y, w, h): Xywh, fill: &str, alpha: f64) {
    p.save();
    p.set_global_alpha(alpha);
    p.set_fill_style_str(fill);
    p.fill_rect(x, y, w, h);
    p.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins the bullet-char decode posture (the shared engine decoder):
    /// named + numeric refs decode; malformed refs emit `&` + rescan.
    #[test]
    fn decode_char_refs_handles_numeric_and_named() {
        use crate::engine::raw_xml::decode_char_refs;
        assert_eq!(decode_char_refs("&#8226;"), "\u{2022}");
        assert_eq!(decode_char_refs("&#x2022;"), "\u{2022}");
        assert_eq!(decode_char_refs("&amp;"), "&");
        assert_eq!(decode_char_refs("\u{2022}"), "\u{2022}"); // already literal
        assert_eq!(decode_char_refs("a&unknown;b"), "a&unknown;b");
        assert_eq!(decode_char_refs("x&y"), "x&y"); // bare amp passthrough
    }

    #[test]
    fn format_autonum_basic_schemes() {
        // §21.1.2.4.1: the basic arabic/alpha/roman × period/paren formats.
        assert_eq!(format_autonum("arabicPeriod", 1), "1.");
        assert_eq!(format_autonum("arabicParenR", 2), "2)");
        assert_eq!(format_autonum("arabicParenBoth", 3), "(3)");
        assert_eq!(format_autonum("arabicPlain", 4), "4");
        assert_eq!(format_autonum("alphaLcPeriod", 1), "a.");
        assert_eq!(format_autonum("alphaLcPeriod", 27), "aa.");
        assert_eq!(format_autonum("alphaUcParenR", 2), "B)");
        assert_eq!(format_autonum("romanLcPeriod", 4), "iv.");
        assert_eq!(format_autonum("romanLcPeriod", 9), "ix.");
        assert_eq!(format_autonum("romanUcParenBoth", 14), "(XIV)");
    }

    #[test]
    fn format_autonum_exotic_falls_back_to_arabic_period() {
        // Exotic schemes (CJK/circle/thai/…) fall back to arabicPeriod whole —
        // suffix included (NOT a hybrid of the exotic suffix on an arabic body).
        assert_eq!(format_autonum("circleNumDbPlain", 3), "3.");
        assert_eq!(format_autonum("ea1ChsPeriod", 2), "2.");
        assert_eq!(format_autonum("thaiAlphaParenR", 1), "1.");
    }

    #[test]
    fn text_style_chain_merges_first_some_per_field() {
        // Layer 0 (shape lstStyle) sets size only; layer 1 (master bodyStyle)
        // sets size+bold+bullet. The merged level takes layer-0's size and
        // layer-1's bold/bullet (per-field first-Some, weakest-last).
        let mut l0 = ListStyle::default();
        l0.levels[0] = Some(LevelStyle { sz_pt: Some(20.0), ..Default::default() });
        let mut l1 = ListStyle::default();
        l1.levels[0] = Some(LevelStyle {
            sz_pt: Some(28.0),
            bold: Some(true),
            bullet: Some(BulletSpec::Char("\u{2022}".into())),
            ..Default::default()
        });
        // Level 2 only in the master layer; defPPr backs a missing level.
        l1.def = LevelStyle { sz_pt: Some(18.0), ..Default::default() };
        let chain = TextStyleChain { layers: vec![l0, l1] };
        let lvl0 = chain.level(0);
        assert_eq!(lvl0.sz_pt, Some(20.0), "shape layer size wins");
        assert_eq!(lvl0.bold, Some(true), "master bold fills the gap");
        assert_eq!(lvl0.bullet, Some(BulletSpec::Char("\u{2022}".into())));
        // A level neither layer defines falls to the master defPPr.
        assert_eq!(chain.level(4).sz_pt, Some(18.0), "defPPr backs missing levels");
    }
}
