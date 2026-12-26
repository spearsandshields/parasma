//! Rebuild a package in memory with some of its parts replaced or left out.
//!
//! A ZIP writer for that and nothing else (APPNOTE 6.3): replaced parts are
//! stored uncompressed, as the result is parsed at once and dropped, and every
//! other entry is copied as it is, still compressed. The `zip` crate's own writer
//! picks its method at run time, so it brings two compressors into the build
//! that nothing here calls.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use zip::CompressionMethod;

use super::opc::part_key;

/// The package `original` with the bytes of each part named in `replacements`
/// replaced. An entry is found as the parser finds it, by its [`part_key`]. `None`
/// where the package can not be read, holds an encrypted entry, or has more in it
/// than a ZIP without the 64-bit extension can say.
pub(crate) fn replace_parts(original: &[u8], replacements: &[(String, Vec<u8>)]) -> Option<Vec<u8>> {
    rebuild(original, Vec::with_capacity(original.len()), &|_| true, replacements)
}

/// The package `original` with only the entries whose [`part_key`] `keeps` takes. `None`
/// as above.
#[cfg(feature = "pml")]
pub(crate) fn keep_parts(original: &[u8], keeps: &dyn Fn(&str) -> bool) -> Option<Vec<u8>> {
    rebuild(original, Vec::new(), keeps, &[])
}

fn rebuild(original: &[u8], mut out: Vec<u8>, keeps: &dyn Fn(&str) -> bool, replacements: &[(String, Vec<u8>)]) -> Option<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(original)).ok()?;
    let replacements: HashMap<_, _> = replacements.iter().map(|(part, bytes)| (part_key(part), bytes)).collect();
    let mut directory = Vec::new();
    let mut entries: u16 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index_raw(i).ok()?;
        let name = entry.name().ok()?.into_owned();
        let key = part_key(&name);
        if !keeps(&key) {
            continue;
        }
        // One less than there are numbers: the last one points to the 64-bit extension.
        entries = entries.checked_add(1).filter(|&n| n < u16::MAX)?;
        let at = u32::try_from(out.len()).ok()?;
        let new = replacements.get(&key);
        let (method, crc, size) = match new {
            Some(bytes) => (0, crc32fast::hash(bytes), bytes.len() as u64),
            None if entry.encrypted() => return None,
            None => (method_number(entry.compression()), entry.crc32(), entry.size()),
        };
        // What the local header and the directory both say of the entry, from
        // the version that reads it to the length of its extra field, which is
        // none. The sizes come after the data is written, as a copied entry has
        // what is there, not what it declares. The time is the earliest there is.
        let common = |packed: u32| -> Option<Vec<u8>> {
            let mut fields = Vec::with_capacity(26);
            for field in [20, UTF8_NAME, method, 0, EARLIEST_DAY] {
                fields.extend_from_slice(&field.to_le_bytes());
            }
            for field in [crc, packed, u32::try_from(size).ok()?] {
                fields.extend_from_slice(&field.to_le_bytes());
            }
            fields.extend_from_slice(&u16::try_from(name.len()).ok()?.to_le_bytes());
            fields.extend_from_slice(&[0; 2]);
            Some(fields)
        };
        let head = out.len();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common(0)?);
        out.extend_from_slice(name.as_bytes());
        let data = out.len();
        match new {
            Some(bytes) => out.extend_from_slice(bytes),
            None => {
                entry.read_to_end(&mut out).ok()?;
            }
        }
        let fields = common(u32::try_from(out.len() - data).ok()?)?;
        out[head + 4..head + 4 + fields.len()].copy_from_slice(&fields);

        directory.extend_from_slice(b"PK\x01\x02");
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&fields);
        // No comment, on the first disk, no attributes.
        directory.extend_from_slice(&[0; 10]);
        directory.extend_from_slice(&at.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let (at, size) = (u32::try_from(out.len()).ok()?, u32::try_from(directory.len()).ok()?);
    out.append(&mut directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&entries.to_le_bytes());
    out.extend_from_slice(&entries.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    Some(out)
}

/// The flag of an entry whose name is UTF-8.
const UTF8_NAME: u16 = 1 << 11;
/// The first of January 1980.
const EARLIEST_DAY: u16 = 1 << 5 | 1;

fn method_number(method: CompressionMethod) -> u16 {
    match method {
        CompressionMethod::Stored => 0,
        CompressionMethod::Deflated => 8,
        // Not read here either, so it goes on as it came.
        #[allow(deprecated)] // the variant is the only way to its number
        CompressionMethod::Unsupported(number) => number,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn package(parts: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes, method) in parts {
            let options = zip::write::SimpleFileOptions::default().compression_method(*method);
            w.start_file(*name, options).unwrap();
            w.write_all(bytes).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// The entries of a package in order: name, method, packed size and content,
    /// whose checksum the reader compares.
    fn entries(bytes: &[u8]) -> Vec<(String, CompressionMethod, u64, Vec<u8>)> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..archive.len()).map(|i| {
            let mut entry = archive.by_index(i).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (entry.name().unwrap().into_owned(), entry.compression(), entry.compressed_size(), content)
        }).collect()
    }

    #[test]
    fn a_part_is_replaced_and_the_others_are_copied_as_they_are() {
        let media = b"picture ".repeat(500);
        let original = package(&[
            ("[Content_Types].xml", b"<Types/>", CompressionMethod::Stored),
            ("word/document.xml", b"<old/>", CompressionMethod::Deflated),
            ("word/media/\u{e9}.png", &media, CompressionMethod::Deflated),
            ("empty", b"", CompressionMethod::Stored),
        ]);
        let new = b"<new part, longer/>".to_vec();
        let rebuilt = replace_parts(&original, &[("word/document.xml".into(), new.clone())]).unwrap();
        let mut want = entries(&original);
        want[1] = ("word/document.xml".into(), CompressionMethod::Stored, new.len() as u64, new);
        assert_eq!(entries(&rebuilt), want);
        assert!(want[2].2 < 200, "the picture stays compressed");
        // The parsers read by local headers too, so those have to agree.
        assert_eq!(entries(&replace_parts(&rebuilt, &[]).unwrap()), want);
    }

    #[test]
    #[cfg(feature = "pml")]
    fn the_parts_that_are_not_kept_are_gone() {
        let original = package(&[
            ("a.xml", &b"letters ".repeat(500), CompressionMethod::Deflated),
            ("media/large.png", &b"picture ".repeat(500), CompressionMethod::Stored),
            ("b.xml", b"<b/>", CompressionMethod::Stored),
        ]);
        let kept = keep_parts(&original, &|name| name.ends_with(".xml")).unwrap();
        let [first, _, last] = entries(&original).try_into().unwrap();
        assert_eq!(entries(&kept), [first, last]);
        assert!(kept.len() < 500);
    }

    #[test]
    fn what_is_no_package_is_not_rebuilt() {
        assert!(replace_parts(b"not a zip", &[]).is_none());
    }
}
