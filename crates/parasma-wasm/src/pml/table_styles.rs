//! What the style of a table on a slide says of its cells (`a:tblStyle`, §20.1.4.2.26).
//!
//! A style has parts: one for the whole table, one for each kind of band, for the first and the
//! last row and column, and for the four corners. Each says something of the fill, the lines and
//! the text of the cells in its region, or nothing, and the table has a switch for all but the
//! first (`a:tblPr`, §21.1.3.15).
//!
//! Declared: the depth of cells (`a:cell3D`) and a picture that fills cells by a style are not
//! drawn.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use ooxml_dml::types::{
    CTFontReference, CTStyleMatrix, CTTableCellBorderStyle, CTTablePartStyle, CTTableProperties, CTTableStyle, CTTableStyleList,
    CTTableStyleTextStyle, CTTextListStyle, CTThemeableLineStyle, EGFillProperties, EGThemeableEffectStyle, EGThemeableFillStyle, EGThemeableFontStyles, STFontCollectionIndex,
    STOnOffStyleType,
};

use crate::engine::effect::Effects;
use crate::engine::fonts::MAX_OF_A_STYLE;
use crate::engine::shape::{explicit_fill, gradient_shape_fill, style_effects, style_fill, themed_line, SchemeColor, ShapeFill, ShapeOutline, ShapePaint};
use crate::engine::text_body::named_by;
use crate::engine::transform::Transform;
use crate::engine::typed_xml::{read_element, xml_reader};

/// What something says of a thing that can be missing: nothing, that there is none, or which.
pub(super) type Says<T> = Option<Option<T>>;

// ─── The styles of a deck ──────────────────────────────────────────────────────

/// The table styles that a deck can name, by their ids.
#[derive(Default)]
pub(crate) struct TableStyles {
    /// Those that it defines (`ppt/tableStyles.xml`, §20.1.4.2.27).
    own: HashMap<String, CTTableStyle>,
    /// Those of [`BUILT_IN`], once a table asks for one that the deck does not define.
    built_in: OnceCell<HashMap<String, CTTableStyle>>,
}

impl TableStyles {
    /// The styles in `xml`, the part of the deck. One that cannot be read has none.
    pub(super) fn read(xml: &str) -> Self {
        TableStyles { own: styles_in(xml), built_in: OnceCell::new() }
    }

    fn get(&self, id: &str) -> Option<&CTTableStyle> {
        self.own.get(id).or_else(|| self.built_in.get_or_init(|| styles_in(&built_in())).get(id))
    }

    /// The faces that they name for the text of cells, but for those that the theme has.
    pub(super) fn faces(&self) -> impl Iterator<Item = &str> {
        let parts = self.own.values().flat_map(|style| parts(style)).flatten();
        let fonts = parts.filter_map(|part| match part.tc_tx_style.as_deref()?.themeable_font_styles.as_deref()? {
            EGThemeableFontStyles::Font(fonts) => Some([&fonts.latin, &fonts.ea, &fonts.cs]),
            EGThemeableFontStyles::FontRef(_) => None,
        });
        fonts.flatten().map(|font| font.typeface.as_str()).filter(|face| !face.is_empty() && !face.starts_with('+'))
    }
}

fn styles_in(xml: &str) -> HashMap<String, CTTableStyle> {
    let mut reader = xml_reader(xml.as_bytes());
    reader.config_mut().check_end_names = false;
    let list: Option<CTTableStyleList> = read_element(reader, b"tblStyleLst");
    list.into_iter().flat_map(|list| list.tbl_style).map(|style| (style.style_id.clone(), style)).collect()
}

/// The parts of a style from the weakest to the strongest: where two that a cell is in say
/// something of the same thing, the later one here wins.
///
/// Guessed: it is the order in which the schema has them (`CT_TableStyle`), as the standard
/// names none. In styles that PowerPoint wrote it takes the lines of the first row and column
/// away from the corners, as their corner cells ask for.
fn parts(style: &CTTableStyle) -> [Option<&CTTablePartStyle>; PARTS] {
    let CTTableStyle { whole_tbl, band1_h, band2_h, band1_v, band2_v, last_col, first_col, last_row, se_cell, sw_cell, first_row, ne_cell, nw_cell, .. } = style;
    [whole_tbl, band1_h, band2_h, band1_v, band2_v, last_col, first_col, last_row, se_cell, sw_cell, first_row, ne_cell, nw_cell].map(Option::as_deref)
}

pub(super) const PARTS: usize = 13;

// ─── The style of a table ──────────────────────────────────────────────────────

/// Rows and columns of a table.
type Region = (Range<usize>, Range<usize>);

/// A line of a cell. Its edges are those of the table: in one that runs from right to left
/// `Left` is where its columns begin.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
    /// From the upper left corner to the lower right one.
    Falling,
    /// From the lower left corner to the upper right one.
    Rising,
}

/// The style of one table of `rows` by `cols` cells, in the colours of its slide.
pub(super) struct Look<'a> {
    style: Option<&'a CTTableStyle>,
    pr: Option<&'a CTTableProperties>,
    size: (usize, usize),
    format: Option<&'a CTStyleMatrix>,
    scheme: SchemeColor<'a>,
    /// What each part says, once a cell asks for it.
    parts: [OnceCell<Part>; PARTS],
}

/// What one part of a style says of the cells in its region (`a:CT_TablePartStyle`).
struct Part {
    text: Option<CTTextListStyle>,
    fill: Says<ShapeFill>,
    /// Those of the edges of the region, left, right, top and bottom, of the upright and of the
    /// level edges in it, and of the diagonals, falling and rising.
    lines: [Says<Rc<ShapeOutline>>; 8],
}

impl<'a> Look<'a> {
    pub(super) fn of(pr: Option<&'a CTTableProperties>, styles: &'a TableStyles, size: (usize, usize), format: Option<&'a CTStyleMatrix>, scheme: SchemeColor<'a>) -> Self {
        let style = pr.and_then(|pr| pr.table_style.as_deref().or_else(|| styles.get(pr.table_style_id.as_deref()?)));
        Look { style, pr, size, format, scheme, parts: Default::default() }
    }

    /// What is drawn behind the cells of a table of `size`: the fill and the effects of the table
    /// itself (`a:tblPr`), else those of its style (`a:tblBg`, §20.1.4.2.25).
    ///
    /// Declared: they are the effects of that fill, not of the cells, and a table without one
    /// has none.
    pub(super) fn behind(&self) -> ShapePaint {
        let (pr, bg) = (self.pr, self.style.and_then(|style| style.tbl_bg.as_deref()));
        let (own_fill, own_effect) = (pr.and_then(|pr| pr.fill_properties.as_deref()), pr.and_then(|pr| pr.effect_properties.as_deref()));
        let turn = Transform::default();
        ShapePaint {
            fill: match own_fill {
                Some(fill) => explicit_fill(fill, self.scheme),
                None => bg.and_then(|bg| self.fill(bg.themeable_fill_style.as_deref()?)).flatten(),
            },
            effects: match (own_effect, bg.and_then(|bg| bg.themeable_effect_style.as_deref())) {
                (Some(own), _) => Effects::of(own, self.scheme, turn),
                (None, Some(EGThemeableEffectStyle::Effect(own))) => own.effect_properties.as_deref().map_or_else(Effects::default, |own| Effects::of(own, self.scheme, turn)),
                (None, Some(EGThemeableEffectStyle::EffectRef(named))) => style_effects(named, self.format, self.scheme, turn),
                (None, None) => Effects::default(),
            },
            ..ShapePaint::default()
        }
    }

    /// What the style says of the cell at `at`, which spans the rows and columns `spans`.
    ///
    /// Guessed: a merged cell is in the parts that its first place is in, and a band runs over
    /// the whole table.
    pub(super) fn cell(&self, spans: Region) -> CellStyle<'_> {
        let (at, (rows, cols)) = ((spans.0.start, spans.1.start), self.size);
        let on = |switch: fn(&CTTableProperties) -> Option<bool>| self.pr.and_then(switch).unwrap_or(false);
        let one = |n: usize| n..n + 1;
        let (all_rows, all_cols) = (0..rows, 0..cols);
        let first_row = on(|pr| pr.first_row).then(|| one(0));
        let last_row = on(|pr| pr.last_row).then(|| one(rows - 1));
        let first_col = on(|pr| pr.first_col).then(|| one(0));
        let last_col = on(|pr| pr.last_col).then(|| one(cols - 1));
        // A band is one of the rows that the first and the last leave, and so for columns.
        let band = |is_on: bool, at: usize, first: &Option<Range<usize>>, last: &Option<Range<usize>>, n: usize| {
            let from = first.as_ref().map_or(0, |first| first.end);
            (is_on && at >= from && last.as_ref().is_none_or(|last| at < last.start) && (at - from) % 2 == n).then(|| one(at))
        };
        let row_band = |n| Some((band(on(|pr| pr.band_row), at.0, &first_row, &last_row, n)?, all_cols.clone()));
        let col_band = |n| Some((all_rows.clone(), band(on(|pr| pr.band_col), at.1, &first_col, &last_col, n)?));
        let of_rows = |rows: &Option<Range<usize>>| rows.clone().map(|rows| (rows, all_cols.clone()));
        let of_cols = |cols: &Option<Range<usize>>| cols.clone().map(|cols| (all_rows.clone(), cols));
        let corner = |rows: &Option<Range<usize>>, cols: &Option<Range<usize>>| rows.clone().zip(cols.clone());
        // In the order of `parts`.
        let regions: [Option<Region>; PARTS] = [
            Some((all_rows.clone(), all_cols.clone())),
            row_band(0),
            row_band(1),
            col_band(0),
            col_band(1),
            of_cols(&last_col),
            of_cols(&first_col),
            of_rows(&last_row),
            corner(&last_row, &last_col),
            corner(&last_row, &first_col),
            of_rows(&first_row),
            corner(&first_row, &last_col),
            corner(&first_row, &first_col),
        ];
        let said = self.style.map(parts).unwrap_or_default();
        let is_in = |(rows, cols): &Region| rows.contains(&at.0) && cols.contains(&at.1);
        let parts = regions.into_iter().zip(said).enumerate().rev().filter_map(|(n, (region, said))| {
            let (region, said) = region.filter(is_in).zip(said)?;
            Some((n, self.parts[n].get_or_init(|| self.part(said)), region))
        });
        CellStyle { parts: parts.collect(), spans }
    }

    fn part(&self, said: &CTTablePartStyle) -> Part {
        let cell = said.tc_style.as_deref();
        let line = |edge: &Option<Box<CTThemeableLineStyle>>| {
            let CTThemeableLineStyle { line, ln_ref, .. } = edge.as_deref()?;
            (line.is_some() || ln_ref.is_some()).then(|| {
                let mut line = themed_line(line.as_deref(), ln_ref.as_deref(), self.format, self.scheme)?.outline;
                line.dash.iter_mut().for_each(|dashes| dashes.truncate(MAX_OF_A_STYLE));
                Some(Rc::new(line))
            })
        };
        Part {
            text: said.tc_tx_style.as_deref().map(text),
            fill: cell.and_then(|cell| self.fill(cell.themeable_fill_style.as_deref()?)),
            lines: cell.and_then(|cell| cell.tc_bdr.as_deref()).map_or_else(Default::default, |edges| {
                let CTTableCellBorderStyle { left, right, top, bottom, inside_v, inside_h, tl2br, tr2bl, .. } = edges;
                [left, right, top, bottom, inside_v, inside_h, tl2br, tr2bl].map(line)
            }),
        }
    }

    fn fill(&self, said: &EGThemeableFillStyle) -> Says<ShapeFill> {
        match said {
            EGThemeableFillStyle::Fill(own) => own.fill_properties.as_deref().map(|own| match own {
                EGFillProperties::GradFill(own) => gradient_shape_fill(own, MAX_OF_A_STYLE, self.scheme),
                own => explicit_fill(own, self.scheme),
            }),
            EGThemeableFillStyle::FillRef(named) => Some(style_fill(named, self.format, self.scheme)),
        }
    }
}

/// What a part says of the text of its cells (`a:tcTxStyle`, §20.1.4.2.30), as a list style. A
/// colour of its own goes over that of its font reference.
fn text(said: &CTTableStyleTextStyle) -> CTTextListStyle {
    let (font, faces) = match said.themeable_font_styles.as_deref() {
        Some(EGThemeableFontStyles::FontRef(font)) => (Some(&**font), None),
        Some(EGThemeableFontStyles::Font(faces)) => (None, Some(faces)),
        None => (None, None),
    };
    let mut all = named_by(&CTFontReference {
        idx: font.map_or(STFontCollectionIndex::None, |font| font.idx),
        color_choice: said.color_choice.clone().or_else(|| font?.color_choice.clone()),
        extra_attrs: Default::default(),
        extra_children: Vec::new(),
    });
    let is_on = |said: Option<STOnOffStyleType>| match said? {
        STOnOffStyleType::On => Some(true),
        STOnOffStyleType::Off => Some(false),
        STOnOffStyleType::Def => None,
    };
    if let Some(run) = all.def_p_pr.as_mut().and_then(|all| all.def_r_pr.as_mut()) {
        (run.b, run.i) = (is_on(said.b), is_on(said.i));
        if let Some(faces) = faces {
            (run.latin, run.ea, run.cs) = (Some(faces.latin.clone()), Some(faces.ea.clone()), Some(faces.cs.clone()));
        }
    }
    all
}

/// What the style of a table says of one cell.
pub(super) struct CellStyle<'l> {
    /// The parts that the cell is in, the strongest first: how strong each is, and its region.
    parts: Vec<(usize, &'l Part, Region)>,
    spans: Region,
}

impl<'l> CellStyle<'l> {
    pub(super) fn fill(&self) -> Option<ShapeFill> {
        self.parts.iter().find_map(|(_, part, _)| part.fill.clone()).flatten()
    }

    pub(super) fn text(&self) -> impl Iterator<Item = &'l CTTextListStyle> + '_ {
        self.parts.iter().filter_map(|&(_, part, _)| part.text.as_ref())
    }

    /// The line at `side` of the cell, and how strong the part is that says it. The edge of a
    /// region has the line of that side, and one in it that of its inside.
    pub(super) fn line(&self, side: Side) -> Option<(usize, Option<Rc<ShapeOutline>>)> {
        self.parts.iter().find_map(|(strength, part, (rows, cols))| {
            let place = match side {
                Side::Left if self.spans.1.start <= cols.start => 0,
                Side::Right if self.spans.1.end >= cols.end => 1,
                Side::Top if self.spans.0.start <= rows.start => 2,
                Side::Bottom if self.spans.0.end >= rows.end => 3,
                Side::Left | Side::Right => 4,
                Side::Top | Side::Bottom => 5,
                Side::Falling => 6,
                Side::Rising => 7,
            };
            Some((*strength, part.lines[place].clone()?))
        })
    }
}

// ─── The built-in styles ───────────────────────────────────────────────────────

/// How a family of built-in styles is written, by its colour, and the ids of its members with the
/// colour that each has.
type Family = (fn(&str) -> String, &'static [(&'static str, &'static str)]);

/// The styles that PowerPoint knows without a definition in the deck. A program that writes decks
/// mostly names one and defines none.
///
/// Each family is as PowerPoint wrote it into decks, where the members that were seen differ only
/// in their colour, and "No Style, Table Grid" as the standard prints it (§21.1.3.11). Guessed:
/// the members with no accent, which have the colour of the text in its place, and the ids of all
/// that were not seen. Those are remembered; a wrong one would leave a table plain, or give it
/// another accent.
///
/// Declared: tables of the other built-in styles (Light 1 and 3, Medium 1, 3 and 4, Dark 1 and 2)
/// are plain, as no definition of those was seen.
const BUILT_IN: [Family; 5] = [
    (medium_2, &[
        ("{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}", "dk1"),
        ("{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}", "accent1"), // seen
        ("{21E4AEA4-8DFA-4A89-87EB-49C32662AFE0}", "accent2"),
        ("{F5AB1C69-6EDB-4FF4-983F-18BD219EF322}", "accent3"),
        ("{00A15C55-8517-42AA-B614-E9B94910E393}", "accent4"),
        ("{7DF18680-E054-41AD-8BC1-D1AEF772440D}", "accent5"),
        ("{93296810-A885-4BE3-A3E7-6D5BEEA58F35}", "accent6"),
    ]),
    (light_2, &[
        ("{7E9639D4-E3E2-4D34-9284-5A2195B3D0D7}", "tx1"),
        ("{69012ECD-51FC-41F1-AA8D-1B2483CD663E}", "accent1"), // seen
        ("{72833802-FEF1-4C79-8D5D-14CF1EAF98D9}", "accent2"),
        ("{F2DE63D5-997A-4646-A377-4702673A728D}", "accent3"),
        ("{17292A2E-F333-43FB-9621-5CBBE7FDCDCB}", "accent4"),
        ("{5A111915-BE36-4E01-A7E5-04B1672EAD32}", "accent5"),
        ("{912C8C85-51F0-491E-9774-3900AFEF0FD7}", "accent6"),
    ]),
    (themed_1, &[
        ("{3C2FFA5D-87B4-456A-9821-1D502468CF0F}", "accent1"), // seen
        ("{284E427A-3D55-4303-BF80-6455036E1DE7}", "accent2"),
        ("{69C7853C-536D-4A76-A0AE-DD22124D55A5}", "accent3"), // seen
        ("{775DCB02-9BB8-47FD-8907-85C794F793BA}", "accent4"),
        ("{35758FB7-9AC5-4552-8A53-C91805E547FA}", "accent5"), // seen
        ("{08FB837D-C827-4EFA-A057-4D05807E0F7C}", "accent6"),
    ]),
    (themed_2, &[
        ("{D113A9D2-9D6B-4929-AA2D-F23B5EE8CBE7}", "accent1"),
        ("{18603FDC-E32A-4AB5-989C-0864C3EAD2B8}", "accent2"),
        ("{306799F8-075E-4A3A-A7F6-7FBC6576F1A4}", "accent3"),
        ("{E269D01E-BC32-4049-B463-5C60D7B0CCD2}", "accent4"),
        ("{327F97BB-C833-4FB7-BDE5-3F7075034690}", "accent5"), // seen
        ("{638B1855-1B75-4FBE-930C-398BA8C253C6}", "accent6"),
    ]),
    (grid, &[("{5940675A-B579-460E-94D1-54222C63F5DA}", "tx1")]), // seen
];

/// They as the part of a deck that defines them all.
fn built_in() -> String {
    let members = BUILT_IN.iter().flat_map(|(family, members)| {
        members.iter().map(|(id, color)| format!("<tblStyle styleId='{id}' styleName=''>{}</tblStyle>", family(&scheme(color))))
    });
    format!("<tblStyleLst def=''>{}</tblStyleLst>", members.collect::<String>())
}

fn scheme(color: &str) -> String {
    format!("<schemeClr val='{color}'/>")
}

/// `color` with the change `by` of so many thousandths of a percent.
fn changed(color: &str, by: &str, to: u32) -> String {
    color.replace("/>", &format!("><{by} val='{to}'/></schemeClr>"))
}

fn solid(color: &str) -> String {
    format!("<fill><solidFill>{color}</solidFill></fill>")
}

const NO_FILL: &str = "<fill><noFill/></fill>";
const EDGES: [&str; 4] = ["left", "right", "top", "bottom"];
const INSIDE: [&str; 2] = ["insideH", "insideV"];

/// Lines on `sides`: of a width and a colour of their own, of the theme (`a:lnRef`), and none.
fn drawn(sides: &[&str], width: &str, color: &str) -> String {
    edges(sides, &format!("<ln w={width}><solidFill>{color}</solidFill></ln>"))
}

fn themed(sides: &[&str], idx: u8, color: &str) -> String {
    edges(sides, &format!("<lnRef idx='{idx}'>{color}</lnRef>"))
}

fn no_line(sides: &[&str]) -> String {
    edges(sides, "<ln><noFill/></ln>")
}

fn edges(sides: &[&str], line: &str) -> String {
    sides.iter().map(|side| format!("<{side}>{line}</{side}>")).collect()
}

/// The part `name`, with its text in `color` if it has one, and bold in the first and the last
/// rows and columns.
fn part(name: &str, color: Option<&str>, lines: &str, fill: &str) -> String {
    let bold = if name.starts_with("first") || name.starts_with("last") { "on" } else { "def" };
    let font = color.map(|color| format!("<fontRef idx='minor'/>{color}")).unwrap_or_default();
    format!("<{name}><tcTxStyle b='{bold}'>{font}</tcTxStyle><tcStyle><tcBdr>{lines}</tcBdr>{fill}</tcStyle></{name}>")
}

fn medium_2(color: &str) -> String {
    let (dark, light) = (&scheme("dk1"), &scheme("lt1"));
    let line = |sides: &[&str], width| drawn(sides, width, light);
    let band = solid(&changed(color, "tint", 40_000));
    let head = |name, lines: &str| part(name, Some(light), lines, &solid(color));
    [
        part("wholeTbl", Some(dark), &(line(&EDGES, "'12700'") + &line(&INSIDE, "'12700'")), &solid(&changed(color, "tint", 20_000))),
        part("band1H", None, "", &band),
        part("band1V", None, "", &band),
        head("lastCol", ""),
        head("firstCol", ""),
        head("lastRow", &line(&["top"], "'38100'")),
        head("firstRow", &line(&["bottom"], "'38100'")),
    ]
    .concat()
}

fn light_2(color: &str) -> String {
    let sides = themed(&["left", "right"], 1, color);
    [
        part("wholeTbl", Some(&scheme("tx1")), &(themed(&EDGES, 1, color) + &no_line(&INSIDE)), NO_FILL),
        part("band1H", None, &themed(&["top", "bottom"], 1, color), ""),
        part("band1V", None, &sides, ""),
        part("band2V", None, &sides, ""),
        part("lastCol", None, "", ""),
        part("firstCol", None, "", ""),
        part("lastRow", None, &drawn(&["top"], "'50800' cmpd='dbl'", color), ""),
        part("firstRow", Some(&scheme("bg1")), "", &format!("<fillRef idx='1'>{color}</fillRef>")),
    ]
    .concat()
}

fn themed_1(color: &str) -> String {
    let band = solid(&changed(color, "alpha", 40_000));
    let across = ["top", "bottom", "insideH"];
    [
        behind(2, 1, color),
        part("wholeTbl", Some(&scheme("dk1")), &(themed(&EDGES, 1, color) + &themed(&INSIDE, 1, color)), NO_FILL),
        part("band1H", None, "", &band),
        part("band1V", None, &themed(&["top", "bottom"], 1, color), &band),
        part("lastCol", None, &(themed(&["left"], 2, color) + &themed(&["right"], 1, color) + &themed(&across, 1, color) + &no_line(&["insideV"])), ""),
        part("firstCol", None, &(themed(&["left"], 1, color) + &themed(&["right"], 2, color) + &themed(&across, 1, color) + &no_line(&["insideV"])), ""),
        part("lastRow", None, &(themed(&["left", "right"], 1, color) + &themed(&["top", "bottom"], 2, color) + &no_line(&INSIDE)), NO_FILL),
        part("firstRow", Some(&scheme("lt1")), &(themed(&["left", "right", "top"], 1, color) + &themed(&["bottom"], 2, &scheme("lt1")) + &no_line(&INSIDE)), &solid(color)),
    ]
    .concat()
}

fn themed_2(color: &str) -> String {
    let light = &scheme("lt1");
    let band = solid(&changed(light, "alpha", 20_000));
    [
        behind(3, 3, color),
        part("wholeTbl", Some(light), &(themed(&EDGES, 1, &changed(color, "tint", 50_000)) + &no_line(&INSIDE)), NO_FILL),
        part("band1H", None, "", &band),
        part("band1V", None, "", &band),
        part("lastCol", None, &themed(&["left"], 2, light), ""),
        part("firstCol", None, &themed(&["right"], 2, light), ""),
        part("lastRow", None, &themed(&["top"], 2, light), NO_FILL),
        part("seCell", None, &no_line(&["left", "top"]), ""),
        part("swCell", None, &no_line(&["right", "top"]), ""),
        part("firstRow", None, &themed(&["bottom"], 3, light), NO_FILL),
        part("neCell", None, &no_line(&["bottom"]), ""),
    ]
    .concat()
}

fn grid(color: &str) -> String {
    part("wholeTbl", Some(color), &(drawn(&EDGES, "'12700'", color) + &drawn(&INSIDE, "'12700'", color)), NO_FILL)
}

/// The background of a table, by a fill and an effect of the theme.
fn behind(fill: u8, effect: u8, color: &str) -> String {
    format!("<tblBg><fillRef idx='{fill}'>{color}</fillRef><effectRef idx='{effect}'>{color}</effectRef></tblBg>")
}
