//! The table styles that a table can name: those that the workbook defines, and the built-in
//! ones, which "shall be supported by applications that implement table styles" (§18.8.40). A
//! file names these and does not have them; Annex G does.

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_sml::types::{BorderStyle, Color, STTableStyleType, Stylesheet, TableStyleElement};

use crate::engine::raw_xml::decode_char_refs;

use super::fill::CellFill;
use super::format::{line, MAX_RECORDS};
use super::look::{Dxf, Part};
use super::model::ColorCtx;
use super::table::{TableStyle, ELEMENTS};

/// The table styles of a workbook, by their names in lower case, as measured in Excel for
/// Mac: "tablestylemedium2" is a name of Medium 2.
pub(super) struct TableStyles<'a> {
    /// Those of the workbook, and the built-in ones that were asked for.
    named: HashMap<String, Rc<TableStyle>>,
    colors: &'a ColorCtx,
}

impl<'a> TableStyles<'a> {
    /// `dxfs` are the differential formats of the workbook. Declared: of two styles with one
    /// name the first counts.
    ///
    /// A table can name any of them. `@pivot` and `@table` only say in which lists an
    /// application shows a style (§18.8.40). In Excel for Mac even a table with a built-in
    /// style of pivot tables (Annex G too) shows that. DEVIATION: those are not known here,
    /// and such a table shows none.
    pub(super) fn read(stylesheet: &Stylesheet, dxfs: &[Rc<Dxf>], colors: &'a ColorCtx) -> Self {
        let mut named = HashMap::new();
        for style in stylesheet.table_styles.iter().flat_map(|l| &l.table_style).take(MAX_RECORDS) {
            // A built-in style can be "written on the tableStyle record" with no elements.
            if !style.table_style_element.is_empty() {
                let made = || Rc::new(TableStyle::of(&style.table_style_element, dxfs));
                named.entry(decode_char_refs(&style.name).to_lowercase()).or_insert_with(made);
            }
        }
        TableStyles { named, colors }
    }

    /// The style that `name` means, as a file writes it. One of the workbook goes before a
    /// built-in one.
    pub(super) fn get(&mut self, name: &str) -> Option<Rc<TableStyle>> {
        let name = decode_char_refs(name).to_lowercase();
        if let Some(style) = self.named.get(&name) {
            return Some(style.clone());
        }
        let style = Rc::new(built_in(&name, self.colors)?);
        self.named.insert(name, style.clone());
        Some(style)
    }
}

impl TableStyle {
    /// One that a workbook defines. An element that names a format that is not there says
    /// nothing, but a stripe is still as wide as it says. Declared: of two elements of one
    /// type the last counts, and a stripe of no rows or columns has one.
    fn of(elements: &[TableStyleElement], dxfs: &[Rc<Dxf>]) -> Self {
        use STTableStyleType as T;
        let mut style = TableStyle { looks: Default::default(), stripes: [1; 4] };
        for element in elements {
            let place = match element.r#type {
                T::WholeTable => 0,
                T::FirstColumnStripe => 1,
                T::SecondColumnStripe => 2,
                T::FirstRowStripe => 3,
                T::SecondRowStripe => 4,
                T::LastColumn => 5,
                T::FirstColumn => 6,
                T::HeaderRow => 7,
                T::TotalRow => 8,
                T::FirstHeaderCell => 9,
                T::LastHeaderCell => 10,
                T::FirstTotalCell => 11,
                T::LastTotalCell => 12,
                // The others are for pivot tables.
                _ => continue,
            };
            style.looks[place] = element.dxf_id.and_then(|id| dxfs.get(id as usize)).cloned();
            if let Some(size) = place.checked_sub(1).and_then(|stripe| style.stripes.get_mut(stripe)) {
                *size = element.size.unwrap_or(1).clamp(1, MOST_IN_STRIPE);
            }
        }
        style
    }
}

/// A stripe over all rows of a sheet.
const MOST_IN_STRIPE: u32 = 1 << 20;

/// The 60 styles, from Light 1 to Dark 11: those that differ in the accent alone are one.
///
/// Two bytes say which elements of a [`TableStyle`] there are, the first in the lowest bit.
/// Each that is there begins with a byte: 1 for bold, 2 for a colour of text, 4 for a fill,
/// and from the fourth bit on how many kinds of lines it has. The colour of the text and that
/// of the fill follow, and two bytes for each kind of line: which of the six it is
/// ([`Part::Line`]), a bit for each, and in the upper two bits thin, medium, thick or double,
/// then its colour.
///
/// A colour is light 1, dark 1, the accent, or the one after it, in the upper four bits, and
/// a place in [`TINTS`].
const STYLES: [&[u8]; 18] = [
    // Light 1
    b"\xeb\x01\x0a\x10\x0c\x10\x04\x06\x04\x06\x03\x10\x03\x10\x0b\x10\x08\x10\x0b\x10\x04\x10",
    // Light 2 to 7
    b"\xeb\x01\x0a\x24\x0c\x20\x04\x23\x04\x23\x03\x24\x03\x24\x0b\x24\x08\x20\x0b\x24\x04\x20",
    // Light 8
    b"\xff\x01\x0a\x10\x0f\x10\x08\x01\x10\x08\x01\x10\x08\x04\x10\x08\x04\x10\x03\x10\x03\x10\x07\x00\x10\x0b\x10\xc4\x10",
    // Light 9 to 14
    b"\xff\x01\x0a\x10\x0f\x20\x08\x01\x20\x08\x01\x20\x08\x04\x20\x08\x04\x20\x03\x10\x03\x10\x07\x00\x20\x0b\x10\xc4\x20",
    // Light 15
    b"\xeb\x01\x0a\x10\x3f\x10\x04\x06\x04\x06\x03\x10\x03\x10\x0b\x10\x48\x10\x0b\x10\xc4\x10",
    // Light 16 to 21
    b"\xeb\x01\x0a\x10\x3f\x20\x04\x23\x04\x23\x03\x10\x03\x10\x0b\x10\x48\x20\x0b\x10\xc4\x20",
    // Medium 1
    b"\xeb\x01\x0a\x10\x2f\x10\x04\x06\x04\x06\x03\x10\x03\x10\x07\x00\x10\x0b\x10\xc4\x10",
    // Medium 2 to 7
    b"\xeb\x01\x0a\x10\x2f\x21\x04\x23\x04\x23\x03\x10\x03\x10\x07\x00\x20\x0b\x10\xc4\x20",
    // Medium 8
    b"\xeb\x01\x0e\x10\x06\x30\x00\x04\x07\x04\x07\x07\x00\x10\x07\x00\x10\x0f\x00\x10\x88\x00\x0f\x00\x10\x84\x00",
    // Medium 9 to 14
    b"\xeb\x01\x0e\x10\x23\x30\x00\x04\x22\x04\x22\x07\x00\x20\x07\x00\x20\x0f\x00\x20\x88\x00\x0f\x00\x20\x84\x00",
    // Medium 15
    b"\xeb\x01\x12\x10\x33\x10\x4c\x10\x04\x06\x04\x06\x07\x00\x10\x07\x00\x10\x0f\x00\x10\x48\x10\x08\xc4\x10",
    // Medium 16 to 21
    b"\xeb\x01\x0a\x10\x4c\x10\x04\x06\x04\x06\x07\x00\x20\x07\x00\x20\x0f\x00\x20\x48\x10\x08\xc4\x10",
    // Medium 22
    b"\xeb\x01\x0e\x10\x06\x3f\x10\x04\x07\x04\x07\x03\x10\x03\x10\x03\x10\x0b\x10\x44\x10",
    // Medium 23 to 28
    b"\xeb\x01\x0e\x10\x23\x3f\x21\x04\x22\x04\x22\x03\x10\x03\x10\x03\x10\x0b\x10\x44\x20",
    // Dark 1
    b"\xeb\x01\x06\x00\x1a\x04\x19\x04\x19\x0f\x00\x19\x41\x00\x0f\x00\x19\x42\x00\x0f\x00\x10\x48\x00\x0f\x00\x18\x44\x00",
    // Dark 2 to 7
    b"\xeb\x01\x06\x00\x20\x04\x24\x04\x24\x0f\x00\x24\x41\x00\x0f\x00\x24\x42\x00\x0f\x00\x10\x48\x00\x0f\x00\x25\x44\x00",
    // Dark 8
    b"\xeb\x01\x04\x06\x04\x07\x04\x07\x03\x10\x03\x10\x06\x00\x10\x0b\x10\xc4\x10",
    // Dark 9 to 11
    b"\xeb\x01\x04\x23\x04\x22\x04\x22\x03\x10\x03\x10\x06\x00\x30\x0b\x10\xc4\x10",
];

/// Tints as they are in files, in parts of 32,767: the second is 0.39997558519241921.
const TINTS: [i16; 11] = [0, 13106, 19660, 26213, -8191, -16383, -4915, -11468, 4915, 8191, 14745];

/// The built-in style called `name`, whatever its case, in the colours of the workbook's
/// theme. Declared: a part whose colour the theme does not have is left out.
pub(super) fn built_in(name: &str, colors: &ColorCtx) -> Option<TableStyle> {
    // Each seventh style has no accent, and the six after it have one each. Of the last
    // group there are three, for every second accent.
    let families = [("Light", 0, 21), ("Medium", 6, 28), ("Dark", 14, 11)];
    let (first, number) = families.into_iter().find_map(|(family, first, count)| {
        let number = (0..count).find(|n| name.eq_ignore_ascii_case(&format!("TableStyle{family}{}", n + 1)))?;
        Some((first, number))
    })?;
    let style = first + number / 7 * 2 + usize::from(number % 7 > 0);
    let accent = if style == 17 { number % 7 * 2 - 1 } else { number % 7 };

    let mut bytes = STYLES[style].iter().map(|&byte| usize::from(byte));
    let mut next = || bytes.next().unwrap_or(0);
    let color = |byte: usize| {
        // §18.8.3: light 1 and dark 1 are the first two of a theme, and accent 1 the fifth.
        let place = if byte < 32 { byte >> 4 } else { (byte >> 4) + 1 + accent };
        let tint = f64::from(TINTS[byte & 15]) / 32767.0;
        colors.resolve(&Color { theme: Some(place as u32), tint: Some(tint), ..Color::default() })
    };
    let elements = next() | next() << 8;
    let looks: [_; ELEMENTS] = std::array::from_fn(|element| {
        (elements >> element & 1 == 1).then(|| {
            let has = next();
            let mut parts = Vec::new();
            if has & 1 != 0 {
                parts.push(Part::Bold(true));
            }
            if has & 2 != 0 {
                parts.extend(color(next()).map(Part::Color));
            }
            if has & 4 != 0 {
                parts.extend(color(next()).map(|color| Part::Fill(Some(Rc::new(CellFill::Solid(color))))));
            }
            for _ in 0..has >> 3 {
                let kind = next();
                let style = [BorderStyle::Thin, BorderStyle::Medium, BorderStyle::Thick, BorderStyle::Double][kind >> 6];
                let edge = color(next()).and_then(|color| line(style, color));
                parts.extend(edge.iter().flat_map(|edge| {
                    (0..6).filter(|side| kind >> side & 1 == 1).map(|side| Part::Line(side, edge.clone()))
                }));
            }
            Rc::new(Dxf(parts))
        })
    });
    Some(TableStyle { looks, stripes: [1; 4] })
}
