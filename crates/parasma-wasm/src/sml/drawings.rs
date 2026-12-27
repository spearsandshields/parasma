//! The drawing parts of a workbook: what they draw on each sheet, and the bytes of
//! the pictures and charts among it.
//!
//! A worksheet refers to its drawing part by `<drawing r:id>` (§18.3.1.36), and that
//! part (`xdr:wsDr`, §20.5) refers to its pictures and charts by ids in relationships
//! of its own. All of it is read through the load's shared `engine::opc::OpcPackage`
//! (one archive open per load). [`super::objects`] reads the drawing itself and puts
//! it on the sheet later, when columns and rows have their sizes.
//!
//! Pure (no web-sys) so the whole walk is natively unit-testable.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::links::REL_HYPERLINK;
use super::objects::{Common, DrawingReader, Part, SheetObject, MAX_OBJECTS};
use crate::engine::images::{ImageBytes, MediaParts, PartBytes};
use crate::engine::link::link_to;
use crate::engine::opc;

/// Relationship type of a drawing part (sheet rels → `xl/drawings/drawingN.xml`).
const REL_DRAWING: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing";
/// Relationship type of a chart part (drawing rels → `xl/charts/chartN.xml`).
const REL_CHART: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart";

/// What the drawings of a workbook hold. The bytes feed the Viewer's shared maps of
/// pictures and charts, the charts by the exact `PmlRenderer::take_charts` contract.
#[derive(Default)]
pub(crate) struct WorkbookDrawings {
    /// What is drawn on each sheet, by SHEET NAME.
    pub(crate) objects: HashMap<String, Rc<[SheetObject]>>,
    /// Picture media bytes keyed by `sml::{sheetIdx}::{relId}`.
    pub(crate) images: Vec<(String, ImageBytes)>,
    /// Raw chart-part XML keyed by `chart::sml::{sheetIdx}::{relId}`.
    pub(crate) chart_parts: Vec<(String, PartBytes)>,
}

/// Walk the sheets of the workbook `book` (through the load's SHARED
/// [`opc::OpcPackage`] — one open per load) for what is drawn on each. `common` is what
/// its shapes share.
///
/// Drawings are keyed by SHEET NAME (not index) because a sheet that cannot be read
/// has no index, and the places of the others then
/// diverge from workbook order, but names stay stable (`ResolvedSheet::name`).
/// Any structural miss (no rels, no drawing, unreadable
/// part) skips that sheet or object — graceful by construction, mirroring
/// `pml::resolve_picture_images`. So does a drawing that was read before, once
/// those have come to more than `most_repeated` bytes.
pub(crate) fn parse_workbook_drawings(
    pkg: &mut opc::OpcPackage<'_>,
    book: &super::WorkbookPart,
    common: &Rc<Common>,
    most_repeated: usize,
) -> WorkbookDrawings {
    let mut out = WorkbookDrawings::default();

    // The keys of the pictures and charts that are in `out`: one that several objects
    // show is read once.
    let mut kept: HashSet<String> = HashSet::new();
    let mut media = MediaParts::default();
    let mut seen = HashSet::new();
    let mut repeated = 0;

    for (sheet_idx, sheet) in book.sheets.iter().enumerate() {
        let Some(sheet_path) = book.sheet_part(pkg, sheet_idx) else { continue };
        let mut objects = Vec::new();

        // Sheet rels → drawing part(s) (§18.3.1.36; one per sheet in practice).
        for (nth, drawing_path) in pkg.related(&sheet_path, REL_DRAWING).into_iter().enumerate() {
            let again = !seen.insert(drawing_path.clone());
            if again && repeated > most_repeated {
                continue;
            }
            let Some(xml) = pkg.read_part(&drawing_path) else { continue };
            repeated += if again { xml.len() } else { 0 };
            let rels = pkg.rels(&drawing_path);

            let mut key = |part: Part, id: &str| {
                // A second drawing can have the ids of the first, for parts of its own.
                let own = if nth == 0 { id.to_string() } else { format!("{nth}/{id}") };
                let key = match part {
                    Part::Picture => image_key(sheet_idx, &own),
                    Part::Chart => chart_key(sheet_idx, &own),
                };
                if kept.contains(&key) {
                    return Some(key);
                }
                let rel = rels.get(id).filter(|rel| part == Part::Picture || rel.relationship_type == REL_CHART);
                let path = rel.map(|rel| opc::resolve_part_path(&drawing_path, &rel.target));
                match part {
                    // One whose bytes cannot be read has its place, where the painter
                    // shows that a picture is missing.
                    Part::Picture => {
                        let image = path.and_then(|path| media.picture(&path, &key, &mut || pkg.read_part(&path)));
                        let Some(image) = image else { return Some(key) };
                        out.images.push((key.clone(), image));
                    }
                    // Only one that the shared painter can draw (it parses and has a
                    // series), or its white ground would lie on the sheet with nothing
                    // on it. One parse at load, none for a frame.
                    Part::Chart => {
                        let path = path?;
                        let xml = media.part(&path, &key, &mut || pkg.read_part(&path).filter(|xml| crate::chart::copy_data(xml).is_some()))?;
                        out.chart_parts.push((key.clone(), xml));
                    }
                }
                kept.insert(key.clone());
                Some(key)
            };
            let link = |id: &str| {
                let rel = rels.get(id).filter(|rel| rel.relationship_type == REL_HYPERLINK)?;
                link_to(Some(&rel.target), None)
            };
            let left = MAX_OBJECTS.saturating_sub(objects.len());
            objects.extend(DrawingReader { common, key: &mut key, link: &link, left }.read(&xml));
        }
        if !objects.is_empty() {
            out.objects.insert(super::model::sheet_name(&sheet.name), objects.into());
        }
    }

    out
}

/// Sheet-namespaced image key (the `pml::shape::image_key` precedent —
/// `sml::{sheetIdx}::{relId}`). An id is only unique in its own part, so one
/// that is not of the sheet's first drawing comes with its part in front.
pub(crate) fn image_key(sheet_idx: usize, rel_id: &str) -> String {
    format!("sml::{sheet_idx}::{rel_id}")
}

/// Sheet-namespaced CHART key (the `pml::shape::chart_key` precedent —
/// `chart::sml::{sheetIdx}::{relId}`). The `chart::` prefix keeps chart keys
/// out of every image-bytes path (`is_image` = images minus charts; charts
/// copy through the object path) while addressing the Viewer's shared `chart_xml` map.
pub(crate) fn chart_key(sheet_idx: usize, rel_id: &str) -> String {
    format!("chart::sml::{sheet_idx}::{rel_id}")
}
