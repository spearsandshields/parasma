//! Walk a [`Metafile`]'s records against a live [`DcStack`], compose the
//! per-primitive matrix, and emit `Painter` calls. All geometry is transformed
//! in Rust before it reaches the `Painter` (see [`super::transform`]).

use std::f64::consts::{FRAC_PI_2, TAU};

use wasm_bindgen::JsValue;

use crate::engine::fonts::FontCache;
use crate::engine::paint::Painter;
use crate::engine::transform::Mat;

use super::dc::{sides, Dc, DcStack};
use super::records::{pen_dash, Arc, BlitHeader, EmrRecord, PointL, RectL, BS_NULL, PS_NULL, PS_STYLE_MASK};
use super::Metafile;

/// Raster ops used for DIB-less BITBLT floods (MS-WMF ternary rasterops).
const ROP_BLACKNESS: u32 = 0x0000_0042;
const ROP_WHITENESS: u32 = 0x00FF_0062;
const ROP_PATCOPY: u32 = 0x00F0_0021;

/// Paint `pic` into the inline destination rect `(dx,dy,dw,dh)` in page px, its text with the
/// loaded `fonts`.
pub(crate) fn paint(
    pic: &Metafile,
    p: &dyn Painter,
    fonts: &FontCache,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> Result<(), JsValue> {
    let place = super::transform::placement(pic.frame, (dx, dy, dw, dh));

    let mut dcs = DcStack::new(pic.map);
    // Whether an accumulated MOVETO/LINETO polyline is awaiting its stroke.
    let mut pending_stroke = false;
    let mut pen = Pen::new(p, false);
    // The shapes of the path of the picture, and whether more are added to it and not drawn. The
    // points stay in their records, as a path can have all those of the picture.
    let (mut path, mut is_in_path) = (Vec::new(), false);
    // What `p` is clipped to, for which it has one saved state.
    let mut clip = None;

    for rec in &pic.records {
        // A run of MOVETO/LINETO accumulates; ANY other op flushes its stroke.
        if pending_stroke && !matches!(rec, EmrRecord::MoveToEx(_) | EmrRecord::LineTo(_)) {
            stroke(p, &dcs.dc, &composed(&place, &dcs));
            pending_stroke = false;
        }
        if is_in_path && rec.is_figure() {
            path.push((rec, composed(&place, &dcs), dcs.dc.cur_pt));
            dcs.dc.cur_pt = rec.end().unwrap_or(dcs.dc.cur_pt);
            continue;
        }
        if dcs.follow(rec) {
            if pending_stroke {
                pen.trace(rec, &composed(&place, &dcs), dcs.dc.cur_pt)?;
            }
            continue;
        }
        if clip != dcs.dc.clip {
            if clip.is_some() {
                p.restore();
            }
            clip = dcs.dc.clip;
            if let Some([left, top, right, bottom]) = clip {
                let ((left, top), (right, bottom)) = (place.apply(left, top), place.apply(right, bottom));
                p.save();
                p.begin_path();
                p.rect(left, top, right - left, bottom - top);
                p.clip();
            }
        }

        let m = composed(&place, &dcs);
        let dc = &mut dcs.dc;
        match rec {
            EmrRecord::LineTo(to) => {
                if !pending_stroke {
                    p.begin_path();
                    pen = Pen::new(p, false);
                    pending_stroke = true;
                }
                pen.trace(rec, &m, dc.cur_pt)?;
                dc.cur_pt = *to;
            }

            EmrRecord::BeginPath => (path, is_in_path) = (Vec::new(), true),
            EmrRecord::EndPath => is_in_path = false,
            EmrRecord::DrawPath { is_filled, has_line } => {
                p.begin_path();
                let mut pen = Pen::new(p, *is_filled);
                for (figure, m, from) in std::mem::take(&mut path) {
                    pen.trace(figure, &m, from)?;
                }
                pen.leave();
                if *is_filled {
                    fill(p, dc);
                }
                if *has_line {
                    stroke(p, dc, &m);
                }
            }

            figure if figure.is_figure() => {
                p.begin_path();
                Pen::new(p, false).trace(figure, &m, dc.cur_pt)?;
                if figure.is_filled() {
                    fill(p, dc);
                }
                stroke(p, dc, &m);
                dc.cur_pt = figure.end().unwrap_or(dc.cur_pt);
            }

            EmrRecord::Pixel(at, color) => {
                let [left, top, right, bottom] = sides(&m, &RectL { left: at.x, top: at.y, right: at.x.saturating_add(1), bottom: at.y.saturating_add(1) });
                p.set_fill_style_str(color);
                p.fill_rect(left, top, (right - left).max(1.0), (bottom - top).max(1.0));
            }

            EmrRecord::ExtTextOut(t) => super::text::paint(p, fonts, dc, &m, place.a / place.d, t)?,

            EmrRecord::Blit(hdr) => paint_blit(p, pic, dc, &m, hdr)?,

            _ => {}
        }
    }

    if pending_stroke {
        stroke(p, &dcs.dc, &composed(&place, &dcs));
    }
    if clip.is_some() {
        p.restore();
    }
    Ok(())
}

fn composed(place: &Mat, dcs: &DcStack) -> Mat {
    // p_page = M_place · M_map · M_world · p_logical
    place.compose(&dcs.dc.map.matrix()).compose(&dcs.dc.world)
}

/// Traces shapes into the path of a painter.
struct Pen<'a> {
    p: &'a dyn Painter,
    /// Where a line can go on in the figure that is open.
    end: Option<(f64, f64)>,
    /// Whether a figure is closed when the pen leaves it.
    closes: bool,
}

impl<'a> Pen<'a> {
    fn new(p: &'a dyn Painter, closes: bool) -> Self {
        Pen { p, end: None, closes }
    }

    fn leave(&mut self) {
        if self.end.take().is_some() && self.closes {
            self.p.close_path();
        }
    }

    fn move_to(&mut self, at: (f64, f64)) {
        self.leave();
        self.p.move_to(at.0, at.1);
        self.end = Some(at);
    }

    fn go_on(&mut self, from: (f64, f64)) {
        if self.end != Some(from) {
            self.move_to(from);
        }
    }

    fn line_to(&mut self, to: (f64, f64)) {
        self.p.line_to(to.0, to.1);
        self.end = Some(to);
    }

    fn close(&mut self) {
        self.p.close_path();
        self.end = None;
    }

    /// Adds the shape of `figure`, which `m` maps. `from` is the current point before it.
    fn trace(&mut self, figure: &EmrRecord, m: &Mat, from: PointL) -> Result<(), JsValue> {
        let on_page = |at: &PointL| m.apply(at.x.into(), at.y.into());
        match figure {
            EmrRecord::MoveToEx(to) => self.move_to(on_page(to)),
            EmrRecord::LineTo(to) => {
                self.go_on(on_page(&from));
                self.line_to(on_page(to));
            }
            EmrRecord::CloseFigure => self.close(),
            EmrRecord::Poly { points, close, from_cur } => {
                if *from_cur {
                    self.go_on(on_page(&from));
                }
                self.lines(points.iter().map(on_page), !from_cur, *close);
            }
            EmrRecord::PolyPoly { polys, close } => {
                for points in polys {
                    self.lines(points.iter().map(on_page), true, *close);
                }
            }
            EmrRecord::Bezier { points, from_cur } => {
                let curves = if *from_cur {
                    self.go_on(on_page(&from));
                    &points[..]
                } else {
                    let Some((first, rest)) = points.split_first() else { return Ok(()) };
                    self.move_to(on_page(first));
                    rest
                };
                for curve in curves.chunks_exact(3) {
                    let [c1, c2, end] = [0, 1, 2].map(|n| on_page(&curve[n]));
                    self.p.bezier_curve_to(c1.0, c1.1, c2.0, c2.1, end.0, end.1);
                    self.end = Some(end);
                }
            }

            EmrRecord::Rectangle(r) => {
                // Each corner is mapped, so that rotation and shear are honoured.
                let corners = [(r.left, r.top), (r.right, r.top), (r.right, r.bottom), (r.left, r.bottom)];
                self.lines(corners.into_iter().map(|(x, y)| on_page(&PointL { x, y })), true, true);
            }
            EmrRecord::Ellipse(r) => {
                let (x, y, rx, ry) = ellipse(m, r);
                self.move_to((x + rx, y));
                self.p.ellipse_with_anticlockwise(x, y, rx, ry, 0.0, 0.0, TAU, false)?;
            }
            EmrRecord::RoundRect(r, width, height) => {
                let [left, top, right, bottom] = sides(m, r);
                let (.., rx, ry) = ellipse(m, &RectL { left: 0, top: 0, right: *width, bottom: *height });
                let (rx, ry) = (rx.min((right - left) / 2.0), ry.min((bottom - top) / 2.0));
                self.move_to((left, top + ry));
                for (n, x, y) in [(2.0, left + rx, top + ry), (3.0, right - rx, top + ry), (0.0, right - rx, bottom - ry), (1.0, left + rx, bottom - ry)] {
                    self.p.ellipse_with_anticlockwise(x, y, rx, ry, 0.0, n * FRAC_PI_2, (n + 1.0) * FRAC_PI_2, false)?;
                }
                self.close();
            }
            EmrRecord::Arc { of, from, to, shape } => {
                let (x, y, rx, ry) = ellipse(m, of);
                let angle = |of: &PointL| {
                    let at = on_page(of);
                    ((at.1 - y) * rx).atan2((at.0 - x) * ry)
                };
                let (from, to) = (angle(from), angle(to));
                let at = |angle: f64| (x + rx * angle.cos(), y + ry * angle.sin());
                self.move_to(if *shape == Arc::Pie { (x, y) } else { at(from) });
                // Two rays that are one are all of the ellipse.
                self.p.ellipse_with_anticlockwise(x, y, rx, ry, 0.0, from, if from == to { to - TAU } else { to }, true)?;
                self.end = Some(at(to));
                if *shape != Arc::Open {
                    self.close();
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Adds the lines through `points`, the first of which begins a figure if it `is_start`.
    fn lines(&mut self, mut points: impl Iterator<Item = (f64, f64)>, is_start: bool, close: bool) {
        let Some(first) = points.next() else { return };
        if is_start {
            self.move_to(first);
        } else {
            self.line_to(first);
        }
        for to in points {
            self.line_to(to);
        }
        if close {
            self.close();
        }
    }
}

/// The middle and the two radii of the ellipse in `r`. Declared: one that the world turns has its
/// axes along those of the page.
fn ellipse(m: &Mat, r: &RectL) -> (f64, f64, f64, f64) {
    let [left, top, right, bottom] = sides(m, r);
    ((left + right) / 2.0, (top + bottom) / 2.0, (right - left) / 2.0, (bottom - top) / 2.0)
}

/// Fills the path of `p` with the brush.
fn fill(p: &dyn Painter, dc: &Dc) {
    if dc.brush.style == BS_NULL {
        return;
    }
    p.set_fill_style_str(&dc.brush.color);
    if dc.is_alternate {
        p.fill_alternate();
    } else {
        p.fill();
    }
}

/// Draws the line of the pen along the path of `p`.
fn stroke(p: &dyn Painter, dc: &Dc, m: &Mat) {
    let pen = &dc.pen;
    if pen.style & PS_STYLE_MASK == PS_NULL {
        return;
    }
    let width = (f64::from(pen.width.max(0)) * m.uniform_scale()).max(1.0);
    p.set_stroke_style_str(&pen.color);
    p.set_line_width(width);
    let dash = pen_dash(pen.style, width);
    if dash.is_empty() {
        p.clear_line_dash();
    } else {
        p.set_line_dash(&dash);
    }
    p.stroke();
    p.clear_line_dash();
}

fn paint_blit(
    p: &dyn Painter,
    pic: &Metafile,
    dc: &Dc,
    m: &Mat,
    hdr: &BlitHeader,
) -> Result<(), JsValue> {
    // DIB blits use only the translate+scale part (axis-aligned placement); a
    // rotated/sheared world transform degrades to the axis-aligned bbox.
    let [x, y, right, bottom] = sides(m, &hdr.dest);
    let (w, h) = (right - x, bottom - y);

    if let Some(idx) = hdr.blit {
        let key = format!("emf:{}:{}", pic.rel, idx);
        let [left, top, part_w, part_h] = hdr.part;
        p.draw_image(&key, x + left * w, y + top * h, part_w * w, part_h * h)?;
        return Ok(());
    }

    // DIB-less raster-op flood.
    match hdr.rop {
        ROP_BLACKNESS => {
            p.set_fill_style_str("#000000");
            p.fill_rect(x, y, w, h);
        }
        ROP_WHITENESS => {
            p.set_fill_style_str("#ffffff");
            p.fill_rect(x, y, w, h);
        }
        ROP_PATCOPY if dc.brush.style != BS_NULL => {
            p.set_fill_style_str(&dc.brush.color);
            p.fill_rect(x, y, w, h);
        }
        _ => {}
    }
    Ok(())
}
