//! Сбор линий `text-decoration`, распространённых на текст от предков (CSS Text Decoration 3 §2).
//!
//! Blink: записи копятся от предка к потомку (`ComputedStyle::AppliedTextDecorations`,
//! computed_style.cc:2205), распространение обрывают атомарные строчные, плавающие и вынесенные
//! из потока боксы (`StopPropagateTextDecorations`, style_adjuster.cc:387). Место линии — от
//! определяющего бокса (`InlinePaintContext`, inline_paint_context.cc:345): у строчного элемента —
//! его фрагмент в этой строке, у блока и всего, что он унаследовал, — безымянный строчный бокс
//! со шрифтом блока на базовой линии строки.

use std::rc::Rc;
use std::sync::Arc;

use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_gfx::{LineOffset, LinePosition, LineSpec, LineStyle, LineThickness};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind, Level, Node};
use crate::{Color, Decoration, LayoutTree, LayoutUnit, convert, inline};

/// `text-decoration-skip-ink`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InkSkip {
    None,
    Auto,
    All,
}

impl InkSkip {
    /// Прерывает ли линию знак; `None` — линия сплошная.
    pub fn test(self) -> Option<fn(char) -> bool> {
        match self {
            InkSkip::None => None,
            InkSkip::Auto => Some(inline::can_skip_ink),
            InkSkip::All => Some(|_| true),
        }
    }

    pub(crate) fn of(s: &ComputedStyle) -> InkSkip {
        match convert::ident(s, P::TextDecorationSkipInk) {
            Some(K::None) => InkSkip::None,
            Some(K::All) => InkSkip::All,
            _ => InkSkip::Auto,
        }
    }
}

/// Непустой `text-decoration-line` стиля и вид его линий.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Own {
    lines: [bool; 3],
    spec: LineSpec,
    pub(crate) color: Color,
}

impl Own {
    pub(crate) fn of(s: &ComputedStyle) -> Option<Own> {
        let lines = lines(s);
        if lines == [false; 3] {
            return None;
        }
        // `currentcolor` линии — цвет заливки текста (Blink `VisitedDependentColor`).
        let current = matches!(s.get(P::TextDecorationColor), Some(Value::Ident(K::Currentcolor)) | None);
        let color = if current { P::WebkitTextFillColor } else { P::TextDecorationColor };
        Some(Own { lines, spec: spec(s, convert::font_size(s)), color: convert::color(s, color) })
    }

    /// Отличаются ли линии не больше чем цветом.
    pub(crate) fn same_shape(&self, o: &Own) -> bool {
        (self.lines, self.spec) == (o.lines, o.spec)
    }
}

/// Запись элемента с непустым `text-decoration-line`.
#[derive(Clone)]
struct Applied {
    own: Own,
    /// Элемент записи; у псевдоэлемента и безымянного бокса — `None`.
    owner: Option<u32>,
    style: Arc<ComputedStyle>,
    /// Строчный бокс элемента. Определяет линию, если открыт в строке отрезка
    /// ([`inline::LineBoxes::boxes`]); в блоке внутри него он не открыт — определяет блок.
    inline: Option<usize>,
}

/// Записи, действующие внутри бокса, от внешнего предка.
#[derive(Clone)]
pub(crate) struct Chain {
    applied: Option<Rc<[Applied]>>,
    /// Ближайший нестрочный бокс: его строки.
    block: usize,
}

impl Chain {
    pub(crate) fn new(view: usize) -> Chain {
        Chain { applied: None, block: view }
    }

    /// Записи внутри бокса `c`; `out_of_flow` — бокс вынесен из потока.
    pub(crate) fn enter<T: LayoutTree>(&self, b: &BoxTree<'_, T>, c: usize, out_of_flow: bool) -> Chain {
        if !b.decorated {
            return self.clone();
        }
        let node = &b.nodes[c];
        let (inline, atomic) = match &node.kind {
            Kind::Element { inline_box, level, .. } => (*inline_box, *level == Level::Atomic),
            Kind::Anonymous { .. } => (false, false),
            _ => return self.clone(),
        };
        let block = if inline { self.block } else { c };
        if !node.lined {
            return Chain { applied: None, block };
        }
        let cs = style(&node.kind);
        let ruby_text = cs.is_some_and(|s| convert::ident(s, P::Display) == Some(K::RubyText));
        let mut applied = self.applied.clone();
        if atomic || out_of_flow || ruby_text || node.style.float != taffy::Float::None {
            applied = None;
        }
        if let Kind::Element { cs, idx, pseudo, .. } = &node.kind
            && let Some(own) = Own::of(cs)
        {
            let own = Applied { own, owner: pseudo.is_none().then_some(*idx), style: cs.clone(), inline: inline.then_some(c) };
            applied = Some(applied.iter().flat_map(|a| a.iter().cloned()).chain([own]).collect());
        }
        Chain { applied, block }
    }

    /// Линии отрезков текстового узла `nr` стиля `text`.
    pub(crate) fn lines<T: LayoutTree>(&self, b: &BoxTree<'_, T>, nr: &inline::NodeRuns, text: &Arc<ComputedStyle>) -> Lines {
        let Some(applied) = &self.applied else {
            return Lines::default();
        };
        let Some(block) = style(&b.nodes[self.block].kind) else {
            return Lines::default();
        };
        let mut boxes: Vec<&inline::LineBoxes> = nr.lines.iter().collect();
        boxes.sort_by_key(|l| l.start);
        let mut out = Lines { starts: boxes.iter().map(|l| l.start).collect(), all: Vec::new() };
        // Blink отключает определяющий бокс в вертикальном письме (text_decoration_info.cc:376).
        let vertical = convert::vertical_writing(text);
        for l in boxes {
            for a in applied.iter() {
                let own = a.inline.and_then(|n| l.boxes.iter().find(|x| x.0 == n));
                let (style, at) = match own {
                    _ if vertical => (text.clone(), (LayoutUnit::ZERO, LayoutUnit::ZERO)),
                    Some(&(_, x, y)) => (a.style.clone(), (x, y)),
                    None => (block.clone(), l.root),
                };
                out.all.push(decoration(a, style, l.edges, l.joined, at, text, applied));
            }
        }
        out
    }

    /// Линии текста одним отрезком шириной `width` на базовой линии блока (поле формы).
    pub(crate) fn whole(&self, width: LayoutUnit, text: &Arc<ComputedStyle>) -> Lines {
        let Some(applied) = &self.applied else {
            return Lines::default();
        };
        let zero = (LayoutUnit::ZERO, LayoutUnit::ZERO);
        let line = |a| decoration(a, text.clone(), (LayoutUnit::ZERO, width), [false; 2], zero, text, applied);
        Lines { starts: vec![0], all: applied.iter().map(line).collect() }
    }
}

fn decoration(
    a: &Applied,
    style: Arc<ComputedStyle>,
    (left, right): (LayoutUnit, LayoutUnit),
    joined: [bool; 2],
    (box_left, box_baseline): (LayoutUnit, LayoutUnit),
    text: &ComputedStyle,
    applied: &[Applied],
) -> Decoration {
    Decoration {
        owner: a.owner,
        underline: a.own.lines[0],
        overline: a.own.lines[1],
        line_through: a.own.lines[2],
        // Проценты — от кегля определяющего бокса, а не элемента записи.
        spec: spec(&a.style, convert::font_size(&style)),
        color: a.own.color,
        style,
        left,
        right,
        joined,
        box_left,
        box_baseline,
        skip_ink: InkSkip::of(text),
        antialias: applied.iter().any(|a| matches!(a.own.spec.style, LineStyle::Dotted | LineStyle::Dashed)),
    }
}

/// Линии всех отрезков текста: по `starts.len()` групп подряд.
#[derive(Default)]
pub(crate) struct Lines {
    /// Начала отрезков в тексте узла, по возрастанию.
    starts: Vec<u32>,
    all: Vec<Decoration>,
}

impl Lines {
    pub(crate) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Линии отрезка с началом `start` в тексте узла, от внешнего предка.
    pub(crate) fn of(&self, start: u32) -> &[Decoration] {
        let Ok(i) = self.starts.binary_search(&start) else {
            return &[];
        };
        let per = self.all.len() / self.starts.len();
        &self.all[i * per..(i + 1) * per]
    }
}

fn style(kind: &Kind) -> Option<&Arc<ComputedStyle>> {
    match kind {
        Kind::Element { cs, .. } | Kind::Anonymous { cs } => Some(cs),
        _ => None,
    }
}

/// Есть ли свои линии у бокса.
pub(crate) fn decorated(n: &Node) -> bool {
    matches!(&n.kind, Kind::Element { cs, .. } if decorates(cs))
}

/// Есть ли у стиля свои линии.
pub(crate) fn decorates(s: &ComputedStyle) -> bool {
    lines(s) != [false; 3]
}

/// `text-decoration-line`: `underline`, `overline`, `line-through`.
fn lines(s: &ComputedStyle) -> [bool; 3] {
    let v = s.get(P::TextDecorationLine);
    [K::Underline, K::Overline, K::LineThrough].map(|k| has(v, k))
}

fn has(v: Option<&Value>, k: K) -> bool {
    match v {
        Some(Value::Ident(i)) => *i == k,
        Some(Value::List(_, l)) => l.iter().any(|v| matches!(v, Value::Ident(i) if *i == k)),
        _ => false,
    }
}

/// Вид линий записи стиля `s`; проценты — от кегля `size`.
fn spec(s: &ComputedStyle, size: f32) -> LineSpec {
    let position = s.get(P::TextUnderlinePosition);
    LineSpec {
        style: match convert::ident(s, P::TextDecorationStyle) {
            Some(K::Double) => LineStyle::Double,
            Some(K::Dotted) => LineStyle::Dotted,
            Some(K::Dashed) => LineStyle::Dashed,
            Some(K::Wavy) => LineStyle::Wavy,
            _ => LineStyle::Solid,
        },
        thickness: match s.get(P::TextDecorationThickness) {
            Some(Value::Ident(K::FromFont)) => LineThickness::FromFont,
            v => v.and_then(|v| length(v, size)).map_or(LineThickness::Auto, LineThickness::Px),
        },
        position: if has(position, K::Under) {
            LinePosition::Under
        } else if has(position, K::FromFont) {
            LinePosition::FromFont
        } else {
            LinePosition::Auto
        },
        offset: s
            .get(P::TextUnderlineOffset)
            .and_then(|v| length(v, size))
            .map_or(LineOffset::Auto, LineOffset::Px),
        auto_inset: convert::ident(s, P::TextDecorationInset) == Some(K::Auto),
    }
}

/// Длина в CSS-пикселях, процент — от `size` (Blink `FloatValueForLength`: без округления до
/// 1/64). Пиксели зажаты пределами длины CSS, как в `Length` (`ClampToCSSLengthRange`); процент и `calc` с
/// процентом Blink не зажимает (`ConvertToLength`, css_primitive_value.cc:556) — только область линии
/// (`paint/decoration.rs`, `bounds`).
fn length(v: &Value, size: f32) -> Option<f32> {
    match v {
        Value::Numeric(n, Unit::Length("px")) => Some(n.clamp(convert::MIN_LENGTH, convert::MAX_LENGTH) as f32),
        Value::Numeric(n, Unit::Percent) => Some(size * *n as f32 / 100.0),
        Value::Math(m) => m.evaluate(&|_, _| None, Some(f64::from(size))).map(|v| v as f32),
        _ => None,
    }
}
