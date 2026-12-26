//! Metafile vector renderer, for the enhanced format (MS-EMF) and the older one (MS-WMF, which
//! [`wmf`] reads into the same records) — OFF by default behind the `emf` Cargo feature. Parses
//! the part of a picture into a cached drawing program ([`Metafile`]) once, then replays it onto
//! the engine `Painter` (all geometry pre-transformed in Rust). DIB blits are decoded to RGBA
//! and handed to the existing `createImageBitmap` pipeline via a synthetic key. Unsupported
//! records / DIB formats degrade gracefully (grey nothing, the vector layer still shows); a
//! malformed EMF stream aborts to `None` and the caller falls back to the grey placeholder.
//!
//! Spec grounding: [MS-EMF] (the Enhanced Metafile Format), record framing
//! §2.1.1 + §2.3, DIB §2.2.2.

pub(crate) mod dc;
pub(crate) mod dib;
pub(crate) mod reader;
pub(crate) mod records;
pub(crate) mod render;
pub(crate) mod text;
pub(crate) mod transform;
mod wmf;

#[cfg(test)]
pub(crate) mod tests;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use wasm_bindgen::JsValue;

use crate::engine::images::{crop_draw, draw_picture, PictureStyle};
use crate::engine::paint::Painter;
use crate::engine::transform::Xywh;

use reader::Cursor;
use dc::DcStack;
use records::{BlitHeader, EmrRecord, LogFont, RectL, ROP_AND, ROP_OR, ROP_XOR};
use transform::MapState;

/// `dSignature` in EMR_HEADER — the ASCII " EMF" (little-endian u32).
const ENHMETA_SIGNATURE: u32 = 0x464D_4520;

/// A decoded DIB awaiting a JS `ImageBitmap` upload. Referenced by its index in
/// [`Metafile::blits`]; the full synthetic cache key is `emf:{rel}:{index}`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EmfBlit {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// A parsed metafile, the drawing program that the renderer replays, cached once per picture part.
#[derive(Clone, Debug)]
pub(crate) struct Metafile {
    /// The part of the plane that fills the picture's place, in device units: what is drawn can
    /// be smaller, as an icon with room around it is, or larger.
    pub frame: Xywh,
    /// The map mode that a replay begins with.
    pub map: MapState,
    pub records: Vec<EmrRecord>,
    pub blits: Vec<EmfBlit>,
    /// The parent image rel-id, the first of those that name the part — the
    /// synthetic-key prefix, set by the Viewer at cache time (empty until then).
    pub rel: String,
}

impl Metafile {
    /// The fonts that it sets text in. It can make others, which programs do to select one back.
    /// For characters of a symbol font it is those that draw them instead.
    pub(crate) fn text_fonts(&self) -> HashSet<LogFont> {
        let (mut dcs, mut fonts) = (DcStack::new(self.map), HashSet::new());
        for record in &self.records {
            dcs.follow(record);
            let EmrRecord::ExtTextOut(text) = record else { continue };
            let font = &dcs.dc.font;
            let mut faces = Vec::new();
            for sign in text::signs(font, &text.text) {
                if !faces.contains(&sign.face) {
                    faces.push(sign.face);
                }
            }
            for face in faces {
                match face {
                    Some(face) => fonts.insert(LogFont { face: face.to_owned(), ..font.clone() }),
                    None => !fonts.contains(font) && fonts.insert(font.clone()),
                };
            }
        }
        fonts
    }

    /// Number of PAINTABLE ops — used to detect a near-empty downlevel stream in
    /// an EMF+-primary file (degrade to the grey placeholder when ~0).
    pub(crate) fn paintable_op_count(&self) -> usize {
        self.records
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    EmrRecord::LineTo(_)
                        | EmrRecord::Poly { .. }
                        | EmrRecord::PolyPoly { .. }
                        | EmrRecord::Bezier { .. }
                        | EmrRecord::Rectangle(_)
                        | EmrRecord::Ellipse(_)
                        | EmrRecord::RoundRect(..)
                        | EmrRecord::Arc { .. }
                        | EmrRecord::Pixel(..)
                        | EmrRecord::ExtTextOut(_)
                        | EmrRecord::Blit(_)
                )
            })
            .count()
    }
}

/// The most bytes that the metafiles of a document take: their records and decoded bitmaps.
/// Declared: those after them are left out of their pictures.
pub(crate) const MAX_BYTES: usize = 256 * 1024 * 1024;

/// What a picture is read into, record by record.
struct Reading<'a> {
    records: Vec<EmrRecord>,
    blits: Vec<EmfBlit>,
    /// The bytes that there is room for.
    left: &'a mut usize,
}

impl<'a> Reading<'a> {
    fn new(left: &'a mut usize) -> Self {
        Reading { records: Vec::new(), blits: Vec::new(), left }
    }

    /// Keeps `record`, whose bytes in the file are `bytes`, with its bitmap. None if there is no
    /// room for it, which ends the picture: a record of six bytes is over a hundred here.
    fn push(&mut self, mut record: EmrRecord, bytes: &[u8]) -> Option<()> {
        *self.left = self.left.checked_sub(size_of::<EmrRecord>() + record.heap_bytes())?;
        if let EmrRecord::Blit(hdr) = &mut record {
            decode_blit(bytes, hdr, &mut self.blits, self.left);
            join(&mut self.records, hdr, &mut self.blits);
        }
        self.records.push(record);
        Some(())
    }

    fn picture(self, frame: Xywh, map: MapState) -> Metafile {
        Metafile { frame, map, records: self.records, blits: self.blits, rel: String::new() }
    }
}

/// Parse a metafile, of whichever of the two formats, into a cached drawing program that takes at
/// most `left` bytes, which become fewer by them. Returns `None` if it is none of the two, or if
/// an EMF stream has a framing error (bad `nSize`, misalignment, overflow) or nothing paintable.
pub(crate) fn parse(bytes: &[u8], left: &mut usize) -> Option<Metafile> {
    parse_emf(bytes, left).or_else(|| wmf::parse(bytes, left))
}

fn parse_emf(bytes: &[u8], left: &mut usize) -> Option<Metafile> {
    let mut cur = Cursor::new(bytes);

    // ── EMR_HEADER (iType 1) ────────────────────────────────────────────────
    let itype = cur.u32()?;
    let n_size = cur.u32()? as usize;
    if itype != records::EMR_HEADER || n_size < 8 || !n_size.is_multiple_of(4) || n_size > bytes.len()
    {
        return None;
    }
    let hdr = reader::Body::new(bytes.get(8..n_size)?);
    let bounds = RectL {
        left: hdr.i32(0)?,
        top: hdr.i32(4)?,
        right: hdr.i32(8)?,
        bottom: hdr.i32(12)?,
    };
    let frame = RectL {
        left: hdr.i32(16)?,
        top: hdr.i32(20)?,
        right: hdr.i32(24)?,
        bottom: hdr.i32(28)?,
    };
    if hdr.u32(32)? != ENHMETA_SIGNATURE {
        return None;
    }
    // szlDevice / szlMillimeters (optional; 0 if the header stopped short).
    let szl_device = (hdr.i32(64).unwrap_or(0), hdr.i32(68).unwrap_or(0));
    let szl_mm = (hdr.i32(72).unwrap_or(0), hdr.i32(76).unwrap_or(0));
    let map = MapState { szl_device, szl_mm, ..MapState::default() };

    let mut reading = Reading::new(left);

    // ── record framing loop ─────────────────────────────────────────────────
    cur.seek(n_size)?;
    while cur.remaining() >= 8 {
        let rec_start = cur.pos();
        let itype = cur.u32()?;
        let n_size = cur.u32()? as usize;
        if n_size < 8 || !n_size.is_multiple_of(4) {
            return None; // malformed framing — abort to the grey placeholder
        }
        let rec_end = rec_start.checked_add(n_size)?;
        if rec_end > bytes.len() {
            return None;
        }
        let bytes = &bytes[rec_start..rec_end];
        let rec = records::decode(itype, &bytes[8..]);
        if rec == EmrRecord::Eof || reading.push(rec, bytes).is_none() {
            break;
        }
        cur.seek(rec_end)?;
    }
    let pic = reading.picture(device_frame(&frame, &bounds, &map), map);
    // Degrade an EMF+-primary file with a near-empty downlevel stream.
    (pic.paintable_op_count() > 0).then_some(pic)
}

/// `rclFrame` (MS-EMF §2.2.9), which is in hundredths of a millimetre, in device units. The
/// bounds, whose last row and column are part of them, stand for one that is empty or a file
/// that does not say how large a device unit is.
fn device_frame(frame: &RectL, bounds: &RectL, map: &MapState) -> Xywh {
    let along = |from: i32, to: i32, device: i32, mm: i32| {
        let unit = f64::from(device) / (f64::from(mm) * 100.0);
        (f64::from(from) * unit, (f64::from(to) - f64::from(from)) * unit)
    };
    let (x, w) = along(frame.left, frame.right, map.szl_device.0, map.szl_mm.0);
    let (y, h) = along(frame.top, frame.bottom, map.szl_device.1, map.szl_mm.1);
    if w.is_normal() && h.is_normal() {
        return (x, y, w, h);
    }
    let along = |from: i32, to: i32| (f64::from(from), f64::from(to) - f64::from(from) + 1.0);
    let ((x, w), (y, h)) = (along(bounds.left, bounds.right), along(bounds.top, bounds.bottom));
    (x, y, w, h)
}

/// Decode the DIB of a blit from the bytes of its whole record and, on success, register
/// it in `blits` and point `hdr.blit` at it.
fn decode_blit(record: &[u8], hdr: &mut BlitHeader, blits: &mut Vec<EmfBlit>, left: &mut usize) {
    let slice = |off: usize, len: usize| if off == 0 || len == 0 { None } else { record.get(off..off.checked_add(len)?) };
    let (Some(bmi), Some(bits)) = (slice(hdr.off_bmi, hdr.cb_bmi), slice(hdr.off_bits, hdr.cb_bits)) else { return };
    if let Some(mut d) = dib::decode(bmi, bits, &hdr.src, hdr.has_alpha, *left) {
        *left -= d.rgba.len();
        if let Some(nothing) = no_change(hdr.rop) {
            for pixel in d.rgba.chunks_exact_mut(4).filter(|pixel| pixel[..3] == [nothing; 3]) {
                pixel[3] = 0;
            }
        }
        (hdr.blit, hdr.part) = (Some(blits.len()), d.part);
        blits.push(EmfBlit { w: d.w, h: d.h, rgba: d.rgba });
    }
}

/// Which pixels leave what is there as it is when a bitmap is drawn by the operation `rop`: the
/// white ones by AND, the black ones by OR and XOR. The canvas has no such operations, and those
/// pixels are holes in the bitmap instead.
///
/// Declared: any other pixel covers what is there, which is what comes out where that is all
/// black under OR and XOR, or all white under AND.
fn no_change(rop: u32) -> Option<u8> {
    match rop {
        ROP_AND => Some(255),
        ROP_OR | ROP_XOR => Some(0),
        _ => None,
    }
}

/// Makes one bitmap of the last one in `blits`, that of `hdr`, and the one before it if both
/// have holes and lie at one place. So GDI draws an icon: first the shape that it cuts out, then
/// its colours, and the edge of the first must not show under that of the second.
fn join(records: &mut [EmrRecord], hdr: &mut BlitHeader, blits: &mut Vec<EmfBlit>) {
    if hdr.blit.is_none() || no_change(hdr.rop).is_none() {
        return;
    }
    let before = records.iter_mut().rev().find_map(|record| if let EmrRecord::Blit(hdr) = record { Some(hdr) } else { None });
    let Some(before) = before.filter(|before| (before.dest, before.part) == (hdr.dest, hdr.part) && no_change(before.rop).is_some()) else { return };
    let (Some(at), Some([.., under, over])) = (before.blit, blits.get_mut(..)) else { return };
    if (under.w, under.h) != (over.w, over.h) {
        return;
    }
    for (under, over) in under.rgba.chunks_exact_mut(4).zip(over.rgba.chunks_exact(4)).filter(|(_, over)| over[3] > 0) {
        under.copy_from_slice(over);
    }
    blits.pop();
    (before.blit, hdr.blit) = (None, Some(at));
}

// ── live-render dispatch (thread-local registry) ────────────────────────────
//
// The Viewer sets the active pictures before painting a page (parse-once cache →
// cheap `Rc` clones here) so that [`draw`] can dispatch the rel of a metafile WITHOUT a new
// parameter through every render function. Populated per page or grid render; overwritten each
// time so it never goes stale across documents.
//
// Raster-cache model: the page paint no longer inlines the EMF vector program
// (`render::paint`) — it emits ONE `draw_image` op under the synthetic
// [`pic_key`] and logs a paint REQUEST (drawn CSS footprint). The TS adapter
// rasterizes the program off the paint hot path via the `renderEmfToCanvas`
// export and registers the resulting `ImageBitmap` under the same key, so both
// the in-process `CanvasPainter` and the worker display-list replay blit it
// like any ordinary image.
thread_local! {
    static ACTIVE: RefCell<HashMap<String, Rc<Metafile>>> = RefCell::new(HashMap::new());
    /// Per-paint EMF draw requests `(pic_key, dw, dh)` in PAGE-LOGICAL px (no
    /// device/zoom awareness — resolution policy is a TS-adapter concern).
    /// Cleared by [`set_active`] at the start of every page paint so requests
    /// can never accumulate unbounded where nothing drains them (the worker);
    /// drained by the `takeEmfPaintRequests` export in-process.
    static PAINT_REQUESTS: RefCell<Vec<(String, f64, f64)>> = const { RefCell::new(Vec::new()) };
}

/// Set the pictures reachable during the current page render. Also clears the
/// paint-request log (a new paint's requests start fresh; an undrained prior
/// paint's requests are dropped — bounded by one paint's worth).
pub(crate) fn set_active(pics: &HashMap<String, Rc<Metafile>>) {
    ACTIVE.with(|a| {
        let mut m = a.borrow_mut();
        m.clear();
        for (k, v) in pics {
            m.insert(k.clone(), Rc::clone(v));
        }
    });
    PAINT_REQUESTS.with(|r| r.borrow_mut().clear());
}

/// The synthetic display-list key a whole metafile draws under
/// (`"emf-pic:{rel}"`). Prefix-DISTINCT from the internal DIB blit keys
/// `"emf:{rel}:{n}"` (hyphen + colon — `"emf-pic:…".starts_with("emf:")` is
/// false), which stay internal to the rasterize pass.
pub(crate) fn pic_key(rel: &str) -> String {
    format!("emf-pic:{rel}")
}

/// The name that the metafile `rel_id` is drawn under on this page paint, its
/// [`Metafile::rel`]; None when `rel_id` names no active one.
pub(crate) fn active_rel(rel_id: &str) -> Option<String> {
    ACTIVE.with(|a| a.borrow().get(rel_id).map(|pic| pic.rel.clone()))
}

/// Draws the picture `key` in `frame` if it is an active metafile, and gives `None` if it is
/// not.
pub(crate) fn draw(p: &dyn Painter, key: &str, frame: Xywh, style: Option<&PictureStyle>) -> Option<Result<(), JsValue>> {
    let rel = active_rel(key)?;
    // A cropped raster is asked for at the size the WHOLE picture draws
    // at this scale, so the part shown is as sharp as an uncropped
    // picture; none is asked for when none of it shows. The worker replay
    // reports the same size.
    let whole = match style.and_then(|s| s.crop.as_ref()) {
        None => Some((frame.2, frame.3)),
        Some(crop) => crop_draw(frame, crop).map(|((_, _, sw, sh), (_, _, dw, dh))| (dw / sw, dh / sh)),
    };
    if let Some((rw, rh)) = whole {
        note_request(&rel, rw, rh);
    }
    Some(draw_picture(p, &pic_key(&rel), frame, style))
}

/// Log one EMF draw request: the picture's drawn footprint `(dw, dh)` in
/// page-logical px. The TS drain multiplies by zoom·dpr exactly once.
pub(crate) fn note_request(rel_id: &str, dw: f64, dh: f64) {
    PAINT_REQUESTS.with(|r| r.borrow_mut().push((pic_key(rel_id), dw, dh)));
}

/// Drain the paint-request log (in-process requested-px computation; worker
/// mode never calls this — it detects draws replay-side instead).
pub(crate) fn take_requests() -> Vec<(String, f64, f64)> {
    PAINT_REQUESTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}
