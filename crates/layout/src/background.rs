// Copyright 2014 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium: third_party/blink/renderer/core/paint/background_image_geometry.cc
// (`CalculateFillTileSize`, `ComputeRoundedTileSize`, `GetSpaceBetweenImageTiles`,
// `SetNoRepeatX/Y`, `SetRepeatX/Y`, `SetSpaceX/Y`, `CalculateRepeatAndPosition`, `Calculate`).
// `object-fit`/`object-position` — по CSS Images 3 §5.5–5.6 (не из `layout_replaced.cc`).

//! Слои картинок фона и маски (`background-*`, `mask-*`) и содержимое замещаемого элемента
//! (`object-fit`): что рисовать берётся из вычисленного стиля при раскладке, геометрия —
//! когда вызывающий знает натуральные размеры картинки ([`Layer::place`], [`Content::place`]).

use untra_css::{PropertyId as P, Rgba, Sep, Unit, Value, ValueId as K};
use untra_gfx::Rect;
use untra_style::ComputedStyle;

use crate::NaturalSize;
use crate::gradient::Gradient;

/// Прямоугольник бокса, от которого берутся `*-origin`/`*-clip`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Area {
    #[default]
    Border,
    Padding,
    Content,
}

/// Повтор по оси (`background-repeat`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Repeat {
    Repeat,
    NoRepeat,
    Space,
    Round,
}

/// Длина слоя: `auto`, длина, процент или `calc()` — вычисленное значение как есть.
#[derive(Clone, PartialEq, Debug)]
pub enum Len {
    Auto,
    Value(Value),
}

/// `background-size`.
#[derive(Clone, PartialEq, Debug)]
pub enum Size {
    Cover,
    Contain,
    Explicit(Len, Len),
}

/// Позиция по оси: смещение от начала (`false`) или от конца (`true`, `right 10px`).
#[derive(Clone, PartialEq, Debug)]
pub struct Pos {
    pub from_end: bool,
    pub offset: Value,
}

/// Картинка слоя: текст `url()` вычисленного стиля или градиент.
#[derive(Clone, PartialEq, Debug)]
pub enum Source {
    Url(String),
    Gradient(Box<Gradient>),
}

/// Слой картинки.
#[derive(Clone, PartialEq, Debug)]
pub struct Layer {
    pub source: Source,
    pub size: Size,
    pub x: Pos,
    pub y: Pos,
    pub repeat: (Repeat, Repeat),
    pub origin: Area,
    pub clip: Area,
    /// `background-attachment: fixed`: область позиционирования — окно.
    pub fixed: bool,
}

/// `object-fit`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// Содержимое замещаемого элемента: `object-fit`, `object-position`; `inherited` — вычисленные
/// значения наследуемых свойств, которые от элемента получает его содержимое-документ (встроенный
/// `<svg>`, Blink `LayoutSVGRoot`: дети наследуют стиль корня), парами «имя — текст
/// `getComputedStyle`»; у пустых значений пары нет.
#[derive(Clone, PartialEq, Debug)]
pub struct Content {
    pub fit: Fit,
    pub x: Pos,
    pub y: Pos,
    pub inherited: Vec<(String, String)>,
    /// Картинка из `content` псевдоэлемента; `None` — содержимое самого элемента.
    pub source: Option<Source>,
    /// Содержимое задаёт картинка `content` ([`content_image`]); у самого элемента она не рисуется.
    pub from_style: bool,
}

/// Наследуемые свойства, которые читает содержимое-документ SVG (`color` — для `currentColor`).
const CONTENT_INHERITED: [(&str, P); 14] = [
    ("color", P::Color),
    ("fill", P::Fill),
    ("fill-opacity", P::FillOpacity),
    ("fill-rule", P::FillRule),
    ("stroke", P::Stroke),
    ("stroke-width", P::StrokeWidth),
    ("stroke-opacity", P::StrokeOpacity),
    ("stroke-linecap", P::StrokeLinecap),
    ("stroke-linejoin", P::StrokeLinejoin),
    ("stroke-miterlimit", P::StrokeMiterlimit),
    ("stroke-dasharray", P::StrokeDasharray),
    ("stroke-dashoffset", P::StrokeDashoffset),
    ("clip-rule", P::ClipRule),
    ("visibility", P::Visibility),
];

/// Картинки бокса из стиля: слои фона и маски сверху вниз (как в списке CSS), содержимое
/// замещаемого элемента, `image-rendering: pixelated`/`crisp-edges`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Images {
    pub background: Vec<Layer>,
    pub mask: Vec<Layer>,
    pub content: Option<Content>,
    pub pixelated: bool,
    /// Стороны (верх, право, низ, лево), рамка которых закрывает фон ([`obscured`]).
    pub obscured: [bool; 4],
}

/// Прямоугольники бокса в CSS px документа.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BoxRects {
    pub border: Rect,
    pub padding: Rect,
    pub content: Rect,
    /// Область слоя фона с `clip: border-box`: рамка без сторон, закрывающих фон.
    seen: Rect,
}

impl BoxRects {
    /// `obscured` — [`PaintImages::obscured`](crate::PaintImages::obscured).
    pub fn new(border: Rect, padding: Rect, content: Rect, obscured: [bool; 4]) -> BoxRects {
        let [top, right, bottom, left] = obscured;
        let x = if left { padding.x } else { border.x };
        let y = if top { padding.y } else { border.y };
        let r = if right { padding.x + padding.width } else { border.x + border.width };
        let b = if bottom { padding.y + padding.height } else { border.y + border.height };
        BoxRects { border, padding, content, seen: Rect::new(x, y, r - x, b - y) }
    }

    /// Область рисования слоя с `clip` `a` (`ComputeDestRectAdjustments`,
    /// background_image_geometry.cc:210).
    fn dest(&self, a: Area) -> Rect {
        if a == Area::Border { self.seen } else { self.area(a) }
    }

    fn area(&self, a: Area) -> Rect {
        match a {
            Area::Border => self.border,
            Area::Padding => self.padding,
            Area::Content => self.content,
        }
    }
}

/// Плитки слоя: закрашиваемая область, первая плитка и промежуток (`space`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tiles {
    pub area: Rect,
    pub tile: Rect,
    pub spacing: (f32, f32),
}

impl Images {
    /// Картинки из стиля `s`; `replaced` — бокс замещаемый. `None` — нечего рисовать.
    pub(crate) fn of(s: &ComputedStyle, replaced: bool) -> Option<Images> {
        let img = Images {
            background: layers(s, [P::BackgroundImage, P::BackgroundSize, P::BackgroundPositionX, P::BackgroundPositionY, P::BackgroundRepeat, P::BackgroundOrigin, P::BackgroundClip, P::BackgroundAttachment], Area::Padding),
            mask: layers(s, [P::MaskImage, P::MaskSize, P::WebkitMaskPositionX, P::WebkitMaskPositionY, P::MaskRepeat, P::MaskOrigin, P::MaskClip, P::BackgroundAttachment], Area::Border),
            content: replaced.then(|| {
                let (x, y) = position_pair(s.get(P::ObjectPosition));
                let fit = match s.get(P::ObjectFit) {
                    Some(Value::Ident(K::Contain)) => Fit::Contain,
                    Some(Value::Ident(K::Cover)) => Fit::Cover,
                    Some(Value::Ident(K::None)) => Fit::None,
                    Some(Value::Ident(K::ScaleDown)) => Fit::ScaleDown,
                    _ => Fit::Fill,
                };
                let inherited = CONTENT_INHERITED
                    .iter()
                    .filter_map(|&(name, p)| untra_style::computed_text(s, p, None).filter(|t| !t.is_empty()).map(|t| (name.to_owned(), t)))
                    .collect();
                Content { fit, x, y, inherited, source: None, from_style: content_image(s) }
            }),
            pixelated: matches!(s.get(P::ImageRendering), Some(Value::Ident(K::Pixelated | K::CrispEdges | K::WebkitOptimizeContrast))),
            obscured: obscured(s),
        };
        (!img.background.is_empty() || !img.mask.is_empty() || img.content.is_some()).then_some(img)
    }

    /// Содержимое — картинка `v` из `content` псевдоэлемента (стиль `s`); недоступной рисовать нечего.
    pub(crate) fn content_from(&mut self, v: &Value, s: &ComputedStyle) {
        self.content = self.content.take().and_then(|c| Some(Content { source: Some(source_of(v, s)?), from_style: true, inherited: Vec::new(), ..c }));
    }
}

/// Стороны, рамка которых закрывает фон под собой: слой с `clip: border-box` под них не заходит
/// (`BoxBackgroundPaintContext::ObscuredBorderOutsets`, box_background_paint_context.cc:265;
/// `BorderEdge::ObscuresBackground`, border_edge.cc:56).
fn obscured(s: &ComputedStyle) -> [bool; 4] {
    use crate::BorderStyle as B;
    let image = !matches!(s.get(P::BorderImageSource), None | Some(Value::Ident(K::None)));
    if image || matches!(s.get(P::BorderCollapse), Some(Value::Ident(K::Collapse))) {
        return [false; 4];
    }
    crate::convert::border_sides(s)
        .map(|(style, color)| color.a >= 1.0 && !matches!(style, B::None | B::Hidden | B::Dotted | B::Dashed | B::Double))
}

/// Blink `ShouldUseContentDataForElement`: `content` элемента — одна картинка (и замещающий текст).
fn content_image(s: &ComputedStyle) -> bool {
    let Some(Value::List(_, parts)) = s.get(P::Content) else { return false };
    matches!(parts.first(), Some(Value::List(_, items)) if matches!(items[..], [Value::Function(ref f, _)] if !matches!(f, K::Counter | K::Counters)))
}

/// Значения слоёв свойства: список через запятую или одно значение.
fn per_layer(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::List(Sep::Comma, items)) => items,
        Some(v) => std::slice::from_ref(v),
        None => &[],
    }
}

/// Значение слоя `i` (списки короче числа картинок повторяются, CSS Backgrounds 3 §2.2).
fn nth(v: Option<&Value>, i: usize) -> Option<&Value> {
    let l = per_layer(v);
    if l.is_empty() { None } else { l.get(i % l.len()).filter(|v| !matches!(v, Value::Ident(K::Initial))) }
}

/// Слои с картинкой `url()` или градиентом; `none` и прочие картинки — пропускаются.
/// `props`: картинка, размер, позиция x и y, повтор, `origin`, `clip`, `attachment`.
fn layers(s: &ComputedStyle, props: [P; 8], origin_default: Area) -> Vec<Layer> {
    // Картинка — всегда функция; `none` — без чтения остальных свойств.
    if matches!(s.get(props[0]), None | Some(Value::Ident(_))) {
        return Vec::new();
    }
    let [image, size, px, py, repeat, origin, clip, attach] = props.map(|p| s.get(p));
    let mask = props[0] == P::MaskImage;
    let mut out = Vec::new();
    for (i, v) in per_layer(image).iter().enumerate() {
        let Some(source) = source_of(v, s) else { continue };
        let area = |v: Option<&Value>, d: Area| match v {
            Some(Value::Ident(K::BorderBox)) => Area::Border,
            Some(Value::Ident(K::PaddingBox)) => Area::Padding,
            Some(Value::Ident(K::ContentBox)) => Area::Content,
            _ => d,
        };
        out.push(Layer {
            source,
            size: size_of(nth(size, i)),
            x: position(nth(px, i)),
            y: position(nth(py, i)),
            repeat: repeat_of(nth(repeat, i)),
            origin: area(nth(origin, i), origin_default),
            clip: area(nth(clip, i), Area::Border),
            fixed: !mask && matches!(nth(attach, i), Some(Value::Ident(K::Fixed))),
        });
    }
    out
}

/// Картинка значения `<image>`: `url()` или градиент; прочие не рисуются.
fn source_of(v: &Value, s: &ComputedStyle) -> Option<Source> {
    match url_of(v) {
        Some(url) => Some(Source::Url(url)),
        None => Gradient::of(v, s.dark_scheme(), || current_color(s)).map(|g| Source::Gradient(Box::new(g))),
    }
}

/// Вычисленный `color` и цвет, которым он рисуется.
fn current_color(s: &ComputedStyle) -> (Value, Rgba) {
    let paint = untra_style::used_color(s, P::Color).unwrap_or(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 });
    let value = match s.get(P::Color) {
        Some(v @ Value::Function(..)) => v.clone(),
        _ => Value::Color(paint),
    };
    (value, paint)
}

fn url_of(v: &Value) -> Option<String> {
    match v {
        Value::Function(K::Url, args) => match args.as_slice() {
            [Value::String(s), ..] => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn len_of(v: &Value) -> Len {
    match v {
        Value::Ident(_) => Len::Auto,
        v => Len::Value(v.clone()),
    }
}

fn size_of(v: Option<&Value>) -> Size {
    match v {
        Some(Value::Ident(K::Cover)) => Size::Cover,
        Some(Value::Ident(K::Contain)) => Size::Contain,
        Some(Value::List(Sep::Space, l)) if l.len() == 2 => Size::Explicit(len_of(&l[0]), len_of(&l[1])),
        Some(v) => Size::Explicit(len_of(v), Len::Auto),
        None => Size::Explicit(Len::Auto, Len::Auto),
    }
}

fn repeat_of(v: Option<&Value>) -> (Repeat, Repeat) {
    let one = |k: &Value| match k {
        Value::Ident(K::NoRepeat) => Repeat::NoRepeat,
        Value::Ident(K::Space) => Repeat::Space,
        Value::Ident(K::Round) => Repeat::Round,
        _ => Repeat::Repeat,
    };
    match v {
        Some(Value::Ident(K::RepeatX)) => (Repeat::Repeat, Repeat::NoRepeat),
        Some(Value::Ident(K::RepeatY)) => (Repeat::NoRepeat, Repeat::Repeat),
        Some(Value::List(Sep::Space, l)) if l.len() == 2 => (one(&l[0]), one(&l[1])),
        Some(v) => (one(v), one(v)),
        None => (Repeat::Repeat, Repeat::Repeat),
    }
}

const ZERO: Value = Value::Numeric(0.0, Unit::Percent);

fn pct(p: f64) -> Value {
    Value::Numeric(p, Unit::Percent)
}

/// Позиция по оси из `background-position-x/y`: слово, смещение или `слово смещение`.
fn position(v: Option<&Value>) -> Pos {
    let start = |offset: Value| Pos { from_end: false, offset };
    match v {
        None => start(ZERO),
        Some(Value::Ident(k)) => start(keyword_pct(*k)),
        Some(Value::List(Sep::Space, l)) if l.len() == 2 => match (&l[0], &l[1]) {
            (Value::Ident(K::Right | K::Bottom), off) => Pos { from_end: true, offset: off.clone() },
            (Value::Ident(_), off) => start(off.clone()),
            _ => start(ZERO),
        },
        Some(v) => start(v.clone()),
    }
}

fn keyword_pct(k: K) -> Value {
    match k {
        K::Center => pct(50.0),
        K::Right | K::Bottom => pct(100.0),
        _ => ZERO,
    }
}

/// `object-position` (`<position>`): по умолчанию `50% 50%`.
fn position_pair(v: Option<&Value>) -> (Pos, Pos) {
    let center = || Pos { from_end: false, offset: pct(50.0) };
    let Some(Value::List(Sep::Space, l)) = v else { return (center(), center()) };
    let is_y = |v: &Value| matches!(v, Value::Ident(K::Top | K::Bottom));
    let is_x = |v: &Value| matches!(v, Value::Ident(K::Left | K::Right));
    let one = |v: &Value| match v {
        Value::Ident(k) => Pos { from_end: false, offset: keyword_pct(*k) },
        v => Pos { from_end: false, offset: v.clone() },
    };
    let edge = |k: &Value, off: &Value| Pos { from_end: matches!(k, Value::Ident(K::Right | K::Bottom)), offset: off.clone() };
    match l.as_slice() {
        [a, b] if is_y(a) || is_x(b) => (one(b), one(a)),
        [a, b] => (one(a), one(b)),
        [a, b, c] if matches!(b, Value::Ident(_)) => {
            let (p, q) = (edge(a, &ZERO), edge(b, c));
            let p = if matches!(a, Value::Ident(K::Center)) { one(a) } else { p };
            if is_y(a) { (q, p) } else { (p, q) }
        }
        [a, b, c] => {
            let (p, q) = (edge(a, b), one(c));
            if is_y(a) { (q, p) } else { (p, q) }
        }
        [a, b, c, d] => {
            let (p, q) = (edge(a, b), edge(c, d));
            if is_y(a) { (q, p) } else { (p, q) }
        }
        _ => (center(), center()),
    }
}

/// `CSSPrimitiveValue::ClampToCSSLengthRange`: длина в пределах `LayoutUnit`, NaN — 0.
pub(crate) fn css_length(v: f64) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-33_554_430.0, 33_554_429.0) as f32 }
}

/// Длина `v` при базе процентов `basis` (CSS px); не длина — `None`.
fn resolve(v: &Value, basis: f32) -> Option<f32> {
    match v {
        Value::Numeric(n, Unit::Length("px")) => Some(css_length(*n)),
        Value::Numeric(n, Unit::Percent) => Some(basis * *n as f32 / 100.0),
        Value::Numeric(n, Unit::Number) if *n == 0.0 => Some(0.0),
        Value::Math(m) => m.evaluate(&|_, _| None, Some(f64::from(basis))).map(css_length),
        _ => None,
    }
}

impl Pos {
    /// Смещение при свободном месте `available` (`ResolveXPosition`/`ResolveYPosition`).
    fn at(&self, available: f32) -> f32 {
        let off = resolve(&self.offset, available).unwrap_or(0.0);
        if self.from_end { available - off } else { off }
    }
}

/// `LayoutUnit::FromFloatRound`: до ближайшей 1/64, с насыщением; NaN — 0.
fn lu_round(v: f32) -> f32 {
    (v * 64.0).round() as i32 as f32 / 64.0
}

/// Concrete object size по умолчанию (CSS Images 3 §5.3) при отсутствии заданных размеров:
/// натуральные, недостающее — по соотношению, иначе — по `area`.
fn default_size(n: NaturalSize, area: (f32, f32)) -> (f32, f32) {
    match (n.width, n.height, n.ratio) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(r)) if r > 0.0 => (w, w / r),
        (None, Some(h), Some(r)) => (h * r, h),
        (Some(w), None, _) => (w, area.1),
        (None, Some(h), _) => (area.0, h),
        (None, None, Some(r)) if r > 0.0 => contain(r, area, false),
        (None, None, _) => area,
    }
}

/// Наибольший (`contain`) или наименьший покрывающий (`cover`) прямоугольник соотношения `r`.
fn contain(r: f32, area: (f32, f32), cover: bool) -> (f32, f32) {
    let by_width = (area.0, area.0 / r);
    let by_height = (area.1 * r, area.1);
    if (by_width.1 <= area.1) != cover { by_width } else { by_height }
}

impl Layer {
    /// `BackgroundImageGeometry::Calculate`: плитки слоя для бокса `rects`; `viewport` —
    /// окно в координатах документа (для `fixed`; `None` — `fixed` действует как `scroll`).
    /// `None` — рисовать нечего.
    pub fn place(&self, rects: &BoxRects, natural: NaturalSize, viewport: Option<Rect>) -> Option<Tiles> {
        let mut dest = rects.dest(self.clip);
        let window = viewport.filter(|_| self.fixed);
        let pos_area = window.unwrap_or_else(|| rects.area(self.origin));
        if let Some(w) = window {
            dest = intersect(dest, w)?;
        }
        let area = (pos_area.width, pos_area.height);
        let (mut tw, mut th) = self.tile_size(natural, area);
        if !(tw > 0.0 && th > 0.0) {
            return None;
        }
        // `ComputeRoundedTileSize` для `round`; другая ось `auto` — сохраняет соотношение.
        let auto = |l: &Len| matches!(l, Len::Auto);
        let (ax, ay) = match &self.size {
            Size::Explicit(w, h) => (auto(w), auto(h)),
            _ => (false, false),
        };
        if self.repeat.0 == Repeat::Round && area.0 > 0.0 {
            let n = (area.0 / tw).round().max(1.0);
            let w = area.0 / n;
            if self.repeat.1 != Repeat::Round && ay {
                th = th * w / tw;
            }
            tw = w;
        }
        if self.repeat.1 == Repeat::Round && area.1 > 0.0 {
            let n = (area.1 / th).round().max(1.0);
            let h = area.1 / n;
            if self.repeat.0 != Repeat::Round && ax {
                tw = tw * h / th;
            }
            th = h;
        }
        let mut tile = Rect::new(0.0, 0.0, tw, th);
        let mut spacing = (0.0, 0.0);
        let x = self.axis(self.repeat.0, &self.x, pos_area.x, area.0, tw, &mut dest.x, &mut dest.width, &mut tile.x, &mut spacing.0);
        let y = self.axis(self.repeat.1, &self.y, pos_area.y, area.1, th, &mut dest.y, &mut dest.height, &mut tile.y, &mut spacing.1);
        if !x || !y {
            return None;
        }
        let area = intersect(snap(dest), rects.dest(self.clip))?;
        Some(Tiles { area, tile, spacing })
    }

    /// То же для градиента: своих размеров нет, поэтому плитка — по области позиционирования,
    /// привязанной к пикселям (`CalculateFillTileSize`: `HasIntrinsicSize()`). Второе — размер
    /// самого градиента: плитка, отличная от области не больше чем на полпикселя, растягивается
    /// на неё (`DrawTiledBackground`).
    pub fn place_generated(&self, rects: &BoxRects, viewport: Option<Rect>) -> Option<(Tiles, (f32, f32))> {
        let window = viewport.filter(|_| self.fixed);
        let (clip, un) = window.map_or_else(|| (rects.dest(self.clip), rects.area(self.origin)), |w| (w, w));
        let sn = window.unwrap_or_else(|| snap(un));
        let none = NaturalSize { width: None, height: None, ratio: None };
        let (tw, th) = self.tile_size(none, (sn.width, sn.height));
        let first = (lu_trunc(tw), lu_trunc(th));
        let mut size = first;
        if !(size.0 > 0.0 && size.1 > 0.0) {
            return None;
        }
        let auto = match &self.size {
            Size::Explicit(w, h) => (*w == Len::Auto, *h == Len::Auto),
            _ => (false, false),
        };
        let rounded = |area: f32, tile: f32| lu_trunc(area / (area / tile).round().max(1.0));
        if self.repeat.0 == Repeat::Round && sn.width > 0.0 {
            let w = rounded(sn.width, size.0);
            if auto.1 && self.repeat.1 != Repeat::Round {
                size.1 = lu_trunc(w * size.1 / size.0).max(1.0);
            }
            size.0 = w;
        }
        if self.repeat.1 == Repeat::Round && sn.height > 0.0 {
            let h = rounded(sn.height, size.1);
            if auto.0 && self.repeat.0 != Repeat::Round {
                size.0 = lu_trunc(h * size.0 / size.1).max(1.0);
            }
            size.1 = h;
        }
        let ds = window.unwrap_or_else(|| snap(clip));
        let x = generated_axis(self.repeat.0, &self.x, (un.x, un.width), (sn.x, sn.width), (clip.x, clip.width), (ds.x, ds.width), first.0, size.0);
        let y = generated_axis(self.repeat.1, &self.y, (un.y, un.height), (sn.y, sn.height), (clip.y, clip.height), (ds.y, ds.height), first.1, size.1);
        let dest = intersect(Rect::new(x.dest.0, y.dest.0, x.dest.1, y.dest.1), rects.border)?;
        let area = intersect(snap(dest), snap(rects.dest(self.clip)))?;
        let mut tile = Rect::new(x.tile, y.tile, size.0, size.1);
        // `OptimizeToSingleTileDraw`: область внутри одной плитки — без повтора и растяжения.
        let inside = |tile: f32, len: f32, at: f32, unsnapped: f32| at >= tile && at + unsnapped <= tile + len;
        if !(inside(tile.x, tile.width, area.x, x.unsnapped) && inside(tile.y, tile.height, area.y, y.unsnapped)) {
            if (tile.width - area.width).abs() <= 0.5 {
                tile.width = area.width;
            }
            if (tile.height - area.height).abs() <= 0.5 {
                tile.height = area.height;
            }
        }
        Some((Tiles { area, tile, spacing: (x.spacing, y.spacing) }, size))
    }

    /// Положение плиток по оси (`SetRepeatX`, `SetNoRepeatX`, `SetSpaceX`): начало первой плитки
    /// в `tile_at`, `no-repeat` сужает `dest` до одной плитки. `false` — пусто.
    #[allow(clippy::too_many_arguments)]
    fn axis(&self, r: Repeat, pos: &Pos, start: f32, area: f32, tile: f32, d0: &mut f32, dlen: &mut f32, tile_at: &mut f32, spacing: &mut f32) -> bool {
        let at = start + lu_round(pos.at(area - tile));
        match r {
            Repeat::Repeat | Repeat::Round => {
                *tile_at = at;
                true
            }
            Repeat::Space => {
                // `GetSpaceBetweenImageTiles`: помещается больше одной плитки — промежуток.
                let n = (area / tile).floor();
                if n > 1.0 {
                    *spacing = (area - n * tile) / (n - 1.0);
                    *tile_at = start;
                    true
                } else {
                    self.no_repeat(at, tile, d0, dlen, tile_at)
                }
            }
            Repeat::NoRepeat => self.no_repeat(at, tile, d0, dlen, tile_at),
        }
    }

    fn no_repeat(&self, at: f32, tile: f32, d0: &mut f32, dlen: &mut f32, tile_at: &mut f32) -> bool {
        let lo = d0.max(at);
        let hi = (*d0 + *dlen).min(at + tile);
        *tile_at = at;
        *d0 = lo;
        *dlen = hi - lo;
        *dlen > 0.0
    }

    /// `CalculateFillTileSize`.
    fn tile_size(&self, n: NaturalSize, area: (f32, f32)) -> (f32, f32) {
        match &self.size {
            Size::Cover | Size::Contain => {
                let cover = self.size == Size::Cover;
                match (n.width, n.height) {
                    (Some(w), Some(h)) if w > 0.0 && h > 0.0 => {
                        // Решающая сторона равна области, другая округляется, не меньше 1.
                        let (hs, vs) = (area.0 / w, area.1 / h);
                        if (hs < vs) != cover {
                            (area.0, lu_round(h * hs).max(1.0))
                        } else {
                            (lu_round(w * vs).max(1.0), area.1)
                        }
                    }
                    _ => match n.ratio {
                        Some(r) if r > 0.0 => contain(r, area, cover),
                        _ => area,
                    },
                }
            }
            Size::Explicit(w, h) => {
                let len = |l: &Len, basis: f32| match l {
                    Len::Auto => None,
                    Len::Value(v) => resolve(v, basis).map(|v| v.max(0.0)),
                };
                match (len(w, area.0), len(h, area.1)) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) => {
                        let h = match (n.ratio, n.height) {
                            (Some(r), _) if r > 0.0 => w / r,
                            (_, Some(h)) => h,
                            _ => area.1,
                        };
                        (w, if w > 0.0 { h.max(1.0) } else { 0.0 })
                    }
                    (None, Some(h)) => {
                        let w = match (n.ratio, n.width) {
                            (Some(r), _) => h * r,
                            (_, Some(w)) => w,
                            _ => area.0,
                        };
                        (if h > 0.0 { w.max(1.0) } else { 0.0 }, h)
                    }
                    (None, None) => default_size(n, area),
                }
            }
        }
    }
}

impl Content {
    /// Прямоугольник объекта в боксе содержимого `content` (CSS Images 3 §5.5 `object-fit`,
    /// §5.6 `object-position`).
    pub fn place(&self, content: Rect, natural: NaturalSize) -> Rect {
        let area = (content.width, content.height);
        let ratio = natural.ratio.filter(|r| *r > 0.0 && r.is_finite());
        let fit = |cover| ratio.map_or(area, |r| contain(r, area, cover));
        let (w, h) = match self.fit {
            Fit::Fill => area,
            Fit::Contain => fit(false),
            Fit::Cover => fit(true),
            Fit::None => default_size(natural, area),
            Fit::ScaleDown => {
                let a = default_size(natural, area);
                let b = fit(false);
                if a.0 * a.1 <= b.0 * b.1 { a } else { b }
            }
        };
        let x = content.x + self.x.at(content.width - w);
        let y = content.y + self.y.at(content.height - h);
        Rect::new(x, y, w, h)
    }
}

/// `LayoutUnit(float)`: к нулю до 1/64, с насыщением; NaN — 0.
fn lu_trunc(v: f32) -> f32 {
    (v * 64.0) as i32 as f32 / 64.0
}

/// Ось градиента: закрашиваемый отрезок, его длина без привязки, начало плитки, промежуток.
struct GeneratedAxis {
    dest: (f32, f32),
    unsnapped: f32,
    tile: f32,
    spacing: f32,
}

/// `CalculateRepeatAndPosition` по оси. Отрезки — начало и длина: `un`, `sn` — область
/// позиционирования без привязки и с ней, `du`, `ds` — закрашиваемая; `first` — плитка до
/// округления `round` (в том числе по другой оси): свободное место считается по ней.
#[allow(clippy::too_many_arguments)]
fn generated_axis(r: Repeat, pos: &Pos, un: (f32, f32), sn: (f32, f32), du: (f32, f32), ds: (f32, f32), first: f32, tile: f32) -> GeneratedAxis {
    let (u_box, s_box) = (un.0 - du.0, sn.0 - ds.0);
    let at = |area: f32, tile: f32| lu_trunc(pos.at(area - tile));
    let whole = |offset: f32, spacing: f32| GeneratedAxis { dest: ds, unsnapped: du.1, tile: ds.0 + offset, spacing };
    match r {
        Repeat::Repeat => return whole(u_box + at(un.1, first), 0.0),
        Repeat::Round => return whole(u_box + at(sn.1, first), 0.0),
        Repeat::Space => {
            let n = (sn.1 / tile).floor();
            if n > 1.0 {
                return whole(s_box, lu_trunc((sn.1 - n * tile) / (n - 1.0)));
            }
        }
        Repeat::NoRepeat => {}
    }
    // `SetNoRepeatX`.
    let offset = u_box + at(un.1, first);
    if offset > 0.0 {
        let start = (du.0 + offset).round();
        GeneratedAxis { dest: (start, tile), unsnapped: tile, tile: start, spacing: 0.0 }
    } else {
        let snapped = s_box + at(sn.1, first);
        GeneratedAxis { dest: (ds.0, (tile + snapped).max(0.0)), unsnapped: tile + offset, tile: ds.0 + offset, spacing: 0.0 }
    }
}

/// `ToPixelSnappedRect`: начало и конец — к ближайшему целому.
fn snap(r: Rect) -> Rect {
    let (x0, y0) = (r.x.round(), r.y.round());
    let (x1, y1) = ((r.x + r.width).round(), (r.y + r.height).round());
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
    let (x1, y1) = ((a.x + a.width).min(b.x + b.width), (a.y + a.height).min(b.y + b.height));
    (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: f64) -> Value {
        Value::Numeric(v, Unit::Length("px"))
    }

    fn layer(size: Size, repeat: Repeat, x: Pos, y: Pos) -> Layer {
        Layer { source: Source::Url(String::new()), size, x, y, repeat: (repeat, repeat), origin: Area::Padding, clip: Area::Border, fixed: false }
    }

    fn rects(r: Rect) -> BoxRects {
        BoxRects::new(r, r, r, [false; 4])
    }

    fn center() -> Pos {
        Pos { from_end: false, offset: pct(50.0) }
    }

    #[test]
    fn mask_icon_centered_no_repeat() {
        // Значок 20×20 по центру бокса 32×32, как `mask: url() center / 20px no-repeat`.
        let l = layer(Size::Explicit(Len::Value(px(20.0)), Len::Auto), Repeat::NoRepeat, center(), center());
        let n = NaturalSize { width: Some(20.0), height: Some(20.0), ratio: Some(1.0) };
        let t = l.place(&rects(Rect::new(10.0, 10.0, 32.0, 32.0)), n, None).unwrap();
        assert_eq!(t.tile, Rect::new(16.0, 16.0, 20.0, 20.0));
        assert_eq!(t.area, Rect::new(16.0, 16.0, 20.0, 20.0));
    }

    #[test]
    fn repeat_and_space() {
        let start = Pos { from_end: false, offset: ZERO };
        let n = NaturalSize { width: Some(10.0), height: Some(10.0), ratio: Some(1.0) };
        let r = rects(Rect::new(0.0, 0.0, 35.0, 10.0));
        let vp = Some(Rect::new(0.0, 0.0, 100.0, 100.0));
        let t = layer(Size::Explicit(Len::Auto, Len::Auto), Repeat::Repeat, start.clone(), start.clone()).place(&r, n, vp).unwrap();
        assert_eq!((t.area, t.tile, t.spacing), (r.border, Rect::new(0.0, 0.0, 10.0, 10.0), (0.0, 0.0)));
        let s = layer(Size::Explicit(Len::Auto, Len::Auto), Repeat::Space, start.clone(), start).place(&r, n, vp).unwrap();
        assert_eq!(s.spacing.0, 2.5);
    }

    /// background_image_geometry.cc: плитка без своих размеров — по области, привязанной к
    /// пикселям; `no-repeat` начинается с целого пикселя, `round` делит область нацело.
    #[test]
    fn generated_tiles_are_snapped() {
        let start = || Pos { from_end: false, offset: ZERO };
        let vp = Some(Rect::new(0.0, 0.0, 800.0, 600.0));
        let auto = || Size::Explicit(Len::Auto, Len::Auto);
        let r = rects(Rect::new(10.25, 10.0, 100.5, 60.0));
        let (t, size) = layer(auto(), Repeat::Repeat, start(), start()).place_generated(&r, vp).unwrap();
        assert_eq!(size, (101.0, 60.0));
        assert_eq!((t.area, t.tile), (Rect::new(10.0, 10.0, 101.0, 60.0), Rect::new(10.0, 10.0, 101.0, 60.0)));
        let half = || Size::Explicit(Len::Value(px(13.3)), Len::Value(px(20.0)));
        let r = rects(Rect::new(0.0, 0.0, 40.0, 40.0));
        let (t, size) = layer(half(), Repeat::Repeat, start(), start()).place_generated(&r, vp).unwrap();
        assert_eq!((size.0, t.tile.width), (13.296875, 13.296875));
        let (t, _) = layer(half(), Repeat::NoRepeat, center(), start()).place_generated(&r, vp).unwrap();
        assert_eq!((t.tile.x, t.area.x, t.area.width), (13.0, 13.0, 13.0));
        let (_, size) = layer(half(), Repeat::Round, start(), start()).place_generated(&r, vp).unwrap();
        assert_eq!(size.0, 13.328125);
    }

    #[test]
    fn object_fit_contain() {
        let c = Content { fit: Fit::Contain, x: center(), y: center(), inherited: Vec::new(), source: None, from_style: false };
        let n = NaturalSize { width: Some(100.0), height: Some(50.0), ratio: Some(2.0) };
        assert_eq!(c.place(Rect::new(0.0, 0.0, 100.0, 100.0), n), Rect::new(0.0, 25.0, 100.0, 50.0));
    }
}
