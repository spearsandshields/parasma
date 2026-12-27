//! The EMF playback device context — the full GDI graphics state, cloned onto a
//! stack for SAVEDC/RESTOREDC, plus the object table for CREATE*/SELECTOBJECT.

use super::records::{
    EmrRecord, LogBrush, LogFont, LogPen, PointL, RectL, ALTERNATE, BLACK_BRUSH, BLACK_PEN,
    NULL_BRUSH, NULL_PEN, STOCK_FLAG, TA_BASELINE, TA_BOTTOM, TA_CENTER, TA_RIGHT, TA_UPDATECP,
    WHITE_BRUSH,
};
use super::transform::{xform_to_mat, MapState, MM_ISOTROPIC};
use crate::engine::transform::Mat;

/// MODIFYWORLDTRANSFORM modes (MS-EMF §2.1.24 ModifyWorldTransformMode).
const MWT_IDENTITY: u32 = 1;
const MWT_LEFTMULTIPLY: u32 = 2;
const MWT_RIGHTMULTIPLY: u32 = 3;
const MWT_SET: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum VBaseline {
    Top,
    Base,
    Bottom,
}

#[derive(Clone, Debug)]
pub(crate) enum GdiObject {
    Pen(LogPen),
    Brush(LogBrush),
    Font(LogFont),
}

#[derive(Clone, Debug)]
pub(crate) struct Dc {
    pub cur_pt: PointL,
    pub map: MapState,
    /// World transform as a column-vector `Mat`, which [`DcStack::follow`] sets and changes.
    pub world: Mat,
    pub pen: LogPen,
    pub brush: LogBrush,
    pub font: LogFont,
    pub text_color: String,
    pub bk_color: String,
    pub h_align: HAlign,
    pub v_baseline: VBaseline,
    pub update_cp: bool,
    /// Whether a part of a shape that its outline goes round twice is no part of it, as the hole
    /// of a letter, whichever way the outline goes there.
    pub is_alternate: bool,
    /// Left, top, right and bottom of what is drawn into, in device units; None for all.
    pub clip: Option<[f64; 4]>,
}

impl Default for Dc {
    fn default() -> Self {
        Dc {
            cur_pt: PointL { x: 0, y: 0 },
            map: MapState::default(),
            world: Mat::IDENTITY,
            pen: LogPen { style: 0, width: 0, color: "#000000".into() },
            brush: LogBrush { style: 0, color: "#ffffff".into() },
            font: LogFont { height: -12, escapement: 0, weight: 400, italic: false, charset: 0, face: String::new() },
            text_color: "#000000".into(),
            bk_color: "#ffffff".into(),
            h_align: HAlign::Left,
            v_baseline: VBaseline::Top,
            update_cp: false,
            is_alternate: true,
            clip: None,
        }
    }
}

impl Dc {
    fn align_text(&mut self, flags: u32) {
        self.h_align = if flags & TA_CENTER == TA_CENTER {
            HAlign::Center
        } else if flags & TA_RIGHT != 0 {
            HAlign::Right
        } else {
            HAlign::Left
        };
        self.v_baseline = if flags & TA_BASELINE == TA_BASELINE {
            VBaseline::Base
        } else if flags & TA_BOTTOM != 0 {
            VBaseline::Bottom
        } else {
            VBaseline::Top
        };
        self.update_cp = flags & TA_UPDATECP != 0;
    }

    fn intersect_clip(&mut self, [left, top, right, bottom]: [f64; 4]) {
        let [l, t, r, b] = self.clip.unwrap_or([f64::MIN, f64::MIN, f64::MAX, f64::MAX]);
        let (l, t) = (left.max(l), top.max(t));
        self.clip = Some([l, t, right.min(r).max(l), bottom.min(b).max(t)]);
    }
}

/// The least and the largest x and y of `r` where `m` puts it: left, top, right and bottom.
pub(super) fn sides(m: &Mat, r: &RectL) -> [f64; 4] {
    let (x0, y0) = m.apply(r.left.into(), r.top.into());
    let (x1, y1) = m.apply(r.right.into(), r.bottom.into());
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

/// The most states that [`DcStack::save`] keeps.
const MAX_SAVED: usize = 4096;

/// The DC stack + object table that survive across records.
pub(crate) struct DcStack {
    pub dc: Dc,
    pub(super) stack: Vec<Dc>,
    objects: Vec<Option<GdiObject>>,
}

impl DcStack {
    pub(crate) fn new(map: MapState) -> DcStack {
        let dc = Dc { map, ..Dc::default() };
        DcStack { dc, stack: Vec::new(), objects: Vec::new() }
    }

    /// Does what `record` does to the state; whether it is one that draws nothing.
    pub(crate) fn follow(&mut self, record: &EmrRecord) -> bool {
        let dc = &mut self.dc;
        match record {
            EmrRecord::MoveToEx(to) => dc.cur_pt = *to,
            EmrRecord::SetWindowExtEx(cx, cy) => dc.map.win_ext = (*cx, *cy),
            EmrRecord::SetWindowOrgEx(x, y) => dc.map.win_org = (*x, *y),
            EmrRecord::SetViewportExtEx(cx, cy) => dc.map.vp_ext = (*cx, *cy),
            EmrRecord::SetViewportOrgEx(x, y) => dc.map.vp_org = (*x, *y),
            EmrRecord::SetMapMode(mode) => {
                // This mode begins with the whole device, on which y goes up.
                if *mode == MM_ISOTROPIC && dc.map.mode != MM_ISOTROPIC {
                    let ((w, h), (mm_w, mm_h)) = (dc.map.szl_device, dc.map.szl_mm);
                    dc.map.vp_ext = (w, h.saturating_neg());
                    dc.map.win_ext = (mm_w.saturating_mul(10), mm_h.saturating_mul(10));
                }
                dc.map.mode = *mode;
            }
            EmrRecord::SetWorldTransform(x) => dc.world = xform_to_mat(x),
            EmrRecord::ModifyWorldTransform(x, mode) => {
                let xf = xform_to_mat(x);
                dc.world = match *mode {
                    MWT_IDENTITY => Mat::IDENTITY,
                    // GDI row-vector LEFTMULTIPLY (specified·current) becomes a
                    // column-vector world·xform; RIGHTMULTIPLY inverts.
                    MWT_LEFTMULTIPLY => dc.world.compose(&xf),
                    MWT_RIGHTMULTIPLY => xf.compose(&dc.world),
                    MWT_SET => xf,
                    _ => dc.world,
                };
            }
            EmrRecord::SetTextColor(c) => dc.text_color.clone_from(c),
            EmrRecord::SetBkColor(c) => dc.bk_color.clone_from(c),
            EmrRecord::SetTextAlign(flags) => dc.align_text(*flags),
            EmrRecord::SetPolyFillMode(mode) => dc.is_alternate = *mode == ALTERNATE,
            EmrRecord::CreatePen(ih, pen) => self.create(*ih, GdiObject::Pen(pen.clone())),
            EmrRecord::CreateBrush(ih, brush) => self.create(*ih, GdiObject::Brush(brush.clone())),
            EmrRecord::CreateFont(ih, font) => self.create(*ih, GdiObject::Font(font.clone())),
            EmrRecord::SelectObject(ih) => self.select(*ih),
            EmrRecord::DeleteObject(ih) => self.delete(*ih),
            EmrRecord::SaveDc => self.save(),
            EmrRecord::RestoreDc(n) => self.restore(*n),
            EmrRecord::IntersectClipRect(r) => dc.intersect_clip(sides(&dc.map.matrix().compose(&dc.world), r)),
            EmrRecord::SelectClip(region) => {
                dc.clip = None;
                if let Some(region) = region {
                    dc.intersect_clip(sides(&Mat::IDENTITY, region));
                }
            }
            EmrRecord::Eof | EmrRecord::Skip => {}
            _ => return false,
        }
        true
    }

    /// As the count of saves comes from the file, one that is deeper than any picture needs is
    /// ignored: each keeps a whole state, for a record of eight bytes.
    pub(crate) fn save(&mut self) {
        if self.stack.len() >= MAX_SAVED {
            return;
        }
        self.stack.push(self.dc.clone());
    }

    /// Restore to a save target. `n` follows GDI RESTOREDC semantics: a negative
    /// value is relative (`-1` = the immediately-saved DC), a positive value is an
    /// absolute saved-DC index.
    pub(crate) fn restore(&mut self, n: i32) {
        // Number of levels to pop.
        let levels = if n < 0 {
            n.unsigned_abs() as usize
        } else if n >= 1 {
            // Absolute: pop down to level n. saved-DC ordinals are 1-based counting
            // from the bottom; translate to a pop count.
            self.stack.len().saturating_sub((n as usize).saturating_sub(1))
        } else {
            0
        };
        for _ in 0..levels {
            match self.stack.pop() {
                Some(prev) => self.dc = prev,
                None => break,
            }
        }
    }

    pub(crate) fn create(&mut self, ih: u32, obj: GdiObject) {
        // CREATE* records name their OWN destination handle (not sequential).
        if ih & STOCK_FLAG != 0 {
            return; // never overwrite the stock range
        }
        // The table grows to the largest index seen, and that index comes from
        // the file. The header's `nHandles` is a 16-bit count (MS-EMF §2.2.9),
        // so no valid object index reaches 2^16; a larger one is ignored like a
        // bad index in `select`, instead of resizing the table to 2^31 slots.
        let ih = ih as usize;
        if ih > u16::MAX as usize {
            return;
        }
        if ih >= self.objects.len() {
            self.objects.resize(ih + 1, None);
        }
        self.objects[ih] = Some(obj);
    }

    pub(crate) fn delete(&mut self, ih: u32) {
        let ih = ih as usize;
        if let Some(slot) = self.objects.get_mut(ih) {
            *slot = None;
        }
    }

    /// Select an object into the matching DC slot. Handles the 0x80000000
    /// stock-object bit; a bad table index is ignored (leaves the slot unchanged).
    pub(crate) fn select(&mut self, ih: u32) {
        if ih & STOCK_FLAG != 0 {
            self.select_stock(ih);
            return;
        }
        let obj = self.objects.get(ih as usize).and_then(|o| o.clone());
        match obj {
            Some(GdiObject::Pen(p)) => self.dc.pen = p,
            Some(GdiObject::Brush(b)) => self.dc.brush = b,
            Some(GdiObject::Font(f)) => self.dc.font = f,
            None => {}
        }
    }

    fn select_stock(&mut self, ih: u32) {
        match ih {
            WHITE_BRUSH => self.dc.brush = LogBrush { style: 0, color: "#ffffff".into() },
            BLACK_BRUSH => self.dc.brush = LogBrush { style: 0, color: "#000000".into() },
            NULL_BRUSH => self.dc.brush = LogBrush { style: 1 /* BS_NULL */, color: "#ffffff".into() },
            BLACK_PEN => self.dc.pen = LogPen { style: 0, width: 1, color: "#000000".into() },
            NULL_PEN => self.dc.pen = LogPen { style: 5 /* PS_NULL */, width: 0, color: "#000000".into() },
            _ => {
                // DEVICE_DEFAULT_FONT / DEFAULT_GUI_FONT / others — leave a sane
                // default font; ignore for pen/brush.
            }
        }
    }
}
