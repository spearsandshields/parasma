//! Device-Independent Bitmap decode — BITMAPINFOHEADER + BI_RGB. Everything else
//! (RLE / BITFIELDS but for the plain ones / JPEG / PNG-in-DIB) returns `None` so
//! the blit is skipped (the vector layer still paints). Output is TOP-DOWN RGBA,
//! with alpha 255 unless the record says that the fourth byte of a pixel is alpha.

use std::ops::Range;

use super::records::Source;

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
/// The masks for red, green and blue that say the same as BI_RGB of 32bpp.
const PLAIN_MASKS: [u8; 12] = [0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0];

/// The part of a bitmap that is drawn: top-down RGBA, ready for `createImageBitmap(ImageData)`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Decoded {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    /// See [`super::records::BlitHeader::part`].
    pub part: [f64; 4],
}

/// Those of `size` pixels in a row that lie between `a` and `b`, and as fractions of the way
/// between the two where they begin and how much they are. `None` if there are none.
fn within(a: i64, b: i64, size: i64) -> Option<(Range<usize>, f64, f64)> {
    let (from, to) = (a.min(b), a.max(b));
    let (first, end) = (from.max(0), to.min(size));
    let part = |n: i64| n as f64 / (to - from) as f64;
    (first < end).then(|| (first as usize..end as usize, part(first - from), part(end - first)))
}

/// Decode the part `src` of a DIB given its BITMAPINFOHEADER bytes (`bmi`) and pixel bytes
/// (`bits`). The two are passed separately because BITBLT / STRETCHDIBITS supply
/// independent `offBmiSrc` / `offBitsSrc` offsets — they are NOT necessarily
/// contiguous.
///
/// `has_alpha`: the fourth byte of a 32bpp pixel is its alpha, by which its colour has been
/// multiplied (MS-EMF §2.3.1.1 `AC_SRC_ALPHA`). A part that decodes to more than `most` bytes
/// is `None`: one of 1bpp grows 32 times.
pub(crate) fn decode(bmi: &[u8], bits: &[u8], src: &Source, has_alpha: bool, most: usize) -> Option<Decoded> {
    if bmi.len() < 40 {
        return None;
    }
    let rd_u32 = |o: usize| u32::from_le_bytes([bmi[o], bmi[o + 1], bmi[o + 2], bmi[o + 3]]);
    let rd_i32 = |o: usize| rd_u32(o) as i32;
    let rd_u16 = |o: usize| u16::from_le_bytes([bmi[o], bmi[o + 1]]);

    let width = rd_i32(4);
    let height = rd_i32(8);
    let bit_count = rd_u16(14) as u32;
    let compression = rd_u32(16);

    let has_plain_masks = compression == BI_BITFIELDS && bit_count == 32 && bmi.get(40..52) == Some(&PLAIN_MASKS);
    if !(compression == BI_RGB || has_plain_masks) || width <= 0 {
        return None;
    }
    if !matches!(bit_count, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    // The colours that a pixel of up to 8 bits is the number of (MS-WMF §2.2.2.9) follow the
    // header.
    let colors = bmi.get(rd_u32(0) as usize..).unwrap_or_default();

    let top_down = height < 0;
    if height == 0 {
        return None;
    }
    // Width and height come from the file. Size the pixel data in u64 and
    // require the bits to hold it before anything is allocated: in usize
    // arithmetic on wasm32, `width * bit_count` wraps for widths past ~134M,
    // the stride comes out small, the check passes, and the row slice below
    // panics. Once the bits are known to cover `stride * h`, every product
    // below is bounded by `bits.len()`.
    let (w, h) = (width as u64, height.unsigned_abs() as u64);
    // 4-byte-aligned row stride (padding must NOT be copied into RGBA).
    let stride = (w * bit_count as u64).div_ceil(32) * 4;
    if (bits.len() as u64) < stride.checked_mul(h)? {
        return None;
    }
    let (w, h, stride) = (w as i64, h as i64, stride as usize);
    // Where a row of `src` is, from the top.
    let row = |y: i32| if src.is_from_foot && !top_down { h - i64::from(y) } else { i64::from(y) };
    let (cols, left, part_w) = within(src.rect.left.into(), src.rect.right.into(), w)?;
    let (rows, top, part_h) = within(row(src.rect.top), row(src.rect.bottom), h)?;
    let (w, last, h) = (cols.len(), h as usize - 1, rows.len());
    if w as u64 * h as u64 > most as u64 / 4 {
        return None;
    }

    let bits_each = bit_count as usize;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in rows {
        // Bottom-up (height>0): the last row is the first in the file.
        let stored = if top_down { y } else { last - y };
        let line = &bits[stored * stride..(stored + 1) * stride];
        for x in cols.clone() {
            let at = &line[x * bits_each / 8..];
            // DIB byte order is B,G,R (,X).
            let (b, g, r) = match bits_each {
                24 | 32 => (at[0], at[1], at[2]),
                // Five bits of each, blue in the lowest.
                16 => {
                    let both = u16::from_le_bytes([at[0], at[1]]);
                    let five = |shift: u32| ((both >> shift & 31) * 255 / 31) as u8;
                    (five(0), five(5), five(10))
                }
                _ => {
                    // The first pixel of a byte is in its highest bits.
                    let number = at[0] >> (8 - bits_each - x * bits_each % 8) & (0xff >> (8 - bits_each));
                    let color = colors.get(number as usize * 4..)?.get(..3)?;
                    (color[0], color[1], color[2])
                }
            };
            // The X byte is undefined unless the record says that it is alpha.
            let alpha = if has_alpha && bits_each == 32 { at[3] } else { 255 };
            let whole = |c: u8| (c as u32 * 255 / alpha.max(1) as u32).min(255) as u8;
            rgba.extend_from_slice(&[whole(r), whole(g), whole(b), alpha]);
        }
    }

    Some(Decoded { w: w as u32, h: h as u32, rgba, part: [left, top, part_w, part_h] })
}
