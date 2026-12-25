//! OMML (Office Math Markup Language) — box-and-glue layout.
//!
//! What a line holds of an equation is ONE flat inline atom, an Item that
//! hit-test treats as a whole: a [`MathBox`] carrying its own
//! width/ascent/descent plus a flat `Vec<MathNode>` of absolutely-positioned
//! glyph and rule primitives (offsets measured from the box origin = its left
//! edge on the text baseline). Nested constructs are flattened at build time — a
//! child box's nodes are re-emitted into the parent with `(dx, dy)` added — so
//! the renderer is a simple two-node walk.
//!
//! The layout covers ALL 20 OMML constructs with real 2D geometry:
//! styled text runs (with the OMML italic-variable convention), super/sub/
//! sub-super scripts, fractions, n-ary operators (∑/∫ with stacked or
//! script-placed limits), stretchy delimiters, radicals (sign + vinculum +
//! degree), matrices (a real grid), equation arrays (rows that line up at their
//! marks; a delimiter around one grows its brackets to the full stack = the
//! binomial), functions (upright name + thin space + argument),
//! accents (overlay glyph centred above the base, no advance), bars
//! (over/under-line rule), group characters (a width-stretched brace above/
//! below), lower/upper limits (a shared over/under stacker), pre-scripts (a
//! script column hugging the LEFT of the base), boxes, border boxes (a line for each
//! edge and strike) and phantoms (hidden, or without some of their sizes).
//! [`layout_element`] matches `MathElement` exhaustively with a real 2D arm for
//! every variant. An argument that holds nothing draws nothing, but for a cell of
//! a matrix (§22.1.2.83).
//!
//! Lines: a `w:br` in a run of a zone ends one ([`layout_math_zone`]). Two zones
//! with none between them share a line (measured in Word), though §22.1.2.77 has
//! each `m:oMath` of a math paragraph start one. A zone wider than its line breaks,
//! as in Word (measured), and does so at an operator ([`may_break`]): it is laid
//! out in the parts that a line can end between ([`layout_lines`]), each an Item
//! for the packers, and those that share a line are made one again when that is
//! placed ([`join_parts`]). So are brackets, a sum and a box that allows it
//! ([`as_object`]). The document says which of the two lines has the operator
//! ([`BreakAt`]). An author can break a zone too, at a run or a box, and have its
//! lines stand below one another at an operator ([`leads`]).
//!
//! Placement: parts are measured by the ink of their glyphs and placed by the
//! constants of the OpenType `MATH` table ([`MathConstants`]), in the size and
//! by the pair of constants their [`Style`] calls for. An argument reaches from
//! the baseline at least.
//!
//! Spacing: what a zone or an argument holds is a [`row`] of atoms, each a
//! character or an object of a class ([`AtomClass`]), and the classes of two
//! neighbours decide the space between them ([`glue`]).
//!
//! Font handling: with the math face (`XITS Math`, fetched on demand) loaded,
//! every math glyph routes through it, letters map onto the Unicode Mathematical
//! Alphanumeric planes, and stretchy glyphs snap to MATH size variants painted
//! from their outlines. Normal text and what that face has no glyph for are in
//! the font Word's own properties name ([`Formatting`]), which give a run and an
//! object's own characters their colour and size too. Without a math face, math
//! renders in the run/body font, placed by the same constants, and stretchy
//! glyphs are PROXIED by enlarging the point size, which distorts width with
//! height. Multi-part glyph assembly (top/ext/bottom pieces) is not implemented.
//! Caladea is metric-compatible with Cambria but is NOT Cambria Math and must not
//! be substituted for the math face.
//!
//! Display equations: an `<m:oMathPara>`, and a bare `<m:oMath>` that is all its
//! paragraph holds ([`is_lone`]). A line that holds only such equations is
//! set as they say and not as its paragraph is ([`Display`]): each
//! `m:oMathPara` by its own `m:jc`, else by the document's [`MathSettings`]. A
//! first line's indent does not move it. Any other equation is part of its line of
//! text ([`join_text`]).

use std::cell::{LazyCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use ooxml_omml::{
    Accent, Bar, BaseAlign, BorderBox, BoxProperties, ColumnAlign, Delimiter, DelimiterShape,
    EquationArray, Fraction, FractionType, Function, GroupChar, LimitLocation, ManualBreak,
    MathElement, MathRun, MathScript, MathStyle, MathZone, Matrix, Nary, Phantom, PreScript,
    Radical, Spacing, SpacingRule, VerticalPosition, WordProperties,
};
use ooxml_wml::ext::{ParagraphExt, RunExt};
use ooxml_wml::types::{Run, RunContent, RunProperties, Text};
use ttf_parser::math::GlyphVariant;
use ttf_parser::GlyphId;
use wasm_bindgen::JsValue;

use crate::engine::fonts::{
    font_metrics, font_slot_class, resolve_font_slot, FaceCache, FontCache, FontSlot, LoadedFont,
    ShapedRun, MATH_FAMILY,
};
use crate::engine::paint::{Painter, RunStyle};
use crate::engine::raw_xml::{raw_attr, raw_children};
use crate::engine::typed_xml::parse_as;
use crate::engine::units::{parse_twips, pt_to_px, twips_to_px};
use crate::wml::linebreak::{text_line, BreakAfter, Item};
use crate::wml::loader::settings_value;
use crate::wml::paragraph::LineAlign;
use crate::wml::render::{paint_run_text, TextOrder};

// ─── Real OpenType math font + MATH table ─────────────────────────────────────

/// A parsed handle onto the loaded math face (`XITS Math`). Holds only the raw
/// bytes + index + upem (no borrowed `ttf_parser::Face`, so it is trivially
/// `Copy`-able through the layout tree); every `MATH`-table read re-parses the
/// face on demand (cheap: a table-directory scan, done a handful of times per
/// equation).
#[derive(Clone, Copy)]
pub(crate) struct MathFace<'a> {
    data: &'a [u8],
    index: u32,
    upem: f64,
}

impl<'a> MathFace<'a> {
    fn from_loaded(font: &'a LoadedFont) -> Self {
        MathFace { data: font.data(), index: font.index(), upem: font.units_per_em() as f64 }
    }

    fn face(&self) -> Option<ttf_parser::Face<'a>> {
        ttf_parser::Face::parse(self.data, self.index).ok()
    }

    /// Its MATH constants, where it has them.
    fn constants(&self) -> Option<MathConstants> {
        let constants = self.face()?.tables().math?.constants?;
        Some(MathConstants::read(&constants, self.upem))
    }

    /// The glyph its cmap gives `ch`.
    fn glyph(&self, ch: char) -> Option<GlyphId> {
        self.face()?.glyph_index(ch)
    }

    /// The smallest MATH size variant of `ch` whose advance ≥ `target_px` (else
    /// the largest available), in the given axis. `ch` itself is one of them.
    fn size_variant(
        &self,
        ch: char,
        target_px: f64,
        vertical: bool,
        font_pt: f64,
    ) -> Option<GlyphId> {
        let face = self.face()?;
        let base = face.glyph_index(ch)?;
        let variants = face.tables().math?.variants?;
        let constructions =
            if vertical { variants.vertical_constructions } else { variants.horizontal_constructions };
        let scale = pt_to_px(font_pt) / self.upem;
        let reaches =
            |v: &GlyphVariant| f64::from(v.advance_measurement) * scale + 0.01 >= target_px;
        let sizes = || constructions.get(base).into_iter().flat_map(|c| c.variants);
        let best = sizes()
            .filter(reaches)
            .min_by_key(|v| v.advance_measurement);
        let best = best.or_else(|| sizes().max_by_key(|v| v.advance_measurement));
        best.map(|v| v.variant_glyph)
    }

    /// Horizontal advance of a glyph id, in px.
    fn advance_px(&self, gid: GlyphId, font_pt: f64) -> f64 {
        self.face()
            .and_then(|f| f.glyph_hor_advance(gid))
            .map(|a| a as f64 * pt_to_px(font_pt) / self.upem)
            .unwrap_or(0.0)
    }

    /// The MATH italic correction of a glyph id, in px.
    fn slant_px(&self, gid: GlyphId, font_pt: f64) -> f64 {
        let table = self.face().and_then(|f| f.tables().math);
        let corrections = table.and_then(|m| m.glyph_info?.italic_corrections);
        let units = corrections.and_then(|c| c.get(gid)).map_or(0, |v| v.value);
        f64::from(units) * pt_to_px(font_pt) / self.upem
    }

    /// Outline `gid` into device-px path segments relative to the glyph pen
    /// origin on the baseline (font y-up flipped to screen y-down). Returns the
    /// segments plus how far they reach above the baseline and below it.
    fn outline(&self, gid: GlyphId, font_pt: f64) -> Option<(Vec<PathSeg>, f64, f64)> {
        let scale = pt_to_px(font_pt) / self.upem;
        let mut b = OutlineToSegs {
            segs: Vec::new(),
            scale,
        };
        let ink = self.face()?.outline_glyph(gid, &mut b)?;
        Some((
            b.segs,
            f64::from(ink.y_max) * scale,
            -f64::from(ink.y_min) * scale,
        ))
    }
}

/// One command of a flattened glyph outline (device px, box-relative). Replayed
/// at paint time through the EXISTING Painter path vocabulary (begin_path/
/// move_to/line_to/quadratic_curve_to/bezier_curve_to/fill) — so it rides the
/// DevicePainter offset wrapper, the NullPainter no-op, and the worker/replay
/// display-list with ZERO new opcodes and no Path2D FFI primitive. This is how a
/// MATH size-variant glyph (which has no cmap entry, so `fill_text` cannot reach
/// it) is painted.
#[derive(Clone)]
pub(crate) enum PathSeg {
    Move(f64, f64),
    Line(f64, f64),
    Quad(f64, f64, f64, f64),
    Cubic(f64, f64, f64, f64, f64, f64),
    Close,
}

/// `ttf_parser::OutlineBuilder` that records scaled + Y-flipped path segments.
struct OutlineToSegs {
    segs: Vec<PathSeg>,
    scale: f64,
}

impl OutlineToSegs {
    fn at(&self, x: f32, y: f32) -> (f64, f64) {
        (f64::from(x) * self.scale, -f64::from(y) * self.scale)
    }
}

impl ttf_parser::OutlineBuilder for OutlineToSegs {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.segs.push(PathSeg::Move(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.segs.push(PathSeg::Line(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let ((cx, cy), (x, y)) = (self.at(x1, y1), self.at(x, y));
        self.segs.push(PathSeg::Quad(cx, cy, x, y));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let ((ax, ay), (bx, by), (x, y)) = (self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        self.segs.push(PathSeg::Cubic(ax, ay, bx, by, x, y));
    }
    fn close(&mut self) {
        self.segs.push(PathSeg::Close);
    }
}

/// How an argument is set: in which of its zone's three sizes, and by which of
/// the paired constants of the font's `MATH` table.
///
/// The three sizes are ECMA-376's (§22.1.2.6 `m:argSz`, which says what each
/// argument's default is). Declared: the rest it leaves open, and it is the
/// OpenType MATH table's model, TeX's.
#[derive(Clone, Copy)]
struct Style {
    size: Size,
    /// By the constants for a display equation. Only an argument at the full
    /// size can be.
    display: bool,
    /// With a superscript raised less, under a bar or in a subscript.
    cramped: bool,
}

#[derive(Clone, Copy)]
enum Size {
    Text,
    Script,
    ScriptScript,
}

impl Style {
    /// The style of a zone: a display equation or one in a line of text.
    fn zone(display: bool) -> Self {
        Style {
            size: Size::Text,
            display,
            cramped: false,
        }
    }

    /// The style of what is under a bar.
    fn cramped(self) -> Self {
        Style {
            cramped: true,
            ..self
        }
    }

    /// The style of a superscript or an upper limit. The smallest size has no
    /// smaller one.
    fn sup(self) -> Self {
        let size = match self.size {
            Size::Text => Size::Script,
            Size::Script | Size::ScriptScript => Size::ScriptScript,
        };
        Style {
            size,
            display: false,
            ..self
        }
    }

    /// The style of a subscript or a lower limit.
    fn sub(self) -> Self {
        self.sup().cramped()
    }

    /// The style of the parts of a fraction that are as large as it is.
    fn part(self) -> Self {
        Style {
            display: false,
            ..self
        }
    }
}

/// The formatting of a paragraph's equations by Word's own properties, as they
/// come in their `w:rPr`.
///
/// Declared: of a run in the math face only the colour and the size count, for
/// its `m:rPr` says which letters it is set in. Normal text is bold and slanted by
/// them too. A highlight, a border and a line under or through a run are not
/// drawn, and none is raised or made a script.
pub(crate) struct Formatting<'a> {
    fc: &'a FontCache,
    /// The style of a run through the styles of its paragraph.
    resolve: &'a dyn Fn(&Run) -> RunStyle,
    /// Of text that has none of its own.
    pub(crate) text: Rc<RunStyle>,
    /// The last one asked for: a run that a break or a mark cuts asks for each
    /// of its parts.
    last: RefCell<Option<(WordProperties, Rc<RunStyle>)>>,
}

impl<'a> Formatting<'a> {
    pub(crate) fn new(fc: &'a FontCache, resolve: &'a dyn Fn(&Run) -> RunStyle) -> Self {
        Formatting {
            fc,
            resolve,
            text: Rc::new(resolve(&Run::default())),
            last: RefCell::new(None),
        }
    }

    fn of(&self, word: Option<&WordProperties>) -> Rc<RunStyle> {
        let Some(word) = word else {
            return self.text.clone();
        };
        let mut last = self.last.borrow_mut();
        match &*last {
            Some((asked, style)) if Arc::ptr_eq(asked, word) => style.clone(),
            _ => {
                let mut run = word_run(Some(word), String::new());
                if let Some(pr) = &mut run.r_pr {
                    pr.vert_align = None;
                }
                let mut style = (self.resolve)(&run);
                let fonts = run.r_pr.and_then(|pr| pr.fonts);
                let named = fonts.and_then(|f| f.ascii);
                let math = named.is_some_and(|f| f.eq_ignore_ascii_case("Cambria Math"));
                if math && self.fc.math_face().is_some() {
                    style.family = MATH_FAMILY.to_string();
                }
                let style = Rc::new(style);
                *last = Some((word.clone(), style.clone()));
                style
            }
        }
    }
}

/// `text` as a run of its paragraph, formatted by `word`. One that is damaged
/// formats nothing.
fn word_run(word: Option<&WordProperties>, text: String) -> Run {
    let text = Text {
        text: Some(text),
        ..Default::default()
    };
    let r_pr = word.and_then(|word| parse_as::<RunProperties>(word));
    Run {
        r_pr: r_pr.map(Box::new),
        run_content: vec![RunContent::T(Box::new(text))],
        ..Default::default()
    }
}

/// What formats `el`: a run its `w:rPr`, if it has one, and an object that draws
/// characters or lines itself their `m:ctrlPr`. One without it is formatted, and
/// any other object is as large, as the first character it holds (§22.1.2.23).
/// `None` where it holds none.
fn formatting(el: &MathElement) -> Option<Option<&WordProperties>> {
    let own = match el {
        MathElement::Run(r) if r.text.is_empty() => return None,
        MathElement::Run(r) => return Some(r.word_properties.as_ref()),
        MathElement::Fraction(_)
        | MathElement::Radical(_)
        | MathElement::Nary(_)
        | MathElement::Delimiter(_)
        | MathElement::Matrix(_)
        | MathElement::Accent(_)
        | MathElement::Bar(_)
        | MathElement::BorderBox(_)
        | MathElement::GroupChar(_) => el.control(),
        _ => None,
    };
    let held = || el.arguments().into_iter().find_map(|z| first(&z.elements));
    own.map(Some).or_else(held)
}

/// The formatting of the first character in `elements`.
fn first(elements: &[MathElement]) -> Option<Option<&WordProperties>> {
    elements.iter().find_map(formatting)
}

/// What the layout of one zone reads: the formatting of what is laid out, the
/// constants of the math face, and that face's variants, outlines and cmap.
#[derive(Clone)]
pub(crate) struct MathContext<'z, 'a> {
    fc: &'a FontCache,
    /// The zone's shaping scope. Math measures glyph-at-a-time, so
    /// without this every single math glyph re-parsed a whole OpenType face.
    faces: &'z FaceCache<'a>,
    /// The zone's letters: in the math face, or in the body font where none is
    /// loaded.
    letters: &'z RunStyle,
    consts: &'z MathConstants,
    face: Option<MathFace<'a>>,
    settings: MathSettings,
    formatting: &'z Formatting<'a>,
    /// That of the run, the object or the row that is laid out.
    own: Rc<RunStyle>,
}

/// The math face with its constants, if there is one. A face with no MATH table
/// (a subset that stripped it) is no math face: the zone degrades and nothing
/// blanks.
fn math_face(fc: &FontCache) -> (Option<MathFace<'_>>, MathConstants) {
    let loaded = fc.math_face().map(MathFace::from_loaded);
    match loaded.and_then(|f| Some((f, f.constants()?))) {
        Some((face, consts)) => (Some(face), consts),
        None => (None, MathConstants::PROXY),
    }
}

impl MathContext<'_, '_> {
    /// This one for what `word` formats, or the text of the paragraph.
    fn formatted(&self, word: Option<&WordProperties>) -> Self {
        MathContext {
            own: self.formatting.of(word),
            ..self.clone()
        }
    }

    /// The colour of what is laid out, `None` where that is automatic.
    fn color(&self) -> Option<String> {
        (!self.own.auto_color).then(|| self.own.color.clone())
    }

    /// The style of what a fraction in `style` holds over and under its bar.
    fn stacked_part(&self, style: Style) -> Style {
        match style.size {
            Size::Text if self.settings.small_fractions => style.sup(),
            _ => style.part(),
        }
    }

    /// The font size of `style`, in points.
    fn pt(&self, style: Style) -> f64 {
        self.own.font_pt
            * match style.size {
                Size::Text => 1.0,
                Size::Script => self.consts.script_percent,
                Size::ScriptScript => self.consts.script_script_percent,
            }
    }

    /// The same in px. The constants count in it.
    fn em(&self, style: Style) -> f64 {
        pt_to_px(self.pt(style))
    }

    /// How far the math axis is above the baseline: the line a fraction's bar
    /// is on and what stretches is centred on.
    fn axis(&self, style: Style) -> f64 {
        self.consts.axis_height * self.em(style)
    }

    /// The letters of `style`.
    fn run(&self, style: Style) -> RunStyle {
        RunStyle {
            font_pt: self.pt(style),
            color: self.own.color.clone(),
            auto_color: self.own.auto_color,
            ..self.letters.clone()
        }
    }

    /// Those of `text`, set in the font Word's properties name for it, of the
    /// four that is `slot` (§17.3.2.26).
    fn text_run(&self, slot: FontSlot, text: &str, style: Style) -> RunStyle {
        RunStyle {
            font_pt: self.pt(style),
            family: self.text_family(slot).to_string(),
            glyph_features: self.own.glyph_features.for_text(text),
            ..(*self.own).clone()
        }
    }

    fn text_family(&self, slot: FontSlot) -> &str {
        match slot {
            FontSlot::EastAsia => &self.own.family_east_asia,
            FontSlot::ComplexScript => &self.own.family_complex,
            FontSlot::Ascii | FontSlot::HighAnsi => &self.own.family,
        }
    }

    /// How tall a glyph centred on the axis has to be for `content`: nine tenths
    /// of what it takes to reach past it both ways, as in TeX, so that a letter's
    /// descender does not call for a larger one.
    fn cover(&self, content: &MathBox, style: Style) -> f64 {
        let axis = self.axis(style);
        0.901 * 2.0 * (content.ascent - axis).max(content.descent + axis)
    }

    /// `ch` as tall as `target`, or taller where the font has no such size, and
    /// centred on the axis.
    fn vstretch(&self, ch: &str, target: f64, style: Style) -> MathBox {
        self.stretch(ch, target, true, style)
            .centred(self.axis(style))
    }

    /// `ch` as wide as `target`, likewise.
    fn hstretch(&self, ch: &str, target: f64, style: Style) -> MathBox {
        self.stretch(ch, target, false, style)
    }

    /// `ch` in the smallest size its font has that reaches `target`. Declared:
    /// where none does, the largest is set in larger type, three times or, for
    /// a width, four times at most. That makes its strokes thicker too; a font
    /// builds such a glyph of parts, which is not done yet.
    fn stretch(&self, ch: &str, target: f64, vertical: bool, style: Style) -> MathBox {
        let pt = self.pt(style);
        let variant = self.face.zip(ch.chars().next()).and_then(|(face, c)| {
            let gid = face.size_variant(c, target, vertical, pt)?;
            Some((face, gid, face.glyph(c) == Some(gid)))
        });
        let run = self.run(style);
        let size = |b: &MathBox| {
            if vertical {
                b.ascent + b.descent
            } else {
                b.width
            }
        };
        let plain = size(&glyph_box(ch, &run, self)).max(1.0);
        let set = |font_pt: f64| {
            let run = RunStyle {
                font_pt,
                ..run.clone()
            };
            let slant = variant.map_or(0.0, |(face, gid, _)| face.slant_px(gid, font_pt));
            let other = variant.filter(|(_, _, itself)| !itself);
            let outline =
                other.and_then(|(face, gid, _)| Some((face, gid, face.outline(gid, font_pt)?)));
            let Some((face, gid, (segs, ascent, descent))) = outline else {
                return MathBox {
                    slant,
                    ..glyph_box(ch, &run, self)
                };
            };
            let mut out = MathBox {
                width: face.advance_px(gid, font_pt),
                ascent,
                descent,
                slant,
                ..MathBox::empty()
            };
            out.nodes.push(MathNode::GlyphOutline {
                dx: 0.0,
                dy: 0.0,
                ch: ch.to_string(),
                pt_equiv: pt * (size(&out) / plain).max(1.0),
                color: self.color(),
                segs,
            });
            out
        };
        let out = set(pt);
        let short = target / size(&out);
        if short.is_finite() && short > 1.0 {
            return set(pt * short.min(if vertical { 3.0 } else { 4.0 }));
        }
        out
    }
}

/// The constants of the OpenType `MATH` table that the layout reads, each under
/// the name it has there, in ems.
macro_rules! math_constants {
    ($($name:ident: $proxy:literal,)*) => {
        #[derive(Clone, Copy)]
        struct MathConstants {
            $($name: f64,)*
            display_operator_min_height: f64,
            /// The two smaller sizes, as parts of the full one.
            script_percent: f64,
            script_script_percent: f64,
            /// A part of the height of the radical sign.
            radical_degree_bottom_raise: f64,
        }

        impl MathConstants {
            /// For a zone set in the body font. They are those of the math
            /// face, so an equation keeps its shape without it.
            const PROXY: Self = MathConstants {
                $($name: $proxy,)*
                display_operator_min_height: 1.45,
                script_percent: 0.75,
                script_script_percent: 0.60,
                radical_degree_bottom_raise: 0.70,
            };

            fn read(c: &ttf_parser::math::Constants, upem: f64) -> Self {
                let percent = |v: i16| f64::from(v) / 100.0;
                MathConstants {
                    $($name: f64::from(c.$name().value) / upem,)*
                    display_operator_min_height: f64::from(c.display_operator_min_height()) / upem,
                    script_percent: percent(c.script_percent_scale_down()),
                    script_script_percent: percent(c.script_script_percent_scale_down()),
                    radical_degree_bottom_raise: percent(c.radical_degree_bottom_raise_percent()),
                }
            }
        }
    };
}

math_constants! {
    axis_height: 0.25,
    math_leading: 0.15,
    space_after_script: 0.041,
    superscript_shift_up: 0.4,
    superscript_shift_up_cramped: 0.275,
    superscript_bottom_min: 0.125,
    superscript_baseline_drop_max: 0.375,
    superscript_bottom_max_with_subscript: 0.4,
    subscript_shift_down: 0.25,
    subscript_top_max: 0.4,
    subscript_baseline_drop_min: 0.05,
    sub_superscript_gap_min: 0.264,
    upper_limit_gap_min: 0.15,
    upper_limit_baseline_rise_min: 0.3,
    lower_limit_gap_min: 0.15,
    lower_limit_baseline_drop_min: 0.6,
    stretch_stack_top_shift_up: 0.3,
    stretch_stack_bottom_shift_down: 0.6,
    stretch_stack_gap_above_min: 0.15,
    stretch_stack_gap_below_min: 0.15,
    stack_top_shift_up: 0.48,
    stack_top_display_style_shift_up: 0.58,
    stack_bottom_shift_down: 0.8,
    stack_bottom_display_style_shift_down: 0.9,
    stack_gap_min: 0.198,
    stack_display_style_gap_min: 0.462,
    fraction_numerator_shift_up: 0.48,
    fraction_numerator_display_style_shift_up: 0.58,
    fraction_denominator_shift_down: 0.48,
    fraction_denominator_display_style_shift_down: 0.7,
    fraction_numerator_gap_min: 0.066,
    fraction_num_display_style_gap_min: 0.198,
    fraction_denominator_gap_min: 0.066,
    fraction_denom_display_style_gap_min: 0.198,
    fraction_rule_thickness: 0.066,
    skewed_fraction_horizontal_gap: 0.3,
    skewed_fraction_vertical_gap: 0.066,
    overbar_vertical_gap: 0.198,
    overbar_rule_thickness: 0.066,
    overbar_extra_ascender: 0.066,
    underbar_vertical_gap: 0.198,
    underbar_rule_thickness: 0.066,
    underbar_extra_descender: 0.066,
    radical_vertical_gap: 0.082,
    radical_display_style_vertical_gap: 0.186,
    radical_rule_thickness: 0.066,
    radical_extra_ascender: 0.066,
    radical_kern_before_degree: 0.277,
    radical_kern_after_degree: -0.555,
}

// ─── math alphabets (Unicode Mathematical Alphanumeric Symbols) ───────────────

/// The alphabet plane a run selects (m:scr × m:sty). Resolved per group in
/// [`layout_run`] and applied per character by [`math_alpha_pure`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MathPlane {
    /// Serif upright — identity for letters (the ASCII glyph).
    Normal,
    /// Serif math-italic (the OMML default for a single-letter variable).
    Italic,
    Bold,
    BoldItalic,
    Script,
    BoldScript,
    Fraktur,
    BoldFraktur,
    DoubleStruck,
    SansSerif,
    SansBold,
    SansItalic,
    SansBoldItalic,
    Monospace,
}

/// Map a Latin or Greek letter or a digit to its Unicode Mathematical
/// Alphanumeric Symbols code point for `plane`, honoring the reserved
/// letterlike-symbol holes. PURE: no cmap guard (the caller applies the tofu
/// guard). A character the plane does not have is returned unchanged.
pub(crate) fn math_alpha_pure(ch: char, plane: MathPlane) -> char {
    use MathPlane::*;
    // Uppercase / lowercase / digit plane bases.
    let (upper, lower, digit): (u32, u32, Option<u32>) = match plane {
        Normal => return ch, // identity
        Italic => (0x1D434, 0x1D44E, None),
        Bold => (0x1D400, 0x1D41A, Some(0x1D7CE)),
        BoldItalic => (0x1D468, 0x1D482, None),
        Script => (0x1D49C, 0x1D4B6, None),
        BoldScript => (0x1D4D0, 0x1D4EA, Some(0x1D7CE)),
        Fraktur => (0x1D504, 0x1D51E, None),
        BoldFraktur => (0x1D56C, 0x1D586, Some(0x1D7CE)),
        DoubleStruck => (0x1D538, 0x1D552, Some(0x1D7D8)),
        SansSerif => (0x1D5A0, 0x1D5BA, Some(0x1D7E2)),
        SansBold => (0x1D5D4, 0x1D5EE, Some(0x1D7EC)),
        SansItalic => (0x1D608, 0x1D622, None),
        SansBoldItalic => (0x1D63C, 0x1D656, None),
        Monospace => (0x1D670, 0x1D68A, Some(0x1D7F6)),
    };
    if let Some(at) = greek_place(ch) {
        let first = match plane {
            Bold => 0x1D6A8,
            Italic => 0x1D6E2,
            BoldItalic => 0x1D71C,
            SansBold => 0x1D756,
            SansBoldItalic => 0x1D790,
            _ => return ch,
        };
        return char::from_u32(first + at).unwrap_or(ch);
    }
    // Reserved letterlike-symbol holes (a slot in the 1D4xx block is RESERVED and
    // the real glyph lives in the Letterlike Symbols block).
    if let Some(h) = alpha_hole(ch, plane) {
        return char::from_u32(h).unwrap_or(ch);
    }
    let mapped = if ch.is_ascii_uppercase() {
        upper + (ch as u32 - 'A' as u32)
    } else if ch.is_ascii_lowercase() {
        lower + (ch as u32 - 'a' as u32)
    } else if ch.is_ascii_digit() {
        match digit {
            Some(d) => d + (ch as u32 - '0' as u32),
            None => return ch, // digits stay upright unless a digit-plane is set
        }
    } else {
        return ch; // operators, punctuation, letters of other scripts
    };
    char::from_u32(mapped).unwrap_or(ch)
}

/// The place of a Greek letter, the nabla or the partial differential in each
/// of the styled Greek alphabets, which all run in one order: the capitals, the
/// nabla, the small letters, the partial differential, the variant forms.
fn greek_place(ch: char) -> Option<u32> {
    Some(match ch as u32 {
        c @ (0x0391..=0x03A1 | 0x03A3..=0x03A9) => c - 0x0391,
        0x03F4 => 17,
        0x2207 => 25,
        c @ 0x03B1..=0x03C9 => c - 0x03B1 + 26,
        0x2202 => 51,
        0x03F5 => 52,
        0x03D1 => 53,
        0x03F0 => 54,
        0x03D5 => 55,
        0x03F1 => 56,
        0x03D6 => 57,
        _ => return None,
    })
}

/// The Letterlike-Symbols overrides for the reserved 1D4xx slots. The bold and
/// the sans-serif alphabets have none.
fn alpha_hole(ch: char, plane: MathPlane) -> Option<u32> {
    use MathPlane::*;
    match plane {
        Italic => match ch {
            'h' => Some(0x210E), // Planck constant (reserved math-italic h)
            _ => None,
        },
        Script => match ch {
            'B' => Some(0x212C), 'E' => Some(0x2130), 'F' => Some(0x2131), 'H' => Some(0x210B),
            'I' => Some(0x2110), 'L' => Some(0x2112), 'M' => Some(0x2133), 'R' => Some(0x211B),
            'e' => Some(0x212F), 'g' => Some(0x210A), 'o' => Some(0x2134),
            _ => None,
        },
        Fraktur => match ch {
            'C' => Some(0x212D), 'H' => Some(0x210C), 'I' => Some(0x2111), 'R' => Some(0x211C),
            'Z' => Some(0x2128),
            _ => None,
        },
        DoubleStruck => match ch {
            'C' => Some(0x2102), 'H' => Some(0x210D), 'N' => Some(0x2115), 'P' => Some(0x2119),
            'Q' => Some(0x211A), 'R' => Some(0x211D), 'Z' => Some(0x2124),
            _ => None,
        },
        _ => None,
    }
}

/// One laid-out piece of an equation (see module docs). All offsets in CSS px.
#[derive(Clone)]
pub(crate) struct MathBox {
    /// Total advance width of the atom.
    pub(crate) width: f64,
    /// Height above the atom's baseline.
    pub(crate) ascent: f64,
    /// Depth below the atom's baseline.
    pub(crate) descent: f64,
    /// Flattened primitives, positioned relative to the box origin
    /// (left edge, baseline).
    pub(crate) nodes: Vec<MathNode>,
    /// How much of the width its last character leans over: the MATH italic
    /// correction. 0 for one that stands upright.
    pub(crate) slant: f64,
    /// The size of the largest letters that stand on its baseline, in points, and of
    /// a line of an equation at least that of its paragraph's text.
    pub(crate) letters: f64,
    /// What it is to the box before it and to the one after it ([`row`]).
    pub(crate) first: AtomClass,
    pub(crate) last: AtomClass,
    /// How a line of its own is set that starts with it, if it is a part of a
    /// display equation and not of one in a line of text.
    pub(crate) display: Option<Display>,
    /// How an array spreads that is to be as wide as its line (`m:maxDist`,
    /// §22.1.2.63): of the room to spare, what part the nodes from one on, up to
    /// the next here, move by.
    pub(crate) spread: Vec<(usize, f64)>,
    /// What is between it and the next part of its equation, where a line can end
    /// between the two. `None` where nothing follows it there.
    pub(crate) seam: Option<Seam>,
    /// The plus sign that stands for the minus it starts with, where one that an
    /// equation breaks at can be the other (§22.1.2.17).
    pub(crate) plus: Option<Box<MathBox>>,
}

/// A place in an equation where a line can end ([`may_break`]).
#[derive(Clone)]
pub(crate) struct Seam {
    /// The space there, px.
    gap: f64,
    /// The operator that a line that ends there has at its end, where that is to be
    /// on both lines ([`BreakAt::Repeat`]).
    again: Option<Box<MathBox>>,
    pub(crate) rank: Rank,
}

/// How good a place to end a line at an operator is: the least is the best. One in
/// fewer brackets and sums is better than one in more, and of two in as many the one
/// that binds less.
///
/// Measured in Word: an equals sign or an arrow is better than a plus, a plus than a
/// times sign or a slash, and a plus outside `m:d` than one in it. Brackets that are
/// typed count for nothing. Declared: every other pair. So an operator outside is
/// better than any inside, what an `m:nary` stands before is as in an `m:d`, and a
/// times sign is as good as a slash.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Rank {
    depth: u8,
    binds: Binds,
}

/// How closely an operator binds the terms beside it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binds {
    Relation,
    Sum,
    Product,
}

/// A single flattened math primitive.
///
/// The `Glyph` variant is intentionally the larger one (it carries the shaped
/// run + style). A math atom holds only a handful of nodes, so the size skew is
/// immaterial; boxing the payload would obscure the `shifted` flatten path for
/// no measurable win.
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum MathNode {
    /// A shaped (or estimated) glyph run at `(dx, dy)` from the box origin;
    /// `dy` is the baseline offset (negative = raised, positive = lowered).
    Glyph {
        dx: f64,
        dy: f64,
        style: RunStyle,
        text: String,
        shaped: Option<ShapedRun>,
    },
    /// A filled horizontal bar (fraction rule), painted as a crisp rect. A
    /// `color` of `None` is automatic, here and below.
    Rule {
        x: f64,
        y: f64,
        w: f64,
        thickness: f64,
        color: Option<String>,
    },
    /// A filled vertical bar (border-box left/right edge), painted as a crisp
    /// rect. The vertical companion to [`MathNode::Rule`]: `x`/`y` is the top of
    /// the stroke centre-line, `height` runs downward. Needed because a wide-thin
    /// horizontal `Rule` cannot express a vertical edge.
    VRule {
        x: f64,
        y: f64,
        thickness: f64,
        height: f64,
        color: Option<String>,
    },
    /// A MATH size-variant glyph painted by its OUTLINE, because a
    /// variant glyph has no cmap entry so `fill_text` cannot reach it. `segs` are
    /// device-px path commands relative to the glyph origin `(dx, dy)`; `ch` and
    /// `pt_equiv` are carried only for the geometry snapshot / introspection (the
    /// source char and a synthetic grown point size). Replayed through the
    /// existing Painter path vocabulary — no new opcode, no Path2D FFI.
    GlyphOutline {
        dx: f64,
        dy: f64,
        ch: String,
        pt_equiv: f64,
        color: Option<String>,
        segs: Vec<PathSeg>,
    },
}

impl MathNode {
    /// Re-seat this node by `(dx, dy)` when flattening a child box into a parent.
    fn shifted(self, dx: f64, dy: f64) -> MathNode {
        match self {
            MathNode::Glyph { dx: x, dy: y, style, text, shaped } => MathNode::Glyph {
                dx: x + dx,
                dy: y + dy,
                style,
                text,
                shaped,
            },
            MathNode::Rule {
                x,
                y,
                w,
                thickness,
                color,
            } => MathNode::Rule {
                x: x + dx,
                y: y + dy,
                w,
                thickness,
                color,
            },
            MathNode::VRule {
                x,
                y,
                thickness,
                height,
                color,
            } => MathNode::VRule {
                x: x + dx,
                y: y + dy,
                thickness,
                height,
                color,
            },
            MathNode::GlyphOutline { dx: x, dy: y, ch, pt_equiv, color, segs } => {
                MathNode::GlyphOutline { dx: x + dx, dy: y + dy, ch, pt_equiv, color, segs }
            }
        }
    }
}

impl MathBox {
    fn empty() -> Self {
        MathBox {
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            nodes: Vec::new(),
            slant: 0.0,
            letters: 0.0,
            first: AtomClass::Ord,
            last: AtomClass::Ord,
            display: None,
            spread: Vec::new(),
            seam: None,
            plus: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.width == 0.0 && self.ascent + self.descent == 0.0
    }

    /// An empty box that is to those beside it what this one is.
    fn ends(&self) -> Self {
        MathBox {
            first: self.first,
            last: self.last,
            ..MathBox::empty()
        }
    }

    /// This box as one atom of `class`.
    fn of(self, class: AtomClass) -> Self {
        MathBox {
            first: class,
            last: class,
            ..self
        }
    }

    /// Is this a line of letters, with nothing raised, lowered or drawn?
    fn is_text(&self) -> bool {
        self.nodes
            .iter()
            .all(|n| matches!(n, MathNode::Glyph { dy, .. } if *dy == 0.0))
    }

    /// Take `child` in at `(dx, dy)`, and reach as far as it does. An empty one
    /// is nowhere.
    fn absorb(&mut self, child: MathBox, dx: f64, dy: f64) {
        if child.is_empty() {
            return;
        }
        self.width = self.width.max(dx + child.width);
        self.ascent = self.ascent.max(child.ascent - dy);
        self.descent = self.descent.max(child.descent + dy);
        if dy == 0.0 {
            self.letters = self.letters.max(child.letters);
        }
        self.nodes
            .extend(child.nodes.into_iter().map(|n| n.shifted(dx, dy)));
    }

    /// The space after it where another part of its equation follows, px.
    pub(crate) fn gap(&self) -> f64 {
        self.seam.as_ref().map_or(0.0, |seam| seam.gap)
    }

    /// How wide it is if a line ends in it.
    pub(crate) fn width_at_end(&self) -> f64 {
        let again = self.seam.as_ref().and_then(|seam| seam.again.as_ref());
        again.map_or(self.width, |operator| {
            self.width + self.gap() + operator.width
        })
    }

    /// Whether another part of its equation follows.
    pub(crate) fn goes_on(&self) -> bool {
        self.seam.is_some()
    }

    /// Take in `part`, the next one of its equation.
    fn append(&mut self, mut part: MathBox) {
        (self.last, self.slant) = (part.last, part.slant);
        let at = self.width + self.gap();
        self.seam = part.seam.take();
        self.absorb(part, at, 0.0);
    }

    /// End its line after it, with `operator` there if it has one, `gap` away.
    fn close(&mut self, operator: Option<Box<MathBox>>, gap: f64) {
        if let Some(operator) = operator {
            self.absorb(*operator, self.width + gap, 0.0);
        }
    }

    /// Make it all that its line holds of its equation.
    fn end_line(&mut self) {
        if let Some(seam) = self.seam.take() {
            self.close(seam.again, seam.gap);
        }
        if let Some(plus) = self.plus.take() {
            self.nodes.splice(..1, plus.nodes);
        }
    }

    /// Move the nodes from one on, up to the next in `by`, by so many times
    /// `unit` to the right.
    fn shift(&mut self, by: &[(usize, f64)], unit: f64) {
        let mut by = by.iter().peekable();
        let mut dx = 0.0;
        let nodes = std::mem::take(&mut self.nodes).into_iter().enumerate();
        let shifted = nodes.map(|(i, node)| {
            while let Some((_, times)) = by.next_if(|(first, _)| *first <= i) {
                dx = times * unit;
            }
            node.shifted(dx, 0.0)
        });
        self.nodes = shifted.collect();
    }

    /// Draw a horizontal rule with the middle of its stroke at `y`, likewise.
    fn rule(&mut self, x: f64, y: f64, w: f64, thickness: f64, ctx: &MathContext) {
        let (half, color) = (thickness / 2.0, ctx.color());
        let nodes = vec![MathNode::Rule {
            x,
            y,
            w,
            thickness,
            color,
        }];
        let (ascent, descent) = (half - y, y + half);
        let rule = MathBox {
            width: x + w,
            ascent,
            descent,
            nodes,
            ..MathBox::empty()
        };
        self.absorb(rule, 0.0, 0.0);
    }

    /// This box moved up or down until its middle is `axis` above the baseline.
    fn centred(self, axis: f64) -> MathBox {
        let dy = (self.ascent - self.descent) / 2.0 - axis;
        self.moved(dy)
    }

    /// This box moved down by `dy`.
    fn moved(self, dy: f64) -> MathBox {
        let mut out = MathBox {
            slant: self.slant,
            ..self.ends()
        };
        out.absorb(self, 0.0, dy);
        out
    }

    /// This box in the middle of `width`.
    fn widened(self, width: f64) -> MathBox {
        let mut out = MathBox::empty();
        let dx = (width - self.width) / 2.0;
        out.absorb(self, dx, 0.0);
        out.width = width;
        out
    }

    /// This box with `mark` centred over it or under it, `dy` lower than it is
    /// by itself. The mark takes no width of its own.
    fn marked(mut self, mark: MathBox, dy: f64) -> MathBox {
        let width = self.width;
        let dx = (width - mark.width) / 2.0;
        self.absorb(mark, dx, dy);
        self.width = width;
        self
    }
}

// ─── settings and justification ──────────────────────────────────────────────

/// What the document's `m:mathPr` (§22.1.2.62) sets for all its equations.
/// Declared: the space it asks for around math paragraphs and between their
/// equations is not read (§22.1.2.48, §22.1.2.50, §22.1.2.85, §22.1.2.86).
#[derive(Clone, Copy)]
pub(crate) struct MathSettings {
    /// How a display equation is justified that does not say itself
    /// (§22.1.2.25 `m:defJc`). `None` where the document turns its math
    /// settings off (§22.1.2.30 `m:dispDef`): then its paragraph's `w:jc` is
    /// how.
    display_jc: Option<Jc>,
    /// Whether the fractions of a display equation have their parts at the size
    /// of a script (§22.1.2.98 `m:smallFrac`).
    small_fractions: bool,
    /// Whether the limits of an integral in a display equation stand over and
    /// under it, where it does not say itself (§22.1.2.49 `m:intLim`), and
    /// those of any other operator (§22.1.2.71 `m:naryLim`).
    integral_limits_over: bool,
    nary_limits_over: bool,
    /// Where the operator is that an equation breaks at.
    break_at: BreakAt,
    /// How far from the left edge a line of a display equation starts that is
    /// broken off the one before it, px (§22.1.2.120 `m:wrapIndent`), where it has
    /// the room for that ([`MOST_INDENTED`]). `None` where it stands at the right
    /// edge (§22.1.2.121 `m:wrapRight`).
    wrap_indent: Option<f64>,
    /// How far in from the edges of its paragraph a display equation has its own, at
    /// the left (§22.1.2.59 `m:lMargin`) and at the right (§22.1.2.90 `m:rMargin`),
    /// px.
    margins: (f64, f64),
}

impl MathSettings {
    /// The settings of a document that names none.
    pub(crate) const DEFAULT: Self = Self {
        display_jc: Some(Jc::CenterGroup),
        small_fractions: false,
        integral_limits_over: false,
        nary_limits_over: true,
        break_at: BreakAt::Before,
        wrap_indent: Some(Self::INCH),
        margins: (0.0, 0.0),
    };

    /// What a measure with no value is, px.
    const INCH: f64 = 96.0;

    pub(crate) fn from_settings(settings_xml: &str) -> Self {
        let on = |name| {
            let value = settings_value(settings_xml, name);
            value.map(|v| v.as_deref().is_none_or(crate::on_off))
        };
        let value = |name| settings_value(settings_xml, name).flatten();
        let is = |name, other: &str| value(name).as_deref() == Some(other);
        let special = on("dispDef").unwrap_or(true);
        // With `other` where the document does not name it.
        let px = |name, other: f64| match settings_value(settings_xml, name) {
            Some(Some(twips)) => parse_twips(&twips).map_or(other, |t| twips_to_px(t.max(0))),
            Some(None) => Self::INCH,
            None => other,
        };
        Self {
            display_jc: special.then(|| Jc::parse(value("defJc").as_deref())),
            small_fractions: on("smallFrac").unwrap_or(false),
            integral_limits_over: is("intLim", "undOvr"),
            nary_limits_over: !is("naryLim", "subSup"),
            break_at: match value("brkBin").as_deref() {
                Some("after") => BreakAt::After,
                Some("repeat") => BreakAt::Repeat {
                    plus_ends: is("brkBinSub", "+-"),
                    plus_starts: is("brkBinSub", "-+"),
                },
                _ => BreakAt::Before,
            },
            wrap_indent: (!on("wrapRight").unwrap_or(false)).then(|| px("wrapIndent", Self::INCH)),
            margins: match special {
                true => (px("lMargin", 0.0), px("rMargin", 0.0)),
                false => (0.0, 0.0),
            },
        }
    }

    /// How a line of a display equation is set that is broken off one set as
    /// `first`: likewise where the document turns its math settings off.
    fn broken_off(&self, first: Display) -> Display {
        let (align, block, indent) = match (self.display_jc, self.wrap_indent) {
            (None, _) => (first.align, first.block, 0.0),
            (_, Some(indent)) => (Some(LineAlign::Left), 0.0, indent),
            (_, None) => (Some(LineAlign::Right), 0.0, 0.0),
        };
        Display {
            align,
            block,
            lead: 0.0,
            indent,
            ..first
        }
    }
}

/// Where the operator is that an equation breaks at (§22.1.2.16 `m:brkBin`). That is
/// so of a relation too (measured in Word), though the clause names binary operators
/// alone. Declared: and of a slash.
#[derive(Clone, Copy, PartialEq)]
enum BreakAt {
    /// At the start of the next line.
    Before,
    /// At the end of the line. Declared: one that an author broke an equation
    /// before starts the next line all the same, where the file has the break.
    After,
    /// At both. There a minus is a plus at the end of the line, or at the start of
    /// the next, where the document says so (§22.1.2.17 `m:brkBinSub`).
    Repeat { plus_ends: bool, plus_starts: bool },
}

/// How a math paragraph is justified (§22.1.3.7 `ST_Jc`), its edges physical.
#[derive(Clone, Copy, PartialEq)]
enum Jc {
    Left,
    Right,
    /// Each of its lines is centred.
    Center,
    /// Its lines start below one another, centred as one block.
    CenterGroup,
}

impl Jc {
    /// With no value it is `centerGroup` (§22.1.2.51).
    fn parse(jc: Option<&str>) -> Self {
        match jc {
            Some("left") => Self::Left,
            Some("right") => Self::Right,
            Some("center") => Self::Center,
            _ => Self::CenterGroup,
        }
    }

    fn align(self) -> LineAlign {
        match self {
            Self::Left => LineAlign::Left,
            Self::Right => LineAlign::Right,
            Self::Center | Self::CenterGroup => LineAlign::Center,
        }
    }
}

/// How a line that holds only display equations is set.
#[derive(Clone, Copy)]
pub(crate) struct Display {
    /// `None` where it is aligned as its paragraph is.
    pub(crate) align: Option<LineAlign>,
    /// How wide the block is that it starts with, px: its math paragraph's widest
    /// line, or 0 where each line is set by itself.
    block: f64,
    /// How far from the start of that block it starts, px.
    lead: f64,
    /// How far it is indented as one that is broken off another, px.
    indent: f64,
    /// [`MathSettings::margins`].
    margins: (f64, f64),
}

/// The most of the room between its margins that the indent of a line takes. One
/// that asks for more has none.
///
/// Declared: it is chosen between two lines measured in Word. One in 468 pt is
/// indented by the 144 pt it asks for, and one in 95 pt, which asks for 72, by 20
/// at most.
const MOST_INDENTED: f64 = 0.5;

impl Display {
    /// Its margins between edges `width` apart. The left one does not count where
    /// they leave no room, and a right one that leaves none is an inch.
    fn margins(self, width: f64) -> (f64, f64) {
        match self.margins {
            (left, right) if left + right <= width => (left, right),
            (_, right) if right <= width => (0.0, right),
            _ => (0.0, MathSettings::INCH.min(width)),
        }
    }

    /// How wide its line can be between edges `width` apart.
    pub(crate) fn room(self, width: f64) -> f64 {
        let (left, right) = self.margins(width);
        let room = width - left - right;
        room - self.start(room)
    }

    /// How far from the start of its block it starts where that has `room`.
    fn start(self, room: f64) -> f64 {
        match self.indent <= room * MOST_INDENTED {
            true => self.lead + self.indent,
            false => self.lead,
        }
    }

    /// Where a line `width` wide starts between the edges `left` and `right`,
    /// aligned by `align`.
    ///
    /// A block too wide for them has lines that break, and fills the room.
    /// Declared: a line too wide for them starts at `left`, where its start can be
    /// read, and one that would fit but for its indent is indented less.
    pub(crate) fn x(self, align: LineAlign, left: f64, right: f64, width: f64) -> f64 {
        let margins = self.margins(right - left);
        let (left, right) = (left + margins.0, right - margins.1);
        let room = right - left;
        let block = width.max(self.block).min(room);
        align.x(left, right, block) + self.start(room).min(room - width).max(0.0)
    }
}

/// How the line of `items` is set if display equations have it to themselves.
/// Beside text an equation is part of that line, and a tab places what follows
/// it at a stop.
pub(crate) fn lone_display(items: &[Item]) -> Option<Display> {
    let blank = |it: &Item| it.is_only_whitespace() && it.tab.is_none();
    let mut equations = items.iter().filter_map(|it| it.math.as_deref());
    let first = equations.find_map(|m| m.display)?;
    let alone = items.iter().all(|it| it.math.is_some() || blank(it));
    alone.then_some(first)
}

/// Make each display equation among `items`, a paragraph's, part of the text that
/// it shares a line with ([`lone_display`]), counting only the breaks the file
/// holds: how wide its line is does not decide what an equation is.
pub(crate) fn join_text(items: &mut [Item]) {
    for line in items.split_inclusive_mut(|it| it.break_after.ends_line()) {
        if lone_display(line).is_none() {
            let equations = line.iter_mut().filter_map(|it| it.math.as_mut());
            equations.for_each(|math| math.display = None);
        }
    }
}

/// Make the parts of an equation that share a line one again. The space after the
/// last one is not on the line, if the next part is on another and the operator
/// between them is not on both. `items` are the line's, as they are drawn, the
/// parts in their order (`bidi_reorder_line`).
pub(crate) fn join_parts(items: &mut Vec<Item>) {
    if items.iter().all(|it| it.math.is_none()) {
        return;
    }
    for mut item in std::mem::take(items) {
        let before = items.last_mut().filter(|b| b.line_order <= item.line_order);
        let goes_on = before.and_then(|b| b.math.as_mut()).filter(|m| m.goes_on());
        match (goes_on, item.math.take()) {
            (Some(before), Some(part)) => before.append(*part),
            (_, math) => {
                item.math = math;
                items.push(item);
            }
        }
    }
    for item in items {
        if let Some(math) = &mut item.math {
            math.end_line();
            (item.width, item.content_width) = (math.width, math.width);
        }
    }
}

/// Make the equation of a line that is `room` wide as wide as that, if it is an
/// array that spreads. `items` are the line's, which [`lone_display`] is about.
/// Declared: one that shares its line with another equation does not, nor does
/// one that is in another object.
pub(crate) fn spread_over(items: &mut [Item], room: f64) {
    let spare = room - items.iter().map(|it| it.width).sum::<f64>();
    let mut equations = items.iter_mut().filter(|it| it.math.is_some());
    let (Some(item), None) = (equations.next(), equations.next()) else {
        return;
    };
    let Some(math) = item.math.as_mut().filter(|m| !m.spread.is_empty()) else {
        return;
    };
    if spare > 0.0 {
        let by = std::mem::take(&mut math.spread);
        math.shift(&by, spare);
        (math.spread, math.width) = (by, math.width + spare);
        (item.width, item.content_width) = (math.width, math.width);
    }
}

// ─── entry points ────────────────────────────────────────────────────────────

/// One line of an equation, up to a break the file holds.
#[derive(Default)]
struct Line {
    /// The parts it ends between if it is too wide for the page: one at least.
    parts: Vec<MathBox>,
    /// How wide they are together, px.
    width: f64,
    /// The break of an author's that it starts at (§22.1.2.15 `m:brk`).
    brk: Option<ManualBreak>,
    /// Where its operators start, and the first of its alignment points
    /// (§22.1.2.3 `m:aln`), px from its own start.
    operators: Vec<f64>,
    point: Option<f64>,
    /// Whether a break ends it.
    ended: bool,
}

impl Line {
    fn push(&mut self, part: MathBox) {
        self.width += part.width + part.gap();
        self.parts.push(part);
    }

    /// Take in `next`, which goes on where it ends.
    fn append(&mut self, next: Line) {
        let by = self.width;
        self.width += next.width;
        self.operators.extend(next.operators.iter().map(|x| x + by));
        self.point = self.point.or(next.point.map(|x| x + by));
        self.parts.extend(next.parts);
        self.ended = next.ended;
    }
}

/// How far each of `lines` starts from the start of the block they are, px.
///
/// One that an author broke off starts below the start of the line before it, or
/// below the operator of that one that `m:alnAt` counts to (§22.1.2.15). Then the
/// lines with an alignment point go to the right until those are below one another
/// (§22.1.2.3), and with each the ones broken off it.
///
/// Declared: one that counts further than the line before it has operators starts
/// below its start, and where the page breaks that line again, the operators are
/// counted and stand as if it did not.
fn leads(lines: &[Line]) -> Vec<f64> {
    let mut leads: Vec<f64> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let below = i.checked_sub(1).zip(line.brk).map(|(before, brk)| {
            let nth = usize::from(brk.align_at.unwrap_or(0)).checked_sub(1);
            let operator = nth.and_then(|n| lines[before].operators.get(n));
            leads[before] + operator.unwrap_or(&0.0)
        });
        leads.push(below.unwrap_or(0.0));
    }
    let place = |(line, lead): (&Line, &f64)| Some(line.point? + lead);
    let points = lines.iter().zip(&leads).filter_map(place);
    let far = points.fold(0.0, f64::max);
    let mut by = 0.0;
    for (line, lead) in lines.iter().zip(&mut leads) {
        by = match line.point {
            Some(point) => far - (point + *lead),
            None if line.brk.is_some() => by,
            None => 0.0,
        };
        *lead += by;
    }
    leads
}

/// Lay out one math zone onto `lines`, the lines of its equation: it goes on on the
/// last one, and a `w:br` in a run ends a line, as in the example of §22.1.2.78.
///
/// A line is as high as one of the text of its paragraph at least, and as one of
/// that text in the size of its largest letters where they are larger (measured in
/// Word of letters that are in no object). Declared: those in an object count if
/// they stand on the line, as in brackets or under a superscript, and others by
/// their ink. Ink that reaches over that has the font's MathLeading above it, and a
/// break inside an object ends nothing, where Word ends the line at one inside
/// brackets (measured). What follows a break at the zone's end is on the next line,
/// and [`line_after`] is about one that nothing follows.
fn layout_math_zone(
    zone: &MathZone,
    formatting: &Formatting,
    settings: MathSettings,
    display: bool,
    lines: &mut Vec<Line>,
) {
    // Declared: the fractions of a line of text are the small ones, as the
    // examples of §22.1.2.38 and §22.1.2.118 are printed. ECMA-376 names no
    // size for them.
    let settings = MathSettings {
        small_fractions: settings.small_fractions || !display,
        ..settings
    };
    let fc = formatting.fc;
    let (face, consts) = math_face(fc);
    // Math measures with the math font's full features (see `measure`), so
    // it is drawn with them too, not with the body text's Word defaults.
    let mut letters = RunStyle {
        glyph_features: crate::engine::paint::GlyphFeatures::new(
            crate::engine::paint::Kerning::On,
            true,
        ),
        ..(*formatting.text).clone()
    };
    if face.is_some() {
        letters.family = MATH_FAMILY.to_string();
    }
    let ctx = MathContext {
        fc,
        faces: &FaceCache::new(),
        letters: &letters,
        consts: &consts,
        face,
        settings,
        formatting,
        own: formatting.text.clone(),
    };
    let style = Style::zone(display);
    let (ascent, descent) = text_line(&formatting.text, fc);
    let leading = ctx.consts.math_leading * ctx.em(style);
    let mut held = zone
        .elements
        .split(|el| matches!(el, MathElement::Break))
        .peekable();
    while let Some(elements) = held.next() {
        let ended = held.peek().is_some();
        if !ended && elements.is_empty() && !zone.elements.is_empty() {
            break;
        }
        let ctx = &ctx.formatted(first(elements).flatten());
        let mut own = layout_lines(zone_atoms(elements, style, ctx), style, ctx);
        for part in own.iter_mut().flat_map(|line| &mut line.parts) {
            part.letters = part.letters.max(formatting.text.font_pt);
            let larger = part.letters / formatting.text.font_pt;
            part.ascent = (ascent * larger).max(part.ascent + leading);
            part.descent = (descent * larger).max(part.descent);
        }
        if let Some(last) = own.last_mut() {
            last.ended = ended;
        }
        for line in own {
            match lines.last_mut().filter(|before| !before.ended) {
                Some(before) if line.brk.is_none() => before.append(line),
                before => {
                    before.into_iter().for_each(|before| before.ended = true);
                    lines.push(line);
                }
            }
        }
    }
}

/// The empty line after `last`, the last item of a paragraph, if that is an
/// equation that ends in a break (measured in Word).
pub(crate) fn line_after(last: &Item, formatting: &Formatting) -> Option<Item> {
    let ended = last.math.as_ref().filter(|_| last.break_after.ends_line())?;
    let (ascent, descent) = text_line(&formatting.text, formatting.fc);
    let line = MathBox {
        ascent,
        descent,
        letters: formatting.text.font_pt,
        display: ended.display,
        ..MathBox::empty()
    };
    Some(Item::equation(line, BreakAfter::Allowed))
}

/// The zones of one math paragraph, or a bare one.
struct Equation<'a> {
    zones: Vec<&'a ooxml_wml::RawXmlElement>,
    display: bool,
    /// How a display equation is justified; `None` where that is as its
    /// paragraph is.
    jc: Option<Jc>,
}

fn layout_equation(
    equation: &Equation,
    formatting: &Formatting,
    settings: MathSettings,
) -> Vec<Item> {
    let mut lines = Vec::new();
    for zone in &equation.zones {
        let zone = parse_zone(zone);
        layout_math_zone(&zone, formatting, settings, equation.display, &mut lines);
    }
    let leads = leads(&lines);
    let related = |line: &Line| line.brk.is_some() || line.point.is_some();
    let block = match equation.jc {
        Some(Jc::CenterGroup) => true,
        _ => lines.iter().any(related),
    };
    let ends = lines.iter().zip(&leads).filter(|_| block);
    let block = ends.map(|(line, lead)| lead + line.width);
    let block = block.fold(0.0, f64::max);
    let mut items = Vec::new();
    for (line, lead) in lines.into_iter().zip(leads) {
        let last = line.parts.len() - 1;
        let own = Display {
            align: equation.jc.map(Jc::align),
            block,
            lead,
            indent: 0.0,
            margins: settings.margins,
        };
        let broken_off = settings.broken_off(own);
        let mut display = own;
        for (i, mut part) in line.parts.into_iter().enumerate() {
            part.display = equation.display.then_some(display);
            display = if part.goes_on() { broken_off } else { own };
            let ends = match line.ended && i == last {
                true => BreakAfter::Mandatory,
                false => BreakAfter::Allowed,
            };
            items.push(Item::equation(part, ends));
        }
    }
    items
}

/// Walk a paragraph's `extra_children`, parse every `<m:oMath>` /
/// `<m:oMathPara>` subtree and lay it out, tagging each with the child
/// `position` recorded by the parser (the paragraph-child index — see
/// `collect_items`'s interleave). Mirrors `ooxml_wml::ext::collect_math_from_raw`
/// (descends `oMathPara` to its inner `oMath`, recurses through unknown
/// wrappers) but PRESERVES the position that `math_expressions()` drops.
///
/// One extra-child node can yield zero or several items (an unknown wrapper, an
/// `oMathPara` with multiple inner `oMath`s, or one of several lines or parts);
/// all share that node's position.
pub(crate) fn collect_paragraph_math(
    paragraph: &ooxml_wml::types::Paragraph,
    formatting: &Formatting,
) -> Vec<(usize, Item)> {
    let settings = crate::MATH_SETTINGS.with(|m| m.get());
    let lone = is_lone(paragraph);
    let mut out: Vec<(usize, Item)> = Vec::new();
    for child in &paragraph.extra_children {
        for equation in equations(&child.node, settings.display_jc, lone) {
            let items = layout_equation(&equation, formatting, settings);
            out.extend(items.into_iter().map(|item| (child.position, item)));
        }
    }
    // Stable sort by position so same-position items keep document order.
    out.sort_by_key(|(pos, _)| *pos);
    out
}

/// Every math paragraph in `node`, and every bare zone, at any depth of unknown
/// wrappers. `default` is how a display equation is justified where its math
/// paragraph does not say (§22.1.2.51). A zone outside one is `lone` or not.
fn equations(node: &ooxml_wml::RawXmlNode, default: Option<Jc>, lone: bool) -> Vec<Equation<'_>> {
    let ooxml_wml::RawXmlNode::Element(elem) = node else {
        return Vec::new();
    };
    match math_local_name(&elem.name) {
        "oMathPara" => {
            let mut own = raw_children(elem, "oMathParaPr").flat_map(|pr| raw_children(pr, "jc"));
            let jc = own.next().map(|jc| Jc::parse(raw_attr(jc, "val")));
            vec![Equation {
                zones: raw_children(elem, "oMath").collect(),
                display: true,
                jc: jc.or(default),
            }]
        }
        "oMath" => vec![Equation {
            zones: vec![elem],
            display: lone,
            jc: default.filter(|_| lone),
        }],
        _ => {
            let held = elem.children.iter();
            held.flat_map(|c| equations(c, default, lone)).collect()
        }
    }
}

/// The zone an `<m:oMath>` holds. One the parser refuses, because it nests
/// deeper than anything can lay out, is empty.
fn parse_zone(elem: &ooxml_wml::RawXmlElement) -> MathZone {
    parse_as(elem).unwrap_or_default()
}

/// Local name of a possibly-namespaced element name (`m:oMath` -> `oMath`).
#[inline]
fn math_local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// How many OMML zones `paragraph` holds, an `<m:oMathPara>` as one, at any
/// depth of unknown wrappers.
fn zone_count(paragraph: &ooxml_wml::types::Paragraph) -> usize {
    fn of(node: &ooxml_wml::RawXmlNode) -> usize {
        match node {
            ooxml_wml::RawXmlNode::Element(e) => match math_local_name(&e.name) {
                "oMath" | "oMathPara" => 1,
                _ => e.children.iter().map(of).sum(),
            },
            _ => 0,
        }
    }
    paragraph.extra_children.iter().map(|c| of(&c.node)).sum()
}

/// Does this paragraph carry any OMML zone? Drives the [`MATH_FAMILY`] font-plan
/// seed in `lib.rs::families_used_native` — only a doc that actually contains
/// math pays the ~548 KB XITS Math fetch.
pub(crate) fn paragraph_has_math(paragraph: &ooxml_wml::types::Paragraph) -> bool {
    zone_count(paragraph) > 0
}

/// The text of `paragraph`'s equations that is not in the math face, as runs of
/// the paragraph, so that the font plan holds their fonts: normal text, and what
/// that face has no letters for.
pub(crate) fn text_runs(paragraph: &ooxml_wml::types::Paragraph) -> Vec<Run> {
    fn collect(zone: &MathZone, out: &mut Vec<Run>) {
        for el in &zone.elements {
            let MathElement::Run(r) = el else {
                let arguments = el.arguments().into_iter();
                arguments.for_each(|zone| collect(zone, out));
                continue;
            };
            let normal = is_normal(r);
            let other = |c: &char| {
                normal || !matches!(font_slot_class(*c), FontSlot::Ascii | FontSlot::HighAnsi)
            };
            let text: String = r.text.chars().filter(other).collect();
            if !text.is_empty() {
                out.push(word_run(r.word_properties.as_ref(), text));
            }
        }
    }
    let mut out = Vec::new();
    for child in &paragraph.extra_children {
        for equation in equations(&child.node, None, false) {
            let zones = equation.zones.into_iter().map(parse_zone);
            zones.for_each(|zone| collect(&zone, &mut out));
        }
    }
    out
}

/// Is `paragraph`'s one zone all it holds, no text and no picture beside it? A
/// bare `<m:oMath>` is a display equation then (measured in Word), and an inline
/// one among other content (§22.1.2.77). `Paragraph::text()` does not walk
/// `extra_children`, so the equation's own text is not counted.
fn is_lone(paragraph: &ooxml_wml::types::Paragraph) -> bool {
    zone_count(paragraph) == 1
        && paragraph.text().trim().is_empty()
        && !crate::wml::content_walk::paragraph_runs(paragraph)
            .iter()
            .any(|r| r.has_images())
}

// ─── layout ──────────────────────────────────────────────────────────────────

fn layout_zone(zone: &MathZone, style: Style, ctx: &MathContext) -> MathBox {
    layout_elements(&zone.elements, MathStyle::Italic, style, ctx)
}

/// Lay out `elements` in a row. The runs among them that name no style are set in
/// `default`. Declared: the space between them is by the size of the first.
fn layout_elements(
    elements: &[MathElement],
    default: MathStyle,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    let ctx = &ctx.formatted(first(elements).flatten());
    row(element_atoms(elements, default, style, ctx), style, ctx)
}

/// The atoms of `elements`.
fn element_atoms(
    elements: &[MathElement],
    default: MathStyle,
    style: Style,
    ctx: &MathContext,
) -> Vec<MathBox> {
    let atoms = |e| layout_element(e, default, style, ctx);
    elements.iter().flat_map(atoms).collect()
}

/// The atoms of `el`: those of a run, the parts of an object that a line can end in
/// ([`as_object`]), or the one that any other object is.
fn layout_element(
    el: &MathElement,
    default: MathStyle,
    style: Style,
    ctx: &MathContext,
) -> Vec<MathBox> {
    let ctx = &ctx.formatted(formatting(el).flatten());
    vec![match el {
        MathElement::Run(r) => return layout_run(r, style, ctx, default),
        MathElement::Fraction(f) => layout_fraction(f, style, ctx),
        MathElement::Superscript(s) => {
            layout_scripts(&s.base, None, Some(&s.script), style, ctx)
        }
        MathElement::Subscript(s) => layout_scripts(&s.base, Some(&s.script), None, style, ctx),
        MathElement::SubSuperscript(s) => {
            layout_scripts(&s.base, Some(&s.subscript), Some(&s.superscript), style, ctx)
        }
        MathElement::Nary(n) => return layout_nary(n, style, ctx),
        MathElement::Radical(r) => layout_radical(r, style, ctx),
        MathElement::Delimiter(d) => return layout_delimiter(d, style, ctx),
        MathElement::Matrix(m) => layout_matrix(m, style, ctx),
        MathElement::EquationArray(e) => layout_equation_array(e, style, ctx),
        MathElement::Function(f) => layout_function(f, style, ctx),
        MathElement::Accent(a) => layout_accent(a, style, ctx),
        MathElement::Bar(b) => layout_bar(b, style, ctx),
        MathElement::GroupChar(g) => layout_group_char(g, style, ctx),
        MathElement::LowerLimit(l) => layout_limits(&l.base, Some(&l.limit), None, style, ctx),
        MathElement::UpperLimit(l) => layout_limits(&l.base, None, Some(&l.limit), style, ctx),
        MathElement::PreScript(p) => layout_pre_script(p, style, ctx),
        MathElement::Box(b) => return layout_box(b, style, ctx),
        MathElement::BorderBox(b) => layout_border_box(b, style, ctx),
        MathElement::Phantom(p) => layout_phantom(p, style, ctx),
        MathElement::Break => return Vec::new(),
    }]
}

// ─── spacing ─────────────────────────────────────────────────────────────────

/// What an atom of an equation is to those beside it, which decides the space
/// between them ([`glue`]).
///
/// Declared: the classes and their spaces are TeX's. ECMA-376 only says that an
/// operator gets "proper binary spacing" (§22.1.2.58) and normal text no "math
/// spacing" (§22.1.2.74), but its own equations are printed so.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtomClass {
    /// A letter or a digit. A slanted one leans over the next.
    Letter,
    /// Anything else that is a term.
    Ord,
    /// A large operator or a function.
    Op,
    /// A binary operator that is no product, such as a plus.
    Bin,
    /// One that is, such as a times sign.
    Times,
    Rel,
    Open,
    Close,
    Punct,
    /// A slash. It is spaced as a term, and an equation can break at it.
    Slash,
    /// A factorial sign, which closes the term before it.
    Factorial,
    /// A term that stands off the ones beside it: a fraction, a tall bracket.
    Inner,
    /// A blank the file holds. What it stands between is spaced as without it.
    Blank,
    /// A mark of an equation array, likewise ([`marked_row`]).
    Mark,
}

/// The class of a character of a run. Declared: one outside this table is a
/// term, and which operators are products is a choice. A comma or a point within a
/// `number` is part of it.
fn char_class(ch: char, number: bool) -> AtomClass {
    use AtomClass::*;
    match ch as u32 {
        _ if ch.is_whitespace() => Blank,
        0x28 | 0x5B | 0x7B | 0x2308 | 0x230A | 0x27E6 | 0x27E8 | 0x27EA => Open,
        0x29 | 0x5D | 0x7D | 0x2309 | 0x230B | 0x27E7 | 0x27E9 | 0x27EB => Close,
        0x2C | 0x2E if number => Letter,
        0x2C | 0x3A | 0x3B => Punct,
        0x2F | 0x2215 => Slash,
        0x21 => Factorial,
        0x2026 | 0x22EE..=0x22F1 => Inner,
        0x220F..=0x2211 | 0x222B..=0x2233 | 0x22C0..=0x22C3 | 0x2A00..=0x2A1C => Op,
        0x2A | 0xB7 | 0xD7 | 0xF7 | 0x2022 | 0x2217..=0x2219 | 0x2240 => Times,
        0x2297..=0x229B | 0x22A0 | 0x22A1 | 0x22C4..=0x22C7 | 0x22C9..=0x22CC => Times,
        0x2B | 0x2D | 0xB1 | 0x2020 | 0x2021 | 0x2212..=0x2214 | 0x2216 => Bin,
        0x2227..=0x222A | 0x2238 | 0x228C..=0x228E | 0x2293..=0x2296 => Bin,
        0x229C..=0x229F | 0x22BA..=0x22BD | 0x22CE | 0x22CF | 0x22D2 | 0x22D3 => Bin,
        0x2A2F..=0x2A3D => Times,
        0x2A1D..=0x2A2E | 0x2A3E..=0x2A65 => Bin,
        0x3C..=0x3E | 0x2190..=0x21FF | 0x2208..=0x220D | 0x221D | 0x2223..=0x2226 => Rel,
        0x2234..=0x22A3 | 0x22A5..=0x22B8 | 0x22C8..=0x22FF | 0x27F0..=0x27FF => Rel,
        0x2900..=0x297F | 0x2A66..=0x2AFF => Rel,
        _ if ch.is_alphanumeric() => Letter,
        _ => Ord,
    }
}

/// The space between two atoms, in eighteenths of the em: a thin one of 3, a
/// medium one of 4 or a thick one of 5. A script has only the thin one beside a
/// large operator or a function (measured in Word: a relation has none there).
fn glue(before: AtomClass, after: AtomClass, style: Style) -> f64 {
    use AtomClass::*;
    let not_in_script = |space| match style.size {
        Size::Text => space,
        Size::Script | Size::ScriptScript => 0.0,
    };
    match (before, after) {
        (Open, _) => 0.0,
        (Punct, _) | (Inner, Punct) => not_in_script(3.0),
        (_, Close | Punct | Factorial) | (Rel, Rel) | (Op, Open) => 0.0,
        (Rel, _) | (_, Rel) => not_in_script(5.0),
        (Bin | Times, _) | (_, Bin | Times) => not_in_script(4.0),
        (Op, _) | (_, Op) => 3.0,
        (Inner | Factorial, _) | (_, Inner) => not_in_script(3.0),
        _ => 0.0,
    }
}

/// How good a place between two atoms is for an equation too wide for its line to
/// break at, `None` where it cannot. It can on the side of an operator that `at`
/// says, but not between two operators, which are one, nor between an operator and
/// the bracket that it is at the edge of.
///
/// ECMA-376 leaves it to the layout where an equation breaks of itself (§22.1.2.15).
/// Word was measured to break one at a plus, a times sign, a slash, an equals sign
/// and an arrow, and at no comma and no blank. Declared: so it does at any other
/// character of their classes.
fn may_break(before: AtomClass, after: AtomClass, at: BreakAt) -> Option<Rank> {
    let operator = match at {
        BreakAt::After => before,
        BreakAt::Before | BreakAt::Repeat { .. } => after,
    };
    let one = is_operator(before) && is_operator(after);
    let at_edge = before == AtomClass::Open || after == AtomClass::Close;
    let binds = binds(operator).filter(|_| !one && !at_edge)?;
    Some(Rank { depth: 0, binds })
}

/// How closely an operator binds that an equation can break at, `None` for an atom
/// that is none.
fn binds(class: AtomClass) -> Option<Binds> {
    match class {
        AtomClass::Rel => Some(Binds::Relation),
        AtomClass::Bin => Some(Binds::Sum),
        AtomClass::Times | AtomClass::Slash => Some(Binds::Product),
        _ => None,
    }
}

fn is_operator(class: AtomClass) -> bool {
    binds(class).is_some()
}

/// Whether it is an operator that lines are aligned at (§22.1.2.3, §22.1.2.15).
/// Declared: a slash is not, as it stands within a term.
fn aligns(class: AtomClass) -> bool {
    is_operator(class) && class != AtomClass::Slash
}

/// The class of an atom that is a term or an operator, not what stands between two.
fn is_term(class: AtomClass) -> bool {
    !matches!(class, AtomClass::Blank | AtomClass::Mark)
}

/// `atoms`, each as what it is in its row and with the space before it. The parts of
/// an object ([`as_object`]) are as far apart as in it.
///
/// A binary operator or a slash that lacks a term on one side is a sign, and stands
/// close to the other. One that is all there is keeps its class, for what it is part
/// of. A letter or a digit stands under the lean of a slanted letter, and
/// anything else clear of it.
fn spaced(
    atoms: Vec<MathBox>,
    style: Style,
    ctx: &MathContext,
) -> impl Iterator<Item = (f64, MathBox)> {
    use AtomClass::*;
    let em = ctx.em(style);
    let firsts: Vec<AtomClass> = atoms.iter().map(|b| b.first).collect();
    // The last of the term before, how much of it leans over, and the space after it
    // if that is known.
    let mut term: Option<(AtomClass, f64, Option<f64>)> = None;
    let atoms = atoms.into_iter().enumerate();
    atoms.map(move |(i, mut atom)| {
        if !is_term(atom.first) {
            return (0.0, atom);
        }
        let before = term.map(|(class, ..)| class);
        let after = firsts[i + 1..].iter().copied().find(|c| is_term(*c));
        let sign = matches!(before, None | Some(Bin | Times | Rel | Op | Open | Punct))
            || matches!(after, None | Some(Rel | Close | Punct));
        let alone = before.is_none() && after.is_none();
        let binary = matches!(atom.first, Bin | Times | Slash) && atom.first == atom.last;
        if binary && sign && !alone {
            atom = atom.of(Ord);
        }
        let space = match term {
            Some((.., Some(gap))) => gap,
            Some((Letter, slant, _)) if atom.first == Letter => -slant,
            Some((before, ..)) => glue(before, atom.first, style) / 18.0 * em,
            None => 0.0,
        };
        let gap = atom.seam.as_ref().map(|seam| seam.gap);
        term = Some((atom.last, atom.slant, gap));
        (space, atom)
    })
}

/// `atoms` side by side on one baseline ([`spaced`]).
fn row<I: IntoIterator<Item = MathBox>>(atoms: I, style: Style, ctx: &MathContext) -> MathBox {
    let atoms = atoms.into_iter().filter(|b| !b.is_empty()).collect();
    let (spread, atoms) = spread_alone(atoms);
    MathBox {
        spread,
        ..marked_row(atoms, style, ctx).0
    }
}

/// `atoms`, and how the array spreads that is all there is of them.
fn spread_alone(mut atoms: Vec<MathBox>) -> (Vec<(usize, f64)>, Vec<MathBox>) {
    let spread = match &mut atoms[..] {
        [alone] => std::mem::take(&mut alone.spread),
        _ => Vec::new(),
    };
    (spread, atoms)
}

/// An atom of a zone, and what the file says of the lines there.
struct Atom {
    held: MathBox,
    /// The break that an author put before it (§22.1.2.15 `m:brk`).
    ///
    /// Declared: it breaks an equation that fits on its line too, as the example of
    /// the clause is printed. Word was measured to break there only one that is too
    /// wide.
    brk: Option<ManualBreak>,
    /// Whether it is an alignment point (§22.1.2.3 `m:aln`).
    point: bool,
}

impl From<MathBox> for Atom {
    fn from(held: MathBox) -> Self {
        let (brk, point) = (None, false);
        Atom { held, brk, point }
    }
}

/// The atoms of `elements`, a zone's or those of it up to a `w:br`, none of them
/// empty. The alignment point of a run is its first operator, and a box is one if
/// it is an operator (§22.1.2.3). Declared: a run that a `w:br` cuts has one on
/// each of its lines.
fn zone_atoms(elements: &[MathElement], style: Style, ctx: &MathContext) -> Vec<Atom> {
    let mut out: Vec<Atom> = Vec::new();
    let mut brk = None;
    for el in elements {
        let atoms = layout_element(el, MathStyle::Italic, style, ctx).into_iter();
        let mut atoms: Vec<Atom> = atoms
            .filter(|held| !held.is_empty())
            .map(Atom::from)
            .collect();
        let (own, point, any) = match el {
            MathElement::Run(MathRun {
                properties: Some(pr),
                ..
            }) => (pr.manual_break, pr.align_point, false),
            MathElement::Box(b) => {
                let pr = &b.properties;
                (pr.manual_break, pr.align_point && pr.operator, true)
            }
            _ => (None, false, false),
        };
        let operator = |a: &&mut Atom| any || aligns(a.held.first);
        if let Some(atom) = atoms.iter_mut().find(operator) {
            atom.point = point;
        }
        brk = own.or(brk);
        if let Some(first) = atoms.first_mut() {
            first.brk = brk.take();
        }
        out.append(&mut atoms);
    }
    out
}

/// What the line has at its end and the next one at its start, of an operator that
/// an equation breaks before: `plus` is the sign that a minus can be there.
fn at_break(
    operator: &MathBox,
    plus: Option<Box<MathBox>>,
    at: BreakAt,
) -> (Option<Box<MathBox>>, Option<Box<MathBox>>) {
    let BreakAt::Repeat { plus_ends, .. } = at else {
        return (None, None);
    };
    if !is_operator(operator.first) {
        return (None, None);
    }
    let (ends, starts) = match plus_ends {
        true => (plus, None),
        false => (None, plus),
    };
    let ends = ends.unwrap_or_else(|| Box::new(operator.clone()));
    (Some(ends), starts)
}

/// The [`row`] of `atoms`, none of them empty: its lines, one at least, that a
/// break of an author's is between, each in the parts that the line can end
/// between. The blanks before a break are in the space there.
fn layout_lines(atoms: Vec<Atom>, style: Style, ctx: &MathContext) -> Vec<Line> {
    let said: Vec<_> = atoms.iter().map(|a| (a.brk, a.point)).collect();
    let (spread, atoms) = spread_alone(atoms.into_iter().map(|a| a.held).collect());
    let break_at = ctx.settings.break_at;
    let begun = || MathBox::empty().of(AtomClass::Blank);
    let mut lines = Vec::new();
    let mut line = Line::default();
    let mut part = begun();
    // How wide the part is up to its last term.
    let mut end = 0.0;
    // What is after the last atom, if that is the part of an object that another one
    // follows.
    let mut seam: Option<Seam> = None;
    for ((space, mut atom), (brk, point)) in spaced(atoms, style, ctx).zip(said) {
        let term = is_term(atom.first);
        let plus = atom.plus.take();
        let seam_before = seam.take();
        let forced = brk.is_some() && !(line.parts.is_empty() && part.is_empty());
        let rank = match &seam_before {
            Some(seam) => Some(seam.rank),
            None => may_break(part.last, atom.first, break_at),
        };
        let rank = rank.filter(|_| term && is_term(part.last));
        part.width += space;
        if forced || rank.is_some() {
            let (again, starts) = match seam_before {
                Some(seam) => (seam.again, plus),
                None => at_break(&atom, plus, break_at),
            };
            let gap = part.width - end;
            part.width = end;
            match rank.filter(|_| !forced) {
                Some(rank) => part.seam = Some(Seam { gap, again, rank }),
                None => part.close(again, gap),
            }
            line.push(std::mem::replace(&mut part, begun()));
            part.plus = starts;
            end = 0.0;
        }
        if forced {
            line.ended = true;
            lines.push(std::mem::take(&mut line));
        }
        line.brk = line.brk.or(brk);
        let at = part.width;
        if term {
            if !is_term(part.last) {
                part.first = atom.first;
            }
            (part.last, part.slant) = (atom.last, atom.slant);
            end = at + atom.width;
        }
        if aligns(atom.first) {
            line.operators.push(line.width + at);
        }
        if point {
            line.point.get_or_insert(line.width + at);
        }
        seam = atom.seam.take();
        part.absorb(atom, at, 0.0);
    }
    part.spread = spread;
    line.push(part);
    lines.push(line);
    lines
}

/// The [`row`] of `atoms` in the parts that a line can end between.
fn row_parts(atoms: Vec<MathBox>, style: Style, ctx: &MathContext) -> Vec<MathBox> {
    let atoms = atoms.into_iter().filter(|held| !held.is_empty());
    let mut lines = layout_lines(atoms.map(Atom::from).collect(), style, ctx);
    lines.remove(0).parts
}

/// The same of `zone`, an argument that a line can end in.
fn zone_parts(zone: &MathZone, style: Style, ctx: &MathContext) -> Vec<MathBox> {
    let held = &zone.elements;
    let ctx = &ctx.formatted(first(held).flatten());
    row_parts(element_atoms(held, MathStyle::Italic, style, ctx), style, ctx)
}

/// `parts` as those of one object, which is `first` to what is before it and `last`
/// to what is after it. Where two of them meet both are terms, so that an operator
/// there is none of the row that the object is in, and is in `depth` more brackets or
/// sums than it.
///
/// Declared: `m:brk` and `m:aln` are for the objects of a zone, and do nothing in
/// another object.
fn as_object(
    mut parts: Vec<MathBox>,
    first: AtomClass,
    last: AtomClass,
    depth: u8,
) -> Vec<MathBox> {
    for part in &mut parts {
        (part.first, part.last) = (AtomClass::Ord, AtomClass::Ord);
        if let Some(seam) = &mut part.seam {
            seam.rank.depth = seam.rank.depth.saturating_add(depth);
        }
    }
    if let Some(part) = parts.first_mut() {
        part.first = first;
    }
    if let Some(part) = parts.last_mut() {
        part.last = last;
    }
    parts
}

/// Where a mark of an equation array stands in its row: the first node after it,
/// and its place from the row's start, px.
type MarkAt = (usize, f64);

/// The [`row`] of `atoms`, none of them empty but the marks of an equation array,
/// and where those stand. The space between two atoms with a mark between them is
/// before the mark.
fn marked_row(atoms: Vec<MathBox>, style: Style, ctx: &MathContext) -> (MathBox, Vec<MarkAt>) {
    let mut out = MathBox::empty().of(AtomClass::Blank);
    let mut marks: Vec<MarkAt> = Vec::new();
    // How many of them stand before the last term.
    let mut passed = 0;
    for (space, atom) in spaced(atoms, style, ctx) {
        if atom.first == AtomClass::Mark {
            marks.push((out.nodes.len(), out.width));
            continue;
        }
        if is_term(atom.first) {
            out.width += space;
            for (_, x) in &mut marks[passed..] {
                *x += space;
            }
            passed = marks.len();
            if !is_term(out.last) {
                out.first = atom.first;
            }
            (out.last, out.slant) = (atom.last, atom.slant);
        }
        let at = out.width;
        out.absorb(atom, at, 0.0);
    }
    (out, marks)
}

// ─── text runs (leaf) ────────────────────────────────────────────────────────

/// Is this run normal text (§22.1.2.74)?
fn is_normal(r: &MathRun) -> bool {
    r.properties.as_ref().is_some_and(|p| p.normal)
}

/// Is `c` a math *variable* letter (rendered italic by the OMML convention)?
/// ASCII letters, the Greek letter blocks, and the partial differential and
/// the nabla (seen in Word); digits/operators/space stay upright even inside
/// one run (Word splits letters↔digits).
fn is_math_variable(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(
            c as u32,
            0x0391..=0x03A9 | 0x03B1..=0x03C9 | 0x03D1..=0x03D6 | 0x03F0..=0x03F6 | 0x2202 | 0x2207
        )
}

/// Resolve the alphabet plane from the run's `m:scr` script, its bold flag, and
/// the per-group slant decision.
fn resolve_plane(script: Option<MathScript>, bold: bool, slant: bool) -> MathPlane {
    use MathPlane as P;
    match script {
        Some(MathScript::DoubleStruck) => P::DoubleStruck,
        Some(MathScript::Script) => if bold { P::BoldScript } else { P::Script },
        Some(MathScript::Fraktur) => if bold { P::BoldFraktur } else { P::Fraktur },
        Some(MathScript::SansSerif) => match (bold, slant) {
            (true, true) => P::SansBoldItalic,
            (true, false) => P::SansBold,
            (false, true) => P::SansItalic,
            (false, false) => P::SansSerif,
        },
        Some(MathScript::Monospace) => P::Monospace,
        Some(MathScript::Roman) | None => match (bold, slant) {
            (true, true) => P::BoldItalic,
            (true, false) => P::Bold,
            // The OMML default single-letter VARIABLE renders math-italic; the
            // slant comes from the code point (there is no separate italic face).
            (false, true) => P::Italic,
            (false, false) => P::Normal,
        },
    }
}

/// The atoms of a math run, in the alphabet and style its `m:rPr` gives it,
/// `default` where it names no style. Only its letters slant
/// ([`is_math_variable`]). Its hyphen-minus is drawn as the minus sign: ECMA-376
/// names no such rule, but prints its example of §22.1.2.34 so, and Word writes
/// the one and draws the other.
///
/// Declared: the operators of a literal run are spaced as any other, as measured
/// in Word. The example of §22.1.2.58 gives them no space.
///
/// Normal text has neither alphabet nor style (CT_RPR, §A.6.1), and is one term
/// however it reads (§22.1.2.74). It is in the font its `w:rPr` names, else in its
/// paragraph's (measured in Word). A character of any run that the math face has
/// no glyph for is set likewise.
fn layout_run(r: &MathRun, style: Style, ctx: &MathContext, default: MathStyle) -> Vec<MathBox> {
    let normal = is_normal(r);
    let (script, sty) = match &r.properties {
        _ if normal => (None, MathStyle::Plain),
        Some(p) => (p.script, p.style.unwrap_or(default)),
        None => (None, default),
    };
    let bold = matches!(sty, MathStyle::Bold | MathStyle::BoldItalic);
    let italic = matches!(sty, MathStyle::Italic | MathStyle::BoldItalic);
    let math = ctx.face.is_some();

    let slot = |ch| resolve_font_slot(font_slot_class(ch), ctx.own.run_is_complex);
    let lacks = |ch: char| !ch.is_whitespace() && ctx.face.is_some_and(|f| f.glyph(ch).is_none());

    // Every operator is an atom, and so are the letters, the blanks or the other
    // terms between two, of one slant and font.
    let mut groups: Vec<(AtomClass, bool, Option<FontSlot>, String)> = Vec::new();
    let mut digit = false;
    let mut chars = r.text.chars().peekable();
    while let Some(ch) = chars.next() {
        let number = digit && chars.peek().is_some_and(char::is_ascii_digit);
        digit = ch.is_ascii_digit();
        let class = if normal {
            AtomClass::Letter
        } else {
            char_class(ch, number)
        };
        let slant = italic && is_math_variable(ch);
        let slot = (normal || lacks(ch)).then(|| slot(ch));
        let joins = matches!(
            class,
            AtomClass::Letter | AtomClass::Ord | AtomClass::Blank | AtomClass::Slash
        );
        match groups.last_mut() {
            Some((c, s, f, text)) if joins && (*c, *s, *f) == (class, slant, slot) => text.push(ch),
            _ => groups.push((class, slant, slot, ch.to_string())),
        }
    }

    let set = |(class, slant, slot, text): (AtomClass, bool, Option<FontSlot>, String)| {
        let letters = ctx.pt(style);
        if let Some(slot) = slot {
            return MathBox {
                letters,
                ..glyph_box(&text, &ctx.text_run(slot, &text, style), ctx).of(class)
            };
        }
        let plane = resolve_plane(script, bold, slant);
        // Per-character alphabet mapping — ONLY when a math face is routed (a
        // body-font miss leaves the ASCII char unchanged, as on the proxy path),
        // and only when the mapped code point actually has a glyph (tofu guard).
        let text: String = if math {
            text.chars()
                .map(|c| {
                    let m = match c {
                        '-' => '\u{2212}',
                        _ => math_alpha_pure(c, plane),
                    };
                    if m == c {
                        c
                    } else if ctx.face.is_some_and(|f| f.glyph(m).is_some()) {
                        m
                    } else {
                        c
                    }
                })
                .collect()
        } else {
            text
        };
        let mut run = ctx.run(style);
        // With a math face the slant/weight is baked into the code point (the
        // single Regular master carries no italic/bold cut, so a synthetic flag
        // would double-slant); without one, keep the synthetic emphasis.
        run.italic = !math && slant;
        run.bold = !math && bold;
        let last = text.chars().last().filter(|_| slant);
        let lean = ctx.face.zip(last).and_then(|(face, ch)| {
            let gid = face.glyph(ch)?;
            Some(face.slant_px(gid, run.font_pt))
        });
        let mut out = glyph_box(&text, &run, ctx).of(class);
        (out.slant, out.letters) = (lean.unwrap_or(0.0), letters);
        out.width += out.slant;
        out
    };
    // A minus that can be a plus where its equation breaks.
    let turns = matches!(
        ctx.settings.break_at,
        BreakAt::Repeat { plus_ends, plus_starts } if plus_ends || plus_starts
    );
    let atoms = groups.into_iter().map(|(class, slant, slot, text)| {
        let minus = turns && class == AtomClass::Bin && matches!(&*text, "-" | "\u{2212}");
        let plus = minus.then(|| Box::new(set((class, slant, slot, "+".to_owned()))));
        MathBox {
            plus,
            ..set((class, slant, slot, text))
        }
    });
    atoms.collect()
}

/// Shape `text` in `run`'s font (or estimate). Returns the shaped run, its
/// width, and how far its ink reaches above and below the baseline, in px:
/// every rule of the `MATH` table counts from the ink. Text with none, such as
/// a space, reaches nowhere.
fn measure(text: &str, run: &RunStyle, ctx: &MathContext) -> (Option<ShapedRun>, f64, f64, f64) {
    let em = pt_to_px(run.font_pt);
    let estimate = text.chars().count() as f64 * em * 0.5;
    let weight = if run.bold { 700 } else { 400 };
    let Some(font) = ctx.fc.resolve(&run.family, weight, run.italic) else {
        return (None, estimate, em * 0.8, em * 0.2);
    };
    let shaped = ctx
        .faces
        .shape_with(text, font, run.font_pt, run.glyph_features);
    let Some(shaped) = shaped else {
        let m = font_metrics(font, run.font_pt);
        return (None, estimate, m.ascent, m.descent);
    };
    let (ascent, descent) = ctx
        .faces
        .ink(&shaped, font, run.font_pt)
        .unwrap_or_default();
    let width = shaped.total_advance;
    (Some(shaped), width, ascent, descent)
}

/// A single-run box carrying `text` in `run`'s font. No text, as in a character
/// property without a value, is no box.
fn glyph_box(text: &str, run: &RunStyle, ctx: &MathContext) -> MathBox {
    if text.is_empty() {
        return MathBox::empty();
    }
    let (shaped, width, ascent, descent) = measure(text, run, ctx);
    let (style, text) = (run.clone(), text.to_string());
    let nodes = vec![MathNode::Glyph {
        dx: 0.0,
        dy: 0.0,
        style,
        text,
        shaped,
    }];
    MathBox {
        width,
        ascent,
        descent,
        nodes,
        ..MathBox::empty()
    }
}

// ─── scripts and limits ──────────────────────────────────────────────────────

/// Lay out `zone`, or nothing.
fn layout_optional(zone: Option<&MathZone>, style: Style, ctx: &MathContext) -> MathBox {
    zone.map_or_else(MathBox::empty, |z| layout_zone(z, style, ctx))
}

fn layout_scripts(
    base: &MathZone,
    sub: Option<&MathZone>,
    sup: Option<&MathZone>,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    let base = layout_zone(base, style, ctx);
    let sub = layout_optional(sub, style.sub(), ctx);
    let sup = layout_optional(sup, style.sup(), ctx);
    let object = !base.is_text();
    with_scripts(base, object, sub, sup, style, ctx)
}

fn layout_limits(
    base: &MathZone,
    under: Option<&MathZone>,
    over: Option<&MathZone>,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    let base = layout_zone(base, style, ctx);
    let under = layout_optional(under, style.sub(), ctx);
    let over = layout_optional(over, style.sup(), ctx);
    with_limits(base, under, over, style, ctx)
}

/// How far below the baseline a subscript of `base` stands, and how far above
/// it a superscript. An empty one is none. The scripts of an `object` follow
/// its edges, and those of a word stand on one line.
fn script_shifts(
    base: &MathBox,
    object: bool,
    sub: &MathBox,
    sup: &MathBox,
    style: Style,
    ctx: &MathContext,
) -> (f64, f64) {
    let (c, em) = (&ctx.consts, ctx.em(style));
    let raise = if style.cramped {
        c.superscript_shift_up_cramped
    } else {
        c.superscript_shift_up
    };
    let mut up = (raise * em).max(c.superscript_bottom_min * em + sup.descent);
    let mut down = (c.subscript_shift_down * em).max(sub.ascent - c.subscript_top_max * em);
    if object {
        up = up.max(base.ascent - c.superscript_baseline_drop_max * em);
        down = down.max(base.descent + c.subscript_baseline_drop_min * em);
    }
    let above = up - sup.descent;
    let short = c.sub_superscript_gap_min * em - (above + down - sub.ascent);
    if short > 0.0 && !sub.is_empty() && !sup.is_empty() {
        let most = c.superscript_bottom_max_with_subscript * em;
        let lift = (most - above).clamp(0.0, short);
        up += lift;
        down += short - lift;
    }
    (down, up)
}

/// `base` with its scripts at its right, as [`script_shifts`] places them, and
/// the font's space after them. One at its foot stands under its slant.
fn with_scripts(
    base: MathBox,
    object: bool,
    sub: MathBox,
    sup: MathBox,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    if sub.is_empty() && sup.is_empty() {
        return base;
    }
    let (down, up) = script_shifts(&base, object, &sub, &sup, style, ctx);
    let mut out = base;
    let (at, foot) = (out.width, out.width - out.slant);
    out.absorb(sup, at, -up);
    out.absorb(sub, foot, down);
    out.width += ctx.consts.space_after_script * ctx.em(style);
    out.slant = 0.0;
    out
}

/// Pre-script (`m:sPre`): a sub/super-script column seated to the LEFT of the
/// base, right-aligned so it hugs the base (the isotope ⁿₖX shape), with the
/// font's space after a script between them.
fn layout_pre_script(p: &PreScript, style: Style, ctx: &MathContext) -> MathBox {
    let sub = layout_zone(&p.subscript, style.sub(), ctx);
    let sup = layout_zone(&p.superscript, style.sup(), ctx);
    let base = layout_zone(&p.base, style, ctx);
    if sub.is_empty() && sup.is_empty() {
        return base;
    }
    let (down, up) = script_shifts(&base, !base.is_text(), &sub, &sup, style, ctx);
    let column = sub.width.max(sup.width);
    let (sub_at, sup_at) = (column - sub.width, column - sup.width);
    let base_at = column + ctx.consts.space_after_script * ctx.em(style);
    let mut out = MathBox {
        slant: base.slant,
        ..base.ends()
    };
    out.absorb(sup, sup_at, -up);
    out.absorb(sub, sub_at, down);
    out.absorb(base, base_at, 0.0);
    out
}

/// `base` with one limit centred below it and one above, half of its slant to
/// the left and to the right of its middle. An empty one is none.
fn with_limits(
    base: MathBox,
    under: MathBox,
    over: MathBox,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    let (c, em) = (&ctx.consts, ctx.em(style));
    let up = base.ascent
        + (c.upper_limit_baseline_rise_min * em).max(c.upper_limit_gap_min * em + over.descent);
    let down = base.descent
        + (c.lower_limit_baseline_drop_min * em).max(c.lower_limit_gap_min * em + under.ascent);
    let (middle, lean) = (base.width / 2.0, base.slant / 2.0);
    let over_at = middle + lean - over.width / 2.0;
    let under_at = middle - lean - under.width / 2.0;
    let left = over_at.min(under_at).min(0.0);
    let mut out = base.ends();
    out.absorb(base, -left, 0.0);
    out.absorb(over, over_at - left, -up);
    out.absorb(under, under_at - left, down);
    out
}

// ─── fractions ───────────────────────────────────────────────────────────────

/// Lay out the four fractions of §22.1.3.4 `ST_FType`.
fn layout_fraction(f: &Fraction, style: Style, ctx: &MathContext) -> MathBox {
    let kind = f.fraction_type.unwrap_or(FractionType::Bar);
    let part = match kind {
        FractionType::Bar | FractionType::NoBar => ctx.stacked_part(style),
        FractionType::Skewed => style.part(),
        FractionType::Linear => style,
    };
    let num = layout_zone(&f.numerator, part, ctx);
    let den = layout_zone(&f.denominator, part.cramped(), ctx);
    match kind {
        FractionType::Bar => stacked_fraction(num, den, true, style, ctx),
        FractionType::NoBar => stacked_fraction(num, den, false, style, ctx),
        FractionType::Skewed => skewed_fraction(num, den, style, ctx),
        FractionType::Linear => {
            let slash = glyph_box(FRACTION_SLASH, &ctx.run(style), ctx);
            row([num, slash.centred(ctx.axis(style)), den], style, ctx)
        }
    }
}

const FRACTION_SLASH: &str = "\u{2044}";

/// `num` over `den`, with the fraction's bar between them on the axis or none.
fn stacked_fraction(
    num: MathBox,
    den: MathBox,
    bar: bool,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    let (c, em, axis) = (&ctx.consts, ctx.em(style), ctx.axis(style));
    let display = style.display && !ctx.settings.small_fractions;
    let thickness = (c.fraction_rule_thickness * em).max(1.0);

    // How far the baselines of the two parts are from the fraction's own.
    let (up, down) = if bar {
        let (up, down, above, below) = if display {
            (
                c.fraction_numerator_display_style_shift_up,
                c.fraction_denominator_display_style_shift_down,
                c.fraction_num_display_style_gap_min,
                c.fraction_denom_display_style_gap_min,
            )
        } else {
            (
                c.fraction_numerator_shift_up,
                c.fraction_denominator_shift_down,
                c.fraction_numerator_gap_min,
                c.fraction_denominator_gap_min,
            )
        };
        let half = thickness / 2.0;
        (
            (up * em).max(axis + half + above * em + num.descent),
            (down * em).max(den.ascent + below * em + half - axis),
        )
    } else {
        let (up, down, gap) = if display {
            (
                c.stack_top_display_style_shift_up,
                c.stack_bottom_display_style_shift_down,
                c.stack_display_style_gap_min,
            )
        } else {
            (
                c.stack_top_shift_up,
                c.stack_bottom_shift_down,
                c.stack_gap_min,
            )
        };
        let clear = (up + down) * em - num.descent - den.ascent;
        let more = (gap * em - clear).max(0.0) / 2.0;
        (up * em + more, down * em + more)
    };

    let width = num.width.max(den.width);
    let (num_at, den_at) = ((width - num.width) / 2.0, (width - den.width) / 2.0);
    let mut out = MathBox::empty().of(AtomClass::Inner);
    out.absorb(num, num_at, -up);
    out.absorb(den, den_at, down);
    if bar {
        out.rule(0.0, -axis, width, thickness, ctx);
    }
    out.width = width;
    out
}

/// `num` over the axis and `den` under it to its right, with a slash in the gap
/// between them. Declared: it is at least two thirds as tall as both together.
/// The sizes a font has of it are far apart, and one that has to be as tall
/// would often reach well past them.
fn skewed_fraction(num: MathBox, den: MathBox, style: Style, ctx: &MathContext) -> MathBox {
    let (c, em, axis) = (&ctx.consts, ctx.em(style), ctx.axis(style));
    let (across, half) = (
        c.skewed_fraction_horizontal_gap * em,
        c.skewed_fraction_vertical_gap * em / 2.0,
    );
    let (up, down) = (axis + half + num.descent, den.ascent + half - axis);
    let (above, below) = (up + num.ascent, down + den.descent);
    let slash = ctx.stretch(FRACTION_SLASH, (above + below) / 1.5, true, style);
    let slash = slash.centred((above - below) / 2.0);
    let middle = num.width + across / 2.0;
    let slash_at = (middle - slash.width / 2.0).max(0.0);
    let den_at = num.width + across;
    let mut out = MathBox::empty().of(AtomClass::Inner);
    out.absorb(num, 0.0, -up);
    out.absorb(slash, slash_at, 0.0);
    out.absorb(den, den_at, down);
    out
}

// ─── n-ary operators (∑ ∫ ∏) ─────────────────────────────────────────────────

/// Is `op` an integral sign, of U+222B to U+2233 or U+2A0B to U+2A1C?
fn is_integral(op: &str) -> bool {
    op.chars()
        .next()
        .is_some_and(|c| matches!(c as u32, 0x222B..=0x2233 | 0x2A0B..=0x2A1C))
}

/// Lay out an n-ary object (§22.1.2.70): the operator, its limits, and what it
/// stands before. In a display equation the operator is of the size
/// DisplayOperatorMinHeight asks for, elsewhere it is a letter of its font. A line
/// can end in what it stands before (measured in Word).
fn layout_nary(n: &Nary, style: Style, ctx: &MathContext) -> Vec<MathBox> {
    let em = ctx.em(style);
    let operand = zone_parts(&n.base, style, ctx);
    let sub = layout_optional((!n.hide_sub).then_some(&n.subscript), style.sub(), ctx);
    let sup = layout_optional((!n.hide_sup).then_some(&n.superscript), style.sup(), ctx);

    let op_char = n.operator.as_deref().unwrap_or("\u{222B}"); // default ∫ (ECMA)
    let mut height = if style.display {
        ctx.consts.display_operator_min_height * em
    } else {
        0.0
    };
    if n.grow {
        let covers = operand.iter().map(|part| ctx.cover(part, style));
        height = covers.fold(height, f64::max);
    }
    let op = ctx.vstretch(op_char, height, style);

    // Outside a display equation the limits are at the right (§22.1.2.53). That
    // holds against an `m:limLoc` of `undOvr` too: measured in Word.
    let over = match n.limit_location {
        Some(at) => at == LimitLocation::UnderOver,
        None if is_integral(op_char) => ctx.settings.integral_limits_over,
        None => ctx.settings.nary_limits_over,
    };
    let op = if style.display && over {
        with_limits(op, sub, sup, style, ctx)
    } else {
        with_scripts(op, true, sub, sup, style, ctx)
    };
    let mut atoms = vec![op.of(AtomClass::Op)];
    atoms.extend(operand);
    let parts = row_parts(atoms, style, ctx);
    let (first, last) = (parts[0].first, parts[parts.len() - 1].last);
    as_object(parts, first, last, 1)
}

// ─── delimiters (stretchy brackets) ──────────────────────────────────────────

/// Lay out a bracket object (§22.1.2.24): what it holds, in brackets that reach
/// over it, centred on the axis, or from its top to its bottom if they are to
/// match it (§22.1.2.97). Those that are not to grow (§22.1.2.43) are letters.
/// One with brackets larger than that is spaced as a term of its own, which is
/// how the standard's equations are printed.
///
/// A line can end in it (measured in Word). Declared: its brackets reach over all it
/// holds then too, on whichever line that is, and a separator that is an operator is
/// one to break at.
fn layout_delimiter(d: &Delimiter, style: Style, ctx: &MathContext) -> Vec<MathBox> {
    use AtomClass::{Close, Inner, Open, Ord};
    let lay_out = |part| zone_parts(part, style, ctx);
    let held: Vec<Vec<MathBox>> = d.elements.iter().map(lay_out).collect();
    let most = |of: &dyn Fn(&MathBox) -> f64| held.iter().flatten().map(of).fold(0.0, f64::max);
    let (ascent, descent) = (most(&|part| part.ascent), most(&|part| part.descent));
    let (height, middle) = match d.shape {
        _ if !d.grow => (0.0, 0.0),
        DelimiterShape::Centered => (most(&|part| ctx.cover(part, style)), ctx.axis(style)),
        DelimiterShape::Match => (ascent + descent, (ascent - descent) / 2.0),
    };
    let mut tall = false;
    let mut bracket = |ch: Option<&str>, usual, class| {
        let ch = ch.unwrap_or(usual);
        let letter = ctx.vstretch(ch, 0.0, style);
        let grown = ctx.stretch(ch, height, true, style).centred(middle);
        let taller = grown.ascent + grown.descent > letter.ascent + letter.descent + 0.01;
        tall |= taller;
        if taller { grown } else { letter }.of(class)
    };
    let begin = bracket(d.begin_char.as_deref(), "(", Open);
    let end = bracket(d.end_char.as_deref(), ")", Close);
    // §22.1.2.95: with no `m:sepChr` the separator is U+2502. Declared: it
    // stays as it is, however tall the parts are.
    let sep = d.separator_char.as_deref().unwrap_or("\u{2502}");
    let class = sep.chars().next().map_or(Ord, |ch| char_class(ch, false));
    let mut atoms = vec![begin];
    for (i, parts) in held.into_iter().enumerate() {
        if i > 0 {
            atoms.push(glyph_box(sep, &ctx.run(style), ctx).of(class));
        }
        atoms.extend(parts);
    }
    atoms.push(end);
    let (first, last) = if tall { (Inner, Inner) } else { (Open, Close) };
    as_object(row_parts(atoms, style, ctx), first, last, 1)
}

// ─── radicals (√ + vinculum) ─────────────────────────────────────────────────

fn layout_radical(r: &Radical, style: Style, ctx: &MathContext) -> MathBox {
    let (c, em) = (&ctx.consts, ctx.em(style));
    let least = if style.display {
        c.radical_display_style_vertical_gap
    } else {
        c.radical_vertical_gap
    };
    let thickness = (c.radical_rule_thickness * em).max(1.0);
    let radicand = layout_zone(&r.base, style.cramped(), ctx);

    // The sign's ink holds the bar at its top. One taller than needed leaves
    // half of the difference over the radicand and the rest under it.
    let needed = radicand.ascent + radicand.descent + least * em + thickness;
    let sign = ctx.stretch("\u{221A}", needed, true, style);
    let height = sign.ascent + sign.descent;
    let gap = least * em + (height - needed).max(0.0) / 2.0;
    let top = radicand.ascent + gap + thickness;
    let bottom = height - top;

    // §22.1.2.88: the parser leaves the degree of a plain √ empty.
    let mut out = MathBox::empty();
    let mut at = 0.0;
    if !r.hide_degree && !r.degree.elements.is_empty() {
        let smallest = Style {
            size: Size::ScriptScript,
            ..style.sup()
        };
        let degree = layout_zone(&r.degree, smallest, ctx);
        let before = c.radical_kern_before_degree * em;
        at = (before + degree.width + c.radical_kern_after_degree * em).max(0.0);
        let dy = bottom - c.radical_degree_bottom_raise * height - degree.descent;
        out.absorb(degree, before, dy);
    }
    let dy = sign.ascent - top;
    let (sign_width, width) = (sign.width, radicand.width);
    out.absorb(sign, at, dy);
    out.absorb(radicand, at + sign_width, 0.0);
    out.rule(
        at + sign_width,
        thickness / 2.0 - top,
        width,
        thickness,
        ctx,
    );
    out.ascent = out.ascent.max(top + c.radical_extra_ascender * em);
    out
}

// ─── matrices and equation arrays ────────────────────────────────────────────

/// What stands in an empty cell of a matrix, as the matrices of §22.1.2.83 are
/// printed, which leaves how it looks open. Declared: in the colour of the text.
const PLACEHOLDER: &str = "\u{2B1A}";

/// A matrix (`m:m`): its cells on a grid whose columns are as wide as their
/// widest cell, or as `m:cSp` where that is more (§22.1.2.22), and each aligned
/// as its `m:mc` says (§22.1.2.65).
///
/// An empty cell has the room of its placeholder where that is hidden too: the
/// two matrices of §22.1.2.83 are printed with their columns as far apart.
fn layout_matrix(m: &Matrix, style: Style, ctx: &MathContext) -> MathBox {
    let pr = &m.properties;
    let em = ctx.em(style);
    let gap = match pr.column_gap.rule {
        SpacingRule::Single => em,
        SpacingRule::OneAndHalf => 1.5 * em,
        SpacingRule::Double => 2.0 * em,
        SpacingRule::Exactly => twips_to_px(pr.column_gap.value.into()),
        // Half ems, as the example of §22.1.2.18 counts them.
        SpacingRule::Multiple => f64::from(pr.column_gap.value) / 2.0 * em,
    };
    let placeholder = LazyCell::new(|| {
        let mut shown = glyph_box(PLACEHOLDER, &ctx.run(style), ctx);
        if pr.hide_placeholders {
            shown.nodes.clear();
        }
        shown
    });
    let cell = |zone| match layout_zone(zone, style, ctx) {
        cell if cell.is_empty() => placeholder.clone(),
        cell => cell,
    };
    let grid: Vec<Vec<MathBox>> = m
        .rows
        .iter()
        .map(|row| row.iter().map(cell).collect())
        .collect();
    let mut widths: Vec<f64> = Vec::new();
    for row in &grid {
        let least = twips_to_px(pr.min_column_width.into());
        widths.resize(widths.len().max(row.len()), least);
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = width.max(cell.width);
        }
    }
    let aligns = pr
        .columns
        .iter()
        .flat_map(|c| std::iter::repeat_n(c.align, c.count.into()))
        .chain(std::iter::repeat(ColumnAlign::Center));
    let columns: Vec<(f64, ColumnAlign)> = widths.into_iter().zip(aligns).collect();
    let total = columns.iter().map(|(width, _)| width + gap).sum::<f64>();
    let total = (total - gap).max(0.0);
    let rows = grid.into_iter().map(|row| {
        let mut out = MathBox::empty();
        let mut x = 0.0;
        for (cell, (width, align)) in row.into_iter().zip(&columns) {
            let spare = width - cell.width;
            let dx = match align {
                ColumnAlign::Left => 0.0,
                ColumnAlign::Center => spare / 2.0,
                ColumnAlign::Right => spare,
            };
            out.absorb(cell, x + dx, 0.0);
            x += width + gap;
        }
        // Every row is as wide as the grid, so that its columns line up.
        out.width = total;
        out
    });
    stack_rows(rows.collect(), pr.row_spacing, pr.base_align, style, ctx)
}

/// Equation array (`m:eqArr`): rows that line up at their marks (§22.1.2.34). In
/// a [`layout_delimiter`] it is the binomial.
///
/// The first mark of a row and every other one after it are align marks, each
/// under the same one of the rows above. The marks between are spacers: what a
/// row holds from one on stands as far from what is before it as its next align
/// mark needs. Declared: what has no align mark after it stays beside that.
///
/// A row with no mark is centred, as the examples of §22.1.2.34 and §22.1.2.92
/// are printed. Declared: so are the others, as one block, where it is wider.
fn layout_equation_array(e: &EquationArray, style: Style, ctx: &MathContext) -> MathBox {
    let rows = e.equations.iter().map(|z| layout_array_row(z, style, ctx));
    let mut rows: Vec<(MathBox, Vec<MarkAt>)> = rows.collect();
    // Where each align mark stands: as far from the one before it as in the row
    // that takes most there.
    let mut stops: Vec<f64> = Vec::new();
    for (_, marks) in &rows {
        let mut last = 0.0;
        for (i, (_, x)) in marks.iter().step_by(2).enumerate() {
            stops.resize(stops.len().max(i + 1), 0.0);
            stops[i] = stops[i].max(x - last);
            last = *x;
        }
    }
    stops.iter_mut().fold(0.0, |last, stop| {
        *stop += last;
        *stop
    });
    let mut block: f64 = 0.0;
    for (row, marks) in &mut rows {
        let mut by = 0.0;
        let shifts = parts(marks).enumerate().map(|(i, first)| {
            by = marks.get(2 * i).map_or(by, |(_, x)| stops[i] - x);
            (first, by)
        });
        let shifts: Vec<_> = shifts.collect();
        row.shift(&shifts, 1.0);
        row.width += by;
        if !marks.is_empty() {
            block = block.max(row.width);
        }
    }
    for (row, marks) in &mut rows {
        if !marks.is_empty() {
            row.width = block;
        }
    }

    let pr = &e.properties;
    let spread = if pr.max_distribution {
        spread_of(&rows, pr.object_distribution)
    } else {
        Vec::new()
    };
    let rows = rows.into_iter().map(|(row, _)| row).collect();
    MathBox {
        spread,
        ..stack_rows(rows, pr.row_spacing, pr.base_align, style, ctx)
    }
}

/// The first node of each part of a row that its spacer marks divide it into.
fn parts(marks: &[MarkAt]) -> impl Iterator<Item = usize> + '_ {
    let spacers = marks.iter().skip(1).step_by(2);
    std::iter::once(0).chain(spacers.map(|(first, _)| *first))
}

/// How an array of `rows` spreads over its line ([`MathBox::spread`]): evenly at
/// its spacers and its two ends, or at the spacers alone where its contents are
/// to reach both ends (`m:objDist`, §22.1.2.76), as the examples of §22.1.2.63
/// are printed. Declared: with no spacer it stays in the middle.
fn spread_of(rows: &[(MathBox, Vec<MarkAt>)], to_ends: bool) -> Vec<(usize, f64)> {
    let spacers = rows.iter().map(|(_, marks)| marks.len() / 2).max();
    let spacers = spacers.unwrap_or(0);
    let end = if to_ends && spacers > 0 { 0.0 } else { 1.0 };
    let mut spread = Vec::new();
    let mut nodes = 0;
    for (row, marks) in rows {
        spread.extend(parts(marks).enumerate().map(|(i, first)| {
            let part = match marks.is_empty() {
                true => 0.5,
                false => (end + i as f64) / (2.0 * end + spacers as f64),
            };
            (nodes + first, part)
        }));
        nodes += row.nodes.len();
    }
    spread
}

/// How far apart the rows of an array stand that is single spaced, from baseline
/// to baseline, in ems. It is the line of Cambria Math, by which the examples of
/// §22.1.2.92 and §22.1.2.93 are printed. That of the face drawn is 1 em.
const ROW_LINE: f64 = 1.1724;

/// `rows` one below another, each centred, their baselines as far apart as
/// `spacing` says (§22.1.2.93) and at `base` in line with what is beside them
/// (§22.1.2.9). The middle of their ink is on the math axis if that is `Center`.
///
/// "Exactly" counts twips, where §22.1.2.92 says points, and "multiple" half
/// lines, where §22.1.2.93 says lines (both measured in Word). Declared: they are
/// the least a row can be from the next, too, and rows too tall for that stand
/// as far apart, ink to ink, as the font has the parts of a stack.
fn stack_rows(
    rows: Vec<MathBox>,
    spacing: Spacing,
    base: BaseAlign,
    style: Style,
    ctx: &MathContext,
) -> MathBox {
    let em = ctx.em(style);
    let lines = |count: f64| count * ROW_LINE * em;
    let pitch = match spacing.rule {
        SpacingRule::Single => lines(1.0),
        SpacingRule::OneAndHalf => lines(1.5),
        SpacingRule::Double => lines(2.0),
        SpacingRule::Exactly => twips_to_px(spacing.value.into()),
        SpacingRule::Multiple => lines(f64::from(spacing.value) / 2.0),
    };
    let gap = if style.display {
        ctx.consts.stack_display_style_gap_min
    } else {
        ctx.consts.stack_gap_min
    };
    let width = rows.iter().map(|r| r.width).fold(0.0, f64::max);
    let mut out = MathBox::empty();
    let (mut y, mut above) = (0.0, None);
    for row in rows {
        if let Some(descent) = above.replace(row.descent) {
            y += pitch.max(descent + gap * em + row.ascent);
        }
        let dx = (width - row.width) / 2.0;
        out.absorb(row, dx, y);
    }
    match base {
        BaseAlign::Top => out,
        BaseAlign::Center => out.centred(ctx.axis(style)),
        BaseAlign::Bottom => out.moved(-y),
    }
}

/// One argument of an equation array, and its marks. An `&` in its own text is
/// one, never a character (§22.1.2.34). In a literal or a normal text run no
/// character has a meaning beyond itself (§22.1.2.58, §22.1.2.74).
fn layout_array_row(zone: &MathZone, style: Style, ctx: &MathContext) -> (MathBox, Vec<MarkAt>) {
    let plain = |r: &MathRun| r.properties.as_ref().is_some_and(|p| p.literal || p.normal);
    let mut atoms = Vec::new();
    for el in &zone.elements {
        match el {
            MathElement::Run(r) if r.text.contains('&') && !plain(r) => {
                for (i, text) in r.text.split('&').enumerate() {
                    if i > 0 {
                        atoms.push(MathBox::empty().of(AtomClass::Mark));
                    }
                    let run = MathRun {
                        text: text.to_string(),
                        ..r.clone()
                    };
                    let run = MathElement::Run(run);
                    atoms.extend(layout_element(&run, MathStyle::Italic, style, ctx));
                }
            }
            other => atoms.extend(layout_element(other, MathStyle::Italic, style, ctx)),
        }
    }
    atoms.retain(|b| !b.is_empty() || b.first == AtomClass::Mark);
    marked_row(
        atoms,
        style,
        &ctx.formatted(first(&zone.elements).flatten()),
    )
}

// ─── functions, marks, boxes ─────────────────────────────────────────────────

/// Function application (`m:func`): the function's name and its argument, spaced
/// as an operator and its operand.
fn layout_function(f: &Function, style: Style, ctx: &MathContext) -> MathBox {
    // A name's run that names no style is upright, as in the examples of
    // §22.1.2.37 and §22.1.2.39. Any other child keeps its own layout.
    let name = layout_elements(&f.name.elements, MathStyle::Plain, style, ctx);
    let argument = layout_zone(&f.argument, style, ctx);
    row([name.of(AtomClass::Op), argument], style, ctx)
}

/// Map an OMML accent codepoint to a SPACING display glyph the snapped-rect /
/// glyph paint path can render (combining marks won't stand alone). An unmapped
/// accent degrades to `^` rather than vanishing. `None` when `m:chr` is present
/// without a value, which means no accent (§22.1.2.20).
fn accent_glyph(chr: Option<&str>) -> Option<&'static str> {
    let c = chr.map_or(Some('\u{0302}'), |s| s.chars().next())?;
    Some(match c as u32 {
        0x0302 => "^",
        0x0303 => "~",
        0x0304 | 0x0305 => "\u{203E}", // ‾ overline
        0x0307 => "\u{02D9}",          // ˙ dot above
        0x0308 => "\u{00A8}",          // ¨ diaeresis
        0x0300 => "`",
        0x0301 => "\u{00B4}",  // ´ acute
        0x20D7 => "\u{2192}",  // → vector-arrow proxy
        _ => "^",
    })
}

/// Accent (`m:acc`): a glyph centred just above the ink of the base. It is laid
/// over it and takes no width of its own.
fn layout_accent(a: &Accent, style: Style, ctx: &MathContext) -> MathBox {
    let base = layout_zone(&a.base, style.cramped(), ctx);
    let Some(accent) = accent_glyph(a.character.as_deref()) else {
        return base;
    };
    let accent = glyph_box(accent, &ctx.run(style), ctx);
    let up = base.ascent + 0.05 * ctx.em(style) + accent.descent;
    base.marked(accent, -up)
}

/// Bar (`m:bar`): a rule as wide as its base, over it or under it (§22.1.2.84).
/// Declared: the parser puts it under where there is no `m:barPr` too, as that
/// clause says and Word does (measured). §22.1.2.8 says over.
fn layout_bar(b: &Bar, style: Style, ctx: &MathContext) -> MathBox {
    let (c, em) = (&ctx.consts, ctx.em(style));
    let mut out = layout_zone(&b.base, style.cramped(), ctx);
    let width = out.width;
    match b.position {
        VerticalPosition::Top => {
            let thickness = (c.overbar_rule_thickness * em).max(1.0);
            let y = out.ascent + c.overbar_vertical_gap * em + thickness / 2.0;
            out.rule(0.0, -y, width, thickness, ctx);
            out.ascent += c.overbar_extra_ascender * em;
        }
        VerticalPosition::Bottom => {
            let thickness = (c.underbar_rule_thickness * em).max(1.0);
            let y = out.descent + c.underbar_vertical_gap * em + thickness / 2.0;
            out.rule(0.0, y, width, thickness, ctx);
            out.descent += c.underbar_extra_descender * em;
        }
    }
    out
}

/// Group character (`m:groupChr`): a brace, an arrow or another character as wide
/// as its base, over it or under it (§22.1.2.84). By `m:vertJc` (§22.1.2.119)
/// either the base is on the baseline, or the character is.
///
/// The base is then at the size of a script, as the examples there are printed,
/// though §22.1.2.6 has it at its full size. The character is one of an operator
/// then, if it is one.
fn layout_group_char(g: &GroupChar, style: Style, ctx: &MathContext) -> MathBox {
    let ch = g.character.as_deref().unwrap_or("\u{23DF}"); // ⏟ underbrace
    let Some(first) = ch.chars().next() else {
        return layout_zone(&g.base, style, ctx); // §22.1.2.20: no character
    };
    let (c, em) = (&ctx.consts, ctx.em(style));
    let above = g.position == VerticalPosition::Top;
    if g.position != g.baseline {
        let base = layout_zone(&g.base, style, ctx);
        let mark = ctx.hstretch(ch, base.width, style);
        // As far from the base as in the font at least.
        let dy = if above {
            -(base.ascent + c.stretch_stack_gap_above_min * em + mark.descent).max(0.0)
        } else {
            (base.descent + c.stretch_stack_gap_below_min * em + mark.ascent).max(0.0)
        };
        return base.marked(mark, dy);
    }
    let part = if above { style.sub() } else { style.sup() };
    let base = layout_zone(&g.base, part, ctx);
    let mark = ctx.hstretch(ch, base.width, style);
    let dy = if above {
        let least = c.stretch_stack_bottom_shift_down * em;
        least.max(mark.descent + c.stretch_stack_gap_below_min * em + base.ascent)
    } else {
        let least = c.stretch_stack_top_shift_up * em;
        -least.max(mark.ascent + c.stretch_stack_gap_above_min * em + base.descent)
    };
    let width = mark.width.max(base.width);
    let mark = mark.widened(width).marked(base, dy);
    mark.of(char_class(first, false))
}

/// The name of a diagonal line in a [`MathNode::GlyphOutline`]: the character of
/// one.
const RISING: &str = "\u{2571}";
const FALLING: &str = "\u{2572}";

/// Border box (`m:borderBox`): what it holds, with a line at each edge that is
/// not hidden and each strike through it that is asked for (§22.1.2.12). As the
/// examples of §22.1.2.44 and §22.1.2.107 are printed, there is no room at a
/// hidden edge, and a diagonal strike ends in the corners.
fn layout_border_box(b: &BorderBox, style: Style, ctx: &MathContext) -> MathBox {
    let em = ctx.em(style);
    let pad = 0.15 * em;
    let thickness = (ctx.consts.overbar_rule_thickness * em).max(1.0);
    let half = thickness / 2.0;
    let room = |hidden: bool| if hidden { 0.0 } else { pad + thickness };
    let inner = layout_zone(&b.content, style, ctx);
    let left = room(b.hide_left);
    let width = left + inner.width + room(b.hide_right);
    let ascent = inner.ascent + room(b.hide_top);
    let descent = inner.descent + room(b.hide_bottom);
    let height = ascent + descent;
    let mut out = MathBox::empty();
    out.absorb(inner, left, 0.0);
    let middle = descent - height / 2.0;
    for (drawn, y) in [
        (!b.hide_top, half - ascent),
        (!b.hide_bottom, descent - half),
        (b.strike_horizontal, middle),
    ] {
        if drawn {
            out.rule(0.0, y, width, thickness, ctx);
        }
    }
    for (drawn, x) in [
        (!b.hide_left, half),
        (!b.hide_right, width - half),
        (b.strike_vertical, width / 2.0),
    ] {
        if drawn {
            out.nodes.push(MathNode::VRule {
                x,
                y: -ascent,
                thickness,
                height,
                color: ctx.color(),
            });
        }
    }
    for (drawn, ch, from, to) in [
        (b.strike_rising, RISING, descent, -ascent),
        (b.strike_falling, FALLING, -ascent, descent),
    ] {
        if drawn {
            // Half of the stroke's thickness, across it.
            let length = width.hypot(height).max(f64::MIN_POSITIVE);
            let (dx, dy) = ((to - from) / length * half, width / length * half);
            let segs = vec![
                PathSeg::Move(dx, from - dy),
                PathSeg::Line(width + dx, to - dy),
                PathSeg::Line(width - dx, to + dy),
                PathSeg::Line(-dx, from + dy),
                PathSeg::Close,
            ];
            out.nodes.push(MathNode::GlyphOutline {
                dx: 0.0,
                dy: 0.0,
                ch: ch.to_string(),
                pt_equiv: ctx.pt(style),
                color: ctx.color(),
                segs,
            });
        }
    }
    MathBox {
        width,
        ascent,
        descent,
        ..out
    }
}

/// Whether a line can end in a box: only where `m:noBreak` is there and off. Of a
/// box without it §22.1.2.73 says both that "breaks can occur inside box" and that
/// it is as if the element were on. Word keeps one whole (measured).
fn breaks_inside(pr: &BoxProperties) -> bool {
    pr.no_break == Some(false)
}

/// Box (`m:box`): what it holds, as one atom (§22.1.2.13), or as the parts that a
/// line can end between. It is a term, or an operator (§22.1.2.80) of the kind at
/// its ends, binary where that is no operator, or a differential (§22.1.2.29),
/// which has a thin space before it (measured in Word).
fn layout_box(b: &ooxml_omml::MathBox, style: Style, ctx: &MathContext) -> Vec<MathBox> {
    use AtomClass::{Bin, Inner, Op, Ord, Rel, Times};
    let pr = &b.properties;
    let parts = if breaks_inside(pr) {
        zone_parts(&b.content, style, ctx)
    } else {
        vec![layout_zone(&b.content, style, ctx)]
    };
    let operator = |class| match class {
        Op | Rel | Times => class,
        _ => Bin,
    };
    let last = parts.len() - 1;
    let (first, last) = match pr {
        _ if pr.operator => (operator(parts[0].first), operator(parts[last].last)),
        _ if pr.differential => (Inner, Ord),
        _ => (Ord, Ord),
    };
    as_object(parts, first, last, 0)
}

/// Phantom (`m:phant`): what it holds, not drawn if `m:show` says so (§22.1.2.96),
/// and with none of the sizes that are to be zero (§22.1.2.82). It is a term, or
/// spaced as what it holds if it is transparent (§22.1.2.117).
fn layout_phantom(p: &Phantom, style: Style, ctx: &MathContext) -> MathBox {
    let mut out = layout_zone(&p.content, style, ctx);
    if !p.transparent {
        out = out.of(AtomClass::Ord);
    }
    if !p.show {
        out.nodes.clear();
    }
    if p.zero_width {
        (out.width, out.slant) = (0.0, 0.0);
    }
    if p.zero_ascent {
        (out.ascent, out.letters) = (0.0, 0.0);
    }
    if p.zero_descent {
        (out.descent, out.letters) = (0.0, 0.0);
    }
    out
}

// ─── rendering ───────────────────────────────────────────────────────────────

/// Paint a laid-out math atom whose origin sits at `(x0, baseline)`. Reuses the
/// text glyph paint path wholesale (font + fill + shaped cluster walk) and draws
/// each fraction rule as a device-snapped `fill_rect`. What sets no colour of its
/// own is `auto`.
pub(crate) fn render_math_box(
    p: &dyn Painter,
    m: &MathBox,
    x0: f64,
    baseline: f64,
    auto: &str,
) -> Result<(), JsValue> {
    let ink = |color: &Option<String>| p.set_fill_style_str(color.as_deref().unwrap_or(auto));
    for node in &m.nodes {
        match node {
            MathNode::Glyph { dx, dy, style, text, shaped } => {
                p.set_font(&style.font_css());
                p.set_fill_style_str(if style.auto_color { auto } else { &style.color });
                let gx = x0 + dx;
                let gy = baseline + dy;
                // Math lays out left to right; its glyphs are placed one by one.
                paint_run_text(p, style, shaped.as_ref(), text, TextOrder::Ltr, gx, gy)?;
            }
            MathNode::Rule {
                x,
                y,
                w,
                thickness,
                color,
            } => {
                ink(color);
                p.fill_rect(x0 + x, baseline + y - thickness / 2.0, *w, *thickness);
            }
            MathNode::VRule {
                x,
                y,
                thickness,
                height,
                color,
            } => {
                // Centre the stroke on `x` (mirrors Rule centring `y` on its line)
                // so the vertical edge paints crisply through the same device-snap
                // Painter path as every horizontal rule and glyph.
                ink(color);
                p.fill_rect(x0 + x - thickness / 2.0, baseline + y, *thickness, *height);
            }
            MathNode::GlyphOutline { dx, dy, color, segs, .. } => {
                // A MATH size-variant glyph (no cmap entry) painted by replaying
                // its outline through the EXISTING Painter path vocabulary — so it
                // rides DevicePainter's offset, NullPainter's no-op, and the
                // worker/replay display list with zero new opcodes.
                ink(color);
                render_glyph_outline(p, segs, x0 + dx, baseline + dy);
            }
        }
    }
    Ok(())
}

/// Replay a flattened glyph outline (device px, box-relative) offset to
/// `(ox, oy)` and fill it. This is the `fill_glyph_outline` primitive
/// realized on the existing trait path ops (no Path2D FFI, no new replay op).
fn render_glyph_outline(p: &dyn Painter, segs: &[PathSeg], ox: f64, oy: f64) {
    p.begin_path();
    for seg in segs {
        match *seg {
            PathSeg::Move(x, y) => p.move_to(ox + x, oy + y),
            PathSeg::Line(x, y) => p.line_to(ox + x, oy + y),
            PathSeg::Quad(cx, cy, x, y) => p.quadratic_curve_to(ox + cx, oy + cy, ox + x, oy + y),
            PathSeg::Cubic(c1x, c1y, c2x, c2y, x, y) => {
                p.bezier_curve_to(ox + c1x, oy + c1y, ox + c2x, oy + c2y, ox + x, oy + y)
            }
            PathSeg::Close => p.close_path(),
        }
    }
    p.fill();
}
