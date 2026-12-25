//! The table styles that a table or a pivot table can name: those that the workbook defines, and
//! the built-in ones, which "shall be supported by applications that implement table styles"
//! (§18.8.40). A file names these and does not have them; Annex G does ([`presets`]).

mod presets;

use std::collections::HashMap;
use std::rc::Rc;

use ooxml_sml::types::{BorderStyle, Color, STTableStyleType, Stylesheet, TableStyleElement};

use crate::engine::raw_xml::decode_char_refs;

use super::fill::CellFill;
use super::format::{line, MAX_RECORDS};
use super::look::{Dxf, Part};
use super::model::ColorCtx;
use super::table::{Element, TableStyle, ELEMENTS};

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
    /// style of pivot tables shows that.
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
                T::WholeTable => Element::WholeTable,
                T::HeaderRow => Element::HeaderRow,
                T::TotalRow => Element::TotalRow,
                T::FirstColumn => Element::FirstColumn,
                T::LastColumn => Element::GrandTotalColumn,
                T::FirstRowStripe => Element::FirstRowStripe,
                T::SecondRowStripe => Element::SecondRowStripe,
                T::FirstColumnStripe => Element::FirstColumnStripe,
                T::SecondColumnStripe => Element::SecondColumnStripe,
                T::FirstHeaderCell => Element::FirstHeaderCell,
                T::LastHeaderCell => Element::LastHeaderCell,
                T::FirstTotalCell => Element::FirstTotalCell,
                T::LastTotalCell => Element::LastTotalCell,
                T::FirstSubtotalColumn => Element::FirstSubtotalColumn,
                T::SecondSubtotalColumn => Element::SecondSubtotalColumn,
                T::ThirdSubtotalColumn => Element::ThirdSubtotalColumn,
                T::FirstSubtotalRow => Element::FirstSubtotalRow,
                T::SecondSubtotalRow => Element::SecondSubtotalRow,
                T::ThirdSubtotalRow => Element::ThirdSubtotalRow,
                T::BlankRow => Element::BlankRow,
                T::FirstColumnSubheading => Element::FirstColumnSubheading,
                T::SecondColumnSubheading => Element::SecondColumnSubheading,
                T::ThirdColumnSubheading => Element::ThirdColumnSubheading,
                T::FirstRowSubheading => Element::FirstRowSubheading,
                T::SecondRowSubheading => Element::SecondRowSubheading,
                T::ThirdRowSubheading => Element::ThirdRowSubheading,
                T::PageFieldLabels => Element::PageFieldLabels,
                T::PageFieldValues => Element::PageFieldValues,
            } as usize;
            style.looks[place] = element.dxf_id.and_then(|id| dxfs.get(id as usize)).cloned();
            if let Some(size) = place.checked_sub(Element::FirstColumnStripe as usize).and_then(|stripe| style.stripes.get_mut(stripe)) {
                *size = element.size.unwrap_or(1).clamp(1, MOST_IN_STRIPE);
            }
        }
        style.with_last_column()
    }

    /// Gives the last column of a table what the grand total column of a pivot table has: a
    /// file says it once.
    fn with_last_column(mut self) -> Self {
        self.looks[Element::LastColumn as usize] = self.looks[Element::GrandTotalColumn as usize].clone();
        self
    }
}

/// A stripe over all rows of a sheet.
const MOST_IN_STRIPE: u32 = 1 << 20;

/// The built-in style called `name`, whatever its case, in the colours of the workbook's
/// theme. Declared: a part whose colour the theme does not have is left out.
pub(super) fn built_in(name: &str, colors: &ColorCtx) -> Option<TableStyle> {
    let (number, styles) = presets::STYLES.iter().find_map(|(family, styles)| {
        let (start, number) = name.split_at_checked(family.len())?;
        start.eq_ignore_ascii_case(family).then_some((number, *styles))
    })?;
    let (_, &(shape, accent)) = (1..).zip(styles).find(|(n, _): &(u32, _)| n.to_string() == number)?;

    let mut bytes = presets::SHAPES[usize::from(shape)].iter().map(|&byte| usize::from(byte));
    let mut next = || bytes.next().unwrap_or(0);
    let color = |byte: usize| {
        // §18.8.3: light 1 and dark 1 are the first two of a theme, and accent 1 the fifth.
        let place = if byte < 32 { byte >> 4 } else { (byte >> 4) + 1 + usize::from(accent) };
        let tint = f64::from(presets::TINTS[byte & 15]) / 32767.0;
        colors.resolve(&Color { theme: Some(place as u32), tint: Some(tint), ..Color::default() })
    };
    let elements = next() | next() << 8 | next() << 16 | next() << 24;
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
    Some(TableStyle { looks, stripes: [1; 4] }.with_last_column())
}
