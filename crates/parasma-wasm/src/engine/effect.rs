//! DrawingML effects (`a:effectLst`, §20.1.8.26), for every format: what an
//! object's effect list draws, and the paint that draws it.
//!
//! §20.1.8.26 applies the effects of a list in a fixed order, each to the shape
//! composited with those before it. An outer shadow alone is cast by the canvas,
//! from the draws of the object ([`cast`]). Any other effect needs the object as
//! one picture, which only the page can make: it gets the commands that draw the
//! object, and does the rest ([`Layered`], effects.ts).
//!
//! Deviations, declared: the blur, the fill overlay, the inner shadow, the
//! reflection and the preset shadow of a list are not drawn, nor is an
//! `a:effectDag` (§20.1.8.25). The text of a shape has no part in its effects.

use std::rc::Rc;

use ooxml_dml::types::EGEffectProperties;
use wasm_bindgen::JsValue;

use crate::engine::color::resolve_color_choice;
use crate::engine::displaylist::RecordingPainter;
use crate::engine::paint::Painter;
use crate::engine::shape::{color_css, SchemeColor};
use crate::engine::transform::{Transform, Xywh};
use crate::engine::units::emu_to_px;

/// What the effects of an object draw (`a:effectLst`, §20.1.8.26).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Effects {
    pub(crate) shadow: Option<OuterShadow>,
    /// `None` for an object with no effect but the shadow, as most are.
    pub(crate) layered: Option<Rc<Layered>>,
}

/// The effects of an object that has more than a shadow.
#[derive(Debug, PartialEq)]
pub(crate) struct Layered {
    /// All of them, the shadow too: a JSON object whose members are those of `Effects`
    /// in packages/parasma-core/src/effects.ts, where they are told and drawn.
    text: Box<str>,
    /// How far around the object they reach, px, but for the shadow.
    reach: f64,
}

impl Effects {
    /// What `effects` draw for an object that turns by `turn`, their colours through
    /// `scheme`. An effect with no radius, or in a colour that the theme lacks, draws nothing.
    pub(crate) fn of(effects: &EGEffectProperties, scheme: SchemeColor, turn: Transform) -> Self {
        let EGEffectProperties::EffectLst(list) = effects else { return Effects::default() };
        let radius = |emu: i64| Some(emu_to_px(emu)).filter(|px| *px > 0.0);
        let shadow = list.outer_shdw.as_deref().and_then(|shdw| {
            OuterShadow::of(
                color_css(shdw.color_choice.as_deref(), scheme),
                shdw.blur_rad,
                shdw.dist,
                shdw.dir.map(i64::from),
                shdw.rot_with_shape,
                turn,
            )
        });
        let glow = list.glow.as_deref().and_then(|glow| {
            let (color, alpha) = resolve_color_choice(glow.color_choice.as_deref()?, scheme)?;
            Some((color, alpha, radius(glow.rad?)?))
        });
        let soft_edge = list.soft_edge.as_deref().and_then(|edge| radius(edge.rad));
        if glow.is_none() && soft_edge.is_none() {
            return Effects { shadow, layered: None };
        }
        let parts = [
            shadow.as_ref().map(|OuterShadow { color, dx, dy, blur }| format!(r#""shadow":{{"color":"{color}","dx":{dx},"dy":{dy},"blur":{blur}}}"#)),
            glow.as_ref().map(|(color, alpha, radius)| format!(r#""glow":{{"color":"{color}","alpha":{alpha},"radius":{radius}}}"#)),
            soft_edge.map(|radius| format!(r#""softEdge":{radius}"#)),
        ];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        let layered = Layered { text: format!("{{{}}}", parts.join(",")).into(), reach: glow.map_or(0.0, |(_, _, radius)| radius) };
        Effects { shadow, layered: Some(Rc::new(layered)) }
    }

    /// How far past the ink of the object they can draw, px.
    pub(crate) fn reach(&self) -> f64 {
        let shadow = self.shadow.as_ref().map_or(0.0, |s| s.dx.abs().max(s.dy.abs()) + s.blur);
        self.layered.as_ref().map_or(0.0, |layered| layered.reach) + shadow
    }

    /// Have the page draw an object with all of its effects, if it has more than a shadow:
    /// what `object` draws at the frame that it gets, for the object in `frame`, whose ink
    /// reaches at most `ink` px out of that. False, and nothing drawn, if it has not, or if `p`
    /// cannot: then the caller draws the object with its shadow.
    pub(crate) fn draw(
        &self,
        p: &dyn Painter,
        (x, y, w, h): Xywh,
        ink: impl FnOnce() -> f64,
        object: impl FnOnce(&dyn Painter, Xywh) -> Result<(), JsValue>,
    ) -> Result<bool, JsValue> {
        let Some(layered) = &self.layered else { return Ok(false) };
        let recorder = RecordingPainter::new();
        object(&recorder, (0.0, 0.0, w, h))?;
        p.save();
        let _ = p.translate(x, y);
        let drawn = p.draw_with_effects(&layered.text, (w, h, ink()), recorder.take());
        p.restore();
        Ok(drawn)
    }
}

/// The shadow an object casts behind itself (`a:outerShdw`, §20.1.8.45): the
/// colour it casts in, how far it is offset, and how far it is blurred, in the
/// page's own px. One value for every format, read from the markup by each
/// host and cast by [`cast`].
///
/// The offset is where the shadow falls on the PAGE, so a turned object's
/// shadow has its turn already folded in (see [`OuterShadow::of`]) — canvas
/// offsets a shadow in device space, which no transform in force can turn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OuterShadow {
    /// A CSS colour, its opacity folded in.
    pub(crate) color: String,
    /// How far right of the object it falls; negative is left.
    pub(crate) dx: f64,
    /// How far below the object it falls; negative is above.
    pub(crate) dy: f64,
    /// Its blur as canvas `shadowBlur`: twice the standard deviation of the
    /// Gaussian the shadow is blurred by. Zero is a hard-edged shadow.
    pub(crate) blur: f64,
}

impl OuterShadow {
    /// The shadow an `a:outerShdw` casts (§20.1.8.45): in `color`, blurred by
    /// `blur_rad_emu` (`@blurRad`), `dist_emu` (`@dist`) away in the direction
    /// `dir_60k` (`@dir`), turned with the object by its `turn` unless
    /// `rot_with_shape` is off.
    ///
    /// `None` when it would draw nothing: with no colour, which the schema
    /// requires and so only markup that is wrong omits, or neither offset nor
    /// blurred, which lies exactly under its own object.
    ///
    /// `@dir` is 60000ths of a degree, positive clockwise (`ST_Angle`,
    /// §20.1.10.3), and the page's y runs down, so 0 casts the shadow to the
    /// right and 90° casts it down. `@rotWithShape` defaults to true (§A.4.1),
    /// so by default the direction turns with the object — though no file
    /// seen relies on that: of the 1925 outer shadows in a 2258-file corpus,
    /// nearly all in themes' effect styles, 98 % write the attribute and every
    /// one writes `0`.
    ///
    /// Deviations, declared: the scales (`@sx`, `@sy`), the skews (`@kx`,
    /// `@ky`) and the alignment (`@algn`) are not read, so a shadow is always
    /// the object's own size and shape, never stretched, leaned or re-anchored.
    /// A flipped object's shadow is not flipped with it. On a slide a group's
    /// turn does not turn the shadow of a shape inside it, only the shape's
    /// own `a:xfrm` does; a Word group's turn does, and its vertical flip
    /// counts as a half turn there ([`Mat::orientation`](crate::engine::transform::Mat::orientation)).
    pub(crate) fn of(
        color: Option<String>,
        blur_rad_emu: Option<i64>,
        dist_emu: Option<i64>,
        dir_60k: Option<i64>,
        rot_with_shape: Option<bool>,
        turn: Transform,
    ) -> Option<Self> {
        let color = color?;
        let dir = (dir_60k.unwrap_or(0) as f64 / 60_000.0).to_radians()
            + if rot_with_shape.unwrap_or(true) { turn.rot } else { 0.0 };
        let (sin, cos) = dir.sin_cos();
        let dist = emu_to_px(dist_emu.unwrap_or(0));
        let blur = blur_px(blur_rad_emu.unwrap_or(0));
        let (dx, dy) = (dist * cos, dist * sin);
        (dx != 0.0 || dy != 0.0 || blur > 0.0).then_some(OuterShadow { color, dx, dy, blur })
    }
}

/// How far out of a frame the ink of an object can reach, px, whose lines have a pen of
/// twice `pen` and reach `ink` out of it: at a sharp corner a canvas draws a line up to ten
/// times as far as that is wide (its `miterLimit`).
pub(crate) fn with_corners(ink: f64, pen: f64) -> f64 {
    ink + 9.0 * pen
}

/// Canvas `shadowBlur` for an `a:outerShdw@blurRad` of `blur_rad_emu`
/// (§20.1.8.45): two thirds of the radius, in px.
///
/// §20.1.8.45 says only "specifies the blur radius of the shadow" and gives
/// the blur no rendering model, so this is MEASURED in PowerPoint 16.109:
/// slides with `blurRad` from 1 to 80 pt, exported to PDF and rasterised,
/// blur each shadow edge with a Gaussian whose standard deviation is a third
/// of the radius (0.334 of it on every one of the 21 edges fitted, each fit
/// R² ≥ 0.9996). The radius is three deviations, where the penumbra fades out.
/// Canvas defines `shadowBlur` as twice the deviation, so it is two thirds of
/// the radius.
pub(crate) fn blur_px(blur_rad_emu: i64) -> f64 {
    emu_to_px(blur_rad_emu.max(0)) * 2.0 / 3.0
}

/// Run `draw` with what it draws casting `shadow` behind it, and nothing
/// after it shadowed. Drawing with no shadow draws exactly what `draw` draws.
///
/// Canvas casts the shadow of EACH draw call, where §20.1.8.26 shadows the
/// object composited, so `draw` must be the one call that paints the object's
/// body: a second call inside it would cast a second shadow, and the two
/// would darken each other where they meet. A clip in force cuts a draw's
/// shadow away with the draw, so a clipped object casts its shadow from a
/// pass outside the clip instead.
pub(crate) fn cast<T>(
    p: &dyn Painter,
    shadow: Option<&OuterShadow>,
    draw: impl FnOnce() -> Result<T, JsValue>,
) -> Result<T, JsValue> {
    let Some(s) = shadow else { return draw() };
    p.save();
    p.set_shadow_color(&s.color);
    p.set_shadow_offset_x(s.dx);
    p.set_shadow_offset_y(s.dy);
    p.set_shadow_blur(s.blur);
    let drawn = draw();
    p.restore();
    drawn
}

#[cfg(test)]
mod tests {
    use super::OuterShadow;
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    use crate::engine::paint::Painter;
    use crate::engine::transform::Transform;

    /// 10 pt in px — the distance every shadow below is cast.
    const TEN_PT: f64 = 127_000.0 / 9525.0;

    /// A shadow 10 pt away in `dir` 60000ths of a degree, `rot_with_shape`,
    /// on an object turned by `rot`.
    fn shadow(dir: i64, rot_with_shape: Option<bool>, rot: Option<i64>) -> OuterShadow {
        OuterShadow::of(
            Some("rgba(0, 0, 0, 0.4)".into()),
            Some(50_800),
            Some(127_000),
            Some(dir),
            rot_with_shape,
            Transform::of(rot, false, false),
        )
        .expect("a shadow 10 pt away draws")
    }

    fn assert_offset(got: &OuterShadow, want: (f64, f64), what: &str) {
        let near = (got.dx - want.0).abs() < 1e-9 && (got.dy - want.1).abs() < 1e-9;
        assert!(near, "{what}: got ({:.6}, {:.6}), want {want:?}", got.dx, got.dy);
    }

    /// §20.1.10.3: `@dir` is 60000ths of a degree, positive clockwise, and the
    /// page's y runs down — so 0 casts the shadow right, 90° down, 180° left
    /// and 270° up. 10 pt is 13.333 px.
    #[test]
    fn the_direction_is_clockwise_from_rightwards() {
        for (deg, want) in [(0, (TEN_PT, 0.0)), (90, (0.0, TEN_PT)), (180, (-TEN_PT, 0.0)), (270, (0.0, -TEN_PT))] {
            assert_offset(&shadow(deg * 60_000, Some(false), None), want, &format!("dir {deg}°"));
        }
    }

    /// §A.4.1: `@rotWithShape` defaults to true, so a quarter-turned object's
    /// shadow turns a quarter with it — a shadow cast rightwards falls
    /// downwards. Turned off, it keeps the page direction the markup names.
    #[test]
    fn the_shadow_turns_with_the_object_unless_told_not_to() {
        let quarter = 5_400_000;
        for rot_with_shape in [None, Some(true)] {
            assert_offset(&shadow(0, rot_with_shape, Some(quarter)), (0.0, TEN_PT), &format!("{rot_with_shape:?}"));
        }
        assert_offset(&shadow(0, Some(false), Some(quarter)), (TEN_PT, 0.0), "rotWithShape off");
        // The object's turn adds to the direction, it does not replace it.
        assert_offset(&shadow(quarter, Some(true), Some(quarter)), (-TEN_PT, 0.0), "a quarter turn on a downwards shadow");
    }

    /// A shadow with no colour (the markup's required colour child missing)
    /// and one neither offset nor blurred — which would lie exactly under its
    /// object — both draw nothing.
    #[test]
    fn a_shadow_that_would_draw_nothing_is_none() {
        let turn = Transform::default();
        assert_eq!(OuterShadow::of(None, Some(50_800), Some(127_000), Some(0), None, turn), None, "no colour");
        assert_eq!(OuterShadow::of(Some("#000000".into()), None, None, None, None, turn), None, "no distance, no blur");
        assert_eq!(OuterShadow::of(Some("#000000".into()), Some(0), Some(0), Some(0), None, turn), None, "zero distance, zero blur");
        // Blurred but not offset, and offset but not blurred, both draw.
        assert!(OuterShadow::of(Some("#000000".into()), Some(50_800), None, None, None, turn).is_some(), "blur alone");
        assert!(OuterShadow::of(Some("#000000".into()), None, Some(50_800), None, None, turn).is_some(), "distance alone");
    }

    /// The blur radius is three standard deviations, as PowerPoint draws it:
    /// 4 pt of `blurRad` is 5.333 px, a Gaussian of 1.778 px, which canvas
    /// takes as a `shadowBlur` of 3.556 px (twice the deviation).
    #[test]
    fn the_blur_radius_is_three_deviations() {
        let shadow = OuterShadow::of(Some("#000000".into()), Some(50_800), None, None, None, Transform::default()).expect("a blurred shadow draws");
        let sigma = 50_800.0 / 9525.0 / 3.0;
        assert!((shadow.blur - 2.0 * sigma).abs() < 1e-9, "got {}", shadow.blur);
    }

    /// An effect without a radius or in a colour that is not known draws nothing, and a
    /// shadow alone needs nothing of the page.
    #[test]
    fn effects_that_draw_nothing_leave_the_object_as_it_is() {
        use super::Effects;
        use ooxml_dml::types::EGEffectProperties;
        let of = |inner: &str| -> Effects {
            let list = crate::engine::typed_xml::read_first(format!("<a:effectLst>{inner}</a:effectLst>").as_bytes()).expect("a list");
            Effects::of(&EGEffectProperties::EffectLst(Box::new(list)), &|_| None, Transform::default())
        };
        let red = r#"<a:srgbClr val="FF0000"/>"#;
        for nothing in ["", &format!("<a:glow>{red}</a:glow>"), &format!(r#"<a:glow rad="-9525">{red}</a:glow>"#), r#"<a:glow rad="9525"><a:schemeClr val="accent1"/></a:glow>"#, r#"<a:softEdge rad="0"/>"#] {
            assert_eq!(of(nothing), Effects::default(), "{nothing}");
        }
        let shadow = format!(r#"<a:outerShdw dist="9525">{red}</a:outerShdw>"#);
        assert!(matches!(of(&shadow), Effects { shadow: Some(_), layered: None }));
        let both = of(&format!(r#"{shadow}<a:softEdge rad="9525"/>"#)).layered.expect("both");
        assert_eq!(&*both.text, r##"{"shadow":{"color":"#ff0000","dx":1,"dy":0,"blur":0},"softEdge":1}"##);
    }

    /// Casting scopes the shadow to the one draw: the four shadow values are
    /// set before it and the canvas state stack takes them off after, so the
    /// next draw is unshadowed. Casting no shadow records the draw alone.
    #[test]
    fn casting_scopes_the_shadow_to_the_draw() {
        let shadow = shadow(0, Some(false), None);
        let body = DrawCmd::FillRect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 };
        let drawn = |cast: Option<&OuterShadow>| {
            let rec = RecordingPainter::new();
            super::cast(&rec, cast, || {
                rec.fill_rect(1.0, 2.0, 3.0, 4.0);
                Ok(())
            })
            .unwrap();
            // A draw after the cast, to show the shadow does not reach it.
            rec.fill_rect(1.0, 2.0, 3.0, 4.0);
            rec.take()
        };
        assert_eq!(
            drawn(Some(&shadow)),
            [
                DrawCmd::Save,
                DrawCmd::SetShadowColor("rgba(0, 0, 0, 0.4)".into()),
                DrawCmd::SetShadowOffsetX(shadow.dx),
                DrawCmd::SetShadowOffsetY(shadow.dy),
                DrawCmd::SetShadowBlur(shadow.blur),
                body.clone(),
                DrawCmd::Restore,
                body.clone(),
            ]
        );
        assert_eq!(drawn(None), [body.clone(), body]);
    }
}
