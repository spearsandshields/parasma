//! The texts of a chart (§21.2.2.156 `c:rich`, §21.2.2.216 `c:txPr`): how the letters of each
//! part look, and the texts in lines. `engine::text_body` reads them and `engine::text_lines`
//! lays them, as those of shapes.

use std::borrow::Cow;

use ooxml_dml::types::{CTTextListStyle, STTextAlignType, TextBody, TextCharacterProperties, TextParagraph, TextParagraphProperties};

use crate::engine::fonts::FontCache;
use crate::engine::paint::Painter;
use crate::engine::text_body::{read_blank_too, BodyParagraph, BodyRules, BodyTheme, Flow, TextStyleChain, VAnchor, WrapMode, BREAK};
use crate::engine::text_lines::{lay, Letters, Room};

/// The most letters that a text of a chart has. Declared: those after them are left out.
const MAX_LETTERS: usize = 2_000;

/// The size of the letters of a chart that names none, points (§21.2.3.46).
const DEFAULT_PT: f64 = 10.0;

const RULES: BodyRules = BodyRules { default_pt: DEFAULT_PT, shows_links: false, scale: None, tighter: 0.0, number: None };

/// What a text is in its chart, for what it looks like where the file says nothing.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Role {
    /// The title of the chart: bold, and larger than the other texts.
    Title,
    /// The title of an axis: bold.
    AxisTitle,
    Label,
}

/// How the letters of a part of a chart look: its own properties, then those of its role, then
/// those of the chart.
#[derive(Clone, Debug, Default)]
pub(super) struct Lettering {
    layers: Vec<CTTextListStyle>,
    /// `bodyPr@rot`, degrees clockwise. None where nothing says it.
    pub turn: Option<f64>,
}

impl Lettering {
    /// Those of a part with the text properties `own`, in a chart with the text properties `all`.
    ///
    /// The title of a chart is a fifth larger than the size that the chart has (§21.2.3.46).
    /// Guessed: it has 18 points where the chart names no size.
    pub fn of(own: Option<&TextBody>, role: Role, all: Option<&TextBody>) -> Self {
        let size = || Some(first_props(all)?.def_r_pr.as_deref()?.sz? as f64 * 1.2);
        let by_role = TextCharacterProperties {
            b: (role != Role::Label).then_some(true),
            sz: (role == Role::Title).then(|| size().unwrap_or(1_800.0) as i32),
            ..Default::default()
        };
        let by_role = TextParagraphProperties { algn: Some(STTextAlignType::Ctr), def_r_pr: Some(Box::new(by_role)), ..Default::default() };
        let layers = [first_props(own).cloned(), Some(by_role), first_props(all).cloned()];
        Lettering { layers: layers.into_iter().flatten().map(for_all).collect(), turn: own.and_then(turn_of) }
    }

    /// `body` as it looks.
    ///
    /// Office writes the look of a rich text into the `a:defRPr` of its paragraphs
    /// (§21.1.2.3.2), and its runs take it from there.
    pub fn rich(&self, body: &TextBody, theme: &BodyTheme, fonts: &FontCache) -> Vec<BodyParagraph> {
        let mut left = MAX_LETTERS;
        let mut read = Vec::new();
        for p in &body.p {
            let own = p.p_pr.as_deref().and_then(|own| own.def_r_pr.clone());
            let own = own.map(|look| for_all(TextParagraphProperties { def_r_pr: Some(look), ..Default::default() }));
            let chain = self.chain(own);
            read.extend(read_blank_too(std::slice::from_ref(p), &RULES, &chain, theme, fonts).0);
            if left == 0 {
                break;
            }
            for run in read.iter_mut().rev().take(1).flat_map(|p| &mut p.runs) {
                left -= cut(&mut run.text, left);
            }
        }
        read
    }

    /// What writes texts that look all alike.
    pub fn pen<'a>(&self, theme: &'a BodyTheme, fonts: &'a FontCache) -> Pen<'a> {
        let chain = self.chain(None);
        let blank = [TextParagraph::default()];
        let of = read_blank_too(&blank, &RULES, &chain, theme, fonts).0.remove(0);
        Pen { of, fonts }
    }

    fn chain(&self, own: Option<CTTextListStyle>) -> TextStyleChain<'_> {
        TextStyleChain { layers: own.map(Cow::Owned).into_iter().chain(self.layers.iter().map(Cow::Borrowed)).collect() }
    }
}

/// Cut `text` off after `most` letters. How many it has then.
fn cut(text: &mut String, most: usize) -> usize {
    match text.char_indices().nth(most) {
        Some((end, _)) => {
            text.truncate(end);
            most
        }
        None => text.chars().count(),
    }
}

/// The properties of the first paragraph of a `c:txPr`, which are those of the part.
fn first_props(body: Option<&TextBody>) -> Option<&TextParagraphProperties> {
    body?.p.first()?.p_pr.as_deref()
}

fn for_all(props: TextParagraphProperties) -> CTTextListStyle {
    CTTextListStyle { def_p_pr: Some(Box::new(props)), ..Default::default() }
}

/// `bodyPr@rot` (§21.1.2.1.1), degrees clockwise. Office writes -1000 degrees for an angle that
/// it is to choose.
pub(super) fn turn_of(body: &TextBody) -> Option<f64> {
    use ooxml_dml::types::STTextVerticalType as V;
    let turned = match body.body_pr.vert {
        Some(V::Vert270) => -90.0,
        Some(V::Vert) => 90.0,
        _ => 0.0,
    };
    match body.body_pr.rot {
        Some(-60_000_000) => None,
        Some(rot) => Some((f64::from(rot) / 60_000.0 + turned) % 360.0),
        None => Some(turned).filter(|turned| *turned != 0.0),
    }
}

/// Writes texts that look all alike.
pub(super) struct Pen<'a> {
    of: BodyParagraph,
    fonts: &'a FontCache,
}

impl Pen<'_> {
    /// `text` in lines, which are `wide` px wide at most.
    pub fn write(&self, text: &str, wide: Option<f64>) -> Block {
        let mut paragraph = self.of.clone();
        let mut own = text.replace("\r\n", "\n").replace(['\n', '\r'], &BREAK.to_string());
        cut(&mut own, MAX_LETTERS);
        paragraph.runs = vec![paragraph.runs[0].writing(own, self.fonts)];
        Block::of(&[paragraph], wide, self.fonts)
    }

    /// How high a line is.
    pub fn line(&self) -> f64 {
        self.write("0", None).h
    }
}

/// A text in lines. Its corner is that of what the lines cover.
pub(super) struct Block {
    letters: Letters,
    /// Where that corner is for `letters`.
    corner: (f64, f64),
    pub w: f64,
    pub h: f64,
}

impl Block {
    pub fn of(paragraphs: &[BodyParagraph], wide: Option<f64>, fonts: &FontCache) -> Self {
        let room = Room {
            frame: (0.0, 0.0, wide.unwrap_or(0.0).max(1.0), 0.0),
            anchor: VAnchor::Top,
            is_centred: false,
            wrap: if wide.is_some() { WrapMode::Square } else { WrapMode::None },
            em_line: None,
            keeps_outer: false,
            keeps_top: true,
            foot: f64::INFINITY,
            flow: Flow::default(),
        };
        let laid = lay(paragraphs, &room, fonts);
        let (x, y, w, h) = laid.covered;
        Block { letters: Letters::of(&laid, fonts), corner: (x, y), w, h }
    }

    /// Paint it with its corner at (`x`, `y`).
    pub fn paint(&self, p: &dyn Painter, (x, y): (f64, f64)) {
        let _ = self.letters.paint(p, (x - self.corner.0, y - self.corner.1));
    }

    /// How wide and how high it is once it is turned by `turn` degrees.
    pub fn turned(&self, turn: f64) -> (f64, f64) {
        let (sin, cos) = turn.to_radians().sin_cos();
        ((self.w * cos).abs() + (self.h * sin).abs(), (self.w * sin).abs() + (self.h * cos).abs())
    }
}
