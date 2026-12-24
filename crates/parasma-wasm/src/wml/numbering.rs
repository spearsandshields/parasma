//! Numbering / list support (§17.9) — layout-side marker resolution.
//!
//! Resolves a paragraph's numbering reference into a renderable marker:
//! `numPr` resolution, the per-list counters, and `lvlText` `%n`
//! substitution; the numbers themselves are written by the shared
//! `engine::counter`. The load-side `word/numbering.xml` parse that builds
//! the `(num_id, ilvl)` → `NumberingLevelDef` lookup, with each level's
//! picture bullet ([`PictureBullet`]) and the numbering part's pictures, is
//! `wml::loader::build_numbering_lookup`.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ooxml_wml::ext::{DrawingExt, StyleContext};
use ooxml_wml::types::{STLevelSuffix, STNumberFormat};

use crate::engine::fonts::ThemeFonts;
use crate::engine::images::PictureStyle;
use crate::engine::units::{emu_to_px, pt_to_px};
use crate::wml::paragraph::paragraph_style_chain;
use crate::engine::paint::Underline;
use crate::engine::raw_xml::first_chars;
use crate::wml::symbol_font::{SymbolFace, SymbolFont};

/// §17.9.20 `w:numPicBullet`: a picture a level that names it
/// (`w:lvlPicBulletId`, §17.9.9) draws in place of each character of its
/// text. It holds a VML picture (`w:pict`, Part 4 §19.1.2.11) or a DrawingML
/// one (`w:drawing`).
pub(crate) struct PictureBullet {
    /// The picture's image key: its numbering-part relationship, made unique
    /// across the package (`wml::loader::part_rel_id`).
    pub(crate) key: String,
    /// Its written width over its written height.
    aspect: f64,
    /// Its crop, washout and turn, as its picture's reader gives them.
    pub(crate) style: Option<Box<PictureStyle>>,
}

impl PictureBullet {
    /// The picture `bullet` holds, read by the reader of the same picture
    /// in a run, its relationship resolved against the part `part`. `None`
    /// when it holds none (a VML shape with no `v:imagedata`) or one with no
    /// positive size. Declared, not measured in Word: then its level keeps
    /// its text.
    pub(crate) fn read(bullet: &ooxml_wml::types::CTNumPicBullet, part: &str, theme: &ThemeFonts) -> Option<Self> {
        let (rel_id, (width, height), style) = if let Some(pict) = &bullet.pict {
            match crate::wml::vml::legacy_vml(&pict.extra_children, (None, None), None)? {
                (crate::wml::vml::Legacy::Picture { rel_id, size, style }, _) => (rel_id, size, style),
                _ => return None,
            }
        } else {
            let drawing = bullet.drawing.as_deref()?;
            let anchored = crate::wml::drawing::is_anchored(drawing);
            let rel_id = crate::wml::drawing::own_picture_rel_ids(drawing, anchored).first()?.to_string();
            let (cx, cy) = drawing.extent_emu()?;
            (rel_id, (emu_to_px(cx), emu_to_px(cy)), crate::wml::drawing::picture_style(drawing, theme))
        };
        (width > 0.0 && height > 0.0).then(|| PictureBullet {
            key: crate::wml::loader::part_rel_id(part, &rel_id),
            aspect: width / height,
            style,
        })
    }

    /// The picture's frame, px, in a marker of `font_pt`: as tall as the
    /// marker's em, the size its character would take, and as wide as its
    /// written aspect makes that.
    ///
    /// Declared, not measured in Word: the sizes bullets write run from a few
    /// points to inches, so Word does not draw them at their written size.
    /// The picture stands on the baseline as a picture set in a line does;
    /// the marker advances by its width, and its suffix (a tab, a space or
    /// nothing) follows as it follows text.
    pub(crate) fn size(&self, font_pt: f64) -> (f64, f64) {
        let height = pt_to_px(font_pt);
        (height * self.aspect, height)
    }
}

/// §17.9.24 "Numbering Symbol Run Properties" — the digest of a `<w:lvl>`'s
/// own `<w:rPr>`, i.e. the formatting of the NUMBERING TEXT (marker) itself.
/// `None` = the level rPr does not speak to that property; the marker keeps
/// its run-derived base value. Overlaid onto the marker's `RunStyle` in
/// `layout_paragraph` AFTER the run-decoration strip (which keeps the run's
/// underline/strike off the marker), so the level's own u/strike win.
///
/// Deliberate floors (do NOT silently widen): overlay set =
/// rFonts(ascii→hAnsi)/sz/b/i/color(plain hex)/u/strike/dstrike ONLY. Not
/// overlaid: themeColor+tint/shade, asciiTheme/hAnsiTheme (would need theme
/// threading into the loader digest), szCs/bCs/iCs and eastAsia/cs slots (the
/// marker shapes single-slot via `style.family`), caps/smallCaps, vanish
/// (Word can hide numbers via lvl-rPr vanish — deliberately out), highlight,
/// shading, w:spacing, vertAlign, position, outline/shadow/emboss/imprint,
/// lang, kern.
#[derive(Default)]
pub(crate) struct MarkerRunOverrides {
    /// `w:rFonts` ascii, else hAnsi — the RAW document family name (resolved
    /// against the font cache only at overlay time, keep-base-on-miss).
    pub(crate) family: Option<String>,
    /// `w:sz` half-points / 2.
    pub(crate) font_pt: Option<f64>,
    /// Plain `check_toggle`, NOT the §17.7.3 style-chain toggle-XOR — the
    /// §17.9.24 level rPr is standalone direct formatting on the numbering
    /// text (bare `<w:b/>` → true, `w:val="0"` → false).
    pub(crate) bold: Option<bool>,
    pub(crate) italic: Option<bool>,
    /// `"#RRGGBB"`; non-hex values ("auto") are skipped (marker keeps the
    /// run-derived color); themeColor is a floor (see above).
    pub(crate) color: Option<String>,
    /// Only when the LEVEL rPr carries `<w:u>` WITH a `w:val`. Note
    /// `<w:u w:val="none"/>` → `Some(Underline::None)` IS applied — a no-op
    /// after the run-decoration strip today, but it keeps the §17.9.24
    /// semantics if the marker base ever changes.
    pub(crate) underline: Option<Underline>,
    pub(crate) strikethrough: Option<bool>,
    pub(crate) double_strike: Option<bool>,
}

impl MarkerRunOverrides {
    pub(crate) fn from_rpr(rpr: &ooxml_wml::types::RunProperties) -> Self {
        Self {
            family: rpr.fonts.as_ref().and_then(|f| f.ascii.clone().or_else(|| f.h_ansi.clone())),
            font_pt: rpr.size.as_ref().and_then(|s| s.value.parse::<f64>().ok()).map(|hp| hp / 2.0),
            bold: crate::check_toggle(&rpr.bold),
            italic: crate::check_toggle(&rpr.italic),
            // ST_HexColor is "auto" or exactly RRGGBB; anything else (corrupt
            // doc) is dropped rather than emitted as an invalid canvas
            // fillStyle, which set_fill_style_str would silently ignore.
            color: rpr.color.as_ref().map(|c| c.value.clone())
                .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|h| format!("#{h}")),
            underline: rpr.underline.as_ref().and_then(|u| u.value).map(crate::map_underline),
            strikethrough: crate::check_toggle(&rpr.strikethrough),
            double_strike: crate::check_toggle(&rpr.dstrike),
        }
    }
}

/// The levels a list has, 0 to 8 (§17.9.6: `CT_AbstractNum` holds nine). The
/// file can define and name any other, and a paragraph's number is resolved
/// level by level: those it defines are left out, and a paragraph on one
/// numbers on the nearest that there is.
pub(crate) const LEVELS: i64 = 9;

/// The most characters of a level's text and of the number written with it.
/// Every paragraph of the list draws them all, and one text can hold a number
/// any number of times. Word keeps a number's place in a level's text in a
/// byte ([MS-DOC] LVLF, `rgbxchNums`), so none stands further on.
const MAX_LABEL: usize = 255;

/// A `w:lvlText` (§17.9.11) as a level keeps it.
pub(crate) fn level_text(raw: &str) -> Rc<str> {
    // The parser hands the character references of an attribute through
    // verbatim. Undecoded, `&#8226;` is seven glyphs wide.
    first_chars(&crate::engine::raw_xml::decode_char_refs_verbatim(raw), MAX_LABEL).into()
}

/// One level as one num instance numbers with it. The instances of an abstract
/// list share its long parts.
#[derive(Clone)]
pub(crate) struct NumberingLevelDef {
    pub(crate) format: STNumberFormat,
    /// How the level's number is written: `format` read with a custom
    /// format's pattern (see `counter_style`).
    pub(crate) counter: crate::engine::counter::CounterStyle,
    /// See [`level_text`].
    pub(crate) lvl_text: Rc<str>,
    /// The abstract list whose counters this level advances: the num
    /// instance's own `abstractNumId` (§17.9.26: instances of one abstract
    /// list continue one sequence).
    pub(crate) list: i64,
    pub(crate) start: i64,
    /// §17.9.26 `startOverride`: the value the list's sequence is reset to
    /// the first time this num instance uses the level.
    pub(crate) start_override: Option<i64>,
    /// §17.9.23 `pStyle`: the paragraph style this level is bound to.
    pub(crate) p_style: Option<Rc<str>>,
    /// §17.9.6 `w:lvlRestart` — 1-based index of the earliest level whose use
    /// restarts this level's counter. `None` = the default (restart whenever
    /// any earlier level is used). `Some(0)` = never restart.
    pub(crate) lvl_restart: Option<i64>,
    /// The level's paragraph properties (§17.9.22), applied to its
    /// paragraphs below their styles (§17.7.2; see
    /// `ParagraphLayout::from_resolved`). Its tab stops (the `num` stop)
    /// merge under the paragraph's own: a `num` stop past the hanging indent
    /// loses to the implicit stop at the hang, which comes first (Word not
    /// measured there).
    pub(crate) p_pr: Option<Rc<ooxml_wml::types::CTPPrGeneral>>,
    /// §17.9.4 `isLgl`: every number in the label is written in decimal.
    pub(crate) legal: bool,
    /// §17.9.7 `lvlJc`: where the number sits against the first line's
    /// start.
    pub(crate) jc: MarkerJc,
    /// §17.9.11 `lvlText@null`: the label is a null character: nothing is
    /// drawn, but the suffix still separates the text (an empty `lvlText`
    /// draws neither).
    pub(crate) null_text: bool,
    /// §17.9.28 `w:suff` — content between the level's number and the paragraph
    /// text (tab [default] / space / nothing). A tab follows tab-stop rules,
    /// so a marker wider than the hang moves the text to the next stop.
    pub(crate) suffix: STLevelSuffix,
    /// §17.9.24 — the level's own `<w:rPr>` digest (marker formatting).
    pub(crate) rpr: Rc<MarkerRunOverrides>,
    /// §17.9.9 `w:lvlPicBulletId`: the picture bullet drawn in place of each
    /// character of the level's text; `None` draws the text.
    pub(crate) picture: Option<Rc<PictureBullet>>,
}

pub(crate) struct NumberingMarker {
    pub(crate) text: String,
    /// The face a marker set in a symbol font draws in, its text re-encoded
    /// (`wml::symbol_font`); `None` for a marker in any other font.
    pub(crate) symbol_face: Option<SymbolFace>,
    /// See `NumberingLevelDef`.
    pub(crate) p_pr: Option<Rc<ooxml_wml::types::CTPPrGeneral>>,
    /// The paragraph names its list itself (a direct `numPr`), rather than
    /// through its style: then the list's indents beat the style's.
    pub(crate) direct: bool,
    /// §17.9.28 `w:suff` separator type (see `NumberingLevelDef::suffix`).
    pub(crate) suffix: STLevelSuffix,
    /// See `NumberingLevelDef::jc`.
    pub(crate) jc: MarkerJc,
    /// The suffix applies although `text` is empty (`lvlText@null`).
    pub(crate) suffix_only: bool,
    /// The resolved list identity + counter captured at
    /// `resolve_marker_for` time (all in scope here). `count` is the live
    /// document-order counter value (survives mid-list `lvlRestart`, where
    /// reverse-parsing the rendered "vii." is not viable); `fmt` is this level's
    /// `numFmt`. Consumed only by `ParaMeta.numbering` for copy/extraction — the
    /// existing marker consumers ignore these fields (byte-identical).
    pub(crate) num_id: i64,
    pub(crate) ilvl: i64,
    pub(crate) count: i64,
    pub(crate) fmt: STNumberFormat,
    /// See `NumberingLevelDef::list`.
    pub(crate) list: i64,
    /// §17.9.24 — the level's own rPr digest, overlaid onto the marker's
    /// `RunStyle` in `layout_paragraph` (after the run-decoration strip).
    pub(crate) rpr: Rc<MarkerRunOverrides>,
    /// See `NumberingLevelDef::picture`.
    pub(crate) picture: Option<Rc<PictureBullet>>,
}

/// §17.9.7 `lvlJc`: the number starts at the first line's position, is
/// centred on it, or ends at it, from the paragraph's leading edge. Values
/// name the leading edge, so `start` and `left` are one; justified and
/// distributed values act as `start`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MarkerJc {
    #[default]
    Start,
    Center,
    End,
}

impl MarkerJc {
    pub(crate) fn from_st(jc: ooxml_wml::types::STJc) -> Self {
        use ooxml_wml::types::STJc as J;
        match jc {
            J::Center => Self::Center,
            J::End | J::Right => Self::End,
            _ => Self::Start,
        }
    }

    /// How far before the first line's position the number begins.
    pub(crate) fn lead(self, glyphs: f64) -> f64 {
        match self {
            Self::Start => 0.0,
            Self::Center => glyphs / 2.0,
            Self::End => glyphs,
        }
    }
}

/// The running list counters of one layout pass, keyed by `(list, ilvl)`.
/// §17.9.26: every num instance of an abstract list continues one sequence,
/// and an instance's `startOverride` resets it once, on that instance's first
/// use of the level (measured in Word: 1, 2 · restart 1 · back on the first
/// instance 2).
#[derive(Default)]
pub(crate) struct ListCounters {
    values: HashMap<(i64, i64), i64>,
    /// `(num_id, ilvl)` pairs whose `startOverride` has applied.
    overridden: HashSet<(i64, i64)>,
}

/// Resolve the list marker for a paragraph: its rendered label string (`"1."`,
/// `"a)"`, `"•"`, multi-level `"1.2.3"`) plus the marker's run overrides and
/// indent, or `None` when the paragraph is not a list item. Advances the
/// list's counters as a side effect (so sequential list items
/// number correctly). Governing spec: §17.9 numbering — `numFmt`, `lvlText`
/// `%n` substitution (§17.9.11), and the level rPr digest (§17.9.24).
pub(crate) fn resolve_numbering_marker(
    paragraph: &ooxml_wml::types::Paragraph,
    levels: &HashMap<(i64, i64), NumberingLevelDef>,
    counters: &mut ListCounters,
    style_ctx: &StyleContext,
) -> Option<NumberingMarker> {
    let (num_id, ilvl, direct) = resolve_num_pr(paragraph, levels, style_ctx)?;
    let mut marker = resolve_marker_for(num_id, ilvl, levels, counters);
    marker.direct = direct;
    Some(marker)
}

/// A paragraph's list and level, and whether it names the list itself.
///
/// `numId` and `ilvl` resolve separately (§17.3.1.19), each from the
/// paragraph's own `numPr`, else the nearest style in its chain that sets
/// it. `numId` 0 removes numbering (§17.9.18).
///
/// DEVIATION (measured in Word, against §17.3.1.19 and §17.9.23): a level's
/// `pStyle` does not choose the level of a style-numbered paragraph. Word
/// uses the style's `ilvl` when one is set, even if the binding names
/// another level. With no `ilvl` anywhere, a direct `numId` numbers at level
/// 0; a style's `numId` numbers at level 0 only when some level of the list
/// is bound to that style, and otherwise not at all.
///
/// Declared, not measured: a level past the ninth is the ninth ([`LEVELS`]),
/// and a negative one the first.
fn resolve_num_pr(
    paragraph: &ooxml_wml::types::Paragraph,
    levels: &HashMap<(i64, i64), NumberingLevelDef>,
    style_ctx: &StyleContext,
) -> Option<(i64, i64, bool)> {
    let own = paragraph.p_pr.as_deref().and_then(|p| p.num_pr.as_deref());
    let chain = paragraph_style_chain(paragraph, style_ctx);

    fn style_num_pr(style: &ooxml_wml::types::Style) -> Option<&ooxml_wml::types::NumberingProperties> {
        style.p_pr.as_deref().and_then(|p| p.num_pr.as_deref())
    }
    let (num_id, direct, supplier) = match own.and_then(|n| n.num_id.as_deref()) {
        Some(n) => (n.value, true, None),
        None => chain.iter().find_map(|s| {
            style_num_pr(s).and_then(|n| n.num_id.as_deref()).map(|n| (n.value, false, s.style_id.as_deref()))
        })?,
    };
    if num_id == 0 {
        return None;
    }
    let ilvl = own.and_then(|n| n.ilvl.as_deref())
        .or_else(|| chain.iter().find_map(|s| style_num_pr(s).and_then(|n| n.ilvl.as_deref())))
        .map(|i| i.value);
    let ilvl = match ilvl {
        Some(ilvl) => ilvl.clamp(0, LEVELS - 1),
        None if direct => 0,
        None => {
            let bound = levels_of(num_id, levels).any(|l| l.p_style.is_some() && l.p_style.as_deref() == supplier);
            if !bound {
                return None;
            }
            0
        }
    };
    Some((num_id, ilvl, direct))
}

/// The levels that the num instance `num_id` defines.
fn levels_of(num_id: i64, levels: &HashMap<(i64, i64), NumberingLevelDef>) -> impl Iterator<Item = &NumberingLevelDef> {
    (0..LEVELS).filter_map(move |l| levels.get(&(num_id, l)))
}

/// Counter-advancing core (§17.9): given the resolved `(num_id, ilvl)`, advance
/// this level's counter, apply lvlRestart to deeper levels (§17.9.6), and build
/// the `lvlText` marker with multi-level `%n` substitution (§17.9.11). Split out
/// from `resolve_numbering_marker` so the counter logic is unit-testable without
/// constructing a `Paragraph`/`StyleContext`.
pub(crate) fn resolve_marker_for(
    num_id: i64,
    ilvl: i64,
    levels: &HashMap<(i64, i64), NumberingLevelDef>,
    counters: &mut ListCounters,
) -> NumberingMarker {
    // A paragraph can reference a level (num_id, ilvl) the abstractNum never
    // defines (e.g. a nested item whose `<w:lvl ilvl="1">` is missing). Word
    // synthesizes a default rather than dropping the marker+indent (§17.9): a
    // bullet at left indent 720·(ilvl+1) twips with a 360 hanging outdent.
    let default_level;
    let level = match levels.get(&(num_id, ilvl)) {
        Some(l) => l,
        None => {
            default_level = NumberingLevelDef {
                format: STNumberFormat::Bullet,
                counter: crate::engine::counter::CounterStyle::Decimal,
                lvl_text: "\u{2022}".into(),
                // The instance's list, from any level it does define; a num
                // with no levels at all counts on a key no list uses.
                list: levels_of(num_id, levels).next().map_or(i64::MIN, |l| l.list),
                start: 1,
                start_override: None,
                p_style: None,
                lvl_restart: None,
                p_pr: Some(Rc::new(ooxml_wml::types::CTPPrGeneral {
                    indentation: Some(Box::new(ooxml_wml::types::CTInd {
                        left: Some((720 * (ilvl + 1)).to_string()),
                        hanging: Some("360".to_string()),
                        ..Default::default()
                    })),
                    ..Default::default()
                })),
                legal: false,
                jc: MarkerJc::Start,
                null_text: false,
                suffix: STLevelSuffix::Tab,
                rpr: Default::default(),
                picture: None,
            };
            &default_level
        }
    };

    // Advance this level's counter (§17.9.11: the % number increments for each
    // subsequent paragraph of that level until its restart level intervenes).
    let list = level.list;
    if let Some(start) = level.start_override {
        if counters.overridden.insert((num_id, ilvl)) {
            counters.values.insert((list, ilvl), start.saturating_sub(1));
        }
    }
    let counter = counters.values.entry((list, ilvl)).or_insert(level.start.saturating_sub(1));
    *counter = counter.saturating_add(1);
    let current_count = *counter;

    // §17.9.6 lvlRestart — advancing level `ilvl` resets every DEEPER level
    // `L > ilvl` whose restart rule fires. For a level L with lvlRestart = N
    // (1-based), L restarts when a level with 0-based index ≤ N-1 is used, i.e.
    // when `ilvl < N`. Omitted (None) → restart whenever any earlier level is
    // used → always (since ilvl < L). A value of 0 → never restart. "If the
    // specified level is higher than the current level [N-1 ≥ L] the element is
    // ignored" → falls back to the default (always restart). We reset by
    // removing the counter entry so its next use re-seeds from `start - 1`.
    for l in (ilvl + 1)..LEVELS {
        let restarts = match levels.get(&(num_id, l)).and_then(|d| d.lvl_restart) {
            Some(0) => false,                 // never restart
            Some(n) if n <= l => ilvl < n,    // valid restart index (1-based)
            _ => true,                        // omitted, or specified ≥ L → default
        };
        if restarts {
            counters.values.remove(&(list, l));
        }
    }

    // The level's font (§17.9.24) — a symbol font gives its codes their own
    // meaning, so the marker text is re-encoded below.
    let symbol_font = level.rpr.family.as_deref().and_then(SymbolFont::from_family);
    let text = match level.format {
        STNumberFormat::Bullet => {
            // An empty lvlText draws no marker (§17.9.11): Word shows none.
            if symbol_font.is_none() && level.lvl_text.contains(['\u{f0b7}', '\u{f0a7}']) {
                "\u{2022}".to_string()
            } else {
                level.lvl_text.to_string()
            }
        }
        _ => {
            // §17.9.11 multi-level substitution: each `%n` is the 1-based index
            // of an ancestor (or this) level's counter, formatted per THAT
            // level's numFmt, or in decimal when this level is legal (§17.9.4
            // isLgl). A `%n` naming a deeper level than this one is dropped.
            // An ancestor never yet used shows its start value (the counter
            // HashMap has no entry → fall back to start).
            let mut result = level.lvl_text.to_string();
            for deeper in (ilvl + 1)..LEVELS {
                result = result.replace(&format!("%{}", deeper + 1), "");
            }
            for lvl_ref in (0..=ilvl).rev() {
                let token = format!("%{}", lvl_ref + 1);
                if result.contains(&token) {
                    let ref_def = levels.get(&(num_id, lvl_ref));
                    let ref_counter = if lvl_ref == ilvl {
                        current_count
                    } else {
                        counters.values.get(&(list, lvl_ref)).copied().unwrap_or_else(|| {
                            ref_def.map(|d| d.start).unwrap_or(1)
                        })
                    };
                    let ref_style = if level.legal {
                        crate::engine::counter::CounterStyle::Decimal
                    } else {
                        ref_def.map_or(level.counter, |l| l.counter)
                    };
                    result = result.replace(&token, &crate::engine::counter::format(ref_counter, ref_style));
                }
            }
            result.truncate(first_chars(&result, MAX_LABEL).len());
            result
        }
    };

    let (text, symbol_face) = match symbol_font {
        Some(font) => {
            let (text, face) = font.reencode(&text);
            (text, Some(face))
        }
        None => (text, None),
    };

    NumberingMarker {
        suffix_only: level.null_text && text.is_empty(),
        text,
        symbol_face,
        p_pr: level.p_pr.clone(),
        direct: false,
        suffix: level.suffix,
        jc: level.jc,
        // Capture the resolved list identity + live counter for copy.
        num_id,
        ilvl,
        count: current_count,
        fmt: level.format,
        list,
        rpr: level.rpr.clone(),
        picture: level.picture.clone(),
    }
}

/// The font the font plan fetches for `paragraph`'s number: its level's own
/// (§17.9.24), or the substitute face its text needs when that is a symbol
/// font. `None` when the number draws in the paragraph's font.
pub(crate) fn marker_family<'a>(
    paragraph: &ooxml_wml::types::Paragraph,
    levels: &'a HashMap<(i64, i64), NumberingLevelDef>,
    style_ctx: &StyleContext,
) -> Option<&'a str> {
    let (num_id, ilvl, _) = resolve_num_pr(paragraph, levels, style_ctx)?;
    let level = levels.get(&(num_id, ilvl))?;
    let family = level.rpr.family.as_deref()?;
    match SymbolFont::from_family(family) {
        Some(font) => font.reencode(&level.lvl_text).1.family(),
        None => Some(family),
    }
}

/// The shared counter style of a WML number format (§17.18.59), with the
/// `format` attribute of a custom one. Word's custom formats name their
/// first values ("001, 002, 003, ..."); the zero-padded decimals are read,
/// any other custom format is written in decimal (declared). Also declared:
/// the forms with no formatter here (Vietnamese and Hindi counting, Thai
/// counting, Hindi vowels and consonants, Korean legal, Taiwanese digital,
/// Chinese legal simplified) are written in decimal. Letter formats use the
/// Latin alphabet whatever the paragraph's language, as Word does (measured
/// with Russian, Greek and Hebrew).
pub(crate) fn counter_style(format: &STNumberFormat, custom: Option<&str>) -> crate::engine::counter::CounterStyle {
    use crate::engine::counter::CounterStyle as C;
    use STNumberFormat as F;
    match format {
        F::Custom => custom.and_then(padded_decimal).map_or(C::Decimal, C::DecimalPadded),
        F::DecimalZero => C::DecimalPadded(2),
        F::UpperRoman => C::UpperRoman,
        F::LowerRoman => C::LowerRoman,
        F::UpperLetter => C::UpperLetter,
        F::LowerLetter => C::LowerLetter,
        F::Ordinal => C::Ordinal,
        F::CardinalText => C::CardinalText,
        F::OrdinalText => C::OrdinalText,
        F::DollarText => C::DollarText,
        F::Hex => C::Hex,
        F::Chicago => C::Chicago,
        F::NumberInDash => C::NumberInDash,
        F::DecimalEnclosedCircle | F::DecimalEnclosedCircleChinese => C::DecimalEnclosedCircle,
        F::DecimalEnclosedFullstop => C::DecimalEnclosedFullstop,
        F::DecimalEnclosedParen => C::DecimalEnclosedParen,
        F::DecimalFullWidth | F::DecimalFullWidth2 => C::DecimalFullWidth,
        F::IdeographDigital | F::JapaneseDigitalTenThousand => C::IdeographDigital,
        F::JapaneseCounting | F::ChineseCounting | F::ChineseCountingThousand
        | F::TaiwaneseCounting | F::TaiwaneseCountingThousand | F::IdeographLegalTraditional
        | F::JapaneseLegal => C::IdeographCounting,
        F::IdeographTraditional => C::IdeographTraditional,
        F::IdeographZodiac | F::IdeographZodiacTraditional => C::IdeographZodiac,
        F::Aiueo => C::Aiueo,
        F::AiueoFullWidth => C::AiueoFullWidth,
        F::Iroha => C::Iroha,
        F::IrohaFullWidth => C::IrohaFullWidth,
        F::Ganada => C::Ganada,
        F::Chosung => C::Chosung,
        F::KoreanDigital | F::KoreanDigital2 => C::KoreanDigital,
        F::KoreanCounting => C::KoreanCounting,
        F::Hebrew1 => C::Hebrew1,
        F::Hebrew2 => C::Hebrew2,
        F::ArabicAlpha => C::ArabicAlpha,
        F::ArabicAbjad => C::ArabicAbjad,
        F::RussianLower => C::RussianLower,
        F::RussianUpper => C::RussianUpper,
        F::ThaiLetters => C::ThaiLetters,
        F::ThaiNumbers => C::ThaiNumbers,
        F::HindiNumbers => C::HindiNumbers,
        F::None => C::None,
        _ => C::Decimal,
    }
}

/// The width of a custom zero-padded decimal format: "001, 002, 003, ..."
/// is 3. Its first value must be zeros then a 1.
fn padded_decimal(format: &str) -> Option<u8> {
    let first = format.split(',').next()?.trim();
    let zeros = first.strip_suffix('1')?;
    (zeros.bytes().all(|b| b == b'0') && !zeros.is_empty())
        .then(|| u8::try_from(first.len()).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_numeric_and_named_lvl_text_entities() {
        let decoded = |raw| level_text(raw).to_string();
        // §17.9 char references the parser leaves verbatim. A bullet `&#8226;`
        // must become the single • glyph (so it measures ~6px, not the literal
        // 7-char string that would overflow its hanging slot — the overflow trigger).
        assert_eq!(decoded("&#8226;"), "\u{2022}");
        assert_eq!(decoded("&#x2022;"), "\u{2022}");
        assert_eq!(decoded("&#X2022;"), "\u{2022}");
        assert_eq!(decoded("a &amp; b"), "a & b");
        assert_eq!(decoded("%1)"), "%1)"); // no entity, untouched
        // Malformed / unknown refs are preserved verbatim rather than dropped.
        assert_eq!(decoded("R&D"), "R&D");
        assert_eq!(decoded("&unknown;"), "&unknown;");
        assert_eq!(decoded("&#zzz;"), "&#zzz;");
    }

    fn def(fmt: STNumberFormat, text: &str, restart: Option<i64>) -> NumberingLevelDef {
        NumberingLevelDef {
            format: fmt,
            counter: counter_style(&fmt, None),
            lvl_text: level_text(text),
            list: 0,
            start: 1,
            start_override: None,
            p_style: None,
            lvl_restart: restart,
            p_pr: None,
            legal: false,
            jc: MarkerJc::Start,
            null_text: false,
            suffix: STLevelSuffix::Tab,
            rpr: Default::default(),
            picture: None,
        }
    }

    /// 3-level decimal outline (§17.9.11 multi-level + §17.9.6 default restart):
    /// "%1" / "%1.%2" / "%1.%2.%3" must read 1, 1.1, 1.1.1, 1.1.2, 1.2, 2, 2.1 —
    /// each ancestor counter substituted and deeper levels restarting when an
    /// earlier level advances.
    #[test]
    fn multilevel_outline_with_default_restart() {
        let mut levels = HashMap::new();
        levels.insert((1, 0), def(STNumberFormat::Decimal, "%1", None));
        levels.insert((1, 1), def(STNumberFormat::Decimal, "%1.%2", None));
        levels.insert((1, 2), def(STNumberFormat::Decimal, "%1.%2.%3", None));
        let mut c = ListCounters::default();
        let mark = |il, c: &mut ListCounters| {
            resolve_marker_for(1, il, &levels, c).text
        };
        assert_eq!(mark(0, &mut c), "1");
        assert_eq!(mark(1, &mut c), "1.1");
        assert_eq!(mark(2, &mut c), "1.1.1");
        assert_eq!(mark(2, &mut c), "1.1.2");
        assert_eq!(mark(1, &mut c), "1.2");
        assert_eq!(mark(0, &mut c), "2"); // restarts levels 1 and 2
        assert_eq!(mark(1, &mut c), "2.1");
    }

    /// §17.9.26, the three sequences measured in Word: instances of one
    /// abstract list share its counters; a startOverride resets the shared
    /// sequence once, on its instance's first use, and every instance then
    /// continues from it.
    #[test]
    fn instances_share_the_abstract_list_sequence() {
        let on = |list, start_override| NumberingLevelDef {
            list,
            start_override,
            ..def(STNumberFormat::Decimal, "%1", None)
        };
        let mut levels = HashMap::new();
        levels.insert((5, 0), on(4, None));
        levels.insert((6, 0), on(4, Some(1)));
        levels.insert((7, 0), on(2, None));
        levels.insert((8, 0), on(2, None));
        levels.insert((9, 0), on(3, None));
        levels.insert((10, 0), on(3, Some(5)));
        let mut c = ListCounters::default();
        let mut seq = |nums: &[i64]| -> Vec<String> {
            nums.iter().map(|&n| resolve_marker_for(n, 0, &levels, &mut c).text).collect()
        };
        assert_eq!(seq(&[5, 5, 6, 5]), ["1", "2", "1", "2"], "the spec example");
        assert_eq!(seq(&[7, 8, 7]), ["1", "2", "3"], "plain instances continue");
        assert_eq!(seq(&[9, 10, 10, 9]), ["1", "5", "6", "7"], "an override resets once");
    }

    /// §17.9.6 lvlRestart=0 (the spec example): level 2 (lowerRoman) NEVER
    /// restarts, while level 1 (upperLetter, default restart) resets when level
    /// 0 advances → 1) A) i) ii) 2) A) iii).
    #[test]
    fn lvl_restart_zero_never_resets() {
        let mut levels = HashMap::new();
        levels.insert((3, 0), def(STNumberFormat::Decimal, "%1)", None));
        levels.insert((3, 1), def(STNumberFormat::UpperLetter, "%2)", None));
        levels.insert((3, 2), def(STNumberFormat::LowerRoman, "%3)", Some(0)));
        let mut c = ListCounters::default();
        let mark = |il, c: &mut ListCounters| {
            resolve_marker_for(3, il, &levels, c).text
        };
        assert_eq!(mark(0, &mut c), "1)");
        assert_eq!(mark(1, &mut c), "A)");
        assert_eq!(mark(2, &mut c), "i)");
        assert_eq!(mark(2, &mut c), "ii)");
        assert_eq!(mark(0, &mut c), "2)"); // restarts level 1, NOT level 2
        assert_eq!(mark(1, &mut c), "A)");
        assert_eq!(mark(2, &mut c), "iii)"); // continues — never restarts
    }

    /// §17.9.24 — the `MarkerRunOverrides::from_rpr` digest maps the
    /// level rPr's fields exactly: bare toggles, val="0" negation, plain-hex
    /// color kept / "auto" skipped, hAnsi fallback for rFonts, `w:u val="none"`
    /// as an EXPLICIT Some(None-underline), and half-point size halving.
    #[test]
    fn marker_run_overrides_digest() {
        use ooxml_wml::types::{
            CTColor, CTUnderline, Fonts, HpsMeasureElement, OnOffElement, RunProperties,
            STUnderline,
        };

        // bare <w:b/> → Some(true); <w:i w:val="0"/> → Some(false)
        let rpr = RunProperties {
            bold: Some(Box::new(OnOffElement::default())),
            italic: Some(Box::new(OnOffElement { value: Some("0".into()), ..Default::default() })),
            ..Default::default()
        };
        let ov = MarkerRunOverrides::from_rpr(&rpr);
        assert_eq!(ov.bold, Some(true), "bare <w:b/> is an assertion (§17.9.24 direct formatting)");
        assert_eq!(ov.italic, Some(false), "w:val=\"0\" negates");
        assert!(ov.family.is_none() && ov.font_pt.is_none() && ov.color.is_none());
        assert!(ov.underline.is_none() && ov.strikethrough.is_none() && ov.double_strike.is_none());

        // color "auto" (non-hex) skipped; "FF0000" → "#FF0000"
        let color = |v: &str| RunProperties {
            color: Some(Box::new(CTColor {
                value: v.into(),
                theme_color: None,
                theme_tint: None,
                theme_shade: None,
            })),
            ..Default::default()
        };
        assert_eq!(MarkerRunOverrides::from_rpr(&color("auto")).color, None);
        assert_eq!(
            MarkerRunOverrides::from_rpr(&color("FF0000")).color,
            Some("#FF0000".to_string())
        );

        // rFonts hAnsi-only → family from hAnsi (ascii wins when present)
        let rpr = RunProperties {
            fonts: Some(Box::new(Fonts { h_ansi: Some("Wingdings".into()), ..Default::default() })),
            ..Default::default()
        };
        assert_eq!(MarkerRunOverrides::from_rpr(&rpr).family, Some("Wingdings".to_string()));

        // <w:u w:val="none"/> → Some(Underline::None); bare <w:u/> → None
        let underline = |v: Option<STUnderline>| RunProperties {
            underline: Some(Box::new(CTUnderline { value: v, ..Default::default() })),
            ..Default::default()
        };
        assert_eq!(
            MarkerRunOverrides::from_rpr(&underline(Some(STUnderline::None))).underline,
            Some(Underline::None)
        );
        assert_eq!(MarkerRunOverrides::from_rpr(&underline(None)).underline, None);

        // sz "48" half-points → 24pt
        let rpr = RunProperties {
            size: Some(Box::new(HpsMeasureElement { value: "48".into() })),
            ..Default::default()
        };
        assert_eq!(MarkerRunOverrides::from_rpr(&rpr).font_pt, Some(24.0));
    }

    /// An ancestor never yet used must show its start value, not a stale 1, in
    /// "%1.%2" when level 1 is the first paragraph emitted (jumping straight to
    /// a nested item). With ancestor start=3 the marker reads "3.1".
    #[test]
    fn unused_ancestor_uses_its_start() {
        let mut levels = HashMap::new();
        let mut l0 = def(STNumberFormat::Decimal, "%1", None);
        l0.start = 3;
        levels.insert((4, 0), l0);
        levels.insert((4, 1), def(STNumberFormat::Decimal, "%1.%2", None));
        let mut c = ListCounters::default();
        assert_eq!(resolve_marker_for(4, 1, &levels, &mut c).text, "3.1");
    }

    /// A level's text can be of any length and hold its number any number of
    /// times: every paragraph of the list would draw it all.
    #[test]
    fn a_number_is_no_longer_than_its_limit() {
        let long = "x".repeat(1_000);
        assert_eq!(level_text(&long).len(), MAX_LABEL);
        let mut levels = HashMap::new();
        levels.insert((1, 0), NumberingLevelDef { start: 700, ..def(STNumberFormat::UpperLetter, &"%1".repeat(100), None) });
        let mut c = ListCounters::default();
        assert_eq!(resolve_marker_for(1, 0, &levels, &mut c).text, "X".repeat(MAX_LABEL));
    }

    /// A level can start at any number.
    #[test]
    fn a_counter_stops_at_the_last_number() {
        for start in [i64::MAX, i64::MIN] {
            let mut levels = HashMap::new();
            levels.insert((1, 0), NumberingLevelDef { start, start_override: Some(start), ..def(STNumberFormat::Decimal, "%1", None) });
            let mut c = ListCounters::default();
            resolve_marker_for(1, 0, &levels, &mut c);
            assert_eq!(c.values[&(0, 0)], start.max(i64::MIN + 1));
            resolve_marker_for(1, 0, &levels, &mut c);
        }
    }
}
