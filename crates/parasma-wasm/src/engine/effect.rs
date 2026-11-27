//! DrawingML effects (`a:effectLst`, §20.1.8.26), for every format: what an
//! object's effect list draws, and the paint that draws it.
//!
//! One effect of the list is read, the outer shadow. §20.1.8.26 applies the
//! effects of a list in a fixed order and feeds the outer shadow the shape
//! composited with the effects before it, so reading one effect and casting it
//! from the shape alone is right only while that one is the only effect drawn.
//! The list's other effects (blur, glow, inner shadow, soft edge, reflection,
//! the preset shadow and `a:effectDag`) are not drawn at all, and neither is a
//! theme effect reference (`a:effectRef`, §20.1.4.2.8).

use wasm_bindgen::JsValue;

use crate::engine::paint::Painter;
use crate::engine::transform::Transform;
use crate::engine::units::emu_to_px;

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
    /// A flipped object's shadow is not flipped with it. A group's turn does
    /// not turn the shadow of a shape inside it; only the shape's own `a:xfrm`
    /// does.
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

/// Canvas `shadowBlur` for an `a:outerShdw@blurRad` of `blur_rad_emu`
/// (§20.1.8.45): the radius itself, in px.
///
/// INFERRED, not measured, and the only number in this module that the spec
/// does not settle. §20.1.8.45 says just "specifies the blur radius of the
/// shadow" and gives the blur no rendering model, so the reading taken is the
/// one every other blur radius on the web takes: the radius is how far the
/// penumbra reaches from the edge, which is twice the Gaussian's standard
/// deviation — exactly what canvas defines `shadowBlur` to be, so the radius
/// passes through unchanged. A measurement of PowerPoint's own rendering
/// would settle it; none has been taken.
///
/// How wrong it can be is bounded by what files write. A 2258-file corpus
/// holds five distinct `blurRad` values across 1925 shadows, nearly all in
/// themes' effect styles, every one between 3.0 and 4.5 pt (4 to 6 px), so
/// reading the radius as 2σ instead of 3σ moves such a shadow's edge by about
/// one pixel.
fn blur_px(blur_rad_emu: i64) -> f64 {
    emu_to_px(blur_rad_emu.max(0))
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

    /// The blur radius is the canvas blur: 4 pt of `blurRad` is 5.333 px of
    /// `shadowBlur`, a Gaussian of 2.667 px.
    #[test]
    fn the_blur_radius_is_the_canvas_blur() {
        let shadow = OuterShadow::of(Some("#000000".into()), Some(50_800), None, None, None, Transform::default()).expect("a blurred shadow draws");
        assert!((shadow.blur - 50_800.0 / 9525.0).abs() < 1e-9, "got {}", shadow.blur);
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
