//! A DrawingML shape's paint: its geometry (§20.1.9.18 `a:prstGeom`,
//! §20.1.9.8 `a:custGeom`), the fill, outline and shadow its shape properties
//! give it (`spPr`, §20.1.2.2.35), falling back to its shape style's
//! references (`style`, §20.1.4.2.19), and the paint that draws them upright
//! in the shape's frame. Read from the parsed DrawingML types, for Word's
//! shapes and pictures and PowerPoint's alike: a host passes its theme as the
//! colour callback ([`SchemeColor`]) and draws the result under its own turn
//! of the frame, its fill and its outline as two calls so it can set its text
//! between them or after them.

use wasm_bindgen::JsValue;

use ooxml_dml::types::{
    BlipFillProperties, CTShapeProperties, EGColorChoice, EGLineFillProperties, STSchemeColorVal,
    ShapeStyle,
};

use crate::engine::effect::{self, OuterShadow};
use crate::engine::geom::{
    is_line_preset, open_path_ends, preset_path, trace_path, PathCmd, PictureShape, ShadedFace,
};
use crate::engine::images::{blip_alpha, draw_cropped, ImageCrop, PictureStyle, RelativeRect};
use crate::engine::paint::Painter;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::units::emu_to_px;

/// Resolves a `schemeClr` value (§20.1.2.3.29) to its base `#rrggbb` through
/// the host's theme and colour mapping; `None` for a slot the theme lacks.
pub(crate) type SchemeColor<'a> = &'a dyn Fn(&STSchemeColorVal) -> Option<String>;

/// Where [`trace_path`] lands a shape-local path for a painter that has
/// already translated the context to the shape's top-left corner.
pub(crate) const AT_SHAPE: (f64, f64) = (0.0, 0.0);

/// The width of a hairline, px: what a DrawingML line draws at when its
/// `a:ln@w` is zero, or absent with no style line to take one from (see
/// [`line_width_px`]).
pub(crate) const DEFAULT_OUTLINE_PX: f64 = 1.0;

/// A resolved shape fill. The solid/gradient split a slide background also
/// makes, but shape-scoped: the painter spans the gradient across the SHAPE
/// box, not the page. Sources, in precedence order (§20.1.8 / §20.1.4.2.19):
/// explicit `spPr` fill (`solidFill` → `Solid`, `gradFill` → `Gradient`,
/// `pattFill` → `Pattern` or its fg/bg 50/50-blend `Solid`, `blipFill` →
/// `Picture`) → the style-matrix `fillRef` (idx ≥ 1 → solid of the ref's
/// phClr-substitute colour — v1, no fmtScheme fill-style lookup). An explicit
/// `noFill` yields no fill and does NOT fall back to the style.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ShapeFill {
    /// `#rrggbb`.
    Solid(String),
    /// 2+-stop linear gradient: `(pos ∈ 0..=1, #rrggbb)` sorted by pos +
    /// degrees clockwise from 3-o'clock (`a:lin@ang` / 60000; absent or a
    /// path/radial gradient → 45° — the same v1 approximation a slide
    /// background's linear gradient makes).
    Gradient {
        stops: Vec<(f64, String)>,
        angle_deg: f64,
    },
    /// A repeating preset pattern (`a:pattFill`, §20.1.8.47): the preset name
    /// (`ST_PresetPatternVal`) + resolved foreground/background `#rrggbb`. The
    /// painter rasterises a small offscreen tile (via
    /// [`crate::engine::pattern::pattern_tile`]) and `createPattern`s it; a
    /// preset outside the tier-1 set falls back to the 50/50 fg/bg blend
    /// (carried as `Solid`, so this variant is only ever a KNOWN pattern).
    Pattern {
        prst: String,
        fg: String,
        bg: String,
    },
    /// A picture (`a:blipFill`, §20.1.8.14), drawn inside the shape's
    /// silhouette.
    Picture(PictureFill),
}

/// A picture a shape is filled with (`a:blipFill`, §20.1.8.14).
///
/// Deviations, declared: a tiled fill (`a:tile`, §20.1.8.58) is drawn
/// stretched over the shape's box, as a tiled picture is. A metafile picture
/// (EMF, WMF) draws the missing-picture placeholder: this paint draws the
/// key's bitmap and does not reach a host's metafile rasterizer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PictureFill {
    /// The relationship id of its picture (`a:blip@r:embed`, §20.1.8.13),
    /// which a host's bitmaps must be keyed by for it to draw.
    pub key: String,
    /// The part of the picture drawn, and where in the shape's box
    /// ([`blip_fill_crop`]); `None` for the whole picture over the whole box.
    pub crop: Option<ImageCrop>,
    /// The opacity it draws at ([`blip_alpha`]).
    pub alpha: f64,
}

/// The decorations at a line's two ends, each a filled path in SHAPE-LOCAL
/// px drawn in the line's colour ([`arrowhead_for`]): at its start
/// (`a:headEnd`, §20.1.8.38) and at its end (`a:tailEnd`, §20.1.8.57).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LineEnds {
    pub head: Option<Vec<PathCmd>>,
    pub tail: Option<Vec<PathCmd>>,
}

/// A shape outline: a colour + a stroke width in CSS px (§20.1.2.2.24) + an
/// optional dash pattern (on/off array in MULTIPLES OF THE LINE WIDTH from
/// `<a:ln>`'s `prstDash`/`custDash`, §20.1.10.48 / §20.1.8.21; `None` = solid,
/// the painter scales each entry by `width_px` before `setLineDash`). This is
/// the shared [`Edge`](crate::engine::border::Edge); DrawingML lines are the
/// only ones that populate `dash`.
pub(crate) use crate::engine::border::Edge as ShapeOutline;

/// How a shape is drawn in its frame: its silhouette, its fill, its outline
/// with its line ends and the shadow it casts, everything but its text and
/// its turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ShapePaint {
    /// The shape's preset-geometry path (§20.1.9.18 `a:prstGeom` → tier-1
    /// `preset_path`), or its freeform path, in SHAPE-LOCAL px (the painter
    /// translates to the frame). `None` = no `prstGeom` (placeholders without
    /// explicit geometry), an unparseable custGeom, or an unknown preset —
    /// all paint the rectangle fallback.
    pub geometry: Option<Vec<PathCmd>>,
    /// The 3-D per-face shaded interior regions (cube/can/bevel presets), in the
    /// same shape-local px space as [`Self::geometry`]. `Some` only for those
    /// presets; the painter, when this is present AND the base fill is solid,
    /// fills each face with its shade-multiplied base colour (painter's order)
    /// instead of the single flat geometry fill, then strokes the silhouette.
    /// A gradient/none base fill falls back to the flat silhouette.
    pub faces: Option<Vec<ShadedFace>>,
    /// The preset name when a `prstGeom` was present but NOT in the tier-1
    /// builder (geometry stayed `None`), or `"custGeom"` for an unparseable
    /// freeform: the measurable field-gap signal the painter logs under
    /// debug-probe.
    pub unknown_preset: Option<String>,
    /// Shape fill (solid, linear gradient, pattern or picture), resolved from
    /// the explicit `spPr` fill or the style's `fillRef`.
    pub fill: Option<ShapeFill>,
    /// Outline (colour, width-px, dash) stroked around the silhouette when
    /// the shape carries an `a:ln` with a solid or gradient line fill, or a
    /// style `lnRef` (§20.1.2.2.24). `None` = no outline / a `noFill` line.
    pub outline: Option<ShapeOutline>,
    /// The decorations at the ends of an open silhouette, drawn with the
    /// outline; none for a closed one or a shape with no outline.
    pub ends: LineEnds,
    /// The shadow the shape casts (`a:effectLst/a:outerShdw`, §20.1.8.45),
    /// `None` for a shape that casts none.
    pub shadow: Option<OuterShadow>,
}

impl ShapePaint {
    /// The paint of a shape whose properties are `sp_pr` and whose style is
    /// `style`, in a frame `w` by `h` px. `custgeom` is the shape's
    /// `a:custGeom` as markup when it has one: it wins over the parsed
    /// geometry, which cannot hold it (see [`shape_geometry`]). `turn` is how
    /// the shape turns on its frame, which turns its shadow with it.
    ///
    /// A line or connector preset (§20.1.9.18) is its open path and takes no
    /// fill, as its preset definition draws it with `fill="none"`. A
    /// silhouette that does not close, a line's or a freeform's, draws the
    /// line's end decorations (`a:headEnd`, `a:tailEnd`) at its ends
    /// ([`open_path_ends`]), sized by its outline's width.
    ///
    /// Deviations, declared: a closed silhouette draws no end decorations
    /// whatever its line says, nor does one that starts or ends in an arc
    /// (the `arc` preset, a freeform's `a:arcTo`). The line is not shortened
    /// under its decorations.
    pub(crate) fn of(
        sp_pr: &CTShapeProperties,
        style: Option<&ShapeStyle>,
        (w, h): (f64, f64),
        custgeom: Option<&str>,
        turn: Transform,
        scheme: SchemeColor,
    ) -> Self {
        let (geometry, unknown_preset) = shape_geometry(sp_pr, w, h, custgeom);
        let line = custgeom.is_none() && preset_geometry(sp_pr).is_some_and(|(preset, _)| is_line_preset(&preset));
        let outline = shape_outline(sp_pr, style, scheme);
        let ends = match (&outline, geometry.as_deref().and_then(open_path_ends)) {
            (Some(out), Some((head, tail))) => {
                let ln = sp_pr.line.as_deref();
                let end = |e: Option<&ooxml_dml::types::CTLineEndProperties>, at| e.and_then(|e| arrowhead_for(e, at, out.width_px));
                LineEnds {
                    head: end(ln.and_then(|l| l.head_end.as_deref()), head),
                    tail: end(ln.and_then(|l| l.tail_end.as_deref()), tail),
                }
            }
            _ => LineEnds::default(),
        };
        ShapePaint {
            geometry,
            faces: shape_faces(sp_pr, w, h, custgeom),
            unknown_preset,
            fill: if line { None } else { shape_fill(sp_pr, style, scheme) },
            outline,
            ends,
            shadow: outer_shadow(sp_pr, scheme, turn),
        }
    }

    /// How far past its `w` by `h` px frame the shape's ink can reach, px:
    /// half its outline's pen, how far its end decorations stand out of the
    /// frame, and its shadow's offset and blur. A window that culls the shape
    /// by its frame grows the frame by this, so a line whose frame has no
    /// height is drawn in every window its stroke reaches.
    pub(crate) fn ink_margin(&self, (w, h): (f64, f64)) -> f64 {
        let pen = self.outline.as_ref().map_or(0.0, |o| o.width_px / 2.0);
        let outside = |c: &PathCmd| match *c {
            PathCmd::MoveTo { x, y } | PathCmd::LineTo { x, y } => (-x).max(x - w).max(-y).max(y - h).max(0.0),
            _ => 0.0,
        };
        let ends = [&self.ends.head, &self.ends.tail].into_iter().flatten().flatten().map(outside).fold(0.0, f64::max);
        let shadow = self.shadow.as_ref().map_or(0.0, |s| s.dx.abs().max(s.dy.abs()) + s.blur);
        pen.max(ends) + shadow
    }

    /// The solid fill hex when the fill is [`ShapeFill::Solid`] (`None` for a
    /// gradient/no fill) — the painter's fast path + the test pin surface.
    pub(crate) fn solid_fill_hex(&self) -> Option<&str> {
        match &self.fill {
            Some(ShapeFill::Solid(h)) => Some(h.as_str()),
            _ => None,
        }
    }

    /// Fill the shape upright in `frame`: its silhouette, or the frame's
    /// rectangle when it has none, and the shadow (§20.1.8.45) its fill
    /// casts. The caller turns the frame. Returns whether it painted the
    /// shape's body, which then has cast the shadow, for
    /// [`paint_outline`](Self::paint_outline).
    ///
    /// The shadow is cast ONCE, by the draw that paints what the shape IS:
    /// its fill, or its outline when it has no fill, or one pass of its
    /// silhouette when 3-D faces tile it. Declared: where §20.1.8.26 shadows
    /// the shape composited, a filled AND outlined shape's shadow is the
    /// outline's outer half too narrow, because a second shadow would darken
    /// the first where they meet and land inside the shape; and a shape that
    /// is only text casts none.
    ///
    /// Deviation, declared: a gradient or pattern fill turns with the shape
    /// whatever its `rotWithShape` (§20.1.8.33, §20.1.8.47).
    pub(crate) fn paint_fill(&self, p: &dyn Painter, (x, y, w, h): Xywh) -> bool {
        #[cfg(feature = "debug-probe")]
        if let (None, Some(name)) = (&self.geometry, &self.unknown_preset) {
            crate::console_log(&format!(
                "shape geom: unknown preset '{name}' → rect fallback"
            ));
        }
        if self.fill.is_none() {
            return false;
        }
        if let Some(ShapeFill::Picture(pic)) = &self.fill {
            return self.paint_picture(p, pic, (x, y, w, h));
        }
        let shadow = self.shadow.as_ref();
        let Some(cmds) = &self.geometry else {
            // No prstGeom / unparseable custGeom / unknown preset → the
            // honest rectangle (solid or box-spanning linear gradient).
            let filled = set_shape_fill_style(p, &self.fill, x, y, w, h);
            if filled {
                let _ = effect::cast(p, shadow, || {
                    p.fill_rect(x, y, w, h);
                    Ok(())
                });
            }
            return filled;
        };
        // The geometry's path (§20.1.9.18). Commands are shape-local px;
        // save/translate puts them at the box. Holes (donut/frame) carry
        // reversed-winding inner contours, so the default nonzero fill leaves
        // them empty.
        p.save();
        let _ = p.translate(x, y);
        // A 3-D preset (cube/can/bevel) with a SOLID base fill paints its
        // per-face shaded regions (painter's order) instead of the single flat
        // geometry fill — each face's base colour scaled by its shade
        // multiplier. A gradient base fill has no single colour to shade, so
        // it falls through to the flat silhouette fill. Declared: a
        // translucent base (an `rgba()` fill) is not shaded; every face draws
        // the base colour.
        let painted_faces = match (&self.faces, self.solid_fill_hex()) {
            (Some(faces), Some(base)) if !faces.is_empty() => {
                // The faces tile the silhouette opaquely and hide it, so one
                // silhouette fill in the base colour casts the shadow for all
                // of them; a shadow per face would darken every shared edge.
                if let Some(s) = shadow {
                    let _ = effect::cast(p, Some(s), || {
                        p.begin_path();
                        trace_path(p, cmds, AT_SHAPE);
                        p.set_fill_style_str(base);
                        p.fill();
                        Ok(())
                    });
                }
                for face in faces {
                    p.begin_path();
                    trace_path(p, &face.path, AT_SHAPE);
                    let hex = crate::engine::color::shade_hex(base, face.shade);
                    p.set_fill_style_str(&hex);
                    p.fill();
                }
                true
            }
            _ => false,
        };
        // Solid → fillStyle string; gradient → a canvas linear gradient
        // spanning the SHAPE box (shape-local space after the translate).
        // Gradient-surface miss → first stop as a solid.
        let filled = !painted_faces && {
            p.begin_path();
            trace_path(p, cmds, AT_SHAPE);
            set_shape_fill_style(p, &self.fill, 0.0, 0.0, w, h)
        };
        if filled {
            let _ = effect::cast(p, shadow, || {
                p.fill();
                Ok(())
            });
        }
        p.restore();
        painted_faces || filled
    }

    /// Fill the shape with the picture `pic` in `frame`: its bitmap drawn as
    /// its crop places it in the frame, at its opacity, clipped to the
    /// silhouette or the frame's rectangle. A clip cuts away the shadow of
    /// what it clips, so the silhouette casts the shadow, filled under the
    /// picture, as for a picture cropped to a shape
    /// ([`draw_picture`](crate::engine::images::draw_picture)).
    ///
    /// Deviation, declared: that shadow pass is opaque black under the
    /// bitmap, so a translucent picture fill shows it through.
    fn paint_picture(&self, p: &dyn Painter, pic: &PictureFill, frame: Xywh) -> bool {
        let (x, y, w, h) = frame;
        let silhouette = || {
            p.begin_path();
            match &self.geometry {
                Some(cmds) => trace_path(p, cmds, (x, y)),
                None => p.rect(x, y, w, h),
            }
        };
        if let Some(shadow) = &self.shadow {
            let _ = effect::cast(p, Some(shadow), || {
                p.set_fill_style_str("#000000");
                silhouette();
                p.fill();
                Ok(())
            });
        }
        p.save();
        silhouette();
        p.clip();
        if pic.alpha < 1.0 {
            p.set_global_alpha(pic.alpha);
        }
        let _ = draw_cropped(p, &pic.key, frame, pic.crop.as_ref());
        p.restore();
        true
    }

    /// Stroke the shape's outline upright in `frame`, round its silhouette,
    /// or on the frame's rectangle when it has none: centred on the edge,
    /// as `a:ln@algn` defaults to (`ctr`, §20.1.2.2.24); then fill its end
    /// decorations ([`LineEnds`]) in its colour. It casts the shadow only
    /// when [`paint_fill`](Self::paint_fill) painted no body (`filled`
    /// false). The caller turns the frame.
    pub(crate) fn paint_outline(&self, p: &dyn Painter, (x, y, w, h): Xywh, filled: bool) {
        let Some(out) = &self.outline else {
            return;
        };
        let shadow = self.shadow.as_ref().filter(|_| !filled);
        let stroke = || {
            p.set_stroke_style_str(&out.color);
            p.set_line_width(out.width_px);
            stroke_dashed(p, out, || {
                let _ = effect::cast(p, shadow, || {
                    match &self.geometry {
                        Some(_) => p.stroke(),
                        None => p.stroke_rect(x, y, w, h),
                    }
                    Ok(())
                });
            });
        };
        match &self.geometry {
            Some(cmds) => {
                p.save();
                let _ = p.translate(x, y);
                p.begin_path();
                trace_path(p, cmds, AT_SHAPE);
                stroke();
                let ends = [&self.ends.head, &self.ends.tail];
                if ends.iter().any(|e| e.is_some()) {
                    p.set_fill_style_str(&out.color);
                    for end in ends.into_iter().flatten() {
                        p.begin_path();
                        trace_path(p, end, AT_SHAPE);
                        let _ = effect::cast(p, shadow, || {
                            p.fill();
                            Ok(())
                        });
                    }
                }
                p.restore();
            }
            None => stroke(),
        }
    }
}

/// A colour choice as CSS: `#rrggbb`, or `rgba()` when the colour is
/// translucent (`alpha`, `alphaMod`, `alphaOff`), a `schemeClr` through
/// `scheme`; see [`crate::engine::color::resolve_color_choice`].
pub(crate) fn color_css(choice: Option<&EGColorChoice>, scheme: SchemeColor) -> Option<String> {
    crate::engine::color::resolve_color_choice(choice?, scheme)
        .map(|(hex, alpha)| crate::engine::color::css_color(&hex, alpha))
}

/// The colour a DrawingML line draws in, from its fill (`a:ln`,
/// §20.1.2.2.24), as CSS (see [`color_css`]): a solid fill's colour, or a
/// gradient fill's first stop's (§20.1.8.33). `None` for `noFill`, a pattern
/// fill, or no fill of its own.
///
/// Deviation, declared: a gradient line draws in its first stop's colour, not
/// as a gradient.
pub(crate) fn line_fill_css(
    fill: Option<&EGLineFillProperties>,
    scheme: SchemeColor,
) -> Option<String> {
    match fill? {
        EGLineFillProperties::SolidFill(sf) => color_css(sf.color_choice.as_deref(), scheme),
        EGLineFillProperties::GradFill(g) => {
            let first = g.gs_lst.as_deref().and_then(|l| l.gs.first());
            color_css(first.and_then(|s| s.color_choice.as_deref()), scheme)
        }
        _ => None,
    }
}

/// The width a DrawingML line draws at, px, from its own `a:ln@w`
/// (`own`, EMU, §20.1.2.2.24) and the `lnRef@idx` of its shape's style
/// (`style_idx`, §20.1.4.2.19): its own width when positive; when absent,
/// the width of the style's line ([`style_line_width_emu`]); a hairline
/// ([`DEFAULT_OUTLINE_PX`]) when zero, or absent with no style line.
///
/// Not measured in Word: what it draws for a line with no `@w`, with and
/// without a style, and for `w="0"`. The spec reads an absent width as 0.
pub(crate) fn line_width_px(own: Option<i32>, style_idx: Option<u32>) -> f64 {
    match own {
        Some(w) if w > 0 => emu_to_px(i64::from(w)),
        Some(_) => DEFAULT_OUTLINE_PX,
        None => style_idx
            .and_then(style_line_width_emu)
            .map_or(DEFAULT_OUTLINE_PX, emu_to_px),
    }
}

/// The width of the theme line a style's `lnRef@idx` references (§20.1.4.2.19,
/// the theme's `a:lnStyleLst`, §20.1.4.1.21), EMU; `None` for idx 0, which
/// references none.
///
/// Deviation, declared: the document's own theme is not read; every theme is
/// taken to be Office's (2013 and later: 6350, 12700 and 19050 EMU, 0.5, 1 and
/// 1.5 pt), so an Office 2007 theme's 9525, 25400 and 38100 draw thinner, and
/// an index past the third draws the third. Not measured in Word.
fn style_line_width_emu(idx: u32) -> Option<i64> {
    match idx {
        0 => None,
        1 => Some(6_350),
        2 => Some(12_700),
        _ => Some(19_050),
    }
}

fn shape_fill(
    sp_pr: &CTShapeProperties,
    style: Option<&ShapeStyle>,
    scheme: SchemeColor,
) -> Option<ShapeFill> {
    use ooxml_dml::types::EGFillProperties as F;
    match sp_pr.fill_properties.as_deref() {
        Some(F::NoFill(_)) => None,
        Some(F::SolidFill(sf)) => {
            color_css(sf.color_choice.as_deref(), scheme).map(ShapeFill::Solid)
        }
        Some(F::GradFill(gf)) => gradient_shape_fill(gf, scheme),
        Some(F::PattFill(pf)) => pattern_shape_fill(pf, scheme),
        Some(F::BlipFill(bf)) => picture_fill(bf).map(ShapeFill::Picture),
        Some(F::GrpFill(_)) => None,
        None => style_fill_ref(style, scheme),
    }
}

/// An explicit `spPr/blipFill` (§20.1.8.14) on a SHAPE: its blip's picture,
/// crop and opacity. `None` for a fill with no embedded picture (a linked
/// one, `r:link`, is not read).
fn picture_fill(bf: &BlipFillProperties) -> Option<PictureFill> {
    let blip = bf.blip.as_deref()?;
    let crop = blip_fill_crop(bf);
    Some(PictureFill {
        key: blip.embed.clone()?,
        crop: (crop != ImageCrop::default()).then_some(crop),
        alpha: blip_alpha(blip_alpha_mod_fix(bf)),
    })
}

/// What part of a picture fill's bitmap is drawn (`a:srcRect`, §20.1.8.55)
/// and where in its box (`a:stretch/a:fillRect`, §20.1.8.56, §20.1.8.30), an
/// absent rectangle being zero: for a slide's picture and a shape's picture
/// fill alike.
pub(crate) fn blip_fill_crop(bf: &BlipFillProperties) -> ImageCrop {
    use ooxml_dml::types::{CTRelativeRect, EGFillModeProperties};
    let rect = |r: Option<&CTRelativeRect>| {
        RelativeRect::from_attrs(|edge| {
            let r = r?;
            // The fork names the `r` attribute `relationship_id`.
            match edge {
                "l" => r.l.as_deref(),
                "t" => r.t.as_deref(),
                "r" => r.relationship_id.as_deref(),
                "b" => r.b.as_deref(),
                _ => None,
            }
        })
    };
    let fill = match bf.fill_mode_properties.as_deref() {
        Some(EGFillModeProperties::Stretch(s)) => s.fill_rect.as_deref(),
        _ => None,
    };
    ImageCrop { src: rect(bf.src_rect.as_deref()), fill: rect(fill) }
}

/// The `amt` of each `a:alphaModFix` effect (§20.1.8.6) of a picture fill's
/// blip, for [`blip_alpha`].
pub(crate) fn blip_alpha_mod_fix(bf: &BlipFillProperties) -> impl Iterator<Item = Option<&str>> {
    bf.blip.iter().flat_map(|b| &b.alpha_mod_fix).map(|e| e.amt.as_deref())
}

/// The style-matrix fill: `style/a:fillRef`. `idx="0"` means "no
/// fill from the style"; any other idx (fill or bg-fill matrix column) paints
/// a solid of the ref's colour child — v1, no fmtScheme gradient lookup.
fn style_fill_ref(style: Option<&ShapeStyle>, scheme: SchemeColor) -> Option<ShapeFill> {
    let style = style?;
    if style.fill_ref.idx == 0 {
        return None;
    }
    color_css(style.fill_ref.color_choice.as_deref(), scheme).map(ShapeFill::Solid)
}

/// An explicit `spPr/gradFill` (§20.1.8.33) on a SHAPE: every `gsLst/gs`
/// stop (`@pos` is a DML positive-fixed-percentage — thousandths or `%`) with
/// a resolvable colour, sorted by pos; the `a:lin@ang` angle (60000ths of a
/// degree clockwise from 3-o'clock), 45° when absent or a path/radial
/// gradient. One stop degrades to a solid; zero resolvable stops → `None`.
fn gradient_shape_fill(
    gf: &ooxml_dml::types::GradientFill,
    scheme: SchemeColor,
) -> Option<ShapeFill> {
    use crate::engine::color::parse_dml_pct;
    use ooxml_dml::types::EGShadeProperties;
    let mut stops: Vec<(f64, String)> = gf
        .gs_lst
        .as_ref()?
        .gs
        .iter()
        .filter_map(|g| {
            let pos = parse_dml_pct(&g.pos)?.clamp(0.0, 1.0);
            Some((pos, color_css(g.color_choice.as_deref(), scheme)?))
        })
        .collect();
    stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    match stops.len() {
        0 => None,
        1 => Some(ShapeFill::Solid(stops.remove(0).1)),
        _ => {
            let angle_deg = match gf.shade_properties.as_deref() {
                Some(EGShadeProperties::Lin(l)) => {
                    l.ang.map(|a| f64::from(a) / 60_000.0).unwrap_or(45.0)
                }
                _ => 45.0,
            };
            Some(ShapeFill::Gradient { stops, angle_deg })
        }
    }
}

/// An explicit `spPr/pattFill` (§20.1.8.47) on a SHAPE: a tier-1 preset
/// (`@prst`) with BOTH colours resolves to a real repeating [`ShapeFill::Pattern`]
/// the painter rasterises; otherwise (an unmapped preset, or a single colour)
/// it degrades to the 50/50 fg/bg blend `Solid` — the documented
/// stand-in. One colour missing → the default (`bgClr` → white, `fgClr` →
/// black) per §20.1.8.47 so the pattern still reads.
fn pattern_shape_fill(
    pf: &ooxml_dml::types::PatternFill,
    scheme: SchemeColor,
) -> Option<ShapeFill> {
    // Opaque hex: the pattern's colours are blended and rasterised as RGB.
    // Declared: pattern colours ignore alpha.
    let resolve = |c: Option<&ooxml_dml::types::CTColor>| {
        c.and_then(|c| {
            crate::engine::color::resolve_color_choice(c.color_choice.as_deref()?, scheme)
        })
        .map(|(hex, _alpha)| hex)
    };
    let fg = resolve(pf.fg_clr.as_deref());
    let bg = resolve(pf.bg_clr.as_deref());
    // Both colours absent → no fill at all (nothing to blend or tile).
    if fg.is_none() && bg.is_none() {
        return None;
    }
    let fg = fg.unwrap_or_else(|| "#000000".to_string());
    let bg = bg.unwrap_or_else(|| "#ffffff".to_string());
    // A tier-1 preset → a real tile; an unmapped one → the blend fallback.
    if let Some(prst) = pf.preset.as_ref() {
        let name = prst.to_string();
        if crate::engine::pattern::pattern_tile(&name).is_some() {
            return Some(ShapeFill::Pattern { prst: name, fg, bg });
        }
        #[cfg(feature = "debug-probe")]
        crate::console_log(&format!(
            "pattFill: unmapped preset '{name}' → 50/50 blend fallback"
        ));
    }
    Some(ShapeFill::Solid(blend_hex_50(&fg, &bg)))
}

/// 50/50 per-channel blend of two `#rrggbb` colours (the pattFill v1 tone, and
/// the painter's pattern-surface-miss fallback). On a bad hex it returns the
/// foreground.
fn blend_hex_50(a: &str, b: &str) -> String {
    let parse = |h: &str| {
        let h = h.trim_start_matches('#');
        // ASCII-hex gate before the byte slices: `len()` counts BYTES, so a
        // 6-byte multi-byte value (`"aé字"`, 6 bytes / 3 chars) reaching here
        // from a document-controlled `<a:srgbClr val=…>` would slice
        // mid-codepoint and panic. `ST_HexColorRGB` is six ASCII hex digits
        // (§20.1.10.19), so this rejects nothing a real document can carry.
        if h.len() != 6 || !h.as_bytes().iter().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let r = u8::from_str_radix(&h[0..2], 16).ok()?;
        let g = u8::from_str_radix(&h[2..4], 16).ok()?;
        let b = u8::from_str_radix(&h[4..6], 16).ok()?;
        Some((u16::from(r), u16::from(g), u16::from(b)))
    };
    match (parse(a), parse(b)) {
        (Some((r1, g1, b1)), Some((r2, g2, b2))) => format!(
            "#{:02x}{:02x}{:02x}",
            (r1 + r2) / 2,
            (g1 + g2) / 2,
            (b1 + b2) / 2
        ),
        _ => a.to_string(),
    }
}

#[cfg(test)]
mod blend_hex_tests {
    use super::blend_hex_50;

    #[test]
    fn blends_valid_hex() {
        assert_eq!(blend_hex_50("#000000", "#FFFFFF"), "#7f7f7f");
    }

    /// A document-controlled `<a:srgbClr val="aé字"/>` is 6 BYTES but 3
    /// CHARS; a byte-length-only gate slices mid-codepoint and panics.
    #[test]
    fn multibyte_six_byte_hex_does_not_panic() {
        assert_eq!(blend_hex_50("aé字", "#FFFFFF"), "aé字");
        assert_eq!(blend_hex_50("#FFFFFF", "aé字"), "#FFFFFF");
    }
}

/// A shape's outline (`spPr/ln`, §20.1.2.2.24): its colour ([`line_fill_css`]),
/// width ([`line_width_px`]) and dash. A line with NO fill of its own (or no
/// `a:ln` at all) takes the style's lnRef colour (the ref's colour child
/// stands in for the theme lnStyleLst entry, so heavily-shaded theme lines
/// read slightly lighter, v1). An explicit `noFill` line kills the outline
/// and does NOT consult the style.
fn shape_outline(
    sp_pr: &CTShapeProperties,
    style: Option<&ShapeStyle>,
    scheme: SchemeColor,
) -> Option<ShapeOutline> {
    let ln = sp_pr.line.as_deref();
    let fill = ln.and_then(|l| l.line_fill_properties.as_deref());
    if matches!(fill, Some(EGLineFillProperties::NoFill(_))) {
        return None;
    }
    let color = line_fill_css(fill, scheme).or_else(|| style_ln_color(style, scheme))?;
    let width_px = line_width_px(ln.and_then(|l| l.width), style.map(|s| s.ln_ref.idx));
    let dash = ln.and_then(|l| line_dash(l.line_dash_properties.as_deref()));
    Some(ShapeOutline {
        color,
        width_px,
        dash,
        ..Default::default()
    })
}

/// The line's dash pattern: `<a:ln>/<a:prstDash val="…">` → a canonical
/// on/off array (line-width multiples) via [`crate::engine::pattern::preset_dash`],
/// or `<a:custDash>` → the `<a:ds d sp>` list mapped through
/// [`crate::engine::pattern::cust_dash`]. Absent / `solid` / an unmapped preset
/// → `None` (a solid stroke).
pub(crate) fn line_dash(dash: Option<&ooxml_dml::types::EGLineDashProperties>) -> Option<Vec<f64>> {
    use ooxml_dml::types::EGLineDashProperties as D;
    match dash? {
        D::PrstDash(p) => crate::engine::pattern::preset_dash(&p.value.as_ref()?.to_string()),
        D::CustDash(c) => {
            let stops: Vec<(f64, f64)> =
                c.ds.iter()
                    .filter_map(|s| {
                        Some((
                            crate::engine::color::parse_dml_pct(&s.d)?,
                            crate::engine::color::parse_dml_pct(&s.sp)?,
                        ))
                    })
                    .collect();
            crate::engine::pattern::cust_dash(&stops)
        }
    }
}

/// The style-matrix line colour: `style/a:lnRef`, idx ≥ 1 → the
/// ref's colour child with its transforms (the `<a:shade>` PowerPoint writes
/// on lnRef children lands here, so the v1 line tone tracks the deck's).
pub(crate) fn style_ln_color(style: Option<&ShapeStyle>, scheme: SchemeColor) -> Option<String> {
    let style = style?;
    if style.ln_ref.idx == 0 {
        return None;
    }
    color_css(style.ln_ref.color_choice.as_deref(), scheme)
}

/// The preset of a shape's `spPr/prstGeom` (the fork parses `prstGeom@prst`
/// into the full `STShapeType` enum + `avLst` unconditionally; there is NO
/// ext-trait accessor for it, so the pub field is read directly) and its
/// adjust values. Only `gd@fmla="val N"` guides are honoured (covers
/// PowerPoint's own output); guide FORMULA chains fall back to the preset's
/// spec default inside `preset_path` — never an error.
fn preset_geometry(sp_pr: &CTShapeProperties) -> Option<(String, Vec<(String, f64)>)> {
    use ooxml_dml::types::EGGeometry;
    let EGGeometry::PrstGeom(pg) = sp_pr.geometry.as_deref()? else {
        return None;
    };
    let adj = pg
        .av_lst
        .as_ref()
        .map(|l| {
            l.gd.iter()
                .filter_map(|g| {
                    crate::engine::geom::adjust_value(&g.fmla).map(|v| (g.name.clone(), v))
                })
                .collect()
        })
        .unwrap_or_default();
    Some((pg.preset.to_string(), adj))
}

/// Resolve a shape's geometry and build its path in shape-local px.
///
/// Returns `(geometry, unknown_preset)`:
///  - `(Some(path), None)` — tier-1 preset or raw custGeom, path built;
///  - `(None, Some(name))` — a preset NOT in tier 1, or `"custGeom"` for an
///    unparseable freeform (the debug-probe field-gap signal); rectangle;
///  - `(None, None)` — no `prstGeom` and no raw custGeom at all.
fn shape_geometry(
    sp_pr: &CTShapeProperties,
    w_px: f64,
    h_px: f64,
    custgeom_xml: Option<&str>,
) -> (Option<Vec<PathCmd>>, Option<String>) {
    // A raw-scanned `<a:custGeom>` wins over the parsed geometry, which never
    // holds the real freeform: the fork mis-parses `<a:moveTo>`/`<a:pt>`, so
    // the host scans the custGeom from the original bytes and parses its path
    // here, for the SAME preset painter to fill+stroke. An unparseable /
    // over-complex custGeom falls through to the rectangle + a debug-probe
    // signal (`unknown_preset = "custGeom"`).
    if let Some(xml) = custgeom_xml {
        match crate::engine::geom::custom_path(xml, w_px, h_px) {
            Some(path) => return (Some(path), None),
            None => return (None, Some("custGeom".to_string())),
        }
    }
    let Some((preset, adj)) = preset_geometry(sp_pr) else {
        return (None, None);
    };
    match preset_path(&preset, w_px, h_px, &adj) {
        Some(path) => (Some(path), None),
        None => (None, Some(preset)),
    }
}

/// The 3-D per-face shaded regions for a shape whose `prstGeom` is a
/// cube/can/bevel (else `None`). Reads the SAME preset name + `avLst` guides as
/// [`shape_geometry`]; a custGeom shape never has preset faces (its silhouette
/// is freeform). The painter shades each face against the shape's solid base
/// fill — see [`ShapePaint::faces`].
fn shape_faces(
    sp_pr: &CTShapeProperties,
    w_px: f64,
    h_px: f64,
    custgeom_xml: Option<&str>,
) -> Option<Vec<ShadedFace>> {
    if custgeom_xml.is_some() {
        return None;
    }
    let (preset, adj) = preset_geometry(sp_pr)?;
    crate::engine::geom::preset_faces(&preset, w_px, h_px, &adj)
}

/// The shadow `sp_pr` casts (`a:effectLst/a:outerShdw`, §20.1.8.26,
/// §20.1.8.45), turned with the object by `turn`, read by
/// [`OuterShadow::of`]. `None` for properties with no effect list, an effect
/// list with no outer shadow, or a shadow that draws nothing.
///
/// Deviations, declared: an `a:effectDag` (§20.1.8.25) is not read, so a
/// shadow inside an effect graph draws nothing; neither is a shadow that comes
/// only from the theme's effect matrix (`a:effectRef`, §20.1.4.2.8), which
/// shape styles reference.
pub(crate) fn outer_shadow(
    sp_pr: &CTShapeProperties,
    scheme: SchemeColor,
    turn: Transform,
) -> Option<OuterShadow> {
    use ooxml_dml::types::EGEffectProperties;
    let Some(EGEffectProperties::EffectLst(list)) = sp_pr.effect_properties.as_deref() else {
        return None;
    };
    let shdw = list.outer_shdw.as_deref()?;
    OuterShadow::of(
        color_css(shdw.color_choice.as_deref(), scheme),
        shdw.blur_rad,
        shdw.dist,
        shdw.dir.map(i64::from),
        shdw.rot_with_shape,
        turn,
    )
}

/// Build the filled arrowhead triangle for one line end (`a:headEnd`/`a:tailEnd`)
/// at `(tip, dir)` (the line's end + its outward unit direction, a
/// [`PathEnd`](crate::engine::geom::PathEnd)).
/// `type="none"` (or absent type) → `None`. All other types
/// (triangle/arrow/stealth/diamond/oval) render as a filled triangle (v1, see
/// [`crate::engine::geom::arrowhead_path`]). The triangle is sized from the pen
/// width × the sm/med/lg `@w`/`@len` multipliers (PowerPoint's defaults are ~3–5
/// pen widths for a med head).
pub(crate) fn arrowhead_for(
    e: &ooxml_dml::types::CTLineEndProperties,
    endpoint: crate::engine::geom::PathEnd,
    width_px: f64,
) -> Option<Vec<PathCmd>> {
    use ooxml_dml::types::{STLineEndLength as L, STLineEndType as T, STLineEndWidth as W};
    match e.r#type {
        None | Some(T::None) => return None,
        _ => {}
    }
    // sm/med/lg → small multipliers on the pen width (med is the spec default).
    let wmul = match e.width {
        Some(W::Sm) => 3.0,
        Some(W::Lg) => 6.0,
        _ => 4.5,
    };
    let lmul = match e.len {
        Some(L::Sm) => 3.0,
        Some(L::Lg) => 6.0,
        _ => 4.5,
    };
    // Floor the pen width so a hairline still yields a visible head.
    let pen = width_px.max(1.0);
    let (tip, dir) = endpoint;
    Some(crate::engine::geom::arrowhead_path(
        tip,
        dir,
        pen * lmul,
        pen * wmul,
    ))
}

/// Set the `fillStyle` for a shape fill: a solid sets the colour string; a
/// gradient builds a linear gradient spanning the `(x, y, w, h)` box (falling
/// back to the first stop as a solid on a surface miss); a pattern rasterises a
/// tile (falling back to the 50/50 fg/bg blend). Returns `false` when there is
/// no fill to paint this way: none, or a picture.
fn set_shape_fill_style(
    p: &dyn Painter,
    fill: &Option<ShapeFill>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> bool {
    match fill {
        Some(ShapeFill::Solid(hex)) => {
            p.set_fill_style_str(hex);
            true
        }
        Some(ShapeFill::Gradient { stops, angle_deg }) => {
            if set_linear_gradient_fill_style(p, x, y, w, h, stops, *angle_deg).is_err() {
                let hex = stops.first().map(|(_, h)| h.as_str()).unwrap_or("#ffffff");
                p.set_fill_style_str(hex);
            }
            true
        }
        Some(ShapeFill::Pattern { prst, fg, bg }) => {
            // TWO distinct misses, both degrading to the 50/50 fg/bg blend:
            //   1. UNMAPPED preset — decided HERE (before any `set_pattern_fill`),
            //      so both backends emit a plain solid fill (byte-identical). The
            //      recorder records no pattern opcode.
            //   2. MAPPED preset but the pattern surface misses (`createPattern`
            //      null) — the canvas backend Errs and the `unwrap_or_else` blends
            //      (today's flow). The recorder ALWAYS records the pattern opcode
            //      for a mapped preset; replay applies the SAME blend on a miss.
            match crate::engine::pattern::pattern_tile(prst) {
                None => p.set_fill_style_str(&blend_hex_50(fg, bg)),
                Some(tile) => {
                    let key = format!("{prst}|{fg}|{bg}");
                    p.set_pattern_fill(&key, &tile, fg, bg)
                        .unwrap_or_else(|_| p.set_fill_style_str(&blend_hex_50(fg, bg)));
                }
            }
            true
        }
        // A picture draws by its own paint (`ShapePaint::paint_picture`).
        Some(ShapeFill::Picture(_)) | None => false,
    }
}

/// Run `stroke` with `line`'s dash in force: its on/off array (line-width
/// multiples, see [`line_dash`]) scaled by the pen width, each segment floored
/// at a sub-pixel minimum so a hairline dash still renders, set before and
/// cleared after. A solid line sets and clears nothing, so the canvas's dash
/// is clear between strokes.
pub(crate) fn stroke_dashed<T>(
    p: &dyn Painter,
    line: &ShapeOutline,
    stroke: impl FnOnce() -> T,
) -> T {
    let dash = line.dash.as_deref().filter(|d| !d.is_empty());
    if let Some(d) = dash {
        let scale = line.width_px.max(1.0);
        let scaled: Vec<f64> = d.iter().map(|seg| (seg * scale).max(0.1)).collect();
        p.set_line_dash(&scaled);
    }
    let drawn = stroke();
    if dash.is_some() {
        p.clear_line_dash();
    }
    drawn
}

/// The style of a picture (`pic:pic`, §20.2.2.5; a slide's `p:pic`,
/// §19.3.1.37) from the crop and opacity of its fill, which the host reads
/// from its `blipFill`, and its shape properties (`spPr`, §20.2.2.6): its
/// outline (`a:ln`, coloured by [`line_fill_css`]), its turn (`a:xfrm`), the
/// preset it is cropped to (`a:prstGeom`) and the shadow it casts, read by
/// [`PictureStyle::of`]. `sp_pr` is `None` for properties the host could not
/// read, which give it none of these.
///
/// Deviation, declared: a picture's `a:custGeom` is not read, so a
/// hand-drawn silhouette draws as the whole rectangle.
pub(crate) fn picture_style<'a>(
    sp_pr: Option<&CTShapeProperties>,
    crop: ImageCrop,
    alpha_mod_fix: impl IntoIterator<Item = Option<&'a str>>,
    scheme: SchemeColor,
) -> Option<Box<PictureStyle>> {
    use ooxml_dml::types::EGGeometry;
    let ln = sp_pr.and_then(|sp| sp.line.as_deref());
    let transform = Transform::of_xfrm(sp_pr.and_then(|sp| sp.transform.as_deref()));
    let prst = match sp_pr.and_then(|sp| sp.geometry.as_deref()) {
        Some(EGGeometry::PrstGeom(pg)) => Some(pg),
        _ => None,
    };
    let preset = prst.map(|pg| pg.preset.to_string());
    let shape = PictureShape::of(
        preset.as_deref(),
        prst.and_then(|pg| pg.av_lst.as_deref())
            .into_iter()
            .flat_map(|l| &l.gd)
            .map(|g| (g.name.as_str(), g.fmla.as_str())),
    );
    let shadow = sp_pr.and_then(|sp| outer_shadow(sp, scheme, transform));
    let color = ln.and_then(|l| line_fill_css(l.line_fill_properties.as_deref(), scheme));
    PictureStyle::of(
        crop,
        alpha_mod_fix,
        color,
        ln.and_then(|l| l.width).map(i64::from),
        transform,
        shape,
        shadow,
    )
}

/// Resolve the linear-gradient axis through the centre of the `(x, y, w, h)` box
/// at `angle_deg` into concrete endpoints, then hand them + the stops to
/// `p.set_linear_gradient` (shared by slide backgrounds and shape fills). The
/// pure axis math lives here; the backend builds the gradient.
pub(crate) fn set_linear_gradient_fill_style(
    p: &dyn Painter,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    stops: &[(f64, String)],
    angle_deg: f64,
) -> Result<(), JsValue> {
    let theta = angle_deg.to_radians();
    let (dx, dy) = (theta.cos(), theta.sin());
    // Half-length of the box's projection onto the gradient axis.
    let half = ((w * dx).abs() + (h * dy).abs()) / 2.0;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let (x0, y0) = (cx - dx * half, cy - dy * half);
    let (x1, y1) = (cx + dx * half, cy + dy * half);
    p.set_linear_gradient(x0, y0, x1, y1, stops)
}

#[cfg(test)]
mod line_tests {
    use super::*;

    /// Shape properties parsed from `inner`, the children of an `a:spPr`.
    fn sp_pr(inner: &str) -> CTShapeProperties {
        let xml = format!("<a:spPr>{inner}</a:spPr>");
        let mut reader = quick_xml::Reader::from_str(&xml);
        let quick_xml::events::Event::Start(e) = reader.read_event().expect("xml") else { panic!("an element") };
        ooxml_xml::RawXmlElement::from_reader(&mut reader, &e).expect("element").parse_as().expect("typed")
    }

    /// A line draws at its own `@w`; with none, at its style line's width;
    /// with a zero one, or none and no style line, as a hairline.
    #[test]
    fn a_line_draws_its_own_width_else_its_style_lines_else_a_hairline() {
        assert_eq!(line_width_px(Some(6_350), Some(2)), emu_to_px(6_350), "its own, though under 1 px");
        assert_eq!(line_width_px(None, Some(2)), emu_to_px(12_700), "the style's second line");
        assert_eq!(line_width_px(None, Some(0)), DEFAULT_OUTLINE_PX, "lnRef 0 references no line");
        assert_eq!(line_width_px(None, None), DEFAULT_OUTLINE_PX, "no width and no style");
        assert_eq!(line_width_px(Some(0), Some(2)), DEFAULT_OUTLINE_PX, "a zero width");
    }

    /// A gradient line draws in its first stop's colour, as a picture's
    /// border does.
    #[test]
    fn a_gradient_line_draws_in_its_first_stop() {
        let p = sp_pr(r#"<a:ln w="12700"><a:gradFill><a:gsLst><a:gs pos="100000"><a:srgbClr val="00FF00"/></a:gs><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs></a:gsLst></a:gradFill></a:ln>"#);
        let out = ShapePaint::of(&p, None, (10.0, 10.0), None, Transform::default(), &|_| None).outline.expect("an outline");
        assert_eq!(out.color, "#00ff00");
    }

    /// The paint of a 200 by 100 px shape with properties `inner`.
    fn paint(inner: &str, custgeom: Option<&str>) -> ShapePaint {
        ShapePaint::of(&sp_pr(inner), None, (200.0, 100.0), custgeom, Transform::default(), &|_| None)
    }

    /// A connector is its open line, unfilled whatever its fill says, and
    /// draws its head at its start and its tail at its end, each pointing
    /// out of the line.
    #[test]
    fn a_connector_is_its_line_and_draws_its_ends() {
        let ends = r#"<a:headEnd type="oval"/><a:tailEnd type="triangle" w="lg" len="lg"/>"#;
        let p = paint(&format!(r#"<a:prstGeom prst="straightConnector1"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{ends}</a:ln>"#), None);
        assert_eq!(p.fill, None, "a line takes no fill");
        assert_eq!(p.geometry, Some(vec![PathCmd::MoveTo { x: 0.0, y: 0.0 }, PathCmd::LineTo { x: 200.0, y: 100.0 }]));
        let tip = |end: &Option<Vec<PathCmd>>| match end.as_deref() {
            Some([PathCmd::MoveTo { x, y }, ..]) => (*x, *y),
            other => panic!("an arrowhead: {other:?}"),
        };
        assert_eq!(tip(&p.ends.head), (0.0, 0.0), "the head at the start");
        assert_eq!(tip(&p.ends.tail), (200.0, 100.0), "the tail at the end");
    }

    /// A shape's ink reaches past its frame by half its pen, or by as far as
    /// its line ends stand out of the frame: a level 3 px line's large head
    /// is 6 pens wide, so 9 px above and below it.
    #[test]
    fn the_ink_reaches_past_the_frame_by_the_pen_or_the_line_ends() {
        let ln = |end: &str| format!(r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="28575"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{end}</a:ln>"#);
        let level = |end: &str| ShapePaint::of(&sp_pr(&ln(end)), None, (200.0, 0.0), None, Transform::default(), &|_| None).ink_margin((200.0, 0.0));
        assert!((level("") - 1.5).abs() < 1e-9, "half the pen: {}", level(""));
        let wide = level(r#"<a:tailEnd type="triangle" w="lg" len="lg"/>"#);
        assert!((wide - 9.0).abs() < 1e-9, "half the head's width: {wide}");
    }

    /// End decorations sit on an open silhouette only, and only when it has
    /// an outline to size them.
    #[test]
    fn a_closed_or_unlined_shape_draws_no_ends() {
        let tail = r#"<a:tailEnd type="triangle"/>"#;
        let rect = paint(&format!(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{tail}</a:ln>"#), None);
        assert_eq!(rect.ends, LineEnds::default(), "a closed rectangle");
        let unlined = paint(&format!(r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="12700"><a:noFill/>{tail}</a:ln>"#), None);
        assert_eq!(unlined.ends, LineEnds::default(), "a line with no line fill");
        let open = r#"<a:custGeom><a:pathLst><a:path w="2" h="2"><a:moveTo><a:pt x="0" y="2"/></a:moveTo><a:lnTo><a:pt x="2" y="0"/></a:lnTo></a:path></a:pathLst></a:custGeom>"#;
        let freeform = paint(&format!(r#"<a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{tail}</a:ln>"#), Some(open));
        assert!(freeform.ends.tail.is_some() && freeform.ends.head.is_none(), "an open freeform: {:?}", freeform.ends);
    }

    /// A picture fill keeps its blip, its crop and its opacity.
    #[test]
    fn a_picture_fill_keeps_its_picture_crop_and_opacity() {
        let p = paint(r#"<a:blipFill><a:blip r:embed="rId7"><a:alphaModFix amt="70000"/></a:blip><a:srcRect l="10000"/><a:stretch><a:fillRect t="-20000"/></a:stretch></a:blipFill>"#, None);
        let Some(ShapeFill::Picture(pic)) = p.fill else { panic!("a picture fill: {:?}", p.fill) };
        assert_eq!(pic.key, "rId7");
        let crop = pic.crop.expect("cropped");
        assert_eq!((crop.src.l, crop.fill.t), (0.1, -0.2));
        assert!((pic.alpha - 0.7).abs() < 1e-9);
        let whole = paint(r#"<a:blipFill><a:blip r:embed="rId7"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#, None);
        assert!(matches!(whole.fill, Some(ShapeFill::Picture(PictureFill { crop: None, alpha: 1.0, .. }))), "uncropped and opaque: {:?}", whole.fill);
    }
}
