//! Walk an [`EmfPicture`]'s records against a live [`DcStack`], compose the
//! per-primitive matrix, and emit `Painter` calls. All geometry is transformed
//! in Rust before it reaches the `Painter` (see [`super::transform`]).

use std::f64::consts::{FRAC_PI_2, TAU};

use wasm_bindgen::JsValue;

use crate::engine::fonts::FontCache;
use crate::engine::paint::Painter;
use crate::engine::transform::Mat;

use super::dc::{sides, Dc, DcStack};
use super::records::{pen_dash, Arc, BlitHeader, EmrRecord, PointL, RectL, BS_NULL, PS_NULL, PS_STYLE_MASK};
use super::EmfPicture;

/// Raster ops used for DIB-less BITBLT floods (MS-WMF ternary rasterops).
const ROP_BLACKNESS: u32 = 0x0000_0042;
const ROP_WHITENESS: u32 = 0x00FF_0062;
const ROP_PATCOPY: u32 = 0x00F0_0021;

/// Paint `pic` into the inline destination rect `(dx,dy,dw,dh)` in page px, its text with the
/// loaded `fonts`.
pub(crate) fn paint(
    pic: &EmfPicture,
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
    // What `p` is clipped to, for which it has one saved state.
    let mut clip = None;

    for rec in &pic.records {
        // A run of MOVETO/LINETO accumulates; ANY other op flushes its stroke.
        if pending_stroke && !matches!(rec, EmrRecord::MoveToEx(_) | EmrRecord::LineTo(_)) {
            stroke(p, &dcs.dc, &composed(&place, &dcs));
            pending_stroke = false;
        }
        if dcs.follow(rec) {
            if pending_stroke {
                start_at(p, &composed(&place, &dcs), dcs.dc.cur_pt);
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
                    start_at(p, &m, dc.cur_pt);
                    pending_stroke = true;
                }
                line_to(p, &m, to);
                dc.cur_pt = *to;
            }

            EmrRecord::Poly { points, close, from_cur } => {
                let Some((first, rest)) = points.split_first() else { continue };
                p.begin_path();
                let rest = if *from_cur { points } else { rest };
                path(p, &m, if *from_cur { dc.cur_pt } else { *first }, rest, *close);
                draw(p, dc, &m, *close);
                dc.cur_pt = *points.last().unwrap_or(first);
            }
            EmrRecord::PolyPoly { polys, close } => {
                p.begin_path();
                for (first, rest) in polys.iter().filter_map(|points| points.split_first()) {
                    path(p, &m, *first, rest, *close);
                }
                draw(p, dc, &m, *close);
            }
            EmrRecord::Bezier { points, from_cur } => {
                let (start, rest) = if *from_cur { (dc.cur_pt, &points[..]) } else {
                    let Some((first, rest)) = points.split_first() else { continue };
                    (*first, rest)
                };
                p.begin_path();
                start_at(p, &m, start);
                for curve in rest.chunks_exact(3) {
                    let [c1, c2, end] = [0, 1, 2].map(|n| m.apply(curve[n].x.into(), curve[n].y.into()));
                    p.bezier_curve_to(c1.0, c1.1, c2.0, c2.1, end.0, end.1);
                }
                draw(p, dc, &m, false);
                if let Some(last) = points.last() {
                    dc.cur_pt = *last;
                }
            }

            EmrRecord::Rectangle(r) => {
                let [a, b, c, d] = [(r.left, r.top), (r.right, r.top), (r.right, r.bottom), (r.left, r.bottom)].map(|(x, y)| PointL { x, y });
                p.begin_path();
                // Each corner is mapped, so that rotation and shear are honoured.
                path(p, &m, a, &[b, c, d], true);
                draw(p, dc, &m, true);
            }
            EmrRecord::Ellipse(r) => {
                let (x, y, rx, ry) = ellipse(&m, r);
                p.begin_path();
                p.ellipse_with_anticlockwise(x, y, rx, ry, 0.0, 0.0, TAU, false)?;
                draw(p, dc, &m, true);
            }
            EmrRecord::RoundRect(r, width, height) => {
                let [left, top, right, bottom] = sides(&m, r);
                let (.., rx, ry) = ellipse(&m, &RectL { left: 0, top: 0, right: *width, bottom: *height });
                let (rx, ry) = (rx.min((right - left) / 2.0), ry.min((bottom - top) / 2.0));
                p.begin_path();
                for (n, x, y) in [(2.0, left + rx, top + ry), (3.0, right - rx, top + ry), (0.0, right - rx, bottom - ry), (1.0, left + rx, bottom - ry)] {
                    p.ellipse_with_anticlockwise(x, y, rx, ry, 0.0, n * FRAC_PI_2, (n + 1.0) * FRAC_PI_2, false)?;
                }
                p.close_path();
                draw(p, dc, &m, true);
            }
            EmrRecord::Arc { of, from, to, shape } => {
                let (x, y, rx, ry) = ellipse(&m, of);
                let angle = |of: &PointL| {
                    let at = m.apply(of.x.into(), of.y.into());
                    ((at.1 - y) * rx).atan2((at.0 - x) * ry)
                };
                let (from, to) = (angle(from), angle(to));
                p.begin_path();
                if *shape == Arc::Pie {
                    p.move_to(x, y);
                }
                // Two rays that are one are all of the ellipse.
                p.ellipse_with_anticlockwise(x, y, rx, ry, 0.0, from, if from == to { to - TAU } else { to }, true)?;
                if *shape != Arc::Open {
                    p.close_path();
                }
                draw(p, dc, &m, *shape != Arc::Open);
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

fn start_at(p: &dyn Painter, m: &Mat, at: PointL) {
    let (x, y) = m.apply(at.x.into(), at.y.into());
    p.move_to(x, y);
}

fn line_to(p: &dyn Painter, m: &Mat, to: &PointL) {
    let (x, y) = m.apply(to.x.into(), to.y.into());
    p.line_to(x, y);
}

/// Adds the lines from `start` through `points` to the path of `p`.
fn path(p: &dyn Painter, m: &Mat, start: PointL, points: &[PointL], close: bool) {
    start_at(p, m, start);
    for to in points {
        line_to(p, m, to);
    }
    if close {
        p.close_path();
    }
}

/// The middle and the two radii of the ellipse in `r`. Declared: one that the world turns has its
/// axes along those of the page.
fn ellipse(m: &Mat, r: &RectL) -> (f64, f64, f64, f64) {
    let [left, top, right, bottom] = sides(m, r);
    ((left + right) / 2.0, (top + bottom) / 2.0, (right - left) / 2.0, (bottom - top) / 2.0)
}

/// Draws the path of `p`: with the brush if it `is_closed`, and then with the pen.
fn draw(p: &dyn Painter, dc: &Dc, m: &Mat, is_closed: bool) {
    if is_closed && dc.brush.style != BS_NULL {
        p.set_fill_style_str(&dc.brush.color);
        if dc.is_alternate {
            p.fill_alternate();
        } else {
            p.fill();
        }
    }
    stroke(p, dc, m);
}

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
    pic: &EmfPicture,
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
