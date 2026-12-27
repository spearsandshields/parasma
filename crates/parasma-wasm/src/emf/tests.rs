//! Native EMF tests — no browser, no external files. Every EMF byte buffer is
//! synthesized in-memory. The `RecordingPainter` mock captures the primitive
//! stream so the record→Painter mapping AND the transform composition order are
//! pinned red-green (a wrong mapping FAILS, not merely a panic).

use std::cell::RefCell;

use wasm_bindgen::JsValue;

use crate::engine::fonts::FontCache;
use crate::engine::paint::Painter;

use super::records::{self, EmrRecord};
use super::{dc, dib, render, Metafile};

mod wmf;

fn parse(bytes: &[u8]) -> Option<Metafile> {
    super::parse(bytes, &mut usize::MAX.clone())
}

// ── the recording mock ──────────────────────────────────────────────────────
#[derive(Clone, Debug, PartialEq)]
enum Op {
    Save,
    Restore,
    BeginPath,
    ClosePath,
    MoveTo(f64, f64),
    LineTo(f64, f64),
    Rect(f64, f64, f64, f64),
    Bezier(f64, f64, f64, f64, f64, f64),
    Ellipse(f64, f64, f64, f64),
    /// Its middle, its radii, and where it begins and ends going against the clock.
    Arc([f64; 4], f64, f64),
    /// A move, a scale or a turn in degrees, the others being those that change nothing.
    Transform([f64; 2], [f64; 2], f64),
    Fill,
    FillAlternate,
    Stroke,
    Clip,
    FillRect(f64, f64, f64, f64),
    FillText(String, f64, f64),
    Font(String),
    TextAlign(String),
    TextBaseline(String),
    FillStyle(String),
    StrokeStyle(String),
    LineWidth(f64),
    DrawImage(String, f64, f64, f64, f64),
    /// The key, the source in bitmap fractions, the dest rect.
    DrawImageCrop(String, [f64; 4], [f64; 4]),
    SetLineDash(Vec<f64>),
    ClearLineDash,
}

#[derive(Default)]
struct RecordingPainter {
    ops: RefCell<Vec<Op>>,
}

impl RecordingPainter {
    fn ops(&self) -> Vec<Op> {
        self.ops.borrow().clone()
    }
    fn push(&self, op: Op) {
        self.ops.borrow_mut().push(op);
    }
}

impl Painter for RecordingPainter {
    fn save(&self) {
        self.push(Op::Save);
    }
    fn restore(&self) {
        self.push(Op::Restore);
    }
    fn begin_path(&self) {
        self.push(Op::BeginPath);
    }
    fn close_path(&self) {
        self.push(Op::ClosePath);
    }
    fn move_to(&self, x: f64, y: f64) {
        self.push(Op::MoveTo(x, y));
    }
    fn line_to(&self, x: f64, y: f64) {
        self.push(Op::LineTo(x, y));
    }
    fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.push(Op::Rect(x, y, w, h));
    }
    fn arc(&self, _x: f64, _y: f64, _r: f64, _s: f64, _e: f64) -> Result<(), JsValue> {
        Ok(())
    }
    fn arc_with_anticlockwise(
        &self,
        _x: f64,
        _y: f64,
        _r: f64,
        _s: f64,
        _e: f64,
        _a: bool,
    ) -> Result<(), JsValue> {
        Ok(())
    }
    fn ellipse_with_anticlockwise(
        &self,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        _rot: f64,
        s: f64,
        e: f64,
        is_against_clock: bool,
    ) -> Result<(), JsValue> {
        self.push(if is_against_clock { Op::Arc([x, y, rx, ry], s, e) } else { Op::Ellipse(x, y, rx, ry) });
        Ok(())
    }
    fn quadratic_curve_to(&self, _cpx: f64, _cpy: f64, _x: f64, _y: f64) {}
    fn bezier_curve_to(&self, c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) {
        self.push(Op::Bezier(c1x, c1y, c2x, c2y, x, y));
    }
    fn fill(&self) {
        self.push(Op::Fill);
    }
    fn fill_alternate(&self) {
        self.push(Op::FillAlternate);
    }
    fn stroke(&self) {
        self.push(Op::Stroke);
    }
    fn clip(&self) {
        self.push(Op::Clip);
    }
    fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        self.push(Op::FillRect(x, y, w, h));
    }
    fn stroke_rect(&self, _x: f64, _y: f64, _w: f64, _h: f64) {}
    fn fill_on_pixels(&self, _x0: f64, _y0: f64, _x1: f64, _y1: f64, _width: f64, _ends: f64) {}
    fn dash_on_pixels(&self, _x0: f64, _y0: f64, _x1: f64, _y1: f64, _width: f64, _start: f64, _dash: &[f64]) {}
    fn pattern_on_pixels(&self, _x0: f64, _y0: f64, _x1: f64, _y1: f64, _x: f64, _y: f64, _size: f64) {}
    fn fill_text(&self, text: &str, x: f64, y: f64) -> Result<(), JsValue> {
        self.push(Op::FillText(text.to_string(), x, y));
        Ok(())
    }
    fn stroke_text(&self, _text: &str, _x: f64, _y: f64) -> Result<(), JsValue> {
        Ok(())
    }
    fn set_font(&self, v: &str) {
        self.push(Op::Font(v.to_string()));
    }
    fn set_text_align(&self, v: &str) {
        self.push(Op::TextAlign(v.to_string()));
    }
    fn set_text_baseline(&self, v: &str) {
        self.push(Op::TextBaseline(v.to_string()));
    }
    fn set_fill_style_str(&self, v: &str) {
        self.push(Op::FillStyle(v.to_string()));
    }
    fn set_stroke_style_str(&self, v: &str) {
        self.push(Op::StrokeStyle(v.to_string()));
    }
    fn set_line_width(&self, v: f64) {
        self.push(Op::LineWidth(v));
    }
    fn set_global_alpha(&self, _v: f64) {}
    fn set_shadow_color(&self, _v: &str) {}
    fn set_shadow_offset_x(&self, _v: f64) {}
    fn set_shadow_offset_y(&self, _v: f64) {}
    fn set_shadow_blur(&self, _v: f64) {}
    fn translate(&self, x: f64, y: f64) -> Result<(), JsValue> {
        self.push(Op::Transform([x, y], [1.0; 2], 0.0));
        Ok(())
    }
    fn rotate(&self, angle: f64) -> Result<(), JsValue> {
        self.push(Op::Transform([0.0; 2], [1.0; 2], angle.to_degrees()));
        Ok(())
    }
    fn scale(&self, x: f64, y: f64) -> Result<(), JsValue> {
        self.push(Op::Transform([0.0; 2], [x, y], 0.0));
        Ok(())
    }
    fn set_transform(&self, _a: f64, _b: f64, _c: f64, _d: f64, _e: f64, _f: f64) -> Result<(), JsValue> {
        Ok(())
    }
    fn draw_image(&self, key: &str, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
        self.push(Op::DrawImage(key.to_string(), dx, dy, dw, dh));
        Ok(())
    }
    fn draw_image_crop(&self, key: &str, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> Result<(), JsValue> {
        self.push(Op::DrawImageCrop(key.to_string(), [sx, sy, sw, sh], [dx, dy, dw, dh]));
        Ok(())
    }
    /// Ten for a character.
    fn measure_text_width(&self, text: &str) -> f64 {
        10.0 * text.chars().count() as f64
    }
    fn set_linear_gradient(&self, _x0: f64, _y0: f64, _x1: f64, _y1: f64, _stops: &[(f64, String)]) -> Result<(), JsValue> {
        Ok(())
    }
    fn set_radial_gradient(
        &self,
        _x0: f64,
        _y0: f64,
        _r0: f64,
        _x1: f64,
        _y1: f64,
        _r1: f64,
        _stops: &[(f64, String)],
    ) -> Result<(), JsValue> {
        Ok(())
    }
    fn set_pattern_fill(&self, _key: &str, _tile: &crate::engine::pattern::PatternTile, _fg: &str, _bg: &str) -> Result<(), JsValue> {
        Ok(())
    }
    fn set_line_dash(&self, segments: &[f64]) {
        self.push(Op::SetLineDash(segments.to_vec()));
    }
    fn clear_line_dash(&self) {
        self.push(Op::ClearLineDash);
    }
    fn set_font_kerning(&self, _on: bool) {}
    fn leave_missing_images(&self, _on: bool) {}
}

// ── EMF byte writer ─────────────────────────────────────────────────────────
struct EmfWriter {
    buf: Vec<u8>,
}

impl EmfWriter {
    fn new() -> Self {
        EmfWriter { buf: Vec::new() }
    }
    fn record(&mut self, itype: u32, body: &[u8]) {
        assert_eq!(body.len() % 4, 0, "record body must be 4-byte aligned");
        self.buf.extend_from_slice(&itype.to_le_bytes());
        self.buf.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        self.buf.extend_from_slice(body);
    }
    fn finish(self) -> Vec<u8> {
        self.buf
    }
}

fn b_u32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}
fn b_i32(v: i32) -> [u8; 4] {
    v.to_le_bytes()
}
fn b_f32(v: f32) -> [u8; 4] {
    v.to_le_bytes()
}

/// Header body (80 bytes) with the frame `frame`, given in device units of which ten are a
/// millimetre, and the same bounds.
fn header_body(frame: (i32, i32, i32, i32)) -> Vec<u8> {
    let mut b = Vec::new();
    // rclBounds
    b.extend_from_slice(&b_i32(frame.0));
    b.extend_from_slice(&b_i32(frame.1));
    b.extend_from_slice(&b_i32(frame.2 - 1));
    b.extend_from_slice(&b_i32(frame.3 - 1));
    // rclFrame (.01mm)
    b.extend_from_slice(&b_i32(frame.0 * 10));
    b.extend_from_slice(&b_i32(frame.1 * 10));
    b.extend_from_slice(&b_i32(frame.2 * 10));
    b.extend_from_slice(&b_i32(frame.3 * 10));
    // dSignature " EMF"
    b.extend_from_slice(&b_u32(0x464D_4520));
    b.extend_from_slice(&b_u32(0x0001_0000)); // nVersion
    b.extend_from_slice(&b_u32(0)); // nBytes
    b.extend_from_slice(&b_u32(0)); // nRecords
    b.extend_from_slice(&2u16.to_le_bytes()); // nHandles
    b.extend_from_slice(&0u16.to_le_bytes()); // sReserved
    b.extend_from_slice(&b_u32(0)); // nDescription
    b.extend_from_slice(&b_u32(0)); // offDescription
    b.extend_from_slice(&b_u32(0)); // nPalEntries
    b.extend_from_slice(&b_i32(1920)); // szlDevice.cx
    b.extend_from_slice(&b_i32(1080)); // szlDevice.cy
    b.extend_from_slice(&b_i32(192)); // szlMillimeters.cx
    b.extend_from_slice(&b_i32(108)); // szlMillimeters.cy
    assert_eq!(b.len(), 80);
    b
}

fn part(left: i32, top: i32, right: i32, bottom: i32) -> records::Source {
    records::Source { rect: records::RectL { left, top, right, bottom }, is_from_foot: false }
}

fn ext_text_out_w_body(refx: i32, refy: i32, s: &str) -> Vec<u8> {
    let mut b = Vec::new();
    // rclBounds (0,0,0,0) — no opaque box
    b.extend_from_slice(&[0u8; 16]);
    b.extend_from_slice(&b_u32(2)); // iGraphicsMode
    b.extend_from_slice(&b_f32(1.0)); // exScale
    b.extend_from_slice(&b_f32(1.0)); // eyScale
    // EMRTEXT
    b.extend_from_slice(&b_i32(refx)); // ptlReference.x
    b.extend_from_slice(&b_i32(refy)); // ptlReference.y
    let n = s.encode_utf16().count() as u32;
    b.extend_from_slice(&b_u32(n)); // nChars
    // offString from RECORD start = 8(header) + 68(fixed body so far after this) …
    // fixed EMRTEXT+preamble length in the body is 68 bytes; string follows.
    b.extend_from_slice(&b_u32(8 + 68)); // offString
    b.extend_from_slice(&b_u32(0)); // fOptions
    b.extend_from_slice(&[0u8; 16]); // rcl
    b.extend_from_slice(&b_u32(0)); // offDx
    debug_assert_eq!(b.len(), 68);
    for u in s.encode_utf16() {
        b.extend_from_slice(&u.to_le_bytes());
    }
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b
}

/// A small canonical EMF: a pen, a MOVETO/LINETO polyline, and a text run.
pub(crate) fn synth_emf() -> Vec<u8> {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 100, 50)));
    w.record(records::EMR_SETMAPMODE, &b_u32(1)); // MM_TEXT
    // CREATEPEN ih=1, PS_SOLID, width 2, red (COLORREF 0x000000FF)
    let mut pen = Vec::new();
    pen.extend_from_slice(&b_u32(1)); // ihPen
    pen.extend_from_slice(&b_u32(0)); // style PS_SOLID
    pen.extend_from_slice(&b_i32(2)); // width.x
    pen.extend_from_slice(&b_i32(0)); // width.y
    pen.extend_from_slice(&b_u32(0x0000_00FF)); // color = red
    w.record(records::EMR_CREATEPEN, &pen);
    w.record(records::EMR_SELECTOBJECT, &b_u32(1));
    // MOVETOEX(10,10)
    let mut mv = Vec::new();
    mv.extend_from_slice(&b_i32(10));
    mv.extend_from_slice(&b_i32(10));
    w.record(records::EMR_MOVETOEX, &mv);
    // LINETO(90,40)
    let mut ln = Vec::new();
    ln.extend_from_slice(&b_i32(90));
    ln.extend_from_slice(&b_i32(40));
    w.record(records::EMR_LINETO, &ln);
    // SETTEXTCOLOR blue (COLORREF 0x00FF0000)
    w.record(records::EMR_SETTEXTCOLOR, &b_u32(0x00FF_0000));
    // EXTTEXTOUTW ref (5,5) "Hi"
    w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(5, 5, "Hi"));
    // EOF
    let mut eof = Vec::new();
    eof.extend_from_slice(&b_u32(0));
    eof.extend_from_slice(&b_u32(0));
    eof.extend_from_slice(&b_u32(0));
    w.record(records::EMR_EOF, &eof);
    w.finish()
}

// ── (1)+(2) parse assertions ────────────────────────────────────────────────
#[test]
fn parses_synthetic_emf_records() {
    let bytes = synth_emf();
    let pic = parse(&bytes).expect("parse should succeed");
    assert_eq!(pic.frame, (0.0, 0.0, 100.0, 50.0));

    // Pen decoded to the expected color + width.
    let pen = pic.records.iter().find_map(|r| match r {
        EmrRecord::CreatePen(_, p) => Some(p),
        _ => None,
    });
    let pen = pen.expect("a CreatePen record");
    assert_eq!(pen.color, "#ff0000");
    assert_eq!(pen.width, 2);

    // The UTF-16 string decoded to "Hi".
    let txt = pic.records.iter().find_map(|r| match r {
        EmrRecord::ExtTextOut(t) => Some(t),
        _ => None,
    });
    let txt = txt.expect("an ExtTextOut record");
    assert_eq!(txt.text, "Hi");
    assert_eq!(txt.reference.x, 5);
    assert_eq!(txt.reference.y, 5);

    assert!(pic.records.iter().any(|r| matches!(r, EmrRecord::LineTo(p) if p.x == 90 && p.y == 40)));
}

// ── (3) Painter-op mapping (placement scaling + record→Painter) ─────────────
#[test]
fn renders_synthetic_emf_to_painter_ops() {
    let bytes = synth_emf();
    let pic = parse(&bytes).unwrap();
    let rec = RecordingPainter::default();
    // dest is 2× the frame (200×100 vs 100×50) → placement scale ×2.
    render::paint(&pic, &rec, &FontCache::new(), 0.0, 0.0, 200.0, 100.0).unwrap();
    let ops = rec.ops();

    // Coordinate composition: (10,10)→(20,20), (90,40)→(180,80).
    let i_move = idx(&ops, &Op::MoveTo(20.0, 20.0));
    let i_line = idx(&ops, &Op::LineTo(180.0, 80.0));
    // Pen stroke: red, width 2×scale(2) = 4.
    let i_stroke_style = idx(&ops, &Op::StrokeStyle("#ff0000".into()));
    let i_lw = idx(&ops, &Op::LineWidth(4.0));
    let i_stroke = idx(&ops, &Op::Stroke);
    // Text: blue fill, "Hi" at mapped ref (5,5)→(10,10).
    let i_fill_style = idx(&ops, &Op::FillStyle("#0000ff".into()));
    let i_text = idx(&ops, &Op::FillText("Hi".into(), 10.0, 10.0));

    // Ordering: the polyline strokes BEFORE the text draws.
    assert!(i_move < i_line, "move before line");
    assert!(i_line < i_stroke_style, "line accumulated before stroke flush");
    assert!(i_stroke_style < i_stroke, "stroke style before stroke");
    assert!(i_lw < i_stroke, "line width before stroke");
    assert!(i_stroke < i_fill_style, "polyline flushed before text fill");
    assert!(i_fill_style < i_text, "text color before text");

    // A font was set for the text run.
    assert!(ops.iter().any(|o| matches!(o, Op::Font(_))), "font set for text");
}

/// An icon is drawn with the room around it that its file gives it, and not over all of its
/// place: the frame of a picture fills that, and its bounds are only what is drawn.
#[test]
fn a_picture_fills_its_place_with_its_frame() {
    let place = |bounds: [i32; 4], frame: [i32; 4], mm: i32| {
        let mut emf = emf_with(records::EMR_RECTANGLE, &[10, 10, 20, 20].map(b_i32).concat());
        emf[8..40].copy_from_slice(&[bounds, frame].concat().into_iter().flat_map(b_i32).collect::<Vec<_>>());
        emf[80..88].copy_from_slice(&[b_i32(mm), b_i32(mm * 1080 / 1920)].concat());
        let rec = RecordingPainter::default();
        render::paint(&parse(&emf).unwrap(), &rec, &FontCache::new(), 0.0, 0.0, 200.0, 100.0).unwrap();
        let corners: Vec<_> = rec.ops().iter().filter_map(|op| match *op {
            Op::MoveTo(x, y) | Op::LineTo(x, y) => Some((x, y)),
            _ => None,
        }).collect();
        (corners[0], corners[2])
    };
    assert_eq!(place([10, 10, 19, 19], [0, 0, 400, 200], 192), ((50.0, 50.0), (100.0, 100.0)));
    assert_eq!(place([10, 10, 19, 19], [100, 100, 200, 200], 192), ((0.0, 0.0), (200.0, 100.0)));
    // Without the size of a device unit, or without a frame, by what is drawn.
    assert_eq!(place([10, 10, 19, 19], [0, 0, 400, 200], 0), ((0.0, 0.0), (200.0, 100.0)));
    assert_eq!(place([10, 10, 19, 19], [0; 4], 192), ((0.0, 0.0), (200.0, 100.0)));
}

/// The mode whose units are as high as wide has a viewport before the file gives one: the
/// device, which is 1920 by 1080 pixels here, with y going up.
#[test]
fn an_isotropic_picture_can_do_without_a_viewport() {
    let ops = drawn(|w| {
        w.record(records::EMR_SETMAPMODE, &b_u32(7));
        w.record(records::EMR_SETWINDOWEXTEX, &[2160, 2160].map(b_i32).concat());
        w.record(records::EMR_SETWINDOWORGEX, &[-20, 40].map(b_i32).concat());
        w.record(records::EMR_LINETO, &[60, -10].map(b_i32).concat());
    }, &FontCache::new());
    assert!(ops.contains(&Op::LineTo(80.0, 50.0)), "{ops:?}");
}

fn idx(ops: &[Op], target: &Op) -> usize {
    ops.iter().position(|o| o == target).unwrap_or_else(|| panic!("op not found: {target:?} in {ops:?}"))
}

// ── (composition order) MM_ANISOTROPIC + world transform ────────────────────
#[test]
fn composition_order_world_then_map_then_place() {
    // frame == dest ⇒ M_place is identity, isolating M_map · M_world.
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    w.record(records::EMR_SETMAPMODE, &b_u32(8)); // MM_ANISOTROPIC
    // window ext (10,10), viewport ext (20,20) ⇒ M_map scales ×2.
    let mut we = Vec::new();
    we.extend_from_slice(&b_i32(10));
    we.extend_from_slice(&b_i32(10));
    w.record(records::EMR_SETWINDOWEXTEX, &we);
    let mut ve = Vec::new();
    ve.extend_from_slice(&b_i32(20));
    ve.extend_from_slice(&b_i32(20));
    w.record(records::EMR_SETVIEWPORTEXTEX, &ve);
    // world transform = translate +3 in logical x (applied to the LOGICAL point
    // BEFORE the map scale).
    let mut xf = Vec::new();
    xf.extend_from_slice(&b_f32(1.0)); // eM11
    xf.extend_from_slice(&b_f32(0.0)); // eM12
    xf.extend_from_slice(&b_f32(0.0)); // eM21
    xf.extend_from_slice(&b_f32(1.0)); // eM22
    xf.extend_from_slice(&b_f32(3.0)); // eDx
    xf.extend_from_slice(&b_f32(0.0)); // eDy
    w.record(records::EMR_SETWORLDTRANSFORM, &xf);
    // MOVETOEX(1,1)
    let mut mv = Vec::new();
    mv.extend_from_slice(&b_i32(1));
    mv.extend_from_slice(&b_i32(1));
    w.record(records::EMR_MOVETOEX, &mv);
    let mut ln = Vec::new();
    ln.extend_from_slice(&b_i32(1));
    ln.extend_from_slice(&b_i32(1));
    w.record(records::EMR_LINETO, &ln);
    w.record(records::EMR_EOF, &[0u8; 12]);
    let bytes = w.finish();

    let pic = parse(&bytes).unwrap();
    let rec = RecordingPainter::default();
    render::paint(&pic, &rec, &FontCache::new(), 0.0, 0.0, 10.0, 10.0).unwrap();
    let ops = rec.ops();

    // Correct order p = M_place·M_map·M_world·p_logical:
    //   world: (1,1)+(3,0) = (4,1); map ×2 = (8,2); place identity = (8,2).
    // The REVERSED (map-then-world) order would give (5,2) — this test fails if
    // the composition is inverted.
    assert!(
        ops.iter().any(|o| matches!(o, Op::MoveTo(x, y) if *x == 8.0 && *y == 2.0)),
        "expected MoveTo(8,2) (world→map→place); got {ops:?}"
    );
    assert!(
        !ops.iter().any(|o| matches!(o, Op::MoveTo(x, _) if *x == 5.0)),
        "reversed composition (5,2) must NOT appear: {ops:?}"
    );
}

/// MS-EMF §2.1.24: nothing, before the world in force, after it, and in its place. Programs set the
/// same world by two records, of which the second is of the last kind.
#[test]
fn a_world_is_changed_the_way_its_record_says() {
    let start = |mode: u32| {
        let world = |scale: f32, x: f32| [scale, 0.0, 0.0, scale, x, 0.0].map(b_f32).concat();
        let ops = drawn(|w| {
            w.record(records::EMR_SETWORLDTRANSFORM, &world(2.0, 10.0));
            w.record(records::EMR_MODIFYWORLDTRANSFORM, &[world(1.0, 5.0), b_u32(mode).to_vec()].concat());
            w.record(records::EMR_MOVETOEX, &[1, 0].map(b_i32).concat());
            w.record(records::EMR_LINETO, &[9, 0].map(b_i32).concat());
        }, &FontCache::new());
        ops.iter().find_map(|op| if let Op::MoveTo(x, _) = op { Some(x / 2.0) } else { None }).expect("where the line begins")
    };
    assert_eq!([1, 2, 3, 4].map(start), [1.0, 22.0, 17.0, 6.0]);
}

// ── (4) DIB decode: 2×2 24bpp bottom-up ─────────────────────────────────────
#[test]
fn decodes_bottom_up_24bpp_dib() {
    // BITMAPINFOHEADER (40 bytes)
    let mut bmi = Vec::new();
    bmi.extend_from_slice(&b_u32(40)); // biSize
    bmi.extend_from_slice(&b_i32(2)); // biWidth
    bmi.extend_from_slice(&b_i32(2)); // biHeight (bottom-up)
    bmi.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    bmi.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    bmi.extend_from_slice(&b_u32(0)); // biCompression BI_RGB
    bmi.extend_from_slice(&b_u32(0)); // biSizeImage
    bmi.extend_from_slice(&b_i32(0)); // biXPels
    bmi.extend_from_slice(&b_i32(0)); // biYPels
    bmi.extend_from_slice(&b_u32(0)); // biClrUsed
    bmi.extend_from_slice(&b_u32(0)); // biClrImportant

    // Row stride = ((2*24+31)/32)*4 = 8 bytes (2 pixels + 2 pad).
    // src row0 (bottom): B,G,R = (1,2,3),(4,5,6)
    // src row1 (top):    B,G,R = (7,8,9),(10,11,12)
    let bits: Vec<u8> = vec![
        1, 2, 3, 4, 5, 6, 0, 0, // row0 (bottom)
        7, 8, 9, 10, 11, 12, 0, 0, // row1 (top)
    ];
    let d = dib::decode(&bmi, &bits, &part(0, 0, 2, 2), false, 100).expect("decode");
    assert_eq!(d.w, 2);
    assert_eq!(d.h, 2);
    // Top-down output: dest row0 = src top row (B/R swapped), dest row1 = bottom.
    assert_eq!(
        d.rgba,
        vec![
            9, 8, 7, 255, 12, 11, 10, 255, // top row
            3, 2, 1, 255, 6, 5, 4, 255, // bottom row
        ]
    );
}

// ── (5) tolerance: truncated / bogus never panics, returns None ─────────────
#[test]
fn truncated_and_bogus_return_none() {
    assert!(parse(&[]).is_none());
    assert!(parse(&[1, 0, 0, 0]).is_none()); // header iType but no size
    // Valid header, then a record with a bogus (too-small, unaligned) nSize.
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    let mut bytes = w.finish();
    bytes.extend_from_slice(&b_u32(54)); // iType LINETO
    bytes.extend_from_slice(&b_u32(3)); // nSize = 3 (< 8, unaligned)
    assert!(parse(&bytes).is_none());

    // Random junk after a header truncated mid-record must not panic.
    let mut w2 = EmfWriter::new();
    w2.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    let mut bytes2 = w2.finish();
    bytes2.extend_from_slice(&[0x36, 0x00, 0x00, 0x00, 0xFF]); // partial record
    let _ = parse(&bytes2); // may be None; must not panic
}

// ── (constants) authoritative MS-EMF iType table ────────────────────────────
#[test]
fn itype_constants_are_authoritative() {
    assert_eq!(records::EMR_ANGLEARC, 41);
    assert_eq!(records::EMR_ELLIPSE, 42);
    assert_eq!(records::EMR_RECTANGLE, 43);
    assert_eq!(records::EMR_ROUNDRECT, 44);
    assert_eq!(records::EMR_ARC, 45);
    assert_eq!(records::EMR_EXTCREATEPEN, 95);
    // 94 is CREATEDIBPATTERNBRUSHPT — must NOT collide with EXTCREATEPEN.
    assert_ne!(records::EMR_EXTCREATEPEN, 94);
}

// ── raster-cache dispatch: the page paint emits ONE image op ────────────────

/// A single-segment PagedLine holding one inline-image item for `rel`.
fn image_line(rel: &str) -> crate::wml::page::PagedLine {
    use crate::wml::linebreak::{ImageItem, Item, LineSegment};
    use crate::wml::page::PagedLine;
    let item = Item {
        width: 100.0,
        content_width: 100.0,
        image: Some(Box::new(ImageItem {
            rel_id: rel.to_string(),
            width_px: 100.0,
            height_px: 50.0,
            room: Default::default(),
            style: None,
            list_marker: false,
        })),
        ..Item::default()
    };
    PagedLine {
        segments: vec![LineSegment {
            items: vec![item],
            ..Default::default()
        }],
        baseline_y: 60.0,
        line_height: 50.0,
        content_left: 0.0,
        content_right: 200.0,
        ..PagedLine::default()
    }
}

/// The synthetic picture as the Viewer caches it for the image `rel`.
fn named(rel: &str) -> std::rc::Rc<Metafile> {
    let mut pic = parse(&synth_emf()).expect("parse");
    pic.rel = rel.to_string();
    std::rc::Rc::new(pic)
}

/// RED-GREEN pin for the raster-cache fix: an ACTIVE EMF rel must record
/// EXACTLY ONE DrawImage under the synthetic `emf-pic:{rel}` key and ZERO
/// vector ops from the EMF program (FillText/strokes leaking back = the old
/// per-paint inline replay regressed). A non-EMF rel still records DrawImage
/// with the BARE rel (fallback chain intact).
#[test]
fn dispatch_records_one_image_op_for_active_emf_rel() {
    use std::collections::HashMap;

    super::set_active(&HashMap::from([("rIdE".to_string(), named("rIdE"))]));

    let rec = RecordingPainter::default();
    crate::wml::render::render_line(&rec, &image_line("rIdE"), &HashMap::new(), &Default::default(), false)
        .unwrap();
    let ops = rec.ops();

    let draws: Vec<&Op> = ops.iter().filter(|o| matches!(o, Op::DrawImage(..))).collect();
    assert_eq!(draws.len(), 1, "exactly ONE image op, got {ops:?}");
    assert!(
        matches!(draws[0], Op::DrawImage(k, _, _, w, h) if k == "emf-pic:rIdE" && *w == 100.0 && *h == 50.0),
        "the op must carry the synthetic pic key + drawn box, got {:?}",
        draws[0]
    );
    // The EMF program's ops (synth_emf has a red polyline + "Hi" text) must NOT
    // leak into the page paint.
    assert!(
        !ops.iter().any(|o| matches!(
            o,
            Op::FillText(..) | Op::Stroke | Op::MoveTo(..) | Op::LineTo(..) | Op::Fill
        )),
        "EMF vector ops leaked into the page display list: {ops:?}"
    );

    // The drawn footprint was logged for the TS resolution policy (page-logical
    // px), and draining empties the log.
    let reqs = super::take_requests();
    assert_eq!(reqs, vec![("emf-pic:rIdE".to_string(), 100.0, 50.0)]);
    assert!(super::take_requests().is_empty(), "drain must empty the log");

    // Fallback chain intact: a rel NOT in the active registry records a plain
    // DrawImage with the bare rel.
    let rec2 = RecordingPainter::default();
    crate::wml::render::render_line(&rec2, &image_line("rIdX"), &HashMap::new(), &Default::default(), false)
        .unwrap();
    let ops2 = rec2.ops();
    assert!(
        ops2.iter().any(|o| matches!(o, Op::DrawImage(k, ..) if k == "rIdX")),
        "non-EMF rel must keep the bare-rel draw: {ops2:?}"
    );
    assert!(!ops2.iter().any(|o| matches!(o, Op::DrawImage(k, ..) if k.starts_with("emf-pic:"))));
}

/// Anchored-image rider: a floating picture's active EMF rel, drawn through
/// `paint_picture`, maps to the same synthetic key (previously it drew the
/// bare rel → permanent placeholder).
#[test]
fn anchored_image_dispatches_active_emf_rel() {
    use std::collections::HashMap;

    super::set_active(&HashMap::from([("rIdA".to_string(), named("rIdA"))]));

    let rec = RecordingPainter::default();
    crate::wml::render::paint_picture(&rec, "rIdA", (10.0, 20.0, 80.0, 40.0), None, &Default::default()).unwrap();
    let ops = rec.ops();
    assert!(
        ops.iter().any(|o| matches!(o, Op::DrawImage(k, x, y, w, h)
            if k == "emf-pic:rIdA" && *x == 10.0 && *y == 20.0 && *w == 80.0 && *h == 40.0)),
        "anchored EMF must draw the synthetic key: {ops:?}"
    );
    let reqs = super::take_requests();
    assert_eq!(reqs, vec![("emf-pic:rIdA".to_string(), 80.0, 40.0)]);
}

/// A cropped EMF picture draws the kept part of its raster, and asks for the
/// raster at the size the WHOLE picture would be drawn at that scale, so the
/// part shown is as sharp as an uncropped picture.
#[test]
fn a_cropped_emf_picture_asks_for_its_whole_footprint() {
    use crate::engine::images::{ImageCrop, RelativeRect};
    use std::collections::HashMap;

    super::set_active(&HashMap::from([("rIdC".to_string(), named("rIdC"))]));
    let style = crate::engine::images::PictureStyle {
        crop: Some(ImageCrop { src: RelativeRect { l: 0.25, t: 0.0, r: 0.25, b: 0.5 }, fill: RelativeRect::default() }),
        ..Default::default()
    };

    let rec = RecordingPainter::default();
    crate::wml::render::paint_picture(&rec, "rIdC", (10.0, 20.0, 80.0, 40.0), Some(&style), &Default::default()).unwrap();
    let draws: Vec<Op> = rec.ops().into_iter().filter(|o| matches!(o, Op::DrawImage(..) | Op::DrawImageCrop(..))).collect();
    assert_eq!(draws, [Op::DrawImageCrop("emf-pic:rIdC".into(), [0.25, 0.0, 0.5, 0.5], [10.0, 20.0, 80.0, 40.0])]);
    assert_eq!(super::take_requests(), vec![("emf-pic:rIdC".to_string(), 160.0, 80.0)]);
}

// ── pic_key / active_rel / request-log units ─────────────────────────────────
#[test]
fn pic_key_is_prefix_distinct_from_blit_keys() {
    assert_eq!(super::pic_key("rId7"), "emf-pic:rId7");
    // The colon matters: the pic key must NOT be mistaken for an internal DIB
    // blit key ("emf:{rel}:{n}") by any "emf:"-prefix test.
    assert!(!super::pic_key("rId7").starts_with("emf:"));
}

#[test]
fn active_rel_tracks_the_registry_and_set_active_clears_requests() {
    use std::collections::HashMap;
    use std::rc::Rc;

    let pic = named("rId1");
    let active = HashMap::from([("rId1".to_string(), Rc::clone(&pic)), ("rId3".to_string(), pic)]);
    super::set_active(&active);
    assert_eq!(super::active_rel("rId1").as_deref(), Some("rId1"));
    assert_eq!(super::active_rel("rId3").as_deref(), Some("rId1"), "one part, drawn under one name");
    assert_eq!(super::active_rel("rId2"), None);

    super::note_request("rId1", 12.0, 34.0);
    // A new page paint (set_active) clears any undrained requests — the worker
    // never drains, so this bound is what keeps the log from growing forever.
    super::set_active(&active);
    assert!(super::take_requests().is_empty(), "set_active must clear the request log");

    super::set_active(&HashMap::new());
    assert_eq!(super::active_rel("rId1"), None);
}

// ── polygon fill uses the brush; rectangle path closes ──────────────────────
#[test]
fn polygon_fills_with_brush_then_strokes() {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    // CREATEBRUSHINDIRECT ih=1 BS_SOLID green (0x0000FF00 → g=0xff)
    let mut br = Vec::new();
    br.extend_from_slice(&b_u32(1)); // ihBrush
    br.extend_from_slice(&b_u32(0)); // BS_SOLID
    br.extend_from_slice(&b_u32(0x0000_FF00)); // green
    br.extend_from_slice(&b_u32(0)); // hatch
    w.record(records::EMR_CREATEBRUSHINDIRECT, &br);
    w.record(records::EMR_SELECTOBJECT, &b_u32(1));
    // POLYGON16 triangle (0,0),(10,0),(0,10)
    let mut pg = Vec::new();
    pg.extend_from_slice(&[0u8; 16]); // rclBounds
    pg.extend_from_slice(&b_u32(3)); // count
    for (x, y) in [(0i16, 0i16), (10, 0), (0, 10)] {
        pg.extend_from_slice(&x.to_le_bytes());
        pg.extend_from_slice(&y.to_le_bytes());
    }
    w.record(records::EMR_POLYGON16, &pg);
    w.record(records::EMR_EOF, &[0u8; 12]);
    let bytes = w.finish();

    let pic = parse(&bytes).unwrap();
    let rec = RecordingPainter::default();
    render::paint(&pic, &rec, &FontCache::new(), 0.0, 0.0, 10.0, 10.0).unwrap();
    let ops = rec.ops();
    let i_close = ops.iter().position(|o| matches!(o, Op::ClosePath)).expect("close_path");
    let i_fill_style = ops.iter().position(|o| *o == Op::FillStyle("#00ff00".into())).expect("green fill");
    let i_fill = ops.iter().position(|o| matches!(o, Op::FillAlternate)).expect("fill");
    assert!(i_close < i_fill, "path closed before fill");
    assert!(i_fill_style < i_fill, "brush color before fill");
}

// ── (6) file-supplied counts: a record that claims more than it holds ───────
// Each of these reserved memory from a count before checking the body could
// hold it: a 40-byte record could ask for tens of gigabytes and abort the
// engine. Each must now fail only its own record and leave the picture intact.

/// A picture holding the given record, then a LINETO so it stays paintable.
/// The header is not kept as a record, so the given one is `records[0]`.
pub(crate) fn emf_with(itype: u32, body: &[u8]) -> Vec<u8> {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    w.record(itype, body);
    w.record(records::EMR_LINETO, &[b_i32(5), b_i32(5)].concat());
    w.record(records::EMR_EOF, &[0u8; 12]);
    w.finish()
}

#[test]
fn point_count_beyond_the_body_skips_the_record() {
    for itype in [records::EMR_POLYLINE, records::EMR_POLYLINE16, records::EMR_POLYBEZIER16] {
        let mut body = vec![0u8; 16]; // rclBounds
        body.extend_from_slice(&b_u32(u32::MAX)); // count
        body.extend_from_slice(&[0u8; 8]); // one point's worth of data
        let pic = parse(&emf_with(itype, &body)).expect("picture survives");
        assert!(matches!(pic.records[0], EmrRecord::Skip), "itype {itype}");
    }
}

#[test]
fn poly_count_beyond_the_body_skips_the_record() {
    for (n_polys, per_poly) in [(u32::MAX, 1u32), (1, u32::MAX)] {
        let mut body = vec![0u8; 16]; // rclBounds
        body.extend_from_slice(&b_u32(n_polys));
        body.extend_from_slice(&b_u32(u32::MAX)); // cptl
        body.extend_from_slice(&b_u32(per_poly)); // aPolyCounts[0]
        body.extend_from_slice(&[0u8; 8]);
        let pic = parse(&emf_with(records::EMR_POLYPOLYGON16, &body)).expect("picture survives");
        assert!(matches!(pic.records[0], EmrRecord::Skip), "n_polys {n_polys}, count {per_poly}");
    }
}

#[test]
fn poly_poly_still_reads_well_formed_counts() {
    let mut body = vec![0u8; 16]; // rclBounds
    body.extend_from_slice(&b_u32(2)); // nPolys
    body.extend_from_slice(&b_u32(3)); // cptl
    body.extend_from_slice(&b_u32(1));
    body.extend_from_slice(&b_u32(2));
    for (x, y) in [(1i16, 2i16), (3, 4), (5, 6)] {
        body.extend_from_slice(&x.to_le_bytes());
        body.extend_from_slice(&y.to_le_bytes());
    }
    let pic = parse(&emf_with(records::EMR_POLYPOLYGON16, &body)).unwrap();
    let EmrRecord::PolyPoly { polys, .. } = &pic.records[0] else { panic!("{:?}", pic.records[0]) };
    let xs: Vec<Vec<i32>> = polys.iter().map(|p| p.iter().map(|q| q.x).collect()).collect();
    assert_eq!(xs, vec![vec![1], vec![3, 5]]);
}

#[test]
fn text_char_count_beyond_the_body_reads_what_is_there() {
    let mut body = ext_text_out_w_body(0, 0, "");
    body[36..40].copy_from_slice(&b_u32(u32::MAX)); // nChars
    body[40..44].copy_from_slice(&b_u32(0)); // offString: none
    body[64..68].copy_from_slice(&b_u32(8 + 64)); // offDx: one entry in the body
    let pic = parse(&emf_with(records::EMR_EXTTEXTOUTW, &body)).expect("picture survives");
    assert!(matches!(pic.records[0], EmrRecord::ExtTextOut(_)), "{:?}", pic.records[0]);
}

#[test]
fn object_index_beyond_sixteen_bits_is_ignored() {
    let mut pen = Vec::new();
    pen.extend_from_slice(&b_u32(0x7FFF_FFFF)); // ihPen
    pen.extend_from_slice(&b_u32(0)); // PS_SOLID
    pen.extend_from_slice(&b_i32(1));
    pen.extend_from_slice(&b_i32(0));
    pen.extend_from_slice(&b_u32(0x0000_00FF)); // red
    let pic = parse(&emf_with(records::EMR_CREATEPEN, &pen)).unwrap();
    let rec = RecordingPainter::default();
    render::paint(&pic, &rec, &FontCache::new(), 0.0, 0.0, 10.0, 10.0).unwrap();
    assert!(!rec.ops().contains(&Op::StrokeStyle("#ff0000".into())), "the pen was never stored");
}

#[test]
fn dib_whose_row_size_would_wrap_is_refused() {
    // 0x0AAA_AAAB × 24 bits = 2^32 + 8: in 32-bit arithmetic the stride wraps
    // to 4 bytes and four bytes of pixel data would pass the length check.
    let mut bmi = vec![0u8; 40];
    bmi[0..4].copy_from_slice(&b_u32(40));
    bmi[4..8].copy_from_slice(&b_i32(0x0AAA_AAAB));
    bmi[8..12].copy_from_slice(&b_i32(1));
    bmi[14..16].copy_from_slice(&24u16.to_le_bytes());
    assert_eq!(dib::decode(&bmi, &[0u8; 4], &part(0, 0, 1, 1), false, usize::MAX), None);
}

/// The body of a record that draws a bitmap of `w` by `h` at (1, 5): the fields that it has
/// before the bitmap, then the header of the bitmap with its colours, then its pixels.
fn bitmap_body(itype: u32, rop: u32, (w, h, bits): (i32, i32, u16), colors: &[u8], pixels: &[u8]) -> Vec<u8> {
    let mut bmi = [&b_u32(40)[..], &b_i32(w), &b_i32(h), &1u16.to_le_bytes(), &bits.to_le_bytes()].concat();
    bmi.resize(40, 0);
    bmi.extend_from_slice(colors);
    let is_stretch = itype == records::EMR_STRETCHDIBITS;
    // Offsets are from the start of the record, whose type and size take 8 bytes.
    let at = if is_stretch { 80 } else if itype == records::EMR_BITBLT { 100 } else { 108 };
    let place = [at, bmi.len() as i32, at + bmi.len() as i32, pixels.len() as i32];
    let mut fields = vec![0; 4]; // rclBounds
    if is_stretch {
        fields.extend([1, 5, 0, 0, w, h]);
        fields.extend(place);
        fields.extend([0, rop as i32, w, h]);
    } else {
        fields.extend([1, 5, w, h, rop as i32]);
        fields.extend([0; 10]); // the point in the source, its transform, colour and usage
        fields.extend(place);
        fields.extend([w, h]); // the size of the source, if it has one
        fields.truncate(at as usize / 4 - 2);
    }
    let mut body: Vec<u8> = fields.into_iter().flat_map(b_i32).collect();
    assert_eq!(body.len(), at as usize - 8);
    body.extend(bmi);
    body.extend(pixels);
    body
}

/// What is drawn of a picture with `bodies`, each a type and the body of its record: the places
/// of its bitmaps, with their pixels.
fn drawn_bitmaps(bodies: &[(u32, Vec<u8>)]) -> Vec<([f64; 4], Vec<u8>)> {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    for (itype, body) in bodies {
        w.record(*itype, body);
    }
    w.record(records::EMR_EOF, &[0u8; 12]);
    let pic = parse(&w.finish()).expect("a picture");
    let rec = RecordingPainter::default();
    render::paint(&pic, &rec, &FontCache::new(), 0.0, 0.0, 10.0, 10.0).unwrap();
    let bitmap = |op: &Op| match op {
        Op::DrawImage(key, x, y, w, h) => {
            let at: usize = key.trim_start_matches("emf::").parse().expect("its number");
            Some(([*x, *y, *w, *h], pic.blits[at].rgba.clone()))
        }
        _ => None,
    };
    rec.ops().iter().filter_map(bitmap).collect()
}

const COPY: u32 = records::ROP_COPY;

#[test]
fn a_bitmap_is_drawn_from_each_record_that_has_one() {
    let pixels = [1, 2, 3, 0, 4, 5, 6, 0]; // two rows of one pixel, the bottom one first
    for itype in [records::EMR_STRETCHDIBITS, records::EMR_BITBLT, records::EMR_STRETCHBLT, records::EMR_ALPHABLEND] {
        let drawn = drawn_bitmaps(&[(itype, bitmap_body(itype, COPY, (1, 2, 24), &[], &pixels))]);
        assert_eq!(drawn, [([1.0, 5.0, 1.0, 2.0], vec![6, 5, 4, 255, 3, 2, 1, 255])], "itype {itype}");
    }
}

#[test]
fn a_pixel_of_few_bits_has_a_colour_of_the_palette() {
    let palette: Vec<u8> = (0..16).flat_map(|n| [n, 2 * n, 3 * n, 0]).collect();
    let color = |n: u8| [3 * n, 2 * n, n, 255];
    let rgba = |bits: u16, colors: &[u8], w: i32, row: [u8; 4]| {
        let mut drawn = drawn_bitmaps(&[(records::EMR_BITBLT, bitmap_body(records::EMR_BITBLT, COPY, (w, 1, bits), colors, &row))]);
        drawn.pop().map(|(_, rgba)| rgba)
    };
    assert_eq!(rgba(1, &palette[..8], 9, [0b0100_0001, 0x80, 0, 0]).expect("one bit"), [0, 1, 0, 0, 0, 0, 0, 1, 1].map(color).concat());
    assert_eq!(rgba(4, &palette, 3, [0x5f, 0x30, 0, 0]).expect("four bits"), [5, 15, 3].map(color).concat());
    assert_eq!(rgba(8, &palette, 2, [7, 2, 0, 0]).expect("eight bits"), [7, 2].map(color).concat());
    assert_eq!(rgba(8, &palette, 2, [7, 16, 0, 0]), None, "no such colour");
    // Five bits of red, green and blue.
    let row = [(31u16 << 10).to_le_bytes(), (31u16 << 5 | 1).to_le_bytes()].concat();
    assert_eq!(rgba(16, &[], 2, [row[0], row[1], row[2], row[3]]).expect("sixteen bits"), [255, 0, 0, 255, 0, 255, 8, 255]);
}

#[test]
fn a_blended_bitmap_has_its_alpha_and_its_whole_colours() {
    let itype = records::EMR_ALPHABLEND;
    let row = [0, 0, 64, 128, 0, 0, 0, 0];
    let rgba = |blend: u32| drawn_bitmaps(&[(itype, bitmap_body(itype, blend, (2, 1, 32), &[], &row))]).remove(0).1;
    assert_eq!(rgba(0x01FF_0000), [127, 0, 0, 128, 0, 0, 0, 0]);
    assert_eq!(rgba(0x00FF_0000), [64, 0, 0, 255, 0, 0, 0, 255], "the fourth byte is no alpha");
    // The same with masks that say what is the case without them.
    let mut body = bitmap_body(itype, 0x01FF_0000, (2, 1, 32), &[0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0], &row);
    body[108 - 8 + 16] = 3;
    assert_eq!(drawn_bitmaps(&[(itype, body.clone())])[0].1, [127, 0, 0, 128, 0, 0, 0, 0]);
    body[108 - 8 + 40] = 1;
    assert!(drawn_bitmaps(&[(itype, body), (records::EMR_LINETO, [b_i32(5), b_i32(5)].concat())]).is_empty(), "other masks");
}

/// The four pixels of an icon: a red one, a black one, and two through which one sees.
#[test]
fn an_icon_is_one_bitmap_with_holes() {
    let black_white = [0, 0, 0, 0, 255, 255, 255, 0];
    let shape = |itype, rop, row: u8| (itype, bitmap_body(itype, rop, (4, 1, 1), &black_white, &[row, 0, 0, 0]));
    let colors = |rop, ground: u8| {
        let row = [&[0, 0, 200], &[0, 0, 0], &[ground; 3], &[ground; 3]].map(|pixel| pixel.to_vec()).concat();
        (records::EMR_STRETCHDIBITS, bitmap_body(records::EMR_STRETCHDIBITS, rop, (4, 1, 24), &[], &row))
    };
    let icon = [200, 0, 0, 255, 0, 0, 0, 255];
    let cases = [
        // The icon is black in the first, and its ground is in the second.
        [shape(records::EMR_BITBLT, records::ROP_AND, 0b0011_0000), colors(records::ROP_OR, 0)],
        [shape(records::EMR_STRETCHBLT, records::ROP_AND, 0b0011_0000), colors(records::ROP_XOR, 0)],
        [shape(records::EMR_BITBLT, records::ROP_OR, 0b1100_0000), colors(records::ROP_AND, 255)],
    ];
    for case in cases {
        let drawn = drawn_bitmaps(&case);
        assert_eq!(drawn.len(), 1, "one bitmap");
        assert_eq!(drawn[0].1[..8], icon);
        assert_eq!((drawn[0].1[11], drawn[0].1[15]), (0, 0), "holes");
    }
    // The bitmap of the first has a row more than is drawn.
    let mut taller = bitmap_body(records::EMR_STRETCHBLT, records::ROP_AND, (4, 2, 1), &black_white, &[0, 0, 0, 0, 0b0011_0000, 0, 0, 0]);
    for height in [28, 96] {
        taller[height..height + 4].copy_from_slice(&b_i32(1));
    }
    let drawn = drawn_bitmaps(&[(records::EMR_STRETCHBLT, taller), colors(records::ROP_XOR, 0)]);
    assert_eq!(drawn.len(), 1, "one bitmap");
    assert_eq!(drawn[0].1[..8], icon);
    // Two that do not belong together are two.
    let mut apart = [shape(records::EMR_BITBLT, records::ROP_AND, 0b0011_0000), colors(records::ROP_OR, 0)];
    apart[1].1[16] = 3;
    assert_eq!(drawn_bitmaps(&apart).len(), 2);
    assert_eq!(drawn_bitmaps(&[colors(COPY, 0), colors(records::ROP_OR, 0)]).len(), 2);
    // One of half as many pixels over the same place.
    let mut smaller = bitmap_body(records::EMR_STRETCHDIBITS, records::ROP_OR, (2, 1, 24), &[], &[9; 8]);
    smaller[64] = 4;
    let smaller = (records::EMR_STRETCHDIBITS, smaller);
    assert_eq!(drawn_bitmaps(&[shape(records::EMR_BITBLT, records::ROP_AND, 0b0011_0000), smaller]).len(), 2);
}

/// What is drawn of a bitmap of three by two pixels, 1 2 3 above 4 5 6, by a record of the type
/// `itype` whose source is at `x` and `y` with a width and a height.
fn drawn_part(itype: u32, source: [i32; 4], is_top_down: bool) -> Option<([f64; 4], Vec<u8>)> {
    let grey = |row: [u8; 3]| [row.map(|n| [n; 3]).concat(), vec![0; 3]].concat();
    let rows = if is_top_down { [grey([1, 2, 3]), grey([4, 5, 6])] } else { [grey([4, 5, 6]), grey([1, 2, 3])] };
    let mut body = bitmap_body(itype, COPY, (3, 2, 24), &[], &rows.concat());
    if is_top_down {
        let height = body.len() - rows.concat().len() - 40 + 8;
        body[height..height + 4].copy_from_slice(&b_i32(-2));
    }
    let (corner, size) = match itype {
        records::EMR_STRETCHDIBITS => (24, 32),
        records::EMR_BITBLT => (36, 24),
        _ => (36, 92),
    };
    for (at, n) in [corner, corner + 4, size, size + 4].into_iter().zip(source) {
        body[at..at + 4].copy_from_slice(&b_i32(n));
    }
    drawn_bitmaps(&[(itype, body)]).pop().map(|(place, rgba)| (place, rgba.chunks_exact(4).map(|pixel| pixel[0]).collect()))
}

/// The rows of a source count from the top, but for a bitmap that `STRETCHDIBITS` has with its
/// lowest row first: from that one.
#[test]
fn only_the_part_of_a_bitmap_that_a_record_names_is_drawn() {
    let pixels = |itype, source, is_top_down| drawn_part(itype, source, is_top_down).expect("a bitmap").1;
    for itype in [records::EMR_BITBLT, records::EMR_STRETCHBLT, records::EMR_ALPHABLEND] {
        for is_top_down in [false, true] {
            assert_eq!(pixels(itype, [1, 0, 2, 1], is_top_down), [2, 3], "itype {itype}");
            assert_eq!(pixels(itype, [0, 1, 2, 1], is_top_down), [4, 5], "itype {itype}");
        }
    }
    let itype = records::EMR_STRETCHDIBITS;
    assert_eq!(pixels(itype, [1, 0, 2, 1], false), [5, 6]);
    assert_eq!(pixels(itype, [0, 1, 2, 1], false), [1, 2]);
    assert_eq!(pixels(itype, [1, 0, 2, 1], true), [2, 3]);
    // The width of the place is not that of the part, and stays.
    assert_eq!(drawn_part(itype, [1, 0, 1, 1], false), Some(([1.0, 5.0, 3.0, 2.0], vec![5])));
    // From the right to the left.
    assert_eq!(pixels(itype, [3, 0, -2, 1], false), [5, 6]);
}

#[test]
fn a_bitmap_covers_the_part_of_its_place_that_it_has_pixels_for() {
    let all = vec![1, 2, 3, 4, 5, 6];
    let stretch = |source| drawn_part(records::EMR_STRETCHBLT, source, false);
    assert_eq!(stretch([-3, 0, 6, 2]), Some(([2.5, 5.0, 1.5, 2.0], all.clone())));
    assert_eq!(stretch([0, 1, 3, 4]), Some(([1.0, 5.0, 3.0, 0.5], vec![4, 5, 6])));
    assert_eq!(drawn_part(records::EMR_STRETCHDIBITS, [0, -2, 3, 4], false), Some(([1.0, 5.0, 3.0, 1.0], all.clone())));
    // However far it goes, only the pixels of the bitmap take memory.
    assert_eq!(stretch([0, 0, i32::MAX, i32::MAX]).expect("a bitmap").1, all);
    let nothing = [[3, 0, 1, 1], [0, 2, 3, 1], [-1, 0, 1, 2], [0, 0, 0, 2], [0, 0, 3, 0], [i32::MIN, i32::MIN, i32::MAX, 1], [i32::MAX; 4], [i32::MIN; 4]];
    for source in nothing {
        assert_eq!(stretch(source), None, "{source:?}");
        assert_eq!(drawn_part(records::EMR_STRETCHDIBITS, source, false), None, "{source:?}");
    }
}

#[test]
fn a_bitmap_at_the_end_of_the_plane_does_no_harm() {
    for itype in [records::EMR_BITBLT, records::EMR_STRETCHDIBITS] {
        let mut body = bitmap_body(itype, COPY, (1, 1, 24), &[], &[9; 4]);
        body[16..20].copy_from_slice(&i32::MAX.to_le_bytes());
        assert_eq!(drawn_bitmaps(&[(itype, body)]).len(), 1);
    }
}

/// The bytes that the records of a picture take.
fn record_bytes(pic: &Metafile) -> usize {
    pic.records.iter().map(|record| size_of::<EmrRecord>() + record.heap_bytes()).sum()
}

/// One bit of a file is four bytes of memory.
#[test]
fn the_bitmaps_of_a_document_take_only_so_much_memory() {
    let itype = records::EMR_BITBLT;
    let one = emf_with(itype, &bitmap_body(itype, COPY, (64, 64, 1), &[0; 8], &[0; 8 * 64]));
    let records = record_bytes(&parse(&one).expect("a picture"));
    let mut left = 64 * 64 * 4 * 2 + 3 * records;
    let has = |left: &mut usize| super::parse(&one, left).expect("a picture").blits.len();
    assert_eq!([has(&mut left), has(&mut left), has(&mut left)], [1, 1, 0]);
    assert_eq!(left, 0);
}

/// A record of eight bytes is over a hundred in memory.
#[test]
fn the_records_of_a_document_take_only_so_much_memory() {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 10, 10)));
    w.record(records::EMR_LINETO, &[b_i32(5), b_i32(5)].concat());
    for _ in 0..1000 {
        w.record(records::EMR_SAVEDC, &[]);
    }
    let emf = w.finish();
    let mut left = 100 * size_of::<EmrRecord>() + 1;
    assert_eq!(super::parse(&emf, &mut left).expect("a picture").records.len(), 100);
    assert_eq!(left, 1);
    assert!(super::parse(&emf, &mut left).is_none(), "nothing of the next one");
}

/// Where the characters of `text` stand that is aligned by `align` to x = 100, with the steps `dx`.
fn placed_text(align: u32, options: u32, text: &str, dx: &[i32]) -> Vec<(String, f64)> {
    let mut body = ext_text_out_w_body(100, 50, text);
    body[44..48].copy_from_slice(&b_u32(options));
    let at = b_u32(8 + body.len() as u32);
    body[64..68].copy_from_slice(&at); // offDx
    body.extend(dx.iter().flat_map(|&d| b_i32(d)));
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 200, 100)));
    w.record(records::EMR_SETTEXTALIGN, &b_u32(align));
    w.record(records::EMR_EXTTEXTOUTW, &body);
    w.record(records::EMR_EOF, &[0u8; 12]);
    let rec = RecordingPainter::default();
    render::paint(&parse(&w.finish()).expect("a picture"), &rec, &FontCache::new(), 0.0, 0.0, 400.0, 200.0).unwrap();
    rec.ops().into_iter().filter_map(|op| if let Op::FillText(text, x, _) = op { Some((text, x)) } else { None }).collect()
}

#[test]
fn a_text_with_steps_is_aligned_as_a_whole() {
    let places = |align| placed_text(align, 0, "abc", &[10, 20, 30]).into_iter().map(|(_, x)| x).collect::<Vec<_>>();
    assert_eq!(places(0), [200.0, 220.0, 260.0]);
    assert_eq!(places(records::TA_CENTER), [140.0, 160.0, 200.0]);
    assert_eq!(places(records::TA_RIGHT), [80.0, 100.0, 140.0]);
    assert_eq!(places(records::TA_RIGHT | records::TA_BASELINE), [80.0, 100.0, 140.0]);
}

/// MS-EMF §2.2.5: a step for each character of the file, which are units of UTF-16, and with
/// `ETO_PDY` a pair, of which the second goes down.
#[test]
fn the_steps_of_a_text_are_those_of_its_units() {
    let placed = |text: &str, x: f64| (text.to_string(), x);
    let after = placed_text(records::TA_RIGHT, 0, "\u{1F4C4}ab", &[10, 0, 20, 30]);
    assert_eq!(after, [placed("\u{1F4C4}", 80.0), placed("a", 100.0), placed("b", 140.0)]);
    let pairs = placed_text(records::TA_RIGHT, records::ETO_PDY, "ab", &[10, 7, 20, 7]);
    assert_eq!(pairs, [placed("a", 140.0), placed("b", 160.0)]);
}

/// A font that is `ih` in the table of a picture, for the characters of `charset`.
fn font_body(ih: u32, face: &str, charset: u8) -> Vec<u8> {
    let mut body = [b_u32(ih), b_i32(20), [0; 4], [0; 4], [0; 4], b_i32(800), [1, 0, 0, charset], [0; 4]].concat();
    body.extend(face.encode_utf16().flat_map(u16::to_le_bytes));
    body.resize(4 + 92, 0);
    body
}

/// A picture with a text in each of `fonts`, the last of which is only made and selected. If the
/// numbers of their character sets are, all of its bytes are ASCII.
pub(crate) fn emf_in_fonts(fonts: &[(&str, u8)]) -> Vec<u8> {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 100, 100)));
    // Without rclFrame, szlDevice and szlMillimeters its bounds are its frame.
    w.buf[24..40].fill(0);
    w.buf[72..88].fill(0);
    let mut text = ext_text_out_w_body(10, 10, "Hi");
    text[20..28].fill(0); // exScale, eyScale
    for (n, (face, charset)) in fonts.iter().enumerate() {
        w.record(records::EMR_EXTCREATEFONTINDIRECTW, &font_body(1, face, *charset));
        w.record(records::EMR_SELECTOBJECT, &b_u32(1));
        if n + 1 < fonts.len() {
            w.record(records::EMR_EXTTEXTOUTW, &text);
        }
        w.record(records::EMR_DELETEOBJECT, &b_u32(1));
    }
    w.record(records::EMR_EOF, &[0u8; 12]);
    w.finish()
}

/// A font with letters 20 units high, whose text is turned by `escapement` tenths of a degree, made
/// and selected as 1.
fn font_in(w: &mut EmfWriter, face: &str, escapement: i32) {
    let mut font = font_body(1, face, 0);
    font[4..8].copy_from_slice(&b_i32(-20));
    font[12..16].copy_from_slice(&b_i32(escapement));
    w.record(records::EMR_EXTCREATEFONTINDIRECTW, &font);
    w.record(records::EMR_SELECTOBJECT, &b_u32(1));
}

/// What is drawn of a picture with `records`, 100 by 100 units large, on 200 by 200 pixels.
fn drawn(records: impl FnOnce(&mut EmfWriter), fonts: &FontCache) -> Vec<Op> {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 100, 100)));
    records(&mut w);
    w.record(records::EMR_EOF, &[0u8; 12]);
    let rec = RecordingPainter::default();
    render::paint(&parse(&w.finish()).expect("a picture"), &rec, fonts, 0.0, 0.0, 200.0, 200.0).unwrap();
    rec.ops()
}

fn texts(ops: &[Op]) -> Vec<(&str, f64, f64)> {
    ops.iter().filter_map(|op| if let Op::FillText(text, x, y) = op { Some((text.as_str(), *x, *y)) } else { None }).collect()
}

#[test]
fn a_line_begins_where_the_last_one_ended() {
    let ops = drawn(|w| {
        w.record(records::EMR_MOVETOEX, &[10, 20].map(b_i32).concat());
        w.record(records::EMR_LINETO, &[30, 20].map(b_i32).concat());
        w.record(records::EMR_SETTEXTCOLOR, &b_u32(0));
        w.record(records::EMR_LINETO, &[30, 40].map(b_i32).concat());
    }, &FontCache::new());
    let path: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::BeginPath | Op::MoveTo(..) | Op::LineTo(..) | Op::Stroke)).collect();
    let line = |from: (f64, f64), to: (f64, f64)| [Op::BeginPath, Op::MoveTo(from.0, from.1), Op::LineTo(to.0, to.1), Op::Stroke];
    assert_eq!(path, [line((20.0, 40.0), (60.0, 40.0)), line((60.0, 40.0), (60.0, 80.0))].iter().flatten().collect::<Vec<_>>());
}

/// The outlines that `ops` draw, as the letters of what goes on in each: a move, a line, a curve or
/// arc, a closed figure, a fill and a stroke.
fn outlines(ops: &[Op]) -> Vec<String> {
    let mut outlines = Vec::new();
    for op in ops {
        let letter = match op {
            Op::BeginPath => {
                outlines.push(String::new());
                continue;
            }
            Op::MoveTo(..) => 'M',
            Op::LineTo(..) => 'L',
            Op::Bezier(..) | Op::Ellipse(..) | Op::Arc(..) => 'C',
            Op::ClosePath => 'z',
            Op::Fill | Op::FillAlternate => 'F',
            Op::Stroke => 'S',
            _ => continue,
        };
        outlines.last_mut().expect("an outline").push(letter);
    }
    outlines
}

/// The records from `BEGINPATH` to `ENDPATH`, with `figures` between them.
fn path_of(w: &mut EmfWriter, figures: impl FnOnce(&mut EmfWriter)) {
    w.record(records::EMR_BEGINPATH, &[]);
    figures(w);
    w.record(records::EMR_ENDPATH, &[]);
}

fn point(w: &mut EmfWriter, itype: u32, x: i32, y: i32) {
    w.record(itype, &[x, y].map(b_i32).concat());
}

/// A letter with a hole, whose lines and curves are one shape. That a brush is made and a line is
/// drawn before it is filled does not change it.
#[test]
fn the_figures_of_a_path_are_one_shape() {
    let ops = drawn(|w| {
        path_of(w, |w| {
            point(w, records::EMR_MOVETOEX, 10, 10);
            point(w, records::EMR_LINETO, 30, 10);
            let curve = [30, 20, 20, 30, 10, 30].map(b_i32).concat();
            w.record(records::EMR_POLYBEZIERTO, &[&[0; 16][..], &b_u32(3), &curve].concat());
            point(w, records::EMR_LINETO, 5, 20);
            w.record(records::EMR_CLOSEFIGURE, &[]);
            point(w, records::EMR_MOVETOEX, 15, 15);
            point(w, records::EMR_LINETO, 20, 15);
            point(w, records::EMR_LINETO, 20, 20);
            w.record(records::EMR_CLOSEFIGURE, &[]);
        });
        w.record(records::EMR_CREATEBRUSHINDIRECT, &[1, 0, 0x0000_00FF, 0].map(b_u32).concat());
        w.record(records::EMR_SELECTOBJECT, &b_u32(1));
        point(w, records::EMR_MOVETOEX, 0, 0);
        point(w, records::EMR_LINETO, 9, 9);
        w.record(records::EMR_FILLPATH, &[0; 16]);
    }, &FontCache::new());
    assert_eq!(outlines(&ops), ["MLS", "MLCLzMLLzF"]);
    assert!(ops.contains(&Op::Bezier(60.0, 40.0, 40.0, 60.0, 20.0, 60.0)) && ops.contains(&Op::FillStyle("#ff0000".into())), "{ops:?}");
}

/// A fill closes the figures, for the line that is drawn with it too.
#[test]
fn a_path_is_drawn_the_way_its_record_says() {
    let path = |itype: u32| {
        let ops = drawn(|w| {
            path_of(w, |w| {
                for x in [0, 50] {
                    point(w, records::EMR_MOVETOEX, x, 0);
                    point(w, records::EMR_LINETO, x + 9, 0);
                    point(w, records::EMR_LINETO, x, 9);
                }
            });
            // The path is gone after the first.
            w.record(itype, &[0; 16]);
            w.record(itype, &[0; 16]);
        }, &FontCache::new());
        outlines(&ops)[0].clone()
    };
    let shown = [records::EMR_FILLPATH, records::EMR_STROKEPATH, records::EMR_STROKEANDFILLPATH].map(path);
    assert_eq!(shown, ["MLLzMLLzF", "MLLMLLS", "MLLzMLLzFS"]);
}

#[test]
fn any_shape_can_be_a_figure_of_a_path() {
    let ops = drawn(|w| {
        let sides = [10, 10, 50, 30].map(b_i32).concat();
        path_of(w, |w| {
            w.record(records::EMR_RECTANGLE, &sides);
            w.record(records::EMR_ELLIPSE, &sides);
            w.record(records::EMR_ROUNDRECT, &[sides.clone(), [8, 8].map(b_i32).concat()].concat());
        });
        w.record(records::EMR_STROKEPATH, &[0; 16]);
        w.record(records::EMR_RECTANGLE, &sides);
        // An aborted path is not drawn, and neither is one that no record draws.
        w.record(records::EMR_BEGINPATH, &[]);
        w.record(records::EMR_RECTANGLE, &sides);
        w.record(records::EMR_ABORTPATH, &[]);
        w.record(records::EMR_ELLIPSE, &sides);
    }, &FontCache::new());
    assert_eq!(outlines(&ops), ["MLLLzMCMCCCCzS", "MLLLzFS", "MCFS"]);
}

/// Programs draw a white ground so.
#[test]
fn an_opaque_text_without_characters_fills_its_rectangle() {
    let ops = drawn(|w| {
        let mut body = ext_text_out_w_body(0, 0, "");
        body[44..48].copy_from_slice(&b_u32(records::ETO_OPAQUE));
        body[48..64].copy_from_slice(&[10, 20, 30, 60].map(b_i32).concat());
        w.record(records::EMR_SETBKCOLOR, &b_u32(0x0000_00FF));
        w.record(records::EMR_EXTTEXTOUTW, &body);
    }, &FontCache::new());
    assert_eq!(ops, [Op::FillStyle("#ff0000".into()), Op::FillRect(20.0, 40.0, 40.0, 80.0)]);
}

#[test]
fn a_turned_text_goes_along_its_own_line() {
    let ops = drawn(|w| {
        font_in(w, "Arial", 900);
        w.record(records::EMR_SETTEXTALIGN, &b_u32(records::TA_CENTER | records::TA_BASELINE));
        w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(10, 50, "up"));
    }, &FontCache::new());
    let transforms: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::Transform(..))).collect();
    let [moved, scaled, turned] = [([20.0, 100.0], [1.0; 2], 0.0), ([0.0; 2], [1.0; 2], 0.0), ([0.0; 2], [1.0; 2], -90.0)].map(|(by, to, turn)| Op::Transform(by, to, turn));
    assert_eq!(transforms, [&moved, &scaled, &turned]);
    assert_eq!(texts(&ops), [("up", -10.0, 0.0)]);
}

/// Letters that keep their width would run into each other in a picture that is made narrower.
#[test]
fn the_letters_of_a_picture_are_as_narrow_as_its_place() {
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 100, 100)));
    font_in(&mut w, "Arial", 0);
    w.record(records::EMR_SETTEXTALIGN, &b_u32(records::TA_RIGHT | records::TA_BASELINE));
    let mut body = ext_text_out_w_body(50, 50, "ab");
    let at = b_u32(8 + body.len() as u32);
    body[64..68].copy_from_slice(&at); // offDx
    body.extend([8, 12].map(b_i32).concat());
    w.record(records::EMR_EXTTEXTOUTW, &body);
    w.record(records::EMR_EOF, &[0u8; 12]);
    let rec = RecordingPainter::default();
    render::paint(&parse(&w.finish()).expect("a picture"), &rec, &FontCache::new(), 0.0, 0.0, 100.0, 200.0).unwrap();
    let ops = rec.ops();
    assert!(ops.contains(&Op::Transform([50.0, 100.0], [1.0; 2], 0.0)) && ops.contains(&Op::Transform([0.0; 2], [0.5, 1.0], 0.0)), "{ops:?}");
    assert!(ops.iter().any(|op| matches!(op, Op::Font(font) if font.contains("40px"))), "{ops:?}");
    assert_eq!(texts(&ops), [("a", -40.0, 0.0), ("b", -24.0, 0.0)]);
}

#[test]
fn a_text_goes_on_where_the_last_one_ended() {
    let at = |align: u32, escapement: i32| {
        let ops = drawn(|w| {
            font_in(w, "Arial", escapement);
            w.record(records::EMR_SETTEXTALIGN, &b_u32(align | records::TA_UPDATECP | records::TA_BASELINE));
            w.record(records::EMR_MOVETOEX, &[50, 60].map(b_i32).concat());
            // Where they say that they stand does not count.
            w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(1, 2, "ab"));
            w.record(records::EMR_LINETO, &[0, 0].map(b_i32).concat());
        }, &FontCache::new());
        ops.iter().find_map(|op| if let Op::MoveTo(x, y) = op { Some((*x, *y)) } else { None }).expect("where the line begins")
    };
    assert_eq!(at(0, 0), (120.0, 120.0));
    assert_eq!(at(records::TA_RIGHT, 0), (80.0, 120.0));
    assert_eq!(at(records::TA_CENTER, 0), (100.0, 120.0));
    assert_eq!(at(0, 900), (100.0, 100.0), "upwards");
}

/// "t" is a Greek letter in Symbol, and "\u{F0B1}" stands for its character 0xB1.
#[test]
fn a_text_in_a_symbol_font_has_the_characters_of_that_font() {
    let picture = |w: &mut EmfWriter| {
        font_in(w, "Symbol", 0);
        w.record(records::EMR_SETTEXTALIGN, &b_u32(records::TA_BASELINE));
        w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(0, 0, "t\u{F0B1}"));
    };
    let ops = drawn(picture, &FontCache::new());
    assert_eq!(texts(&ops).iter().map(|(text, ..)| *text).collect::<String>(), "τ±");
    assert!(ops.iter().all(|op| !matches!(op, Op::Font(font) if font.contains("Symbol"))), "{ops:?}");
    let mut w = EmfWriter::new();
    w.record(records::EMR_HEADER, &header_body((0, 0, 100, 100)));
    picture(&mut w);
    w.record(records::EMR_EOF, &[0u8; 12]);
    let fonts = parse(&w.finish()).expect("a picture").text_fonts();
    assert!(!fonts.is_empty() && fonts.iter().all(|font| font.face != "Symbol"), "{fonts:?}");
}

/// Signs of the two fonts that only the equation editor has: brackets with a letter, dots and a
/// hat, whose size is not that of their text.
#[test]
fn an_equation_has_its_brackets_and_dots() {
    let signs = |face: &str, text: &str| {
        let ops = drawn(|w| {
            font_in(w, face, 0);
            w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(0, 0, text));
        }, &FontCache::new());
        let sizes: Vec<String> = ops.iter().filter_map(|op| if let Op::Font(font) = op { font.split("px").next().map(str::to_owned) } else { None }).collect();
        (texts(&ops).iter().map(|(text, ..)| *text).collect::<String>(), sizes)
    };
    assert_eq!(signs("Fences", "afLN"), ("()⎡⎣".into(), ["italic bold 32", "italic bold 20", "italic bold 32", "italic bold 20"].map(String::from).to_vec()));
    assert_eq!(signs("MT Extra", "$KM").0, "ˆ…⋮");
    assert_eq!(signs("MT Symbol", "a").0, "α");
    assert_eq!(signs("Arial", "a$K").0, "a$K");
}

/// The text of a text box ends at the box.
#[test]
fn a_text_is_cut_off_at_its_rectangle_if_it_asks_for_that() {
    let clips = |options: u32| {
        let mut body = ext_text_out_w_body(0, 0, "long");
        body[44..48].copy_from_slice(&b_u32(options));
        body[48..64].copy_from_slice(&[10, 20, 30, 60].map(b_i32).concat());
        let ops = drawn(|w| {
            w.record(records::EMR_EXTTEXTOUTW, &body);
        }, &FontCache::new());
        let at = |of: &Op| ops.iter().position(|op| op == of);
        let is_open = at(&Op::Clip) < at(&Op::FillText("long".into(), 0.0, 0.0)) && at(&Op::Restore) == Some(ops.len() - 1);
        (at(&Op::Rect(20.0, 40.0, 40.0, 80.0)).is_some() && is_open, ops.contains(&Op::Clip))
    };
    assert_eq!(clips(records::ETO_CLIPPED), (true, true));
    assert_eq!(clips(0), (false, false));
}

/// The top of a line is the ascent of the font above its letters' foot, and its bottom the
/// descent below it.
#[test]
fn a_text_stands_on_the_line_that_its_font_gives_it() {
    let mut fonts = FontCache::new();
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Carlito-Regular.ttf")).expect("a font");
    fonts.insert("Carlito", bytes, 400, false).expect("a font");
    let foot = |align: u32| {
        let ops = drawn(|w| {
            font_in(w, "Carlito", 0);
            w.record(records::EMR_SETTEXTALIGN, &b_u32(align));
            w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(0, 50, "a"));
        }, &fonts);
        texts(&ops)[0].2
    };
    // 1950 and 550 of the font's 2048 units, its letters being 40 pixels high.
    let expected = [100.0 + 40.0 * 1950.0 / 2048.0, 100.0, 100.0 - 40.0 * 550.0 / 2048.0];
    assert_eq!([foot(0), foot(records::TA_BASELINE), foot(records::TA_BOTTOM)], expected);
}

/// A height above zero is that of the line, and one below it that of the letters.
#[test]
fn the_height_of_a_font_is_that_of_its_line_or_its_letters() {
    let mut fonts = FontCache::new();
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Carlito-Regular.ttf")).expect("a font");
    fonts.insert("Carlito", bytes, 400, false).expect("a font");
    let size = |height: i32| {
        let ops = drawn(|w| {
            let mut font = font_body(1, "Carlito", 0);
            font[4..8].copy_from_slice(&b_i32(height));
            w.record(records::EMR_EXTCREATEFONTINDIRECTW, &font);
            w.record(records::EMR_SELECTOBJECT, &b_u32(1));
            w.record(records::EMR_EXTTEXTOUTW, &ext_text_out_w_body(0, 50, "a"));
        }, &fonts);
        let font = ops.iter().find_map(|op| if let Op::Font(font) = op { Some(font.clone()) } else { None }).expect("a font");
        font.split(' ').find_map(|part| part.strip_suffix("px")?.parse::<f64>().ok()).expect("a size")
    };
    // A line of the font is 2500 of its 2048 units high.
    assert_eq!([size(-25), size(25)], [50.0, 50.0 * 2048.0 / 2500.0]);
}

/// Each clip narrows the one before, one on a region takes its place, and a restored state has
/// its own again.
#[test]
fn what_is_drawn_into_is_part_of_the_state() {
    let rect = |sides: [i32; 4]| sides.map(b_i32).concat();
    let region = |bounds: [i32; 4]| [[48, 5, 32, 1, 1, 16].map(b_i32).concat(), rect(bounds), rect(bounds)].concat();
    let ops = drawn(|w| {
        let mut draw = |itype: u32, body: &[u8]| {
            w.record(itype, body);
            w.record(records::EMR_RECTANGLE, &rect([0, 0, 1, 1]));
        };
        draw(records::EMR_INTERSECTCLIPRECT, &rect([10, 10, 50, 50]));
        draw(records::EMR_SAVEDC, &[]);
        draw(records::EMR_INTERSECTCLIPRECT, &rect([20, 0, 90, 30]));
        draw(records::EMR_EXTSELECTCLIPRGN, &region([60, 60, 80, 80]));
        draw(records::EMR_INTERSECTCLIPRECT, &rect([0, 0, 10, 10]));
        draw(records::EMR_EXTSELECTCLIPRGN, &[0, 5].map(b_i32).concat());
        draw(records::EMR_RESTOREDC, &b_i32(-1));
    }, &FontCache::new());
    let (mut open, mut clips) = (0, Vec::new());
    for op in &ops {
        match op {
            Op::Save => open += 1,
            Op::Restore => open -= 1,
            Op::Rect(x, y, w, h) => clips.push([*x, *y, *w, *h]),
            Op::FillAlternate if open == 0 => clips.push([0.0; 4]),
            _ => {}
        }
        assert!((0..=1).contains(&open));
    }
    let first = [20.0, 20.0, 80.0, 80.0];
    assert_eq!(clips, [first, [40.0, 20.0, 60.0, 40.0], [120.0, 120.0, 40.0, 40.0], [120.0, 120.0, 0.0, 0.0], [0.0; 4], first]);
    assert_eq!(open, 0);
}

#[test]
fn a_shape_is_filled_the_way_the_state_says() {
    let fill = |mode: Option<u32>| {
        let ops = drawn(|w| {
            if let Some(mode) = mode {
                w.record(records::EMR_SETPOLYFILLMODE, &b_u32(mode));
            }
            w.record(records::EMR_RECTANGLE, &[1, 1, 9, 9].map(b_i32).concat());
        }, &FontCache::new());
        ops.into_iter().find(|op| matches!(op, Op::Fill | Op::FillAlternate))
    };
    assert_eq!([fill(None), fill(Some(1)), fill(Some(2))], [Some(Op::FillAlternate), Some(Op::FillAlternate), Some(Op::Fill)]);
}

#[test]
fn a_part_of_an_ellipse_goes_against_the_clock() {
    // From the top to the left of an ellipse twice as wide as high.
    let body = [10, 10, 50, 30, 30, 0, 0, 20].map(b_i32).concat();
    let part = |itype: u32| {
        let ops = drawn(|w| w.record(itype, &body), &FontCache::new());
        let Some(Op::Arc(of, from, to)) = ops.iter().find(|op| matches!(op, Op::Arc(..))) else { panic!("{ops:?}") };
        assert_eq!(*of, [60.0, 40.0, 40.0, 20.0]);
        assert_eq!([from.to_degrees(), to.to_degrees()], [-90.0, 180.0]);
        [Op::MoveTo(60.0, 40.0), Op::ClosePath, Op::FillAlternate].map(|op| ops.contains(&op))
    };
    assert_eq!(part(records::EMR_ARC), [false, false, false]);
    assert_eq!(part(records::EMR_CHORD), [false, true, true]);
    assert_eq!(part(records::EMR_PIE), [true, true, true]);
}

#[test]
fn a_rectangle_has_round_corners() {
    let ops = drawn(|w| w.record(records::EMR_ROUNDRECT, &[10, 10, 50, 30, 8, 200].map(b_i32).concat()), &FontCache::new());
    let corners: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::Ellipse(..))).collect();
    // No corner is higher than half of the rectangle.
    let corner = |x, y| Op::Ellipse(x, y, 8.0, 20.0);
    assert_eq!(corners, [&corner(28.0, 40.0), &corner(92.0, 40.0), &corner(92.0, 40.0), &corner(28.0, 40.0)]);
}

#[test]
fn a_point_is_one_unit_large() {
    let ops = drawn(|w| w.record(records::EMR_SETPIXELV, &[b_i32(5), b_i32(6), b_u32(0x0000_FF00)].concat()), &FontCache::new());
    assert_eq!(ops, [Op::FillStyle("#00ff00".into()), Op::FillRect(10.0, 12.0, 2.0, 2.0)]);
}

/// The browser takes the first of the names that it has.
#[test]
fn a_text_has_the_font_of_the_file_or_the_loaded_one_for_it() {
    let mut fonts = FontCache::new();
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/test-fonts/Carlito-Regular.ttf")).expect("a font");
    fonts.insert("Carlito", bytes, 400, false).expect("a font");
    fonts.add_alias("Calibri", "Carlito");
    let pic = parse(&emf_in_fonts(&[("Calibri", 0), ("Unknown", 0), ("", 0), ("System", 0)])).expect("a picture");
    let rec = RecordingPainter::default();
    render::paint(&pic, &rec, &fonts, 0.0, 0.0, 100.0, 100.0).unwrap();
    let set: Vec<String> = rec.ops().into_iter().filter_map(|op| if let Op::Font(font) = op { Some(font) } else { None }).collect();
    // The lines are 20 units high, and the letters 2048 parts of 2500 of that.
    let after = |faces: &str| format!("italic bold 16.384px {faces}sans-serif");
    assert_eq!(set, [after("\"Calibri\", \"carlito\", "), after("\"Unknown\", \"carlito\", "), after("")]);
}

/// Each kept state is hundreds of bytes for a record of eight.
#[test]
fn only_so_many_states_of_a_picture_are_kept() {
    let mut dcs = dc::DcStack::new(super::transform::MapState::default());
    dcs.dc.font.face = "outer".into();
    dcs.save();
    dcs.dc.font.face = "inner".into();
    for _ in 0..100_000 {
        dcs.save();
    }
    assert!(dcs.stack.len() < 10_000);
    dcs.restore(i32::MIN);
    assert_eq!((dcs.dc.font.face.as_str(), dcs.stack.len()), ("outer", 0));
}
