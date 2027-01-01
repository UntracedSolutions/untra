//! Отрисовка дерева SVG на холсте Skia (`SkSVGRenderContext`, `SkSVGNode::render`).
//!
//! Обходы (отрисовка, рамка объекта) — явным стеком, без рекурсии: глубина дерева и вложенность
//! `use` не ограничены, как в Blink (пределов глубины в core/svg и core/layout/svg нет). Циклы
//! ссылок обрываются по правилам Blink (ADR 121 «Пределы»): `use` — `use_target`, градиенты —
//! `grad_chain`, `clip-path` — `apply_clip`.

use std::collections::{HashMap, HashSet};

use skia_safe as sk;
use sk::{Canvas, ClipOp, Color4f, Matrix, Path, PathFillType, Point, RRect, Rect, TileMode, PathOp, gradient};

use super::parse::{self, Axis, Length};
use super::{Cap, El, Join, Paint, Pres, SvgColor, SvgDocument, Tag};
use crate::raster::Rgba;

/// Наследуемое состояние (`SkSVGPresentationAttributes::MakeInitial`).
#[derive(Clone)]
struct Inh {
    fill: Paint,
    fill_opacity: f32,
    fill_evenodd: bool,
    stroke: Paint,
    stroke_opacity: f32,
    stroke_width: Length,
    cap: Cap,
    join: Join,
    miter: f32,
    dash: Option<Vec<Length>>,
    dash_offset: Length,
    clip_evenodd: bool,
    visible: bool,
    color: Rgba,
}

impl Inh {
    fn initial() -> Inh {
        Inh {
            fill: Paint::Color(Rgba::new(0, 0, 0, 255)),
            fill_opacity: 1.0,
            fill_evenodd: false,
            stroke: Paint::None,
            stroke_opacity: 1.0,
            stroke_width: Length::px(1.0),
            cap: Cap::Butt,
            join: Join::Miter,
            miter: 4.0,
            dash: None,
            dash_offset: Length::px(0.0),
            clip_evenodd: false,
            visible: true,
            color: Rgba::new(0, 0, 0, 255),
        }
    }

    /// `SkSVGRenderContext::applyPresentationAttributes`: заданное у элемента перекрывает
    /// унаследованное.
    fn with(&self, p: &Pres, color: Rgba) -> Inh {
        let mut n = self.clone();
        if let Some(v) = &p.fill {
            n.fill = v.clone();
        }
        if let Some(v) = &p.stroke {
            n.stroke = v.clone();
        }
        n.fill_opacity = p.fill_opacity.unwrap_or(n.fill_opacity);
        n.fill_evenodd = p.fill_evenodd.unwrap_or(n.fill_evenodd);
        n.stroke_opacity = p.stroke_opacity.unwrap_or(n.stroke_opacity);
        n.stroke_width = p.stroke_width.unwrap_or(n.stroke_width);
        n.cap = p.cap.unwrap_or(n.cap);
        n.join = p.join.unwrap_or(n.join);
        n.miter = p.miter.unwrap_or(n.miter);
        if let Some(d) = &p.dash {
            n.dash = d.clone();
        }
        n.dash_offset = p.dash_offset.unwrap_or(n.dash_offset);
        n.clip_evenodd = p.clip_evenodd.unwrap_or(n.clip_evenodd);
        n.visible = p.visible.unwrap_or(n.visible);
        n.color = color;
        n
    }
}

/// Предки на пути обхода от корня, включая `use` и корни их копий (в Blink — цепочка
/// `ParentOrShadowHostElement` копии в теневом дереве `use`): число элементов с каждым `id`.
#[derive(Default)]
struct Ancestors<'d> {
    stack: Vec<usize>,
    ids: HashMap<&'d str, u32>,
}

impl<'d> Ancestors<'d> {
    fn push(&mut self, doc: &'d SvgDocument, i: usize) {
        self.stack.push(i);
        // `Element::HasID`: пустой `id` — не `id`.
        if let Some(id) = doc.els[i].attr("id").filter(|v| !v.is_empty()) {
            *self.ids.entry(id).or_insert(0) += 1;
        }
    }

    fn pop(&mut self, doc: &'d SvgDocument) {
        let Some(i) = self.stack.pop() else { return };
        if let Some(id) = doc.els[i].attr("id").filter(|v| !v.is_empty())
            && let Some(n) = self.ids.get_mut(id)
        {
            *n -= 1;
            if *n == 0 {
                self.ids.remove(id);
            }
        }
    }
}

/// Шаг отрисовки: войти в элемент или закрыть вошедший контейнер (вернуть холст, снять
/// наследуемое состояние и `pushed` предков).
enum Work {
    Enter { i: usize, parent: usize, vp: (f32, f32), root: bool },
    Exit { save: usize, pushed: usize },
}

/// Шаг рамки объекта: войти в элемент (`m` — его система в системе родителя) или закрыть
/// контейнер, отобразив его рамку в родителя.
enum BoundsWork {
    Enter(usize, Matrix),
    Exit(Matrix, usize),
}

struct R<'d> {
    doc: &'d SvgDocument,
    canvas: &'d Canvas,
    /// Слои — с `raster::hold_layer`.
    held: bool,
    /// Наследуемое состояние открытых контейнеров (вершина — ближайший).
    inhs: Vec<Inh>,
    path: Ancestors<'d>,
}

pub(super) fn document(doc: &SvgDocument, canvas: &Canvas, width: f32, height: f32, held: bool) {
    let root = doc.root();
    if root.pres.display_none || !(width > 0.0 && height > 0.0) {
        return;
    }
    let save = canvas.save();
    // Без `viewBox`, но с абсолютными `width` и `height` у картинки строится синтетический
    // `viewBox` (`SVGSVGElement::CurrentViewBoxRect` для `SVGImage`); у встроенного — нет.
    let natural = doc.natural();
    let vb = match root.attr("viewBox").and_then(parse::view_box) {
        Some(vb) => Some(vb),
        None if doc.inline => None,
        None => match (natural.width, natural.height) {
            (Some(w), Some(h)) => Some(Rect::from_wh(w, h)),
            _ => None,
        },
    };
    let mut vp = (width, height);
    if let Some(vb) = vb {
        if vb.width() <= 0.0 || vb.height() <= 0.0 {
            canvas.restore_to_count(save);
            return;
        }
        let a = root.attr("preserveAspectRatio").and_then(parse::aspect).unwrap_or_default();
        canvas.concat(&parse::viewbox_matrix(vb, Rect::from_wh(width, height), a));
        vp = (vb.width(), vb.height());
    }
    let mut r = R { doc, canvas, held, inhs: vec![Inh::initial().with(&doc.context, doc.context_color)], path: Ancestors::default() };
    r.run(vp);
    canvas.restore_to_count(save);
}

fn len(e: &El, name: &str, axis: Axis, vp: (f32, f32), default: Length) -> f32 {
    let l = e.attr(name).and_then(parse::length).unwrap_or(default);
    parse::resolve(l, axis, vp)
}

fn sk_color(c: Rgba, alpha: f32) -> Color4f {
    Color4f::new(f32::from(c.r) / 255.0, f32::from(c.g) / 255.0, f32::from(c.b) / 255.0, f32::from(c.a) / 255.0 * alpha)
}

fn fill_type(evenodd: bool) -> PathFillType {
    if evenodd { PathFillType::EvenOdd } else { PathFillType::Winding }
}

impl<'d> R<'d> {
    fn el(&self, i: usize) -> &'d El {
        &self.doc.els[i]
    }

    fn target(&self, e: &El) -> Option<usize> {
        self.doc.ids.get(e.href()?).copied()
    }

    /// Цель `use` `u`; `None` — цели нет или ссылка замыкает цикл. Blink строит копию цели
    /// только без цикла (`SVGUseElement::AttachShadowTree`, svg_use_element.cc:488;
    /// `HasCycleUseReferencing` :563-578): цикл — цель есть сам `use` или у кого-то из предков
    /// `use` (через хозяев копий, `ParentOrShadowHostElement`) `id` цели. Без копии `use` не рисует
    /// ничего. Предки — `self.path` без самого `u`.
    fn use_target(&self, u: usize) -> Option<usize> {
        let id = self.el(u).href()?;
        let t = *self.doc.ids.get(id)?;
        (t != u && !self.path.ids.contains_key(id)).then_some(t)
    }

    /// Обход дерева явным стеком: `Enter` — `SkSVGNode::render` элемента, `Exit` — возврат
    /// холста и состояния после его детей.
    fn run(&mut self, vp: (f32, f32)) {
        let mut work = vec![Work::Enter { i: 0, parent: 0, vp, root: true }];
        while let Some(w) = work.pop() {
            match w {
                Work::Enter { i, parent, vp, root } => self.enter(i, parent, vp, root, &mut work),
                Work::Exit { save, pushed } => {
                    self.canvas.restore_to_count(save);
                    self.inhs.pop();
                    for _ in 0..pushed {
                        self.path.pop(self.doc);
                    }
                }
            }
        }
    }

    /// `SkSVGNode::render`: подготовка (атрибуты представления, `transform`, `clip-path`,
    /// `opacity`) и отрисовка фигуры; у контейнера — дети в `work`. `root` — корневой `svg`:
    /// его область уже применена.
    fn enter(&mut self, i: usize, parent: usize, vp: (f32, f32), root: bool, work: &mut Vec<Work>) {
        let doc = self.doc;
        let e = &doc.els[i];
        if e.pres.display_none {
            return;
        }
        match e.tag {
            Tag::Svg | Tag::G | Tag::Use => {}
            t if t.is_shape() => {}
            _ => return,
        }
        let inh = self.inhs[parent].with(&e.pres, e.color);
        let canvas = self.canvas;
        let save = canvas.save();
        if e.tag != Tag::Svg
            && let Some(m) = e.attr("transform").and_then(parse::transform)
        {
            canvas.concat(&m);
        }
        if let Some(id) = &e.pres.clip_path {
            self.apply_clip(i, id, vp);
        }
        // Непрозрачность листа с одной краской — альфой краски, иначе слоем.
        let mut deferred = 1.0;
        if let Some(o) = e.pres.opacity.filter(|o| *o < 1.0) {
            let leaf_one_paint = e.tag.is_shape() && (inh.fill != Paint::None) != (inh.stroke != Paint::None);
            if leaf_one_paint {
                deferred = o;
            } else {
                canvas.save_layer_alpha_f(None, o);
                if self.held {
                    crate::raster::hold_layer(canvas);
                }
            }
        }
        let mut inh = inh;
        let mut vp = vp;
        let mut kids: &[usize] = &e.children;
        let target;
        match e.tag {
            Tag::Svg | Tag::G => {
                // Вложенный `svg` (`SkSVGSVG::onPrepareToRender`): область `x y width height`.
                if e.tag == Tag::Svg && !root {
                    let x = len(e, "x", Axis::X, vp, Length::px(0.0));
                    let y = len(e, "y", Axis::Y, vp, Length::px(0.0));
                    let w = len(e, "width", Axis::X, vp, Length::percent(100.0));
                    let h = len(e, "height", Axis::Y, vp, Length::percent(100.0));
                    match self.viewport(e, Rect::from_xywh(x, y, w, h)) {
                        Some(v) => vp = v,
                        None => {
                            canvas.restore_to_count(save);
                            return;
                        }
                    }
                }
                self.path.push(doc, i);
                work.push(Work::Exit { save, pushed: 1 });
            }
            // `SkSVGUse::onRender`: сдвиг на `x y`; `symbol` — как вложенный `svg` размером
            // `width height` (по умолчанию 100%).
            Tag::Use => {
                let Some(t) = self.use_target(i) else {
                    canvas.restore_to_count(save);
                    return;
                };
                let x = len(e, "x", Axis::X, vp, Length::px(0.0));
                let y = len(e, "y", Axis::Y, vp, Length::px(0.0));
                canvas.translate((x, y));
                let te = self.el(t);
                if te.tag == Tag::Symbol {
                    if te.pres.display_none {
                        canvas.restore_to_count(save);
                        return;
                    }
                    inh = inh.with(&te.pres, te.color);
                    let w = e.attr("width").or(te.attr("width")).and_then(parse::length).unwrap_or(Length::percent(100.0));
                    let h = e.attr("height").or(te.attr("height")).and_then(parse::length).unwrap_or(Length::percent(100.0));
                    let port = Rect::from_wh(parse::resolve(w, Axis::X, vp), parse::resolve(h, Axis::Y, vp));
                    match self.viewport(te, port) {
                        Some(v) => vp = v,
                        None => {
                            canvas.restore_to_count(save);
                            return;
                        }
                    }
                    kids = &te.children;
                    self.path.push(doc, i);
                    self.path.push(doc, t);
                    work.push(Work::Exit { save, pushed: 2 });
                } else {
                    target = [t];
                    kids = &target;
                    self.path.push(doc, i);
                    work.push(Work::Exit { save, pushed: 1 });
                }
            }
            _ => {
                self.shape(e, &inh, vp, deferred);
                canvas.restore_to_count(save);
                return;
            }
        }
        self.inhs.push(inh);
        let parent = self.inhs.len() - 1;
        work.extend(kids.iter().rev().map(|&c| Work::Enter { i: c, parent, vp, root: false }));
    }

    /// Область вложенного `svg`/`symbol`: обрезка по `port` (`overflow: hidden` по умолчанию),
    /// `viewBox`. Пустая область или `viewBox` — `None` (дети не рисуются), иначе размеры
    /// области для процентов детей.
    fn viewport(&self, e: &El, port: Rect) -> Option<(f32, f32)> {
        if port.width() <= 0.0 || port.height() <= 0.0 {
            return None;
        }
        let canvas = self.canvas;
        canvas.clip_rect(port, ClipOp::Intersect, true);
        if let Some(vb) = e.attr("viewBox").and_then(parse::view_box) {
            if vb.width() <= 0.0 || vb.height() <= 0.0 {
                return None;
            }
            let a = e.attr("preserveAspectRatio").and_then(parse::aspect).unwrap_or_default();
            canvas.concat(&parse::viewbox_matrix(vb, port, a));
            Some((vb.width(), vb.height()))
        } else {
            canvas.translate((port.left, port.top));
            Some((port.width(), port.height()))
        }
    }

    fn shape(&mut self, e: &El, inh: &Inh, vp: (f32, f32), opacity: f32) {
        if !inh.visible {
            return;
        }
        let Some(path) = shape_path(e, vp) else { return };
        let path = path.with_fill_type(fill_type(inh.fill_evenodd));
        let bbox = path.compute_tight_bounds();
        if let Some(mut p) = self.paint(&inh.fill, inh, inh.fill_opacity * opacity, bbox, vp) {
            p.set_style(sk::PaintStyle::Fill);
            self.canvas.draw_path(&path, &p);
        }
        let width = parse::resolve(inh.stroke_width, Axis::Other, vp);
        if width > 0.0
            && let Some(mut p) = self.paint(&inh.stroke, inh, inh.stroke_opacity * opacity, bbox, vp)
        {
            p.set_style(sk::PaintStyle::Stroke);
            p.set_stroke_width(width);
            p.set_stroke_cap(match inh.cap {
                Cap::Butt => sk::PaintCap::Butt,
                Cap::Round => sk::PaintCap::Round,
                Cap::Square => sk::PaintCap::Square,
            });
            p.set_stroke_join(match inh.join {
                Join::Miter => sk::PaintJoin::Miter,
                Join::Round => sk::PaintJoin::Round,
                Join::Bevel => sk::PaintJoin::Bevel,
            });
            p.set_stroke_miter(inh.miter);
            if let Some(dash) = &inh.dash {
                let mut iv: Vec<f32> = dash.iter().map(|l| parse::resolve(*l, Axis::Other, vp)).collect();
                if iv.len() % 2 == 1 {
                    iv.extend_from_within(..);
                }
                if iv.iter().sum::<f32>() > 0.0 {
                    let phase = parse::resolve(inh.dash_offset, Axis::Other, vp);
                    p.set_path_effect(sk::dash_path_effect::new(&iv, phase));
                }
            }
            self.canvas.draw_path(&path, &p);
        }
    }

    /// `SkSVGRenderContext::commonPaint`: цвет или шейдер ссылки с запасным цветом, сглаживание,
    /// альфа — непрозрачность краски.
    fn paint(&self, paint: &Paint, inh: &Inh, alpha: f32, bbox: Rect, vp: (f32, f32)) -> Option<sk::Paint> {
        let mut p = sk::Paint::default();
        p.set_anti_alias(true);
        match paint {
            Paint::None => return None,
            Paint::Color(c) => {
                p.set_color4f(sk_color(*c, alpha), None);
            }
            Paint::Current => {
                p.set_color4f(sk_color(inh.color, alpha), None);
            }
            Paint::Url(id, fallback) => match self.doc.ids.get(id).copied().filter(|&g| matches!(self.el(g).tag, Tag::LinearGradient | Tag::RadialGradient)) {
                Some(g) => match self.gradient(g, bbox, vp)? {
                    Fill::Solid(c) => {
                        p.set_color4f(Color4f { a: c.a * alpha, ..c }, None);
                    }
                    Fill::Shader(s) => {
                        p.set_shader(s);
                        p.set_alpha_f(alpha);
                    }
                },
                None => return self.paint(fallback.as_deref()?, inh, alpha, bbox, vp),
            },
        }
        Some(p)
    }

    /// Цепочка `href` градиента: он сам и градиенты, на которые он ссылается, до ссылки не на
    /// градиент или на уже пройденный — обнаружение цикла по посещённым, без предела длины
    /// (Blink `CollectGradientAttributes`: svg_linear_gradient_element.cc:112-135,
    /// svg_radial_gradient_element.cc:130-151; `ReferencedElement` svg_gradient_element.cc:167).
    fn grad_chain(&self, g: usize) -> Vec<usize> {
        let mut chain = vec![g];
        let mut seen = HashSet::from([g]);
        let mut cur = g;
        while let Some(t) = self.target(self.el(cur)).filter(|&t| matches!(self.el(t).tag, Tag::LinearGradient | Tag::RadialGradient)) {
            if !seen.insert(t) {
                break;
            }
            chain.push(t);
            cur = t;
        }
        chain
    }

    /// Атрибут градиента с наследованием по цепочке `href` (SVG 1.1, 13.2.2): первый заданный.
    /// Общие атрибуты — у любого градиента цепочки (`CollectCommonAttributes`,
    /// svg_gradient_element.cc:148), геометрия — только у градиента того же вида, что первый
    /// (`SetGradientAttributes`, svg_linear_gradient_element.cc:86-106: `is_linear`).
    fn grad_attr(&self, chain: &[usize], name: &str) -> Option<&'d str> {
        let kind = self.el(chain[0]).tag;
        let common = matches!(name, "gradientUnits" | "gradientTransform" | "spreadMethod");
        chain.iter().map(|&g| self.el(g)).filter(|e| common || e.tag == kind).find_map(|e| e.attr(name))
    }

    /// Стопы первого градиента цепочки `href`, у которого они есть (`SkSVGGradient::collectColorStops`).
    fn stops(&self, chain: &[usize]) -> (Vec<f32>, Vec<Color4f>) {
        for &g in chain {
            let e = self.el(g);
            let stops: Vec<&El> = e.children.iter().map(|&c| self.el(c)).filter(|c| c.tag == Tag::Stop).collect();
            if !stops.is_empty() {
                let (mut pos, mut colors) = (Vec::new(), Vec::new());
                let mut last = 0.0f32;
                for s in stops {
                    let off = s.attr("offset").and_then(parse::opacity).unwrap_or(0.0).max(last);
                    last = off;
                    let c = match s.pres.stop_color {
                        Some(SvgColor::Rgba(c)) => c,
                        Some(SvgColor::CurrentColor) => s.color,
                        None => Rgba::new(0, 0, 0, 255),
                    };
                    pos.push(off);
                    colors.push(sk_color(c, s.pres.stop_opacity.unwrap_or(1.0)));
                }
                return (pos, colors);
            }
        }
        (Vec::new(), Vec::new())
    }

    /// `SkSVGGradient::onAsPaint`: нет стопов — краски нет, один — сплошной цвет.
    fn gradient(&self, g: usize, bbox: Rect, vp: (f32, f32)) -> Option<Fill> {
        let chain = self.grad_chain(g);
        let chain = chain.as_slice();
        let (pos, colors) = self.stops(chain);
        let last = *colors.last()?;
        if colors.len() == 1 {
            return Some(Fill::Solid(last));
        }
        let obb = self.grad_attr(chain, "gradientUnits") != Some("userSpaceOnUse");
        let mut m = Matrix::new_identity();
        let lvp = if obb {
            if bbox.width() <= 0.0 || bbox.height() <= 0.0 {
                return None;
            }
            m = Matrix::translate((bbox.left, bbox.top));
            m.pre_scale((bbox.width(), bbox.height()), None);
            (1.0, 1.0)
        } else {
            vp
        };
        if let Some(t) = self.grad_attr(chain, "gradientTransform").and_then(parse::transform) {
            m.pre_concat(&t);
        }
        let tile = match self.grad_attr(chain, "spreadMethod") {
            Some("reflect") => TileMode::Mirror,
            Some("repeat") => TileMode::Repeat,
            _ => TileMode::Clamp,
        };
        let l = |name: &str, axis: Axis, d: Length| {
            let v = self.grad_attr(chain, name).and_then(parse::length).unwrap_or(d);
            // В единицах рамки числа — доли, проценты — сотые (SVG 1.1, 7.11).
            parse::resolve(v, axis, lvp)
        };
        let colors = colors.iter().map(|c| Color4f::from(c.to_color())).collect::<Vec<_>>();
        // `SkGradientShader::Make*` с флагами 0: интерполяция без премультипликации, в sRGB.
        let interp = gradient::Interpolation {
            in_premul: gradient::interpolation::InPremul::No,
            color_space: gradient::interpolation::ColorSpace::SRGB,
            ..Default::default()
        };
        let grad = gradient::Gradient::new(gradient::Colors::new(&colors, Some(&pos), tile, None), interp);
        let shader = if self.el(g).tag == Tag::LinearGradient {
            let p1 = Point::new(l("x1", Axis::X, Length::percent(0.0)), l("y1", Axis::Y, Length::percent(0.0)));
            let p2 = Point::new(l("x2", Axis::X, Length::percent(100.0)), l("y2", Axis::Y, Length::percent(0.0)));
            if p1 == p2 {
                return Some(Fill::Solid(last));
            }
            gradient::shaders::linear_gradient((p1, p2), &grad, &m)
        } else {
            let c = Point::new(l("cx", Axis::X, Length::percent(50.0)), l("cy", Axis::Y, Length::percent(50.0)));
            let r = l("r", Axis::Other, Length::percent(50.0));
            let fx = self.grad_attr(chain, "fx").and_then(parse::length).map_or(c.x, |v| parse::resolve(v, Axis::X, lvp));
            let fy = self.grad_attr(chain, "fy").and_then(parse::length).map_or(c.y, |v| parse::resolve(v, Axis::Y, lvp));
            if r <= 0.0 {
                return Some(Fill::Solid(last));
            }
            let f = Point::new(fx, fy);
            if f == c {
                gradient::shaders::radial_gradient((c, r), &grad, &m)
            } else {
                gradient::shaders::two_point_conical_gradient((f, 0.0), (c, r), &grad, &m)
            }
        };
        shader.map(Fill::Shader)
    }

    /// `clip-path: url(#id)` (`SkSVGRenderContext::applyClip`): ссылка не на `clipPath` —
    /// без обрезки; пустой `clipPath` обрезает всё. `clip-path` самого `clipPath` — следующее
    /// звено цепочки: области звеньев пересекаются в системе элемента, рамка — элемента (Blink
    /// `PathBasedClipInternal`, clip_path_clipper.cc:602-622; `PaintClipPathAsMaskImage`
    /// :706-746). Ссылка на звено, уже стоящее в цепочке, замыкает цикл: для неё Blink
    /// `SVGResource::FindCycle` видит идущую проверку (svg_resource.cc:221-223), запоминает цикл,
    /// `ResourceContainer` отдаёт null (:177-179) — это звено не обрезает
    /// (clip_path_clipper.cc:581-583, :716-718), прежние обрезают. `clip-path` у детей
    /// `clipPath` не поддержан (долг SPEC) — цикла через них у нас нет.
    fn apply_clip(&mut self, i: usize, id: &str, vp: (f32, f32)) {
        let mut seen = HashSet::new();
        let mut bbox: Option<Option<Rect>> = None;
        let mut region: Option<Path> = None;
        let mut next = Some(id);
        while let Some(id) = next.filter(|id| !id.is_empty()) {
            let Some(&c) = self.doc.ids.get(id) else { break };
            let ce = self.el(c);
            if ce.tag != Tag::ClipPath || !seen.insert(c) {
                break;
            }
            let obb = ce.attr("clipPathUnits") == Some("objectBoundingBox");
            let mut path = self.clip_content(ce, if obb { (1.0, 1.0) } else { vp });
            if let Some(t) = ce.attr("transform").and_then(parse::transform) {
                path = path.with_transform(&t);
            }
            if obb {
                path = match *bbox.get_or_insert_with(|| self.bounds(i, vp)) {
                    Some(b) => {
                        let mut m = Matrix::translate((b.left, b.top));
                        m.pre_scale((b.width(), b.height()), None);
                        path.with_transform(&m)
                    }
                    None => Path::new(),
                };
            }
            region = Some(match region {
                None => path,
                Some(r) => match sk::op(&r, &path, PathOp::Intersect) {
                    Some(p) => p,
                    None => {
                        self.canvas.clip_path(&r, ClipOp::Intersect, true);
                        path
                    }
                },
            });
            next = ce.pres.clip_path.as_deref();
        }
        if let Some(p) = region {
            self.canvas.clip_path(&p, ClipOp::Intersect, true);
        }
    }

    /// Объединение контуров детей `clipPath` (`SkSVGContainer::onAsPath`): фигуры и `use`,
    /// прямо ссылающиеся на фигуру; `cvp` — область для процентов.
    fn clip_content(&self, ce: &El, cvp: (f32, f32)) -> Path {
        let mut acc: Option<Path> = None;
        for &k in &ce.children {
            let mut ke = self.el(k);
            let mut m = ke.attr("transform").and_then(parse::transform).unwrap_or_default();
            if ke.pres.display_none || ke.pres.visible == Some(false) {
                continue;
            }
            if ke.tag == Tag::Use {
                let Some(t) = self.target(ke) else { continue };
                let x = len(ke, "x", Axis::X, cvp, Length::px(0.0));
                let y = len(ke, "y", Axis::Y, cvp, Length::px(0.0));
                m.pre_translate((x, y));
                ke = self.el(t);
                if let Some(tm) = ke.attr("transform").and_then(parse::transform) {
                    m.pre_concat(&tm);
                }
            }
            if !ke.tag.is_shape() || ke.pres.display_none {
                continue;
            }
            let Some(p) = shape_path(ke, cvp) else { continue };
            let evenodd = ke.pres.clip_evenodd.or(ce.pres.clip_evenodd).unwrap_or(false);
            let p = p.with_fill_type(fill_type(evenodd)).with_transform(&m);
            acc = Some(match acc {
                None => p,
                Some(a) => sk::op(&a, &p, PathOp::Union).unwrap_or(a),
            });
        }
        acc.unwrap_or_default()
    }

    /// Рамка объекта (SVG 2, 8.10 «bounding box») в системе элемента, без `transform` его самого:
    /// рамка контейнера — объединение рамок детей, отображённых их `transform` (по уровню, как
    /// Blink `SVGLayoutSupport::ComputeContainerBoundingBoxes`). Обход явным стеком; `use` с
    /// циклом (`use_target`) рамки не даёт, предки — путь отрисовки до `i` и путь внутри.
    fn bounds(&mut self, i: usize, vp: (f32, f32)) -> Option<Rect> {
        let doc = self.doc;
        let mut acc: Vec<Option<Rect>> = vec![None];
        let mut work = vec![BoundsWork::Enter(i, Matrix::new_identity())];
        while let Some(w) = work.pop() {
            match w {
                BoundsWork::Enter(c, m) => {
                    let e = self.el(c);
                    if e.pres.display_none {
                        continue;
                    }
                    if e.tag.is_shape() {
                        if let Some(b) = shape_path(e, vp).map(|p| p.compute_tight_bounds()) {
                            join(&mut acc, m.map_rect(b).0);
                        }
                        continue;
                    }
                    let kids: Vec<(usize, Matrix)> = match e.tag {
                        Tag::G | Tag::Svg => {
                            self.path.push(doc, c);
                            work.push(BoundsWork::Exit(m, 1));
                            e.children.iter().map(|&k| (k, self.el(k).attr("transform").and_then(parse::transform).unwrap_or_default())).collect()
                        }
                        Tag::Use => {
                            let Some(t) = self.use_target(c) else { continue };
                            let x = len(e, "x", Axis::X, vp, Length::px(0.0));
                            let y = len(e, "y", Axis::Y, vp, Length::px(0.0));
                            let mut tm = Matrix::translate((x, y));
                            tm.pre_concat(&self.el(t).attr("transform").and_then(parse::transform).unwrap_or_default());
                            self.path.push(doc, c);
                            work.push(BoundsWork::Exit(m, 1));
                            vec![(t, tm)]
                        }
                        _ => continue,
                    };
                    acc.push(None);
                    work.extend(kids.into_iter().rev().map(|(k, km)| BoundsWork::Enter(k, km)));
                }
                BoundsWork::Exit(m, pushed) => {
                    for _ in 0..pushed {
                        self.path.pop(doc);
                    }
                    if let Some(b) = acc.pop().flatten() {
                        join(&mut acc, m.map_rect(b).0);
                    }
                }
            }
        }
        acc.pop().flatten()
    }
}

/// Объединяет `b` с рамкой открытого контейнера (вершина `acc`).
fn join(acc: &mut [Option<Rect>], b: Rect) {
    if let Some(top) = acc.last_mut() {
        *top = Some(top.map_or(b, |o| Rect::join2(o, b)));
    }
}

enum Fill {
    Solid(Color4f),
    Shader(sk::Shader),
}

/// Контур фигуры (`onAsPath` фигур SkSVG); пустая или запрещённая геометрия — `None`.
fn shape_path(e: &El, vp: (f32, f32)) -> Option<Path> {
    let px0 = Length::px(0.0);
    let l = |n: &str, a: Axis| len(e, n, a, vp, px0);
    match e.tag {
        Tag::Rect => {
            let (x, y, w, h) = (l("x", Axis::X), l("y", Axis::Y), l("width", Axis::X), l("height", Axis::Y));
            if w <= 0.0 || h <= 0.0 {
                return None;
            }
            // `SkSVGRect::resolve`: недостающий радиус равен другому, оба — не больше половины стороны.
            let r = |n: &str, a: Axis| e.attr(n).and_then(parse::length).map(|v| parse::resolve(v, a, vp)).filter(|v| *v >= 0.0);
            let (rx, ry) = match (r("rx", Axis::X), r("ry", Axis::Y)) {
                (Some(rx), Some(ry)) => (rx, ry),
                (Some(rx), None) => (rx, rx),
                (None, Some(ry)) => (ry, ry),
                (None, None) => (0.0, 0.0),
            };
            let rect = Rect::from_xywh(x, y, w, h);
            Some(Path::rrect(RRect::new_rect_xy(rect, rx.min(w / 2.0), ry.min(h / 2.0)), None))
        }
        Tag::Circle => {
            let r = l("r", Axis::Other);
            (r > 0.0).then(|| Path::circle((l("cx", Axis::X), l("cy", Axis::Y)), r, None))
        }
        Tag::Ellipse => {
            let (rx, ry) = (e.attr("rx").and_then(parse::length), e.attr("ry").and_then(parse::length));
            let rx = rx.or(ry).map(|v| parse::resolve(v, Axis::X, vp))?;
            let ry = ry.or(e.attr("rx").and_then(parse::length)).map(|v| parse::resolve(v, Axis::Y, vp))?;
            let (cx, cy) = (l("cx", Axis::X), l("cy", Axis::Y));
            (rx > 0.0 && ry > 0.0).then(|| Path::oval(Rect::from_ltrb(cx - rx, cy - ry, cx + rx, cy + ry), None))
        }
        Tag::Line => Some(Path::line((l("x1", Axis::X), l("y1", Axis::Y)), (l("x2", Axis::X), l("y2", Axis::Y)))),
        Tag::Polyline | Tag::Polygon => {
            let v = parse::number_list(e.attr("points")?);
            let pts: Vec<Point> = v.as_chunks::<2>().0.iter().map(|&[x, y]| Point::new(x, y)).collect();
            (!pts.is_empty()).then(|| Path::polygon(&pts, e.tag == Tag::Polygon, None, None))
        }
        Tag::Path => {
            let p = parse::path_data(e.attr("d")?);
            (!p.is_empty()).then_some(p)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SvgColor, SvgDocument, SvgNode};
    use crate::raster::Rgba;
    use skia_safe as sk;

    fn node(name: &str, attrs: &[(&str, &str)], children: Vec<SvgNode>) -> SvgNode {
        SvgNode { name: name.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), children }
    }

    fn color(s: &str) -> Option<SvgColor> {
        match s {
            "red" => Some(SvgColor::Rgba(Rgba::new(255, 0, 0, 255))),
            "#f60" => Some(SvgColor::Rgba(Rgba::new(255, 102, 0, 255))),
            "#fff" => Some(SvgColor::Rgba(Rgba::new(255, 255, 255, 255))),
            "currentColor" => Some(SvgColor::CurrentColor),
            _ => None,
        }
    }

    fn draw(doc: &SvgDocument, w: i32, h: i32) -> (sk::Surface, Vec<u8>) {
        let info = sk::ImageInfo::new((w, h), sk::ColorType::RGBA8888, sk::AlphaType::Unpremul, None);
        let mut s = sk::surfaces::raster(&info, None, None).unwrap();
        doc.render(s.canvas(), w as f32, h as f32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        assert!(s.canvas().read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
        (s, px)
    }

    fn at(px: &[u8], w: i32, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }

    #[test]
    fn viewbox_scales_paths_to_container() {
        // Как значок Hacker News: `viewBox` 4 4 188 188, рисуется в контейнер 18×18.
        let doc = SvgDocument::new(
            &node(
                "svg",
                &[("viewBox", "4 4 188 188"), ("width", "18"), ("height", "18")],
                vec![node("path", &[("d", "m4 4h188v188h-188z"), ("fill", "#f60")], vec![]), node("path", &[("d", "M90 60h16v80h-16z"), ("fill", "#fff")], vec![])],
            ),
            &color,
        )
        .unwrap();
        assert_eq!(doc.natural().width, Some(18.0));
        let (_s, px) = draw(&doc, 36, 36);
        assert_eq!(at(&px, 36, 2, 2), [255, 102, 0, 255]);
        assert_eq!(at(&px, 36, 18, 18), [255, 255, 255, 255]);
    }

    /// Дерево из DOM глубиной не ограничено: сборка документа, отрисовка и освобождение без
    /// рекурсии (100 000 вложенных `g` на потоке теста со стеком 2 МБ).
    #[test]
    fn deep_tree_builds_and_drops_without_recursion() {
        let mut deep = node("g", &[], vec![]);
        for _ in 0..100_000 {
            deep = node("g", &[], vec![deep]);
        }
        let root = node("svg", &[("width", "10"), ("height", "10")], vec![node("rect", &[("width", "10"), ("height", "10"), ("fill", "red")], vec![]), deep]);
        let doc = SvgDocument::new(&root, &color).unwrap();
        drop(root);
        let (_s, px) = draw(&doc, 10, 10);
        assert_eq!(at(&px, 10, 5, 5), [255, 0, 0, 255]);
    }

    #[test]
    fn synthesized_viewbox_and_current_color_use() {
        let doc = SvgDocument::new(
            &node(
                "svg",
                &[("width", "10"), ("height", "10"), ("color", "red")],
                vec![
                    node("defs", &[], vec![node("rect", &[("id", "r"), ("width", "10"), ("height", "5"), ("fill", "currentColor")], vec![])]),
                    node("use", &[("href", "#r"), ("y", "5")], vec![]),
                ],
            ),
            &color,
        )
        .unwrap();
        let (_s, px) = draw(&doc, 20, 20);
        assert_eq!(at(&px, 20, 5, 5)[3], 0);
        assert_eq!(at(&px, 20, 5, 15), [255, 0, 0, 255]);
    }

    #[test]
    fn inline_inherits_context_without_synthesized_viewbox() {
        // Встроенный `<svg width=10 height=10>` в поле 20×20: без `viewBox` единицы — px поля,
        // `fill` корня — из контекста (`fill: currentColor` с `color: red` у элемента).
        let root = node("svg", &[("width", "10"), ("height", "10")], vec![node("rect", &[("width", "10"), ("height", "10")], vec![])]);
        let context = [("color".to_owned(), "red".to_owned()), ("fill".to_owned(), "currentColor".to_owned())];
        let doc = SvgDocument::inline(&root, &color, &context).unwrap();
        let (_s, px) = draw(&doc, 20, 20);
        assert_eq!(at(&px, 20, 5, 5), [255, 0, 0, 255]);
        assert_eq!(at(&px, 20, 15, 15)[3], 0);
        // Атрибут корня перекрывает унаследованное.
        let root = node("svg", &[("fill", "#fff")], vec![node("rect", &[("width", "10"), ("height", "10")], vec![])]);
        let doc = SvgDocument::inline(&root, &color, &context).unwrap();
        let (_s, px) = draw(&doc, 20, 20);
        assert_eq!(at(&px, 20, 5, 5), [255, 255, 255, 255]);
    }
}
