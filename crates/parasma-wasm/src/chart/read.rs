//! A chart as its part has it (§21.2): its groups, its axes, its texts and what they look like,
//! with the colours of the theme settled. A value that is missing costs only what it belongs to.

use std::cell::Cell;
use std::rc::Rc;

use ooxml_dml::types::{self as dml, EGFillProperties, EGLineFillProperties, STSchemeColorVal};

use crate::engine::border::{Edge, LineStyle};
use crate::engine::color::{apply_color_transforms, DmlTransform};
use crate::engine::geom::PathCmd;
use crate::engine::numfmt::{date_of, day_0, day_at, day_of, text_of, NumberFormat, RawValue};
use crate::engine::shape::{explicit_fill, line_dash, line_fill_css, line_width_px, ShapeFill};
use crate::engine::text_body::{resolve_scheme_color, BodyTheme};
use crate::engine::units::pt_to_px;

use super::joins::{ErrorBars, Joins, UpDown};
use super::marks::Look;
use super::scale::Scaling;
use super::series::symbol_path;
use super::table::Table;
use super::text::{turn_of, Lettering, Role};
use super::trend::{Trend, LEAST_FITTED, MAX_FITTED};

// ─── Values (§21.2.2) ───────────────────────────────────────────────────────

/// A chart `CT_Boolean`: present with no `val` means true (§21.2.2.1, the
/// schema default), so `<c:delete/>` deletes and `<c:smooth/>` smooths.
pub(super) fn chart_bool(b: Option<&dml::CTBoolean>) -> Option<bool> {
    b.map(|b| b.value.as_deref().is_none_or(crate::on_off))
}

/// A chart percentage (`ST_GapAmount`, `ST_Overlap`, `ST_HoleSize`): a bare
/// integer or the transitional `NN%` form, as a fraction (`150` → 1.5).
pub(super) fn chart_pct(raw: Option<&str>) -> Option<f64> {
    let s = raw?.trim();
    s.strip_suffix('%').unwrap_or(s).trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v / 100.0)
}

// ─── The chart ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ChartType {
    Bar,
    Line,
    Pie,
    Scatter,
    Area,
    Doughnut,
    Radar,
    Bubble,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Grouping {
    /// Side by side (bar `clustered`, line and area `standard`).
    Clustered,
    Stacked,
    PercentStacked,
}

/// How a blank point is drawn (§21.2.2.42 `dispBlanksAs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Blanks {
    Gap,
    Zero,
    Span,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum LegendPos {
    Right,
    Bottom,
    Top,
    Left,
    TopRight,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Symbol {
    Circle,
    Square,
    Diamond,
    Triangle,
    X,
    Plus,
    Star,
    Dash,
    Dot,
}

/// What marks the points of a series.
pub(super) struct Marker {
    pub px: f64,
    /// Its outline, round 0, 0.
    pub path: Rc<[PathCmd]>,
    pub look: Rc<Look>,
}

pub(super) struct Series {
    pub name: String,
    /// One value per category position; `None` is a blank cell.
    pub values: Vec<Option<f64>>,
    /// What bars, areas and slices look like, and the key of the series.
    pub look: Rc<Look>,
    /// The line of a line, a scatter or a radar series.
    pub line: Rc<Look>,
    pub marker: Option<Marker>,
    pub is_smooth: bool,
    /// What the points with a look of their own look like (§21.2.2.52 `dPt`), by their index.
    pub points: Vec<(usize, Rc<Look>)>,
    /// Negative bars draw inverted (§21.2.2.86 `invertIfNegative`).
    pub inverts: bool,
    /// How far pie slices are pulled out, as a fraction of the radius: the
    /// series' explosion and each point's own (§21.2.2.61).
    pub explosion: f64,
    pub point_explosion: Vec<(usize, f64)>,
    /// The labels of its points.
    pub labels: Labels,
    /// The format code of its values, unless it is General.
    pub value_format: Option<String>,
    /// Where its points are along the axis of the first values, and the format code of that. Empty
    /// for a series whose points stand at categories.
    pub xs: Vec<Option<f64>>,
    pub x_format: Option<String>,
    /// How large its bubbles are.
    pub sizes: Vec<Option<f64>>,
    pub errors: Vec<ErrorBars>,
    pub trends: Vec<Trend>,
}

/// What a data label says (§21.2.2.189 `showVal` and its like).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Shows {
    pub key: bool,
    pub series: bool,
    pub category: bool,
    pub value: bool,
    pub percent: bool,
    pub size: bool,
}

impl Shows {
    pub fn is_nothing(&self) -> bool {
        *self == Shows { key: self.key, ..Shows::default() }
    }
}

/// How the data labels of a series look (§21.2.2.49 `dLbls`), or that of a point (§21.2.2.47).
#[derive(Clone)]
pub(super) struct Label {
    pub shows: Shows,
    pub separator: Option<String>,
    /// Its own format code, none where it takes that of its value.
    pub num_fmt: Option<String>,
    pub letters: Lettering,
    pub look: Rc<Look>,
    pub at: Option<dml::DataLabelPositionType>,
}

/// The label of a point that has one of its own.
pub(super) struct OwnLabel {
    pub label: Label,
    /// What it says in place of the parts that it would show.
    pub words: Option<Words>,
    pub place: Option<Place>,
}

/// The data labels of a series.
#[derive(Default)]
pub(super) struct Labels {
    pub of_all: Option<Label>,
    /// Those of single points by their index, none for one that is deleted.
    pub own: Vec<(usize, Option<OwnLabel>)>,
    /// The line from a slice to a label that stands away from it.
    pub leader: Option<Rc<Look>>,
}

/// The groups that have the same two axes, and what they share.
pub(super) struct Plane {
    /// The axis of the categories, or of the first values of points.
    pub cat: Axis,
    pub val: Axis,
    pub groups: Vec<Group>,
    /// One for each value of its series.
    pub categories: Vec<String>,
    /// Where its categories are along an axis of dates.
    pub dates: Option<Dates>,
}

/// The series that are drawn in one way (§21.2.2.16 `c:barChart` and its like).
pub(super) struct Group {
    pub kind: ChartType,
    pub is_horizontal: bool,
    /// Whether the outlines of a radar chart are filled.
    pub is_filled: bool,
    pub grouping: Grouping,
    /// Gap between category groups, as a fraction of a bar's width.
    pub gap_width: f64,
    /// Overlap between bars of one category, -1..1.
    pub overlap: f64,
    pub series: Vec<Series>,
    /// Pie, doughnut (and a single series with varyColors): each point
    /// is its own colour and the legend lists the categories.
    pub varies: bool,
    /// Where a pie's first slice starts, degrees clockwise from 12 o'clock
    /// (§21.2.2.68 `firstSliceAng`).
    pub first_slice_deg: f64,
    /// A doughnut's hole, as a fraction of its radius (§21.2.2.82).
    pub hole: f64,
    /// How large bubbles are drawn.
    pub bubbles: Bubbles,
    pub joins: Joins,
}

/// How the sizes of bubbles are drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bubbles {
    /// How large the largest one is, as a share of what is usual (§21.2.2.21 `bubbleScale`).
    pub scale: f64,
    /// Whether the size is the width of a bubble, not its area (§21.2.2.193 `sizeRepresents`).
    pub is_width: bool,
    /// Whether those below 0 are drawn (§21.2.2.185 `showNegBubbles`).
    pub has_negative: bool,
}

/// Where a part of the chart stands by `c:manualLayout` (§21.2.2.104), in fractions of the chart.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Place {
    pub x: Option<At>,
    pub y: Option<At>,
    pub w: Option<At>,
    pub h: Option<At>,
    /// Whether the box of a plot is that of its axes alone (`layoutTarget`, §21.2.2.89).
    pub is_inner: bool,
}

/// `edge` or `factor` (§21.2.3.20): from the corner of the chart, or from where the part would
/// stand by itself. For a width, up to that place or as wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum At {
    Edge(f64),
    Factor(f64),
}

pub(super) enum Words {
    Rich(Box<dml::TextBody>),
    Plain(String),
}

/// The title of the chart or of an axis (§21.2.2.210 `c:title`).
pub(super) struct Title {
    pub words: Words,
    pub letters: Lettering,
    pub place: Option<Place>,
    /// Whether the plot goes on under it.
    pub is_over: bool,
    pub look: Rc<Look>,
}

/// Where an axis crosses the other one (§21.2.2.33 `crosses`, §21.2.2.34 `crossesAt`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Crosses {
    /// At 0, or at the end that is nearest to it. At the first category.
    Zero,
    Min,
    Max,
    /// At a value, a date or the number of a category.
    At(f64),
}

/// Where the labels of an axis are (§21.2.2.207 `tickLblPos`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LabelsAt {
    Axis,
    /// At the side of the plot where the other axis begins, and where it ends.
    Low,
    High,
}

/// The marks of the steps of an axis (§21.2.2.101 `majorTickMark`): whether they stand on the
/// side of its labels, and on the other one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Ticks {
    pub outer: bool,
    pub inner: bool,
}

pub(super) struct Axis {
    pub is_deleted: bool,
    pub scaling: Scaling,
    pub crosses: Crosses,
    /// None for an axis without labels.
    pub labels: Option<LabelsAt>,
    /// How far its labels are from it, as a share of what is usual (§21.2.2.91 `lblOffset`).
    pub offset: f64,
    pub ticks: Ticks,
    pub minor_ticks: Ticks,
    /// Each which category has a label, and each which one a mark (§21.2.2.208 `tickLblSkip`,
    /// §21.2.2.209 `tickMarkSkip`).
    pub label_step: Option<usize>,
    pub tick_step: Option<usize>,
    /// Whether an axis of values crosses the other one on a category, and not between two
    /// (§21.2.2.32 `crossBetween`).
    pub is_mid: bool,
    pub gridlines: Option<Rc<Look>>,
    pub minor_gridlines: Option<Rc<Look>>,
    pub line: Rc<Look>,
    pub letters: Lettering,
    pub title: Option<Title>,
    /// The labels' own format code (§21.2.2.121 `numFmt`), `None` when the
    /// axis takes its data's format (`sourceLinked`) or names none.
    pub num_fmt: Option<String>,
    /// Display units (§21.2.2.45): the divisor, and the caption to show
    /// when the chart asks for one (`dispUnitsLbl`).
    pub unit: Option<(f64, Option<&'static str>)>,
}

pub(super) struct Legend {
    pub pos: LegendPos,
    pub is_over: bool,
    /// Entries removed with `legendEntry/delete` (by entry index).
    pub hidden: Vec<usize>,
    pub letters: Lettering,
    pub place: Option<Place>,
    pub look: Rc<Look>,
}

pub(super) struct Chart {
    /// Those on the first axes, then those on the second. There is one at least, and each has a
    /// group with a series.
    pub planes: Vec<Plane>,
    pub title: Option<Title>,
    pub legend: Option<Legend>,
    /// Whether its dates count from 1904 (§21.2.2.38).
    pub date1904: bool,
    pub blanks: Blanks,
    pub plot_place: Option<Place>,
    pub table: Option<Table>,
    /// The chart area (chartSpace `spPr`) and the plot area.
    pub ground: Rc<Look>,
    pub plot_ground: Rc<Look>,
}

// ─── Looks ──────────────────────────────────────────────────────────────────

/// Office's default series colours: accents 1-6, then the same accents darker.
pub(super) const DEFAULT_COLORS: &[&str] = &[
    "#4472c4", "#ed7d31", "#a5a5a5", "#ffc000", "#5b9bd5",
    "#70ad47", "#264478", "#9e480e", "#636363", "#997300",
];

/// The colours of the document that a chart is in.
#[derive(Clone, Copy)]
pub(super) struct Colors<'a> {
    pub theme: &'a BodyTheme,
    /// Whether it is on a slide, where a chart has no ground and no frame by itself. Guessed.
    pub on_slide: bool,
}

impl Colors<'_> {
    fn scheme(&self, name: STSchemeColorVal) -> Option<String> {
        resolve_scheme_color(&name, self.theme)
    }

    /// The automatic colour of the `idx`th series or point: Office's default
    /// chart style cycles the six accents, then the accents darker (luminance
    /// 60 %), then lighter (80 % plus 20 %), from the document's theme.
    pub fn palette(&self, idx: usize) -> String {
        use STSchemeColorVal::*;
        let Some(accent) = self.scheme([Accent1, Accent2, Accent3, Accent4, Accent5, Accent6][idx % 6]) else {
            return DEFAULT_COLORS[idx % DEFAULT_COLORS.len()].to_string();
        };
        let xs: &[DmlTransform] = match (idx / 6) % 3 {
            0 => &[],
            1 => &[DmlTransform::LumMod(0.6)],
            _ => &[DmlTransform::LumMod(0.8), DmlTransform::LumOff(0.2)],
        };
        apply_color_transforms(&accent, xs).0
    }

    /// The line of axes, gridlines and frames without a look of their own: a tint of 75 % of
    /// the colour of the texts, 0.75 points wide (§21.2.3.46). In two charts that Office drew
    /// all three have it, where the standard has the axes in that colour itself.
    pub fn automatic_line(&self) -> Edge {
        solid(self.tint_of_text(0.75), 0.75)
    }

    /// That of error bars, trend lines and the lines that join points: the colour of the texts
    /// itself (§21.2.3.46).
    pub fn other_line(&self) -> Edge {
        solid(self.tint_of_text(1.0), 0.75)
    }

    fn tint_of_text(&self, tint: f64) -> String {
        let text = self.scheme(STSchemeColorVal::Tx1).unwrap_or_else(|| "#000000".to_owned());
        if tint == 1.0 { text } else { apply_color_transforms(&text, &[DmlTransform::Tint(tint)]).0 }
    }

    /// The fill that `sp_pr` names, `Some(None)` for none at all. Declared: a picture and the
    /// fill of a group are as if nothing were said.
    fn fill(&self, sp_pr: Option<&dml::CTShapeProperties>) -> Option<Option<ShapeFill>> {
        use EGFillProperties as F;
        match sp_pr?.fill_properties.as_deref()? {
            F::NoFill(_) => Some(None),
            F::BlipFill(_) | F::GrpFill(_) => None,
            fill => explicit_fill(fill, &|name| self.scheme(*name)).map(Some),
        }
    }

    /// The line that `sp_pr` names (§20.1.2.2.24), with what it leaves out from `automatic`.
    fn line(&self, sp_pr: Option<&dml::CTShapeProperties>, automatic: Option<Edge>) -> Option<Edge> {
        let Some(own) = sp_pr.and_then(|sp_pr| sp_pr.line.as_deref()) else { return automatic };
        let fill = own.line_fill_properties.as_deref();
        if matches!(fill, Some(EGLineFillProperties::NoFill(_))) {
            return None;
        }
        let (color, width) = automatic.map(|line| (line.color, line.width_px)).unzip();
        Some(Edge {
            color: line_fill_css(fill, &|name| self.scheme(*name)).or(color)?,
            width_px: own.width.map(|own| line_width_px(Some(own))).or(width).unwrap_or(pt_to_px(0.75)),
            dash: line_dash(own.line_dash_properties.as_deref()),
            style: LineStyle::Single,
        })
    }

    /// What `sp_pr` makes of a part that looks like `automatic` by itself.
    pub fn look(&self, sp_pr: Option<&dml::CTShapeProperties>, automatic: Look) -> Rc<Look> {
        Rc::new(Look { fill: self.fill(sp_pr).unwrap_or(automatic.fill), line: self.line(sp_pr, automatic.line) })
    }

    /// A line alone.
    pub fn stroke(&self, sp_pr: Option<&dml::CTShapeProperties>, automatic: Edge) -> Rc<Look> {
        Rc::new(Look { fill: None, line: self.line(sp_pr, Some(automatic)) })
    }
}

fn solid(color: String, width_pt: f64) -> Edge {
    Edge { color, width_px: pt_to_px(width_pt), dash: None, style: LineStyle::Single }
}

fn filled(color: String) -> Look {
    Look { fill: Some(ShapeFill::Solid(color)), line: None }
}

/// The parts every series type shares, read once.
struct RawSeries<'a> {
    idx: u32,
    order: u32,
    tx: Option<&'a dml::SeriesText>,
    sp_pr: Option<&'a dml::CTShapeProperties>,
    cat: Option<&'a dml::AxisDataSource>,
    val: Option<&'a dml::NumericDataSource>,
    size: Option<&'a dml::NumericDataSource>,
    marker: Option<&'a dml::ChartMarker>,
    smooth: Option<bool>,
    d_pt: &'a [dml::DataPoint],
    labels: Option<&'a dml::DataLabels>,
    errors: Vec<&'a dml::ErrorBars>,
    trends: &'a [dml::Trendline],
    invert_if_negative: bool,
    /// A pie series' explosion, % of the radius (§21.2.2.61).
    explosion: Option<u32>,
}

/// The shared parts of each series of a chart group. `$cat` and `$val` name
/// the category and value fields (scatter series use `x_val`/`y_val`);
/// `marker` and `smooth` are read where the series type has them.
macro_rules! raw_series {
    (@one $s:ident, $cat:ident, $val:ident, $marker:expr, $smooth:expr, $invert:expr) => {
        RawSeries {
            idx: $s.idx.value,
            order: $s.order.value,
            tx: $s.tx.as_deref(),
            sp_pr: $s.sp_pr.as_deref(),
            cat: $s.$cat.as_deref(),
            val: $s.$val.as_deref(),
            size: None,
            marker: $marker,
            smooth: $smooth,
            d_pt: &$s.d_pt,
            labels: $s.d_lbls.as_deref(),
            errors: Vec::new(),
            trends: &[],
            invert_if_negative: $invert,
            explosion: None,
        }
    };
    // Those of the kinds that can have error bars and trend lines.
    (@more $s:ident, $of:expr) => {
        RawSeries { errors: $s.err_bars.iter().map(|own| -> &dml::ErrorBars { own }).take(2).collect(), trends: &$s.trendline, ..$of }
    };
    (@one $s:ident, $cat:ident, $val:ident, $marker:expr, $smooth:expr) => {
        raw_series!(@one $s, $cat, $val, $marker, $smooth, false)
    };
    ($ser:expr, $cat:ident, $val:ident, explode) => {
        $ser.iter()
            .map(|s| RawSeries { explosion: s.explosion.as_ref().map(|e| e.value), ..raw_series!(@one s, $cat, $val, None, None) })
            .collect::<Vec<_>>()
    };
    ($ser:expr, $cat:ident, $val:ident, invert) => {
        $ser.iter()
            .map(|s| raw_series!(@more s, raw_series!(@one s, $cat, $val, None, None, chart_bool(s.invert_if_negative.as_deref()).unwrap_or(false))))
            .collect::<Vec<_>>()
    };
    ($ser:expr, $cat:ident, $val:ident, size) => {
        $ser.iter()
            .map(|s| RawSeries {
                size: s.bubble_size.as_deref(),
                ..raw_series!(@more s, raw_series!(@one s, $cat, $val, None, None, chart_bool(s.invert_if_negative.as_deref()).unwrap_or(false)))
            })
            .collect::<Vec<_>>()
    };
    ($ser:expr, $cat:ident, $val:ident) => {
        $ser.iter().map(|s| raw_series!(@more s, raw_series!(@one s, $cat, $val, None, None))).collect::<Vec<_>>()
    };
    ($ser:expr, $cat:ident, $val:ident, marker) => {
        $ser.iter().map(|s| raw_series!(@one s, $cat, $val, s.marker.as_deref(), None)).collect::<Vec<_>>()
    };
    ($ser:expr, $cat:ident, $val:ident, marker, smooth) => {
        $ser.iter()
            .map(|s| raw_series!(@more s, raw_series!(@one s, $cat, $val, s.marker.as_deref(), chart_bool(s.smooth.as_deref()))))
            .collect::<Vec<_>>()
    };
}

/// What the kinds of groups say, each in its own element.
struct RawGroup<'a> {
    kind: ChartType,
    series: Vec<RawSeries<'a>>,
    is_horizontal: bool,
    grouping: Grouping,
    gap: Option<f64>,
    overlap: Option<f64>,
    vary: Option<bool>,
    /// The data labels of the series that have none of their own.
    labels: Option<&'a dml::DataLabels>,
    /// Whether its series have markers if they say nothing.
    has_markers: bool,
    /// Whether the outlines of a radar chart are filled.
    is_filled: bool,
    first_slice: Option<&'a dml::FirstSliceAngle>,
    hole: f64,
    /// Whether the series of points have lines, and smooth ones, if they say nothing.
    has_lines: bool,
    is_smooth: bool,
    /// Whether its lines are those of a 3-D chart: ribbons, which have their colour in their fill
    /// and in `a:ln` a line round them, as a rule none.
    are_ribbons: bool,
    bubbles: Bubbles,
    drops: Option<&'a dml::ChartLines>,
    spans: Option<&'a dml::ChartLines>,
    up_down: Option<&'a dml::UpDownBars>,
    axes: &'a [dml::CTUnsignedInt],
}

impl<'a> RawGroup<'a> {
    fn new(kind: ChartType, series: Vec<RawSeries<'a>>, vary: Option<&dml::CTBoolean>, labels: Option<&'a dml::DataLabels>) -> Self {
        RawGroup {
            kind,
            series,
            is_horizontal: false,
            grouping: Grouping::Clustered,
            gap: None,
            overlap: None,
            vary: chart_bool(vary),
            labels,
            has_markers: false,
            is_filled: false,
            first_slice: None,
            hole: 0.0,
            has_lines: true,
            is_smooth: false,
            are_ribbons: false,
            bubbles: Bubbles { scale: 1.0, is_width: false, has_negative: false },
            drops: None,
            spans: None,
            up_down: None,
            axes: &[],
        }
    }
}

/// The groups of a plot.
///
/// Declared: the 3-D kinds are drawn as the flat ones, a pie of a pie (§21.2.2.126) as its main
/// pie, a stock chart (§21.2.2.198) as lines, and a surface chart is not drawn.
fn raw_groups(plot: &dml::PlotArea) -> Vec<RawGroup<'_>> {
    use dml::{BarDirectionType, BarGroupingType, GroupingType, ScatterStyleType};
    use ChartType::*;
    let bars = |g: Option<&dml::BarGrouping>| match g.and_then(|g| g.value.as_ref()) {
        Some(BarGroupingType::Stacked) => Grouping::Stacked,
        Some(BarGroupingType::PercentStacked) => Grouping::PercentStacked,
        _ => Grouping::Clustered,
    };
    let grouping = |g: Option<&dml::ChartGrouping>| match g.and_then(|g| g.value.as_ref()) {
        Some(GroupingType::Stacked) => Grouping::Stacked,
        Some(GroupingType::PercentStacked) => Grouping::PercentStacked,
        _ => Grouping::Clustered,
    };
    let mut all = Vec::new();
    all.extend(plot.bar_chart.iter().map(|b| RawGroup {
        axes: &b.ax_id,
        is_horizontal: b.bar_dir.value == Some(BarDirectionType::Bar),
        grouping: bars(b.grouping.as_deref()),
        gap: chart_pct(b.gap_width.as_deref().and_then(|g| g.value.as_deref())),
        overlap: chart_pct(b.overlap.as_deref().and_then(|o| o.value.as_deref())),
        ..RawGroup::new(Bar, raw_series!(b.ser, cat, value, invert), b.vary_colors.as_deref(), b.d_lbls.as_deref())
    }));
    all.extend(plot.bar3_d_chart.iter().map(|b| RawGroup {
        axes: &b.ax_id,
        is_horizontal: b.bar_dir.value == Some(BarDirectionType::Bar),
        grouping: bars(b.grouping.as_deref()),
        gap: chart_pct(b.gap_width.as_deref().and_then(|g| g.value.as_deref())),
        ..RawGroup::new(Bar, raw_series!(b.ser, cat, value, invert), b.vary_colors.as_deref(), b.d_lbls.as_deref())
    }));
    all.extend(plot.line_chart.iter().map(|l| RawGroup {
        axes: &l.ax_id,
        grouping: grouping(Some(&l.grouping)),
        has_markers: chart_bool(l.marker.as_deref()).unwrap_or(true),
        drops: l.drop_lines.as_deref(),
        spans: l.hi_low_lines.as_deref(),
        up_down: l.up_down_bars.as_deref(),
        ..RawGroup::new(Line, raw_series!(l.ser, cat, value, marker, smooth), l.vary_colors.as_deref(), l.d_lbls.as_deref())
    }));
    all.extend(plot.line3_d_chart.iter().map(|l| RawGroup {
        axes: &l.ax_id,
        are_ribbons: true,
        grouping: grouping(Some(&l.grouping)),
        ..RawGroup::new(Line, raw_series!(l.ser, cat, value, marker, smooth), l.vary_colors.as_deref(), l.d_lbls.as_deref())
    }));
    all.extend(plot.pie_chart.iter().map(|pie| RawGroup {
        first_slice: pie.first_slice_ang.as_deref(),
        ..RawGroup::new(Pie, raw_series!(pie.ser, cat, value, explode), pie.vary_colors.as_deref(), pie.d_lbls.as_deref())
    }));
    all.extend(plot.pie3_d_chart.iter().map(|pie| RawGroup::new(Pie, raw_series!(pie.ser, cat, value, explode), pie.vary_colors.as_deref(), pie.d_lbls.as_deref())));
    all.extend(plot.doughnut_chart.iter().map(|d| RawGroup {
        first_slice: d.first_slice_ang.as_deref(),
        // Office writes the hole size; absent, half the radius.
        hole: d.hole_size.as_deref().map_or(0.5, |h| chart_pct(h.value.as_deref()).unwrap_or(0.1)).clamp(0.0, 0.9),
        ..RawGroup::new(Doughnut, raw_series!(d.ser, cat, value, explode), d.vary_colors.as_deref(), d.d_lbls.as_deref())
    }));
    all.extend(plot.scatter_chart.iter().map(|s| RawGroup {
        axes: &s.ax_id,
        has_markers: !matches!(s.scatter_style.value, Some(ScatterStyleType::Line | ScatterStyleType::Smooth | ScatterStyleType::None)),
        has_lines: !matches!(s.scatter_style.value, Some(ScatterStyleType::Marker | ScatterStyleType::None)),
        is_smooth: matches!(s.scatter_style.value, Some(ScatterStyleType::Smooth | ScatterStyleType::SmoothMarker)),
        ..RawGroup::new(Scatter, raw_series!(s.ser, x_val, y_val, marker, smooth), s.vary_colors.as_deref(), s.d_lbls.as_deref())
    }));
    all.extend(plot.area_chart.iter().map(|a| RawGroup {
        axes: &a.ax_id,
        grouping: grouping(a.grouping.as_deref()),
        drops: a.drop_lines.as_deref(),
        ..RawGroup::new(Area, raw_series!(a.ser, cat, value), a.vary_colors.as_deref(), a.d_lbls.as_deref())
    }));
    all.extend(plot.area3_d_chart.iter().map(|a| RawGroup {
        axes: &a.ax_id,
        grouping: grouping(a.grouping.as_deref()),
        drops: a.drop_lines.as_deref(),
        ..RawGroup::new(Area, raw_series!(a.ser, cat, value), a.vary_colors.as_deref(), a.d_lbls.as_deref())
    }));
    all.extend(plot.radar_chart.iter().map(|r| RawGroup {
        axes: &r.ax_id,
        has_markers: r.radar_style.value == Some(dml::RadarStyleType::Marker),
        is_filled: r.radar_style.value == Some(dml::RadarStyleType::Filled),
        ..RawGroup::new(Radar, raw_series!(r.ser, cat, value, marker), r.vary_colors.as_deref(), r.d_lbls.as_deref())
    }));
    all.extend(plot.of_pie_chart.iter().map(|o| RawGroup::new(Pie, raw_series!(o.ser, cat, value, explode), o.vary_colors.as_deref(), o.d_lbls.as_deref())));
    all.extend(plot.stock_chart.iter().map(|st| RawGroup {
        axes: &st.ax_id,
        has_markers: true,
        drops: st.drop_lines.as_deref(),
        spans: st.hi_low_lines.as_deref(),
        up_down: st.up_down_bars.as_deref(),
        ..RawGroup::new(Line, raw_series!(st.ser, cat, value, marker, smooth), None, st.d_lbls.as_deref())
    }));
    all.extend(plot.bubble_chart.iter().map(|b| RawGroup {
        axes: &b.ax_id,
        bubbles: Bubbles {
            scale: chart_pct(b.bubble_scale.as_deref().and_then(|own| own.value.as_deref())).unwrap_or(1.0).clamp(0.0, 3.0),
            is_width: b.size_represents.as_deref().is_some_and(|own| own.value == Some(dml::SizeRepresentsType::W)),
            has_negative: chart_bool(b.show_neg_bubbles.as_deref()).unwrap_or(false),
        },
        ..RawGroup::new(Bubble, raw_series!(b.ser, x_val, y_val, size), b.vary_colors.as_deref(), b.d_lbls.as_deref())
    }));
    all
}

pub(super) fn parse(xml: &[u8]) -> Option<dml::ChartSpace> {
    ooxml_dml::parse_chart_space(xml).ok()
}

impl Chart {
    /// `None` for a chart that has no series, or none that is drawn.
    pub fn read(space: &dml::ChartSpace, colors: Colors) -> Option<Chart> {
        let chart = &space.chart;
        let plot = &chart.plot_area;
        let date1904 = chart_bool(space.date1904.as_deref()).unwrap_or(false);
        let all = space.tx_pr.as_deref();
        let planes = planes(plot, date1904, all, colors);
        if planes.is_empty() {
            return None;
        }
        let ground = match colors.on_slide {
            true => Look::default(),
            false => {
                let white = || "#FFFFFF".to_owned();
                let fill = colors.scheme(STSchemeColorVal::Bg1).unwrap_or_else(white);
                Look { line: Some(colors.automatic_line()), ..filled(fill) }
            }
        };
        Some(Chart {
            title: chart_title(chart, all, colors),
            planes,
            legend: chart.legend.as_deref().map(|own| legend(own, all, colors)),
            date1904,
            blanks: match chart.disp_blanks_as.as_deref().and_then(|d| d.value.as_ref()) {
                Some(dml::DisplayBlanksAsType::Span) => Blanks::Span,
                Some(dml::DisplayBlanksAsType::Zero) => Blanks::Zero,
                _ => Blanks::Gap,
            },
            plot_place: place(plot.layout.as_deref()),
            table: plot.d_table.as_deref().map(|own| Table::read(own, all, colors)),
            ground: colors.look(space.sp_pr.as_deref(), ground),
            plot_ground: colors.look(plot.sp_pr.as_deref(), Look::default()),
        })
    }
}

/// The most groups that a chart has here. Declared: those after them are left out.
const MAX_GROUPS: usize = 64;

/// The groups of `plot` by their axes: those on its first ones, then the others.
///
/// Guessed: areas are under bars, bars under lines and lines under points, and all on the first
/// axes under what is on the second. The legend has them in the same order.
fn planes(plot: &dml::PlotArea, date1904: bool, all: Option<&dml::TextBody>, colors: Colors) -> Vec<Plane> {
    let mut raw = raw_groups(plot);
    raw.retain(|group| !group.series.is_empty());
    raw.sort_by_key(|group| match group.kind {
        ChartType::Area | ChartType::Doughnut => 0,
        ChartType::Bar | ChartType::Pie => 1,
        ChartType::Line | ChartType::Radar => 2,
        ChartType::Scatter | ChartType::Bubble => 3,
    });
    raw.truncate(MAX_GROUPS);
    // Points have two values each, and bubbles three, and those with error bars of their own more.
    let count: usize = raw.iter().map(|group| {
        let own = match group.kind {
            ChartType::Scatter => 2,
            ChartType::Bubble => 3,
            _ => 1,
        };
        group.series.iter().map(|series| own + 2 * series.errors.iter().filter(|errors| errors.plus.is_some() || errors.minus.is_some()).count()).sum::<usize>()
    }).sum();
    let most = (MAX_VALUES / count.max(1)).min(MAX_POINTS);
    let mut sets: Vec<(RawAxes, Vec<RawGroup>)> = Vec::new();
    for group in raw {
        let axes = RawAxes::of(plot, &group);
        match sets.iter_mut().find(|(own, _)| own.key == axes.key) {
            Some((_, groups)) => groups.push(group),
            None => sets.push((axes, vec![group])),
        }
    }
    sets.sort_by_key(|(axes, _)| axes.rank);
    let fitted = Cell::new(MAX_FITTED);
    sets.into_iter().map(|(axes, groups)| Plane::read(axes, groups, most, date1904, &fitted, all, colors)).collect()
}

impl Plane {
    fn read(axes: RawAxes, mut raw: Vec<RawGroup>, most: usize, date1904: bool, fitted: &Cell<usize>, all: Option<&dml::TextBody>, colors: Colors) -> Plane {
        for group in &mut raw {
            // §21.2.2.128 `order`: series plot and list in this order.
            group.series.sort_by_key(|s| s.order);
        }
        // Categories: the first series that names any; else 1..N.
        let series = || raw.iter().flat_map(|group| &group.series);
        let count = series().map(|s| point_count(s.val).min(most)).max().unwrap_or(0);
        let mut categories = series()
            .find_map(|s| category_labels(s.cat, most, date1904))
            .unwrap_or_else(|| (1..=count.max(1)).map(|i| i.to_string()).collect());
        categories.resize(categories.len().max(count), String::new());
        let dates = match axes.cat {
            Some(RawCat::Dates(axis)) => series().find_map(|s| numbers_of(s.cat, most)).and_then(|numbers| Dates::read(axis, &numbers, categories.len(), date1904)),
            _ => None,
        };
        let (cat, val) = axes.read(all, colors);
        // Points on an axis of categories stand at these.
        let has_numbers = matches!(axes.cat, Some(RawCat::Values(_)));
        let reading = SeriesReading { count: categories.len(), most, has_numbers, places: dates.as_ref().map(|dates| &dates.places[..]), fitted, all, colors };
        let groups = raw.into_iter().map(|raw| Group::read(raw, &reading)).collect();
        Plane { cat, val, groups, categories, dates }
    }

    /// Whether the values go across: horizontal bars are the only ones.
    pub fn is_flat(&self) -> bool {
        self.groups.iter().any(|group| group.is_horizontal)
    }

    /// Whether the values are shares of a whole.
    pub fn is_percent(&self) -> bool {
        self.groups.iter().any(Group::is_percent)
    }

    /// Whether its points stand at numbers, not at categories.
    pub fn has_numbers(&self) -> bool {
        self.groups.iter().any(|group| group.series.iter().any(|series| !series.xs.is_empty()))
    }

    /// The format code of the first values that have one, which a source-linked axis shows.
    pub fn value_format(&self) -> Option<&str> {
        self.groups.iter().flat_map(|group| &group.series).find_map(|series| series.value_format.as_deref())
    }
}

/// What the series of a plane are read with.
struct SeriesReading<'a> {
    /// How many categories there are, and how many points a series has at most.
    count: usize,
    most: usize,
    /// Whether points stand at numbers.
    has_numbers: bool,
    /// Where the categories are on an axis of dates.
    places: Option<&'a [i64]>,
    /// How many points more the trend lines of the chart can be made of.
    fitted: &'a Cell<usize>,
    all: Option<&'a dml::TextBody>,
    colors: Colors<'a>,
}

impl Group {
    fn read(raw: RawGroup, reading: &SeriesReading) -> Group {
        let kind = raw.kind;
        let series = raw.series.iter().map(|s| Series::read(s, &raw, reading)).collect();
        let colors = reading.colors;
        let line = |own: &dml::ChartLines| colors.stroke(own.sp_pr.as_deref(), colors.other_line());
        // Black on white, nearly (§21.2.3.46).
        let bar = |own: &Option<Box<dml::UpDownBar>>, tint: f64| {
            let automatic = Look { line: Some(colors.other_line()), ..filled(colors.tint_of_text(tint)) };
            own.as_ref().map_or_else(Rc::default, |own| colors.look(own.sp_pr.as_deref(), automatic))
        };
        let joins = Joins {
            drops: raw.drops.map(line),
            spans: raw.spans.map(line),
            bars: raw.up_down.map(|own| UpDown {
                gap: chart_pct(own.gap_width.as_deref().and_then(|own| own.value.as_deref())).unwrap_or(1.5).max(0.0),
                up: bar(&own.up_bars, 0.05),
                down: bar(&own.down_bars, 0.95),
            }),
        };
        let is_stacked = raw.grouping != Grouping::Clustered;
        Group {
            kind,
            is_horizontal: raw.is_horizontal,
            is_filled: raw.is_filled,
            grouping: raw.grouping,
            gap_width: raw.gap.unwrap_or(1.5),
            // Stacked bars overlap fully whatever the file says.
            overlap: if is_stacked && kind == ChartType::Bar { 1.0 } else { raw.overlap.unwrap_or(0.0).clamp(-1.0, 1.0) },
            series,
            // §21.2.2.227 varyColors: pies vary unless the chart says not;
            // other charts only when they have one series.
            varies: match kind {
                ChartType::Pie | ChartType::Doughnut => raw.vary.unwrap_or(true),
                _ => raw.vary.unwrap_or(false) && raw.series.len() == 1 && kind == ChartType::Bar,
            },
            first_slice_deg: raw.first_slice.and_then(|a| a.value).map_or(0.0, f64::from),
            hole: raw.hole,
            bubbles: raw.bubbles,
            joins,
        }
    }

    /// The trend lines of its series, each with that. A stack has none.
    pub fn trends(&self) -> impl Iterator<Item = (&Series, &Trend)> {
        self.series.iter().filter(|_| !self.is_stacked()).flat_map(|series| series.trends.iter().map(move |own| (series, own)))
    }

    /// How many points each of its series has.
    pub fn count(&self) -> usize {
        self.series.first().map_or(0, |series| series.values.len())
    }

    /// The series that a pie or a doughnut draws. Declared: a pie has only its first one.
    pub fn rings(&self) -> &[Series] {
        &self.series[..if self.kind == ChartType::Doughnut { self.series.len() } else { 1 }]
    }

    pub fn is_stacked(&self) -> bool {
        self.grouping != Grouping::Clustered && matches!(self.kind, ChartType::Bar | ChartType::Line | ChartType::Area)
    }

    pub fn is_percent(&self) -> bool {
        self.grouping == Grouping::PercentStacked && self.is_stacked()
    }

    /// Each series' value as plotted at category `ci`: blank as the chart
    /// says, stacked on the series before it, and as a share of the
    /// category total in a 100 % stack. Returns (base, top) per series.
    pub fn plotted(&self, ci: usize, blanks: Blanks) -> Vec<Option<(f64, f64)>> {
        let raw = self.series.iter().map(|s| match s.values.get(ci).copied().flatten() {
            Some(v) => Some(v),
            None if blanks == Blanks::Zero => Some(0.0),
            None => None,
        });
        if !self.is_stacked() {
            return raw.map(|v| v.map(|v| (0.0, v))).collect();
        }
        let total: f64 = if self.is_percent() { raw.clone().flatten().map(f64::abs).sum() } else { 0.0 };
        let mut pos = 0.0;
        let mut neg = 0.0;
        raw.map(|v| {
            let v = v?;
            let v = if total > 0.0 { v / total } else { v };
            let base = if v >= 0.0 { pos } else { neg };
            if v >= 0.0 { pos += v } else { neg += v }
            Some((base, base + v))
        })
        .collect()
    }

    /// What point `pi` of series `si` looks like: as it says itself (`dPt`), else in the colour
    /// of the point where the colours vary by point, else as its series.
    pub fn point_look(&self, si: usize, pi: usize, colors: Colors) -> Rc<Look> {
        let Some(series) = self.series.get(si) else { return Rc::new(filled(colors.palette(pi))) };
        if let Ok(at) = series.points.binary_search_by_key(&pi, |(i, _)| *i) {
            return series.points[at].1.clone();
        }
        if self.varies {
            return Rc::new(Look { line: series.look.line.clone(), ..filled(colors.palette(pi)) });
        }
        series.look.clone()
    }
}

impl Series {
    /// The sum of the slices of a pie, none if it has none.
    pub fn total(&self) -> Option<f64> {
        let total: f64 = self.values.iter().map(|v| v.unwrap_or(0.0).max(0.0)).sum();
        (total > 0.0 && total.is_finite()).then_some(total)
    }

    fn read(raw: &RawSeries, group: &RawGroup, reading: &SeriesReading) -> Series {
        let SeriesReading { count, most, all, colors, .. } = *reading;
        let mut values = numeric_values(raw.val, most);
        values.resize(count, None);
        let idx = raw.idx as usize;
        let own = colors.palette(idx);
        let has_lines = matches!(group.kind, ChartType::Line | ChartType::Scatter | ChartType::Radar);
        // A series that is a line has its colour there, and its `a:ln` is no line round it.
        let look = match has_lines {
            true => Rc::new(Look { line: None, ..Look::clone(&colors.look(raw.sp_pr, filled(own.clone()))) }),
            false => colors.look(raw.sp_pr, filled(own.clone())),
        };
        let line = match &look.fill {
            Some(ShapeFill::Solid(color)) => color.clone(),
            // A line has one colour. Declared: that of the middle.
            Some(ShapeFill::Gradient { stops, .. }) if group.are_ribbons => stops[stops.len() / 2].1.clone(),
            _ => own.clone(),
        };
        // §21.2.2.52: a point that says nothing of its fill has that of its series, or its own
        // where the colours vary.
        let varies = group.vary.unwrap_or(matches!(group.kind, ChartType::Pie | ChartType::Doughnut));
        let mut points: Vec<(usize, Rc<Look>)> = raw.d_pt.iter()
            .filter(|d| d.sp_pr.is_some())
            .map(|d| {
                let at = d.idx.value as usize;
                let automatic = match varies {
                    true => Look { line: look.line.clone(), ..filled(colors.palette(at)) },
                    false => Look::clone(&look),
                };
                (at, colors.look(d.sp_pr.as_deref(), automatic))
            })
            .collect();
        points.sort_by_key(|(at, _)| *at);
        // Points whose first values are texts, or that have none, stand at 1, 2, 3.
        let (mut xs, x_format) = numbers_of(raw.cat, most).filter(|(xs, _)| xs.iter().any(Option::is_some)).unwrap_or_default();
        if !reading.has_numbers {
            xs.clear();
        } else if xs.is_empty() {
            xs = (1..=count).map(|n| Some(n as f64)).collect();
        }
        let name = series_name(raw.tx).unwrap_or_else(|| format!("Series{}", raw.idx.saturating_add(1)));
        let trends = if raw.trends.is_empty() || reading.fitted.get() < LEAST_FITTED {
            Vec::new()
        } else {
            let at = |i: usize| if reading.has_numbers { xs.get(i).copied().flatten() } else { Some(reading.places.map_or(i as f64, |places| places[i] as f64) + 1.0) };
            let points: Vec<(f64, f64)> = values.iter().enumerate().filter_map(|(i, v)| at(i).zip(*v)).collect();
            let cost = points.len().max(LEAST_FITTED);
            let count = raw.trends.len().min(reading.fitted.get() / cost);
            reading.fitted.set(reading.fitted.get() - count * cost);
            raw.trends[..count].iter().filter_map(|own| Trend::read(own, &name, &points, all, colors)).collect()
        };
        let mut line = match has_lines {
            true if group.are_ribbons => Rc::new(Look { fill: None, line: Some(solid(line, 2.25)) }),
            true => colors.stroke(raw.sp_pr, solid(line, 2.25)),
            false => Rc::default(),
        };
        if !group.has_lines && raw.sp_pr.is_none_or(|sp_pr| sp_pr.line.is_none()) {
            line = Rc::default();
        }
        Series {
            name,
            errors: raw.errors.iter().filter_map(|own| ErrorBars::read(own, &values, &xs, colors)).collect(),
            trends,
            values,
            line,
            marker: marker(raw.marker, group.has_markers, look.fill.clone(), colors),
            look,
            is_smooth: raw.smooth.unwrap_or(group.is_smooth),
            points,
            inverts: raw.invert_if_negative,
            explosion: raw.explosion.map_or(0.0, |e| f64::from(e) / 100.0),
            point_explosion: raw.d_pt.iter()
                .filter_map(|d| d.explosion.as_ref().map(|e| (d.idx.value as usize, f64::from(e.value) / 100.0)))
                .collect(),
            labels: raw.labels.or(group.labels).map(|own| labels(own, all, colors)).unwrap_or_default(),
            value_format: value_format(raw.val),
            xs,
            x_format,
            sizes: numeric_values(raw.size, most),
        }
    }
}

// ─── Titles, legend, places ─────────────────────────────────────────────────

/// The title of a chart. One without words has the name of the only series, and so has a chart
/// that says neither that it has a title nor that it has none (§21.2.2.7 `autoTitleDeleted`).
///
/// Guessed: a title without words over several series is "Chart Title", and a series without a
/// name gives its chart no title.
fn chart_title(chart: &dml::Chart, all: Option<&dml::TextBody>, colors: Colors) -> Option<Title> {
    let only = || {
        let groups = raw_groups(&chart.plot_area);
        let mut series = groups.iter().flat_map(|group| &group.series);
        let first = series.next()?;
        if series.next().is_some() { None } else { series_name(first.tx) }
    };
    match chart.title.as_deref() {
        Some(own) => title(own, Role::Title, all, colors, &|| only().unwrap_or_else(|| "Chart Title".to_owned())),
        None if chart_bool(chart.auto_title_deleted.as_deref()).unwrap_or(false) => None,
        None => title(&dml::ChartTitle::default(), Role::Title, all, colors, &|| only().unwrap_or_default()),
    }
}

/// `None` for a title without a letter.
fn title(own: &dml::ChartTitle, role: Role, all: Option<&dml::TextBody>, colors: Colors, automatic: &dyn Fn() -> String) -> Option<Title> {
    let mut letters = Lettering::of(own.tx_pr.as_deref(), role, all);
    let words = match own.tx.as_deref() {
        Some(dml::ChartText { rich: Some(rich), .. }) => {
            letters.turn = turn_of(rich).or(letters.turn);
            Words::Rich(rich.clone())
        }
        Some(dml::ChartText { str_ref: Some(cell), .. }) => Words::Plain(cached_text(cell)?),
        _ => Words::Plain(automatic()),
    };
    let is_blank = match &words {
        Words::Rich(rich) => rich.p.iter().all(|p| p.text_run.is_empty()),
        Words::Plain(text) => text.trim().is_empty(),
    };
    (!is_blank).then(|| Title {
        words,
        letters,
        place: place(own.layout.as_deref()),
        is_over: chart_bool(own.overlay.as_deref()).unwrap_or(false),
        look: colors.look(own.sp_pr.as_deref(), Look::default()),
    })
}

/// The legend (§21.2.2.93).
fn legend(l: &dml::Legend, all: Option<&dml::TextBody>, colors: Colors) -> Legend {
    use dml::LegendPositionType as P;
    Legend {
        // ST_LegendPos defaults to "r".
        pos: match l.legend_pos.as_deref().and_then(|p| p.value.as_ref()) {
            Some(P::B) => LegendPos::Bottom,
            Some(P::T) => LegendPos::Top,
            Some(P::L) => LegendPos::Left,
            Some(P::Tr) => LegendPos::TopRight,
            _ => LegendPos::Right,
        },
        is_over: chart_bool(l.overlay.as_deref()).unwrap_or(false),
        hidden: l.legend_entry.iter()
            .filter(|e| chart_bool(e.delete.as_deref()).unwrap_or(false))
            .map(|e| e.idx.value as usize)
            .collect(),
        letters: Lettering::of(l.tx_pr.as_deref(), Role::Label, all),
        place: place(l.layout.as_deref()),
        look: colors.look(l.sp_pr.as_deref(), Look::default()),
    }
}

/// `None` for a part that stands where it does by itself.
pub(super) fn place(layout: Option<&dml::ChartLayout>) -> Option<Place> {
    let own = layout?.manual_layout.as_deref()?;
    let at = |mode: &Option<Box<dml::LayoutMode>>, value: &Option<Box<dml::CTDouble>>| {
        let value = value.as_ref().map(|v| v.value).filter(|v| v.is_finite())?.clamp(-4.0, 4.0);
        // Without a mode it is `factor` (§21.2.3.20).
        let is_edge = mode.as_ref().and_then(|mode| mode.value.as_ref()) == Some(&dml::LayoutModeType::Edge);
        Some(if is_edge { At::Edge(value) } else { At::Factor(value) })
    };
    let is_inner = own.layout_target.as_ref().and_then(|target| target.value.as_ref()) == Some(&dml::LayoutTargetType::Inner);
    Some(Place {
        x: at(&own.x_mode, &own.x),
        y: at(&own.y_mode, &own.y),
        w: at(&own.w_mode, &own.width),
        h: at(&own.h_mode, &own.height),
        is_inner,
    })
}

// ─── Data labels ────────────────────────────────────────────────────────────

/// What the labels of a series and that of a point have in common. `$under` is what a point has
/// where it says nothing.
macro_rules! label {
    ($own:expr, $all:expr, $colors:expr, $under:expr) => {{
        let (own, under): (_, Option<&Label>) = ($own, $under);
        let flag = |own: &Option<Box<dml::CTBoolean>>, under: fn(&Shows) -> bool| {
            chart_bool(own.as_deref()).unwrap_or_else(|| under(&$under.map(|label| label.shows).unwrap_or_default()))
        };
        Label {
            shows: Shows {
                key: flag(&own.show_legend_key, |on| on.key),
                series: flag(&own.show_ser_name, |on| on.series),
                category: flag(&own.show_cat_name, |on| on.category),
                value: flag(&own.show_val, |on| on.value),
                percent: flag(&own.show_percent, |on| on.percent),
                size: flag(&own.show_bubble_size, |on| on.size),
            },
            separator: own.separator.as_ref().map(|own| own.to_string()).or_else(|| under?.separator.clone()),
            num_fmt: match own.num_fmt.as_deref() {
                Some(own) => Some(own.format_code.clone()).filter(|_| !own.source_linked.unwrap_or(false)),
                None => under.and_then(|label| label.num_fmt.clone()),
            },
            letters: match (own.tx_pr.as_deref(), under) {
                (None, Some(under)) => under.letters.clone(),
                (own, _) => Lettering::of(own, Role::Label, $all),
            },
            look: match (own.sp_pr.as_deref(), under) {
                (None, Some(under)) => under.look.clone(),
                (own, _) => $colors.look(own, Look::default()),
            },
            at: own.d_lbl_pos.as_ref().map(|at| at.value).or_else(|| under?.at),
        }
    }};
}

fn labels(own: &dml::DataLabels, all: Option<&dml::TextBody>, colors: Colors) -> Labels {
    if chart_bool(own.delete.as_deref()).unwrap_or(false) {
        return Labels::default();
    }
    let of_all = label!(own, all, colors, None::<&Label>);
    let mut of_points: Vec<(usize, Option<OwnLabel>)> = own.d_lbl.iter().map(|own| {
        let is_deleted = chart_bool(own.delete.as_deref()).unwrap_or(false);
        let label = (!is_deleted).then(|| {
            let mut label = label!(own, all, colors, Some(&of_all));
            let words = match own.tx.as_deref() {
                Some(dml::ChartText { rich: Some(rich), .. }) => {
                    label.letters.turn = turn_of(rich).or(label.letters.turn);
                    Some(Words::Rich(rich.clone()))
                }
                Some(dml::ChartText { str_ref: Some(cell), .. }) => cached_text(cell).map(Words::Plain),
                _ => None,
            };
            OwnLabel { label, words, place: place(own.layout.as_deref()) }
        });
        (own.idx.value as usize, label)
    }).collect();
    of_points.sort_by_key(|(at, _)| *at);
    let has_leaders = chart_bool(own.show_leader_lines.as_deref()).unwrap_or(false);
    Labels {
        leader: has_leaders.then(|| colors.stroke(own.leader_lines.as_ref().and_then(|own| own.sp_pr.as_deref()), colors.automatic_line())),
        of_all: Some(of_all),
        own: of_points,
    }
}

impl Labels {
    /// The label of point `at`, with what it has of its own.
    pub fn of(&self, at: usize) -> Option<(&Label, Option<&OwnLabel>)> {
        if let Ok(found) = self.own.binary_search_by_key(&at, |(own, _)| *own) {
            let own = self.own[found].1.as_ref()?;
            return (own.words.is_some() || !own.label.shows.is_nothing()).then_some((&own.label, Some(own)));
        }
        self.of_all.as_ref().filter(|label| !label.shows.is_nothing()).map(|label| (label, None))
    }

    pub fn is_empty(&self) -> bool {
        self.own.is_empty() && self.of_all.as_ref().is_none_or(|label| label.shows.is_nothing())
    }
}

// ─── Axes ───────────────────────────────────────────────────────────────────

/// What the kinds of axes have in common.
macro_rules! axis {
    ($a:expr, $all:expr, $colors:expr) => {{
        let (a, all, colors): (_, _, Colors) = ($a, $all, $colors);
        let line = || colors.automatic_line();
        let scaling = &a.scaling;
        let limit = |own: &Option<Box<dml::CTDouble>>| own.as_ref().map(|v| v.value).filter(|v| v.is_finite());
        Axis {
            is_deleted: chart_bool(a.delete.as_deref()).unwrap_or(false),
            scaling: Scaling {
                min: limit(&scaling.min),
                max: limit(&scaling.max),
                major: None,
                minor: None,
                log_base: scaling.log_base.as_ref().map(|l| l.value).filter(|b| b.is_finite() && *b > 1.0),
                is_reversed: scaling.orientation.as_ref().and_then(|o| o.value.as_ref()) == Some(&dml::AxisOrientationType::MaxMin),
            },
            crosses: match (a.crosses.as_ref().map(|own| own.value), limit(&a.crosses_at)) {
                (_, Some(at)) => Crosses::At(at),
                (Some(dml::AxisCrossesType::Max), _) => Crosses::Max,
                (Some(dml::AxisCrossesType::Min), _) => Crosses::Min,
                _ => Crosses::Zero,
            },
            labels: match a.tick_lbl_pos.as_ref().and_then(|t| t.value.as_ref()) {
                Some(dml::TickLabelPositionType::None) => None,
                Some(dml::TickLabelPositionType::Low) => Some(LabelsAt::Low),
                Some(dml::TickLabelPositionType::High) => Some(LabelsAt::High),
                _ => Some(LabelsAt::Axis),
            },
            offset: 1.0,
            ticks: ticks(a.major_tick_mark.as_deref(), Ticks { outer: true, inner: false }),
            minor_ticks: ticks(a.minor_tick_mark.as_deref(), Ticks::default()),
            label_step: None,
            tick_step: None,
            is_mid: false,
            gridlines: a.major_gridlines.as_ref().map(|own| colors.stroke(own.sp_pr.as_deref(), line())),
            minor_gridlines: a.minor_gridlines.as_ref().map(|own| colors.stroke(own.sp_pr.as_deref(), line())),
            line: colors.stroke(a.sp_pr.as_deref(), line()),
            letters: Lettering::of(a.tx_pr.as_deref(), Role::Label, all),
            title: a.title.as_deref().and_then(|own| title(own, Role::AxisTitle, all, colors, &|| "Axis Title".to_owned())),
            num_fmt: a.num_fmt.as_ref().filter(|f| !f.source_linked.unwrap_or(false)).map(|f| f.format_code.clone()),
            unit: None,
        }
    }};
}

/// The marks that `own` names. Where the file says nothing they are `automatic`: Office leaves out
/// `out` for the steps and `none` for the smaller ones, though the standard has `cross` for both.
fn ticks(own: Option<&dml::TickMark>, automatic: Ticks) -> Ticks {
    use dml::TickMarkType as T;
    let Some(own) = own else { return automatic };
    let (outer, inner) = match own.value {
        Some(T::Out) => (true, false),
        Some(T::In) => (false, true),
        Some(T::None) => (false, false),
        Some(T::Cross) | None => (true, true),
    };
    Ticks { outer, inner }
}

/// The axis of the categories, in its element.
#[derive(Clone, Copy)]
enum RawCat<'a> {
    Names(&'a dml::CategoryAxis),
    Dates(&'a dml::DateAxis),
    /// That of the first values of points.
    Values(&'a dml::ValueAxis),
}

/// The two axes of a group (§21.2.2.9 `axId`).
struct RawAxes<'a> {
    cat: Option<RawCat<'a>>,
    val: Option<&'a dml::ValueAxis>,
    /// What two groups on the same axes have in common.
    key: Option<(u32, u32)>,
    /// The place of its values' axis among those of the file, which has the first ones first.
    rank: usize,
}

impl<'a> RawAxes<'a> {
    /// The axes that `group` names, and for those that the file does not have the first ones that
    /// it has.
    fn of(plot: &'a dml::PlotArea, group: &RawGroup) -> Self {
        if matches!(group.kind, ChartType::Pie | ChartType::Doughnut) {
            return RawAxes { cat: None, val: None, key: None, rank: 0 };
        }
        // No chart has as many axes as this.
        let values = || plot.val_ax.iter().take(4 * MAX_GROUPS);
        let is_own = |id: &dml::CTUnsignedInt| group.axes.iter().take(4).any(|own| own.value == id.value);
        let is_first = !values().any(|v| is_own(&v.ax_id));
        let mut own: Vec<&dml::ValueAxis> = values().filter(|v| is_first || is_own(&v.ax_id)).take(2).collect();
        let names = || plot.cat_ax.iter().take(4 * MAX_GROUPS);
        let dates = || plot.date_ax.iter().take(4 * MAX_GROUPS);
        let mut cat = names().find(|c| is_own(&c.ax_id)).map(RawCat::Names).or_else(|| dates().find(|d| is_own(&d.ax_id)).map(RawCat::Dates));
        if cat.is_none() && matches!(group.kind, ChartType::Scatter | ChartType::Bubble) {
            // One that runs across is that of the first values. Of two that say the same it is
            // the one that the group names first.
            let is_across = |v: &dml::ValueAxis| matches!(v.ax_pos.value, dml::AxisPositionType::B | dml::AxisPositionType::T);
            if let [a, b] = own[..] {
                let is_a = match is_across(a) == is_across(b) {
                    true => group.axes.first().is_none_or(|first| first.value == a.ax_id.value),
                    false => is_across(a),
                };
                cat = Some(RawCat::Values(if is_a { a } else { b }));
                own.remove(usize::from(!is_a));
            }
        } else if cat.is_none() {
            cat = names().next().map(RawCat::Names).or_else(|| dates().next().map(RawCat::Dates));
        }
        let val = own.first().copied();
        let id = match cat {
            Some(RawCat::Names(c)) => c.ax_id.value,
            Some(RawCat::Dates(d)) => d.ax_id.value,
            Some(RawCat::Values(v)) => v.ax_id.value,
            None => 0,
        };
        let val_id = val.map_or(0, |v| v.ax_id.value);
        RawAxes { cat, val, key: Some((id, val_id)), rank: values().position(|v| v.ax_id.value == val_id).unwrap_or(0) }
    }

    /// The axis of the categories, and that of the values. One that the file does not have looks
    /// like an axis without a look of its own.
    fn read(&self, all: Option<&dml::TextBody>, colors: Colors) -> (Axis, Axis) {
        let line = || Rc::new(Look { fill: None, line: Some(colors.automatic_line()) });
        let none = |gridlines| Axis {
            is_deleted: false,
            scaling: Scaling::default(),
            crosses: Crosses::Zero,
            labels: Some(LabelsAt::Axis),
            offset: 1.0,
            ticks: Ticks::default(),
            minor_ticks: Ticks::default(),
            label_step: None,
            tick_step: None,
            is_mid: false,
            gridlines,
            minor_gridlines: None,
            line: line(),
            letters: Lettering::of(None, Role::Label, all),
            title: None,
            num_fmt: None,
            unit: None,
        };
        let step = |own: &Option<Box<dml::AxisUnit>>| own.as_ref().map(|u| u.value).filter(|u| u.is_finite() && *u > 0.0);
        let values = |v: &dml::ValueAxis| {
            let mut axis = axis!(v, all, colors);
            axis.scaling.major = step(&v.major_unit);
            axis.scaling.minor = step(&v.minor_unit);
            axis.unit = display_units(v.disp_units.as_deref());
            axis.is_mid = v.cross_between.as_ref().is_some_and(|own| own.value == dml::CrossBetweenType::MidCat);
            axis
        };
        let offset = |own: Option<&dml::LabelOffset>| chart_pct(own.and_then(|own| own.value.as_deref())).unwrap_or(1.0).clamp(0.0, 10.0);
        let skip = |own: &Option<Box<dml::AxisSkip>>| own.as_ref().map(|own| own.value as usize).filter(|own| *own > 0);
        let cat = self.cat.map(|cat| match cat {
            RawCat::Names(c) => Axis {
                offset: offset(c.lbl_offset.as_deref()),
                label_step: skip(&c.tick_lbl_skip),
                tick_step: skip(&c.tick_mark_skip),
                ..axis!(c, all, colors)
            },
            RawCat::Dates(d) => Axis { offset: offset(d.lbl_offset.as_deref()), ..axis!(d, all, colors) },
            RawCat::Values(v) => values(v),
        });
        (cat.unwrap_or_else(|| none(None)), self.val.map(values).unwrap_or_else(|| none(Some(line()))))
    }
}

// ─── Dates ──────────────────────────────────────────────────────────────────

/// What an axis of dates counts (§21.2.2.18 `baseTimeUnit`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TimeUnit {
    Days,
    Months,
    Years,
}

/// The categories of an axis of dates (§21.2.2.39 `dateAx`), each as far from the first one as its
/// date is.
pub(super) struct Dates {
    unit: TimeUnit,
    /// Its first date, in days.
    first: u32,
    /// How many days, months or years there are from the first date to the last one.
    pub count: usize,
    /// The place of each category among them. One past the limits of the axis is not one of them.
    pub places: Vec<i64>,
    /// The step of its labels, if the file names one.
    pub step: Option<(usize, TimeUnit)>,
    /// The format code of the dates.
    pub format: Option<String>,
    day_0: u32,
}

impl Dates {
    /// None if there is no date.
    fn read(axis: &dml::DateAxis, (numbers, format): &(Vec<Option<f64>>, Option<String>), count: usize, date1904: bool) -> Option<Self> {
        let day_0 = day_0(date1904);
        let days: Vec<Option<u32>> = numbers.iter().map(|own| day_of((*own)?, day_0)).collect();
        let unit = |own: &Option<Box<dml::TimeUnit>>| own.as_ref().map(|own| match own.value {
            Some(dml::TimeUnitType::Months) => TimeUnit::Months,
            Some(dml::TimeUnitType::Years) => TimeUnit::Years,
            _ => TimeUnit::Days,
        });
        let base = unit(&axis.base_time_unit).unwrap_or_else(|| {
            // Guessed: the largest unit in which no two dates are the same.
            let mut sorted: Vec<u32> = days.iter().flatten().copied().collect();
            sorted.sort_unstable();
            sorted.dedup();
            let differ = |unit: TimeUnit| sorted.len() > 1 && sorted.windows(2).all(|pair| unit.of(pair[0]) != unit.of(pair[1]));
            [TimeUnit::Years, TimeUnit::Months].into_iter().find(|unit| differ(*unit)).unwrap_or(TimeUnit::Days)
        });
        let limit = |own: &Option<Box<dml::CTDouble>>| day_of(own.as_ref()?.value, day_0);
        let first = limit(&axis.scaling.min).or(days.iter().flatten().min().copied())?;
        let last = limit(&axis.scaling.max).or(days.iter().flatten().max().copied())?.max(first);
        let place = |day: u32| i64::from(base.of(day)) - i64::from(base.of(first));
        let mut before = 0;
        let places = (0..count).map(|i| {
            before = days.get(i).copied().flatten().map_or(before, place);
            before
        }).collect();
        let step = axis.major_unit.as_ref().map(|own| own.value).filter(|own| (1.0..1e6).contains(own));
        Some(Dates {
            unit: base,
            first,
            count: place(last) as usize + 1,
            places,
            step: step.map(|step| (step as usize, unit(&axis.major_time_unit).unwrap_or(base))),
            format: format.clone(),
            day_0,
        })
    }

    /// The place of the date `serial`.
    pub fn place(&self, serial: f64) -> i64 {
        day_of(serial, self.day_0).map_or(0, |day| i64::from(self.unit.of(day)) - i64::from(self.unit.of(self.first)))
    }

    /// The places of the first date and of every `step`th after it, with their dates as serial
    /// numbers.
    pub fn steps(&self, (step, unit): (usize, TimeUnit)) -> Vec<(usize, f64)> {
        let (year, month, day) = date_of(self.first);
        let mut all = Vec::new();
        for n in (0..MAX_DATES as u32).map(|n| n * step.max(1) as u32) {
            let date = match unit {
                TimeUnit::Days => self.first + n,
                TimeUnit::Months => {
                    let months = year * 12 + month - 1 + n;
                    day_at(months / 12, months % 12 + 1, day.max(1))
                }
                TimeUnit::Years => day_at(year + n, month, day.max(1)),
            };
            let place = (self.unit.of(date) - self.unit.of(self.first)) as usize;
            if place >= self.count {
                break;
            }
            // A step can be smaller than what the axis counts.
            if all.last().is_none_or(|(before, _)| *before < place) {
                all.push((place, f64::from(date - self.day_0)));
            }
        }
        all
    }

    /// The steps that its labels can have by themselves, the smallest first. Guessed.
    pub fn choices(&self) -> impl Iterator<Item = (usize, TimeUnit)> {
        let days = [1, 2, 7, 14].map(|n| (n, TimeUnit::Days));
        let months = [1, 2, 3, 6].map(|n| (n, TimeUnit::Months));
        let years = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1_000].map(|n| (n, TimeUnit::Years));
        let least = self.unit;
        days.into_iter().chain(months).chain(years).skip_while(move |(_, unit)| *unit != least)
    }
}

/// The most labels of an axis of dates.
const MAX_DATES: usize = 2_000;

impl TimeUnit {
    /// How many units there are before `day`.
    fn of(self, day: u32) -> u32 {
        let (year, month, _) = date_of(day);
        match self {
            TimeUnit::Days => day,
            TimeUnit::Months => year * 12 + month - 1,
            TimeUnit::Years => year,
        }
    }
}

/// Display units (§21.2.2.45): a built-in unit or a custom divisor, with the
/// caption Office shows when `dispUnitsLbl` is present. Declared: a caption
/// with its own text (`dispUnitsLbl/tx`) shows the built-in name.
fn display_units(d: Option<&dml::DisplayUnits>) -> Option<(f64, Option<&'static str>)> {
    use dml::BuiltInUnitType as U;
    let d = d?;
    let (div, name) = match d.built_in_unit.as_deref().and_then(|b| b.value.as_ref()) {
        Some(U::Hundreds) => (1e2, "Hundreds"),
        Some(U::Thousands) => (1e3, "Thousands"),
        Some(U::TenThousands) => (1e4, "Ten Thousands"),
        Some(U::HundredThousands) => (1e5, "Hundred Thousands"),
        Some(U::Millions) => (1e6, "Millions"),
        Some(U::TenMillions) => (1e7, "Ten Millions"),
        Some(U::HundredMillions) => (1e8, "Hundred Millions"),
        Some(U::Billions) => (1e9, "Billions"),
        Some(U::Trillions) => (1e12, "Trillions"),
        None => (d.cust_unit.as_ref().map(|c| c.value).filter(|v| v.is_finite() && *v > 0.0)?, ""),
    };
    Some((div, d.disp_units_lbl.as_ref().map(|_| name).filter(|n| !n.is_empty())))
}

impl Axis {
    /// The label of the value `v`: in display units, in the format of the axis or in `source`,
    /// that of its data. A share is a percentage.
    pub fn value_label(&self, v: f64, source: Option<&str>, is_percent: bool, date1904: bool) -> String {
        let v = v / self.unit.map_or(1.0, |u| u.0);
        let code = if is_percent { Some("0%") } else { self.num_fmt.as_deref().or(source) };
        number_label(v, code.unwrap_or("General"), date1904)
    }
}

// ─── Data ───────────────────────────────────────────────────────────────────

/// `v` in the number format `code`, in a chart whose dates count from 1904 if
/// `date1904`.
pub(super) fn number_label(v: f64, code: &str, date1904: bool) -> String {
    text_of(&RawValue::Number(v), &NumberFormat::parse(code).with_1904(date1904))
}

/// A series' name (§21.2.2.215 `tx`): its cached string or its literal `v`.
fn series_name(tx: Option<&dml::SeriesText>) -> Option<String> {
    let tx = tx?;
    tx.str_ref.as_deref().and_then(cached_text).or_else(|| tx.v.as_ref().map(|v| v.to_string()))
}

/// The text that a reference had when the file was saved. Guessed: that of several cells has a
/// space between them.
fn cached_text(of: &dml::StringReference) -> Option<String> {
    let cache = of.str_cache.as_deref()?;
    let texts: Vec<&str> = cache.pt.iter().take(16).map(|pt| pt.v.as_str()).collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// The markers of a series (§21.2.2.106): their symbol and size (points), a circle
/// if the series says nothing and those of its group have some.
fn marker(own: Option<&dml::ChartMarker>, has_markers: bool, fill: Option<ShapeFill>, colors: Colors) -> Option<Marker> {
    use dml::MarkerStyleType as M;
    let symbol = match own.and_then(|m| m.symbol.as_deref()).map(|s| &s.value) {
        Some(M::None) => return None,
        Some(M::Square) => Symbol::Square,
        Some(M::Diamond) => Symbol::Diamond,
        Some(M::Triangle) => Symbol::Triangle,
        Some(M::X) => Symbol::X,
        Some(M::Plus) => Symbol::Plus,
        Some(M::Star) => Symbol::Star,
        Some(M::Dash) => Symbol::Dash,
        Some(M::Dot) => Symbol::Dot,
        Some(M::Circle | M::Picture | M::Auto) => Symbol::Circle,
        None if has_markers => Symbol::Circle,
        None => return None,
    };
    // A symbol of strokes has its colour in them.
    let is_strokes = matches!(symbol, Symbol::X | Symbol::Plus | Symbol::Star);
    let line = match (&fill, is_strokes) {
        (Some(ShapeFill::Solid(color)), true) => Some(solid(color.clone(), 0.75)),
        _ => None,
    };
    let size = own.and_then(|m| m.size.as_deref()).and_then(|s| s.value).map_or(5.0, f64::from);
    let px = pt_to_px(size);
    Some(Marker { path: symbol_path(symbol, px), px, look: colors.look(own.and_then(|m| m.sp_pr.as_deref()), Look { fill, line }) })
}

/// A value source's format code, unless it is General.
fn value_format(val: Option<&dml::NumericDataSource>) -> Option<String> {
    let data = val?.num_ref.as_ref().and_then(|r| r.num_cache.as_deref()).or(val?.num_lit.as_deref())?;
    data.format_code.as_ref().map(|c| c.to_string()).filter(|c| !c.eq_ignore_ascii_case("general"))
}

/// The most points a series has here: one for each row of a sheet. The file
/// claims how many there are (`ptCount`), and an empty one can claim billions.
/// Declared: any further points are left out.
pub(super) const MAX_POINTS: usize = 1_048_576;

/// The most values of all the series of a chart, shared out evenly.
const MAX_VALUES: usize = 4 * MAX_POINTS;

/// How many points a value source holds: its `ptCount`, else one past the
/// highest point index.
fn point_count(val: Option<&dml::NumericDataSource>) -> usize {
    val.and_then(|v| v.num_ref.as_ref().and_then(|r| r.num_cache.as_deref()).or(v.num_lit.as_deref())).map_or(0, count_of)
}

fn count_of(data: &dml::NumericData) -> usize {
    data.pt_count.as_ref().map(|c| c.value as usize)
        .unwrap_or_else(|| data.pt.iter().map(|p| (p.idx as usize).saturating_add(1)).max().unwrap_or(0))
}

/// A series' values by point index (§21.2.2.150 `pt@idx`): a cache omits
/// blank cells, so each point goes to its own index and gaps stay `None`.
/// There are at most `most`.
pub(super) fn numeric_values(val: Option<&dml::NumericDataSource>, most: usize) -> Vec<Option<f64>> {
    let data = val.and_then(|v| v.num_ref.as_ref().and_then(|r| r.num_cache.as_deref()).or(v.num_lit.as_deref()));
    data.map(|data| numbers(data, most)).unwrap_or_default()
}

fn numbers(data: &dml::NumericData, most: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; count_of(data).min(most)];
    for pt in data.pt.iter().filter(|pt| (pt.idx as usize) < most) {
        let i = pt.idx as usize;
        if i >= out.len() {
            out.resize(i + 1, None);
        }
        out[i] = pt.v.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    }
    out
}

/// The numbers of the categories, where the file has numbers, with their format code. There are at
/// most `most`.
fn numbers_of(cat: Option<&dml::AxisDataSource>, most: usize) -> Option<(Vec<Option<f64>>, Option<String>)> {
    let cat = cat?;
    let data = cat.num_ref.as_ref().and_then(|r| r.num_cache.as_deref()).or(cat.num_lit.as_deref())?;
    let format = data.format_code.as_ref().map(|c| c.to_string()).filter(|c| !c.eq_ignore_ascii_case("general"));
    Some((numbers(data, most), format))
}

/// Category labels by point index: strings, numbers (as written), string or
/// number literals, or the first level of a multi-level reference. `None`
/// when the series names no categories. There are at most `most`.
fn category_labels(cat: Option<&dml::AxisDataSource>, most: usize, date1904: bool) -> Option<Vec<String>> {
    let cat = cat?;
    let place = |pts: Vec<(u32, String)>, count: Option<u32>| {
        let n = count.map(|c| c as usize).unwrap_or_else(|| pts.iter().map(|p| p.0 as usize + 1).max().unwrap_or(0));
        let mut out = vec![String::new(); n.min(most)];
        for (i, v) in pts.into_iter().filter(|(i, _)| (*i as usize) < most) {
            let i = i as usize;
            if i >= out.len() {
                out.resize(i + 1, String::new());
            }
            out[i] = v;
        }
        out
    };
    if let Some(sd) = cat.str_ref.as_ref().and_then(|r| r.str_cache.as_deref()).or(cat.str_lit.as_deref()) {
        return Some(place(sd.pt.iter().map(|p| (p.idx, p.v.to_string())).collect(), sd.pt_count.as_ref().map(|c| c.value)));
    }
    if let Some(nd) = cat.num_ref.as_ref().and_then(|r| r.num_cache.as_deref()).or(cat.num_lit.as_deref()) {
        // Numbers and dates show in their format (a point's own, else the
        // cache's), as the sheet does.
        let shown = |p: &dml::NumericValue| {
            let code = p.format_code.as_deref().or(nd.format_code.as_deref()).filter(|c| !c.eq_ignore_ascii_case("general"));
            match (code, p.v.trim().parse::<f64>()) {
                (Some(code), Ok(v)) => number_label(v, code, date1904),
                _ => p.v.to_string(),
            }
        };
        return Some(place(nd.pt.iter().map(|p| (p.idx, shown(p))).collect(), nd.pt_count.as_ref().map(|c| c.value)));
    }
    let ml = cat.multi_lvl_str_ref.as_ref()?.multi_lvl_str_cache.as_deref()?;
    let level = ml.lvl.first()?;
    Some(place(level.pt.iter().map(|p| (p.idx, p.v.to_string())).collect(), ml.pt_count.as_ref().map(|c| c.value)))
}
