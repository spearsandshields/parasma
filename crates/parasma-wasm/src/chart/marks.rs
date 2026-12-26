//! What a chart draws, once it is laid out: a list of marks, px from the corner of its frame,
//! so that it is painted again without being read or measured again.

use std::rc::Rc;

use crate::engine::border::Edge;
use crate::engine::geom::{trace_path, PathCmd};
use crate::engine::paint::Painter;
use crate::engine::shape::{set_shape_fill_style, stroke_dashed, ShapeFill};

use super::text::Block;

/// The most marks that a chart draws. Declared: those after them are left out.
pub(super) const MAX_MARKS: usize = 200_000;

/// A box, px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn middle(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn moved(&self, x: f64, y: f64) -> Rect {
        Rect { x: self.x + x, y: self.y + y, ..*self }
    }

    /// The box round it and `other`.
    pub fn with(&self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect { x, y, w: self.right().max(other.right()) - x, h: self.bottom().max(other.bottom()) - y }
    }

    /// It with `by` px less on its left, top, right and bottom. It keeps a px at least.
    pub fn inset(&self, [left, top, right, bottom]: [f64; 4]) -> Rect {
        Rect { x: self.x + left, y: self.y + top, w: (self.w - left - right).max(1.0), h: (self.h - top - bottom).max(1.0) }
    }
}

/// What fills a part of a chart, and the line round it or along it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Look {
    pub fill: Option<ShapeFill>,
    pub line: Option<Edge>,
}

pub(super) enum Mark {
    Rect(Rect, Rc<Look>),
    /// A path from `at` on, whose fill spans the box `spans` in it.
    Path { path: Rc<[PathCmd]>, at: (f64, f64), spans: Rect, look: Rc<Look> },
    /// A text whose point `hold`, from its corner, stands at `at`, and which turns about it by
    /// `turn` degrees clockwise.
    Text { text: Block, hold: (f64, f64), at: (f64, f64), turn: f64 },
    /// What follows shows only in the box, up to [`Mark::EndClip`].
    Clip(Rect),
    EndClip,
}

/// A chart in its size.
#[derive(Default)]
pub(super) struct Drawn {
    pub marks: Vec<Mark>,
}

impl Drawn {
    pub fn is_full(&self) -> bool {
        self.marks.len() >= MAX_MARKS
    }

    pub fn rect(&mut self, rect: Rect, look: &Rc<Look>) {
        if (look.fill.is_some() || look.line.is_some()) && !self.is_full() {
            self.marks.push(Mark::Rect(rect, look.clone()));
        }
    }

    pub fn path(&mut self, path: impl Into<Rc<[PathCmd]>>, spans: Rect, look: &Rc<Look>) {
        if !self.is_full() {
            self.marks.push(Mark::Path { path: path.into(), at: (0.0, 0.0), spans, look: look.clone() });
        }
    }

    /// A straight line, none if `line` is none.
    pub fn line(&mut self, from: (f64, f64), to: (f64, f64), line: Option<&Rc<Look>>) {
        if let Some(look) = line.filter(|look| look.line.is_some()) {
            let path = [PathCmd::MoveTo { x: from.0, y: from.1 }, PathCmd::LineTo { x: to.0, y: to.1 }];
            self.path(path, Rect::default(), look);
        }
    }

    /// `text` with its corner at `at`.
    pub fn text(&mut self, text: Block, at: (f64, f64)) {
        self.turned(text, (0.0, 0.0), at, 0.0);
    }

    pub fn turned(&mut self, text: Block, hold: (f64, f64), at: (f64, f64), turn: f64) {
        if !self.is_full() {
            self.marks.push(Mark::Text { text, hold, at, turn });
        }
    }

    /// Paint it with its corner at (`x`, `y`).
    pub fn paint(&self, p: &dyn Painter, (x, y): (f64, f64)) {
        p.save();
        // Its texts say where they stand by their left end and their baseline.
        p.set_text_align("left");
        p.set_text_baseline("alphabetic");
        // The fill that is set, which many bars and points in turn have.
        let mut set: Option<&Rc<Look>> = None;
        for mark in &self.marks {
            match mark {
                Mark::Rect(rect, look) => {
                    let rect = &rect.moved(x, y);
                    if let Some(fill) = &look.fill {
                        fill_style(p, fill, look, rect, &mut set);
                        p.fill_rect(rect.x, rect.y, rect.w, rect.h);
                    }
                    stroke(p, look, || p.stroke_rect(rect.x, rect.y, rect.w, rect.h));
                }
                Mark::Path { path, at, spans, look } => {
                    let at = (x + at.0, y + at.1);
                    p.begin_path();
                    trace_path(p, path, at);
                    if let Some(fill) = &look.fill {
                        fill_style(p, fill, look, &spans.moved(at.0, at.1), &mut set);
                        p.fill();
                    }
                    stroke(p, look, || p.stroke());
                }
                Mark::Text { text, hold, at, turn } => {
                    let at = (x + at.0, y + at.1);
                    set = None;
                    if *turn == 0.0 {
                        text.paint(p, (at.0 - hold.0, at.1 - hold.1));
                        continue;
                    }
                    p.save();
                    let _ = p.translate(at.0, at.1);
                    let _ = p.rotate(turn.to_radians());
                    text.paint(p, (-hold.0, -hold.1));
                    p.restore();
                }
                Mark::Clip(rect) => {
                    let rect = rect.moved(x, y);
                    p.save();
                    p.begin_path();
                    p.rect(rect.x, rect.y, rect.w, rect.h);
                    p.clip();
                }
                Mark::EndClip => {
                    p.restore();
                    set = None;
                }
            }
        }
        p.restore();
    }
}

fn fill_style<'a>(p: &dyn Painter, fill: &ShapeFill, look: &'a Rc<Look>, spans: &Rect, set: &mut Option<&'a Rc<Look>>) {
    // A gradient lies in each box anew.
    if !matches!(fill, ShapeFill::Solid(_)) {
        *set = None;
    } else if set.replace(look).is_some_and(|before| Rc::ptr_eq(before, look)) {
        return;
    }
    set_shape_fill_style(p, fill, spans.x, spans.y, spans.w, spans.h);
}

fn stroke(p: &dyn Painter, look: &Look, draw: impl FnOnce()) {
    if let Some(line) = &look.line {
        p.set_stroke_style_str(&line.color);
        p.set_line_width(line.width_px);
        stroke_dashed(p, line, draw);
    }
}

/// The path along `points`.
pub(super) fn along(points: &[(f64, f64)]) -> Vec<PathCmd> {
    let mut path: Vec<PathCmd> = points.iter().map(|&(x, y)| PathCmd::LineTo { x, y }).collect();
    if let (Some(first), Some(&(x, y))) = (path.first_mut(), points.first()) {
        *first = PathCmd::MoveTo { x, y };
    }
    path
}
