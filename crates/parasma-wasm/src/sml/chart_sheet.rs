//! A chart sheet (§18.3.1.12): a sheet that has a chart as large as its page, and no
//! cells.
//!
//! As seen in Excel, the chart has the shape of the printed page inside its margins
//! ([`super::page_setup`]) and is laid out anew in it. The size that its anchor names does not
//! count. The window shows that part of the page alone, in its real size.
//!
//! Declared:
//! - `sheetView@zoomToFit` (§18.3.1.86) is not followed, as the zoom is the reader's.
//! - Of the header and the footer only the pictures are on the page ([`super::heads`]), as on
//!   that of a worksheet.

use super::index::{next_tag, tag_name};

/// Whether `xml` is the part of a chart sheet. All that is read of it, its `sheetPr`,
/// `sheetViews`, `pageMargins`, `pageSetup` and `headerFooter`, a worksheet has by the same names
/// (§A.2), so one parser reads both.
pub(super) fn is_chart_sheet(xml: &[u8]) -> bool {
    next_tag(xml, 0).is_some_and(|(tag, _)| tag_name(&xml[tag..]) == (b"chartsheet", false))
}
