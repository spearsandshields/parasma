//! The canvas paint seam (a trait so draws can be recorded off-thread): `Painter` is THE
//! backend-abstract drawing surface. The direct impl is `CanvasPainter` (a
//! thin forwarder to `CanvasRenderingContext2d`, byte-for-byte the old direct
//! `ctx.*` calls). Off-main-thread rendering adds a second impl — a
//! `RecordingPainter` that captures
//! the same primitive stream as a serializable display list — so the WML/SML/PML
//! render code (which now takes `p: &dyn Painter` instead of a concrete ctx) can
//! be driven inside a Web Worker that has no `CanvasRenderingContext2d`. The
//! main thread then REPLAYS that list onto its real canvas (GPU preserved, no
//! font fork). Trait methods are `&self` + interior-mutable backends (the
//! recording impl uses a `RefCell<Vec<…>>`) so the render call sites stay an
//! exact `ctx.` → `p.` rename with no borrow-checker churn — `&dyn Painter` is a
//! drop-in for the old `&CanvasRenderingContext2d`.
//!
//! Method names mirror `web_sys::CanvasRenderingContext2d` 1:1 so the relocation
//! is mechanical. The trait is deliberately web_sys-FREE so a `RecordingPainter`
//! can implement it in a Web Worker (which has no `CanvasRenderingContext2d`):
//! `draw_image` takes a string KEY, not an `ImageBitmap` (the worker holds no
//! bitmaps — the main thread resolves the key at replay time). One method is not
//! a primitive draw and gates the worker port: `measure_text_width` (a sync
//! browser query — for a chart's legend, and WordArt text, a watermark's
//! among it, whose face lacks its characters; the recording backend returns
//! 0.0). `RunStyle`, what a run of Word text looks like, lives here for
//! `paint_glyph_run`; the style-cascade `impl RunStyle` block stays in lib.rs
//! (classification/policy split). Cells and slides have none of its effects, and
//! draw their text as it is.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use wasm_bindgen::JsValue;
use web_sys::{CanvasRenderingContext2d, ImageBitmap};

use super::displaylist::{encode_display_list, DisplayList, DrawCmd};
use super::transform::{Mat, Xywh};
use super::units::pt_to_px;

/// An underline style (§17.18.99 `ST_Underline`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Underline {
    None,
    Single,
    /// Under the words, not the spaces between them.
    Words,
    Double,
    Thick,
    Dotted,
    DottedHeavy,
    Dash,
    DashedHeavy,
    DashLong,
    DashLongHeavy,
    DotDash,
    DashDotHeavy,
    DotDotDash,
    DashDotDotHeavy,
    Wave,
    WavyHeavy,
    WavyDouble,
}

impl Underline {
    /// The seven families the clipboard's HTML flavour distinguishes.
    pub(crate) fn family(self) -> Underline {
        use Underline as U;
        match self {
            U::Words => U::Single,
            U::DottedHeavy => U::Dotted,
            U::DashedHeavy | U::DashLong | U::DashLongHeavy | U::DotDash | U::DashDotHeavy
            | U::DotDotDash | U::DashDotDotHeavy => U::Dash,
            U::WavyHeavy | U::WavyDouble => U::Wave,
            other => other,
        }
    }

    /// The style's name in `ST_Underline`.
    pub(crate) fn name(self) -> &'static str {
        use Underline as U;
        match self {
            U::None => "none", U::Single => "single", U::Words => "words",
            U::Double => "double", U::Thick => "thick", U::Dotted => "dotted",
            U::DottedHeavy => "dottedHeavy", U::Dash => "dash", U::DashedHeavy => "dashedHeavy",
            U::DashLong => "dashLong", U::DashLongHeavy => "dashLongHeavy", U::DotDash => "dotDash",
            U::DashDotHeavy => "dashDotHeavy", U::DotDotDash => "dotDotDash",
            U::DashDotDotHeavy => "dashDotDotHeavy", U::Wave => "wave",
            U::WavyHeavy => "wavyHeavy", U::WavyDouble => "wavyDouble",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VertAlign {
    Baseline,
    Superscript,
    Subscript,
}

impl VertAlign {
    /// How far the text is over its baseline, as a share of its own size.
    pub(crate) fn rise(self) -> f64 {
        match self {
            VertAlign::Superscript => 0.5,
            VertAlign::Subscript => -0.25,
            VertAlign::Baseline => 0.0,
        }
    }
}

/// The size of raised or lowered text (§17.3.2.42, §18.4.14 `vertAlign`) as a
/// share of the size that its font has otherwise.
pub(crate) const SCRIPT_SCALE: f64 = 0.583;

/// How far a line under a text is below its baseline, and one through it above, as
/// shares of its size. Declared: they are not the font's own underline metrics.
pub(crate) const UNDERLINE_DROP: f64 = 0.15;
pub(crate) const STRIKE_RISE: f64 = 0.3;

/// How many pixels the second of two such lines is below the first.
pub(crate) const SECOND_LINE_PX: f64 = 2.0;

/// Kerning for a run, relative to the canvas the run is drawn on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kerning {
    /// Shape with the font's kerning and draw with whatever the canvas does
    /// (PresentationML and SpreadsheetML text, which never changes it).
    HostDefault,
    /// No kerning: Word's default for a run with no applicable `w:kern`.
    Off,
    /// Kerning on: a Word run whose `w:kern` threshold its size reaches.
    On,
}

/// The OpenType features a run is shaped AND drawn with. The engine measures
/// with rustybuzz and the browser draws with its own shaper, so both sides
/// read this one value; if they disagreed, words would be placed for one width
/// and drawn at another.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct GlyphFeatures {
    pub(crate) kerning: Kerning,
    /// Standard and contextual ligatures (`liga`, `clig`, `calt`), as the
    /// text is set with them.
    pub(crate) ligatures: bool,
    /// The run's own setting of them, which settles whatever other text takes
    /// its formatting ([`Self::for_text`]).
    run_ligatures: bool,
}

impl GlyphFeatures {
    /// The shaper's and the canvas's own defaults.
    pub(crate) const HOST_DEFAULT: Self = Self::new(Kerning::HostDefault, true);

    /// The features a run asks for.
    pub(crate) const fn new(kerning: Kerning, ligatures: bool) -> Self {
        Self {
            kerning,
            ligatures,
            run_ligatures: ligatures,
        }
    }

    pub(crate) fn kerns(self) -> bool {
        !matches!(self.kerning, Kerning::Off)
    }

    /// These features as `text` is set with them. A run's ligature setting
    /// governs only text wholly in scripts whose ligatures are optional:
    /// Latin, Greek, Cyrillic and their punctuation and symbols. Any other
    /// text keeps its ligatures, which joining scripts depend on; Word's
    /// default of no standard ligatures is a choice for Latin text. Declared,
    /// not measured in Word: Latin letters in a run marked `rtl` or `cs`
    /// follow the setting too, though the complex-script face sets them.
    /// Whoever measures a text settles its features with this, and the canvas
    /// draws what they settled.
    pub(crate) fn for_text(self, text: &str) -> Self {
        let optional = |c: char| {
            (c as u32) < 0x0590 || (0x1E00..=0x1FFF).contains(&(c as u32)) || (0x2000..=0x2BFF).contains(&(c as u32))
        };
        Self {
            ligatures: self.run_ligatures || !text.chars().all(optional),
            ..self
        }
    }
}

/// Insert a zero-width non-joiner between the characters of `text`, so the
/// browser forms no ligatures when it draws it. A combining mark is never
/// separated from its base. Only for text whose settled features turn
/// ligatures off (`GlyphFeatures::for_text`), which no joining script's does.
pub(crate) fn block_ligatures(text: &str) -> std::borrow::Cow<'_, str> {
    let joins_previous = |c: char| {
        matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x200C | 0x200D)
    };
    if text.chars().count() < 2 {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() * 2);
    for (i, c) in text.chars().enumerate() {
        if i > 0 && !joins_previous(c) {
            out.push('\u{200C}');
        }
        out.push(c);
    }
    std::borrow::Cow::Owned(out)
}

#[derive(Clone)]
pub(crate) struct RunStyle {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) font_pt: f64,
    pub(crate) family: String,
    /// East Asian (`eastAsia`) and Complex Script (`cs`) font-slot families,
    /// resolved per §17.3.2.26; default to `family` when the run sets no such
    /// slot. `run_is_complex` records `<w:cs/>`/`<w:rtl/>` (step 2 of the slot
    /// algorithm). `collect_items` segments a run by Unicode script and stamps
    /// the slot family onto each segment's item via `family`.
    pub(crate) family_east_asia: String,
    pub(crate) family_complex: String,
    pub(crate) run_is_complex: bool,
    pub(crate) color: String,
    /// Word: the run's colour is automatic (`w:color` absent or `auto`,
    /// §17.3.2.6), so `color` is the default and the page pass may turn it
    /// white over a dark background.
    pub(crate) auto_color: bool,
    pub(crate) underline: Underline,
    /// The underline's own colour (§17.3.2.40 `w:u@color`); `None` is the
    /// text colour.
    pub(crate) underline_color: Option<String>,
    pub(crate) strikethrough: bool,
    pub(crate) double_strike: bool,
    pub(crate) vert_align: VertAlign,
    pub(crate) highlight: Option<String>,
    pub(crate) run_shading: Option<String>,
    pub(crate) char_spacing_px: f64,
    pub(crate) all_caps: bool,
    pub(crate) small_caps: bool,
    pub(crate) vanish: bool,
    /// Hollow glyphs — painted as a stroked outline instead of filled (§17.3.2.23).
    pub(crate) outline: bool,
    /// Drop shadow behind the text (§17.3.2.31).
    pub(crate) shadow: bool,
    /// Raised / embossed appearance (§17.3.2.13).
    pub(crate) emboss: bool,
    /// Engraved / pressed-in appearance (§17.3.2.18).
    pub(crate) imprint: bool,
    /// Baseline raise (+) / lower (−) in px from `w:position` (§17.3.2.24).
    /// Independent of super/subscript, which scale the font; this just shifts.
    pub(crate) baseline_shift_px: f64,
    /// Kerning and ligatures, for both the measuring shaper and the canvas.
    pub(crate) glyph_features: GlyphFeatures,
    /// The face whose ascent and descent size this run's line box, when it is
    /// not `family`: text drawn in a substitute face whose metrics stand in for
    /// no real font's (a symbol font's re-encoded characters) keeps its base
    /// text face's. `None` means `family`.
    pub(crate) line_metrics_family: Option<String>,
    /// A box round the run's text (boxed: rare).
    pub(crate) border: Option<Box<crate::engine::border::RunBorder>>,
}

impl Default for RunStyle {
    /// The neutral run style: no emphasis, the default font size/text colour, and
    /// empty font-slot families. Cannot be `#[derive]`d because `font_pt` and
    /// `color` are non-Rust-defaults (`DEFAULT_FONT_PT` / `DEFAULT_TEXT_COLOR`).
    /// This is the single source for the `RunStyle::marker` test helper and every
    /// neutral-style literal that previously spelled these values out by hand.
    fn default() -> Self {
        RunStyle {
            bold: false,
            italic: false,
            font_pt: crate::engine::fonts::DEFAULT_FONT_PT,
            family: String::new(),
            family_east_asia: String::new(),
            family_complex: String::new(),
            run_is_complex: false,
            color: crate::DEFAULT_TEXT_COLOR.to_owned(),
            auto_color: true,
            underline: Underline::None,
            underline_color: None,
            strikethrough: false,
            double_strike: false,
            vert_align: VertAlign::Baseline,
            highlight: None,
            run_shading: None,
            char_spacing_px: 0.0,
            all_caps: false,
            small_caps: false,
            vanish: false,
            outline: false,
            shadow: false,
            emboss: false,
            imprint: false,
            baseline_shift_px: 0.0,
            glyph_features: GlyphFeatures::HOST_DEFAULT,
            line_metrics_family: None,
            border: None,
        }
    }
}

#[cfg(test)]
impl RunStyle {
    /// Serialize every field into the oracle ITEM stream.
    ///
    /// The opening exhaustive destructure (NO rest-dots) is a COMPILE-TIME
    /// completeness guard, the pattern `CellStyle::hash_into` (sml/model.rs)
    /// established: adding a field to `RunStyle` fails to compile until it is
    /// bound and emitted here. Before this existed the oracle read ZERO of these
    /// 24 fields, so re-flagging every painted run bold, magenta, hidden or Comic
    /// Sans left all 21 pinned hashes green (measured).
    ///
    /// Purely descriptive — no coordinates — because the ITEM stream is pinned
    /// separately from the LINE stream precisely so a repositioning cannot move it.
    pub(crate) fn dump_into(&self, out: &mut String) {
        use std::fmt::Write;
        let RunStyle {
            bold, italic, font_pt, family, family_east_asia, family_complex,
            run_is_complex, color, underline, strikethrough, double_strike,
            vert_align, highlight, run_shading, char_spacing_px, all_caps,
            small_caps, vanish, outline, shadow, emboss, imprint, baseline_shift_px,
            glyph_features, line_metrics_family, border,
            // An input to `color`: the page pass has already turned automatic
            // text white where it sits on a dark background, so `col` shows it.
            auto_color: _,
            underline_color,
        } = self;
        let kern = match glyph_features.kerning {
            Kerning::HostDefault => "host",
            Kerning::Off => "off",
            Kerning::On => "on",
        };
        let u = underline.name();
        let va = match vert_align {
            VertAlign::Baseline => "base",
            VertAlign::Superscript => "sup",
            VertAlign::Subscript => "sub",
        };
        let _ = write!(
            out,
            "b{} i{} pt{font_pt:.2} fam{family:?} ea{family_east_asia:?} cs{family_complex:?} \
             rcx{} col{color:?} u={u} st{} ds{} va={va} hl{} rs{} csp{char_spacing_px:.2} \
             caps{} smcaps{} vanish{} outline{} shadow{} emboss{} imprint{} bshift{baseline_shift_px:.2} \
             kern={kern} liga{}",
            *bold as u8, *italic as u8, *run_is_complex as u8, *strikethrough as u8,
            *double_strike as u8,
            highlight.as_deref().unwrap_or("-"), run_shading.as_deref().unwrap_or("-"),
            *all_caps as u8, *small_caps as u8, *vanish as u8, *outline as u8,
            *shadow as u8, *emboss as u8, *imprint as u8, glyph_features.ligatures as u8,
        );
        // Written only when set, so every run without one dumps as before.
        if let Some(m) = line_metrics_family {
            let _ = write!(out, " lmf{m:?}");
        }
        if let Some(c) = underline_color {
            let _ = write!(out, " ulc{c:?}");
        }
        if let Some(b) = border {
            let _ = write!(out, " bdr{}/{:.2}/{:?}/{:.2}", b.line.color, b.line.width_px, b.line.style, b.space_px);
        }
    }
}

/// The backend-abstract drawing surface. Method names mirror
/// `CanvasRenderingContext2d` so render code relocates as a pure `ctx.` → `p.`
/// rename. `&self` + interior-mutable backends keep the call sites borrow-clean.
/// Must stay object-safe (`&dyn Painter`): no generics, no `Self` returns.
pub(crate) trait Painter {
    // ── state stack ─────────────────────────────────────────────────────────
    fn save(&self);
    fn restore(&self);

    // ── paths ───────────────────────────────────────────────────────────────
    fn begin_path(&self);
    fn close_path(&self);
    fn move_to(&self, x: f64, y: f64);
    fn line_to(&self, x: f64, y: f64);
    fn rect(&self, x: f64, y: f64, w: f64, h: f64);
    fn arc(&self, x: f64, y: f64, radius: f64, start_angle: f64, end_angle: f64) -> Result<(), JsValue>;
    // Curve/transform ops: a complete Painter vocabulary, not all of it called on the
    // live render path (kept for display-list / off-thread parity).
    #[allow(dead_code)]
    fn arc_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) -> Result<(), JsValue>;
    #[allow(clippy::too_many_arguments)]
    fn ellipse_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        radius_x: f64,
        radius_y: f64,
        rotation: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) -> Result<(), JsValue>;
    #[allow(dead_code)]
    fn quadratic_curve_to(&self, cpx: f64, cpy: f64, x: f64, y: f64);
    #[allow(dead_code)]
    fn bezier_curve_to(&self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64);
    fn fill(&self);
    /// `fill` by the even-odd rule. Only a metafile asks for it, which is drawn on a canvas and
    /// never recorded.
    #[allow(dead_code)]
    fn fill_alternate(&self) {
        self.fill();
    }
    fn stroke(&self);
    fn clip(&self);

    // ── rects ─────────────────────────────────────────────────────────────--
    fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64);
    fn stroke_rect(&self, x: f64, y: f64, w: f64, h: f64);
    /// Fill the box from `(x0, y0)` to `(x1, y1)` with whole device pixels: each of
    /// its edges moves to the nearest one between two of them. Boxes that share
    /// an edge meet there, with nothing of what lies below between them.
    ///
    /// A `width` above 0 makes it a line from the one point to the other, which
    /// lie on one axis: as many device pixels wide as come closest, at least one.
    /// A line of width 1 lies after its place, one of 2 on both sides of it, and
    /// one of 3 has one unit before it and two after. It begins and ends as a line
    /// of width `ends` across it does, so that it does not stick out where it meets
    /// one. From a point to itself it is what a line of `width` down and one of
    /// `ends` across have in common there, which closes their corner.
    #[allow(dead_code)] // Only a sheet is drawn so.
    fn fill_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, ends: f64);
    /// A line with `ends` of 1 in dashes, in the stroke colour. Each dash and each gap
    /// of `dash` is whole device pixels long too. They are counted from `start` on the
    /// axis that the line lies on, at the line's beginning or before it, so that a part
    /// of a line has the dashes that the whole line has there.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)] // Only a sheet is drawn so.
    fn dash_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, start: f64, dash: &[f64]);
    /// Fill such a box with the pattern that was set last ([`Painter::set_pattern_fill`]).
    /// A tile of it, `size` pixels to a side, begins at `(x, y)`, and each pixel of the tile
    /// is a square of as many device pixels as come closest, at least one. So the
    /// pattern moves with that place, and boxes that name the same one join.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)] // Only a sheet is drawn so.
    fn pattern_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, x: f64, y: f64, size: f64);

    // ── text ──────────────────────────────────────────────────────────────--
    fn fill_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue>;
    fn stroke_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue>;

    // ── style state ─────────────────────────────────────────────────────────
    fn set_font(&self, value: &str);
    fn set_text_align(&self, value: &str);
    fn set_text_baseline(&self, value: &str);
    fn set_fill_style_str(&self, value: &str);
    fn set_stroke_style_str(&self, value: &str);
    fn set_line_width(&self, value: f64);
    fn set_global_alpha(&self, value: f64);
    fn set_shadow_color(&self, value: &str);
    // A shadow's offset and blur are given in the coordinates the caller
    // draws in, like every other length it passes. The canvas measures them
    // in DEVICE px instead — the one canvas state the current transform does
    // not apply — so the painter converts them by the transform's scale
    // (`CanvasPainter::device`), and the display list records what the caller
    // gave so the replay can convert them by the scale IT draws at.
    fn set_shadow_offset_x(&self, value: f64);
    fn set_shadow_offset_y(&self, value: f64);
    fn set_shadow_blur(&self, value: f64);

    // ── transform ─────────────────────────────────────────────────────────--
    fn translate(&self, x: f64, y: f64) -> Result<(), JsValue>;
    fn rotate(&self, angle: f64) -> Result<(), JsValue>;
    fn scale(&self, x: f64, y: f64) -> Result<(), JsValue>;
    #[allow(dead_code)] // absolute-transform op, kept for display-list parity
    fn set_transform(&self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Result<(), JsValue>;

    // ── images ────────────────────────────────────────────────────────────--
    /// Draw image `key` (a rel-id / cache key) into the dest rect. The backend
    /// resolves the key: `CanvasPainter` looks up its bitmap cache and falls back
    /// to the `[image]` placeholder on a miss; `RecordingPainter` records the key
    /// and the main-thread replay resolves it (the worker holds no bitmaps).
    fn draw_image(&self, key: &str, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue>;

    /// Draw part of image `key` into the dest rect: the part at `(sx, sy)`,
    /// `sw` × `sh`, in FRACTIONS of the bitmap's own width and height, already
    /// within it (0 to 1), so the engine never needs a bitmap's pixel size.
    /// The key resolves as for `draw_image`, and a miss draws the placeholder
    /// over the dest rect.
    #[allow(clippy::too_many_arguments)]
    fn draw_image_crop(&self, key: &str, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue>;

    /// Draw the part `src` of image `key` into `dest`, as [`Painter::draw_image_crop`] does,
    /// in the colours that `recolor` gives it
    /// ([`Recolor`](crate::engine::images::Recolor)). A painter that holds no
    /// bitmaps to change draws them as they are.
    fn draw_image_recolored(&self, key: &str, recolor: &str, src: Xywh, dest: Xywh) -> Result<(), JsValue> {
        let _ = recolor;
        self.draw_image_crop(key, src.0, src.1, src.2, src.3, dest.0, dest.1, dest.2, dest.3)
    }

    /// Draw an object with `effects` ([`Layered`](crate::engine::effect::Layered)): what the
    /// commands `object` draw, at a frame whose corner is the origin. `extent` is the width
    /// and the height of that frame, and how far its outline and all of its ink reach out of
    /// it. False, and nothing drawn, for a painter that cannot.
    fn draw_with_effects(&self, effects: &str, extent: (f64, f64, f64, f64), object: DisplayList) -> bool {
        let _ = (effects, extent, object);
        false
    }

    /// From here on (`on`), an image that is not there leaves its place empty: one that only
    /// fills or decorates, whose placeholder would hide what is under it. `save` and `restore`
    /// do not scope it.
    fn leave_missing_images(&self, on: bool);

    // ── worker-gating query (no recording equivalent) ───────────────────────────--
    /// Width of `text` under the currently-set font. A SYNC browser query with no
    /// recording equivalent: the recording backend returns 0.0, and a caller
    /// does without. For text the engine has no face for; the rest is measured
    /// by shaping it (`engine::fonts::FaceCache`).
    fn measure_text_width(&self, text: &str) -> f64;

    // ── gradient / pattern / dash (PML fidelity) ──────────────────────────────--
    // The five style primitives of slides and sheets that the display list carries
    // for real (no solid approximation). The canvas backend builds the concrete
    // `CanvasGradient` / `CanvasPattern` via `js_sys::Reflect` (the dash/gradient/
    // pattern methods aren't in the armed web-sys surface); the recording backend
    // emits an opcode. Colours flow as resolved hex strings so the recorder never
    // holds a (main-thread-only, non-`Send`) `CanvasGradient`. `#[allow(dead_code)]`
    // — a docx-only build (ooxml-pml and ooxml-sml not linked)
    // leaves them uncalled, exactly like the curve/transform parity ops above.

    /// Set `fillStyle` to a LINEAR gradient with axis `(x0,y0)→(x1,y1)` and the
    /// given already-sorted `(position, colour)` stops (the caller resolves the
    /// box + angle into the endpoints). Canvas backend builds the gradient;
    /// recorder emits the opcode. `Err` = gradient surface unavailable — the
    /// caller then paints a solid.
    #[allow(dead_code)]
    fn set_linear_gradient(&self, x0: f64, y0: f64, x1: f64, y1: f64, stops: &[(f64, String)]) -> Result<(), JsValue>;

    /// Set `fillStyle` to a RADIAL gradient (inner circle `(x0,y0,r0)` → outer
    /// circle `(x1,y1,r1)`) with the given stops. See [`Painter::set_linear_gradient`].
    #[allow(dead_code, clippy::too_many_arguments)]
    fn set_radial_gradient(
        &self,
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
        stops: &[(f64, String)],
    ) -> Result<(), JsValue>;

    /// Set `fillStyle` to a repeating PATTERN rasterised from `tile` (a `bg`
    /// flood then the `fg` primitives), cached by `key`, which tells the tile and
    /// both colours from others. `Err` =
    /// pattern surface unavailable (`createPattern` null) — the caller then paints
    /// the fg/bg blend.
    #[allow(dead_code)]
    fn set_pattern_fill(&self, key: &str, tile: &crate::engine::pattern::PatternTile, fg: &str, bg: &str) -> Result<(), JsValue>;

    /// Set the line dash to `segments` (already scaled to px by the caller).
    #[allow(dead_code)]
    fn set_line_dash(&self, segments: &[f64]);

    /// Clear any line dash so following strokes are solid (`setLineDash([])`).
    #[allow(dead_code)]
    fn clear_line_dash(&self);

    /// Turn the canvas's own kerning on or off for the text drawn after it
    /// (`fontKerning`). Part of the canvas state, so `save`/`restore` scope it.
    fn set_font_kerning(&self, on: bool);

    /// Paint one glyph run at a baseline, honoring the outline/shadow/emboss/imprint
    /// run effects (§17.3.2.13/.18/.23/.31). The caller has already set the font and
    /// the run's fill colour; this leaves the fill colour unchanged for the normal
    /// path and restores it after the fake-3D paths so following draws are unaffected.
    fn paint_glyph_run(&self, style: &RunStyle, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        let text = if style.glyph_features.ligatures { std::borrow::Cow::Borrowed(text) } else { block_ligatures(text) };
        // A Word page sets kerning off once, at its top (`paint_wml_page`); a
        // run that kerns turns it back on for itself only.
        if style.glyph_features.kerning == Kerning::On {
            self.save();
            self.set_font_kerning(true);
            let r = self.paint_glyph_run_effects(style, &text, x, y);
            self.restore();
            return r;
        }
        self.paint_glyph_run_effects(style, &text, x, y)
    }

    /// `paint_glyph_run` once its features are in place: the run effects.
    fn paint_glyph_run_effects(&self, style: &RunStyle, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        let font_px = pt_to_px(style.font_pt);

        if style.outline {
            // Hollow glyphs — stroke the outline in the run colour, no fill.
            self.set_stroke_style_str(&style.color);
            self.set_line_width((font_px * 0.03).max(0.5));
            return self.stroke_text(text, x, y);
        }

        if style.emboss || style.imprint {
            // Fake 3D: a light highlight copy and a dark shadow copy offset in
            // opposite directions, with the glyph in a mid tone. On the white page
            // this reads as raised (emboss) or pressed-in (imprint, offsets flipped).
            let d = (font_px * 0.04).max(0.7);
            let (hi, sh) = if style.emboss { ((-d, -d), (d, d)) } else { ((d, d), (-d, -d)) };
            self.set_fill_style_str("rgba(255,255,255,0.75)");
            self.fill_text(text, x + hi.0, y + hi.1)?;
            self.set_fill_style_str("rgba(0,0,0,0.35)");
            self.fill_text(text, x + sh.0, y + sh.1)?;
            self.set_fill_style_str("#9a9a9a");
            self.fill_text(text, x, y)?;
            self.set_fill_style_str(&style.color);
            return Ok(());
        }

        if style.shadow {
            self.set_shadow_color("rgba(0,0,0,0.45)");
            self.set_shadow_offset_x(font_px * 0.06);
            self.set_shadow_offset_y(font_px * 0.06);
            self.set_shadow_blur(font_px * 0.03);
            self.fill_text(text, x, y)?;
            // Clear so the shadow does not bleed into later draws on this context.
            self.set_shadow_color("rgba(0,0,0,0)");
            self.set_shadow_offset_x(0.0);
            self.set_shadow_offset_y(0.0);
            self.set_shadow_blur(0.0);
            return Ok(());
        }

        self.fill_text(text, x, y)
    }
}

/// The real-canvas backend: every method forwards verbatim to the wrapped
/// `CanvasRenderingContext2d`, so output is byte-for-byte the pre-trait code.
/// The three exceptions are a shadow's offset and blur, which the canvas
/// measures in device px rather than the coordinates everything else is drawn
/// in, so [`CanvasPainter::device`] converts them.
/// Holds the bitmap cache so `draw_image` can resolve a key (the lookup +
/// placeholder fallback that used to live at each render call site).
pub(crate) struct CanvasPainter<'a> {
    ctx: &'a CanvasRenderingContext2d,
    images: &'a HashMap<String, ImageBitmap>,
    /// The patterns that this paint has set so far, each a rasterised tile, by the key
    /// that the caller names it with ([`Painter::set_pattern_fill`]).
    pattern_cache: RefCell<HashMap<String, JsValue>>,
    /// What [`CanvasPainter::matrix`] read, until the transform changes.
    matrix: Cell<Option<Mat>>,
    /// Whether an image that is not there has no placeholder.
    leaves_missing: Cell<bool>,
    /// What the replay has left of its work for this paint, which it keeps itself.
    allowance: js_sys::Object,
}

thread_local! {
    /// The page's replay of a display list ([`set_replay`]).
    static REPLAY: RefCell<Option<js_sys::Function>> = const { RefCell::new(None) };
}

/// Have the page's own replay of a display list draw what only it can: it works on
/// the pixels of a picture, for the canvas here and for the lists of a worker alike.
pub(crate) fn set_replay(replay: js_sys::Function) {
    REPLAY.set(Some(replay));
}

/// `matrix`, if it neither turns nor mirrors what is drawn.
fn upright(matrix: Option<Mat>) -> Mat {
    matrix.filter(|m| m.b == 0.0 && m.c == 0.0 && m.a > 0.0 && m.d > 0.0).unwrap_or(Mat::IDENTITY)
}

/// The nearest place between two pixels. The same edge of two boxes, worked out two
/// ways, may differ in its last bits.
fn near(at: f64) -> f64 {
    (at + 0.5 + 1e-6).floor()
}

/// The dashes of [`Painter::dash_on_pixels`] for a line that begins at `from`, and how
/// far into them that is, in the units it is drawn in.
///
/// MIRRORED in packages/parasma-core/src/replay.ts, as [`on_pixels`] is.
pub(crate) fn dashes_on_pixels(matrix: Option<Mat>, down: bool, from: f64, start: f64, dash: &[f64]) -> (Vec<f64>, f64) {
    let m = upright(matrix);
    let (scale, shift) = if down { (m.d, m.f) } else { (m.a, m.e) };
    let dash: Vec<f64> = dash.iter().map(|part| near(part * scale).max(1.0)).collect();
    let past = near(from * scale + shift) - near(start * scale + shift);
    let offset = past % dash.iter().sum::<f64>() / scale;
    (dash.into_iter().map(|part| part / scale).collect(), offset)
}

/// How [`Painter::pattern_on_pixels`] lays its tiles, in the units it is drawn in: the
/// width and the height of a pixel of them, and a corner of one. That is the corner next
/// to the canvas's own, so that it is exact in the numbers of a canvas however far a
/// sheet is scrolled.
///
/// MIRRORED in packages/parasma-core/src/replay.ts, as [`on_pixels`] is.
pub(crate) fn tile_on_pixels(matrix: Option<Mat>, x: f64, y: f64, size: f64) -> [f64; 4] {
    let m = upright(matrix);
    let axis = |at: f64, scale: f64, shift: f64| {
        let pixel = near(scale).max(1.0);
        let tile = size * pixel;
        (pixel / scale, ((near(at * scale + shift) % tile + tile) % tile - shift) / scale)
    };
    let ((a, e), (d, f)) = (axis(x, m.a, m.e), axis(y, m.d, m.f));
    [a, d, e, f]
}

/// The rectangle that [`Painter::fill_on_pixels`] fills on a canvas which draws
/// with `matrix`, in the units it is drawn in. On one that turns or mirrors what
/// it draws, or does not tell, a pixel is taken to be one of these units.
///
/// MIRRORED by `onPixels` in packages/parasma-core/src/replay.ts, so that the
/// canvas here and the replay of a worker's list fill the same pixels. The
/// display-list golden holds the two together.
pub(crate) fn on_pixels(matrix: Option<Mat>, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, ends: f64) -> Xywh {
    let m = upright(matrix);
    let axis = |from: f64, to: f64, wide: f64, scale: f64, shift: f64| {
        let thick = if wide > 0.0 { near(wide * scale).max(1.0) } else { 0.0 };
        let before = near((wide / 2.0).floor() * scale);
        let start = near(from * scale + shift) - before;
        let end = near(to * scale + shift) - before + thick;
        ((start - shift) / scale, (end - start) / scale)
    };
    let (across, along) = if x0 == x1 { (width, ends) } else { (ends, width) };
    let ((x, w), (y, h)) = (axis(x0, x1, across, m.a, m.e), axis(y0, y1, along, m.d, m.f));
    (x, y, w, h)
}

impl<'a> CanvasPainter<'a> {
    pub(crate) fn new(ctx: &'a CanvasRenderingContext2d, images: &'a HashMap<String, ImageBitmap>) -> Self {
        Self { ctx, images, pattern_cache: RefCell::new(HashMap::new()), matrix: Cell::new(None), leaves_missing: Cell::new(false), allowance: js_sys::Object::new() }
    }

    /// Have the page draw `cmd` on this canvas ([`set_replay`]). False, and nothing drawn,
    /// where it gave no replay.
    fn replay(&self, cmd: DrawCmd) -> bool {
        let Some(replay) = REPLAY.with_borrow(Clone::clone) else { return false };
        let (ops, strings) = encode_display_list(&vec![DrawCmd::LeaveMissingImages(self.leaves_missing.get()), cmd]);
        let images = js_sys::Map::new();
        let strings: js_sys::Array = strings.iter().map(|text| {
            let js = JsValue::from_str(text);
            if let Some(bitmap) = self.images.get(text) {
                images.set(&js, bitmap);
            }
            js
        }).collect();
        let ops = js_sys::Float64Array::from(&ops[..]);
        let args = js_sys::Array::of5(self.ctx, &ops, &strings, &images, &JsValue::UNDEFINED);
        args.push(&self.allowance);
        replay.apply(&JsValue::UNDEFINED, &args).is_ok()
    }

    fn missing_image(&self, x: f64, y: f64, w: f64, h: f64) -> Result<(), JsValue> {
        if self.leaves_missing.get() { Ok(()) } else { super::images::draw_image_placeholder(self, x, y, w, h) }
    }

    /// `value`, a length in the coordinates the caller draws in, in the device
    /// pixels a canvas shadow is measured in.
    ///
    /// `shadowOffsetX`, `shadowOffsetY` and `shadowBlur` are the only canvas
    /// lengths the current transform does NOT apply, so a shadow set in the
    /// page's own px draws the same size whatever the zoom — a sixth of its
    /// proper size at 600 %. Every caller gives its lengths in the coordinates
    /// it draws in, as it does for every other length, and this converts them
    /// by the scale the transform draws at: `sqrt(|det|)` of its matrix, which
    /// a rotation or a flip leaves alone (`Mat::uniform_scale`, the same
    /// reading the EMF pen width takes). A length of zero needs no conversion,
    /// so clearing a shadow asks the canvas nothing.
    ///
    /// `getTransform` goes through `js_sys::Reflect` for the same reason the
    /// gradient and dash methods below do: it is not in the armed web-sys
    /// surface (it would need the `DomMatrix` feature). An unreadable matrix
    /// leaves the length as it is.
    fn device(&self, value: f64) -> f64 {
        if value == 0.0 {
            return 0.0;
        }
        value * self.transform_scale().unwrap_or(1.0)
    }

    /// The scale the canvas transform draws at, `None` when `getTransform` or
    /// one of the matrix's four scale terms cannot be read.
    fn transform_scale(&self) -> Option<f64> {
        let scale = self.matrix()?.uniform_scale();
        scale.is_finite().then_some(scale).filter(|s| *s > 0.0)
    }

    /// The canvas transform, `None` when `getTransform` or one of its terms
    /// cannot be read. The canvas is asked once for each transform.
    fn matrix(&self) -> Option<Mat> {
        use wasm_bindgen::JsCast;
        if self.matrix.get().is_some() {
            return self.matrix.get();
        }
        let ctx_js: &JsValue = self.ctx.as_ref();
        let get: js_sys::Function = js_sys::Reflect::get(ctx_js, &"getTransform".into()).ok()?.dyn_into().ok()?;
        let m = get.call0(ctx_js).ok()?;
        let term = |name: &str| js_sys::Reflect::get(&m, &name.into()).ok().and_then(|v| v.as_f64());
        self.matrix.set(Some(Mat { a: term("a")?, b: term("b")?, c: term("c")?, d: term("d")?, e: term("e")?, f: term("f")? }));
        self.matrix.get()
    }

    /// Set the canvas line dash to `arr` via `js_sys::Reflect` (the dash method is
    /// not in the armed web-sys surface). Moved verbatim from the old
    /// `pml::call_set_line_dash`; drives both `set_line_dash` and `clear_line_dash`
    /// (both PML-only, so docx-only builds never call this — `#[allow(dead_code)]`).
    #[allow(dead_code)]
    fn call_set_line_dash(&self, arr: &js_sys::Array) -> Result<(), JsValue> {
        use wasm_bindgen::JsCast;
        let ctx_js: &JsValue = self.ctx.as_ref();
        let f: js_sys::Function = js_sys::Reflect::get(ctx_js, &"setLineDash".into())?.dyn_into()?;
        f.call1(ctx_js, arr)?;
        Ok(())
    }
}

impl Painter for CanvasPainter<'_> {
    fn save(&self) {
        self.ctx.save();
    }
    fn restore(&self) {
        self.matrix.set(None);
        self.ctx.restore();
    }
    fn begin_path(&self) {
        self.ctx.begin_path();
    }
    fn close_path(&self) {
        self.ctx.close_path();
    }
    fn move_to(&self, x: f64, y: f64) {
        self.ctx.move_to(x, y);
    }
    fn line_to(&self, x: f64, y: f64) {
        self.ctx.line_to(x, y);
    }
    fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.ctx.rect(x, y, w, h);
    }
    fn arc(&self, x: f64, y: f64, radius: f64, start_angle: f64, end_angle: f64) -> Result<(), JsValue> {
        self.ctx.arc(x, y, radius, start_angle, end_angle)
    }
    fn arc_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) -> Result<(), JsValue> {
        self.ctx
            .arc_with_anticlockwise(x, y, radius, start_angle, end_angle, anticlockwise)
    }
    fn ellipse_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        radius_x: f64,
        radius_y: f64,
        rotation: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) -> Result<(), JsValue> {
        self.ctx.ellipse_with_anticlockwise(
            x, y, radius_x, radius_y, rotation, start_angle, end_angle, anticlockwise,
        )
    }
    fn quadratic_curve_to(&self, cpx: f64, cpy: f64, x: f64, y: f64) {
        self.ctx.quadratic_curve_to(cpx, cpy, x, y);
    }
    fn bezier_curve_to(&self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64) {
        self.ctx.bezier_curve_to(cp1x, cp1y, cp2x, cp2y, x, y);
    }
    fn fill(&self) {
        self.ctx.fill();
    }
    fn fill_alternate(&self) {
        self.ctx.fill_with_canvas_winding_rule(web_sys::CanvasWindingRule::Evenodd);
    }
    fn stroke(&self) {
        self.ctx.stroke();
    }
    fn clip(&self) {
        self.ctx.clip();
    }
    fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.ctx.fill_rect(x, y, w, h);
    }
    fn stroke_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.ctx.stroke_rect(x, y, w, h);
    }
    fn fill_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, ends: f64) {
        let (x, y, w, h) = on_pixels(self.matrix(), x0, y0, x1, y1, width, ends);
        self.ctx.fill_rect(x, y, w, h);
    }
    fn dash_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, start: f64, dash: &[f64]) {
        let (x, y, w, h) = on_pixels(self.matrix(), x0, y0, x1, y1, width, 1.0);
        let down = x0 == x1;
        let (dash, offset) = dashes_on_pixels(self.matrix(), down, if down { y0 } else { x0 }, start, dash);
        self.ctx.save();
        self.set_line_dash(&dash);
        self.ctx.set_line_dash_offset(offset);
        self.ctx.set_line_width(if down { w } else { h });
        self.ctx.begin_path();
        let (x, y, w, h) = if down { (x + w / 2.0, y, 0.0, h) } else { (x, y + h / 2.0, w, 0.0) };
        self.ctx.move_to(x, y);
        self.ctx.line_to(x + w, y + h);
        self.ctx.stroke();
        self.ctx.restore();
    }
    fn pattern_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, x: f64, y: f64, size: f64) {
        let (left, top, w, h) = on_pixels(self.matrix(), x0, y0, x1, y1, 0.0, 0.0);
        let [a, d, e, f] = tile_on_pixels(self.matrix(), x, y, size);
        self.ctx.save();
        self.ctx.set_image_smoothing_enabled(false);
        let _ = self.ctx.transform(a, 0.0, 0.0, d, e, f);
        self.ctx.fill_rect((left - e) / a, (top - f) / d, w / a, h / d);
        self.ctx.restore();
    }
    fn fill_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        self.ctx.fill_text(text, x, y)
    }
    fn stroke_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        self.ctx.stroke_text(text, x, y)
    }
    fn set_font(&self, value: &str) {
        self.ctx.set_font(value);
    }
    fn set_text_align(&self, value: &str) {
        self.ctx.set_text_align(value);
    }
    fn set_text_baseline(&self, value: &str) {
        self.ctx.set_text_baseline(value);
    }
    fn set_fill_style_str(&self, value: &str) {
        self.ctx.set_fill_style_str(value);
    }
    fn set_stroke_style_str(&self, value: &str) {
        self.ctx.set_stroke_style_str(value);
    }
    fn set_line_width(&self, value: f64) {
        self.ctx.set_line_width(value);
    }
    fn set_global_alpha(&self, value: f64) {
        self.ctx.set_global_alpha(value);
    }
    fn set_shadow_color(&self, value: &str) {
        self.ctx.set_shadow_color(value);
    }
    fn set_shadow_offset_x(&self, value: f64) {
        self.ctx.set_shadow_offset_x(self.device(value));
    }
    fn set_shadow_offset_y(&self, value: f64) {
        self.ctx.set_shadow_offset_y(self.device(value));
    }
    fn set_shadow_blur(&self, value: f64) {
        self.ctx.set_shadow_blur(self.device(value));
    }
    fn translate(&self, x: f64, y: f64) -> Result<(), JsValue> {
        self.matrix.set(None);
        self.ctx.translate(x, y)
    }
    fn rotate(&self, angle: f64) -> Result<(), JsValue> {
        self.matrix.set(None);
        self.ctx.rotate(angle)
    }
    fn scale(&self, x: f64, y: f64) -> Result<(), JsValue> {
        self.matrix.set(None);
        self.ctx.scale(x, y)
    }
    fn set_transform(&self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Result<(), JsValue> {
        self.matrix.set(None);
        self.ctx.set_transform(a, b, c, d, e, f)
    }
    fn draw_image(&self, key: &str, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
        // Resolve the key against the bitmap cache; on a miss draw the same
        // `[image]` placeholder the render call sites used to draw inline.
        match self.images.get(key) {
            Some(bm) => self
                .ctx
                .draw_image_with_image_bitmap_and_dw_and_dh(bm, dx, dy, dw, dh),
            None => self.missing_image(dx, dy, dw, dh),
        }
    }
    fn draw_image_crop(&self, key: &str, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
        match self.images.get(key) {
            Some(bm) => {
                let (w, h) = (f64::from(bm.width()), f64::from(bm.height()));
                self.ctx.draw_image_with_image_bitmap_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
                    bm, sx * w, sy * h, sw * w, sh * h, dx, dy, dw, dh,
                )
            }
            None => self.missing_image(dx, dy, dw, dh),
        }
    }
    fn draw_image_recolored(&self, key: &str, recolor: &str, src: Xywh, dest: Xywh) -> Result<(), JsValue> {
        let cmd = || DrawCmd::DrawImageRecolored { key: key.to_owned(), recolor: recolor.into(), src, dest };
        if self.images.contains_key(key) && self.replay(cmd()) {
            return Ok(());
        }
        self.draw_image_crop(key, src.0, src.1, src.2, src.3, dest.0, dest.1, dest.2, dest.3)
    }
    fn draw_with_effects(&self, effects: &str, extent: (f64, f64, f64, f64), object: DisplayList) -> bool {
        self.replay(DrawCmd::DrawWithEffects { effects: effects.into(), extent, object })
    }
    fn leave_missing_images(&self, on: bool) {
        self.leaves_missing.set(on);
    }
    fn measure_text_width(&self, text: &str) -> f64 {
        self.ctx.measure_text(text).map(|m| m.width()).unwrap_or(0.0)
    }

    fn set_linear_gradient(&self, x0: f64, y0: f64, x1: f64, y1: f64, stops: &[(f64, String)]) -> Result<(), JsValue> {
        // Verbatim from the old `set_linear_gradient_fill_style` (minus the
        // axis math, now resolved by the caller): createLinearGradient(endpoints)
        // + addColorStop loop (source order) + set fillStyle. Reflect for the same
        // web-sys-feature reason as the old helper.
        use wasm_bindgen::JsCast;
        let ctx_js: &JsValue = self.ctx.as_ref();
        let create: js_sys::Function = js_sys::Reflect::get(ctx_js, &"createLinearGradient".into())?.dyn_into()?;
        let args = js_sys::Array::of4(&x0.into(), &y0.into(), &x1.into(), &y1.into());
        let grad = create.apply(ctx_js, &args)?;
        let add_stop: js_sys::Function = js_sys::Reflect::get(&grad, &"addColorStop".into())?.dyn_into()?;
        for (pos, hex) in stops {
            add_stop.call2(&grad, &(*pos).into(), &hex.as_str().into())?;
        }
        js_sys::Reflect::set(ctx_js, &"fillStyle".into(), &grad)?;
        Ok(())
    }

    fn set_radial_gradient(
        &self,
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
        stops: &[(f64, String)],
    ) -> Result<(), JsValue> {
        // Verbatim from the old `pml::paint_bg_radial` Reflect body (minus the
        // focus/radius math, now resolved by the caller).
        use wasm_bindgen::JsCast;
        let ctx_js: &JsValue = self.ctx.as_ref();
        let create: js_sys::Function = js_sys::Reflect::get(ctx_js, &"createRadialGradient".into())?.dyn_into()?;
        let args = js_sys::Array::new();
        for v in [x0, y0, r0, x1, y1, r1] {
            args.push(&v.into());
        }
        let grad = create.apply(ctx_js, &args)?;
        let add_stop: js_sys::Function = js_sys::Reflect::get(&grad, &"addColorStop".into())?.dyn_into()?;
        for (pos, hex) in stops {
            add_stop.call2(&grad, &(*pos).into(), &hex.as_str().into())?;
        }
        js_sys::Reflect::set(ctx_js, &"fillStyle".into(), &grad)?;
        Ok(())
    }

    fn set_pattern_fill(&self, key: &str, tile: &crate::engine::pattern::PatternTile, fg: &str, bg: &str) -> Result<(), JsValue> {
        // Verbatim from the old `pml::set_pattern_fill_style`: cache-hit → set the
        // stored pattern; else rasterise a same-size offscreen tile (bg flood, then
        // fg strokes/dots with lineCap "butt"), createPattern(…, "repeat"), set
        // fillStyle, and cache. Null pattern → Err (caller blends).
        use wasm_bindgen::JsCast;
        let ctx_js: &JsValue = self.ctx.as_ref();
        if let Some(pat) = self.pattern_cache.borrow().get(key) {
            js_sys::Reflect::set(ctx_js, &"fillStyle".into(), pat)?;
            return Ok(());
        }
        let win = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
        let doc = win.document().ok_or_else(|| JsValue::from_str("no document"))?;
        let canvas: web_sys::HtmlCanvasElement =
            doc.create_element("canvas")?.dyn_into().map_err(JsValue::from)?;
        let n = tile.size as u32;
        canvas.set_width(n);
        canvas.set_height(n);
        // In memory: Chrome read a tile that it had on the graphics side back for every
        // fill, and a screen of small patterned cells took 147 ms to paint in place of 8.
        let in_memory = js_sys::Object::new();
        js_sys::Reflect::set(&in_memory, &"willReadFrequently".into(), &true.into())?;
        let tctx: web_sys::CanvasRenderingContext2d = canvas
            .get_context_with_context_options("2d", &in_memory)?
            .ok_or_else(|| JsValue::from_str("no 2d ctx"))?
            .dyn_into()
            .map_err(JsValue::from)?;
        tctx.set_fill_style_str(bg);
        tctx.fill_rect(0.0, 0.0, tile.size, tile.size);
        tctx.set_stroke_style_str(fg);
        tctx.set_fill_style_str(fg);
        tctx.set_line_cap("butt");
        for prim in &tile.prims {
            use crate::engine::pattern::TilePrim;
            match *prim {
                TilePrim::Line { x1, y1, x2, y2, lw } => {
                    tctx.set_line_width(lw);
                    tctx.begin_path();
                    tctx.move_to(x1, y1);
                    tctx.line_to(x2, y2);
                    tctx.stroke();
                }
                TilePrim::Dot { x, y, s } => {
                    tctx.fill_rect(x, y, s, s);
                }
            }
        }
        let create: js_sys::Function = js_sys::Reflect::get(ctx_js, &"createPattern".into())?.dyn_into()?;
        let pat = create.call2(ctx_js, canvas.as_ref(), &"repeat".into())?;
        if pat.is_null() || pat.is_undefined() {
            return Err(JsValue::from_str("createPattern returned null"));
        }
        js_sys::Reflect::set(ctx_js, &"fillStyle".into(), &pat)?;
        self.pattern_cache.borrow_mut().insert(key.to_owned(), pat);
        Ok(())
    }

    fn set_line_dash(&self, segments: &[f64]) {
        let arr = js_sys::Array::new();
        for seg in segments {
            arr.push(&(*seg).into());
        }
        let _ = self.call_set_line_dash(&arr);
    }

    fn clear_line_dash(&self) {
        let _ = self.call_set_line_dash(&js_sys::Array::new());
    }

    fn set_font_kerning(&self, on: bool) {
        // Set by name: older bindings and some engines lack the property, and
        // an unknown property is simply ignored there.
        let _ = js_sys::Reflect::set(
            self.ctx.as_ref(),
            &JsValue::from_str("fontKerning"),
            &JsValue::from_str(if on { "normal" } else { "none" }),
        );
    }
}

/// A `Painter` DECORATOR that translates page-logical coordinates into
/// WINDOW-LOCAL coordinates before forwarding to an inner painter, so a windowed
/// (`Some(win)`) render emits `device = scale · (logical − off)` bounded by the
/// SLICE size — never the whole page. This replaces the old giant CTM translate
/// (`ctx.translate(-clip)`) that made high-zoom device coordinates exceed the
/// Chrome/Skia ~16384 px canvas-coordinate limit, where Skia SILENTLY dropped
/// the draws and the white back-buffer blitted over the content (the growing
/// white block bug).
///
/// It is a DECORATOR (wraps `&dyn Painter`), NOT a set of fields on the concrete
/// painters, for three load-bearing reasons:
///   1. `draw_image` on a bitmap MISS re-enters `draw_image_placeholder`, which
///      calls `fill_rect`/`stroke_rect`/`fill_text` again. If the offset lived on
///      `CanvasPainter` those re-entrant calls would subtract the offset a SECOND
///      time (placeholder off-screen at high zoom = exactly the blank this prevents).
///      Here `draw_image` subtracts ONCE and forwards to the INNER un-offset
///      painter, whose placeholder re-entry draws with no further subtraction.
///   2. `CanvasPainter` and `RecordingPainter` stay byte-for-byte untouched, so
///      every full-page / `clip == None` caller is byte-identical BY
///      CONSTRUCTION — the decorator is simply not wrapped for them.
///   3. ONE offset+transition implementation is shared by the in-process canvas
///      path and the worker recording path (DRY-of-knowledge).
///
/// TRANSITION RULE (the subtlety): WML content + SML cells draw absolute at the
/// ROOT frame, but the WML watermark and PML shapes/connectors do
/// `save(); translate(abs_x, abs_y); rotate/scale; draw(local_coords)`. Once the
/// caller mutates the CTM, subsequent coords are frame-LOCAL and must NOT be
/// re-offset. So `translate` while `live` consumes the offset into the local
/// origin (`inner.translate(x−off, y−off)`) then flips `live=false`;
/// `rotate/scale/set_transform` forward verbatim and flip `live=false` (they only
/// ever follow a translate-to-pivot in real usage). `save`/`restore` push/pop the
/// `live` flag exactly like the CTM they shadow, so per-shape
/// `save/translate/…/restore` composes: the root offset frame is restored on
/// `restore`.
pub(crate) struct OffsetPainter<'a> {
    inner: &'a dyn Painter,
    off_x: f64,
    off_y: f64,
    /// When true, emitted coords are ROOT-frame page-logical and get the offset
    /// subtracted. Flipped false the moment the caller mutates the CTM (the
    /// coords are now frame-local and already positioned by the CTM).
    live: Cell<bool>,
    /// Shadows the canvas save/restore stack for `live` (pushed on `save`, popped
    /// on `restore`) so a per-shape frame restores the root offset frame.
    frame_stack: RefCell<Vec<bool>>,
}

impl<'a> OffsetPainter<'a> {
    /// Wrap `inner`, subtracting `(off_x, off_y)` — the WINDOW ORIGIN,
    /// `(win.x0, win.y0)` — from every root-frame coordinate. HARD INVARIANT:
    /// `off` MUST equal the window origin used to author the clip rect (which is
    /// emitted window-local at `(0,0)`), or the offset and the clip desync.
    pub(crate) fn new(inner: &'a dyn Painter, off_x: f64, off_y: f64) -> Self {
        Self {
            inner,
            off_x,
            off_y,
            live: Cell::new(true),
            frame_stack: RefCell::new(Vec::new()),
        }
    }

    #[inline]
    fn ax(&self, x: f64) -> f64 {
        if self.live.get() { x - self.off_x } else { x }
    }
    #[inline]
    fn ay(&self, y: f64) -> f64 {
        if self.live.get() { y - self.off_y } else { y }
    }
}

impl Painter for OffsetPainter<'_> {
    fn save(&self) {
        self.frame_stack.borrow_mut().push(self.live.get());
        self.inner.save();
    }
    fn restore(&self) {
        self.inner.restore();
        if let Some(prev) = self.frame_stack.borrow_mut().pop() {
            self.live.set(prev);
        }
    }
    fn begin_path(&self) {
        self.inner.begin_path();
    }
    fn close_path(&self) {
        self.inner.close_path();
    }
    fn move_to(&self, x: f64, y: f64) {
        self.inner.move_to(self.ax(x), self.ay(y));
    }
    fn line_to(&self, x: f64, y: f64) {
        self.inner.line_to(self.ax(x), self.ay(y));
    }
    fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.inner.rect(self.ax(x), self.ay(y), w, h);
    }
    fn arc(&self, x: f64, y: f64, radius: f64, start_angle: f64, end_angle: f64) -> Result<(), JsValue> {
        self.inner.arc(self.ax(x), self.ay(y), radius, start_angle, end_angle)
    }
    fn arc_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) -> Result<(), JsValue> {
        self.inner
            .arc_with_anticlockwise(self.ax(x), self.ay(y), radius, start_angle, end_angle, anticlockwise)
    }
    fn ellipse_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        radius_x: f64,
        radius_y: f64,
        rotation: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) -> Result<(), JsValue> {
        self.inner.ellipse_with_anticlockwise(
            self.ax(x), self.ay(y), radius_x, radius_y, rotation, start_angle, end_angle, anticlockwise,
        )
    }
    fn quadratic_curve_to(&self, cpx: f64, cpy: f64, x: f64, y: f64) {
        self.inner
            .quadratic_curve_to(self.ax(cpx), self.ay(cpy), self.ax(x), self.ay(y));
    }
    fn bezier_curve_to(&self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64) {
        self.inner.bezier_curve_to(
            self.ax(cp1x), self.ay(cp1y), self.ax(cp2x), self.ay(cp2y), self.ax(x), self.ay(y),
        );
    }
    fn fill(&self) {
        self.inner.fill();
    }
    fn stroke(&self) {
        self.inner.stroke();
    }
    fn clip(&self) {
        self.inner.clip();
    }
    fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.inner.fill_rect(self.ax(x), self.ay(y), w, h);
    }
    fn stroke_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.inner.stroke_rect(self.ax(x), self.ay(y), w, h);
    }
    fn fill_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, ends: f64) {
        self.inner.fill_on_pixels(self.ax(x0), self.ay(y0), self.ax(x1), self.ay(y1), width, ends);
    }
    fn dash_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, start: f64, dash: &[f64]) {
        let start = if x0 == x1 { self.ay(start) } else { self.ax(start) };
        self.inner.dash_on_pixels(self.ax(x0), self.ay(y0), self.ax(x1), self.ay(y1), width, start, dash);
    }
    fn pattern_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, x: f64, y: f64, size: f64) {
        self.inner.pattern_on_pixels(self.ax(x0), self.ay(y0), self.ax(x1), self.ay(y1), self.ax(x), self.ay(y), size);
    }
    fn fill_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        self.inner.fill_text(text, self.ax(x), self.ay(y))
    }
    fn stroke_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        self.inner.stroke_text(text, self.ax(x), self.ay(y))
    }
    fn set_font(&self, value: &str) {
        self.inner.set_font(value);
    }
    fn set_text_align(&self, value: &str) {
        self.inner.set_text_align(value);
    }
    fn set_text_baseline(&self, value: &str) {
        self.inner.set_text_baseline(value);
    }
    fn set_fill_style_str(&self, value: &str) {
        self.inner.set_fill_style_str(value);
    }
    fn set_stroke_style_str(&self, value: &str) {
        self.inner.set_stroke_style_str(value);
    }
    fn set_line_width(&self, value: f64) {
        self.inner.set_line_width(value);
    }
    fn set_global_alpha(&self, value: f64) {
        self.inner.set_global_alpha(value);
    }
    fn set_shadow_color(&self, value: &str) {
        self.inner.set_shadow_color(value);
    }
    fn set_shadow_offset_x(&self, value: f64) {
        self.inner.set_shadow_offset_x(value);
    }
    fn set_shadow_offset_y(&self, value: f64) {
        self.inner.set_shadow_offset_y(value);
    }
    fn set_shadow_blur(&self, value: f64) {
        self.inner.set_shadow_blur(value);
    }
    // ── transform: the transition rule ───────────────────────────────────────
    fn translate(&self, x: f64, y: f64) -> Result<(), JsValue> {
        // Consume the window offset into the local origin ONCE, then the frame is
        // local — subsequent coords are NOT re-offset.
        let r = self.inner.translate(self.ax(x), self.ay(y));
        self.live.set(false);
        r
    }
    fn rotate(&self, angle: f64) -> Result<(), JsValue> {
        self.live.set(false);
        self.inner.rotate(angle)
    }
    fn scale(&self, x: f64, y: f64) -> Result<(), JsValue> {
        self.live.set(false);
        self.inner.scale(x, y)
    }
    fn set_transform(&self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Result<(), JsValue> {
        // Absolute matrix — the offset cannot be composed into it. No windowed
        // CONTENT path calls this while `live` (asserted by the source grep in the
        // regression test); forward verbatim and drop out of the offset frame.
        self.live.set(false);
        self.inner.set_transform(a, b, c, d, e, f)
    }
    fn draw_image(&self, key: &str, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
        // Subtract ONCE here; forward to the inner painter so its placeholder-miss
        // re-entry (fill_rect/stroke_rect/fill_text) does NOT subtract again.
        self.inner.draw_image(key, self.ax(dx), self.ay(dy), dw, dh)
    }
    fn draw_image_crop(&self, key: &str, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
        // The source is in bitmap fractions, not page coords: only the dest moves.
        self.inner.draw_image_crop(key, sx, sy, sw, sh, self.ax(dx), self.ay(dy), dw, dh)
    }
    fn draw_image_recolored(&self, key: &str, recolor: &str, src: Xywh, (x, y, w, h): Xywh) -> Result<(), JsValue> {
        self.inner.draw_image_recolored(key, recolor, src, (self.ax(x), self.ay(y), w, h))
    }
    fn draw_with_effects(&self, effects: &str, extent: (f64, f64, f64, f64), object: DisplayList) -> bool {
        self.inner.draw_with_effects(effects, extent, object)
    }
    fn leave_missing_images(&self, on: bool) {
        self.inner.leave_missing_images(on);
    }
    fn measure_text_width(&self, text: &str) -> f64 {
        self.inner.measure_text_width(text)
    }
    fn set_linear_gradient(&self, x0: f64, y0: f64, x1: f64, y1: f64, stops: &[(f64, String)]) -> Result<(), JsValue> {
        self.inner
            .set_linear_gradient(self.ax(x0), self.ay(y0), self.ax(x1), self.ay(y1), stops)
    }
    fn set_radial_gradient(
        &self,
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
        stops: &[(f64, String)],
    ) -> Result<(), JsValue> {
        // Centres shift with the offset; radii are lengths and do NOT.
        self.inner
            .set_radial_gradient(self.ax(x0), self.ay(y0), r0, self.ax(x1), self.ay(y1), r1, stops)
    }
    fn set_pattern_fill(&self, key: &str, tile: &crate::engine::pattern::PatternTile, fg: &str, bg: &str) -> Result<(), JsValue> {
        // Tile coords are pattern-local (repeat space), not page coords — verbatim.
        self.inner.set_pattern_fill(key, tile, fg, bg)
    }
    fn set_line_dash(&self, segments: &[f64]) {
        self.inner.set_line_dash(segments);
    }
    fn clear_line_dash(&self) {
        self.inner.clear_line_dash();
    }
    fn set_font_kerning(&self, on: bool) {
        self.inner.set_font_kerning(on);
    }
}

#[cfg(test)]
mod offset_tests {
    #[test]
    fn block_ligatures_separates_letters_but_keeps_marks() {
        use super::block_ligatures;
        assert_eq!(block_ligatures("office"), "o\u{200C}f\u{200C}f\u{200C}i\u{200C}c\u{200C}e");
        // A combining mark stays on its base letter.
        assert_eq!(block_ligatures("e\u{0301}f"), "e\u{0301}\u{200C}f");
        assert_eq!(block_ligatures("f"), "f");
    }

    #[test]
    fn ligatures_turn_off_only_for_text_in_scripts_where_they_are_optional() {
        use super::{GlyphFeatures, Kerning};
        let off = GlyphFeatures::new(Kerning::Off, false);
        assert!(!off.for_text("office – ½").ligatures);
        assert!(!off.for_text("Ελλάδα, Россия").ligatures);
        // Joining scripts, CJK, and any text mixing them in keep theirs.
        assert!(off.for_text("سلام").ligatures);
        assert!(off.for_text("日本語").ligatures);
        assert!(off.for_text("officeשלום").ligatures);
    }

    use super::*;
    use std::cell::Cell;

    /// Rows of 19.2 pixels, whose edges fall between two device pixels at most
    /// scales: each box ends where the next begins, and a line stands there too.
    #[test]
    fn boxes_that_share_an_edge_meet_on_a_device_pixel() {
        for (scale, shift) in [(1.0, 0.0), (1.0, 0.5), (1.1, 0.0), (1.25, 0.25), (1.5, 0.0), (2.0, 0.0), (0.67, 3.3)] {
            let m = Some(Mat::scale_translate(scale, scale, shift, shift));
            let on_device = |at: f64| at * scale + shift;
            let whole = |at: f64| assert!((at - at.round()).abs() < 1e-6, "{at} at {scale}");
            for row in 0..200 {
                let (top, height) = (f64::from(row) * 19.2 - 7.3, 19.2);
                let (_, y, _, h) = on_pixels(m, 0.0, top, 50.0, top + height, 0.0, 0.0);
                let (_, next, ..) = on_pixels(m, 0.0, f64::from(row + 1) * 19.2 - 7.3, 50.0, 1e4, 0.0, 0.0);
                let (_, line, _, thick) = on_pixels(m, 0.0, top + height, 50.0, top + height, 1.0, 1.0);
                whole(on_device(y));
                whole(on_device(y + h));
                assert!((y + h - next).abs() < 1e-6 && (line - next).abs() < 1e-6, "row {row} at {scale}");
                assert!((on_device(y) - on_device(top)).abs() < 0.51, "not far from its place");
                whole(thick * scale);
                assert!((thick * scale - f64::max(1.0, scale)).abs() <= 0.5, "{thick} at {scale}");
            }
        }
    }

    #[test]
    fn a_line_on_pixels_ends_at_the_far_side_of_a_thin_one() {
        let m = Some(Mat::scale_translate(2.0, 2.0, 0.0, 0.0));
        // Down the right side of a box and along its foot, 1 wide and 2 wide.
        assert_eq!(on_pixels(m, 10.0, 0.0, 10.0, 20.0, 1.0, 1.0), (10.0, 0.0, 1.0, 21.0));
        assert_eq!(on_pixels(m, 0.0, 20.0, 10.0, 20.0, 1.0, 1.0), (0.0, 20.0, 11.0, 1.0));
        assert_eq!(on_pixels(m, 10.0, 0.0, 10.0, 20.0, 2.0, 1.0), (9.0, 0.0, 2.0, 21.0));
        // And the corner of two wide ones.
        assert_eq!(on_pixels(m, 10.0, 20.0, 10.0, 20.0, 2.0, 3.0), (9.0, 19.0, 2.0, 3.0));
        // Turned, it is drawn where it was asked for.
        let turned = Some(Mat { a: 0.0, b: 2.0, c: -2.0, d: 0.0, e: 0.0, f: 0.0 });
        assert_eq!(on_pixels(turned, 1.0, 2.0, 4.0, 6.0, 0.0, 0.0), (1.0, 2.0, 3.0, 4.0));
    }

    /// A `Painter` that folds min/max over every coordinate it RECEIVES (so, as
    /// the INNER painter of an `OffsetPainter`, it sees post-offset window-local
    /// coords). On `draw_image` it re-enters `super::super::images::
    /// draw_image_placeholder(self, …)` EXACTLY as `CanvasPainter` does on a
    /// bitmap miss — the double-subtraction regression site. Being the inner
    /// painter, that re-entry is NOT re-offset (the decorator already subtracted
    /// once), which is the property under test.
    struct CapturingPainter {
        min_x: Cell<f64>,
        min_y: Cell<f64>,
        max_x: Cell<f64>,
        max_y: Cell<f64>,
    }
    impl CapturingPainter {
        fn new() -> Self {
            Self {
                min_x: Cell::new(f64::INFINITY),
                min_y: Cell::new(f64::INFINITY),
                max_x: Cell::new(f64::NEG_INFINITY),
                max_y: Cell::new(f64::NEG_INFINITY),
            }
        }
        fn fold_x(&self, x: f64) {
            self.min_x.set(self.min_x.get().min(x));
            self.max_x.set(self.max_x.get().max(x));
        }
        fn fold_y(&self, y: f64) {
            self.min_y.set(self.min_y.get().min(y));
            self.max_y.set(self.max_y.get().max(y));
        }
        /// The largest absolute coordinate magnitude seen (∞ if nothing drew).
        fn max_abs(&self) -> f64 {
            self.min_x
                .get()
                .abs()
                .max(self.max_x.get().abs())
                .max(self.min_y.get().abs())
                .max(self.max_y.get().abs())
        }
    }
    impl Painter for CapturingPainter {
        fn save(&self) {}
        fn restore(&self) {}
        fn begin_path(&self) {}
        fn close_path(&self) {}
        fn move_to(&self, x: f64, y: f64) {
            self.fold_x(x);
            self.fold_y(y);
        }
        fn line_to(&self, x: f64, y: f64) {
            self.fold_x(x);
            self.fold_y(y);
        }
        fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
            self.fold_x(x);
            self.fold_y(y);
            self.fold_x(x + w);
            self.fold_y(y + h);
        }
        fn arc(&self, x: f64, y: f64, _r: f64, _s: f64, _e: f64) -> Result<(), JsValue> {
            self.fold_x(x);
            self.fold_y(y);
            Ok(())
        }
        fn arc_with_anticlockwise(&self, x: f64, y: f64, _r: f64, _s: f64, _e: f64, _a: bool) -> Result<(), JsValue> {
            self.fold_x(x);
            self.fold_y(y);
            Ok(())
        }
        fn ellipse_with_anticlockwise(&self, x: f64, y: f64, _rx: f64, _ry: f64, _rot: f64, _s: f64, _e: f64, _a: bool) -> Result<(), JsValue> {
            self.fold_x(x);
            self.fold_y(y);
            Ok(())
        }
        fn quadratic_curve_to(&self, cpx: f64, cpy: f64, x: f64, y: f64) {
            self.fold_x(cpx);
            self.fold_y(cpy);
            self.fold_x(x);
            self.fold_y(y);
        }
        fn bezier_curve_to(&self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64) {
            self.fold_x(cp1x);
            self.fold_y(cp1y);
            self.fold_x(cp2x);
            self.fold_y(cp2y);
            self.fold_x(x);
            self.fold_y(y);
        }
        fn fill(&self) {}
        fn stroke(&self) {}
        fn clip(&self) {}
        fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64) {
            self.fold_x(x);
            self.fold_y(y);
            self.fold_x(x + w);
            self.fold_y(y + h);
        }
        fn fill_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, _width: f64, _ends: f64) {
            self.fill_rect(x0, y0, x1 - x0, y1 - y0);
        }
        fn dash_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, _width: f64, _start: f64, _dash: &[f64]) {
            self.fill_rect(x0, y0, x1 - x0, y1 - y0);
        }
        fn pattern_on_pixels(&self, x0: f64, y0: f64, x1: f64, y1: f64, _x: f64, _y: f64, _size: f64) {
            self.fill_rect(x0, y0, x1 - x0, y1 - y0);
        }
        fn stroke_rect(&self, x: f64, y: f64, w: f64, h: f64) {
            self.fold_x(x);
            self.fold_y(y);
            self.fold_x(x + w);
            self.fold_y(y + h);
        }
        fn fill_text(&self, _t: &str, x: f64, y: f64) -> Result<(), JsValue> {
            self.fold_x(x);
            self.fold_y(y);
            Ok(())
        }
        fn stroke_text(&self, _t: &str, x: f64, y: f64) -> Result<(), JsValue> {
            self.fold_x(x);
            self.fold_y(y);
            Ok(())
        }
        fn set_font(&self, _v: &str) {}
        fn set_text_align(&self, _v: &str) {}
        fn set_text_baseline(&self, _v: &str) {}
        fn set_fill_style_str(&self, _v: &str) {}
        fn set_stroke_style_str(&self, _v: &str) {}
        fn set_line_width(&self, _v: f64) {}
        fn set_global_alpha(&self, _v: f64) {}
        fn set_shadow_color(&self, _v: &str) {}
        fn set_shadow_offset_x(&self, _v: f64) {}
        fn set_shadow_offset_y(&self, _v: f64) {}
        fn set_shadow_blur(&self, _v: f64) {}
        fn translate(&self, _x: f64, _y: f64) -> Result<(), JsValue> {
            Ok(())
        }
        fn rotate(&self, _a: f64) -> Result<(), JsValue> {
            Ok(())
        }
        fn scale(&self, _x: f64, _y: f64) -> Result<(), JsValue> {
            Ok(())
        }
        fn set_transform(&self, _a: f64, _b: f64, _c: f64, _d: f64, _e: f64, _f: f64) -> Result<(), JsValue> {
            Ok(())
        }
        fn draw_image(&self, _key: &str, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
            // Mirror CanvasPainter's bitmap-MISS branch: re-enter the placeholder
            // on SELF (the inner painter). If the offset lived on the concrete
            // painter this re-entry would double-subtract; here it does not.
            super::super::images::draw_image_placeholder(self, dx, dy, dw, dh)
        }
        fn draw_image_crop(&self, _key: &str, _sx: f64, _sy: f64, _sw: f64, _sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
            super::super::images::draw_image_placeholder(self, dx, dy, dw, dh)
        }
        fn leave_missing_images(&self, _on: bool) {}
        fn measure_text_width(&self, _t: &str) -> f64 {
            0.0
        }
        fn set_linear_gradient(&self, x0: f64, y0: f64, x1: f64, y1: f64, _s: &[(f64, String)]) -> Result<(), JsValue> {
            self.fold_x(x0);
            self.fold_y(y0);
            self.fold_x(x1);
            self.fold_y(y1);
            Ok(())
        }
        fn set_radial_gradient(&self, x0: f64, y0: f64, _r0: f64, x1: f64, y1: f64, _r1: f64, _s: &[(f64, String)]) -> Result<(), JsValue> {
            self.fold_x(x0);
            self.fold_y(y0);
            self.fold_x(x1);
            self.fold_y(y1);
            Ok(())
        }
        fn set_pattern_fill(&self, _k: &str, _t: &crate::engine::pattern::PatternTile, _fg: &str, _bg: &str) -> Result<(), JsValue> {
            Ok(())
        }
        fn set_line_dash(&self, _s: &[f64]) {}
        fn clear_line_dash(&self) {}
        fn set_font_kerning(&self, _on: bool) {}
    }

    /// Drive a representative page paint (background + absolute content + a
    /// watermark-style `save;translate;rotate;centred fill_text` + an anchored
    /// image MISS that re-enters the placeholder) through `inner`, using `off` as
    /// the window origin and `bg` as the (already window-reduced) background rect.
    /// Returns the max absolute coordinate the inner painter saw.
    fn drive(off: (f64, f64), bg: Option<(f64, f64, f64, f64)>, page_w: f64, page_h: f64) -> f64 {
        let cap = CapturingPainter::new();
        let p = OffsetPainter::new(&cap, off.0, off.1);

        // 1. Background (the one page-spanning fill — MUST be window-reduced).
        if let Some((bx, by, bw, bh)) = bg {
            p.set_fill_style_str("#ffffff");
            p.fill_rect(bx, by, bw, bh);
        }
        // 2. Absolute root-frame content near the window (deep down the page).
        p.fill_text("body", off.0 + 5.0, off.1 + 10.0).unwrap();
        p.fill_rect(off.0 + 2.0, off.1 + 2.0, 40.0, 12.0);
        // 3. Watermark: page-centred save/translate/rotate/centred text. The
        //    transition rule consumes the offset in translate; the centred local
        //    coords (0,0) must NOT be re-offset.
        p.save();
        let _ = p.translate(page_w / 2.0, page_h / 2.0);
        let _ = p.rotate(0.5);
        p.fill_text("WATERMARK", 0.0, 0.0).unwrap();
        p.restore();
        // 4. Anchored image MISS near the window → placeholder re-entry.
        let _ = p.draw_image("missing-rel", off.0 + 3.0, off.1 + 4.0, 30.0, 20.0);

        cap.max_abs()
    }

    /// GREEN: with the window-local offset (= window origin) and the background
    /// reduced to the window, every emitted coordinate — including the watermark
    /// (translated to the page centre) and the placeholder re-entry — lands within
    /// the SLICE, bounded by the window size, NOT the page height. This is the
    /// pure-f64 invariant that makes `device = s·coord` stay under the Skia limit.
    #[test]
    fn high_zoom_window_coordinate_bounds() {
        // US-Letter page; a tiny window near the page BOTTOM simulating deep clip
        // at high zoom (≈30 logical px tall at the very bottom).
        let (page_w, page_h) = (816.0_f64, 1056.0_f64);
        let win = crate::cull::Rect { x0: 0.0, y0: 1020.0, x1: 40.0, y1: 1050.0 };
        let win_w = win.x1 - win.x0;
        let win_h = win.y1 - win.y0;
        let bg = crate::cull::bg_rect(Some(&win), page_w, page_h);

        // Background must land inside [0,win_w]×[0,win_h] window-local.
        // bg_rect returns (win.x0, win.y0, min(win_w,·), min(win_h,·)); after the
        // offset subtracts (win.x0,win.y0) the fill is at (0,0,≤win_w,≤win_h).
        let (bx, by, bw, bh) = bg.expect("window intersects page");
        assert!((bx - win.x0).abs() < 1e-9 && (by - win.y0).abs() < 1e-9);
        assert!(bw <= win_w + 1e-9 && bh <= win_h + 1e-9);

        let bound = drive((win.x0, win.y0), bg, page_w, page_h);
        // Slice size + generous single-item slack (font ascent, image box, the
        // watermark string width). Crucially FAR below the page height (1056).
        let slack = 300.0;
        assert!(
            bound <= win_w.max(win_h) + slack,
            "windowed coords exceeded the slice: max_abs={bound}, win={win_w}x{win_h}"
        );
        assert!(bound < page_h, "windowed coords must not reach page height (device would overflow Skia)");
    }

    /// RED (documents the pre-fix mechanism, permanently): the OLD approach —
    /// NO offset (off=(0,0), like the giant CTM translate that left absolute page
    /// coords in place) with the background at FULL page dims — emits coordinates
    /// up to the PAGE height. At high zoom `device = s·page_h` blows past the Skia
    /// ~16384 px limit and Skia drops the draws (the white block). This asserts the
    /// pre-fix parameters VIOLATE the slice bound, so the green test above is a
    /// genuine regression guard, not a vacuous one.
    #[test]
    fn pre_fix_form_violates_slice_bound() {
        let (page_w, page_h) = (816.0_f64, 1056.0_f64);
        let win = crate::cull::Rect { x0: 0.0, y0: 1020.0, x1: 40.0, y1: 1050.0 };
        let win_w = win.x1 - win.x0;
        let win_h = win.y1 - win.y0;

        // Pre-fix: off=(0,0) (no subtraction) + FULL-page background.
        let bound = drive((0.0, 0.0), Some((0.0, 0.0, page_w, page_h)), page_w, page_h);
        assert!(
            bound > win_w.max(win_h) + 300.0,
            "pre-fix form should exceed the slice bound but got {bound}"
        );
        // Specifically reaches the page height — the coordinate that overflows.
        assert!(bound >= page_h - 1.0, "pre-fix background should reach page height, got {bound}");
    }

    /// Worker record path: `OffsetPainter` wrapping a real `RecordingPainter`
    /// (the exact composition `renderPageWindowDisplayList` builds) records
    /// WINDOW-LOCAL ops for a deep clip — the recorded background `FillRect` and a
    /// deep content `FillText` land near the window origin, NOT at page depth, so
    /// the main-thread scale-only replay stays under the Skia limit. Covers the
    /// worker render path, not only the in-process CanvasPainter.
    #[test]
    fn windowed_recording_ops_are_window_local() {
        use crate::engine::displaylist::{DrawCmd, RecordingPainter};
        let (page_w, page_h) = (816.0_f64, 1056.0_f64);
        let win = crate::cull::Rect { x0: 0.0, y0: 1020.0, x1: 40.0, y1: 1050.0 };
        let win_h = win.y1 - win.y0;

        let rec = RecordingPainter::new();
        {
            let p = OffsetPainter::new(&rec, win.x0, win.y0);
            // Background reduced to window ∩ page, then deep content + a placeholder
            // key (RecordingPainter records the key; no re-entry — but the point is
            // the recorded COORD is window-local).
            let (bx, by, bw, bh) = crate::cull::bg_rect(Some(&win), page_w, page_h).unwrap();
            p.fill_rect(bx, by, bw, bh);
            p.fill_text("deep", win.x0 + 5.0, win.y0 + 12.0).unwrap();
        }
        let list = rec.take();
        for cmd in &list {
            match cmd {
                DrawCmd::FillRect { y, h, .. } => {
                    assert!(*y >= -1e-9 && *y + *h <= win_h + 1e-9, "bg FillRect not window-local: y={y} h={h}");
                }
                DrawCmd::FillText { y, .. } => {
                    assert!(*y >= -1e-9 && *y <= win_h + 50.0, "deep FillText not window-local: y={y}");
                }
                _ => {}
            }
        }
    }

    /// Byte-identity guard: with a ZERO offset AND the full-page background (the
    /// `clip == None` full-page path), the `OffsetPainter` subtraction is `x-0.0`,
    /// a no-op — the inner painter sees the exact page-logical coordinates. (The
    /// full-page path does not wrap the decorator at all, but this pins that a
    /// zero offset is an identity, should any future caller wrap with off=0.)
    #[test]
    fn zero_offset_is_identity() {
        let cap = CapturingPainter::new();
        let p = OffsetPainter::new(&cap, 0.0, 0.0);
        p.fill_rect(72.0, 900.0, 100.0, 20.0);
        p.fill_text("x", 72.0, 918.0).unwrap();
        // Inner saw the untouched coords (900, 918, 920) — no subtraction.
        assert_eq!(cap.max_x.get(), 172.0);
        assert_eq!(cap.max_y.get(), 920.0);
    }
}
