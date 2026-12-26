//! The older Windows Metafile Format (MS-WMF), read into the records of an EMF picture.
//!
//! Each of its records says what one of an EMF picture says, so the two have one renderer, one
//! state and one set of limits. What differs is told here: numbers have 16 bits, the parameters
//! of most records stand from the last to the first, text is bytes in the code page of its font,
//! a new object takes the lowest number that is free, and the window in force always fills the
//! place of the picture.
//!
//! Declared: regions, brushes with a pattern and bitmaps in the format of a device are not
//! drawn, and neither is one whose colours are numbers of a palette.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::dc::DcStack;
use super::reader::Body;
use super::records::{
    colorref, cp1252, read_points_s, Arc, BlitHeader, EmrRecord, EmrText, LogBrush, LogFont, LogPen,
    PointL, RectL, Source, ETO_CLIPPED, ETO_OPAQUE, ETO_PDY,
};
use super::text::symbol_font;
use super::transform::{MapState, MM_ANISOTROPIC};
use super::{Metafile, Reading};

// The functions of the records (MS-WMF §2.1.1.1).
const META_EOF: u16 = 0x0000;
const META_SAVEDC: u16 = 0x001E;
const META_CREATEPALETTE: u16 = 0x00F7;
const META_SETPOLYFILLMODE: u16 = 0x0106;
const META_RESTOREDC: u16 = 0x0127;
const META_SELECTCLIPREGION: u16 = 0x012C;
const META_SELECTOBJECT: u16 = 0x012D;
const META_SETTEXTALIGN: u16 = 0x012E;
const META_DIBCREATEPATTERNBRUSH: u16 = 0x0142;
const META_DELETEOBJECT: u16 = 0x01F0;
const META_CREATEPATTERNBRUSH: u16 = 0x01F9;
const META_SETBKCOLOR: u16 = 0x0201;
const META_SETTEXTCOLOR: u16 = 0x0209;
const META_SETWINDOWORG: u16 = 0x020B;
const META_SETWINDOWEXT: u16 = 0x020C;
const META_OFFSETWINDOWORG: u16 = 0x020F;
const META_LINETO: u16 = 0x0213;
const META_MOVETO: u16 = 0x0214;
const META_CREATEPENINDIRECT: u16 = 0x02FA;
const META_CREATEFONTINDIRECT: u16 = 0x02FB;
const META_CREATEBRUSHINDIRECT: u16 = 0x02FC;
const META_POLYGON: u16 = 0x0324;
const META_POLYLINE: u16 = 0x0325;
const META_SCALEWINDOWEXT: u16 = 0x0410;
const META_SCALEVIEWPORTEXT: u16 = 0x0412;
const META_INTERSECTCLIPRECT: u16 = 0x0416;
const META_ELLIPSE: u16 = 0x0418;
const META_RECTANGLE: u16 = 0x041B;
const META_SETPIXEL: u16 = 0x041F;
const META_TEXTOUT: u16 = 0x0521;
const META_POLYPOLYGON: u16 = 0x0538;
const META_ROUNDRECT: u16 = 0x061C;
const META_PATBLT: u16 = 0x061D;
const META_ESCAPE: u16 = 0x0626;
const META_CREATEREGION: u16 = 0x06FF;
const META_ARC: u16 = 0x0817;
const META_PIE: u16 = 0x081A;
const META_CHORD: u16 = 0x0830;
const META_BITBLT: u16 = 0x0922;
const META_DIBBITBLT: u16 = 0x0940;
const META_EXTTEXTOUT: u16 = 0x0A32;
const META_STRETCHBLT: u16 = 0x0B23;
const META_DIBSTRETCHBLT: u16 = 0x0B41;
const META_STRETCHDIB: u16 = 0x0F43;

/// The first bytes of the header that says where the picture lies. A file can do without it.
const PLACEABLE_KEY: u32 = 0x9AC6_CDD7;
/// An escape that is a comment, and the first bytes of one that carries a part of an EMF picture.
const MFCOMMENT: u16 = 0x000F;
const WMFC: u32 = 0x4346_4D57;
const SYMBOL_CHARSET: u8 = 2;
/// Device units in a unit of the picture, so that a scaled viewport is still a whole number.
const FINE: i32 = 256;

/// Reads a WMF picture as [`super::parse`] does. One that ends in the middle is drawn as far as
/// it goes, and one with nothing to draw, as an empty equation is, is an empty picture.
pub(super) fn parse(bytes: &[u8], left: &mut usize) -> Option<Metafile> {
    let head = Body::new(bytes);
    let is_placeable = head.u32(0)? == PLACEABLE_KEY;
    let start = if is_placeable { 22 } else { 0 };
    // In memory or in a file, and nine words of header.
    if !matches!(head.u16(start)?, 1 | 2) || head.u16(start + 2)? != 9 {
        return None;
    }
    let bytes = bytes.get(start + 18..)?;
    // A program that has an EMF picture gives it along, which says more.
    if let Some(picture) = enhanced(bytes).and_then(|emf| super::parse_emf(&emf, left)) {
        return Some(picture);
    }

    // The box of the picture, or else its first window, says how large it is.
    let side = |n: usize| head.i16(6 + 2 * n);
    let (mut org, mut ext) = ((0, 0), (0, 0));
    if is_placeable {
        org = (side(0)?, side(1)?);
        ext = (side(2)? - org.0, side(3)? - org.1);
    }
    if ext.0 == 0 || ext.1 == 0 {
        let (_, window) = records(bytes).find(|(function, _)| *function == META_SETWINDOWEXT)?;
        let window = Body::new(window);
        (org, ext) = ((0, 0), (window.i16(8)?, window.i16(6)?));
    }
    let size = (ext.0.abs() * FINE, ext.1.abs() * FINE);
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    let map = MapState { mode: MM_ANISOTROPIC, win_org: org, win_ext: ext, vp_ext: size, ..MapState::default() };

    let mut reading = Reading::new(left);
    let mut reader = Reader { state: DcStack::new(map), numbers: Numbers::default() };
    for (function, record) in records(bytes) {
        let Some(read) = reader.read(function, record) else { continue };
        reader.state.follow(&read);
        if reading.push(read, record).is_none() {
            break;
        }
    }
    Some(reading.picture((0.0, 0.0, size.0.into(), size.1.into()), map))
}

/// The function and all bytes of each record, up to the end or the first that is not whole.
fn records(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let head = Body::new(bytes);
        let (words, function) = (head.u32(0)? as usize, head.u16(4)?);
        if words < 3 || function == META_EOF {
            return None;
        }
        let (record, rest) = bytes.split_at_checked(words.checked_mul(2)?)?;
        bytes = rest;
        Some((function, record))
    })
}

/// The EMF picture that comments carry in parts, if all of them are there.
fn enhanced(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut emf = Vec::new();
    for (_, record) in records(bytes).filter(|(function, _)| *function == META_ESCAPE) {
        let b = Body::new(&record[6..]);
        // The escape, its size, the mark, the kind of comment, a version, a checksum and flags;
        // then how many parts there are, and the bytes in this one, after it and in all.
        if (b.u16(0), b.u32(4), b.u32(8)) != (Some(MFCOMMENT), Some(WMFC), Some(1)) {
            continue;
        }
        emf.extend_from_slice(b.slice(38, b.u32(26)? as usize)?);
        if emf.len() == b.u32(34)? as usize {
            return Some(emf);
        }
    }
    None
}

/// The numbers of the objects of a picture.
#[derive(Default)]
struct Numbers {
    is_taken: Vec<bool>,
    free: BinaryHeap<Reverse<usize>>,
}

impl Numbers {
    /// The lowest that is free. A picture has no more than 65536.
    fn take(&mut self) -> Option<u32> {
        if let Some(Reverse(n)) = self.free.pop() {
            self.is_taken[n] = true;
            return Some(n as u32);
        }
        let n = u16::try_from(self.is_taken.len()).ok()?;
        self.is_taken.push(true);
        Some(n.into())
    }

    fn give_back(&mut self, n: usize) {
        if self.is_taken.get_mut(n).is_some_and(std::mem::take) {
            self.free.push(Reverse(n));
        }
    }
}

struct Reader {
    /// As it is before the record that is read: its map, and the font that says what the bytes
    /// of a text mean.
    state: DcStack,
    numbers: Numbers,
}

impl Reader {
    fn read(&mut self, function: u16, record: &[u8]) -> Option<EmrRecord> {
        let b = Body::new(&record[6..]);
        let word = |n: usize| b.i16(2 * n);
        let point = |n: usize| Some(PointL { y: word(n)?, x: word(n + 1)? });
        let rect = |n: usize| Some(RectL { bottom: word(n)?, right: word(n + 1)?, top: word(n + 2)?, left: word(n + 3)? });
        let map = self.state.dc.map;
        // Of the height, over and under the line of the fraction, and of the width.
        let scaled = |(x, y): (i32, i32)| {
            let scale = |ext: i32, n: usize| i32::try_from((i64::from(ext) * i64::from(word(n + 1)?)).checked_div(word(n)?.into())?).ok();
            Some((scale(x, 2)?, scale(y, 0)?))
        };
        let arc = |shape: Arc| Some(EmrRecord::Arc { to: point(0)?, from: point(2)?, of: rect(4)?, shape });
        Some(match function {
            META_SETBKCOLOR => EmrRecord::SetBkColor(colorref(b.u32(0)?)),
            META_SETTEXTCOLOR => EmrRecord::SetTextColor(colorref(b.u32(0)?)),
            META_SETPOLYFILLMODE => EmrRecord::SetPolyFillMode(b.u16(0)?.into()),
            META_SETTEXTALIGN => EmrRecord::SetTextAlign(b.u16(0)?.into()),

            // The map mode and the place of the viewport are those of the program that played the
            // picture last, and say nothing of its place here.
            META_SETWINDOWORG => EmrRecord::SetWindowOrgEx(word(1)?, word(0)?),
            META_SETWINDOWEXT => EmrRecord::SetWindowExtEx(word(1)?, word(0)?),
            META_OFFSETWINDOWORG => EmrRecord::SetWindowOrgEx(map.win_org.0.saturating_add(word(1)?), map.win_org.1.saturating_add(word(0)?)),
            META_SCALEWINDOWEXT => scaled(map.win_ext).map(|(x, y)| EmrRecord::SetWindowExtEx(x, y))?,
            META_SCALEVIEWPORTEXT => scaled(map.vp_ext).map(|(x, y)| EmrRecord::SetViewportExtEx(x, y))?,
            META_SAVEDC => EmrRecord::SaveDc,
            META_RESTOREDC => EmrRecord::RestoreDc(word(0)?),
            META_INTERSECTCLIPRECT => EmrRecord::IntersectClipRect(rect(0)?),
            META_SELECTCLIPREGION => EmrRecord::SelectClip(None),

            META_CREATEPENINDIRECT => {
                let pen = LogPen { style: b.u16(0)?.into(), width: word(1)?, color: colorref(b.u32(6)?) };
                EmrRecord::CreatePen(self.numbers.take()?, pen)
            }
            META_CREATEBRUSHINDIRECT => {
                let brush = LogBrush { style: b.u16(0)?.into(), color: colorref(b.u32(2)?) };
                EmrRecord::CreateBrush(self.numbers.take()?, brush)
            }
            META_CREATEFONTINDIRECT => {
                let charset = b.slice(13, 1)?[0];
                let face = b.bytes.get(18..)?.split(|&c| c == 0).next()?;
                let font = LogFont {
                    height: word(0)?,
                    escapement: word(2)?,
                    weight: word(4)?,
                    italic: b.slice(10, 1)?[0] != 0,
                    charset,
                    face: decoded(&face[..face.len().min(32)], charset),
                };
                EmrRecord::CreateFont(self.numbers.take()?, font)
            }
            META_CREATEPALETTE | META_CREATEREGION | META_CREATEPATTERNBRUSH | META_DIBCREATEPATTERNBRUSH => {
                self.numbers.take();
                return None;
            }
            META_SELECTOBJECT => EmrRecord::SelectObject(b.u16(0)?.into()),
            META_DELETEOBJECT => {
                let n = b.u16(0)?;
                self.numbers.give_back(n.into());
                EmrRecord::DeleteObject(n.into())
            }

            META_MOVETO => EmrRecord::MoveToEx(point(0)?),
            META_LINETO => EmrRecord::LineTo(point(0)?),
            META_RECTANGLE => EmrRecord::Rectangle(rect(0)?),
            META_ELLIPSE => EmrRecord::Ellipse(rect(0)?),
            META_ROUNDRECT => EmrRecord::RoundRect(rect(2)?, word(1)?, word(0)?),
            META_ARC => arc(Arc::Open)?,
            META_CHORD => arc(Arc::Chord)?,
            META_PIE => arc(Arc::Pie)?,
            META_SETPIXEL => EmrRecord::Pixel(point(2)?, colorref(b.u32(0)?)),
            META_POLYGON | META_POLYLINE => {
                let points = read_points_s(&b, 2, b.u16(0)?.into())?;
                EmrRecord::Poly { points, close: function == META_POLYGON, from_cur: false }
            }
            META_POLYPOLYGON => {
                let counts = b.slice(2, usize::from(b.u16(0)?) * 2)?;
                let mut from = 2 + counts.len();
                let mut polys = Vec::with_capacity(counts.len() / 2);
                for count in counts.chunks_exact(2) {
                    let count = usize::from(u16::from_le_bytes([count[0], count[1]]));
                    polys.push(read_points_s(&b, from, count)?);
                    from += count * 4;
                }
                EmrRecord::PolyPoly { polys, close: true }
            }

            META_TEXTOUT => {
                let bytes = b.slice(2, b.u16(0)?.into())?;
                let after = 1 + bytes.len().div_ceil(2);
                self.text(point(after)?, bytes, 0, RectL::default(), Vec::new())
            }
            META_EXTTEXTOUT => {
                let options = b.u16(6)?.into();
                // This rectangle stands from the first side to the last.
                let (first, bounds) = if options & (ETO_OPAQUE | ETO_CLIPPED) != 0 {
                    (8, RectL { left: word(4)?, top: word(5)?, right: word(6)?, bottom: word(7)? })
                } else {
                    (4, RectL::default())
                };
                let bytes = b.slice(2 * first, b.u16(4)?.into())?;
                let after = first + bytes.len().div_ceil(2);
                // With ETO_PDY each step is a pair, of which the second goes down.
                let each = if options & ETO_PDY != 0 { 2 } else { 1 };
                let dx = (0..bytes.len()).map_while(|n| word(after + n * each)).collect();
                self.text(point(0)?, bytes, options, bounds, dx)
            }

            META_PATBLT => blit(&b, 2, None)?,
            // A bitmap is missing if the record has just the words that its function counts.
            META_BITBLT | META_DIBBITBLT if record.len() / 2 == usize::from(function >> 8) + 3 => blit(&b, 5, None)?,
            META_STRETCHBLT | META_DIBSTRETCHBLT if record.len() / 2 == usize::from(function >> 8) + 3 => blit(&b, 7, None)?,
            META_DIBBITBLT => {
                let size = sized(&b, 4)?;
                let (left, top) = (word(3)?, word(2)?);
                let rect = RectL { left, top, right: left + size.right - size.left, bottom: top + size.bottom - size.top };
                blit(&b, 4, Some((Source { rect, is_from_foot: false }, 16)))?
            }
            META_DIBSTRETCHBLT => blit(&b, 6, Some((Source { rect: sized(&b, 2)?, is_from_foot: false }, 20)))?,
            // Its colours are not numbers of a palette.
            META_STRETCHDIB if word(2)? == 0 => blit(&b, 7, Some((Source { rect: sized(&b, 3)?, is_from_foot: true }, 22)))?,

            _ => return None,
        })
    }

    fn text(&self, reference: PointL, bytes: &[u8], options: u32, bounds: RectL, steps: Vec<i32>) -> EmrRecord {
        let font = &self.state.dc.font;
        let text = if symbol_font(font).is_some() { bytes.iter().map(|&c| char::from(c)).collect() } else { decoded(bytes, font.charset) };
        // There is a step for each byte, and a character can have two.
        let mut dx = Vec::with_capacity(steps.len());
        let mut steps = steps.into_iter();
        let mut at = 0;
        while let Some(step) = steps.next() {
            let is_double = is_lead_byte(bytes[at], font.charset);
            dx.push(step + if is_double { steps.next().unwrap_or(0) } else { 0 });
            at += 1 + usize::from(is_double);
        }
        if dx.len() != text.encode_utf16().count() {
            dx.clear();
        }
        EmrRecord::ExtTextOut(EmrText { reference, text, dx, options, bounds })
    }
}

/// The rectangle whose height, width, top and left are the words from `n` on.
fn sized(b: &Body, n: usize) -> Option<RectL> {
    let word = |n: usize| b.i16(2 * n);
    let (left, top) = (word(n + 3)?, word(n + 2)?);
    Some(RectL { left, top, right: left + word(n + 1)?, bottom: top + word(n)? })
}

/// The record that draws at the rectangle in the words from `dest` on: the part of the bitmap at
/// a byte of the record that a source names, or without one the brush. An operation comes first
/// in it.
fn blit(b: &Body, dest: usize, bitmap: Option<(Source, usize)>) -> Option<EmrRecord> {
    let mut header = BlitHeader {
        dest: sized(b, dest)?,
        src: Source { rect: RectL::default(), is_from_foot: false },
        part: [0.0, 0.0, 1.0, 1.0],
        blit: None,
        rop: b.u32(0)?,
        off_bmi: 0,
        cb_bmi: 0,
        off_bits: 0,
        cb_bits: 0,
        has_alpha: false,
    };
    if let Some((src, at)) = bitmap {
        // The pixels follow the header and its colours, or the masks that a header of 40 bytes
        // does without.
        let (size, bits, colors) = (b.u32(at)? as usize, b.u16(at + 14)?, b.u32(at + 32)? as usize);
        let all = 1 << bits.min(8);
        let colors = if bits <= 8 && !(1..all).contains(&colors) { all } else { colors };
        let masks = if size == 40 && b.u32(at + 16)? == 3 { 12 } else { 0 };
        let head = size.checked_add(masks)?.checked_add(colors.checked_mul(4)?)?;
        let from = at.checked_add(head)?;
        header = BlitHeader {
            src,
            // Of the whole record, which has six bytes before its parameters.
            off_bmi: 6 + at,
            cb_bmi: head,
            off_bits: from + 6,
            cb_bits: b.bytes.len().checked_sub(from)?,
            ..header
        };
    }
    Some(EmrRecord::Blit(header))
}

/// Whether `c` and the byte after it are one character in the character set `charset`, which is
/// one of Japanese, Korean or Chinese.
pub(super) fn is_lead_byte(c: u8, charset: u8) -> bool {
    match charset {
        128 => matches!(c, 0x81..=0x9F | 0xE0..=0xFC),
        129 | 134 | 136 => matches!(c, 0x81..=0xFE),
        _ => false,
    }
}

/// The text that `bytes` are in the character set `charset` (MS-WMF §2.1.1.5).
///
/// Declared: one that is left to the computer that shows the picture is the Western one.
fn decoded(bytes: &[u8], charset: u8) -> String {
    match code_page(charset).and_then(|label| in_code_page(bytes, label)) {
        Some(text) => text,
        None if charset == SYMBOL_CHARSET => bytes.iter().map(|&c| char::from(c)).collect(),
        None => bytes.iter().map(|&c| cp1252(c)).collect(),
    }
}

/// The name that a browser has for the code page of a character set that is not Western.
pub(super) fn code_page(charset: u8) -> Option<&'static str> {
    Some(match charset {
        77 => "macintosh",
        128 => "shift_jis",
        129 => "euc-kr",
        134 => "gbk",
        136 => "big5",
        161 => "windows-1253",
        162 => "windows-1254",
        163 => "windows-1258",
        177 => "windows-1255",
        178 => "windows-1256",
        186 => "windows-1257",
        204 => "windows-1251",
        222 => "windows-874",
        238 => "windows-1250",
        _ => return None,
    })
}

/// A browser has the tables of all code pages.
#[cfg(target_arch = "wasm32")]
fn in_code_page(bytes: &[u8], label: &str) -> Option<String> {
    web_sys::TextDecoder::new_with_label(label).ok()?.decode_with_u8_array(bytes).ok()
}

#[cfg(not(target_arch = "wasm32"))]
fn in_code_page(bytes: &[u8], _: &str) -> Option<String> {
    bytes.is_ascii().then(|| String::from_utf8_lossy(bytes).into_owned())
}
