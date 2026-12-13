//! A DrawingML shape's paint: its geometry (§20.1.9.18 `a:prstGeom`,
//! §20.1.9.8 `a:custGeom`), the fill, outline and shadow its shape properties
//! give it (`spPr`, §20.1.2.2.35), falling back to its shape style's
//! references (`style`, §20.1.4.2.19), and the paint that draws them upright
//! in the shape's frame. Read from the parsed DrawingML types; a host passes
//! its theme as the colour callback ([`SchemeColor`]) and draws the result
//! under its own turn of the frame.

#![cfg_attr(not(feature = "pml"), allow(dead_code))]

use wasm_bindgen::JsValue;

use ooxml_dml::types::{CTShapeProperties, EGColorChoice, STSchemeColorVal, ShapeStyle};

use crate::engine::effect::{self, OuterShadow};
use crate::engine::geom::{preset_path, trace_path, PathCmd, ShadedFace};
use crate::engine::paint::Painter;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::units::emu_to_px;

/// Resolves a `schemeClr` value (§20.1.2.3.29) to its base `#rrggbb` through
/// the host's theme and colour mapping; `None` for a slot the theme lacks.
pub(crate) type SchemeColor<'a> = &'a dyn Fn(&STSchemeColorVal) -> Option<String>;

/// Where [`trace_path`] lands a shape-local path for a painter that has
/// already translated the context to the shape's top-left corner.
pub(crate) const AT_SHAPE: (f64, f64) = (0.0, 0.0);

/// Default outline width in CSS px when a shape carries an `a:ln` with a colour
/// but no explicit `@w` (§20.1.2.2.24 — the spec default is a hairline). EMU
/// widths (`STLineWidth`) convert via `emu_to_px`; a 0-width line is dropped.
pub(crate) const DEFAULT_OUTLINE_PX: f64 = 1.0;

/// A resolved shape fill. The solid/gradient split a slide background also
/// makes, but shape-scoped: the painter spans the gradient across the SHAPE
/// box, not the page. Sources, in precedence order (§20.1.8 / §20.1.4.2.19):
/// explicit `spPr` fill (`solidFill` → `Solid`, `gradFill` → `Gradient`,
/// `pattFill` → fg/bg 50/50-blend `Solid` — documented v1) → the style-matrix
/// `fillRef` (idx ≥ 1 → solid of the ref's phClr-substitute colour — v1, no
/// fmtScheme fill-style lookup). An explicit `noFill` yields no fill and does
/// NOT fall back to the style.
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
}

/// A shape outline: a colour + a stroke width in CSS px (§20.1.2.2.24) + an
/// optional dash pattern (on/off array in MULTIPLES OF THE LINE WIDTH from
/// `<a:ln>`'s `prstDash`/`custDash`, §20.1.10.48 / §20.1.8.21; `None` = solid,
/// the painter scales each entry by `width_px` before `setLineDash`). This is
/// the shared [`Edge`](crate::engine::border::Edge); DrawingML lines are the
/// only ones that populate `dash`.
pub(crate) use crate::engine::border::Edge as ShapeOutline;

/// How a shape is drawn in its frame: its silhouette, its fill, its outline
/// and the shadow it casts, everything but its text and its turn.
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
    /// Shape fill (solid, linear gradient or pattern), resolved from the
    /// explicit `spPr` fill or the style's `fillRef`.
    pub fill: Option<ShapeFill>,
    /// Outline (`#rrggbb`, width-px, dash) stroked around the silhouette when
    /// the shape carries an `a:ln` with a solid line fill or a style `lnRef`
    /// (§20.1.2.2.24). `None` = no outline / a `noFill` line.
    pub outline: Option<ShapeOutline>,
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
    pub(crate) fn of(
        sp_pr: &CTShapeProperties,
        style: Option<&ShapeStyle>,
        (w, h): (f64, f64),
        custgeom: Option<&str>,
        turn: Transform,
        scheme: SchemeColor,
    ) -> Self {
        let (geometry, unknown_preset) = shape_geometry(sp_pr, w, h, custgeom);
        ShapePaint {
            geometry,
            faces: shape_faces(sp_pr, w, h, custgeom),
            unknown_preset,
            fill: shape_fill(sp_pr, style, scheme),
            outline: shape_outline(sp_pr, style, scheme),
            shadow: outer_shadow(sp_pr, scheme, turn),
        }
    }

    /// The solid fill hex when the fill is [`ShapeFill::Solid`] (`None` for a
    /// gradient/no fill) — the painter's fast path + the test pin surface.
    pub(crate) fn solid_fill_hex(&self) -> Option<&str> {
        match &self.fill {
            Some(ShapeFill::Solid(h)) => Some(h.as_str()),
            _ => None,
        }
    }

    /// Paint the shape upright in `frame`: its fill, then its outline, on its
    /// silhouette, or on the frame's rectangle when it has none. The caller
    /// turns the frame.
    ///
    /// The shadow (§20.1.8.45) is cast ONCE, by the draw that paints what
    /// the shape IS: its fill, or its outline when it has no fill, or one pass
    /// of its silhouette when 3-D faces tile it. Declared: where §20.1.8.26
    /// shadows the shape composited, a filled AND outlined shape's shadow is
    /// the outline's outer half too narrow, because a second shadow would
    /// darken the first where they meet and land inside the shape; and a
    /// shape that is only text casts none.
    ///
    /// Deviation, declared: a gradient or pattern fill turns with the shape
    /// whatever its `rotWithShape` (§20.1.8.33, §20.1.8.47).
    pub(crate) fn paint(&self, p: &dyn Painter, (x, y, w, h): Xywh) {
        let shadow = self.shadow.as_ref();
        if let Some(cmds) = &self.geometry {
            // The preset-geometry path painter — ONE path, filled AND
            // stroked (§20.1.9.18). Commands are shape-local px; save/
            // translate puts them at the box. Holes (donut/frame) carry
            // reversed-winding inner contours, so the default nonzero fill
            // leaves them empty.
            p.save();
            let _ = p.translate(x, y);
            // A 3-D preset (cube/can/bevel) with a SOLID base fill paints
            // its per-face shaded regions (painter's order) instead of the
            // single flat geometry fill — each face's base colour scaled by
            // its shade multiplier. A gradient/none base fill has no single
            // colour to shade, so we fall through to the flat silhouette fill.
            // Declared: a translucent base (an `rgba()` fill) is not shaded;
            // every face draws the base colour.
            let painted_faces = match (&self.faces, self.solid_fill_hex()) {
                (Some(faces), Some(base)) if !faces.is_empty() => {
                    // The faces tile the silhouette opaquely and hide
                    // it, so one silhouette fill in the base colour
                    // casts the shadow for all of them; a shadow per
                    // face would darken every shared edge.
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
            p.begin_path();
            trace_path(p, cmds, AT_SHAPE);
            // Solid → fillStyle string; gradient → a canvas linear
            // gradient spanning the SHAPE box (shape-local space after the
            // translate). Gradient-surface miss → first stop as a solid.
            let filled = !painted_faces && set_shape_fill_style(p, &self.fill, 0.0, 0.0, w, h);
            if filled {
                let _ = effect::cast(p, shadow, || {
                    p.fill();
                    Ok(())
                });
            }
            if let Some(out) = &self.outline {
                p.set_stroke_style_str(&out.color);
                p.set_line_width(out.width_px);
                // Dashed stroke — scale the canonical line-width-multiple
                // array by the pen width, then clear it after so the next
                // shape strokes solid.
                apply_line_dash(p, out.dash.as_deref(), out.width_px);
                let _ = effect::cast(p, shadow.filter(|_| !filled && !painted_faces), || {
                    p.stroke();
                    Ok(())
                });
                p.clear_line_dash();
            }
            p.restore();
        } else {
            // Fallback: no prstGeom / unparseable custGeom / unknown
            // preset → the honest rectangle.
            #[cfg(feature = "debug-probe")]
            if let Some(name) = &self.unknown_preset {
                crate::console_log(&format!("shape geom: unknown preset '{name}' → rect fallback"));
            }
            // Shape fill behind the text (solid or box-spanning
            // linear gradient).
            let filled = set_shape_fill_style(p, &self.fill, x, y, w, h);
            if filled {
                let _ = effect::cast(p, shadow, || {
                    p.fill_rect(x, y, w, h);
                    Ok(())
                });
            }
            // Solid outline stroked on the box edge (§20.1.2.2.24). Inset by
            // half the stroke so the line sits on the box rather than
            // straddling it.
            if let Some(out) = &self.outline {
                p.set_stroke_style_str(&out.color);
                p.set_line_width(out.width_px);
                apply_line_dash(p, out.dash.as_deref(), out.width_px);
                let half = out.width_px / 2.0;
                let _ = effect::cast(p, shadow.filter(|_| !filled), || {
                    p.stroke_rect(x + half, y + half, w - out.width_px, h - out.width_px);
                    Ok(())
                });
                p.clear_line_dash();
            }
        }
    }
}

/// A colour choice as CSS: `#rrggbb`, or `rgba()` when the colour is
/// translucent (`alpha`, `alphaMod`, `alphaOff`), a `schemeClr` through
/// `scheme`; see [`crate::engine::color::resolve_color_choice`].
pub(crate) fn color_css(choice: Option<&EGColorChoice>, scheme: SchemeColor) -> Option<String> {
    crate::engine::color::resolve_color_choice(choice?, scheme).map(|(hex, alpha)| crate::engine::color::css_color(&hex, alpha))
}

/// The CSS colour of an `EGLineFillProperties` that is a `solidFill` (see
/// [`color_css`]); any other line fill returns `None`.
pub(crate) fn solid_line_fill_css(fill: Option<&ooxml_dml::types::EGLineFillProperties>, scheme: SchemeColor) -> Option<String> {
    use ooxml_dml::types::EGLineFillProperties;
    let EGLineFillProperties::SolidFill(sf) = fill? else {
        return None;
    };
    color_css(sf.color_choice.as_deref(), scheme)
}

fn shape_fill(sp_pr: &CTShapeProperties, style: Option<&ShapeStyle>, scheme: SchemeColor) -> Option<ShapeFill> {
    use ooxml_dml::types::EGFillProperties as F;
    match sp_pr.fill_properties.as_deref() {
        Some(F::NoFill(_)) => None,
        Some(F::SolidFill(sf)) => color_css(sf.color_choice.as_deref(), scheme).map(ShapeFill::Solid),
        Some(F::GradFill(gf)) => gradient_shape_fill(gf, scheme),
        Some(F::PattFill(pf)) => pattern_shape_fill(pf, scheme),
        Some(F::BlipFill(_)) | Some(F::GrpFill(_)) => None,
        None => style_fill_ref(style, scheme),
    }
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
fn gradient_shape_fill(gf: &ooxml_dml::types::GradientFill, scheme: SchemeColor) -> Option<ShapeFill> {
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
                Some(EGShadeProperties::Lin(l)) => l.ang.map(|a| f64::from(a) / 60_000.0).unwrap_or(45.0),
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
fn pattern_shape_fill(pf: &ooxml_dml::types::PatternFill, scheme: SchemeColor) -> Option<ShapeFill> {
    // Opaque hex: the pattern's colours are blended and rasterised as RGB.
    // Declared: pattern colours ignore alpha.
    let resolve = |c: Option<&ooxml_dml::types::CTColor>| {
        c.and_then(|c| crate::engine::color::resolve_color_choice(c.color_choice.as_deref()?, scheme))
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
        crate::console_log(&format!("pattFill: unmapped preset '{name}' → 50/50 blend fallback"));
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

/// A shape's outline (`spPr/ln`, §20.1.2.2.24) as a colour + stroke width. An
/// explicit solid line fill wins; a line with NO fill child (or no `a:ln` at
/// all) falls back to the style's lnRef colour (the ref's colour
/// child stands in for the theme lnStyleLst entry, so heavily-shaded theme
/// lines read slightly lighter, v1). An explicit `noFill` line kills the
/// outline and does NOT consult the style. The width is `ln@w` (EMU,
/// `STLineWidth`) → px, floored to a 1px hairline; absent → the spec hairline
/// default. Reading `ln` requires the `dml-lines` feature.
fn shape_outline(sp_pr: &CTShapeProperties, style: Option<&ShapeStyle>, scheme: SchemeColor) -> Option<ShapeOutline> {
    use ooxml_dml::types::EGLineFillProperties as LF;
    let ln = sp_pr.line.as_deref();
    if let Some(l) = ln {
        if matches!(l.line_fill_properties.as_deref(), Some(LF::NoFill(_))) {
            return None;
        }
    }
    let explicit = ln.and_then(|l| solid_line_fill_css(l.line_fill_properties.as_deref(), scheme));
    let color = explicit.or_else(|| style_ln_color(style, scheme))?;
    // `ln@w` is an EMU line width; convert to px. A 0 or absent width falls back
    // to a 1px hairline so a present outline always renders visibly.
    let width_px = ln
        .and_then(|l| l.width)
        .map(|w| emu_to_px(w as i64))
        .filter(|w| *w > 0.0)
        .unwrap_or(DEFAULT_OUTLINE_PX)
        .max(DEFAULT_OUTLINE_PX);
    let dash = ln.and_then(|l| line_dash(l.line_dash_properties.as_deref()));
    Some(ShapeOutline { color, width_px, dash, ..Default::default() })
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
            let stops: Vec<(f64, f64)> = c
                .ds
                .iter()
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
            l.gd
                .iter()
                .filter_map(|g| crate::engine::geom::adjust_value(&g.fmla).map(|v| (g.name.clone(), v)))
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
fn shape_faces(sp_pr: &CTShapeProperties, w_px: f64, h_px: f64, custgeom_xml: Option<&str>) -> Option<Vec<ShadedFace>> {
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
pub(crate) fn outer_shadow(sp_pr: &CTShapeProperties, scheme: SchemeColor, turn: Transform) -> Option<OuterShadow> {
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
/// at `(tip, dir)` (the connector endpoint + its outward unit direction).
/// `type="none"` (or absent type) → `None`. All other types
/// (triangle/arrow/stealth/diamond/oval) render as a filled triangle (v1, see
/// [`crate::engine::geom::arrowhead_path`]). The triangle is sized from the pen
/// width × the sm/med/lg `@w`/`@len` multipliers (PowerPoint's defaults are ~3–5
/// pen widths for a med head).
pub(crate) fn arrowhead_for(
    e: &ooxml_dml::types::CTLineEndProperties,
    endpoint: ((f64, f64), (f64, f64)),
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
    Some(crate::engine::geom::arrowhead_path(tip, dir, pen * lmul, pen * wmul))
}

/// Set the `fillStyle` for a shape fill: a solid sets the colour string; a
/// gradient builds a linear gradient spanning the `(x, y, w, h)` box (falling
/// back to the first stop as a solid on a surface miss); a pattern rasterises a
/// tile (falling back to the 50/50 fg/bg blend). Returns `false` when there is
/// no fill to paint.
fn set_shape_fill_style(p: &dyn Painter, fill: &Option<ShapeFill>, x: f64, y: f64, w: f64, h: f64) -> bool {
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
        None => false,
    }
}

/// Scale a dash array (line-width multiples) by the pen width and set it via
/// `p.set_line_dash` (the canvas backend forwards to `setLineDash`; the recorder
/// emits the opcode). A `None`/empty array clears the dash (the canonical
/// empty-dash op, matching `clear_line_dash`). Floors each segment at a
/// sub-pixel minimum so a hairline dash still renders.
pub(crate) fn apply_line_dash(p: &dyn Painter, dash: Option<&[f64]>, width_px: f64) {
    match dash {
        Some(d) if !d.is_empty() => {
            let scale = width_px.max(1.0);
            let scaled: Vec<f64> = d.iter().map(|seg| (seg * scale).max(0.1)).collect();
            p.set_line_dash(&scaled);
        }
        // None or empty ⇒ ONE canonical empty-dash opcode (matches the in-process
        // `setLineDash([])` and the `ClearLineDash` op the caller's `p.clear_line_dash()` emits).
        _ => p.clear_line_dash(),
    }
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
