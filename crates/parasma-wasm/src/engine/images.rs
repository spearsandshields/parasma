//! Images, for every format: the media part types, the placeholder drawn for
//! an image not yet decoded, and how a picture draws: its crop, opacity,
//! outline, silhouette, shadow and turn, and the paint that draws them. How
//! the turn moves the picture is `engine::transform`'s, and what its shadow
//! is `engine::effect`'s.

use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::JsValue;

use crate::engine::border::{Edge, LineStyle};
use crate::engine::color::parse_dml_pct;
use crate::engine::displaylist::{DisplayList, RecordingPainter};
use crate::engine::effect::{self, Effects, OuterShadow};
use crate::engine::geom::{trace_filled, trace_stroked, PictureShape};
use crate::engine::paint::Painter;
use crate::engine::transform::{Transform, Xywh};
use crate::engine::units::emu_to_px;

/// Derive an image mime type from a media part's file extension, for every
/// picture the engine reads. Lives in
/// engine/ (always compiled, format-agnostic) so every feature build shares
/// one copy.
fn mime_from_path(path: &str) -> String {
    let ext = path
        .rsplit('.')
        .next()
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "emf" => "image/x-emf",
        "wmf" => "image/x-wmf",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// `path` with its `.`, `..` and empty segments resolved.
pub(crate) fn plain_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            _ => parts.push(seg),
        }
    }
    parts.join("/")
}

/// A picture or chart part of the package, one copy for all that name it.
pub(crate) type PartBytes = Rc<MediaPart>;

pub(crate) struct MediaPart {
    /// The key of the first picture or chart that asked for it.
    pub(crate) first: String,
    bytes: Vec<u8>,
}

impl std::ops::Deref for MediaPart {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

/// Raw image data extracted from the OOXML package.
pub(crate) struct ImageBytes {
    pub(crate) mime: String,
    pub(crate) data: PartBytes,
}

impl ImageBytes {
    /// Whether it is a drawing in one of the two formats that `crate::emf` reads, which no
    /// browser decodes.
    #[cfg(feature = "emf")]
    pub(crate) fn is_metafile(&self) -> bool {
        matches!(self.mime.as_str(), "image/x-emf" | "image/x-wmf")
    }
}

/// The picture and chart parts of a package by their paths, each read once. Any
/// number of relationships can name one: a logo that is on each slide of a
/// presentation has a relationship on each.
#[derive(Default)]
pub(crate) struct MediaParts(HashMap<String, Option<PartBytes>>);

impl MediaParts {
    /// The part at `path`, for `key`, from `read` the first time. None where that
    /// has none. `read` is not generic, so that this is compiled once.
    pub(crate) fn part(&mut self, path: &str, key: &str, read: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<PartBytes> {
        if let Some(part) = self.0.get(path) {
            return part.clone();
        }
        let part = read().map(|bytes| Rc::new(MediaPart { first: key.to_string(), bytes }));
        self.0.insert(path.to_string(), part.clone());
        part
    }

    /// The same for a picture, its type named by its extension.
    pub(crate) fn picture(&mut self, path: &str, key: &str, read: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<ImageBytes> {
        self.part(path, key, read).map(|data| ImageBytes { mime: mime_from_path(path), data })
    }
}

/// Grey rectangle with "[image]" label for images that haven't yet decoded
/// (or decoded to an unsupported format), so a missing image is never blank.
pub(crate) fn draw_image_placeholder(
    p: &dyn Painter,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), JsValue> {
    p.set_fill_style_str("#e6edf3");
    p.fill_rect(x, y, w, h);
    p.set_stroke_style_str("#7d8590");
    p.set_line_width(1.0);
    p.stroke_rect(x, y, w, h);
    p.set_fill_style_str("#7d8590");
    p.set_font("11px -apple-system, sans-serif");
    p.set_text_baseline("alphabetic");
    p.fill_text("[image]", x + 8.0, y + 18.0)?;
    Ok(())
}

/// A rectangle placed by the offset of each edge from the same edge of a
/// reference box (`CT_RelativeRect`): `l` and `r` are fractions of the box's
/// width, `t` and `b` of its height. A positive offset is an inset, a
/// negative one an outset.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RelativeRect {
    pub(crate) l: f64,
    pub(crate) t: f64,
    pub(crate) r: f64,
    pub(crate) b: f64,
}

impl RelativeRect {
    /// The rectangle `attr` reads: its `l`, `t`, `r` and `b` attributes, each
    /// a percentage (`ST_Percentage`, §20.1.10.40), an absent or unreadable
    /// one zero.
    pub(crate) fn from_attrs<'a>(attr: impl Fn(&str) -> Option<&'a str>) -> Self {
        let edge = |name| attr(name).and_then(parse_dml_pct).unwrap_or(0.0);
        RelativeRect { l: edge("l"), t: edge("t"), r: edge("r"), b: edge("b") }
    }
}

/// What part of a picture's bitmap is drawn, and where in the picture's frame
/// (`a:blipFill` with `a:stretch`, §20.1.8.14). All zero is the whole bitmap
/// stretched over the whole frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ImageCrop {
    /// `a:srcRect` (§20.1.8.55): the part of the bitmap drawn, relative to
    /// the bitmap.
    pub(crate) src: RelativeRect,
    /// `a:fillRect` (§20.1.8.30): the rectangle that part is stretched over,
    /// relative to the frame.
    pub(crate) fill: RelativeRect,
}

/// The colours that a document gives a picture in place of its own, by the effects of its
/// `a:blip` (§20.1.8.13): the text that [`Painter::draw_image_recolored`] takes, a JSON
/// object whose members are those of `Recolor` in packages/parasma-core/src/recolor.ts,
/// where they are told and applied to the pixels.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Recolor(pub(crate) Rc<str>);

/// How a picture is drawn other than as its whole bitmap, in its own colours, opaque,
/// upright, rectangular, unshadowed and stretched over its frame: its crop, colours and
/// opacity, read from its fill (`a:blipFill`, §20.1.8.14), its outline, the
/// shape it is cropped to and the shadow it casts, read from its shape
/// properties, and how it turns, read from their transform. One value for
/// every format, carried whole from the markup to the paint by every picture
/// carrier, which holds `None` for a picture that sets none of them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PictureStyle {
    /// The outline (`a:ln`, §20.1.2.2.24), drawn over the picture.
    pub(crate) outline: Option<Edge>,
    /// The crop, `None` when it is all zero.
    pub(crate) crop: Option<ImageCrop>,
    /// Its colours, `None` for those of the bitmap.
    pub(crate) recolor: Option<Recolor>,
    /// The opacity the bitmap draws at, from 0 (invisible) to 1 (opaque).
    /// The outline draws at its own colour's opacity instead.
    pub(crate) alpha: f64,
    /// How the picture, bitmap and outline together, turns on its frame.
    pub(crate) transform: Transform,
    /// The shape the bitmap is cropped to (`a:prstGeom`, §20.1.9.18), `None`
    /// for a picture that fills its whole rectangular frame.
    pub(crate) shape: Option<PictureShape>,
    /// Its effects (`a:effectLst`, §20.1.8.26).
    pub(crate) effects: Effects,
}

impl Transform {
    /// The transform of a picture drawn with `style`.
    pub(crate) fn of_style(style: Option<&PictureStyle>) -> Self {
        style.map_or_else(Self::default, |s| s.transform)
    }
}

impl Default for PictureStyle {
    /// A picture that sets nothing.
    fn default() -> Self {
        PictureStyle { outline: None, crop: None, recolor: None, alpha: 1.0, transform: Transform::default(), shape: None, effects: Effects::default() }
    }
}

impl PictureStyle {
    /// This style as a picture carries it: `None` when it sets nothing, as most do.
    pub(crate) fn kept(self) -> Option<Box<Self>> {
        (self != Self::default()).then(|| Box::new(self))
    }

    /// How far past its `w` by `h` px frame a picture with this style can draw, px, for a
    /// window that culls it by its frame: half of its outline, and its effects.
    pub(crate) fn margin(style: Option<&Self>, (w, h): (f64, f64)) -> f64 {
        style.map_or(0.0, |style| style.ink() + style.effects.reach((w + 2.0 * style.ink(), h + 2.0 * style.ink())))
    }

    /// How far past its frame its outline reaches, px.
    fn ink(&self) -> f64 {
        self.outline.as_ref().map_or(0.0, |line| line.width_px / 2.0)
    }
}

/// The outline of a picture whose line (`a:ln`, §20.1.2.2.24) draws in `color`
/// (`None` for no line, a `noFill` line, or a fill not drawn here) and is
/// `width_emu` (`@w`) wide.
///
/// Deviations, declared: a line without `@w` is drawn 9525 EMU (1px)
/// wide, where the spec reads an absent width as 0; not measured in
/// Office. A line of zero width draws nothing. The dash, compound line,
/// pen alignment, caps and joins are not read: the outline is a solid
/// single stroke.
pub(crate) fn picture_outline(color: Option<String>, width_emu: Option<i64>) -> Option<Edge> {
    let width_px = emu_to_px(width_emu.unwrap_or(9_525));
    color.filter(|_| width_px > 0.0).map(|color| Edge { color, width_px, dash: None, style: LineStyle::Single })
}

impl ImageCrop {
    /// This crop as a style holds it: `None` when it is all zero.
    pub(crate) fn kept(self) -> Option<Self> {
        (self != Self::default()).then_some(self)
    }
}

/// The opacity a bitmap draws at, from 0 (invisible) to 1 (opaque), whose
/// blip (`a:blip`, §20.1.8.13) carries an alpha modulate fixed effect
/// (`a:alphaModFix`, §20.1.8.6) with each `amt` of `alpha_mod_fix`: each
/// multiplies the opacity by its `amt`, 100 % when absent (the schema
/// default) or unreadable, the result kept within 0 to 100 % after each.
///
/// Deviations, declared: the opacity applies to the whole bitmap at once, so
/// an `amt` above 100 % cannot raise a translucent pixel of the bitmap itself
/// and draws it as it is.
pub(crate) fn blip_alpha<'a>(alpha_mod_fix: impl IntoIterator<Item = Option<&'a str>>) -> f64 {
    alpha_mod_fix
        .into_iter()
        .map(|amt| amt.and_then(parse_dml_pct).unwrap_or(1.0))
        .fold(1.0, |alpha, amt| (alpha * amt).clamp(0.0, 1.0))
}

/// Draw picture `key` into `frame`: whole, or the part `crop` keeps where
/// [`crop_draw`] places it, and nothing when it keeps none; in its own colours or those of
/// `recolor`.
///
/// Of a metafile it is the bitmap that the page makes of it (`emf::bitmap_of`), at the size
/// that the whole picture has where only a part of it shows, so that the part is as sharp.
pub(crate) fn draw_cropped(p: &dyn Painter, key: &str, frame: Xywh, crop: Option<&ImageCrop>, recolor: Option<&Recolor>) -> Result<(), JsValue> {
    let part = match crop.map(|crop| crop_draw(frame, crop)) {
        Some(None) => return Ok(()),
        part => part.flatten(),
    };
    #[cfg(feature = "emf")]
    let bitmap = crate::emf::bitmap_of(key, part.map_or((frame.2, frame.3), |((_, _, sw, sh), (_, _, dw, dh))| (dw / sw, dh / sh)));
    #[cfg(feature = "emf")]
    let key = bitmap.as_deref().unwrap_or(key);
    match part {
        part if recolor.is_some() => {
            let (src, dest) = part.unwrap_or(((0.0, 0.0, 1.0, 1.0), frame));
            p.draw_image_recolored(key, recolor.map_or("", |Recolor(text)| text), src, dest)
        }
        None => p.draw_image(key, frame.0, frame.1, frame.2, frame.3),
        Some(((sx, sy, sw, sh), (dx, dy, dw, dh))) => p.draw_image_crop(key, sx, sy, sw, sh, dx, dy, dw, dh),
    }
}

/// Draw the effects of picture `key`, then its bitmap into its frame at its
/// opacity, then its outline over it, all turned with the frame by its
/// transform and the last two following the shape the picture is cropped to.
///
/// A cropped picture draws the part of its bitmap the crop keeps, where
/// [`crop_draw`] places it, and nothing when it keeps none; an uncropped one
/// draws the whole bitmap over the frame. The crop comes first — it is what
/// places the bitmap in the frame — and the shape then clips what that
/// leaves to its silhouette, so a circular headshot is a circle of the
/// cropped bitmap. The clip and the outline both sit inside the turn, so they
/// turn with the picture.
///
/// The bitmap casts its own shadow, so a picture with transparent pixels — a
/// logo — casts the shadow of what you can see of it and not of its box. A
/// picture cropped to a shape cannot: a clip cuts a draw's shadow away with
/// the draw, so the shape casts the shadow instead, from a pass of its
/// silhouette filled under the bitmap, which is right because that shape IS
/// what you can see of the picture.
///
/// Declared, not measured in Office: the outline is a solid line centred on
/// the silhouette (the `ctr` pen of §20.1.10.39; `a:ln@algn` is not read), so
/// half of it lies outside the picture and is NOT clipped away. It takes no
/// space in the layout. Clicking the picture, its selection highlight and
/// Word's text wrapping all keep the whole (turned) frame, as Word's own
/// selection does: a shaped picture is still selected by its box. The outline
/// casts no shadow of its own, where §20.1.8.26 shadows the picture and its
/// outline composited, so a thickly outlined picture's shadow is the outline's
/// outer half too narrow. A shaped picture's shadow pass is opaque black under
/// the bitmap, so a transparent or translucent pixel INSIDE the shape shows
/// black rather than the page.
pub(crate) fn draw_picture(p: &dyn Painter, key: &str, frame: Xywh, style: Option<&PictureStyle>) -> Result<(), JsValue> {
    let Some(style) = style else { return draw_cropped(p, key, frame, None, None) };
    style.transform.paint(p, frame, || {
        if style.effects.draw(p, frame, style.ink(), || effect::with_corners(style.ink(), style.ink()), |p, frame| draw_upright(p, key, frame, style, None))? {
            return Ok(());
        }
        draw_upright(p, key, frame, style, style.effects.shadow.as_ref())
    })
}

/// How picture `key`, set in `frame` with `style` and turned by `turn`, looks there, for a copy
/// of it: its commands, counted from the corner of the box that all of it covers, and the size
/// of that box, px. `None` for a picture that its own bytes show, which are better to copy:
/// neither a metafile, which few programs take, nor one that the document recolours.
///
/// Declared: one that the document only cuts, turns, fades or outlines is of the latter.
pub(crate) fn as_shown(key: &str, frame: Xywh, turn: Transform, style: Option<&PictureStyle>) -> Option<(DisplayList, (f64, f64))> {
    #[cfg(feature = "emf")]
    let is_metafile = crate::emf::active_rel(key).is_some();
    #[cfg(not(feature = "emf"))]
    let is_metafile = false;
    if !is_metafile && style.is_none_or(|style| style.recolor.is_none()) {
        return None;
    }
    let style = PictureStyle { transform: turn, ..style.cloned().unwrap_or_default() };
    let (_, _, w, h) = frame;
    let margin = PictureStyle::margin(Some(&style), (w, h));
    let (x, y, across, down) = turn.bounds((0.0, 0.0, w, h));
    let recording = RecordingPainter::new();
    draw_picture(&recording, key, (margin - x, margin - y, w, h), Some(&style)).ok()?;
    Some((recording.take(), (across + 2.0 * margin, down + 2.0 * margin)))
}

/// [`draw_picture`] in a frame that is turned already, casting `shadow`.
fn draw_upright(p: &dyn Painter, key: &str, frame: Xywh, style: &PictureStyle, shadow: Option<&OuterShadow>) -> Result<(), JsValue> {
    let (x, y, w, h) = frame;
    let silhouette = style.shape.as_ref().and_then(|s| s.paths(w, h));
    if let (Some(shadow), Some(paths)) = (shadow, &silhouette) {
        effect::cast(p, Some(shadow), || {
            p.set_fill_style_str("#000000");
            p.begin_path();
            trace_filled(p, paths, (x, y));
            p.fill();
            Ok(())
        })?;
    }
    if let Some(paths) = &silhouette {
        p.save();
        p.begin_path();
        trace_filled(p, paths, (x, y));
        p.clip();
    }
    if style.alpha < 1.0 {
        p.save();
        p.set_global_alpha(style.alpha);
    }
    // The bitmap casts the shadow when nothing clips it away.
    let drawn = effect::cast(p, shadow.filter(|_| silhouette.is_none()), || {
        draw_cropped(p, key, frame, style.crop.as_ref(), style.recolor.as_ref())
    });
    if style.alpha < 1.0 {
        p.restore();
    }
    if silhouette.is_some() {
        p.restore();
    }
    drawn?;
    if let Some(line) = &style.outline {
        p.set_stroke_style_str(&line.color);
        p.set_line_width(line.width_px);
        match &silhouette {
            Some(paths) => {
                p.begin_path();
                trace_stroked(p, paths, (x, y));
                p.stroke();
            }
            None => p.stroke_rect(x, y, w, h),
        }
    }
    Ok(())
}

/// Where a cropped picture in `frame` draws: the part of the bitmap as
/// fractions of its width and height `(sx, sy, sw, sh)`, each within 0 to 1,
/// and the page rectangle it fills `(dx, dy, dw, dh)`. `None` when none of the
/// bitmap shows.
///
/// The fill rectangle is the frame inset by `crop.fill` (§20.1.8.30), and the
/// source rectangle `crop.src` (§20.1.8.55) is stretched over it. Where the
/// source reaches past the bitmap's edge, nothing is drawn there: the source
/// is clamped to the bitmap and the destination shrinks by the same
/// proportion, so the frame shows empty where the outset is. Where the fill
/// rectangle reaches past the frame, the part outside is cut off the same
/// way, as the picture is the frame's fill.
pub(crate) fn crop_draw(frame: Xywh, crop: &ImageCrop) -> Option<(Xywh, Xywh)> {
    let (x, y, w, h) = frame;
    let (sx, sw, dx, dw) = crop_span(x, w, (crop.fill.l, crop.fill.r), (crop.src.l, crop.src.r))?;
    let (sy, sh, dy, dh) = crop_span(y, h, (crop.fill.t, crop.fill.b), (crop.src.t, crop.src.b))?;
    Some(((sx, sy, sw, sh), (dx, dy, dw, dh)))
}

/// One axis of [`crop_draw`]: the frame span `at..at + len`, the fill
/// rectangle's two edge offsets (fractions of `len`) and the source's (of the
/// bitmap), to the drawn source span `(start, len)` in bitmap fractions and
/// destination span `(start, len)`.
fn crop_span(
    at: f64,
    len: f64,
    (fill0, fill1): (f64, f64),
    (src0, src1): (f64, f64),
) -> Option<(f64, f64, f64, f64)> {
    let fill_at = at + fill0 * len;
    let fill_len = len * (1.0 - fill0 - fill1);
    let src_len = 1.0 - src0 - src1;
    // Written so a NaN fails it too.
    if !(fill_len > 0.0 && src_len > 0.0) {
        return None;
    }
    let scale = fill_len / src_len;
    // The source that lies on the bitmap (0 to 1) and, once placed, in the frame.
    let start = src0.max(0.0).max(src0 - fill0 * len / scale);
    let end = (src0 + src_len)
        .min(1.0)
        .min(src0 + (1.0 - fill0) * len / scale);
    (end > start).then_some((
        start,
        end - start,
        fill_at + (start - src0) * scale,
        (end - start) * scale,
    ))
}

#[cfg(test)]
mod tests {
    use super::{blip_alpha, crop_draw, picture_outline, Edge, Effects, ImageCrop, OuterShadow, PictureShape, PictureStyle, RelativeRect, Transform, Xywh};
    use crate::engine::displaylist::{DrawCmd, RecordingPainter};
    use crate::engine::transform::tests::{assert_points, quarter_turned};

    const FRAME: Xywh = (10.0, 20.0, 200.0, 100.0);

    /// The opacity of an otherwise plain picture whose blip carries an
    /// `a:alphaModFix` with each of `amts`, 1 for one with no style.
    fn opacity(amts: &[Option<&str>]) -> f64 {
        faded(amts).map_or(1.0, |s| s.alpha)
    }

    fn faded(amts: &[Option<&str>]) -> Option<Box<PictureStyle>> {
        PictureStyle { alpha: blip_alpha(amts.iter().copied()), ..Default::default() }.kept()
    }

    /// The outline of a red line without a width of its own.
    fn red() -> Option<Edge> {
        picture_outline(Some("#ff0000".into()), None)
    }

    /// §20.1.8.6: each effect multiplies the opacity by its `amt`, 100 % when
    /// absent or unreadable, kept within 0 to 100 % after each step.
    #[test]
    fn alpha_mod_fix_multiplies_the_opacity() {
        assert_eq!(opacity(&[Some("40000")]), 0.4);
        assert_eq!(opacity(&[Some("40%")]), 0.4);
        assert_eq!(opacity(&[Some("50000"), Some("50000")]), 0.25);
        assert_eq!(opacity(&[Some("-10000")]), 0.0);
        // Above 100 % the opaque bitmap stays opaque, so a later 50 % halves it.
        assert_eq!(opacity(&[Some("200000"), Some("50000")]), 0.5);
        let opaque: [&[Option<&str>]; 5] = [&[], &[None], &[Some("100000")], &[Some("200000")], &[Some("x")]];
        for opaque in opaque {
            assert!(faded(opaque).is_none(), "{opaque:?} is no style");
        }
    }

    // ── Turned pictures (`a:xfrm`, §20.1.7.6) ───────────────────────────────

    /// The corners of each rect `draw_picture` records for a 1px-outlined
    /// picture turned by `turn`, on the page and in a window whose origin is
    /// at `(30, 40)`, put back on the page.
    fn drawn_corners(frame: Xywh, turn: Transform) -> [Vec<[(f64, f64); 4]>; 2] {
        use crate::engine::displaylist::corners_of_each_rect;
        let style = PictureStyle { outline: red(), transform: turn, ..Default::default() }.kept();
        let page = RecordingPainter::new();
        super::draw_picture(&page, "pic", frame, style.as_deref()).unwrap();
        let window = RecordingPainter::new();
        super::draw_picture(&crate::engine::paint::OffsetPainter::new(&window, 30.0, 40.0), "pic", frame, style.as_deref()).unwrap();
        let page = corners_of_each_rect(&page.take()).into_iter().map(|(_, c)| c).collect();
        let window = corners_of_each_rect(&window.take()).into_iter().map(|(_, c)| c.map(|(x, y)| (x + 30.0, y + 40.0))).collect();
        [page, window]
    }

    /// The bitmap and its outline turn together about the frame's centre, on
    /// the page and in a window: a quarter turn stands them on end, `flipH`
    /// puts the bitmap's left edge on the frame's right, and the flip comes
    /// before the turn.
    #[test]
    fn a_turned_picture_draws_its_bitmap_and_outline_turned() {
        let frame = (10.0, 20.0, 200.0, 50.0);
        let (x, y, w, h) = frame;
        let q = quarter_turned(frame);
        for (what, turn, want) in [
            ("a quarter turn", Transform::of(Some(5_400_000), false, false), q),
            ("flipH", Transform::of(None, true, false), [(x + w, y), (x, y), (x, y + h), (x + w, y + h)]),
            ("flipV", Transform::of(None, false, true), [(x, y + h), (x + w, y + h), (x + w, y), (x, y)]),
            ("flipH, then a quarter turn", Transform::of(Some(5_400_000), true, false), [q[1], q[0], q[3], q[2]]),
        ] {
            for drawn in drawn_corners(frame, turn) {
                assert_eq!(drawn.len(), 2, "{what}: the bitmap and its outline");
                for rect in drawn {
                    assert_points(&rect, &want, what);
                }
            }
        }
    }

    /// A picture that does not turn records exactly what it did before
    /// pictures could turn: no save, no transform.
    #[test]
    fn an_unturned_picture_records_no_transform() {
        let rec = RecordingPainter::new();
        let style = PictureStyle { outline: red(), ..Default::default() }.kept();
        super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
        let (x, y, w, h) = FRAME;
        assert_eq!(
            rec.take(),
            [
                DrawCmd::DrawImage { key: "pic".into(), dx: x, dy: y, dw: w, dh: h },
                DrawCmd::SetStrokeStyle("#ff0000".into()),
                DrawCmd::SetLineWidth(1.0),
                DrawCmd::StrokeRect { x, y, w, h },
            ]
        );
    }

    // ── Pictures cropped to a shape (`a:prstGeom`, §20.1.9.18) ──────────────

    /// The style of a red-outlined picture cropped to `preset`, adjusted by
    /// each `(a:gd@name, a:gd@fmla)` of `guides`, turned by `turn`.
    fn shaped(preset: &str, guides: &[(&str, &str)], turn: Transform) -> Option<Box<PictureStyle>> {
        let shape = PictureShape::of(Some(preset), guides.iter().copied());
        assert!(shape.is_some(), "{preset} is a shape to crop to");
        PictureStyle { outline: red(), transform: turn, shape, ..Default::default() }.kept()
    }

    /// The whole ellipse inscribed in `frame`, as the path commands a painter
    /// records for it: §20.1.9.18's `ellipse` preset, in page coordinates.
    fn ellipse_cmds(frame: Xywh) -> [DrawCmd; 3] {
        let (x, y, w, h) = frame;
        [
            DrawCmd::MoveTo { x, y: y + h / 2.0 },
            DrawCmd::Ellipse {
                x: x + w / 2.0,
                y: y + h / 2.0,
                rx: w / 2.0,
                ry: h / 2.0,
                rotation: 0.0,
                start: 180f64.to_radians(),
                end: 540f64.to_radians(),
                anticlockwise: false,
            },
            DrawCmd::ClosePath,
        ]
    }

    /// A picture cropped to an ellipse (Word's Crop to Shape) clips to that
    /// ellipse before its bitmap draws, pops the clip after, and strokes its
    /// outline along the same ellipse instead of around its frame — so a
    /// circular headshot is a circle, bitmap and border both.
    #[test]
    fn a_shaped_picture_clips_its_bitmap_and_outline_to_the_shape() {
        let rec = RecordingPainter::new();
        let style = shaped("ellipse", &[], Transform::default());
        super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
        let (x, y, w, h) = FRAME;
        let ellipse = ellipse_cmds(FRAME);
        let want: Vec<DrawCmd> = [DrawCmd::Save, DrawCmd::BeginPath]
            .into_iter()
            .chain(ellipse.clone())
            .chain([
                DrawCmd::Clip,
                DrawCmd::DrawImage { key: "pic".into(), dx: x, dy: y, dw: w, dh: h },
                DrawCmd::Restore,
                DrawCmd::SetStrokeStyle("#ff0000".into()),
                DrawCmd::SetLineWidth(1.0),
                DrawCmd::BeginPath,
            ])
            .chain(ellipse)
            .chain([DrawCmd::Stroke])
            .collect();
        assert_eq!(rec.take(), want);
    }

    /// A picture set to the plain rectangle — what Word, PowerPoint and Excel
    /// write on an ordinary picture — has no shape to crop to, because that
    /// rectangle IS its frame. It takes no style for its geometry alone, and
    /// with an outline it records exactly what it recorded before a picture
    /// could be cropped to a shape: no clip, and a stroked rectangle.
    #[test]
    fn a_rectangular_picture_is_not_clipped() {
        for preset in ["rect", "flowChartProcess", "actionButtonBlank", " rect "] {
            assert_eq!(PictureShape::of(Some(preset), [("adj", "val 50000")]), None, "{preset:?}");
        }
        assert_eq!(PictureShape::of(None, []), None, "no prstGeom at all");
        let plain = PictureStyle { shape: PictureShape::of(Some("rect"), []), ..Default::default() }.kept();
        assert!(plain.is_none(), "a rect picture that sets nothing else is no style");
        let rec = RecordingPainter::new();
        let style = PictureStyle { outline: red(), shape: PictureShape::of(Some("rect"), []), ..Default::default() }.kept();
        super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
        let (x, y, w, h) = FRAME;
        assert_eq!(
            rec.take(),
            [
                DrawCmd::DrawImage { key: "pic".into(), dx: x, dy: y, dw: w, dh: h },
                DrawCmd::SetStrokeStyle("#ff0000".into()),
                DrawCmd::SetLineWidth(1.0),
                DrawCmd::StrokeRect { x, y, w, h },
            ]
        );
    }

    /// A line has no inside to crop a picture to, so the picture draws as its
    /// whole frame: no clip, and the outline stroked as a rectangle.
    #[test]
    fn a_picture_cropped_to_a_line_draws_as_its_frame() {
        let rec = RecordingPainter::new();
        let style = shaped("line", &[], Transform::default());
        super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
        let (x, y, w, h) = FRAME;
        let drawn = rec.take();
        assert!(!drawn.contains(&DrawCmd::Clip), "nothing is clipped: {drawn:?}");
        assert_eq!(drawn.last(), Some(&DrawCmd::StrokeRect { x, y, w, h }));
    }

    /// The shape's adjust guides reach its path: `roundRect` with
    /// `a:gd name="adj" fmla="val 50000"` rounds its corners by half the
    /// shortest side instead of the preset's default sixth, so the clip path
    /// starts further down the left edge. A guide the engine cannot read (a
    /// formula, not `val N`) leaves the default standing.
    #[test]
    fn an_adjust_guide_reaches_the_clip_path() {
        let (x, y, _, h) = FRAME;
        let corner_start = |guides: &[(&str, &str)]| {
            let rec = RecordingPainter::new();
            let style = shaped("roundRect", guides, Transform::default());
            super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
            match rec.take().into_iter().find(|c| matches!(c, DrawCmd::MoveTo { .. })) {
                Some(DrawCmd::MoveTo { x, y }) => (x, y),
                other => panic!("the clip path opens with a move: {other:?}"),
            }
        };
        // The shortest side is 100 px, so the radius is clamped to 50 px.
        assert_eq!(corner_start(&[("adj", "val 50000")]), (x, y + h / 2.0));
        let default = corner_start(&[]);
        assert!((default.1 - (y + 16.667)).abs() < 1e-3, "the preset default: got {default:?}");
        assert_eq!(corner_start(&[("adj", "*/ 2 1 3")]), default, "a formula guide falls back to the default");
    }

    /// A turned picture's clip turns with it: the ellipse a quarter-turned
    /// picture clips to still sits on the frame's centre, with the long axis
    /// of the ellipse standing on end — the clip, like the outline, is traced
    /// inside the turn.
    #[test]
    fn a_turned_shaped_picture_turns_its_clip() {
        use crate::engine::displaylist::{landed, transform_at_each_cmd};
        let frame = (10.0, 20.0, 200.0, 50.0);
        let rec = RecordingPainter::new();
        let style = shaped("ellipse", &[], Transform::of(Some(5_400_000), false, false));
        super::draw_picture(&rec, "pic", frame, style.as_deref()).unwrap();
        let drawn = rec.take();
        // The ellipse's centre, the right end of its long axis and the bottom
        // of its short one, each through the transform in force.
        let axes: Vec<[(f64, f64); 3]> = transform_at_each_cmd(&drawn)
            .into_iter()
            .filter_map(|(c, m)| match *c {
                DrawCmd::Ellipse { x, y, rx, ry, .. } => {
                    Some([(x, y), (x + rx, y), (x, y + ry)].map(|pt| landed(&m, pt)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(axes.len(), 2, "the clip's ellipse and the outline's");
        // The long axis now runs down the box the frame turned into, the
        // short one across it: its centre, its bottom-middle and its
        // left-middle.
        let q = quarter_turned(frame);
        let mid = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let want = [mid(q[0], q[2]), mid(q[1], q[2]), mid(q[2], q[3])];
        for got in axes {
            assert_points(&got, &want, "the quarter-turned ellipse");
        }
    }

    // ── Pictures that cast a shadow (`a:outerShdw`, §20.1.8.45) ─────────────

    /// A black shadow 10 pt down-right of the picture, blurred by 4 pt.
    fn a_shadow() -> Effects {
        let shadow = OuterShadow::of(Some("rgba(0, 0, 0, 0.4)".into()), Some(50_800), Some(127_000), Some(2_700_000), Some(false), Transform::default());
        assert!(shadow.is_some(), "a shadow 10 pt away draws");
        Effects { shadow, layered: None }
    }

    /// The style of an unoutlined picture cropped to `preset` (`None` for its
    /// whole frame) that casts [`a_shadow`].
    fn shadowed(preset: Option<&str>) -> Option<Box<PictureStyle>> {
        let shape = preset.and_then(|p| PictureShape::of(Some(p), []));
        PictureStyle { shape, effects: a_shadow(), ..Default::default() }.kept()
    }

    /// The shadow [`a_shadow`] casts, as [`shadowed_draws`] reports it.
    fn cast_shadow() -> crate::engine::displaylist::Shadow {
        let s = a_shadow().shadow.expect("a shadow");
        (s.color, s.dx, s.dy, s.blur)
    }

    /// A picture that casts a shadow casts it from the bitmap's own draw and
    /// from nothing else: so a logo with transparent pixels casts the shadow
    /// of what you can see of it, and the picture's outline casts none.
    #[test]
    fn a_shadowed_picture_casts_it_from_its_bitmap() {
        use crate::engine::displaylist::shadowed_draws;
        let rec = RecordingPainter::new();
        let style = PictureStyle { outline: red(), effects: a_shadow(), ..Default::default() }.kept();
        super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
        let (x, y, w, h) = FRAME;
        let cmds = rec.take();
        assert_eq!(
            shadowed_draws(&cmds),
            [(cast_shadow(), &DrawCmd::DrawImage { key: "pic".into(), dx: x, dy: y, dw: w, dh: h })],
            "the bitmap alone casts it: {cmds:?}"
        );
    }

    /// A picture cropped to a shape casts the shadow of that shape instead,
    /// from a pass of the silhouette BEFORE the clip: a clip would cut the
    /// bitmap's own shadow away with it. The pass is filled opaque and the
    /// clipped bitmap then covers it.
    #[test]
    fn a_shaped_shadowed_picture_casts_it_from_the_silhouette_before_the_clip() {
        use crate::engine::displaylist::shadowed_draws;
        let rec = RecordingPainter::new();
        let style = shadowed(Some("ellipse"));
        super::draw_picture(&rec, "pic", FRAME, style.as_deref()).unwrap();
        let cmds = rec.take();
        assert_eq!(shadowed_draws(&cmds), [(cast_shadow(), &DrawCmd::Fill)], "the silhouette, filled, casts it: {cmds:?}");
        let fill_at = cmds.iter().position(|c| *c == DrawCmd::Fill).expect("the pass fills");
        let clip_at = cmds.iter().position(|c| *c == DrawCmd::Clip).expect("the bitmap is clipped");
        assert!(fill_at < clip_at, "the pass comes before the clip: {cmds:?}");
        assert!(cmds[..fill_at].contains(&DrawCmd::SetFillStyle("#000000".into())), "the pass is opaque: {cmds:?}");
        // It is the silhouette that is filled, not the frame.
        let path: Vec<DrawCmd> = cmds[..fill_at].iter().skip_while(|c| **c != DrawCmd::BeginPath).skip(1).cloned().collect();
        assert_eq!(path, ellipse_cmds(FRAME), "the pass traces the silhouette");
    }

    /// A crop from its source and fill edges, each `(l, t, r, b)`.
    fn crop(src: (f64, f64, f64, f64), fill: (f64, f64, f64, f64)) -> ImageCrop {
        let rect = |(l, t, r, b)| RelativeRect { l, t, r, b };
        ImageCrop {
            src: rect(src),
            fill: rect(fill),
        }
    }

    fn assert_draw(got: Option<(Xywh, Xywh)>, src: [f64; 4], dst: [f64; 4]) {
        let ((sx, sy, sw, sh), (dx, dy, dw, dh)) = got.expect("part of the bitmap shows");
        for (what, got, want) in [
            ("source", [sx, sy, sw, sh], src),
            ("destination", [dx, dy, dw, dh], dst),
        ] {
            for (g, w) in got.iter().zip(want) {
                assert!((g - w).abs() < 1e-9, "{what}: got {got:?}, want {want:?}");
            }
        }
    }

    /// A 25% left crop draws the right three quarters of the bitmap over the
    /// whole frame.
    #[test]
    fn a_left_crop_draws_the_rest_of_the_bitmap_over_the_frame() {
        let got = crop_draw(FRAME, &crop((0.25, 0.0, 0.0, 0.0), (0.0, 0.0, 0.0, 0.0)));
        assert_draw(got, [0.25, 0.0, 0.75, 1.0], [10.0, 20.0, 200.0, 100.0]);
    }

    #[test]
    fn a_crop_on_all_four_sides_draws_the_middle() {
        let got = crop_draw(FRAME, &crop((0.1, 0.2, 0.3, 0.4), (0.0, 0.0, 0.0, 0.0)));
        assert_draw(got, [0.1, 0.2, 0.6, 0.4], [10.0, 20.0, 200.0, 100.0]);
    }

    /// A negative left offset (Word's "Fit" leaves one) puts empty space
    /// before the bitmap: the source is a quarter wider than the bitmap, so
    /// the bitmap fills the frame's right four fifths.
    #[test]
    fn a_source_outset_leaves_the_frame_empty_there() {
        let got = crop_draw(FRAME, &crop((-0.25, 0.0, 0.0, -0.25), (0.0, 0.0, 0.0, 0.0)));
        assert_draw(got, [0.0, 0.0, 1.0, 1.0], [50.0, 20.0, 160.0, 80.0]);
    }

    /// `fillRect b="10000" r="25000"`, the spec's example: the whole bitmap
    /// fills all but the frame's bottom 10% and right 25%.
    #[test]
    fn a_fill_inset_shrinks_where_the_bitmap_draws() {
        let got = crop_draw(FRAME, &crop((0.0, 0.0, 0.0, 0.0), (0.0, 0.0, 0.25, 0.1)));
        assert_draw(got, [0.0, 0.0, 1.0, 1.0], [10.0, 20.0, 150.0, 90.0]);
    }

    /// The source half of the bitmap is stretched over the fill rectangle,
    /// the frame's middle half.
    #[test]
    fn a_crop_and_a_fill_inset_together() {
        let got = crop_draw(FRAME, &crop((0.5, 0.0, 0.0, 0.5), (0.25, 0.25, 0.25, 0.25)));
        assert_draw(got, [0.5, 0.0, 0.5, 0.5], [60.0, 45.0, 100.0, 50.0]);
    }

    /// A fill rectangle wider than the frame is cut at the frame: half of it
    /// lies left of the frame, so the left third of the bitmap is not drawn.
    #[test]
    fn a_fill_outset_is_cut_at_the_frame() {
        let got = crop_draw(FRAME, &crop((0.0, 0.0, 0.0, 0.0), (-0.5, 0.0, 0.0, 0.0)));
        assert_draw(
            got,
            [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0],
            [10.0, 20.0, 200.0, 100.0],
        );
    }

    /// A source or fill rectangle with no width or height, or turned inside
    /// out, draws nothing (and divides by nothing).
    #[test]
    fn an_empty_rectangle_draws_nothing() {
        let none = (0.0, 0.0, 0.0, 0.0);
        for (src, fill) in [
            ((0.5, 0.0, 0.5, 0.0), none),
            ((0.6, 0.0, 0.6, 0.0), none),
            ((0.0, 0.7, 0.0, 0.3), none),
            (none, (0.5, 0.0, 0.5, 0.0)),
            (none, (0.0, 0.0, 0.0, 1.5)),
            // The bitmap lies wholly outside the source: nothing of it shows.
            ((1.0, 0.0, -2.0, 0.0), none),
        ] {
            assert_eq!(
                crop_draw(FRAME, &crop(src, fill)),
                None,
                "src {src:?}, fill {fill:?}"
            );
        }
        assert_eq!(
            crop_draw((0.0, 0.0, 0.0, 50.0), &crop((0.25, 0.0, 0.0, 0.0), none)),
            None,
            "a frame with no width"
        );
    }
}
