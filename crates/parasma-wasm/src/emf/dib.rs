//! Device-Independent Bitmap decode — BITMAPINFOHEADER + BI_RGB. Everything else
//! (RLE / BITFIELDS but for the plain ones / JPEG / PNG-in-DIB) returns `None` so
//! the blit is skipped (the vector layer still paints). Output is TOP-DOWN RGBA,
//! with alpha 255 unless the record says that the fourth byte of a pixel is alpha.

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
/// The masks for red, green and blue that say the same as BI_RGB of 32bpp.
const PLAIN_MASKS: [u8; 12] = [0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0];

/// A decoded blit: top-down RGBA, ready for `createImageBitmap(ImageData)`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Decoded {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Decode a DIB given its BITMAPINFOHEADER bytes (`bmi`) and pixel bytes
/// (`bits`). The two are passed separately because BITBLT / STRETCHDIBITS supply
/// independent `offBmiSrc` / `offBitsSrc` offsets — they are NOT necessarily
/// contiguous.
///
/// `has_alpha`: the fourth byte of a 32bpp pixel is its alpha, by which its colour has been
/// multiplied (MS-EMF §2.3.1.1 `AC_SRC_ALPHA`). A bitmap that decodes to more than `most` bytes
/// is `None`: one of 1bpp grows 32 times.
pub(crate) fn decode(bmi: &[u8], bits: &[u8], has_alpha: bool, most: usize) -> Option<Decoded> {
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
    if (bits.len() as u64) < stride.checked_mul(h)? || w * h > most as u64 / 4 {
        return None;
    }
    let (w, h, stride) = (w as usize, h as usize, stride as usize);

    let bits_each = bit_count as usize;
    let mut rgba = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
    for row in 0..h {
        // Bottom-up (height>0): source row (h-1-row) → dest row `row`.
        let src_row = if top_down { row } else { h - 1 - row };
        let src = &bits[src_row * stride..(src_row + 1) * stride];
        let dst = &mut rgba[row * w * 4..row * w * 4 + w * 4];
        for x in 0..w {
            let at = &src[x * bits_each / 8..];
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
            dst[x * 4..x * 4 + 4].copy_from_slice(&[whole(r), whole(g), whole(b), alpha]);
        }
    }

    Some(Decoded { w: w as u32, h: h as u32, rgba })
}
