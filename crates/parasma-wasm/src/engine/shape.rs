//! A DrawingML shape's paint: its geometry (§20.1.9.18 `a:prstGeom`,
//! §20.1.9.8 `a:custGeom`), the fill, outline and shadow its shape properties
//! give it (`spPr`, §20.1.2.2.35), falling back to its shape style's
//! references (`style`, §20.1.2.2.37) into its theme's format scheme
//! (`a:fmtScheme`, §20.1.4.1.14), and the paint that draws them upright
//! in the shape's frame. Read from the parsed DrawingML types, for Word's
//! shapes and pictures and PowerPoint's alike: a host passes its theme as the
//! colour callback ([`SchemeColor`]) and the format scheme, and draws the
//! result under its own turn of the frame, its fill and its outline as two
//! calls so it can set its text between them or after them.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::rc::Rc;

use wasm_bindgen::JsValue;

use ooxml_dml::types::{
    Blip, BlipFillProperties, CTLineEndProperties, CTRelativeRect, CTShapeProperties, CTStyleMatrix,
    CTStyleMatrixReference, EGColorChoice, EGEffectProperties, EGFillProperties,
    EGLineFillProperties, LineProperties, STCompoundLine, STSchemeColorVal, ShapeStyle,
};

use crate::engine::border::{stroke_styled, EdgeSide, LineStyle};
use crate::engine::effect::{self, Effects, OuterShadow};
use crate::engine::geom::{
    open_path_ends, outside, preset_outline, trace_filled, trace_path, trace_stroked, Insets, Outline, PathCmd, PathEnd, PictureShape, ShapePath,
};
use crate::engine::images::{blip_alpha, draw_cropped, picture_outline, ImageCrop, PictureStyle, Recolor, RelativeRect};
use crate::engine::paint::Painter;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::units::{emu_to_px, pt_to_px};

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

/// The shape properties of a shape (`a:CT_ShapeProperties`, §20.1.2.2.35), with what the
/// typed ones cannot hold. [`raw_shape::shape_props`](crate::engine::raw_shape::shape_props)
/// reads them.
#[derive(Debug, Clone, Default)]
pub(crate) struct ShapeProps {
    pub typed: CTShapeProperties,
    /// Its `a:custGeom` (§20.1.9.8) as markup.
    pub custgeom: Option<String>,
    /// The fill of the group it is in, for its `a:grpFill` (§20.1.8.35).
    pub group_fill: Option<Rc<GroupFill>>,
}

/// The fill of a group, which any number of its members take (`a:grpFill`, §20.1.8.35). It is
/// read once, and resolved once: a group and what is in it are drawn by one theme.
#[derive(Debug)]
pub(crate) struct GroupFill {
    fill: EGFillProperties,
    drawn: OnceCell<Option<ShapeFill>>,
}

impl GroupFill {
    pub(crate) fn new(fill: EGFillProperties) -> Rc<Self> {
        Rc::new(GroupFill { fill, drawn: OnceCell::new() })
    }

    fn drawn(&self, scheme: SchemeColor) -> Option<ShapeFill> {
        self.drawn.get_or_init(|| explicit_fill(&self.fill, scheme)).clone()
    }
}

/// A resolved shape fill, which spans the box of the shape. Sources, in precedence
/// order (§20.1.8): the explicit
/// `spPr` fill ([`explicit_fill`]) → the theme fill the style's `fillRef`
/// names ([`style_fill`]). An explicit `noFill` yields no fill and does NOT
/// fall back to the style.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ShapeFill {
    /// `#rrggbb`.
    Solid(String),
    /// A gradient of two or more stops (`a:gradFill`, §20.1.8.33): `(pos ∈ 0..=1,
    /// #rrggbb)` sorted by pos, one copy for all that a group gives it.
    Gradient { stops: Rc<[(f64, String)]>, spread: Spread },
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

/// How the colours of a gradient run through the box that it fills.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Spread {
    /// Along a line (`a:lin@ang`, §20.1.8.41), in degrees clockwise from 3 o'clock.
    Line(f64),
    /// From a point outwards (`a:path`, §20.1.8.46): the first stop is at the point, a
    /// fraction of the width and of the height that can lie outside of the box, and the last
    /// at the corner farthest from it.
    ///
    /// Declared: the point is the middle of the rectangle that the first stop fills
    /// (`a:fillToRect`, §20.1.8.31), which mostly has no size. A rectangular path and one
    /// along the shape are drawn as a circle.
    Point(f64, f64),
}

impl ShapeFill {
    /// This fill as a path of the shade `shade` wears it ([`ShapePath::fill`]).
    ///
    /// Deviation, declared: a translucent colour and a picture are not shaded.
    fn shaded(&self, shade: f64) -> Cow<'_, ShapeFill> {
        if shade == 1.0 {
            return Cow::Borrowed(self);
        }
        let shaded = |color: &String| crate::engine::color::shade_hex(color, shade);
        Cow::Owned(match self {
            ShapeFill::Solid(color) => ShapeFill::Solid(shaded(color)),
            ShapeFill::Gradient { stops, spread } => ShapeFill::Gradient {
                stops: stops.iter().map(|(at, color)| (*at, shaded(color))).collect(),
                spread: *spread,
            },
            ShapeFill::Pattern { prst, fg, bg } => ShapeFill::Pattern { prst: prst.clone(), fg: shaded(fg), bg: shaded(bg) },
            ShapeFill::Picture(_) => return Cow::Borrowed(self),
        })
    }
}

/// A picture a shape is filled with (`a:blipFill`, §20.1.8.14).
///
/// Deviations, declared: a tiled fill (`a:tile`, §20.1.8.58) is drawn
/// stretched over the shape's box, as a tiled picture is. A metafile picture
/// (EMF, WMF) draws the missing-picture placeholder: this paint draws the
/// key's bitmap and does not reach a host's metafile rasterizer. A slide gives
/// it no key, so that it draws nothing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PictureFill {
    /// The relationship id of its picture (`a:blip@r:embed`, §20.1.8.13),
    /// which a host's bitmaps must be keyed by for it to draw.
    pub key: String,
    /// The part of the picture drawn, and where in the shape's box
    /// ([`blip_fill_crop`]); `None` for the whole picture over the whole box.
    pub crop: Option<ImageCrop>,
    /// Its colours and the opacity it draws at.
    pub look: BlipLook,
}

/// The decorations at a line's two ends, each a filled path in SHAPE-LOCAL
/// px drawn in the line's colour ([`LineEnd::path`]): at its start
/// (DrawingML's `a:headEnd`, §20.1.8.38, VML's `startarrow`) and at its end
/// (`a:tailEnd`, §20.1.8.57, `endarrow`).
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
/// with its line ends and the shadow it casts, everything but its turn and
/// its text, of which it has the place.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ShapePaint {
    /// The paths of the shape's preset (§20.1.9.18 `a:prstGeom`) or its
    /// freeform, in SHAPE-LOCAL px (the painter translates to the frame).
    /// `None` = no `prstGeom` (placeholders without explicit geometry) or an
    /// unparseable custGeom: both paint the rectangle fallback.
    pub geometry: Option<Vec<ShapePath>>,
    /// Where its text stands ([`Outline::text`]), as the shape lies: its host
    /// adds the insets of the text ([`Insets::for_text`]). Zero, the whole
    /// frame, without a geometry.
    pub text: Insets,
    /// Shape fill (solid, gradient, pattern or picture), resolved from
    /// the explicit `spPr` fill or the theme fill its style references.
    pub fill: Option<ShapeFill>,
    /// Outline (colour, width-px, dash) stroked around the silhouette when
    /// the shape carries an `a:ln` with a solid or gradient line fill, or its
    /// style references a theme line ([`shape_line`]). `None` = no outline /
    /// a `noFill` line.
    pub outline: Option<ShapeOutline>,
    /// The decorations at the ends of an open silhouette, drawn with the
    /// outline; none for a closed one or a shape with no outline.
    pub ends: LineEnds,
    /// Its effects (`a:effectLst`, §20.1.8.26), its own or its style's.
    pub effects: Effects,
}

/// What [`ShapePaint::paint_fill`] has painted of a shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Painted {
    Nothing,
    /// Its body, which has cast the shadow.
    Body,
    /// The outline too, as its effects are those of both.
    All,
}

impl ShapePaint {
    /// The paint of a shape whose properties are `props` and whose style is
    /// `style`, in a frame `w` by `h` px. What `props` leave out, the style
    /// takes from `format`, the host theme's format scheme; `None` when the
    /// theme has none, and then its references draw the approximations of
    /// [`style_fill`] and [`shape_line`]. `turn` is how
    /// the shape turns on its frame, which turns its effects with it.
    ///
    /// A shape none of whose paths is filled (`a:path@fill`), as a line's is
    /// not, takes no fill. When the last path its line is drawn along does
    /// not close, a line's or a freeform's, the line's end decorations
    /// (`a:headEnd`, `a:tailEnd`) stand at that path's ends
    /// ([`open_path_ends`]), sized by its outline's width.
    ///
    /// Deviations, declared: a closed path draws no end decorations whatever
    /// its line says, nor does one that starts or ends in an arc (the `arc`
    /// preset, a freeform's `a:arcTo`). The line is not shortened under its
    /// decorations.
    pub(crate) fn of(
        props: &ShapeProps,
        style: Option<&ShapeStyle>,
        format: Option<&CTStyleMatrix>,
        (w, h): (f64, f64),
        turn: Transform,
        scheme: SchemeColor,
    ) -> Self {
        let sp_pr = &props.typed;
        let (geometry, text) = shape_geometry(sp_pr, w, h, props.custgeom.as_deref()).map(|Outline { paths, text }| (paths, text)).unzip();
        let unfilled = geometry.as_ref().is_some_and(|paths| paths.iter().all(|path| path.fill.is_none()));
        let (outline, ends) = match shape_line(sp_pr, style, format, scheme) {
            Some(line) => {
                let lined = geometry.iter().flatten().rfind(|path| path.stroke);
                let ends = lined.and_then(|path| open_path_ends(&path.cmds)).map(|at| line.ends(at));
                (Some(line.outline), ends.unwrap_or_default())
            }
            None => (None, LineEnds::default()),
        };
        ShapePaint {
            geometry,
            text: text.unwrap_or_default(),
            fill: if unfilled { None } else { shape_fill(props, style, format, scheme) },
            outline,
            ends,
            effects: shape_effects(sp_pr, style, format, scheme, turn),
        }
    }

    /// How far past its `w` by `h` px frame the shape can draw, px: its ink
    /// and its effects. A window that culls the shape
    /// by its frame grows the frame by this, so a line whose frame has no
    /// height is drawn in every window its stroke reaches.
    pub(crate) fn ink_margin(&self, size: (f64, f64)) -> f64 {
        let ink = self.ink(size);
        ink + self.effects.reach((size.0 + 2.0 * ink, size.1 + 2.0 * ink))
    }

    /// How far past its `w` by `h` px frame its ink reaches, px: its silhouette,
    /// as the tail of a callout, with half its outline's pen, or its end decorations.
    fn ink(&self, size: (f64, f64)) -> f64 {
        let silhouette = outside(self.geometry.iter().flatten().map(|path| &path.cmds[..]), size);
        let ends = outside([&self.ends.head, &self.ends.tail].into_iter().flatten().map(|end| &end[..]), size);
        (self.pen() + silhouette).max(ends)
    }

    /// Half the width of its outline, px.
    fn pen(&self) -> f64 {
        self.outline.as_ref().map_or(0.0, |o| o.width_px / 2.0)
    }

    /// The colour of a [`ShapeFill::Solid`] fill, `None` for any other.
    #[cfg(test)]
    pub(crate) fn solid_fill_hex(&self) -> Option<&str> {
        match &self.fill {
            Some(ShapeFill::Solid(h)) => Some(h.as_str()),
            _ => None,
        }
    }

    /// Fill the shape upright in `frame`: its silhouette, or the frame's
    /// rectangle when it has none, and the shadow (§20.1.8.45) its fill
    /// casts. The caller turns the frame. Returns what it painted, for
    /// [`paint_outline`](Self::paint_outline): the outline too if the shape
    /// has more effects than a shadow ([`Effects::draw`]).
    ///
    /// The shadow is cast ONCE, by the draw that paints what the shape IS:
    /// its fill, or its outline when it has no fill, or one pass of its
    /// silhouette when several paths are filled. Declared: where §20.1.8.26
    /// shadows the shape composited, a filled AND outlined shape's shadow is
    /// the outline's outer half too narrow, because a second shadow would
    /// darken the first where they meet and land inside the shape; and a
    /// shape that is only text casts none.
    ///
    /// Deviation, declared: a gradient or pattern fill turns with the shape
    /// whatever its `rotWithShape` (§20.1.8.33, §20.1.8.47).
    pub(crate) fn paint_fill(&self, p: &dyn Painter, frame: Xywh) -> Painted {
        let ink = || effect::with_corners(self.ink((frame.2, frame.3)), self.pen());
        let all = self.effects.draw(p, frame, self.pen(), ink, |p, frame| {
            self.fill(p, frame, None);
            self.stroke(p, frame, None);
            Ok(())
        });
        match all {
            Ok(true) => Painted::All,
            _ if self.fill(p, frame, self.effects.shadow.as_ref()) => Painted::Body,
            _ => Painted::Nothing,
        }
    }

    /// Fill the shape, its body casting `shadow`. Whether it has one.
    fn fill(&self, p: &dyn Painter, (x, y, w, h): Xywh, shadow: Option<&OuterShadow>) -> bool {
        let Some(fill) = &self.fill else {
            return false;
        };
        if let ShapeFill::Picture(pic) = fill {
            return self.paint_picture(p, pic, (x, y, w, h), shadow);
        }
        let Some(paths) = &self.geometry else {
            // No prstGeom / unparseable custGeom → the honest rectangle.
            set_shape_fill_style(p, fill, x, y, w, h);
            let _ = effect::cast(p, shadow, || {
                p.fill_rect(x, y, w, h);
                Ok(())
            });
            return true;
        };
        // Each path in its shade of the fill, which spans the SHAPE box
        // (shape-local space after the translate).
        let draw = |paths: &[ShapePath], shade: f64, shadow: Option<&OuterShadow>| {
            p.begin_path();
            trace_filled(p, paths, AT_SHAPE);
            set_shape_fill_style(p, &fill.shaded(shade), 0.0, 0.0, w, h);
            let _ = effect::cast(p, shadow, || {
                p.fill();
                Ok(())
            });
        };
        let filled = paths.iter().filter(|path| path.fill.is_some()).count();
        p.save();
        let _ = p.translate(x, y);
        // Several paths tile the silhouette and hide it, so one fill of it
        // casts the shadow for all of them; a shadow for each would darken
        // every shared edge. Declared: it shows through a translucent fill.
        if filled > 1 && shadow.is_some() {
            draw(paths, 1.0, shadow);
        }
        for path in paths {
            if let Some(shade) = path.fill {
                draw(std::slice::from_ref(path), shade, shadow.filter(|_| filled == 1));
            }
        }
        p.restore();
        filled > 0
    }

    /// Fill the shape with the picture `pic` in `frame`: its bitmap drawn as
    /// its crop places it in the frame, at its opacity, clipped to the
    /// silhouette or the frame's rectangle. A clip cuts away the shadow of
    /// what it clips, so the silhouette casts the shadow, filled under the
    /// picture, as for a picture cropped to a shape
    /// ([`draw_picture`](crate::engine::images::draw_picture)).
    ///
    /// A picture that is not there fills nothing: a placeholder would hide what is under the
    /// shape.
    ///
    /// Deviation, declared: that shadow pass is opaque black under the
    /// bitmap, so a translucent picture fill shows it through.
    fn paint_picture(&self, p: &dyn Painter, pic: &PictureFill, frame: Xywh, shadow: Option<&OuterShadow>) -> bool {
        let (x, y, w, h) = frame;
        let silhouette = || {
            p.begin_path();
            match &self.geometry {
                Some(paths) => trace_filled(p, paths, (x, y)),
                None => p.rect(x, y, w, h),
            }
        };
        if shadow.is_some() {
            let _ = effect::cast(p, shadow, || {
                p.set_fill_style_str("#000000");
                silhouette();
                p.fill();
                Ok(())
            });
        }
        p.save();
        silhouette();
        p.clip();
        if pic.look.alpha < 1.0 {
            p.set_global_alpha(pic.look.alpha);
        }
        p.leave_missing_images(true);
        let _ = draw_cropped(p, &pic.key, frame, pic.crop.as_ref(), pic.look.recolor.as_ref());
        p.leave_missing_images(false);
        p.restore();
        true
    }

    /// Stroke the shape's outline upright in `frame`, round its silhouette,
    /// or on the frame's rectangle when it has none: centred on the edge,
    /// as `a:ln@algn` defaults to (`ctr`, §20.1.2.2.24); then fill its end
    /// decorations ([`LineEnds`]) in its colour, after `painted` by
    /// [`paint_fill`](Self::paint_fill). It casts the shadow only
    /// when that painted no body. The caller turns the frame.
    pub(crate) fn paint_outline(&self, p: &dyn Painter, frame: Xywh, painted: Painted) {
        match painted {
            Painted::Nothing => self.stroke(p, frame, self.effects.shadow.as_ref()),
            Painted::Body => self.stroke(p, frame, None),
            Painted::All => {}
        }
    }

    /// Stroke the outline and fill its end decorations, each casting `shadow`.
    fn stroke(&self, p: &dyn Painter, (x, y, w, h): Xywh, shadow: Option<&OuterShadow>) {
        let Some(out) = &self.outline else {
            return;
        };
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
            Some(paths) => {
                p.save();
                let _ = p.translate(x, y);
                p.begin_path();
                trace_stroked(p, paths, AT_SHAPE);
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

/// The width a DrawingML line draws at, px, from its `a:ln@w` (EMU,
/// §20.1.2.2.24): a hairline ([`DEFAULT_OUTLINE_PX`]) when zero or absent,
/// which the spec reads as zero.
///
/// Not measured in Word: what it draws for a line with no `@w` and no style
/// line to take one from, and for `w="0"`.
pub(crate) fn line_width_px(w: Option<i32>) -> f64 {
    w.filter(|w| *w > 0).map_or(DEFAULT_OUTLINE_PX, |w| emu_to_px(i64::from(w)))
}

/// `scheme`, with `phClr` (§20.1.10.54) answered by the colour of the style
/// reference `r`: a theme's styles name that placeholder where the colour of
/// the reference goes, and apply their own transforms to it.
///
/// Deviation, declared: the reference colour's opacity is dropped.
fn with_placeholder<'a>(r: &CTStyleMatrixReference, scheme: SchemeColor<'a>) -> impl Fn(&STSchemeColorVal) -> Option<String> + 'a {
    let color = r.color_choice.as_deref().and_then(|c| crate::engine::color::resolve_color_choice(c, scheme));
    move |v| match v {
        STSchemeColorVal::PhClr => color.as_ref().map(|(hex, _alpha)| hex.clone()),
        v => scheme(v),
    }
}

fn shape_fill(
    props: &ShapeProps,
    style: Option<&ShapeStyle>,
    format: Option<&CTStyleMatrix>,
    scheme: SchemeColor,
) -> Option<ShapeFill> {
    match props.typed.fill_properties.as_deref() {
        Some(EGFillProperties::GrpFill(_)) => props.group_fill.as_ref()?.drawn(scheme),
        Some(fill) => explicit_fill(fill, scheme),
        None => style_fill(&style?.fill_ref, format, scheme),
    }
}

/// What a fill element (§20.1.8) paints: `solidFill` → `Solid`, `gradFill` →
/// `Gradient`, `pattFill` → `Pattern` or its fg/bg 50/50-blend `Solid`,
/// `blipFill` → `Picture`; nothing for `noFill`, nor for `grpFill`, which only a group
/// gives a meaning.
pub(crate) fn explicit_fill(fill: &EGFillProperties, scheme: SchemeColor) -> Option<ShapeFill> {
    use EGFillProperties as F;
    match fill {
        F::SolidFill(sf) => color_css(sf.color_choice.as_deref(), scheme).map(ShapeFill::Solid),
        F::GradFill(gf) => gradient_shape_fill(gf, MAX_STOPS, scheme),
        F::PattFill(pf) => pattern_shape_fill(pf, scheme),
        F::BlipFill(bf) => picture_fill(bf, scheme).map(ShapeFill::Picture),
        F::NoFill(_) | F::GrpFill(_) => None,
    }
}

/// A picture that fills (`a:blipFill`, §20.1.8.14): its blip's picture,
/// crop, colours and opacity. `None` for a fill with no embedded picture (a linked
/// one, `r:link`, is not read).
fn picture_fill(bf: &BlipFillProperties, scheme: SchemeColor) -> Option<PictureFill> {
    let blip = bf.blip.as_deref()?;
    Some(PictureFill { key: blip.embed.clone()?, crop: blip_fill_crop(bf).kept(), look: BlipLook::of(Some(blip), scheme) })
}

/// What the effects of a blip (`a:blip`, §20.1.8.13) make of its picture.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlipLook {
    /// `None` for the colours of the picture itself.
    pub recolor: Option<Recolor>,
    /// The opacity it draws at ([`blip_alpha`]).
    pub alpha: f64,
}

impl BlipLook {
    /// The look of a picture with the effects of `blip`, their colours through `scheme`.
    ///
    /// Of those that change its colours, these are read: one colour in place of another
    /// (`a:clrChange`, §20.1.8.16), greys (`a:grayscl`, §20.1.8.34), black and white
    /// (`a:biLevel`, §20.1.8.11), two tones (`a:duotone`, §20.1.8.23), and brightness and
    /// contrast (`a:lum`, §20.1.8.42). An effect that cannot be read, as one whose
    /// colour the theme lacks, changes nothing.
    ///
    /// Deviations, declared: they apply in this order, not in that of the markup, and of
    /// several of a kind the first does. The opacities of the two tones are dropped. The
    /// other effects of a blip (`a:clrRepl`, `a:hsl`, `a:tint`, `a:blur`,
    /// `a:fillOverlay`, and those of the opacity but `a:alphaModFix`) are not read.
    pub(crate) fn of(blip: Option<&Blip>, scheme: SchemeColor) -> Self {
        use crate::engine::color::{hex_to_rgb, parse_dml_pct, resolve_color_choice};
        let Some(blip) = blip else { return BlipLook { recolor: None, alpha: 1.0 } };
        let rgb = |color: Option<&EGColorChoice>| -> Option<(String, f64)> {
            let (hex, alpha) = resolve_color_choice(color?, scheme)?;
            let (r, g, b) = hex_to_rgb(&hex)?;
            Some((format!("{r:.0},{g:.0},{b:.0}"), alpha))
        };
        let pct = |of: &str| parse_dml_pct(of).unwrap_or(0.0).clamp(-1.0, 1.0);
        let change = blip.clr_change.first().and_then(|change| {
            let (from, _) = rgb(change.clr_from.color_choice.as_deref())?;
            let (to, alpha) = rgb(change.clr_to.color_choice.as_deref())?;
            Some(format!(r#""from":[{from}],"to":[{to},{:.0}]"#, alpha * 255.0))
        });
        let duotone = blip.duotone.first().and_then(|tones| {
            let (dark, light) = (rgb(tones.color_choice.first())?.0, rgb(tones.color_choice.get(1))?.0);
            Some(format!(r#""duotone":[[{dark}],[{light}]]"#))
        });
        let parts = [
            change,
            blip.grayscl.first().map(|_| r#""gray":true"#.to_owned()),
            blip.bi_level.first().and_then(|level| parse_dml_pct(&level.thresh)).map(|level| format!(r#""threshold":{level}"#)),
            duotone,
            blip.lum.first().map(|lum| (pct(lum.bright.as_deref().unwrap_or("0")), pct(lum.contrast.as_deref().unwrap_or("0"))))
                .filter(|lum| *lum != (0.0, 0.0))
                .map(|(bright, contrast)| format!(r#""bright":{bright},"contrast":{contrast}"#)),
        ];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        BlipLook {
            recolor: (!parts.is_empty()).then(|| Recolor(format!("{{{}}}", parts.join(",")).into())),
            alpha: blip_alpha(blip.alpha_mod_fix.iter().map(|fix| fix.amt.as_deref())),
        }
    }
}

/// What part of a picture fill's bitmap is drawn (`a:srcRect`, §20.1.8.55)
/// and where in its box (`a:stretch/a:fillRect`, §20.1.8.56, §20.1.8.30), an
/// absent rectangle being zero: for a slide's picture and a shape's picture
/// fill alike.
pub(crate) fn blip_fill_crop(bf: &BlipFillProperties) -> ImageCrop {
    use ooxml_dml::types::EGFillModeProperties;
    let fill = match bf.fill_mode_properties.as_deref() {
        Some(EGFillModeProperties::Stretch(s)) => s.fill_rect.as_deref(),
        _ => None,
    };
    ImageCrop { src: relative_rect(bf.src_rect.as_deref()), fill: relative_rect(fill) }
}

/// A `CT_RelativeRect` (§20.1.8.55, §20.1.8.31), an absent one being zero.
fn relative_rect(rect: Option<&CTRelativeRect>) -> RelativeRect {
    RelativeRect::from_attrs(|edge| {
        let rect = rect?;
        // The fork names the `r` attribute `relationship_id`.
        match edge {
            "l" => rect.l.as_deref(),
            "t" => rect.t.as_deref(),
            "r" => rect.relationship_id.as_deref(),
            "b" => rect.b.as_deref(),
            _ => None,
        }
    })
}

/// The theme fill a style's `a:fillRef` names (§20.1.4.2.10), in the
/// reference's colour: idx 0 and 1000 are no fill, 1 to 999 count the fill
/// styles of `format` and 1001 and above its background fill styles.
///
/// Deviations, declared: with no format scheme every idx but 0 is a solid of
/// the reference's colour, and so is, guessed, an idx past the end of its list, which
/// the spec gives no meaning. So is a theme fill that is a picture if the host does not
/// draw those ([`format_scheme`](crate::engine::fonts::format_scheme)).
pub(crate) fn style_fill(r: &CTStyleMatrixReference, format: Option<&CTStyleMatrix>, scheme: SchemeColor) -> Option<ShapeFill> {
    let entry = match (r.idx as usize, format) {
        (0, _) | (1000, Some(_)) => return None,
        (_, None) => None,
        (idx @ 1..1000, Some(f)) => f.fill_style_lst.fill_properties.get(idx - 1),
        (idx, Some(f)) => f.bg_fill_style_lst.fill_properties.get(idx - 1001),
    };
    let color = || color_css(r.color_choice.as_deref(), scheme).map(ShapeFill::Solid);
    match entry {
        None => color(),
        Some(EGFillProperties::BlipFill(picture)) => {
            picture_fill(picture, &with_placeholder(r, scheme)).map(ShapeFill::Picture).or_else(color)
        }
        Some(fill) => explicit_fill(fill, &with_placeholder(r, scheme)),
    }
}

/// The most stops of a gradient that are read. Declared: those after them are left out, as
/// each draw hands them all to the canvas.
const MAX_STOPS: usize = 256;

/// A gradient fill (§20.1.8.33): every `gsLst/gs`
/// stop (`@pos` is a DML positive-fixed-percentage — thousandths or `%`) with
/// a resolvable colour, sorted by pos; the `a:lin@ang` angle (60000ths of a
/// degree clockwise from 3-o'clock), 45° when absent, or the point that an
/// `a:path` runs from. One stop degrades to a solid; zero resolvable stops → `None`.
/// Stops after the first `most` are left out.
pub(crate) fn gradient_shape_fill(
    gf: &ooxml_dml::types::GradientFill,
    most: usize,
    scheme: SchemeColor,
) -> Option<ShapeFill> {
    use crate::engine::color::parse_dml_pct;
    use ooxml_dml::types::EGShadeProperties;
    let mut stops: Vec<(f64, String)> = gf
        .gs_lst
        .as_ref()?
        .gs
        .iter()
        .take(most)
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
            let spread = match gf.shade_properties.as_deref() {
                Some(EGShadeProperties::Lin(l)) => Spread::Line(l.ang.map_or(45.0, |a| f64::from(a) / 60_000.0)),
                Some(EGShadeProperties::Path(path)) => {
                    let RelativeRect { l, t, r, b } = relative_rect(path.fill_to_rect.as_deref());
                    let middle = |near: f64, far: f64| ((near + 1.0 - far) / 2.0).clamp(-100.0, 100.0);
                    Spread::Point(middle(l, r), middle(t, b))
                }
                None => Spread::Line(45.0),
            };
            Some(ShapeFill::Gradient { stops: stops.into(), spread })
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

/// The line a shape or a connector draws ([`shape_line`]): its outline, and
/// the decorations its ends take (`a:headEnd`, `a:tailEnd`).
pub(crate) struct ShapeLine<'a> {
    pub outline: ShapeOutline,
    head: Option<&'a CTLineEndProperties>,
    tail: Option<&'a CTLineEndProperties>,
}

impl ShapeLine<'_> {
    /// Its decorations on a path that starts at `head` and ends at `tail`,
    /// sized by its width ([`LineEnd::path`]).
    pub(crate) fn ends(&self, (head, tail): (PathEnd, PathEnd)) -> LineEnds {
        let end = |e: Option<&CTLineEndProperties>, at| Some(line_end(e?)?.path(at, self.outline.width_px));
        LineEnds { head: end(self.head, head), tail: end(self.tail, tail) }
    }
}

/// The line of a shape (§20.1.2.2.24): each property (fill, width, dash, end
/// decorations) its own `a:ln` gives, else the one the theme line its style's
/// `a:lnRef` names gives (§20.1.4.2.19: `idx` counts the line styles of
/// `format` from 1, and 0 names none), in the reference's colour. `None` for
/// a shape that draws no line: neither gives a colour, or the one that
/// decides it is `noFill`.
///
/// Deviations, declared: with no format scheme, or an idx past its line
/// styles, the line is a solid in the reference's colour as wide as Office
/// 2013's theme line of that idx ([`office_line_width_emu`]). A theme line
/// whose fill is missing or is not drawn here (a pattern) takes the
/// reference's colour too. Not measured in Word.
pub(crate) fn shape_line<'a>(
    sp_pr: &'a CTShapeProperties,
    style: Option<&ShapeStyle>,
    format: Option<&'a CTStyleMatrix>,
    scheme: SchemeColor,
) -> Option<ShapeLine<'a>> {
    themed_line(sp_pr.line.as_deref(), style.map(|s| s.ln_ref.as_ref()), format, scheme)
}

/// The same for a line `own` and a reference to a theme line, of which either can be missing,
/// as an edge in a table style has one of the two (§20.1.4.2.28).
pub(crate) fn themed_line<'a>(
    own: Option<&'a LineProperties>,
    reference: Option<&CTStyleMatrixReference>,
    format: Option<&'a CTStyleMatrix>,
    scheme: SchemeColor,
) -> Option<ShapeLine<'a>> {
    use EGLineFillProperties::NoFill;
    let reference = reference.filter(|r| r.idx != 0);
    let theme = reference.and_then(|r| format?.ln_style_lst.line.get(r.idx as usize - 1));

    let style_color = |r: &CTStyleMatrixReference| match theme.and_then(|l| l.line_fill_properties.as_deref()) {
        Some(NoFill(_)) => None,
        fill => line_fill_css(fill, &with_placeholder(r, scheme)).or_else(|| color_css(r.color_choice.as_deref(), scheme)),
    };
    let color = match own.and_then(|l| l.line_fill_properties.as_deref()) {
        Some(NoFill(_)) => return None,
        fill => line_fill_css(fill, scheme).or_else(|| style_color(reference?))?,
    };
    let width = own.and_then(|l| l.width).or_else(|| match theme {
        Some(l) => l.width,
        None => reference.map(|r| office_line_width_emu(r.idx)),
    });
    let lines = || own.into_iter().chain(theme);
    Some(ShapeLine {
        outline: ShapeOutline {
            color,
            width_px: line_width_px(width),
            dash: line_dash(lines().find_map(|l| l.line_dash_properties.as_deref())),
            style: compound(lines().find_map(|l| l.cmpd)),
        },
        head: lines().find_map(|l| l.head_end.as_deref()),
        tail: lines().find_map(|l| l.tail_end.as_deref()),
    })
}

/// The parallel strokes of a line (`a:ln@cmpd`, §20.1.10.15). Declared: only the edges of cells
/// are drawn in them ([`stroke_edge`]), and the outline of a shape is one stroke as wide as all.
fn compound(kind: Option<STCompoundLine>) -> LineStyle {
    match kind {
        Some(STCompoundLine::Dbl) => LineStyle::Double,
        Some(STCompoundLine::ThickThin) => LineStyle::ThickThinSmallGap,
        Some(STCompoundLine::ThinThick) => LineStyle::ThinThickSmallGap,
        Some(STCompoundLine::Tri) => LineStyle::ThinThickThinSmallGap,
        Some(STCompoundLine::Sng) | None => LineStyle::Single,
    }
}

/// Strokes `line` from `from` to `to` as the edge of a box on its side `side`: dashed, or in the
/// parallel strokes that it has.
///
/// Guessed: how wide these are and how far apart, by their share of the whole width, which is
/// that of [`stroke_styled`]. Declared: they are not dashed.
pub(crate) fn stroke_edge(p: &dyn Painter, line: &ShapeOutline, side: EdgeSide, from: (f64, f64), to: (f64, f64)) {
    let strokes = match line.style {
        LineStyle::Double => 3.0,
        LineStyle::ThickThinSmallGap | LineStyle::ThinThickSmallGap => 1.5,
        LineStyle::ThinThickThinSmallGap => 2.0,
        _ => {
            p.set_stroke_style_str(&line.color);
            p.set_line_width(line.width_px);
            return stroke_dashed(p, line, || {
                p.begin_path();
                p.move_to(from.0, from.1);
                p.line_to(to.0, to.1);
                p.stroke();
            });
        }
    };
    stroke_styled(p, &ShapeOutline { width_px: line.width_px / strokes, dash: None, ..line.clone() }, side, from, to);
}

/// The width of the line style `idx` (1 and up) of the theme Office 2013 and
/// later give new documents, EMU (0.5, 1 and 1.5 pt): what a style's line
/// draws at when its theme gives no line of that index. An index past the
/// third draws the third.
fn office_line_width_emu(idx: u32) -> i32 {
    match idx {
        1 => 6_350,
        2 => 12_700,
        _ => 19_050,
    }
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

/// The preset of a shape's `spPr/prstGeom` (the fork parses `prstGeom@prst`
/// into the full `STShapeType` enum + `avLst` unconditionally; there is NO
/// ext-trait accessor for it, so the pub field is read directly) and its
/// adjust values, those of the form `val N`
/// ([`adjust_value`](crate::engine::geom::adjust_value)); the preset's own
/// default stands for any other.
pub(crate) fn preset_geometry(sp_pr: &CTShapeProperties) -> Option<(String, Vec<(String, f64)>)> {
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

/// The outline of a shape in its `w_px` by `h_px` box: its `a:custGeom`'s when it
/// has one, else its preset's. `None` for neither, and for a custGeom that
/// does not parse, which debug-probe logs.
///
/// `custgeom_xml` is the markup because the typed parser rejects the points of a
/// path ([`crate::engine::raw_shape::shape_props`]).
fn shape_geometry(sp_pr: &CTShapeProperties, w_px: f64, h_px: f64, custgeom_xml: Option<&str>) -> Option<Outline> {
    if let Some(xml) = custgeom_xml {
        let outline = crate::engine::geom::custom_outline(xml, w_px, h_px);
        #[cfg(feature = "debug-probe")]
        if outline.is_none() {
            crate::console_log("shape geom: unparseable custGeom → rect fallback");
        }
        return outline;
    }
    let (preset, adjs) = preset_geometry(sp_pr)?;
    preset_outline(&preset, w_px, h_px, &adjs)
}

/// The shadow a shape casts, turned with it by `turn`: its own effects' when
/// `sp_pr` has any, an empty list being none, else those of the theme effect
/// its style's `a:effectRef` names (§20.1.4.2.8: `idx` counts the effect
/// styles of `format` from 1, and 0 names none), in the reference's colour.
///
/// Deviation, declared: the effects alone are read of an effect style
/// (§20.1.4.1.11); its scene and its bevel are not drawn.
pub(crate) fn shape_effects(
    sp_pr: &CTShapeProperties,
    style: Option<&ShapeStyle>,
    format: Option<&CTStyleMatrix>,
    scheme: SchemeColor,
    turn: Transform,
) -> Effects {
    match (sp_pr.effect_properties.as_deref(), style) {
        (Some(own), _) => Effects::of(own, scheme, turn),
        (None, Some(style)) => style_effects(&style.effect_ref, format, scheme, turn),
        (None, None) => Effects::default(),
    }
}

/// The effects of the effect style that `r` names.
pub(crate) fn style_effects(r: &CTStyleMatrixReference, format: Option<&CTStyleMatrix>, scheme: SchemeColor, turn: Transform) -> Effects {
    effect_style(r, format).map_or_else(Effects::default, |named| Effects::of(named, &with_placeholder(r, scheme), turn))
}

fn effect_style<'a>(r: &CTStyleMatrixReference, format: Option<&'a CTStyleMatrix>) -> Option<&'a EGEffectProperties> {
    let styles = &format?.effect_style_lst.effect_style;
    styles.get((r.idx as usize).checked_sub(1)?)?.effect_properties.as_deref()
}

/// Whether [`shape_effects`] has a reflection, which can lie as far away as the shape is large.
pub(crate) fn has_reflection(sp_pr: &CTShapeProperties, style: Option<&ShapeStyle>, format: Option<&CTStyleMatrix>) -> bool {
    let own = sp_pr.effect_properties.as_deref();
    let named = own.or_else(|| effect_style(&style?.effect_ref, format));
    matches!(named, Some(EGEffectProperties::EffectLst(list)) if list.reflection.is_some())
}

/// How wide or how long a line's end decoration is: DrawingML's `sm`, `med`
/// and `lg` (§20.1.10.37 `ST_LineEndLength`, §20.1.10.38 `ST_LineEndWidth`),
/// VML's `narrow` to `wide` and `short` to `long` (Part 4 §19.1.2.21). Both
/// default to medium.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EndSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl EndSize {
    /// The size in widths of the line.
    fn pens(self) -> f64 {
        match self {
            EndSize::Small => 2.0,
            EndSize::Medium => 3.0,
            EndSize::Large => 5.0,
        }
    }
}

/// The decoration at one end of a line, of either format: its size across
/// the line and along it.
///
/// Deviation, declared: every kind (a triangle, a stealth or open arrow, a
/// diamond, an oval) is drawn as a filled triangle
/// ([`arrowhead_path`](crate::engine::geom::arrowhead_path)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineEnd {
    pub(crate) width: EndSize,
    pub(crate) length: EndSize,
}

impl LineEnd {
    /// The decoration at the line end `(tip, dir)`, on a line `pen_px` wide,
    /// as a filled path in the line's own px.
    ///
    /// MEASURED IN WORD, on lines of 0.5, 1 and 3 pt with heads as wide as
    /// they are long: small is 2 widths of the line, medium 3 and large 5,
    /// and a line under 2 pt sizes its heads as a 2 pt line does. Declared,
    /// not measured: a head whose width and length differ takes each
    /// multiple alone, and PowerPoint's and Excel's heads are Word's.
    pub(crate) fn path(self, (tip, dir): PathEnd, pen_px: f64) -> Vec<PathCmd> {
        let pen = pen_px.max(pt_to_px(2.0));
        crate::engine::geom::arrowhead_path(tip, dir, pen * self.length.pens(), pen * self.width.pens())
    }
}

/// The decoration a DrawingML line end draws (`a:headEnd`, §20.1.8.38;
/// `a:tailEnd`, §20.1.8.57), `None` for `type="none"` or no type.
fn line_end(e: &CTLineEndProperties) -> Option<LineEnd> {
    use ooxml_dml::types::{STLineEndLength as L, STLineEndType as T, STLineEndWidth as W};
    if matches!(e.r#type, None | Some(T::None)) {
        return None;
    }
    Some(LineEnd {
        width: match e.width {
            Some(W::Sm) => EndSize::Small,
            Some(W::Lg) => EndSize::Large,
            _ => EndSize::Medium,
        },
        length: match e.len {
            Some(L::Sm) => EndSize::Small,
            Some(L::Lg) => EndSize::Large,
            _ => EndSize::Medium,
        },
    })
}

/// Set the `fillStyle` for a shape fill: a solid sets the colour string; a
/// gradient builds one spanning the `(x, y, w, h)` box (falling
/// back to the first stop as a solid on a surface miss); a pattern rasterises a
/// tile (falling back to the 50/50 fg/bg blend). A picture sets none: it draws
/// by its own paint ([`ShapePaint::paint_picture`]).
pub(crate) fn set_shape_fill_style(
    p: &dyn Painter,
    fill: &ShapeFill,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) {
    match fill {
        ShapeFill::Solid(hex) => p.set_fill_style_str(hex),
        ShapeFill::Gradient { stops, spread } => {
            let set = match *spread {
                Spread::Line(angle_deg) => set_linear_gradient_fill_style(p, x, y, w, h, stops, angle_deg),
                Spread::Point(fx, fy) => {
                    let far = |f: f64| f.abs().max((1.0 - f).abs());
                    let radius = (far(fx) * w).hypot(far(fy) * h);
                    let (fx, fy) = (x + fx * w, y + fy * h);
                    p.set_radial_gradient(fx, fy, 0.0, fx, fy, radius, stops)
                }
            };
            if set.is_err() {
                let hex = stops.first().map(|(_, h)| h.as_str()).unwrap_or("#ffffff");
                p.set_fill_style_str(hex);
            }
        }
        ShapeFill::Pattern { prst, fg, bg } => {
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
        }
        ShapeFill::Picture(_) => {}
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
/// §19.3.1.37) from the crop of its fill and the `look` of its blip, which the host reads
/// from its `blipFill`, its shape properties (`spPr`, §20.2.2.6): its
/// outline (`a:ln`, coloured by [`line_fill_css`]), the preset it is cropped
/// to (`a:prstGeom`) and its effects, and how it turns, `transform`:
/// by its own `a:xfrm`, and by the groups that hold it where the host places
/// it so. `sp_pr` is `None` for properties the host could not read, which
/// give it none of these.
///
/// Deviation, declared: a picture's `a:custGeom` is not read, so a
/// hand-drawn silhouette draws as the whole rectangle.
pub(crate) fn picture_style(
    sp_pr: Option<&CTShapeProperties>,
    transform: Transform,
    crop: ImageCrop,
    look: BlipLook,
    scheme: SchemeColor,
) -> Option<Box<PictureStyle>> {
    use ooxml_dml::types::EGGeometry;
    let ln = sp_pr.and_then(|sp| sp.line.as_deref());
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
    let effects = sp_pr.and_then(|sp| sp.effect_properties.as_deref()).map_or_else(Effects::default, |own| Effects::of(own, scheme, transform));
    let color = ln.and_then(|l| line_fill_css(l.line_fill_properties.as_deref(), scheme));
    PictureStyle {
        outline: picture_outline(color, ln.and_then(|l| l.width).map(i64::from)),
        crop: crop.kept(),
        recolor: look.recolor,
        alpha: look.alpha,
        transform,
        shape,
        effects,
    }
    .kept()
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
        parse(&format!("<a:spPr>{inner}</a:spPr>"))
    }

    /// The element `xml` as its typed DrawingML.
    fn parse<T: ooxml_xml::FromXml>(xml: &str) -> T {
        let mut reader = quick_xml::Reader::from_str(xml);
        let quick_xml::events::Event::Start(e) = reader.read_event().expect("xml") else { panic!("an element") };
        ooxml_xml::RawXmlElement::from_reader(&mut reader, &e).expect("element").parse_as().expect("typed")
    }

    /// A line draws at its own `@w`, however thin; with a zero one, or none
    /// and no style line to take one from, as a hairline.
    #[test]
    fn a_line_draws_its_own_width_else_a_hairline() {
        let width = |w: &str, style: Option<&ShapeStyle>| {
            let p = sp_pr(&format!(r#"<a:ln{w}><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln>"#));
            shape_line(&p, style, None, &|_| None).expect("a line").outline.width_px
        };
        let style = |ln: u32| -> ShapeStyle { parse(&format!(r#"<a:style><a:lnRef idx="{ln}"/><a:fillRef idx="0"/><a:effectRef idx="0"/><a:fontRef idx="minor"/></a:style>"#)) };
        assert_eq!(width(r#" w="6350""#, Some(&style(2))), emu_to_px(6_350), "its own, though under 1 px");
        assert_eq!(width("", Some(&style(0))), DEFAULT_OUTLINE_PX, "lnRef 0 references no line");
        assert_eq!(width("", None), DEFAULT_OUTLINE_PX, "no width and no style");
        assert_eq!(width(r#" w="0""#, Some(&style(2))), DEFAULT_OUTLINE_PX, "a zero width");
    }

    /// A gradient line draws in its first stop's colour, as a picture's
    /// border does.
    #[test]
    fn a_gradient_line_draws_in_its_first_stop() {
        let p = sp_pr(r#"<a:ln w="12700"><a:gradFill><a:gsLst><a:gs pos="100000"><a:srgbClr val="00FF00"/></a:gs><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs></a:gsLst></a:gradFill></a:ln>"#);
        let out = ShapePaint::of(&ShapeProps { typed: p, ..Default::default() }, None, None, (10.0, 10.0), Transform::default(), &|_| None).outline.expect("an outline");
        assert_eq!(out.color, "#00ff00");
    }

    /// The paint of a shape of the size `size` px with properties `inner`.
    fn paint_in(inner: &str, custgeom: Option<&str>, size: (f64, f64)) -> ShapePaint {
        let props = ShapeProps { typed: sp_pr(inner), custgeom: custgeom.map(str::to_owned), group_fill: None };
        ShapePaint::of(&props, None, None, size, Transform::default(), &|_| None)
    }

    /// The same, 200 by 100 px.
    fn paint(inner: &str, custgeom: Option<&str>) -> ShapePaint {
        paint_in(inner, custgeom, (200.0, 100.0))
    }

    /// The fill of a shape with the gradient of `stops` that runs as `run` says.
    fn gradient(stops: &str, run: &str) -> (Rc<[(f64, String)]>, Spread) {
        match paint(&format!("<a:gradFill><a:gsLst>{stops}</a:gsLst>{run}</a:gradFill>"), None).fill {
            Some(ShapeFill::Gradient { stops, spread }) => (stops, spread),
            other => panic!("a gradient: {other:?}"),
        }
    }

    const TWO_STOPS: &str = r#"<a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="100000"><a:srgbClr val="0000FF"/></a:gs>"#;

    /// A gradient along a path starts in the rectangle that it names (§20.1.8.31), from
    /// where it is drawn as a circle that reaches the corner farthest away.
    #[test]
    fn a_path_gradient_runs_from_its_point_to_the_farthest_corner() {
        let from = |rect: &str| gradient(TWO_STOPS, &format!(r#"<a:path path="circle">{rect}</a:path>"#)).1;
        assert_eq!(from(r#"<a:fillToRect l="50000" t="50000" r="50000" b="50000"/>"#), Spread::Point(0.5, 0.5));
        assert_eq!(from(r#"<a:fillToRect l="100000" t="100000"/>"#), Spread::Point(1.0, 1.0));
        assert_eq!(from(r#"<a:fillToRect r="100000" b="100000"/>"#), Spread::Point(0.0, 0.0));
        assert_eq!(from(r#"<a:fillToRect l="25000" t="0" r="50000" b="0"/>"#), Spread::Point(0.375, 0.5), "the middle of a wide one");
        assert_eq!(from(""), Spread::Point(0.5, 0.5));
        assert_eq!(from(r#"<a:fillToRect l="50000" t="-100000" r="50000" b="200000"/>"#), Spread::Point(0.5, -1.0), "above the shape");
        assert_eq!(gradient(TWO_STOPS, "").1, Spread::Line(45.0));

        use crate::engine::displaylist::{DrawCmd, RecordingPainter};
        let circle = |fx: f64, fy: f64| {
            let recorded = RecordingPainter::new();
            let fill = ShapeFill::Gradient { stops: gradient(TWO_STOPS, "").0, spread: Spread::Point(fx, fy) };
            set_shape_fill_style(&recorded, &fill, 10.0, 20.0, 30.0, 40.0);
            match recorded.take()[..] {
                [DrawCmd::SetRadialGradient { x0, y0, r0: 0.0, x1, y1, r1, .. }] if (x0, y0) == (x1, y1) => (x1, y1, r1),
                ref other => panic!("a circle: {other:?}"),
            }
        };
        assert_eq!(circle(1.0, 0.25), (40.0, 30.0, 30.0f64.hypot(30.0)), "to the lower left corner");
        assert_eq!(circle(0.5, -1.0), (25.0, -20.0, 15.0f64.hypot(80.0)), "from above");
    }

    /// However many members take the fill of a group, there is one copy of its stops.
    #[test]
    fn the_members_of_a_group_share_its_gradient() {
        let fill: EGFillProperties = parse(&format!("<a:gradFill><a:gsLst>{TWO_STOPS}</a:gsLst></a:gradFill>"));
        let props = ShapeProps { typed: sp_pr("<a:grpFill/>"), custgeom: None, group_fill: Some(GroupFill::new(fill)) };
        let stops = || match ShapePaint::of(&props, None, None, (10.0, 10.0), Transform::default(), &|_| None).fill {
            Some(ShapeFill::Gradient { stops, .. }) => stops,
            other => panic!("a gradient: {other:?}"),
        };
        assert!(Rc::ptr_eq(&stops(), &stops()));
        assert_eq!(paint("<a:grpFill/>", None).fill, None, "outside a group");
    }

    #[test]
    fn a_gradient_has_so_many_stops_and_no_more() {
        let stops: String = (0..=100_000).step_by(100).map(|at| format!(r#"<a:gs pos="{at}"><a:srgbClr val="FF0000"/></a:gs>"#)).collect();
        assert_eq!(gradient(&stops, "").0.len(), MAX_STOPS);
    }

    /// A connector is its open line, unfilled whatever its fill says, and
    /// draws its head at its start and its tail at its end, each pointing
    /// out of the line.
    #[test]
    fn a_connector_is_its_line_and_draws_its_ends() {
        let ends = r#"<a:headEnd type="oval"/><a:tailEnd type="triangle" w="lg" len="lg"/>"#;
        let p = paint(&format!(r#"<a:prstGeom prst="straightConnector1"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{ends}</a:ln>"#), None);
        assert_eq!(p.fill, None, "a line takes no fill");
        assert_eq!(p.geometry.unwrap()[0].cmds, [PathCmd::MoveTo { x: 0.0, y: 0.0 }, PathCmd::LineTo { x: 200.0, y: 100.0 }]);
        let tip = |end: &Option<Vec<PathCmd>>| match end.as_deref() {
            Some([PathCmd::MoveTo { x, y }, ..]) => (*x, *y),
            other => panic!("an arrowhead: {other:?}"),
        };
        assert_eq!(tip(&p.ends.head), (0.0, 0.0), "the head at the start");
        assert_eq!(tip(&p.ends.tail), (200.0, 100.0), "the tail at the end");
    }

    /// A shape's ink reaches past its frame by half its pen, or by as far as
    /// its line ends stand out of the frame: a level 3 px line's large head
    /// is 5 pens wide, so 7.5 px above and below it.
    #[test]
    fn the_ink_reaches_past_the_frame_by_the_pen_or_the_line_ends() {
        let ln = |end: &str| format!(r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="28575"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{end}</a:ln>"#);
        let level = |end: &str| paint_in(&ln(end), None, (200.0, 0.0)).ink_margin((200.0, 0.0));
        assert!((level("") - 1.5).abs() < 1e-9, "half the pen: {}", level(""));
        let wide = level(r#"<a:tailEnd type="triangle" w="lg" len="lg"/>"#);
        assert!((wide - 7.5).abs() < 1e-9, "half the head's width: {wide}");
    }

    /// The tail of a callout can lie far out of its frame.
    #[test]
    fn the_ink_reaches_as_far_as_the_silhouette() {
        let callout = r#"<a:prstGeom prst="wedgeRectCallout"><a:avLst><a:gd name="adj1" fmla="val 0"/><a:gd name="adj2" fmla="val 150000"/></a:avLst></a:prstGeom>"#;
        let reach = paint_in(callout, None, (200.0, 100.0)).ink_margin((200.0, 100.0));
        assert!((reach - 100.0).abs() < 1e-9, "a height below the frame: {reach}");
    }

    /// MEASURED IN WORD: an arrowhead is 2, 3 or 5 line widths long and
    /// wide, small, medium (the default) or large, and a line under 2 pt
    /// sizes it as a 2 pt line does. Its tip is the line's end.
    #[test]
    fn an_arrowhead_is_two_three_or_five_line_widths() {
        let head = |w_emu: u32, size: &str| {
            let ln = format!(r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="{w_emu}"><a:solidFill><a:srgbClr val="000000"/></a:solidFill><a:tailEnd type="triangle"{size}/></a:ln>"#);
            let p = paint_in(&ln, None, (200.0, 0.0));
            match p.ends.tail.as_deref() {
                Some([PathCmd::MoveTo { x: tip, y: 0.0 }, PathCmd::LineTo { x: base, y: y1 }, PathCmd::LineTo { y: y2, .. }, PathCmd::Close]) => {
                    assert_eq!(*tip, 200.0, "the tip is the line's end");
                    (tip - base, (y1 - y2).abs())
                }
                other => panic!("a triangle: {other:?}"),
            }
        };
        let pt = |pt: f64| pt * 4.0 / 3.0;
        for (w_emu, size, long, wide) in [
            (38_100, r#" w="sm" len="sm""#, pt(6.0), pt(6.0)),
            (38_100, "", pt(9.0), pt(9.0)),
            (38_100, r#" w="lg" len="lg""#, pt(15.0), pt(15.0)),
            (38_100, r#" w="sm" len="lg""#, pt(15.0), pt(6.0)),
            (12_700, "", pt(6.0), pt(6.0)),
            (6_350, r#" w="lg" len="lg""#, pt(10.0), pt(10.0)),
        ] {
            let (got_long, got_wide) = head(w_emu, size);
            assert!((got_long - long).abs() < 1e-9 && (got_wide - wide).abs() < 1e-9, "{w_emu} EMU{size}: {got_long} by {got_wide}, not {long} by {wide}");
        }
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

    /// What the effects of a blip make of its colours, whatever their order. One that cannot
    /// be read changes nothing, nor does one of nothing.
    #[test]
    fn the_effects_of_a_blip_change_its_colours() {
        let look = |effects: &str| {
            let fill = format!(r#"<a:blipFill><a:blip r:embed="rId7">{effects}</a:blip></a:blipFill>"#);
            let Some(ShapeFill::Picture(pic)) = paint(&fill, None).fill else { panic!("a picture fill") };
            (pic.look.recolor.map_or(String::new(), |recolor| recolor.0.to_string()), pic.look.alpha)
        };
        let red = r#"<a:srgbClr val="FF0000"/>"#;
        let clear = r#"<a:srgbClr val="FFFFFF"><a:alpha val="0"/></a:srgbClr>"#;
        let swap = format!("<a:clrChange><a:clrFrom>{red}</a:clrFrom><a:clrTo>{clear}</a:clrTo></a:clrChange>");
        assert_eq!(look(&swap).0, r#"{"from":[255,0,0],"to":[255,255,255,0]}"#);
        assert_eq!(look(&format!("<a:duotone>{red}{clear}</a:duotone>")).0, r#"{"duotone":[[255,0,0],[255,255,255]]}"#);
        assert_eq!(look(r#"<a:biLevel thresh="50%"/>"#).0, r#"{"threshold":0.5}"#);
        assert_eq!(look(r#"<a:lum bright="-20000"/>"#).0, r#"{"bright":-0.2,"contrast":0}"#);
        let all = format!(r#"<a:lum contrast="40000"/><a:grayscl/><a:alphaModFix amt="50000"/>{swap}"#);
        assert_eq!(look(&all), (r#"{"from":[255,0,0],"to":[255,255,255,0],"gray":true,"bright":0,"contrast":0.4}"#.into(), 0.5));
        let unknown = r#"<a:duotone><a:srgbClr val="000000"/><a:schemeClr val="accent1"/></a:duotone>"#;
        for nothing in ["", unknown, "<a:lum/>", r#"<a:lum bright="NaN"/>"#, r#"<a:biLevel thresh="half"/>"#] {
            assert_eq!(look(nothing), (String::new(), 1.0), "{nothing}");
        }
    }

    /// A picture fill keeps its blip, its crop and its opacity.
    #[test]
    fn a_picture_fill_keeps_its_picture_crop_and_opacity() {
        let p = paint(r#"<a:blipFill><a:blip r:embed="rId7"><a:alphaModFix amt="70000"/></a:blip><a:srcRect l="10000"/><a:stretch><a:fillRect t="-20000"/></a:stretch></a:blipFill>"#, None);
        let Some(ShapeFill::Picture(pic)) = p.fill else { panic!("a picture fill: {:?}", p.fill) };
        assert_eq!(pic.key, "rId7");
        let crop = pic.crop.expect("cropped");
        assert_eq!((crop.src.l, crop.fill.t), (0.1, -0.2));
        assert!((pic.look.alpha - 0.7).abs() < 1e-9);
        let whole = paint(r#"<a:blipFill><a:blip r:embed="rId7"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#, None);
        assert!(matches!(whole.fill, Some(ShapeFill::Picture(PictureFill { crop: None, look: BlipLook { recolor: None, alpha: 1.0 }, .. }))), "uncropped and opaque: {:?}", whole.fill);
    }
}
