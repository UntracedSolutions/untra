// Copyright 2016 Google Inc.
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Skia:
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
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
// Перенесено из Skia m157 (skia-bindings 0.157.0): modules/svg/src (SkSVGRenderContext.cpp,
// SkSVGNode.cpp, SkSVGSVG.cpp, SkSVGShape.cpp, SkSVGRect.cpp, SkSVGCircle.cpp, SkSVGEllipse.cpp,
// SkSVGLine.cpp, SkSVGPoly.cpp, SkSVGPath.cpp, SkSVGUse.cpp, SkSVGGradient.cpp,
// SkSVGLinearGradient.cpp, SkSVGRadialGradient.cpp, SkSVGClipPath.cpp, SkSVGAttributeParser.cpp).

//! SVG-документ как картинка (`<img>`, `background-image`, `mask-image`) — ADR 121: перенос
//! SkSVG, не SVG-движок Blink. Дерево элементов строит вызывающий (разбор XML — в `dom`), цвета
//! CSS разбирает он же через замыкание. Поддержано: `svg`, `g`, `a`, `switch`, `defs`,
//! `symbol`, `use` (ссылки внутри документа), фигуры, `linearGradient`/`radialGradient`/`stop`,
//! `clipPath`; атрибуты представления и `style="…"`. Не поддержано (не рисуется): текст,
//! `mask`, фильтры, `pattern`, `image`, таблицы стилей `<style>`.

mod parse;
mod render;

use std::collections::HashMap;

use crate::raster::Rgba;
use parse::Length;

/// Элемент SVG от вызывающего: локальное имя в пространстве SVG, атрибуты с полными именами
/// (`xlink:href`), дети-элементы в порядке документа.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SvgNode {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<SvgNode>,
}

/// Освобождение без рекурсии: глубина дерева из DOM не ограничена.
impl Drop for SvgNode {
    fn drop(&mut self) {
        let mut stack = std::mem::take(&mut self.children);
        while let Some(mut n) = stack.pop() {
            stack.append(&mut n.children);
        }
    }
}

/// Цвет, разобранный вызывающим по правилам CSS (`<color>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgColor {
    Rgba(Rgba),
    CurrentColor,
}

/// Разбор цвета CSS: `None` — не цвет.
pub type ColorParser<'a> = &'a dyn Fn(&str) -> Option<SvgColor>;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tag {
    Svg,
    G,
    Defs,
    Symbol,
    Use,
    Rect,
    Circle,
    Ellipse,
    Line,
    Polyline,
    Polygon,
    Path,
    LinearGradient,
    RadialGradient,
    Stop,
    ClipPath,
    Other,
}

impl Tag {
    fn of(name: &str) -> Tag {
        match name {
            "svg" => Tag::Svg,
            "g" | "a" | "switch" => Tag::G,
            "defs" => Tag::Defs,
            "symbol" => Tag::Symbol,
            "use" => Tag::Use,
            "rect" => Tag::Rect,
            "circle" => Tag::Circle,
            "ellipse" => Tag::Ellipse,
            "line" => Tag::Line,
            "polyline" => Tag::Polyline,
            "polygon" => Tag::Polygon,
            "path" => Tag::Path,
            "linearGradient" => Tag::LinearGradient,
            "radialGradient" => Tag::RadialGradient,
            "stop" => Tag::Stop,
            "clipPath" => Tag::ClipPath,
            _ => Tag::Other,
        }
    }
    fn is_shape(self) -> bool {
        matches!(self, Tag::Rect | Tag::Circle | Tag::Ellipse | Tag::Line | Tag::Polyline | Tag::Polygon | Tag::Path)
    }
}

/// Краска `fill`/`stroke` (`SkSVGPaint`).
#[derive(Debug, Clone, PartialEq)]
enum Paint {
    None,
    Color(Rgba),
    Current,
    /// `url(#id)` и запасная краска, если ссылка не разрешилась.
    Url(String, Option<Box<Paint>>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Join {
    Miter,
    Round,
    Bevel,
}

/// Атрибуты представления элемента; `None` — не задано (наследуется или по умолчанию).
#[derive(Debug, Clone, Default, PartialEq)]
struct Pres {
    fill: Option<Paint>,
    fill_opacity: Option<f32>,
    fill_evenodd: Option<bool>,
    stroke: Option<Paint>,
    stroke_opacity: Option<f32>,
    stroke_width: Option<Length>,
    cap: Option<Cap>,
    join: Option<Join>,
    miter: Option<f32>,
    /// `Some(None)` — `none`.
    dash: Option<Option<Vec<Length>>>,
    dash_offset: Option<Length>,
    clip_evenodd: Option<bool>,
    visible: Option<bool>,
    // Ненаследуемые.
    display_none: bool,
    opacity: Option<f32>,
    clip_path: Option<String>,
    stop_color: Option<SvgColor>,
    stop_opacity: Option<f32>,
}

#[derive(Debug, Clone)]
struct El {
    tag: Tag,
    attrs: Vec<(String, String)>,
    pres: Pres,
    /// Значение `color`, унаследованное по дереву документа (для `currentColor`).
    color: Rgba,
    children: Vec<usize>,
}

impl El {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    fn href(&self) -> Option<&str> {
        self.attr("href").or_else(|| self.attr("xlink:href"))?.trim().strip_prefix('#')
    }
}

/// Разобранный SVG-документ.
#[derive(Debug, Clone)]
pub struct SvgDocument {
    els: Vec<El>,
    ids: HashMap<String, usize>,
    /// Встроенный `<svg>` HTML-документа ([`SvgDocument::inline`]): без синтетического `viewBox`.
    inline: bool,
    /// Наследуемое корнем от элемента-владельца (у картинки — начальные значения) и его `color`.
    context: Pres,
    context_color: Rgba,
}

/// Натуральные размеры (CSS Images 3 «natural dimensions»): ширина и высота из абсолютных
/// `width`/`height` корня, соотношение — из `viewBox`, иначе из ширины и высоты.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Natural {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
}

impl SvgDocument {
    /// Документ с корнем `root`; не `svg` — `None`.
    pub fn new(root: &SvgNode, color: ColorParser<'_>) -> Option<SvgDocument> {
        if root.name != "svg" {
            return None;
        }
        let black = Rgba::new(0, 0, 0, 255);
        let mut doc = SvgDocument { els: Vec::new(), ids: HashMap::new(), inline: false, context: Pres::default(), context_color: black };
        doc.add(root, black, color);
        Some(doc)
    }

    /// Внешний `<svg>` HTML-документа (Blink `LayoutSVGRoot`): корень наследует от элемента
    /// значения `context` — пары «свойство — вычисленное значение» (`color`, `fill`, `stroke`…,
    /// как у `getComputedStyle` корня), а не начальные, как у картинки (`SVGImage`); собственные
    /// атрибуты корня их перекрывают. Без `viewBox` пользовательские единицы — CSS px поля
    /// содержимого (синтетического `viewBox` из `width`/`height`, как у картинки, нет).
    pub fn inline(root: &SvgNode, color: ColorParser<'_>, context: &[(String, String)]) -> Option<SvgDocument> {
        if root.name != "svg" {
            return None;
        }
        let mut context_color = Rgba::new(0, 0, 0, 255);
        for v in declared(context, "color") {
            if let Some(SvgColor::Rgba(c)) = color(v) {
                context_color = c;
            }
        }
        let context = pres_of(context, color);
        let mut doc = SvgDocument { els: Vec::new(), ids: HashMap::new(), inline: true, context, context_color };
        doc.add(root, context_color, color);
        Some(doc)
    }

    /// Элементы поддерева `root` в порядке документа (обход в глубину без рекурсии: глубина
    /// дерева из DOM не ограничена).
    fn add(&mut self, root: &SvgNode, root_color: Rgba, parse_color: ColorParser<'_>) {
        let mut stack: Vec<(&SvgNode, Option<usize>, Rgba)> = vec![(root, None, root_color)];
        while let Some((n, parent, parent_color)) = stack.pop() {
            let pres = pres_of(&n.attrs, parse_color);
            let mut color = parent_color;
            for v in declared(&n.attrs, "color") {
                match parse_color(v) {
                    Some(SvgColor::Rgba(c)) => color = c,
                    Some(SvgColor::CurrentColor) => color = parent_color,
                    None => {}
                }
            }
            let idx = self.els.len();
            self.els.push(El { tag: Tag::of(&n.name), attrs: n.attrs.clone(), pres, color, children: Vec::new() });
            if let Some(id) = n.attrs.iter().find(|(k, _)| k == "id").map(|(_, v)| v.clone()) {
                self.ids.entry(id).or_insert(idx);
            }
            if let Some(p) = parent {
                self.els[p].children.push(idx);
            }
            stack.extend(n.children.iter().rev().map(|c| (c, Some(idx), color)));
        }
    }

    fn root(&self) -> &El {
        &self.els[0]
    }

    /// Натуральные размеры корня.
    pub fn natural(&self) -> Natural {
        let r = self.root();
        let abs = |name: &str| {
            let l = parse::length(r.attr(name)?)?;
            (l.unit != parse::Unit::Percent).then(|| parse::resolve(l, parse::Axis::X, (0.0, 0.0)).max(0.0))
        };
        let (width, height) = (abs("width"), abs("height"));
        let ratio = match r.attr("viewBox").and_then(parse::view_box) {
            Some(vb) if vb.width() > 0.0 && vb.height() > 0.0 => Some(vb.width() / vb.height()),
            _ => match (width, height) {
                (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
                _ => None,
            },
        };
        Natural { width, height, ratio }
    }

    /// Рисует документ в области `(0, 0, width, height)` текущей системы координат `canvas`:
    /// это размер контейнера (`SVGImage::DrawForContainer`), он заменяет `width`/`height` корня.
    pub fn render(&self, canvas: &skia_safe::Canvas, width: f32, height: f32) {
        render::document(self, canvas, width, height, false);
    }

    /// [`SvgDocument::render`], слои которого переживают запись кадра (`raster::hold_layer`).
    pub(crate) fn render_held(&self, canvas: &skia_safe::Canvas, width: f32, height: f32) {
        render::document(self, canvas, width, height, true);
    }
}

/// Значения атрибута `name`: сначала атрибут, затем объявление в `style` (оно сильнее).
fn declared<'a>(attrs: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let attr = attrs.iter().filter(move |(n, _)| n == name).map(|(_, v)| v.as_str());
    let style = attrs.iter().filter(|(n, _)| n == "style").flat_map(move |(_, s)| {
        s.split(';').filter_map(move |d| {
            let (k, v) = d.split_once(':')?;
            (k.trim() == name).then(|| v.trim())
        })
    });
    attr.chain(style)
}

fn pres_of(attrs: &[(String, String)], color: ColorParser<'_>) -> Pres {
    let mut p = Pres::default();
    let get = |name: &'static str| -> Vec<&str> { declared(attrs, name).filter(|v| v.trim() != "inherit").collect() };
    // Последнее разобранное значение побеждает: недопустимое значение игнорируется
    // (`SkSVGNode::parseAndSetAttribute`).
    fn last<T>(vals: &[&str], f: impl Fn(&str) -> Option<T>) -> Option<T> {
        vals.iter().rev().find_map(|v| f(v.trim()))
    }
    let rule = |v: &str| match v {
        "nonzero" => Some(false),
        "evenodd" => Some(true),
        _ => None,
    };
    p.fill = last(&get("fill"), |v| paint(v, color));
    p.stroke = last(&get("stroke"), |v| paint(v, color));
    p.fill_opacity = last(&get("fill-opacity"), parse::opacity);
    p.stroke_opacity = last(&get("stroke-opacity"), parse::opacity);
    p.opacity = last(&get("opacity"), parse::opacity);
    p.stop_opacity = last(&get("stop-opacity"), parse::opacity);
    p.stroke_width = last(&get("stroke-width"), parse::length).filter(|l| l.value >= 0.0);
    p.fill_evenodd = last(&get("fill-rule"), rule);
    p.clip_evenodd = last(&get("clip-rule"), rule);
    p.cap = last(&get("stroke-linecap"), |v| match v {
        "butt" => Some(Cap::Butt),
        "round" => Some(Cap::Round),
        "square" => Some(Cap::Square),
        _ => None,
    });
    p.join = last(&get("stroke-linejoin"), |v| match v {
        "miter" | "miter-clip" | "arcs" => Some(Join::Miter),
        "round" => Some(Join::Round),
        "bevel" => Some(Join::Bevel),
        _ => None,
    });
    p.miter = last(&get("stroke-miterlimit"), parse::number).filter(|m| *m >= 1.0);
    p.dash = last(&get("stroke-dasharray"), |v| {
        if v == "none" { Some(None) } else { parse::length_list(v).filter(|l| l.iter().all(|x| x.value >= 0.0)).map(Some) }
    });
    p.dash_offset = last(&get("stroke-dashoffset"), parse::length);
    p.visible = last(&get("visibility"), |v| match v {
        "visible" => Some(true),
        "hidden" | "collapse" => Some(false),
        _ => None,
    });
    p.display_none = last(&get("display"), |v| Some(v == "none")).unwrap_or(false);
    p.clip_path = last(&get("clip-path"), |v| if v == "none" { Some(String::new()) } else { url(v).map(|(id, _)| id) });
    p.stop_color = last(&get("stop-color"), color);
    p
}

/// `url(#id)` и остаток после него.
fn url(v: &str) -> Option<(String, &str)> {
    let (inside, after) = v.strip_prefix("url(")?.split_once(')')?;
    let quotes: &[char] = &['"', '\''];
    let id = inside.trim().trim_matches(quotes).strip_prefix('#')?;
    Some((id.to_owned(), after.trim()))
}

/// `<paint>`: `none`, цвет, `currentColor`, `url(#id) [none | <color>]`.
fn paint(v: &str, color: ColorParser<'_>) -> Option<Paint> {
    if v == "none" {
        return Some(Paint::None);
    }
    if let Some((id, rest)) = url(v) {
        let fallback = if rest.is_empty() { None } else { Some(Box::new(paint(rest, color).filter(|p| !matches!(p, Paint::Url(..)))?)) };
        return Some(Paint::Url(id, fallback));
    }
    match color(v)? {
        SvgColor::Rgba(c) => Some(Paint::Color(c)),
        SvgColor::CurrentColor => Some(Paint::Current),
    }
}
