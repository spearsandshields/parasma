//! Reading a zip entry whose declared size is not trusted. The rules rebuild the
//! package with [`crate::engine::repack::replace_parts`].

use std::io::Read;

/// Largest buffer pre-reserved from a zip entry's DECLARED size. The declared
/// size comes from the central directory, which the file's author controls: a
/// 200-byte package can claim an entry of 2^62 bytes, and reserving that aborts
/// the process before a single byte is read. Reads still grow past this as real
/// data arrives; the cap only bounds what is trusted up front.
const PREALLOC_CAP: u64 = 16 * 1024 * 1024;

/// The most bytes of an entry, by what comes out of it. A small package can hold much
/// more.
pub(super) const MOST_BYTES: u64 = 256 << 20;

/// Read a zip entry to the end. `declared` is the entry's `size()`, used only as
/// a capped capacity hint (see [`PREALLOC_CAP`]). `None` if the read fails, and for one
/// with more than [`MOST_BYTES`].
pub(crate) fn read_entry_bytes(mut entry: impl Read, declared: u64) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(declared.min(PREALLOC_CAP) as usize);
    let mut part = [0; 4096];
    loop {
        match entry.read(&mut part).ok()? {
            0 => return Some(buf),
            read => buf.extend_from_slice(&part[..read]),
        }
        if buf.len() as u64 > MOST_BYTES {
            return None;
        }
    }
}
