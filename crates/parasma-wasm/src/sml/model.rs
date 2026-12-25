//! Owned, web-sys-free spreadsheet model.
//!
//! Built from `ooxml_sml`'s parsed `ResolvedSheet`. Everything here is plain
//! data + pure functions so it can be natively unit-tested with no
//! wasm-bindgen / web-sys (as the oracle tests are). The renderer-facing
//! geometry lives in [`super::grid`]; this file is purely the *content* model:
//! cell values, default alignment, column/row metadata, and the Normal font with
//! its digit width.

use std::borrow::Cow;
use std::rc::Rc;

use ooxml_sml::ext::{
    // NOTE: `CellExt` is deliberately NOT imported — its `column_number()` is the
    // unchecked A1 column parse; `build_rows` uses the bounded one below.
    CellResolveExt, CellValue as Resolved, FontExt, ResolveContext, ResolvedSheet,
};
use ooxml_sml::types::{Cell, CellType, Font, Format, Row, Stylesheet};

use crate::engine::fonts::{self, FontCache};
use crate::engine::numfmt::{general, text_of, written, NumberFormat, RawValue, GENERAL_CHARS};
use crate::engine::raw_xml::{decode_char_refs, first_chars};
use crate::engine::typed_xml::read_first;
use crate::engine::units::pt_to_px;
use crate::field::DateTime;
use crate::repair::xml_scan::find_tag_end;

use super::blank::blank_format;
use super::format::{CellFormat, CellFormats};
use super::heights::{given, RowHeights};
use super::index::{attr_val, next_tag, tag_name};
use super::merges::Merges;
use super::rules::Rules;
use super::runs::RunFonts;
use super::table::Tables;
use super::text::{self, CellString};

/// The face of a workbook whose style sheet names none.
pub(crate) const DEFAULT_NORMAL_FONT: &str = "Calibri";

/// A font's face and size.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetFont {
    pub(crate) family: String,
    pub(crate) size_pt: f64,
}

impl Default for SheetFont {
    fn default() -> Self {
        SheetFont { family: DEFAULT_NORMAL_FONT.to_string(), size_pt: fonts::DEFAULT_FONT_PT }
    }
}

/// The most characters of a name that are read. Excel ends a sheet's name and
/// the name of a font at 31.
pub(super) const MAX_NAME: usize = 255;

/// The face a font record names. A longer name than there are is a broken
/// file's and names none: each painted cell would have a copy of it.
pub(super) fn face_name(font: &Font) -> Option<&str> {
    font.font_name().map(str::trim).filter(|name| !name.is_empty() && name.len() <= MAX_NAME)
}

/// The size of a font record in points. Excel takes sizes from 1 to 409; any other is a
/// broken file's.
pub(super) fn font_size(font: &Font) -> Option<f64> {
    font.font_size().filter(|size| (1.0..=409.0).contains(size))
}

/// The name of a sheet as its author wrote it, from its `<sheet name=…>`
/// (§18.2.19), which spells `&` as `&amp;` and a line break as `_x000a_`, as in a file
/// that Excel wrote. Its start alone is kept: each page and each match of a search
/// carries it. Drawings are found by this name.
pub(crate) fn sheet_name(attribute: &str) -> String {
    first_chars(&text::read(&decode_char_refs(attribute)), MAX_NAME).to_string()
}

/// The format of the workbook's Normal style: the style with `builtinId="0"`
/// (§18.8.7) names one of `cellStyleXfs`. In a file without that style it is the
/// first one there.
pub(super) fn normal_xf(stylesheet: &Stylesheet) -> Option<&Format> {
    let styles = stylesheet.cell_styles.as_ref();
    let normal = styles.and_then(|s| s.cell_style.iter().find(|s| s.builtin_id == Some(0)));
    stylesheet.cell_style_xfs.as_ref()?.xf.get(normal.map_or(0, |s| s.format_id) as usize)
}

impl SheetFont {
    /// The face and size of a `<font>` record (§18.8.22), with those of `other`
    /// for what it leaves out.
    pub(super) fn read(font: &Font, other: &Self) -> Self {
        SheetFont {
            family: face_name(font).unwrap_or(&other.family).to_string(),
            size_pt: font_size(font).unwrap_or(other.size_pt),
        }
    }

    /// The font of the workbook's Normal style, the measure of every column
    /// width (§18.3.1.13 "as rendered in the normal style's font"): that of
    /// its format ([`normal_xf`]), or else the first font of the list. What
    /// that font leaves out is as in Calibri 11.
    pub(crate) fn normal(stylesheet: &Stylesheet) -> Self {
        let font = normal_xf(stylesheet).and_then(|xf| xf.font_id).unwrap_or(0);
        let record = stylesheet.fonts.as_ref().and_then(|fonts| fonts.font.get(font as usize));
        record.map_or_else(Self::default, |font| Self::read(font, &Self::default()))
    }

    /// The Maximum Digit Width (§18.3.1.13): the widest of the ten digits, in
    /// whole pixels at 96 dots an inch.
    ///
    /// Known digits ([`digit_units`]) come before the loaded font. That one may
    /// be a stand-in with other digits, and it may arrive late, which would
    /// move the columns. A face that is neither known nor loaded has Calibri's
    /// digits.
    ///
    /// Declared, not measured in Excel: the width is rounded to the nearest
    /// pixel. The standard has no rule for it, only the example of 7 pixels for
    /// Calibri 11, whose digits are 7.43 wide. A Normal style in bold is
    /// measured by its regular digits, which in most faces are as wide.
    pub(crate) fn digit_px(&self, font_cache: &FontCache) -> f64 {
        self.known_digit_px()
            .or_else(|| self.loaded_digit_px(font_cache))
            .unwrap_or_else(|| self.units_px(CALIBRI_DIGIT))
            .round()
            .max(1.0)
    }

    /// The advance of the widest digit, if it is a [known](digit_units) one.
    pub(super) fn known_digit_px(&self) -> Option<f64> {
        digit_units(&self.family).map(|units| self.units_px(units))
    }

    fn units_px(&self, units: u16) -> f64 {
        f64::from(units) / 2048.0 * pt_to_px(self.size_pt)
    }

    fn loaded_digit_px(&self, font_cache: &FontCache) -> Option<f64> {
        let font = font_cache.resolve(&self.family, 400, false)?;
        // One built face for the ten digits.
        let faces = fonts::FaceCache::new();
        let widest = ('0'..='9')
            .filter_map(|d| faces.shape(d.encode_utf8(&mut [0; 4]), font, self.size_pt))
            .map(|run| run.total_advance)
            .fold(0.0, f64::max);
        (widest > 0.0).then_some(widest)
    }
}

const CALIBRI_DIGIT: u16 = 1038;

/// The advance of the widest digit in 2048ths of the em, read from the font
/// files, for the faces a Normal style names most, by either of their names.
fn digit_units(family: &str) -> Option<u16> {
    Some(match family.to_lowercase().as_str() {
        "calibri" | "calibri light" | "aptos narrow" => CALIBRI_DIGIT,
        "arial" | "helvetica" | "liberation sans" | "microsoft sans serif" => 1139,
        "times new roman" | "liberation serif" | "book antiqua" | "palatino linotype" => 1024,
        "aptos" => 1094,
        "arial narrow" => 934,
        "cambria" => 1134,
        "century gothic" => 1135,
        "courier new" => 1229,
        "georgia" => 1257,
        "tahoma" => 1118,
        "trebuchet ms" => 1074,
        "verdana" => 1302,
        "simsun" | "宋体" | "ms gothic" | "ｍｓ ゴシック" | "ms pgothic" | "ｍｓ ｐゴシック" => 1024,
        "dengxian" | "等线" => 1079,
        "microsoft yahei" | "微软雅黑" => 1201,
        "microsoft jhenghei" | "微軟正黑體" => 1187,
        "pmingliu" | "新細明體" => 962,
        "yu gothic" | "游ゴシック" => 1139,
        "meiryo" | "メイリオ" => 1272,
        "malgun gothic" | "맑은 고딕" => 1128,
        "gulim" | "굴림" => 1176,
        "dotum" | "돋움" => 1194,
        _ => return None,
    })
}

/// Horizontal alignment a cell gets from Excel's *general* alignment rule
/// (§18, general horizontal alignment): text is left, numbers right,
/// booleans/errors centered, empty cells left. This is what makes a bare grid
/// read like a spreadsheet, so the painter applies it even without explicit
/// `cellXfs` alignment, which overrides it ([`super::format::CellFormat::side`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HAlign {
    Left,
    Right,
    Center,
}

/// What a cell holds (§18.3.1.4), whatever its format makes of it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CellValue {
    Empty,
    Number(f64),
    /// Shared with the workbook's table where it comes from there.
    Text(CellString),
    Bool(bool),
    Error(Rc<str>),
    /// The result of a formula (§18.3.1.40) that the file does not store. Declared: the
    /// other cells of an array formula have none written in them, and count as [`Self::Empty`].
    Unknown,
}

impl CellValue {
    /// The side of its cell at which it stands by itself.
    pub(super) fn side(&self) -> HAlign {
        match self {
            CellValue::Empty | CellValue::Text(_) | CellValue::Unknown => HAlign::Left,
            CellValue::Number(_) => HAlign::Right,
            CellValue::Bool(_) | CellValue::Error(_) => HAlign::Center,
        }
    }

    /// What the formula bar says of it: a number with all its digits ([`BAR_CHARS`]).
    pub(crate) fn bar_text(&self) -> Rc<str> {
        match self {
            CellValue::Empty | CellValue::Unknown => "".into(),
            CellValue::Number(n) => general(*n, BAR_CHARS).unwrap_or_default().into(),
            CellValue::Text(text) => text.letters.clone(),
            CellValue::Error(text) => text.clone(),
            CellValue::Bool(value) => (if *value { "TRUE" } else { "FALSE" }).into(),
        }
    }

    /// What of it a number format writes, which leaves truth values and errors alone.
    pub(super) fn input(&self) -> Option<CellInput> {
        match self {
            CellValue::Text(text) => Some(CellInput::Text(text.letters.clone())),
            CellValue::Number(n) => Some(CellInput::Number(*n)),
            _ => None,
        }
    }
}

/// The text a cell shows.
///
/// Any number of cells can name one string of the workbook's table (§18.4.8)
/// or one long number format, so none has a copy of what comes out: a few
/// bytes a cell in the file would become thousands here.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CellText {
    /// The cell has no value, only a format. A text beside it runs over it, as over a
    /// cell that is not there, and stops at every other one: seen in Excel for Mac at
    /// an empty text, be it a string or the result of a formula. Declared, not seen: at
    /// a value that its number format hides too, and at a formula without a stored
    /// result, as Excel would work out one. Nothing shows there then.
    None,
    /// Shared with the workbook's table, or short.
    Plain(Rc<str>),
    /// Long, or a number that its format has no text for, and written by the
    /// number format at each use.
    Formatted(CellInput, Rc<NumberFormat>),
}

/// What a number format is asked to write.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CellInput {
    Text(Rc<str>),
    Number(f64),
}

impl CellInput {
    pub(super) fn value(&self) -> RawValue<'_> {
        match self {
            CellInput::Text(text) => RawValue::Text(text),
            CellInput::Number(n) => RawValue::Number(*n),
        }
    }
}

impl CellText {
    /// The most bytes of formatted text that a cell keeps for itself.
    pub(super) const SHORT: usize = 64;

    /// The text of `value` in `format`, or in General without one.
    pub(super) fn of(value: &CellValue, format: Option<&Rc<NumberFormat>>) -> Self {
        let Some(input) = value.input() else {
            return if *value == CellValue::Empty { CellText::None } else { CellText::Plain(value.bar_text()) };
        };
        let own = match &input {
            CellInput::Text(text) if format.is_none_or(|f| f.keeps_text()) => return CellText::Plain(text.clone()),
            CellInput::Text(text) => Some(text),
            CellInput::Number(_) => None,
        };
        match (written(&input.value(), format.map(|f| &**f), GENERAL_CHARS), format) {
            (Some(text), _) if own.is_some_and(|own| *text == **own) => CellText::Plain(value.bar_text()),
            (Some(text), _) if text.len() <= Self::SHORT => CellText::Plain(text.into()),
            (_, Some(format)) => CellText::Formatted(input, format.clone()),
            (_, None) => CellText::Plain(value.bar_text()),
        }
    }

    pub(crate) fn get(&self) -> Cow<'_, str> {
        match self {
            CellText::None => Cow::Borrowed(""),
            CellText::Plain(text) => Cow::Borrowed(text),
            CellText::Formatted(input, format) => Cow::Owned(text_of(&input.value(), format)),
        }
    }

    /// The text to draw: that of [`Self::get`], and `None` for a number that its
    /// format has none for ([`NumberFormat::apply`]).
    pub(super) fn drawn(&self) -> Option<Cow<'_, str>> {
        match self {
            CellText::Formatted(input, format) => written(&input.value(), Some(format), GENERAL_CHARS).map(Cow::Owned),
            _ => Some(self.get()),
        }
    }

    /// The whole text to keep, shared where it can be.
    pub(crate) fn to_shared(&self) -> Rc<str> {
        match self {
            CellText::Plain(text) => text.clone(),
            _ => self.get().into(),
        }
    }

    /// Whether nothing shows: the cell has no value, or that of an empty text.
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            CellText::None => true,
            CellText::Plain(text) => text.is_empty(),
            CellText::Formatted(..) => false,
        }
    }

    /// Whether the cell has a value, so that no text beside it runs over it.
    pub(super) fn stops(&self) -> bool {
        !matches!(self, CellText::None)
    }

    /// What tells a long text from others: two cells with the same key show the
    /// same, for as long as both are there. `None` for a short text or a number,
    /// of which every cell has its own.
    pub(crate) fn key(&self) -> Option<(*const u8, *const NumberFormat)> {
        match self {
            CellText::Plain(text) => (text.len() > Self::SHORT).then(|| (text.as_ptr(), std::ptr::null())),
            CellText::Formatted(CellInput::Text(text), format) => Some((text.as_ptr(), Rc::as_ptr(format))),
            _ => None,
        }
    }
}

#[cfg(test)]
impl PartialEq<&str> for CellText {
    fn eq(&self, text: &&str) -> bool {
        self.get() == *text
    }
}

/// One resolved cell: its 1-based column, its value, the text it shows of that,
/// and the place of its format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellModel {
    /// 1-based column number (parsed from the A1 reference, §18.3.1.35).
    pub(crate) col: u32,
    /// What the cell shows: a shared or inline string, or a number run through
    /// its `numFmt` code (§18.8.30) at model-build time.
    pub(crate) text: CellText,
    pub(crate) value: CellValue,
    /// The place of its format in the workbook's [`CellFormats`].
    pub(crate) format: u16,
}

impl CellModel {
    /// The text it shows in `look`, which can have the number format of a rule. Declared: a
    /// search and a copy have the text in the format of the cell.
    pub(super) fn text_in(&self, look: &CellFormat, formats: &CellFormats) -> CellText {
        let own = formats.get(self.format);
        if look.num_fmt.as_ref().map(Rc::as_ptr) == own.num_fmt.as_ref().map(Rc::as_ptr) {
            return self.text.clone();
        }
        CellText::of(&self.value, look.num_fmt.as_ref())
    }
}

/// One non-empty row: its 1-based row number plus the sparse list of populated
/// cells (missing cells are simply absent — empty, never zero-width, §18.3.1.35).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowData {
    /// 1-based row number (`<row r="…">`, §18.3.1.73).
    pub(crate) row: u32,
    /// Explicit row height in POINTS if the file set `@ht` (§18.3.1.73).
    /// `None` → use the sheet default (§18.3.1.81).
    pub(crate) height_pt: Option<f64>,
    /// `@hidden` (§18.3.1.73) OR the Excel-equivalence `ht="0"` +
    /// `customHeight`. A hidden row contributes ZERO height to the shared
    /// prefix sums (a height-0 exception) and is skipped by search.
    pub(crate) hidden: bool,
    /// The place of the format its unwritten cells have, if it has one of its own
    /// (`@s` where `@customFormat` is set, §18.3.1.73).
    pub(crate) format: Option<u16>,
    /// Populated cells, in document order.
    pub(crate) cells: Vec<CellModel>,
    /// The cells whose text goes on over those after them
    /// ([`super::format::CellFormat::goes_on`]), from left to right, each with the last
    /// one that has a part in it. "For each cell that is spanned in the alignment, a
    /// cell element needs to be written out" (§18.18.40), so one that the sheet does
    /// not write has none. The others are not kept for that: a row can have 16,384.
    pub(crate) runs: Vec<(u32, u32)>,
}

impl RowData {
    /// The last of the columns over which the text of the cell in column `col` goes on.
    pub(super) fn last_of_run(&self, col: u32) -> Option<u32> {
        let run = self.runs.get(self.runs.partition_point(|run| run.0 < col))?;
        (run.0 == col).then_some(run.1)
    }
}

/// A column width in digits of the Normal font. Which of the two it is decides
/// whether the 5 pixels of padding are in it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ColWidth {
    /// `col@width` (§18.3.1.13) or `sheetFormatPr@defaultColWidth`
    /// (§18.3.1.81) as the file has it, padding included.
    Stored(f64),
    /// `sheetFormatPr@baseColWidth` (§18.3.1.81): the digits alone.
    Digits(u32),
}

/// A `<col>` record (`@min..=@max` inclusive, 1-based, §18.3.1.13).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ColRun {
    pub(crate) min: u32,
    pub(crate) max: u32,
    /// `@width` as stored ([`ColWidth::Stored`]); `None` → sheet default.
    pub(crate) width: Option<f64>,
    /// `@hidden` (§18.3.1.13) OR the Excel-equivalence `width="0"` +
    /// `customWidth` (how Excel persists a drag-to-zero column). Hidden columns
    /// contribute ZERO width to the shared prefix sums — indices untouched.
    pub(crate) hidden: bool,
    /// `@style`, the format of the cells in it that are not written
    /// ([`super::blank::blank_formats`]).
    pub(crate) style: Option<u32>,
}

/// The owned sheet model: used range, per-row data, `<col>` records, sheet
/// defaults, view flags, and the measured Maximum Digit Width.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetModel {
    pub(crate) name: String,
    /// Used range `(min_row, min_col, max_row, max_col)` (§18.3.1.35), or `None`
    /// when the sheet is empty.
    pub(crate) dimensions: Option<(u32, u32, u32, u32)>,
    pub(crate) rows: Vec<RowData>,
    /// The workbook's formats, which the cells name.
    pub(crate) formats: Rc<CellFormats>,
    pub(crate) col_runs: Rc<[ColRun]>,
    pub(crate) heights: Rc<RowHeights>,
    /// The width of a column no `<col>` run gives one (§18.3.1.81).
    pub(crate) default_col_width: ColWidth,
    pub(crate) view: ViewFlags,
    /// The Normal font's Maximum Digit Width ([`SheetFont::digit_px`]).
    pub(crate) mdw: f64,
    /// Whether this sheet was recovered via the `<col>` render-only pre-repair (its
    /// `<col>` widths defaulted). Surfaced later via documentInfo.
    pub(crate) col_widths_degraded: bool,
    /// Merged-cell regions (§18.3.1.55), parsed from `<mergeCells>/<mergeCell>`.
    pub(crate) merges: Rc<Merges>,
    pub(crate) tables: Rc<Tables>,
    pub(crate) rules: Rc<Rules>,
    /// Anchored pictures from the sheet's drawing part (§18.3.1.36 +
    /// §20.5). `from_resolved` leaves this EMPTY — the fork's `ResolvedSheet`
    /// carries no drawing data; `SmlRenderer` attaches its OPC-parsed anchors
    /// (matched by sheet name) after the model is built. `paginate` converts
    /// the (col,row,EMU) anchors to pixel boxes on the grid rails.
    pub(crate) drawings: Vec<super::drawings::SheetDrawing>,
    /// Anchored CHARTS from the sheet's drawing part (embedded charts) —
    /// attached exactly like `drawings` (matched by sheet name); `paginate`
    /// converts them to pixel boxes on the same rails, into `SheetPage::charts`.
    pub(crate) charts: Vec<super::drawings::SheetDrawing>,
}

/// Excel's default `baseColWidth` when `sheetFormatPr` declares none
/// (§18.3.1.81: the attribute's default is 8 characters).
const DEFAULT_BASE_COL_WIDTH: u32 = 8;
/// Excel's default row height in points when no `sheetFormatPr` is present.
/// SIMPLIFICATION: the spec marks `defaultRowHeight` REQUIRED inside
/// `sheetFormatPr`, but `sheetFormatPr` itself is optional; 15pt is the
/// conventional Calibri-11 default Excel writes.
const DEFAULT_ROW_HEIGHT_PT: f64 = 15.0;

impl SheetModel {
    /// Build an owned model from a parsed `ResolvedSheet`, measuring the
    /// digits of `normal_font`, with the shared [`FontCache`] at hand.
    pub(crate) fn from_resolved(
        sheet: &ResolvedSheet,
        normal_font: &SheetFont,
        font_cache: &FontCache,
        col_widths_degraded: bool,
        formats: &Rc<CellFormats>,
    ) -> Self {
        let mdw = normal_font.digit_px(font_cache);

        // Rows + cells (sparse) — the shared row builder, also driven by the
        // Grid-v2 window materializer over synthetic-envelope parses.
        let strings: Vec<CellString> =
            sheet.context().shared_strings.iter().map(|s| text::read(s).into()).collect();
        let col_runs = collect_col_runs(sheet);
        let rows = build_rows(sheet, &strings, formats, &col_runs);

        // ── Sheet format defaults (§18.3.1.81) ───────────────────────────────
        let (default_row_height_pt, default_col_width) = sheet_defaults(sheet);
        let own = rows.iter().filter_map(|row| Some((row.row, given(row.hidden, row.height_pt)?)));
        let heights = Rc::new(RowHeights::new(default_row_height_pt, own));

        // ── Merged-cell regions (§18.3.1.55) ─────────────────────────────────
        let merges = Rc::new(Merges::of(sheet));

        SheetModel {
            name: sheet.name().to_string(),
            dimensions: sheet.dimensions(),
            rows,
            formats: formats.clone(),
            col_runs,
            heights,
            default_col_width,
            view: ViewFlags::of(sheet),
            mdw,
            col_widths_degraded,
            merges,
            // A sheet does not have them: they are in parts of their own.
            tables: Default::default(),
            rules: Default::default(),
            drawings: Vec::new(),
            charts: Vec::new(),
        }
    }
}

/// Build the owned row models from a parsed sheet's rows (sparse: only
/// populated rows/cells, §18.3.1.35). §18.3.1.73: `@r` is OPTIONAL on `<row>` —
/// when omitted the row is implied to follow the previous one (.NET exporters
/// write r-less `<x:row>` streams; skipping them rendered such sheets blank).
///
/// Extracted verbatim from `from_resolved` so the Grid-v2 window materializer
/// (`sml::window`) builds IDENTICAL `RowData`/`CellModel` rows from a
/// synthetic-envelope parse (the v1/v2 equivalence invariant): the empty-cell
/// skip UNLESS its format paints ink (fill/border — the swatch-board rule) or
/// hides that of its row or column, and the skip of a row that has neither cells
/// nor a height or format of its own.
///
/// `strings` is the workbook's table, which the cells share. The one of `sheet`
/// itself is not looked at: it would have to be a copy for each parse.
pub(crate) fn build_rows(
    sheet: &ResolvedSheet,
    strings: &[CellString],
    formats: &CellFormats,
    col_runs: &[ColRun],
) -> Vec<RowData> {
    let mut rows = Vec::new();
    let mut next_row: u32 = 1;
    for row in sheet.rows() {
        let row_num = row.reference.unwrap_or(next_row);
        // `saturating_add`: `<row r="4294967295">` would otherwise overflow the
        // implied-row counter (debug panic / release wrap). The row itself is
        // dropped just below; the counter only has to stay monotone.
        next_row = row_num.saturating_add(1);
        // An UNADDRESSABLE row is dropped here, not snapped into the grid.
        // Every range that could reach it (`used_range_v1`, `content_bounds`,
        // `print_range`) drops it too, so the materializer and the index agree;
        // snapping instead would relocate its cells onto row 1 048 576, whose
        // contents it would then be competing with. See `MAX_ADDRESSABLE_ROW`.
        if row_num > MAX_ADDRESSABLE_ROW {
            continue;
        }
        let row_format = row.custom_format.unwrap_or(false).then(|| formats.place(row.style_index));
        let mut cells = Vec::new();
        let mut runs: Vec<(u32, u32)> = Vec::new();
        // The alignment of the last of them.
        let mut goes_on = None;
        let mut last_col = 0;
        for cell in &row.cells {
            let Some(col) = cell_column(cell.reference.as_deref(), &mut last_col) else { continue };
            let place = formats.place(cell.style_index);
            let format = formats.get(place);
            let (value, text) = resolve_cell(cell, sheet.context(), strings, format.num_fmt.as_ref(), formats);
            if text.stops() {
                goes_on = (format.goes_on() && !text.is_empty()).then_some(format.horizontal);
                runs.extend(goes_on.map(|_| (col, col)));
            } else if let Some((_, last)) = runs.last_mut().filter(|run| run.1 + 1 == col) {
                *last += u32::from(goes_on == Some(format.horizontal));
            }
            // Skip cells without a value: they contribute no ink and no
            // geometry (an empty cell is NOT a zero-width column) — UNLESS
            // their format itself paints ink (a fill or border).
            // Value-less styled cells (`<c r="A12" s="26"/>`) are how Excel
            // writes colour swatches / banded blank regions (a graduated
            // theme×tint swatch board can be built entirely of them);
            // dropping them would render the board white. A cell without a
            // look keeps that of its row or column away.
            let hides = || formats.get(blank_format(row_format, col_runs, formats, col).0).has_ink();
            if !text.stops() && !format.has_ink() && !hides() {
                continue;
            }
            cells.push(CellModel { col, text, value, format: place });
        }
        // Height is sml-styling-gated; absent → sheet default at geometry time.
        let height_pt = row_height_pt(row);
        // A HIDDEN row is kept even when empty and height-less: it must carry
        // its zero-height exception into the geometry (hidden-gated — the
        // hidden-less skip rule is unchanged).
        let hidden = row_hidden(row);
        if cells.is_empty() && height_pt.is_none() && !hidden && row_format.is_none() {
            continue;
        }
        rows.push(RowData { row: row_num, height_pt, hidden, format: row_format, cells, runs });
    }
    rows
}

/// What a cell holds.
///
/// Reads inline strings from `Cell.is` directly (a known pitfall: the resolver's
/// `<v>`-only path returns Empty for inline-string cells), shared strings from
/// `strings`, and numbers / booleans / errors via the embedded resolve context,
/// which also words the error of a shared string that is not there.
///
/// A longer text than Excel lets a cell hold ends there ([`text::read`]), for
/// everything alike: what is drawn, searched, copied and read out in the
/// formula bar. Declared: another program's file can hold more, and the rest is
/// not to be seen here. A readout goes to the page at every move of the mouse,
/// so its size has to have an end.
///
/// The runs of an inline string are read if there are `fonts` to do it.
fn cell_value(cell: &Cell, context: &ResolveContext, strings: &[CellString], date1904: bool, fonts: Option<&RunFonts>) -> CellValue {
    // Inline string (<is>): content lives in Cell.is, NOT <v>. Recover it
    // regardless of cell_type so the InlineString failure-mode (empty cell) is
    // avoided.
    let inline = cell.is.as_ref().map(|rs| fonts.map_or_else(|| text::read_runs(rs).0.into(), |fonts| fonts.read(rs)));
    if let Some(inline) = inline.filter(|t| !t.is_empty() || cell.value.is_none()) {
        return CellValue::Text(inline);
    }
    if cell.cell_type == Some(CellType::SharedString) {
        let index = cell.value.as_deref().and_then(|v| v.parse::<usize>().ok());
        if let Some(shared) = index.and_then(|i| strings.get(i)) {
            return CellValue::Text(shared.clone());
        }
    }

    match cell.resolved_value(context) {
        Resolved::Empty if cell.formula.is_some() => CellValue::Unknown,
        Resolved::Empty => CellValue::Empty,
        // The parser does not know the type `d`, and hands such a cell over without one.
        Resolved::String(s) => match date_serial(&s, date1904).filter(|_| cell.cell_type.is_none()) {
            Some(n) => CellValue::Number(n),
            None => CellValue::Text(text::read(&s).into()),
        },
        Resolved::Number(n) => CellValue::Number(n),
        Resolved::Boolean(b) => CellValue::Bool(b),
        Resolved::Error(e) => CellValue::Error(text::read(&e)),
    }
}

/// A cell's value and display text. Text and numbers are written with the
/// cell's number format, if it has one, else as in General. How wide the cell is
/// does not matter here ([`super::fit`]).
fn resolve_cell(
    cell: &Cell,
    context: &ResolveContext,
    strings: &[CellString],
    num_fmt: Option<&Rc<NumberFormat>>,
    formats: &CellFormats,
) -> (CellValue, CellText) {
    let value = cell_value(cell, context, strings, formats.date1904, Some(&formats.run_fonts));
    let text = text_of_value(&value, num_fmt);
    (value, text)
}

fn text_of_value(value: &CellValue, num_fmt: Option<&Rc<NumberFormat>>) -> CellText {
    match value {
        // No format writes what is not known, but the cell is not empty.
        CellValue::Unknown => CellText::Plain("".into()),
        _ => CellText::of(value, num_fmt),
    }
}

/// What the cells of the row that `xml` is hold, as [`build_rows`] has it, each with its
/// column. Those that hold nothing are left out.
pub(super) fn row_values(xml: &[u8], strings: &[CellString], date1904: bool) -> Vec<(u32, CellValue)> {
    let (mut values, mut from, mut last) = (Vec::new(), 0, 0);
    while let Some((start, end)) = next_tag(xml, from) {
        from = end + 1;
        let tag = &xml[start..from];
        if tag_name(tag) != (b"c", false) {
            continue;
        }
        let Some(col) = std::str::from_utf8(tag).ok().and_then(|tag| cell_column(attr_val(tag, "r"), &mut last)) else { continue };
        let read = Some(&xml[start..]).filter(|_| !tag.ends_with(b"/>")).and_then(|cell| read_value(cell, strings, date1904, None));
        if let Some((value, rest)) = read {
            from = from.max(xml.len() - rest.len());
            values.extend(Some((col, value)).filter(|(_, value)| *value != CellValue::Empty));
        }
    }
    values
}

/// What the cell that `xml` begins with holds and its text, as [`resolve_cell`] has them.
pub(super) fn cell_text(
    xml: &[u8],
    strings: &[CellString],
    num_fmt: Option<&Rc<NumberFormat>>,
    formats: &CellFormats,
) -> Option<(CellValue, CellText)> {
    let (value, _) = read_value(xml, strings, formats.date1904, Some(&formats.run_fonts))?;
    let text = text_of_value(&value, num_fmt);
    Some((value, text))
}

/// What the cell with content that `xml` begins with holds, as [`cell_value`] has it, and
/// what comes after the cell, as far as that is known without another look.
fn read_value<'x>(xml: &'x [u8], strings: &[CellString], date1904: bool, fonts: Option<&RunFonts>) -> Option<(CellValue, &'x [u8])> {
    let plain = only_value(xml).and_then(|(kind, value, rest)| {
        let value = match kind {
            "n" => CellValue::Number(value.parse().ok()?),
            "s" => CellValue::Text(strings.get(value.parse::<usize>().ok()?)?.clone()),
            "str" | "inlineStr" => CellValue::Text(text::read(value).into()),
            _ => return None,
        };
        Some((value, rest))
    });
    plain.or_else(|| Some((cell_value(&read_first(xml)?, &ResolveContext::default(), strings, date1904, fonts), xml)))
}

/// The type of the cell that `xml` begins with, its value, if that is in one piece
/// and without references, and what comes after the cell. The parser takes some
/// times as long to say the same, and a sheet can have a million such cells.
fn only_value(xml: &[u8]) -> Option<(&str, &str, &[u8])> {
    let (tag, content) = xml.split_at(find_tag_end(xml)? + 1);
    let kind = attr_val(std::str::from_utf8(tag).ok()?, "t").unwrap_or("n");
    let (start, end): (&[u8], &[u8]) = match kind {
        "inlineStr" => (b"<t", b"</t></is></c>"),
        _ => (b"<v", b"</v></c>"),
    };
    // An `<is>` counts before a value in a cell of any type.
    let is_there = |at: &[u8]| at.starts_with(start) || at == b"</c" || kind != "inlineStr" && at == b"<is";
    let content = &content[content.windows(3).position(is_there)?..];
    let value = &content[find_tag_end(content)? + 1..];
    let (value, rest) = value.split_at(value.iter().position(|b| matches!(b, b'<' | b'&'))?);
    let value = std::str::from_utf8(value).ok()?;
    Some((kind, value, rest.strip_prefix(end)?))
}

/// The serial number of a day and time that the file writes in ISO 8601, as a cell of
/// the type `d` has it (§18.18.11, §18.17.4.3). Strict workbooks do. Declared: parts of
/// a second do not count, and a time without a day stays a text.
fn date_serial(written: &str, date1904: bool) -> Option<f64> {
    let [_, _, _, _, b'-', _, _, b'-', ..] = written.as_bytes() else { return None };
    Some(serial_of(DateTime::parse_iso8601(written)?, date1904))
}

/// The serial number of a `time` (§18.17.4.1), in the 1904 date system if `date1904`.
pub(super) fn serial_of(time: DateTime, date1904: bool) -> f64 {
    let days = time.to_epoch_millis() as f64 / 86_400_000.0;
    // 1970-01-01 is 25569, and 1904-01-01 is 1462 or 0. The days before March 1900 are
    // one less than by the standard: Excel has a 29 February in that year.
    let serial = days + 25_569.0;
    serial - if date1904 { 1462.0 } else if serial < 61.0 { 1.0 } else { 0.0 }
}

/// How many characters a number has in the formula bar, at most: all the 15
/// digits that Excel keeps of it, but no long row of zeros. Declared: Excel's own
/// limit was not measured.
const BAR_CHARS: usize = 20;

/// Explicit row height in points (`@ht`), sml-styling-gated field. The whole
/// `sml` module compiles only when `sml` (and thus `sml-styling`) is armed, so
/// the field is always present here.
fn row_height_pt(row: &Row) -> Option<f64> {
    row.height
}

/// Float-dust guard for the Excel hidden-equivalences: a `width="0"` /
/// `ht="0"` written with FP noise (e.g. `1e-9`) still counts as zero.
pub(crate) const HIDDEN_ZERO_EPS: f64 = 0.001;

/// Whether a `<row>` displays as HIDDEN: `@hidden` (§18.3.1.73), or the Excel
/// equivalence `ht="0"` + `customHeight` (how Excel persists a drag-to-zero
/// row). outlineLevel/collapsed groups need no extra handling — Excel writes
/// `hidden="1"` on the collapsed members themselves.
fn row_hidden(row: &Row) -> bool {
    row.hidden.unwrap_or(false)
        || (row.custom_height.unwrap_or(false)
            && row.height.is_some_and(|h| h.abs() < HIDDEN_ZERO_EPS))
}

/// The `<cols>/<col>` runs from left to right, none over another, as [`col_run`]
/// needs them. So there are no more of them than columns, however many the file
/// has. Declared: one that lies over others counts from where it starts, or from
/// the end of the one there, up to the next. The standard has no rule for it.
/// `pub(crate)`: reused verbatim by the Grid-v2 husk parse (`sml::index`).
/// `hidden`: `@hidden` (§18.3.1.13), or the Excel equivalence `width="0"` +
/// `customWidth` (float-dust guarded).
pub(crate) fn collect_col_runs(sheet: &ResolvedSheet) -> Rc<[ColRun]> {
    let mut runs: Vec<ColRun> = Vec::new();
    for col in sheet.columns().iter().flat_map(|cols| &cols.col) {
        let first = col.start_column.max(1);
        let mut at = runs.partition_point(|r| r.max < first);
        let min = match runs.get(at) {
            Some(there) if there.min <= first => {
                at += 1;
                there.max + 1
            }
            _ => first,
        };
        let max = runs.get(at).map_or(MAX_ADDRESSABLE_COL, |next| next.min - 1).min(col.end_column);
        if min > max {
            continue;
        }
        let hidden = col.hidden.unwrap_or(false)
            || (col.custom_width.unwrap_or(false) && col.width.is_some_and(|w| w.abs() < HIDDEN_ZERO_EPS));
        runs.insert(at, ColRun { min, max, width: col.width, hidden, style: col.style });
    }
    runs.into()
}

/// The run of [`collect_col_runs`] that the 1-based column `col` is in.
pub(crate) fn col_run(runs: &[ColRun], col: u32) -> Option<&ColRun> {
    runs.get(runs.partition_point(|r| r.max < col)).filter(|r| r.min <= col)
}

/// Whether a 1-based column is hidden ([`ColRun::hidden`]).
pub(crate) fn col_hidden(runs: &[ColRun], col: u32) -> bool {
    col_run(runs, col).is_some_and(|r| r.hidden)
}

/// The last COLUMN this renderer can address: 16 384 (`XFD`).
///
/// **ECMA-376 DOES NOT BOUND THIS, and the comment must not pretend otherwise.**
/// The types behind every A1 reference — `ST_CellRef` (§18.18.7), `ST_Ref`
/// (§18.18.62), `ST_RefA` (§18.18.63) — are declared as bare `xsd:string` with
/// ZERO facets (no pattern, no length; the whole SpreadsheetML schema contains
/// no `xsd:pattern` at all), and the formal A1 grammar (§18.17.2.3.1) admits
/// `A1-relative-column = letter, {letter}` — arbitrarily many letters. The one
/// place the standard names the familiar grid is §18.17.5.1 (Limits), inside the
/// FORMULAS chapter, and it explicitly declines to make it a ceiling:
///
/// > "In SpreadsheetML, cell references range from column A1–A1048576 (column
/// > A:A) to column XFD1–XFD1048576 (column XFD:XFD). **An implementation can
/// > extend this range.**"
///
/// and §18.17.2.3 pushes the other way outright:
///
/// > "[Guidance An implementation is encouraged to not unnecessarily limit the
/// > number of rows and columns in a worksheet. end guidance]"
///
/// So this is a documented **implementation limit**, chosen for Excel
/// compatibility, not a conformance bound. It exists because Parasma's column
/// model is a DENSE rail array — `IndexGeom::col_x` holds one `f64` per column
/// in the range, and `split_col_bands`/`geom_for` walk it one column at a time —
/// so the addressable extent is exactly what the renderer can materialize. A
/// document-supplied `"ZZZZZZ1"` (column 321 272 406, schema-valid text) asks
/// for ~2.5 GB of rails; `"AATYHWUU1"` overflows `u32` outright.
///
/// **Because the bound is OURS and not the standard's, the policy attached to it
/// is REJECT, never CLAMP.** An unaddressable coordinate is DROPPED — the cell
/// is not rendered, the merge/dimension ref is ignored, the row falls out of
/// every layout range — and is never rewritten to a nearer one. Clamping would
/// move an author's cell into a *different, possibly occupied* cell and make a
/// document render wrong rather than incomplete. Every coordinate the bound
/// admits, up to and including the `XFD1048576` corner Excel itself writes for a
/// select-all merge, is passed through untouched.
pub(crate) const MAX_ADDRESSABLE_COL: u32 = 16_384;

/// The last ROW this renderer can address: 1 048 576. Same standing as
/// [`MAX_ADDRESSABLE_COL`] — see that comment for the §18.17.5.1 / §18.17.2.3
/// citations and for why the policy is REJECT rather than CLAMP. The row model
/// is a per-row walk (`plan_pages`, `print_range`, `paginate`, `build_window_page`
/// all iterate `min_row..=max_row`), so a `<row r="4000000000">` is four billion
/// iterations of work for a row that can hold nothing.
pub(crate) const MAX_ADDRESSABLE_ROW: u32 = 1_048_576;

/// Parse the leading COLUMN-letter run of an A1 reference into a 1-based column
/// number plus the remainder of the string. Mirrors the fork's private
/// `parse_column` (re-implemented here because it is not exported) EXCEPT that
/// the accumulation is checked and bounded:
///
///  * `checked_mul`/`checked_add` — the fork's `col * 26 + d` overflows `u32` on
///    an 8-letter run, which PANICS in debug and silently WRAPS in release,
///    landing the cell in an arbitrary (possibly occupied) in-grid column. A
///    reference this implementation cannot represent is one it declines to read.
///  * `> MAX_ADDRESSABLE_COL` — the renderer's documented addressable limit; see
///    that constant for why the standard does not supply one and why the policy
///    is to drop the reference rather than clamp it. The check sits INSIDE the
///    loop because `col` only ever grows, so leaving the grid is terminal.
///
/// `None` when there are no leading letters at all (the fork's `col == 0` case).
fn parse_a1_column(reference: &str) -> Option<(u32, &str)> {
    let mut col: u32 = 0;
    let mut seen_letter = false;
    let mut rest = reference;
    for (idx, ch) in reference.char_indices() {
        if ch.is_ascii_alphabetic() {
            col = col.checked_mul(26)?.checked_add(ch.to_ascii_uppercase() as u32 - 'A' as u32 + 1)?;
            if col > MAX_ADDRESSABLE_COL {
                return None;
            }
            seen_letter = true;
        } else {
            rest = &reference[idx..];
            break;
        }
    }
    if !seen_letter || col == 0 {
        return None;
    }
    Some((col, rest))
}

/// The column of a cell with the reference `reference` (§18.3.1.4 `@r`), where `last` is
/// that of the one before it in its row, 0 for the first, and then its own. A cell
/// without a reference follows the one before, as Excel for Mac has it (measured); one
/// whose reference names no column of the grid is not shown.
///
/// NOT the parser's `column_number()`, which adds up `col * 26 + d` unchecked:
/// `<c r="AATYHWUU1"/>` panics in debug and WRAPS in release, into any column. Column
/// only, so that a reference without a row still counts.
pub(super) fn cell_column(reference: Option<&str>, last: &mut u32) -> Option<u32> {
    let col = match reference {
        Some(reference) => parse_a1_column(reference)?.0,
        None => Some(*last + 1).filter(|&col| col <= MAX_ADDRESSABLE_COL)?,
    };
    *last = col;
    Some(col)
}

/// Parse a single A1 cell reference (`"A1"`, `"AB12"`) into `(col, row)`, both
/// 1-based (§18.3.1.35). Returns `None` when the reference has no column letters
/// or no row digits.
///
/// The row part is rejected when it is `0` — that one IS the standard's rule
/// (§18.17.2.3.1: "A1-relative-row = digit-sequence ; (* shall be non-zero *)")
/// — when it does not fit `u32` (`str::parse` already refuses; nothing is
/// saturated), and when it exceeds [`MAX_ADDRESSABLE_ROW`] (this renderer's
/// documented limit, dropped rather than clamped — see that constant).
pub(crate) fn parse_a1(reference: &str) -> Option<(u32, u32)> {
    let (col, rest) = parse_a1_column(reference)?;
    // Strip any '$' absolute-reference markers from the row part before parsing.
    let row: u32 = rest.trim_start_matches('$').parse().ok()?;
    if row == 0 || row > MAX_ADDRESSABLE_ROW {
        return None;
    }
    Some((col, row))
}

/// `sheetFormatPr` defaults (§18.3.1.81): the row height in points and the
/// column width, which is `defaultColWidth`, or else `baseColWidth` digits.
///
/// Declared, not measured in Excel: such a column of digits is as wide as the
/// standard's sum, 61 pixels for eight digits of Calibri 11. Excel is thought
/// to go on to the next multiple of 8 pixels, 64.
/// `pub(crate)`: reused verbatim by the Grid-v2 husk parse (`sml::index`).
pub(crate) fn sheet_defaults(sheet: &ResolvedSheet) -> (f64, ColWidth) {
    let fmt = sheet_format(sheet);
    let base = fmt.and_then(|f| f.base_col_width).unwrap_or(DEFAULT_BASE_COL_WIDTH);
    let row_height = fmt.map_or(DEFAULT_ROW_HEIGHT_PT, |f| f.default_row_height); // REQUIRED, points.
    (
        // A row is no less than a pixel high, or it is hidden. Of thinner ones a
        // window would have to hold a million.
        if row_height > 0.0 { row_height.max(0.75) } else { 0.0 },
        fmt.and_then(|f| f.default_col_width).map_or(ColWidth::Digits(base), ColWidth::Stored),
    )
}

/// Whether rows without `@ht` are as high as their text needs. Not where the
/// default height was "manually set" (`@customHeight`): there "all rows having
/// this height do not need to express the height" (§18.3.1.81). And not where it
/// is 0, which hides them.
pub(crate) fn rows_fit(sheet: &ResolvedSheet) -> bool {
    sheet_format(sheet).is_none_or(|f| !f.custom_height.unwrap_or(false) && f.default_row_height > 0.0)
}

/// `Worksheet.sheet_format` accessor (sml-styling-gated field; always present
/// under the `sml` feature).
fn sheet_format(sheet: &ResolvedSheet) -> Option<&ooxml_sml::types::SheetFormat> {
    sheet.worksheet().sheet_format.as_deref()
}

/// What a sheet shows beside its cells' own look (§18.3.1.87). All of it is on
/// where its first `sheetView` does not say otherwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ViewFlags {
    /// `@showGridLines`.
    pub(crate) grid_lines: bool,
    /// `@showZeros`: "When false, cells with zero value appear blank". On the grid
    /// and on paper. Declared: the formula bar, a copy and a search still have the
    /// zero, which is what the cell holds.
    pub(crate) zeros: bool,
    /// `@showRowColHeaders`. On the grid alone: whether paper has them is for
    /// `printOptions@headings` (§18.3.1.70) to say, which is not read yet.
    pub(crate) headings: bool,
}

impl ViewFlags {
    pub(crate) fn of(sheet: &ResolvedSheet) -> Self {
        let view = sheet.sheet_views().and_then(|views| views.sheet_view.first());
        ViewFlags {
            grid_lines: view.and_then(|v| v.show_grid_lines).unwrap_or(true),
            zeros: view.and_then(|v| v.show_zeros).unwrap_or(true),
            headings: view.and_then(|v| v.show_row_col_headers).unwrap_or(true),
        }
    }
}

/// The sheet's FROZEN pane (§18.3.1.66), if any — mirrors [`ViewFlags::of`]'s
/// first-sheetView read (the same husk-parse seam). `state="frozen"` and
/// `"frozenSplit"` are honored (the frozen part of a frozenSplit behaves the
/// same); `state="split"` (a draggable non-frozen splitter, 1/20-pt units) and
/// an absent state are IGNORED — no pane. For the frozen states `xSplit`/
/// `ySplit` are COLUMN/ROW COUNTS; weird values (negative, NaN, fractional)
/// are guarded by truncation-to-zero-floor. Both-zero splits → `None`.
pub(crate) fn frozen_pane(sheet: &ResolvedSheet) -> Option<super::pane::PaneInfo> {
    use ooxml_sml::types::PaneState;
    let view = sheet.sheet_views()?.sheet_view.first()?;
    let pane = view.pane.as_deref()?;
    if !matches!(pane.state, Some(PaneState::Frozen | PaneState::FrozenSplit)) {
        return None;
    }
    // Counts: guard non-finite/negative (→ 0); `as u32` truncates fractions and
    // saturates huge values (Rust float→int cast semantics).
    let count = |v: Option<f64>| -> u32 {
        match v {
            Some(x) if x.is_finite() && x > 0.0 => x as u32,
            _ => 0,
        }
    };
    let x_split = count(pane.x_split);
    let y_split = count(pane.y_split);
    if x_split == 0 && y_split == 0 {
        return None;
    }
    // `topLeftCell` — the body pane's saved top-left (`parse_a1` → (col, row)).
    let top_left = pane
        .top_left_cell
        .as_deref()
        .and_then(parse_a1)
        .map(|(col, row)| (row, col));
    Some(super::pane::PaneInfo { x_split, y_split, top_left })
}

// ─── colour resolution context (rgb → theme(+tint) → indexed → auto) ─────────

/// The §18.8.27 default indexed palette (legacy colour indexes 0–63). Entries
/// 0–7 duplicate 8–15 per the spec's table. Indexes 64 (system foreground) and
/// 65 (system background) are NOT palette entries — they resolve to `None`
/// (auto), letting each callsite keep its own default ink.
const DEFAULT_INDEXED_PALETTE: [&str; 64] = [
    "#000000", "#FFFFFF", "#FF0000", "#00FF00", "#0000FF", "#FFFF00", "#FF00FF", "#00FFFF",
    "#000000", "#FFFFFF", "#FF0000", "#00FF00", "#0000FF", "#FFFF00", "#FF00FF", "#00FFFF",
    "#800000", "#008000", "#000080", "#808000", "#800080", "#008080", "#C0C0C0", "#808080",
    "#9999FF", "#993366", "#FFFFCC", "#CCFFFF", "#660066", "#FF8080", "#0066CC", "#CCCCFF",
    "#000080", "#FF00FF", "#FFFF00", "#00FFFF", "#800080", "#800000", "#008080", "#0000FF",
    "#00CCFF", "#CCFFFF", "#CCFFCC", "#FFFF99", "#99CCFF", "#FF99CC", "#CC99FF", "#FFCC99",
    "#3366FF", "#33CCCC", "#99CC00", "#FFCC00", "#FF9900", "#FF6600", "#666699", "#969696",
    "#003366", "#339966", "#003300", "#333300", "#993300", "#993366", "#333399", "#333333",
];

/// The colour at a `place` that a section of a number format names
/// ([`crate::engine::numfmt::Formatted`]), in the `palette` of its workbook. A name
/// is that colour, whatever the file says. "If the color palette has been
/// customized from default values, then the colors associated with these indexes
/// will reflect those customizations" is about the numbers (§18.8.31).
pub(super) fn section_color(place: u8, palette: &[String]) -> Option<&str> {
    let place = usize::from(place);
    if place < 8 { Some(DEFAULT_INDEXED_PALETTE[place]) } else { palette.get(place).map(|color| &**color) }
}

/// Workbook-level colour resolution context: the theme palette in Excel's
/// `color@theme` INDEX order plus the effective indexed palette. Built once per
/// workbook in `SmlRenderer::from_xlsx` (the theme self-parsed from
/// `xl/theme/theme1.xml` through the load's shared OPC package) and
/// used to read its [`CellFormats`].
///
/// `theme` slot order is the documented Excel swap of the §20.1.6.2 clrScheme:
/// index 0→lt1, 1→dk1, 2→lt2, 3→dk2 (dk1/lt1 and dk2/lt2 SWAPPED vs the XML's
/// dk-first order), 4–9→accent1-6, 10→hlink, 11→folHlink. An empty string marks
/// an unresolved slot (missing theme part) → that colour resolves to `None`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ColorCtx {
    pub(crate) theme: [String; 12],
    pub(crate) indexed: Vec<String>,
}

/// The colour of a window behind its text.
pub(super) const WINDOW: &str = "#FFFFFF";

impl Default for ColorCtx {
    fn default() -> Self {
        ColorCtx {
            theme: Default::default(),
            indexed: DEFAULT_INDEXED_PALETTE.iter().map(|s| s.to_string()).collect(),
        }
    }
}

impl ColorCtx {
    /// Build from the self-parsed theme slots plus the stylesheet's optional
    /// `<colors>/<indexedColors>` overlay (§18.8.27: when present, `rgbColor`
    /// entries REPLACE the default palette by position, and there are no more
    /// than it has).
    pub(crate) fn build(theme: [String; 12], stylesheet: &Stylesheet) -> Self {
        let mut ctx = ColorCtx { theme, ..ColorCtx::default() };
        if let Some(ic) = stylesheet.colors.as_ref().and_then(|c| c.indexed_colors.as_ref()) {
            for (slot, rc) in ctx.indexed.iter_mut().zip(&ic.rgb_color) {
                if let Some(hex) = rgb_bytes_to_hex(rc.rgb.as_ref()) {
                    *slot = hex;
                }
            }
        }
        ctx
    }

    /// Resolve an SML `Color` (§18.3.1.15) to `#RRGGBB` with this precedence:
    /// `@rgb` → `@theme` → `@indexed` (§18.8.27), each with its `@tint` (§18.8.19).
    /// `None` is the automatic colour, which depends on what it is for: that of
    /// `@auto`, of index 64, the "System Foreground", and of one that is not there.
    /// Index 65, the "System Background", is the window's.
    ///
    /// Measured in Excel for Mac: the tint of an RGB and of an indexed colour, 64 like
    /// `@auto`, and 65.
    pub(crate) fn resolve(&self, color: &ooxml_sml::types::Color) -> Option<String> {
        let base = rgb_bytes_to_hex(color.rgb.as_ref()).or_else(|| match (color.theme, color.indexed) {
            (Some(slot), _) => self.theme.get(slot as usize).filter(|hex| !hex.is_empty()).cloned(),
            (_, Some(65)) => Some(WINDOW.to_string()),
            (_, index) => self.indexed.get(index? as usize).cloned(),
        })?;
        Some(crate::engine::color::apply_excel_tint(&base, color.tint.unwrap_or(0.0)))
    }

    /// `color`, or the one that is `automatic` where it is used if it is so or not named.
    pub(super) fn or(&self, color: Option<&ooxml_sml::types::Color>, automatic: &str) -> String {
        color.and_then(|color| self.resolve(color)).unwrap_or_else(|| automatic.to_string())
    }

    /// The colour a DrawingML `schemeClr` names (§20.1.2.3.29), as
    /// `#RRGGBB`: `theme` is in Excel's `color@theme` order (§18.8.3: lt1,
    /// dk1, lt2, dk2, accents, hyperlinks); text and background names take
    /// the default mapping.
    pub(crate) fn scheme_color(&self, name: &str) -> Option<String> {
        let i = match name {
            "lt1" | "bg1" => 0, "dk1" | "tx1" => 1, "lt2" | "bg2" => 2, "dk2" | "tx2" => 3,
            "accent1" => 4, "accent2" => 5, "accent3" => 6, "accent4" => 7, "accent5" => 8,
            "accent6" => 9, "hlink" => 10, "folHlink" => 11,
            _ => return None,
        };
        let hex = &self.theme[i];
        (!hex.is_empty()).then(|| format!("#{hex}"))
    }
}

/// Decoded ARGB/RGB bytes (`STUnsignedIntHex`) → `#RRGGBB` (the 4-byte ARGB
/// form drops its leading alpha byte; a bare 3-byte RGB is used as-is).
fn rgb_bytes_to_hex(bytes: Option<&impl AsRef<[u8]>>) -> Option<String> {
    let (r, g, b) = match bytes?.as_ref() {
        [_a, r, g, b] => (*r, *g, *b),
        [r, g, b] => (*r, *g, *b),
        _ => return None,
    };
    Some(format!("#{r:02X}{g:02X}{b:02X}"))
}
