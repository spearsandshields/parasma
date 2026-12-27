//! Charts (§21.2), for every host (Word, Excel, PowerPoint): bars and columns (clustered,
//! stacked, 100 % stacked, horizontal), lines, areas, pies, doughnuts, points, bubbles, stock and
//! radar charts, several of them in one plot, with trend lines, error bars and a table of values.
//!
//! A chart goes through three steps. [`read`] makes a [`Chart`](read::Chart) of its part, with
//! the colours of the document settled. [`layout`] gives each of its parts a box and draws it
//! into a list of [`marks`]. Those are painted. [`Charts`] keeps the marks, so that a chart that
//! is painted again, as at each step of a zoom, is neither read nor laid out again.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::engine::fonts::{self, FontCache};
use crate::engine::images::PartBytes;
use crate::engine::paint::Painter;
use crate::engine::text_body::BodyTheme;
use crate::engine::raw_xml::scan_attr_str;
use crate::engine::transform::Xywh;

mod axes;
mod joins;
mod labels;
mod layout;
mod marks;
mod read;
mod scale;
mod series;
mod table;
mod text;
mod trend;

use layout::Room;
use marks::{Drawn, MAX_MARKS};
use read::{Chart, Colors};

/// The most marks that are kept of all charts of a document. Declared: past them the charts that
/// were laid out first are laid out again when they are painted again.
const MAX_KEPT: usize = 2 * MAX_MARKS;

/// The charts of a document, by the keys of their parts.
#[derive(Default)]
pub(crate) struct Charts {
    parts: HashMap<String, PartBytes>,
    kept: RefCell<Kept>,
}

/// The width and the height of a chart, px.
type Size = (f64, f64);

/// The charts that are laid out, each in the size that it was painted in last.
#[derive(Default)]
struct Kept {
    drawn: HashMap<String, (Size, Option<Rc<Drawn>>)>,
    /// Their keys, the first laid out first, and how many marks they have, each chart counting
    /// for one more.
    order: VecDeque<String>,
    marks: usize,
}

impl Kept {
    fn keep(&mut self, key: &str, size: Size, drawn: Option<Rc<Drawn>>) {
        self.drop(key);
        self.marks += weight(&drawn);
        self.drawn.insert(key.to_owned(), (size, drawn));
        self.order.push_back(key.to_owned());
        while self.marks > MAX_KEPT && self.order.len() > 1 {
            let first = self.order[0].clone();
            self.drop(&first);
        }
    }

    fn drop(&mut self, key: &str) {
        if let Some((_, before)) = self.drawn.remove(key) {
            self.marks -= weight(&before);
            self.order.retain(|own| own != key);
        }
    }
}

fn weight(drawn: &Option<Rc<Drawn>>) -> usize {
    drawn.as_ref().map_or(0, |drawn| drawn.marks.len()) + 1
}

/// What a page paints its charts with.
#[derive(Clone, Copy)]
pub(crate) struct ChartPaint<'a> {
    pub(crate) charts: &'a Charts,
    pub(crate) fonts: &'a FontCache,
    /// The colours and the fonts of the document, or of the slide.
    pub(crate) theme: &'a BodyTheme,
    pub(crate) on_slide: bool,
}

impl FromIterator<(String, PartBytes)> for Charts {
    fn from_iter<T: IntoIterator<Item = (String, PartBytes)>>(parts: T) -> Self {
        Charts { parts: parts.into_iter().collect(), kept: RefCell::default() }
    }
}

/// For what a test paints without a chart.
#[cfg(test)]
impl Default for ChartPaint<'_> {
    fn default() -> Self {
        ChartPaint { charts: Box::leak(Box::default()), fonts: Box::leak(Box::new(FontCache::new())), theme: Box::leak(Box::default()), on_slide: false }
    }
}

impl Charts {
    pub(crate) fn insert(&mut self, key: String, part: PartBytes) {
        self.parts.insert(key, part);
    }

    pub(crate) fn clear(&mut self) {
        *self = Charts::default();
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.parts.contains_key(key)
    }

    pub(crate) fn get(&self, key: &str) -> Option<&PartBytes> {
        self.parts.get(key)
    }

    /// For fonts that are not those that the texts were measured by.
    pub(crate) fn forget_layouts(&self) {
        *self.kept.borrow_mut() = Kept::default();
    }

    /// The faces that the texts of the charts ask for, by the names that the parts and the theme
    /// have. Those for East Asian and complex scripts are among them only where a chart has such
    /// letters.
    pub(crate) fn font_families(&self, theme: &BodyTheme) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut seen: Vec<*const u8> = Vec::new();
        for part in self.parts.values() {
            if seen.contains(&part.as_ptr()) {
                continue;
            }
            seen.push(part.as_ptr());
            let xml = String::from_utf8_lossy(part);
            // The letters of its texts, which can stand there as references.
            let letters = ooxml_xml::unescape(&xml);
            let scripts = [
                ("<a:latin ", Some("+mn-lt"), None),
                ("<a:ea ", Some("+mn-ea").filter(|_| fonts::text_has_east_asia(&letters)), Some(fonts::DEFAULT_EAST_ASIA_FAMILY)),
                ("<a:cs ", Some("+mn-cs").filter(|_| fonts::text_has_complex(&letters)), Some(fonts::DEFAULT_COMPLEX_FAMILY)),
            ];
            for (tag, minor, none) in scripts {
                let Some(minor) = minor else { continue };
                let own = xml.split(tag).skip(1).filter_map(|tag| scan_attr_str(tag, "typeface"));
                for name in own.chain([minor.to_owned()]) {
                    let name = theme.fonts.resolve_ref(&name).or(none.map(str::to_owned));
                    if let Some(name) = name.filter(|name| !found.contains(name)) {
                        found.push(name);
                    }
                }
            }
        }
        found
    }
}

impl ChartPaint<'_> {
    /// Paint the chart `key` in its frame. Whether there is one that can be drawn.
    pub(crate) fn paint(&self, p: &dyn Painter, key: &str, (x, y, w, h): Xywh) -> bool {
        let Some(drawn) = self.drawn(key, (w, h)) else { return false };
        // Nothing shows in a frame without a size.
        if w > 0.0 && h > 0.0 {
            drawn.paint(p, (x, y));
        }
        true
    }

    fn drawn(&self, key: &str, size: Size) -> Option<Rc<Drawn>> {
        if let Some((_, drawn)) = self.charts.kept.borrow().drawn.get(key).filter(|(own, _)| *own == size) {
            return drawn.clone();
        }
        let part = self.charts.parts.get(key)?;
        let drawn = draw(part, size, self).map(Rc::new);
        self.charts.kept.borrow_mut().keep(key, size, drawn.clone());
        drawn
    }
}

/// `None` for a part that cannot be read, a chart without a series, or one that is not drawn.
fn draw(part: &[u8], (w, h): Size, with: &ChartPaint) -> Option<Drawn> {
    let colors = Colors { theme: with.theme, on_slide: with.on_slide };
    let chart = Chart::read(&read::parse(part)?, colors)?;
    // A frame without a size has nothing in it, and one of no use to anybody is no larger here.
    let size = (w.clamp(1.0, 1e5), h.clamp(1.0, 1e5));
    Some(chart.draw(&Room { size, colors, fonts: with.fonts }))
}

/// Chart copy data — the SAME parsed model the painter uses,
/// re-shaped for the clipboard TSV/data exports: series `(name, values)` in
/// chart order + the category labels. The copied numbers are always the numbers that were
/// painted. A blank point is `NaN` (the TSV writes an empty cell). `None` when the XML
/// fails to parse or carries no series, and then no chart is painted either.
pub(crate) struct ChartCopyData {
    pub(crate) categories: Vec<String>,
    pub(crate) series: Vec<(String, Vec<f64>)>,
}

/// Extract the copy model from chart XML bytes (see `ChartCopyData`).
pub(crate) fn copy_data(chart_xml: &[u8]) -> Option<ChartCopyData> {
    let colors = Colors { theme: &BodyTheme::default(), on_slide: false };
    let Chart { mut planes, .. } = Chart::read(&read::parse(chart_xml)?, colors)?;
    Some(ChartCopyData {
        // Guessed: the categories of the first axes are those of the others too.
        categories: std::mem::take(&mut planes[0].categories),
        series: planes
            .into_iter()
            .flat_map(|plane| plane.groups)
            .flat_map(|group| group.series)
            .map(|s| (s.name, s.values.into_iter().map(|v| v.unwrap_or(f64::NAN)).collect()))
            .collect(),
    })
}

#[cfg(test)]
mod tests;
