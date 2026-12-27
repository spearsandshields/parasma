//! Decompression-bomb guard: refuse a package whose parts inflate far beyond
//! what the file's size can justify, BEFORE any parser touches it. The same pass
//! refuses one whose elements are too many ([`MAX_WEIGHT`]), and leaves out those that
//! nest too deep ([`MAX_DEPTH`]).
//!
//! An OOXML package is a zip (ECMA-376 Part 2, Open Packaging Conventions), so a 255 KB `.docx` can
//! carry 100 MB of `word/document.xml`. Every later stage is linear in the
//! inflated size, so nothing downstream misbehaves — it is simply handed minutes
//! of work and hundreds of megabytes by a file that looked tiny. Measured on a
//! release build: 100 MB of text in a 255 KB package laid out 23,778 pages in
//! 217 s. The engine's memory budget (`setMemoryBudget`) stops layout, but only
//! after the whole part has been inflated and parsed.
//!
//! The rule is a compression-ratio limit: an entry that inflates to more than
//! [`MAX_RATIO`] times its compressed size is refused. Two refinements, both
//! deliberate:
//!
//! * A ratio judged from the first ~100 KiB of output gives false positives on
//!   real, repetitive spreadsheets. Here the ratio
//!   is only judged once an entry passes [`RATIO_FLOOR`]; below that, any ratio
//!   is cheap enough to accept.
//! * The counts are of bytes ACTUALLY inflated, never the sizes the central
//!   directory declares. A forged directory cannot hide a bomb: the `zip`
//!   crate refuses to inflate past an entry's declared size, so that entry
//!   fails to read and is left to the parser. Metering the real stream stops at
//!   the limit, so a refused bomb costs at most [`RATIO_FLOOR`] or the ratio budget of work.
//!
//! Cost on an ordinary document is one extra inflate pass over the package, and
//! one pass over the tags of its parts.
//! A package that is not a readable zip passes untouched: the format parser
//! reports its own, more specific error.

use std::collections::HashSet;
use std::fmt;
use std::io::{self, Cursor, Write};

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::engine::opc::{part_key, xml_in_utf8};
use crate::engine::repack::replace_parts;

/// Largest accepted inflated-to-compressed ratio for an entry past
/// [`RATIO_FLOOR`]. Real XML parts compress roughly 5–30×, so 100 leaves margin.
const MAX_RATIO: u64 = 100;

/// Inflated size below which an entry's ratio is not judged.
const RATIO_FLOOR: u64 = 4 * 1024 * 1024;

/// Ceiling on the inflated size of the whole package. Stays well inside the
/// ~1.5 GiB transient headroom the memory ledger reserves above the layout
/// budget (`docs/memory-architecture.md`, "The budget-headroom invariant").
const MAX_TOTAL: u64 = 1024 * 1024 * 1024;

/// The most XML in a document or a presentation. Its text takes about four times as
/// much memory while it is read (measured). Workbooks are larger, one of the tests
/// has 444 MB of it, and end at [`MAX_TOTAL`]. Of 2,266 test documents and presentations
/// the largest has 15 MB.
const MAX_XML: u64 = 256 * 1024 * 1024;

/// The most that the elements of a package weigh together. What the parsers make of
/// one takes up to 280 bytes, an empty one too, and up to 50 for one of a cell, which
/// is in a workbook by the million (measured in the shipped wasm). So one of a cell
/// weighs 1 and any other 5, and this is about 2 GB. The largest test document weighs
/// 2.2 million, and the largest test workbook 22 million.
const MAX_WEIGHT: u64 = 40_000_000;

/// How deep the elements of a part may nest. The parsers and the layout go down
/// one call for each level, and a stack that overflows ends the whole viewer
/// with an error that nothing can catch. In a browser the first of them did at
/// 520 elements, in an effect of a slide, and Word's tables at 770. The parser
/// takes 256 for what it keeps as raw XML. Of 1,200 test files the deepest that
/// is not made to break readers nests 52.
const MAX_DEPTH: usize = 256;

/// Why a package was refused. The `Display` text is the load error the
/// integrator sees.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PackageLimit {
    /// One part inflates past `MAX_RATIO` × its compressed size.
    Ratio { part: String },
    /// All parts together, or their XML, inflate past so many MiB.
    Total { mib: u64 },
    /// The elements weigh more than `MAX_WEIGHT`.
    Elements,
    /// The elements of one part nest deeper than `MAX_DEPTH`, and it cannot do without them.
    Depth { part: String },
}

impl fmt::Display for PackageLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackageLimit::Ratio { part } => write!(
                f,
                "package refused: part `{part}` expands to more than {MAX_RATIO}x its compressed size \
                 (decompression-bomb guard)"
            ),
            PackageLimit::Total { mib } => {
                write!(f, "package refused: its parts expand to more than {mib} MiB (decompression-bomb guard)")
            }
            PackageLimit::Elements => write!(f, "package refused: its parts have too many elements"),
            PackageLimit::Depth { part } => {
                write!(f, "package refused: the elements of part `{part}` nest more than {MAX_DEPTH} deep")
            }
        }
    }
}

/// What a package holds the most of.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Holds {
    /// A document, a presentation.
    Text,
    /// A workbook.
    Cells,
}

impl Holds {
    fn most_xml(self) -> u64 {
        if self == Holds::Text { MAX_XML } else { MAX_TOTAL }
    }
}

/// `bytes` within the shipping limits. A package whose elements nest too deep is one without
/// those: what is in them goes with them, and what is around them stays. All readers take an
/// element that is not there for one that the file does not have.
///
/// Declared: nothing on the page says that something is missing, only the console does.
pub(crate) fn within_limits(bytes: Vec<u8>, holds: Holds) -> Result<Vec<u8>, PackageLimit> {
    let refused = match check(&bytes, holds) {
        Ok(_) => return Ok(bytes),
        Err(refused @ PackageLimit::Depth { .. }) => refused,
        Err(refused) => return Err(refused),
    };
    let mut cuts = Vec::new();
    check_with(&bytes, holds, MAX_TOTAL, holds.most_xml(), MAX_WEIGHT, Some(&mut cuts))?;
    let bytes = replace_parts(&bytes, &cuts).ok_or(refused)?;
    check(&bytes, holds)?;
    crate::console_warn(&format!("elements that nest more than {MAX_DEPTH} deep are left out of `{}`", cuts[0].0));
    Ok(bytes)
}

/// Check `bytes` against the shipping limits. Returns how deep the elements of
/// its parts nest at the most.
pub(crate) fn check(bytes: &[u8], holds: Holds) -> Result<usize, PackageLimit> {
    check_with(bytes, holds, MAX_TOTAL, holds.most_xml(), MAX_WEIGHT, None)
}

/// The parts whose elements nest too deep go into `cuts` without those, and are refused if
/// there is none.
fn check_with(
    bytes: &[u8],
    holds: Holds,
    max_total: u64,
    max_xml: u64,
    max_weight: u64,
    mut cuts: Option<&mut Vec<(String, Vec<u8>)>>,
) -> Result<usize, PackageLimit> {
    let (mut deepest, mut xml, mut weight) = (0, 0, 0);
    let (mut seen, mut cut_bytes) = (HashSet::new(), 0);
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return Ok(deepest);
    };
    let mut total = 0u64;
    let mut meter = Meter { part: Vec::new(), limit: 0 };
    for i in 0..archive.len() {
        // An entry that cannot be read fails for the parser too, if it asks for
        // it. It may not, so the entries after it are checked all the same.
        let Ok(mut entry) = archive.by_index(i) else { continue };
        let per_entry = entry.compressed_size().saturating_mul(MAX_RATIO).max(RATIO_FLOOR);
        // By its name a part ends before all of it is in the memory. By what is in it
        // XML counts below, whatever its name.
        let named_xml = entry.name().is_ok_and(|name| part_key(&name).ends_with(".xml"));
        let (left, most) = match named_xml && max_xml - xml < max_total - total {
            true => (max_xml - xml, max_xml),
            false => (max_total - total, max_total),
        };
        let too_much = PackageLimit::Total { mib: most / (1024 * 1024) };
        meter.part.clear();
        meter.limit = per_entry.min(left);
        let copied = io::copy(&mut entry, &mut meter);
        let inflated = meter.part.len() as u64;
        if inflated > meter.limit {
            return Err(if left < per_entry {
                too_much
            } else {
                PackageLimit::Ratio { part: entry.name().map(|n| n.into_owned()).unwrap_or_default() }
            });
        }
        total += inflated;
        if copied.is_err() {
            // A corrupt stream, a CRC mismatch, or an entry longer than its declared
            // size: the parser gets none of it either.
            continue;
        }
        // What the reader reads of it, or one in UTF-16 would hide its elements.
        meter.part = xml_in_utf8(std::mem::take(&mut meter.part));
        let mut elements = Elements::of(&meter.part, holds, max_weight - weight);
        let name = |entry: &zip::read::ZipFile<_>| entry.name().map(|name| name.into_owned()).unwrap_or_default();
        // Of two entries with one name the first is the part, so none is cut in its place.
        let is_part = cuts.is_some() && seen.insert(part_key(&name(&entry)));
        if elements.deepest > MAX_DEPTH {
            // All cuts are held at once.
            cut_bytes += meter.part.len() as u64;
            let fits = is_part && cut_bytes <= MAX_XML;
            let cut = cuts.as_mut().filter(|_| fits).and_then(|cuts| Some((cuts, without_the_deepest(&meter.part)?)));
            let Some((cuts, cut)) = cut else { return Err(PackageLimit::Depth { part: name(&entry) }) };
            elements = Elements::of(&cut, holds, max_weight - weight);
            cuts.push((name(&entry), cut));
        }
        deepest = deepest.max(elements.deepest);
        weight += elements.weight;
        if weight > max_weight {
            return Err(PackageLimit::Elements);
        }
        xml += elements.bytes;
        if xml > max_xml {
            return Err(PackageLimit::Total { mib: max_xml / (1024 * 1024) });
        }
    }
    Ok(deepest)
}

/// A sink that keeps a part and fails once one more byte than `limit` arrives,
/// so a bomb is abandoned as soon as it crosses the limit.
struct Meter {
    part: Vec<u8>,
    limit: u64,
}

/// What a part has of elements.
#[derive(Default)]
struct Elements {
    /// How deep they nest, up to one more than [`MAX_DEPTH`].
    deepest: usize,
    /// What they weigh ([`MAX_WEIGHT`]), up to a little over what was asked for.
    weight: u64,
    /// How far into the part they go.
    bytes: u64,
}

impl Elements {
    /// Those of `part`, until they nest too deep or weigh more than `most`.
    ///
    /// It is read with the reader that the parsers use, so that both see the same
    /// tags: a tag that only one of them sees could hide the depth from this check.
    /// As some of them do, it lets an end tag close an element of another name.
    ///
    /// Any part can be named as one of XML, so all are read. In a picture there are
    /// tags by chance, until one breaks the syntax; those whose name is not text
    /// are no elements that a parser goes into.
    fn of(part: &[u8], holds: Holds, most: u64) -> Self {
        let mut reader = Reader::from_reader(part);
        reader.config_mut().check_end_names = false;
        let is_text = |name: &[u8]| {
            name.iter().all(u8::is_ascii_graphic)
                || std::str::from_utf8(name).is_ok_and(|name| !name.contains(char::is_control))
        };
        // Whether each open element counts.
        let mut open: Vec<bool> = Vec::new();
        let mut now = 0;
        // Whether these are the records of a pivot table (§18.10.1.68), of which a
        // workbook can have millions. Nothing reads them.
        let mut records = false;
        let mut found = Self::default();
        while found.deepest <= MAX_DEPTH && found.weight <= most {
            let (tag, is_empty) = match reader.read_event() {
                Ok(Event::Start(tag)) => (tag, false),
                Ok(Event::Empty(tag)) => (tag, true),
                Ok(Event::End(_)) => {
                    now -= usize::from(open.pop() == Some(true));
                    found.bytes = reader.buffer_position();
                    continue;
                }
                Ok(Event::Eof) | Err(_) => break,
                Ok(_) => continue,
            };
            let name = tag.name();
            if open.is_empty() {
                records = holds == Holds::Cells && name.local_name().as_ref() == b"pivotCacheRecords";
            }
            found.weight += match (holds, name.local_name().as_ref()) {
                (Holds::Text, _) => 5,
                (_, b"r") if records && open.len() == 1 => 0,
                (_, b"x" | b"n" | b"s" | b"d" | b"b" | b"e" | b"m") if records && open.len() == 2 => 0,
                (_, b"c" | b"v" | b"f" | b"is" | b"t") => 1,
                _ => 5,
            };
            let counts = is_text(name.as_ref());
            found.deepest = found.deepest.max(now + usize::from(counts));
            if !is_empty {
                open.push(counts);
                now += usize::from(counts);
            }
            found.bytes = reader.buffer_position();
        }
        found
    }
}

/// `part` without the elements that nest deeper than [`MAX_DEPTH`], or `None` where one of
/// them does not end. It is read as [`Elements::of`] reads it.
fn without_the_deepest(part: &[u8]) -> Option<Vec<u8>> {
    // The reader does not count the mark in its place.
    let part = part.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(part);
    let mut reader = Reader::from_reader(part);
    reader.config_mut().check_end_names = false;
    let (mut cut, mut from, mut depth) = (Vec::with_capacity(part.len()), 0, 0);
    loop {
        let at = reader.buffer_position() as usize;
        let event = reader.read_event();
        let after = reader.buffer_position() as usize;
        match event {
            Ok(Event::Start(_)) => {
                depth += 1;
                if depth == MAX_DEPTH + 1 {
                    cut.extend_from_slice(&part[from..at]);
                }
            }
            Ok(Event::Empty(_)) if depth == MAX_DEPTH => {
                cut.extend_from_slice(&part[from..at]);
                from = after;
            }
            Ok(Event::End(_)) => {
                if depth == MAX_DEPTH + 1 {
                    from = after;
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    if depth > MAX_DEPTH {
        return None;
    }
    cut.extend_from_slice(&part[from..]);
    Some(cut)
}

impl Write for Meter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.part.extend_from_slice(buf);
        if self.part.len() as u64 > self.limit {
            return Err(io::Error::other("inflate limit reached"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn package(parts: &[(&str, Vec<u8>)], method: zip::CompressionMethod) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(method);
        for (name, data) in parts {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn nesting(part: &[u8]) -> usize {
        Elements::of(part, Holds::Text, MAX_WEIGHT).deepest
    }

    fn deflated(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
        package(parts, zip::CompressionMethod::Deflated)
    }

    #[test]
    fn ordinary_package_passes() {
        let xml = b"<w:document><w:body><w:p/></w:body></w:document>".to_vec();
        assert_eq!(check(&deflated(&[("word/document.xml", xml)]), Holds::Text), Ok(3));
    }

    #[test]
    fn highly_compressible_part_below_the_floor_passes() {
        let bytes = deflated(&[("word/document.xml", vec![b'A'; 3 * 1024 * 1024])]);
        assert_eq!(check(&bytes, Holds::Text), Ok(0));
    }

    #[test]
    fn highly_compressible_part_above_the_floor_is_refused() {
        let bytes = deflated(&[("word/document.xml", vec![b'A'; 5 * 1024 * 1024])]);
        assert_eq!(check(&bytes, Holds::Text), Err(PackageLimit::Ratio { part: "word/document.xml".into() }));
    }

    #[test]
    fn total_ceiling_counts_every_part() {
        // Stored parts have ratio 1, so only the total can refuse them.
        let parts = [("a.xml", vec![b'x'; 600]), ("b.xml", vec![b'y'; 600])];
        let bytes = package(&parts, zip::CompressionMethod::Stored);
        assert_eq!(check_with(&bytes, Holds::Text, 2000, 2000, MAX_WEIGHT, None), Ok(0));
        assert_eq!(check_with(&bytes, Holds::Text, 1000, 2000, MAX_WEIGHT, None), Err(PackageLimit::Total { mib: 0 }));
    }

    /// XML has a limit of its own, whatever its part is called; a picture has not.
    #[test]
    fn xml_is_counted_whatever_its_name() {
        let check = |name: &str, part: String| {
            let bytes = package(&[(name, part.into_bytes())], zip::CompressionMethod::Stored);
            check_with(&bytes, Holds::Text, 1 << 30, 1000, MAX_WEIGHT, None)
        };
        let text = |n| format!("<a>{}</a>", "x".repeat(n));
        assert_eq!(check("a.xml", text(900)), Ok(1));
        for name in ["a.xml", "a.bin"] {
            assert_eq!(check(name, text(1100)), Err(PackageLimit::Total { mib: 0 }), "{name}");
        }
        assert_eq!(check("a.bmp", "x".repeat(5000)), Ok(0));
    }

    /// Those of a cell weigh less, in a workbook, and the records of a pivot table
    /// nothing. Only where they stand in such a part: a parser reads any part that
    /// a package names, whatever its root is.
    #[test]
    fn elements_have_a_weight() {
        let weight = |xml: &str, holds| Elements::of(xml.as_bytes(), holds, MAX_WEIGHT).weight;
        let sheet = "<sheetData><row><c><v>1</v></c><c><is><t>x</t></is></c></row></sheetData>";
        assert_eq!((weight(sheet, Holds::Cells), weight(sheet, Holds::Text)), (15, 35));
        let records = |inner: &str| format!("<pivotCacheRecords>{inner}</pivotCacheRecords>");
        let record = records(&r#"<r><x v="1"/><n v="2"/></r>"#.repeat(9));
        assert_eq!((weight(&record, Holds::Cells), weight(&record, Holds::Text)), (5, 140));
        assert_eq!(weight(&records("<si><r/><r/></si>"), Holds::Cells), 20);
        let xml = "<w:p/>".repeat(100);
        let bytes = deflated(&[("a", xml.clone().into_bytes()), ("b", xml.into_bytes())]);
        let check = |most| check_with(&bytes, Holds::Text, MAX_TOTAL, MAX_XML, most, None);
        assert_eq!((check(1000), check(999)), (Ok(1), Err(PackageLimit::Elements)));
    }

    #[test]
    fn forged_declared_size_does_not_hide_a_bomb() {
        let data = vec![b'A'; 5 * 1024 * 1024];
        let mut bytes = deflated(&[("word/document.xml", data)]);
        // Forge the uncompressed size to 16 bytes: local header (+22), central directory (+24).
        let forge = |bytes: &mut Vec<u8>, sig: &[u8; 4], off: usize| {
            let at = bytes.windows(4).position(|w| w == sig).unwrap() + off;
            bytes[at..at + 4].copy_from_slice(&16u32.to_le_bytes());
        };
        forge(&mut bytes, b"PK\x03\x04", 22);
        forge(&mut bytes, b"PK\x01\x02", 24);
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes[..])).unwrap();
        assert_eq!(archive.decompressed_size(), Some(16), "the forgery took");
        assert!(io::copy(&mut archive.by_index(0).unwrap(), &mut io::sink()).is_err(), "zip stops at the declared size");
        assert_eq!(check(&bytes, Holds::Text), Ok(0), "the read error is left to the parser");
    }

    #[test]
    fn nesting_is_that_of_the_elements() {
        let deepest = |xml: &str| nesting(xml.as_bytes());
        assert_eq!(deepest("<?xml version='1.0'?>\n<a><b/><c><d x='1'>1 &lt; 2</d></c></a>"), 3);
        assert_eq!(deepest("\u{FEFF}<a x='/'><b y=\"</a>/>\"><c/><c/></b></a>"), 3);
        assert_eq!(deepest("<a><!-- <b><b><b> -- > --><![CDATA[<b><b> ]] > ]]><b></b></a>"), 2);
        assert_eq!(deepest(""), 0);
    }

    /// What the parsers read over must not hide elements that they go into.
    #[test]
    fn nothing_hides_how_deep_elements_nest() {
        for hidden in ["<?x ></a>?>", "<!-- ></a>-->", "<![CDATA[></a>]]>", "<b></c>", "<!DOCTYPE a [<!ENTITY b \"></a>\">]>"] {
            assert_eq!(nesting(format!("<a>{hidden}").repeat(300).as_bytes()), MAX_DEPTH + 1, "{hidden}");
        }
        assert_eq!(nesting(("\u{89}PNG".to_string() + &"<a>".repeat(300)).as_bytes()), MAX_DEPTH + 1);
    }

    /// The bytes of a picture hold tags by chance.
    #[test]
    fn pictures_do_not_nest() {
        let mut x = 1_u64;
        for _ in 0..200 {
            let noise: Vec<u8> = (0..200_000)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x >> 32) as u8
                })
                .collect();
            assert!(nesting(&noise) < 20);
        }
    }

    /// The parser opens the parts it needs, not the damaged one before them.
    #[test]
    fn an_unreadable_entry_does_not_end_the_check() {
        let deep = "<a>".repeat(300).into_bytes();
        let mut bytes = package(&[("junk", b"junk-junk".to_vec()), ("word/document.xml", deep)], zip::CompressionMethod::Stored);
        let at = bytes.windows(9).position(|w| w == b"junk-junk").unwrap();
        bytes[at] = b'x';
        assert_eq!(check(&bytes, Holds::Text), Err(PackageLimit::Depth { part: "word/document.xml".into() }));
    }

    /// The parsers would overflow the stack over it, which ends the test run too.
    #[test]
    fn elements_that_nest_too_deep_are_refused() {
        let nested = |n: usize| ("<a>".repeat(n) + &"</a>".repeat(n)).into_bytes();
        assert_eq!(check(&deflated(&[("word/header1.xml", nested(MAX_DEPTH))]), Holds::Text), Ok(MAX_DEPTH));
        let refused = Err(PackageLimit::Depth { part: "word/header1.xml".into() });
        assert_eq!(check(&deflated(&[("word/header1.xml", nested(MAX_DEPTH + 1))]), Holds::Text), refused);
        let types = b"<Types/>".to_vec();
        let document = |xml| crate::repair::checked_docx(deflated(&[("[Content_Types].xml", types.clone()), ("word/document.xml", xml)]));
        assert!(document("<a>".repeat(MAX_DEPTH + 1).into_bytes()).is_err(), "nothing says where the deepest one ends");
        let tables = "<w:tbl><w:tr><w:tc>".repeat(100) + &"</w:tc></w:tr></w:tbl>".repeat(100);
        assert!(document(tables.into_bytes()).is_ok(), "the innermost tables are cut");
    }

    /// Each element that nests too deep is left out with all that is in it, and nothing else.
    #[test]
    fn a_part_can_do_without_its_deepest_elements() {
        let around = |inner: &str| "<a x='/>'>".repeat(MAX_DEPTH) + inner + &"</a>".repeat(MAX_DEPTH);
        let of = |xml: &str| without_the_deepest(xml.as_bytes()).map(|cut| String::from_utf8(cut).unwrap());
        for (inner, left) in [
            ("1<b>2<c/>3</b>4<b/>5<!-- <b> --><![CDATA[<b>]]>6", "145<!-- <b> --><![CDATA[<b>]]>6"),
            ("&amp;<b><b></b></b><b></c>&lt;", "&amp;&lt;"),
            ("no more", "no more"),
        ] {
            let cut = of(&around(inner)).expect("it ends");
            assert_eq!(cut, around(left));
            assert_eq!(nesting(cut.as_bytes()), MAX_DEPTH);
            assert_eq!(of(&format!("\u{FEFF}<?xml version='1.0'?>{}", around(inner))), Some(format!("<?xml version='1.0'?>{}", around(left))));
        }
        assert_eq!(of(&"<a>".repeat(MAX_DEPTH + 1)), None);
    }

    /// Of two entries with one name only the first is read, so what is cut from the other must
    /// not stand in its place.
    #[test]
    fn the_cut_is_that_of_the_part_that_is_read() {
        let nested = |text: &str, n: usize| format!("{}{text}{}", "<a>".repeat(n), "</a>".repeat(n)).into_bytes();
        let cut = |parts: &[(&str, Vec<u8>)]| within_limits(deflated(parts), Holds::Text);
        assert_eq!(cut(&[("A.xml", nested("", 2)), ("a.xml", nested("", 300))]), Err(PackageLimit::Depth { part: "a.xml".into() }));
        let bytes = cut(&[("a.xml", nested("", 300)), ("b.xml", nested("", 300)), ("c.xml", nested("c", 9))]).expect("a package");
        assert_eq!(check(&bytes, Holds::Text), Ok(MAX_DEPTH));
        let bytes = deflated(&[("a.xml", nested("", 9))]);
        assert_eq!(within_limits(bytes.clone(), Holds::Text), Ok(bytes), "as it is");
    }

    #[test]
    fn not_a_zip_is_left_to_the_parser() {
        assert_eq!(check(b"not a zip", Holds::Text), Ok(0));
    }
}
