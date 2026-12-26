//! What the file has for a text of a cell (`t`, §18.4.12), read as that text.

use std::ops::Deref;
use std::rc::Rc;

use ooxml_sml::types::RichString;

use crate::engine::numfmt::{cell_text, MAX_CELL_CHARS};
use crate::engine::raw_xml::decode_char_refs;

use super::format::CellFont;
use super::index::attr_val;
use super::runs::{Run, Runs};

/// The text of a cell: its letters, and its runs, if parts of it have fonts of their own.
///
/// Two texts with the same letters are the same, whatever their fonts are: the rules of a
/// sheet, its filters and its formulas compare what a text says.
#[derive(Debug, Clone)]
pub(crate) struct CellString {
    pub(super) letters: Rc<str>,
    /// As few bytes as can be where there are none: a workbook can have a million strings.
    pub(super) runs: Option<Rc<Runs>>,
}

impl CellString {
    /// The parts of it that are in one font each, in a cell with the font `own`: where each ends,
    /// and its font. There is at least one.
    pub(super) fn parts<'a>(&'a self, own: &'a Rc<CellFont>) -> Vec<(usize, &'a Rc<CellFont>)> {
        let mut parts: Vec<(usize, &Rc<CellFont>)> = Vec::new();
        for Run { end, font } in self.runs.iter().flat_map(|runs| &runs.list) {
            let font = font.as_ref().unwrap_or(own);
            match parts.last_mut() {
                Some(last) if last.1 == font => last.0 = *end,
                _ => parts.push((*end, font)),
            }
        }
        if parts.is_empty() {
            parts.push((self.len(), own));
        }
        parts
    }

    /// Whether a run of it can need a row that is higher than the default.
    pub(super) fn raises(&self) -> bool {
        self.runs.as_ref().is_some_and(|runs| runs.raises)
    }
}

impl<T: Into<Rc<str>>> From<T> for CellString {
    /// In one font.
    fn from(letters: T) -> Self {
        CellString { letters: letters.into(), runs: None }
    }
}

impl Deref for CellString {
    type Target = str;

    fn deref(&self) -> &str {
        &self.letters
    }
}

impl PartialEq for CellString {
    fn eq(&self, other: &Self) -> bool {
        self.letters == other.letters
    }
}

/// The text of a cell that the file has as `written`, no longer than one of Excel is
/// ([`cell_text`]).
///
/// It is an escaped string (§22.9.2.19): `_xHHHH_` stands for the UTF-16 unit with that
/// number, so that `_x000D_` is a carriage return, and `_x005F_x000D_` is `_x000D_`,
/// "to store the literal form" (§22.4.2.4). Measured in Excel for Mac in shared and in
/// inline strings; the result of a formula has the same type (§18.3.1.96). Declared: half
/// a surrogate pair is U+FFFD, as there is no character for it.
pub(super) fn read(written: &str) -> Rc<str> {
    // Most texts have no such thing, and a look for one byte takes the least time.
    if !written.as_bytes().contains(&b'_') {
        return cell_text(written).into();
    }
    let mut units = Vec::new();
    let mut rest = written;
    // A character has two units at most, so what comes after is cut off anyway.
    while let Some(c) = rest.chars().next().filter(|_| units.len() < 2 * MAX_CELL_CHARS) {
        let len = match escaped(rest) {
            Some(unit) => {
                units.push(unit);
                "_xHHHH_".len()
            }
            None => {
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                c.len_utf8()
            }
        };
        rest = &rest[len..];
    }
    cell_text(&String::from_utf16_lossy(&units)).into()
}

/// The text of a shared or an inline string (§18.4.8, §18.3.1.53): that of its `<t>` and of its
/// runs, one after another. And where each of them ends, if there are runs. The later ones can do
/// so after the end of the text, or be missing.
pub(super) fn read_runs(string: &RichString) -> (Rc<str>, Vec<usize>) {
    let whole = read(string.cell_type.as_deref().unwrap_or_default());
    if string.reference.is_empty() {
        return (whole, Vec::new());
    }
    let mut text = whole.to_string();
    let mut ends = vec![text.len()];
    for run in &string.reference {
        // A character has four bytes at most, so what comes after is cut off anyway.
        if text.len() >= 4 * MAX_CELL_CHARS {
            break;
        }
        text.push_str(&read(&run.cell_type));
        ends.push(text.len());
    }
    (cell_text(&text).into(), ends)
}

/// The number of the `_xHHHH_` that `text` begins with.
fn escaped(text: &str) -> Option<u16> {
    let hex = text.strip_prefix("_x")?.get(..5)?.strip_suffix('_')?;
    // `from_str_radix` takes a sign too.
    hex.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u16::from_str_radix(hex, 16).ok())?
}

/// Takes the white space at both ends away from the text of the element whose start tag
/// is `xml[tag..=end]`, unless the file asks to keep it (`xml:space`, §18.4.12). Excel
/// for Mac does so, in each run of a text by itself (measured in shared strings), though
/// to XML it is a part of the text.
///
/// The parser does not tell what the file asks. So the white space goes where it means
/// nothing, before the `>` of the tags around the text, and all stays in its place.
pub(super) fn trim(xml: &mut [u8], tag: usize, end: usize) {
    let is_space = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let Some(len) = xml[end + 1..].iter().position(|&b| b == b'<') else { return };
    let foot = end + 1 + len;
    let text = &xml[end + 1..foot];
    if !text.first().is_some_and(is_space) && !text.last().is_some_and(is_space) {
        return;
    }
    let start_tag = std::str::from_utf8(&xml[tag..=end]).unwrap_or("");
    // After `<t/>` comes no text of it, and CDATA or a comment is no white space.
    if start_tag.ends_with("/>") || !xml[foot..].starts_with(b"</") || attr_val(start_tag, "space") == Some("preserve") {
        return;
    }
    let before = text.iter().take_while(|b| is_space(b)).count();
    let after = text[before..].iter().rev().take_while(|b| is_space(b)).count();
    let Some(close) = xml[foot..].iter().position(|&b| b == b'>') else { return };
    xml[end..end + before].fill(b' ');
    xml[end + before] = b'>';
    xml.copy_within(foot..foot + close, foot - after);
    xml[foot + close - after..foot + close].fill(b' ');
}

/// Writes out the characters that the text of the element with the start tag `xml[tag..=end]`
/// names by their numbers (XML 1.0 §4.1), as in `&#10;`: the parser leaves those out. All stays
/// in its place, as with [`trim`].
pub(super) fn write_characters(xml: &mut [u8], tag: usize, end: usize) {
    let len = xml[end + 1..].iter().position(|&b| b == b'<').unwrap_or(0);
    let foot = end + 1 + len;
    let Some(text) = std::str::from_utf8(&xml[end + 1..foot]).ok().filter(|text| text.contains("&#")) else { return };
    if xml[tag..=end].ends_with(b"/>") {
        return;
    }
    let mut written = String::with_capacity(len);
    let mut rest = text;
    while let Some(at) = rest.find("&#") {
        written.push_str(&rest[..at]);
        rest = &rest[at..];
        let whole = rest.find(';').map_or(rest.len(), |semicolon| semicolon + 1);
        // These two would begin a tag or a name.
        match &*decode_char_refs(&rest[..whole]) {
            "<" => written.push_str("&lt;"),
            "&" => written.push_str("&amp;"),
            character => written.push_str(character),
        }
        rest = &rest[whole..];
    }
    written.push_str(rest);
    // No character is longer than its number.
    let start = foot - written.len();
    xml[end..start].fill(b' ');
    xml[start - 1] = b'>';
    xml[start..foot].copy_from_slice(written.as_bytes());
}
