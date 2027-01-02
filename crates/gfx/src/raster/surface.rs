// Copyright 2014 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78: components/viz/service/display/software_renderer.cc
// (`DoDrawQuad`, `DrawRenderPassQuad`), cc/trees/property_tree.cc (`UpdateSurfaceContentsScale`),
// cc/trees/draw_property_utils.cc (`PixelAlignmentOffset`).

//! Поверхность плоскости 3D-сцены (`Item::PushSurface`): содержимое растрируется без матрицы, готовые
//! пиксели ложатся под матрицей с билинейной выборкой, сглажен только край прямоугольника.

use skia_safe as sk;
use sk::{Contains, FilterMode, Paint, RoundOut, SamplingOptions, TileMode};

use super::transform::Exact;
use super::{Item, Map, RasterError, Rect, surface_info, transform};
use crate::filter::Blend;

/// Наибольшая площадь поверхности; больше — содержимое рисуется прямо под матрицей.
const MAX_AREA: i64 = 1 << 24;

/// Сторона, которую слой под перспективой занимает целиком; длиннее — растрируется с шагом `TILE` от начала
/// слоя ([`cut`]). Это плитка съёмок Chrome с ключами `ONE_TILE` (`page/tests/it/border_radius_capture.py`), а не
/// обычная: без ключей у программного растра она 256, и дальние линии (`TILE_ROUNDING` в
/// `page/tests/it/text_decoration.rs`) при ней не снимались.
const TILE: i32 = 4096;

/// Плоскость сцены; координаты — CSS-пиксели страницы.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surface {
    /// Матрица, как у `Item::PushTransform`.
    pub matrix: [f64; 9],
    /// Масштаб матрицы 4×4 по осям (`gfx::ComputeTransform2dScaleComponents`) и состоит ли она из одних
    /// масштаба и переноса (`gfx::Transform::IsScaleOrTranslation`): по сплющенной `matrix` этого не
    /// видно. `None` — с перспективой, поверхность в масштабе страницы.
    pub scale: Option<(f32, f32, bool)>,
    /// Начало сетки пикселей поверхности.
    pub origin: (f32, f32),
    /// Область содержимого (`content_rect`).
    pub rect: Rect,
    /// Докуда могут выйти знаки текста: непрозрачные пиксели за `rect` расширяют область.
    pub reach: Rect,
    /// Слой cc, а не поверхность: у его плиток нет прозрачного запаса за краем, а под перспективой
    /// масштаб выбирается по матрице ([`layer_scale`]).
    pub layer: bool,
}

/// Область группы вокруг 3D-сцены: заранее не считается, берётся вся видимая.
const EVERYWHERE: Rect = Rect { x: -1e6, y: -1e6, width: 2e6, height: 2e6 };

impl Surface {
    /// Поверхность группы непрозрачности или смешивания вокруг 3D-сцены: команда группы — сразу за ней.
    pub fn group() -> Surface {
        let matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        Surface { matrix, scale: Some((1.0, 1.0, true)), origin: (0.0, 0.0), rect: EVERYWHERE, reach: EVERYWHERE, layer: false }
    }

    /// Поверхность группы, а не плоскости.
    pub(super) fn is_group(&self) -> bool {
        self.rect == EVERYWHERE
    }
}

/// Открытая поверхность: в неё рисуются команды до парного `PopSurface`.
pub(super) struct Open {
    surface: sk::Surface,
    of: Surface,
    map: Map,
    /// Из пикселей поверхности от угла `whole` в пиксели холста.
    ctm: sk::Matrix,
    /// Плоскость ложится масштабом и целым переносом (`IsScaleAndIntegerTranslate`).
    moved: bool,
    /// Пикселей поверхности в CSS-пикселе.
    k: (f32, f32),
    /// Сдвиг содержимого внутри поверхности, пиксели ([`alignment`]).
    shift: (f32, f32),
    /// Область содержимого и вся поверхность, пиксели от `origin`.
    rect: sk::IRect,
    whole: sk::IRect,
    /// Картинка — итог фильтра точно по его области (`SoftwareRenderer::ApplyImageFilter`,
    /// software_renderer.cc:961), без округления до 64 пикселей.
    filtered: bool,
}

/// Как плоскость ложится на холст.
#[derive(Default)]
pub(super) struct Group {
    pub opacity: Option<f32>,
    pub blend: Option<Blend>,
}

/// Поверхность такого размера заводится.
pub fn fits(area: sk::IRect) -> bool {
    area.width_64().saturating_mul(area.height_64()) <= MAX_AREA
}

impl Open {
    /// `None` — поверхность не нужна или невозможна: содержимое рисуется прямо под матрицей.
    /// `base` — матрица холста, `screen` — из пикселей холста в пиксели экрана; `None` — неизвестна.
    pub fn new(canvas: &sk::Canvas, base: &Exact, screen: Option<&sk::Matrix>, map: Map, s: &Surface) -> Option<Open> {
        let mut of = *s;
        if s.is_group() {
            // Сетка группы — пиксели холста.
            of.origin = (map.x, map.y);
        }
        let s = &of;
        let outer = canvas.local_to_device_as_3x3();
        let k = match s.scale {
            Some((x, y, _)) if !outer.has_perspective() => {
                let length = |a: f32, b: f32| f64::from(a).hypot(f64::from(b)) as f32;
                let (ox, oy) = (length(outer.scale_x(), outer.skew_y()), length(outer.skew_x(), outer.scale_y()));
                (near(x * ox) * map.s, near(y * oy) * map.s)
            }
            None if s.layer && !outer.has_perspective() => {
                let k = layer_scale(&place(base, map, s, (map.s, map.s)), map, s) * map.s;
                (k, k)
            }
            _ => (map.s, map.s),
        };
        if !(k.0.is_normal() && k.1.is_normal()) {
            return None;
        }
        let mut total = place(base, map, s, k);
        let shift = screen.filter(|_| s.scale.is_some_and(|(.., straight)| straight));
        let shift = shift.and_then(|m| alignment(&transform::mul(&transform::exact(m), &total), &total)).unwrap_or_default();
        total = transform::mul(&total, &[1.0, 0.0, -f64::from(shift.0), 0.0, 1.0, -f64::from(shift.1), 0.0, 0.0, 1.0]);
        let pixels = |r: Rect| {
            let (x, y) = ((r.x - s.origin.0) * k.0 + shift.0, (r.y - s.origin.1) * k.1 + shift.1);
            sk::Rect::from_xywh(x, y, r.width * k.0, r.height * k.1).round_out()
        };
        let rect = pixels(s.rect);
        let mut whole = sk::IRect::join(&rect, &pixels(s.reach));
        if transform::singular(&s.matrix) {
            return None;
        }
        let ctm = transform::rounded(&total);
        ctm.invert().filter(|_| ctm.is_finite())?;
        canvas.save();
        canvas.set_matrix(&ctm.into());
        let visible: Option<sk::IRect> = if fits(whole) {
            canvas.local_clip_bounds().map(|v| v.with_outset((2.0, 2.0)).round_out())
        } else {
            canvas.device_clip_bounds().and_then(|c| seen(&total, c))
        };
        canvas.restore();
        // Группе в повёрнутом предке нужен её настоящий край; без него она остаётся слоем Skia.
        if s.is_group() && !integer_move(&ctm) {
            return None;
        }
        // Под перспективой область режется, только если велика: cc и тогда растрирует одни видимые плитки
        // (`MathUtil::ProjectEnclosingClippedRect`).
        if !ctm.has_perspective() {
            whole = sk::IRect::intersect(&whole, &visible?)?;
        } else if !fits(whole)
            && let Some(visible) = visible
        {
            whole = cut(whole, visible)?;
        }
        if whole.is_empty() || !fits(whole) {
            return None;
        }
        // Справа и снизу — по прозрачному пикселю для выборки за краем (`draw`).
        let surface = sk::surfaces::raster(&surface_info(whole.width() + 1, whole.height() + 1), None, None)?;
        Some(Open { surface, of, map, ctm: corner(&total, whole), moved: integer_move(&ctm), k, shift, rect, whole, filtered: false })
    }

    /// Поверхность группы фильтра без своей матрицы в масштабе страницы; `area` — пиксели от начала `map`.
    pub fn flat(base: &Exact, map: Map, area: sk::IRect) -> Option<Open> {
        if area.is_empty() || !fits(area) {
            return None;
        }
        let of = Surface { origin: (map.x, map.y), scale: None, ..Surface::group() };
        let surface = sk::surfaces::raster(&surface_info(area.width() + 1, area.height() + 1), None, None)?;
        Some(Open { surface, of, map, ctm: corner(base, area), moved: false, k: (map.s, map.s), shift: (0.0, 0.0), rect: area, whole: area, filtered: true })
    }

    /// Матрица пикселей поверхности на холсте, где она ляжет.
    pub fn to(&self) -> sk::Matrix {
        self.ctm
    }

    /// Холст поверхности, перевод координат команд на нём и есть ли на нём масштаб или сдвиг.
    pub fn canvas(&mut self) -> (&sk::Canvas, Map, bool) {
        let (map, s) = (self.map, self.of);
        let scaled = self.k != (map.s, map.s) || self.shift != (0.0, 0.0);
        let canvas = self.surface.canvas();
        canvas.clip_irect(sk::IRect::from_wh(self.whole.width(), self.whole.height()), sk::ClipOp::Intersect);
        if !scaled {
            let at = |origin: f32, start: i32| (f64::from(origin) + f64::from(start) / f64::from(map.s)) as f32;
            return (canvas, Map { x: at(s.origin.0, self.whole.left), y: at(s.origin.1, self.whole.top), s: map.s }, false);
        }
        // Сетка целых пикселей команд — от начала поверхности, до масштаба.
        canvas.translate((self.shift.0 - self.whole.left as f32, self.shift.1 - self.whole.top as f32));
        canvas.scale((self.k.0 / map.s, self.k.1 / map.s));
        (canvas, Map { x: s.origin.0, y: s.origin.1, s: map.s }, true)
    }

    /// Заливка во всю область — в целых пикселях поверхности: слой одного цвета cc кладёт
    /// прямоугольником цвета, у непрозрачного края залиты цветом фона
    /// (`RasterSource::ClearForOpaqueRaster`, raster_source.cc:44). У сдвинутого содержимого край сглажен.
    pub fn flood(&mut self, items: &mut std::slice::Iter<'_, Item<'_>>) {
        let [Item::Fill { rect: f, color }, rest @ ..] = items.as_slice() else { return };
        let alone = matches!(rest.first(), Some(Item::PopSurface | Item::PopOpacity | Item::PopBlend));
        if self.shift != (0.0, 0.0) || *f != self.of.rect || !(color.a == 255 || alone) {
            return;
        }
        let area = self.rect.with_offset((-self.whole.left, -self.whole.top));
        let canvas = self.surface.canvas();
        canvas.save();
        canvas.clip_irect(sk::IRect::from_wh(self.whole.width(), self.whole.height()), sk::ClipOp::Intersect);
        canvas.clip_irect(area, sk::ClipOp::Intersect);
        canvas.clear(super::sk_color(*color));
        canvas.restore();
        items.next();
    }

    /// Непрозрачный цвет области `rect` поверхности, если он один: такую плитку cc не растрирует, а отдаёт
    /// прямоугольником (`TileManager::AssignGpuMemoryToTiles`, tile_manager.cc:950;
    /// `SoftwareRenderer::DrawSolidColorQuad`, software_renderer.cc:513).
    fn solid(&mut self, rect: sk::IRect) -> Option<sk::Color> {
        let pixels = self.surface.peek_pixels()?;
        let rows = usize::try_from(rect.top).ok()?..usize::try_from(rect.bottom).ok()?;
        let columns = usize::try_from(rect.left).ok()? * 4..usize::try_from(rect.right).ok()? * 4;
        let (bytes, step) = (pixels.bytes()?, pixels.row_bytes());
        let first = bytes.get(rows.start * step + columns.start..)?.first_chunk::<4>()?;
        let same = |y: usize| bytes[y * step..][columns.clone()].as_chunks::<4>().0.iter().all(|p| p == first);
        (first[3] == 255 && rows.into_iter().all(same)).then(|| pixels.get_color((rect.left, rect.top)))
    }

    /// Кладёт поверхность на `canvas`.
    pub fn draw(mut self, canvas: &sk::Canvas, group: &Group, smooth: bool) -> Result<(), RasterError> {
        let mut rect = self.rect;
        if !self.rect.contains(self.whole)
            && let Some(ink) = self.ink()
        {
            rect = sk::IRect::join(&rect, &ink);
        }
        let Some(rect) = sk::IRect::intersect(&rect, &self.whole) else { return Ok(()) };
        // Альфа поверхности уже целая из 255 (software_renderer.cc:395).
        let alpha = (group.opacity.unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u8;
        let (ctm, moved) = (self.ctm, self.moved);
        canvas.save();
        canvas.set_matrix(&ctm.into());
        // Сжатая поверхность и при целом переносе идёт через выборку шейдера.
        let unit = |k: f32| (k - 1.0).abs() <= 1.0 / 4096.0;
        let plain = moved && unit(ctm.scale_x()) && unit(ctm.scale_y()) && group.blend.is_none();
        if plain && alpha < 255 {
            self.fade(alpha);
        }
        let rect = rect.with_offset((-self.whole.left, -self.whole.top));
        let mut part = rect;
        if !plain && !self.filtered && !self.of.layer {
            // Картинка поверхности viz округлена до 64 пикселей вверх, лишнее прозрачно: билинейная
            // выборка справа и снизу захватывает его, край повторяется только у кратных 64
            // (`DirectRenderer::CalculateTextureSizeForRenderPass`, direct_renderer.cc:1178).
            part.right += i32::from(rect.width() % 64 != 0);
            part.bottom += i32::from(rect.height() % 64 != 0);
        }
        if self.of.layer
            && !plain
            && group.blend.is_none()
            && let Some(color) = self.solid(rect)
        {
            let mut p = Paint::default();
            p.set_color(color);
            p.set_anti_alias(!moved);
            p.set_alpha(alpha);
            canvas.draw_rect(sk::Rect::from(rect), &p);
            canvas.restore();
            return Ok(());
        }
        let image = self.surface.image_snapshot_with_bounds(part).ok_or(RasterError::Surface)?;
        if plain {
            // Спрайтовый блиттер сводит той же `SkBlitRow::Proc32`, что шейдерный Chrome
            // (`SkARGB32_Shader_Blitter`, сборка с `SK_ENABLE_LEGACY_SHADERCONTEXT`, skia/BUILD.gn:71).
            canvas.draw_image(&image, (rect.left, rect.top), None);
            canvas.restore();
            return Ok(());
        }
        let filter = if moved && !smooth { FilterMode::Nearest } else { FilterMode::Linear };
        let at = sk::Matrix::translate((rect.left as f32, rect.top as f32));
        let shader = image
            .to_shader((TileMode::Clamp, TileMode::Clamp), SamplingOptions::from(filter), &at)
            .ok_or(RasterError::Surface)?;
        let mut p = Paint::default();
        p.set_shader(shader);
        p.set_anti_alias(!moved);
        p.set_alpha(alpha);
        if let Some(blend) = group.blend {
            p.set_blend_mode(blend.0);
        }
        canvas.draw_rect(sk::Rect::from(rect), &p);
        canvas.restore();
        Ok(())
    }

    /// Умножает пиксели на альфу, как выборка шейдера (`SkAlphaMulQ`, SkBitmapProcState.cpp).
    fn fade(&mut self, alpha: u8) {
        let scale = u16::from(alpha) + 1;
        if let Some(mut pixels) = self.surface.peek_pixels() {
            for v in pixels.bytes_mut().into_iter().flatten() {
                *v = ((u16::from(*v) * scale) >> 8) as u8;
            }
        }
    }

    /// Область непрозрачных пикселей.
    fn ink(&mut self) -> Option<sk::IRect> {
        let (left, top) = (self.whole.left, self.whole.top);
        let pixels = self.surface.peek_pixels()?;
        let (row, bytes) = (pixels.row_bytes(), pixels.bytes()?);
        let width = self.whole.width() as usize * 4;
        let mut ink: Option<sk::IRect> = None;
        for (y, line) in bytes.chunks(row).enumerate() {
            let line = line.get(..width).unwrap_or(line).as_chunks::<4>().0;
            let Some(first) = line.iter().position(|p| p[3] != 0) else { continue };
            let last = line.iter().rposition(|p| p[3] != 0).unwrap_or(first);
            let r = sk::IRect::new(left + first as i32, top + y as i32, left + last as i32 + 1, top + y as i32 + 1);
            ink = Some(ink.map_or(r, |i| sk::IRect::join(&i, &r)));
        }
        ink
    }
}

/// Группа непрозрачности или смешивания сразу внутри плоскости и до самого её конца: у листа сцены это
/// та же поверхность, и альфа действует при её выводе. Команда группы снимается, её конец — `items`
/// до него.
pub(super) fn group(items: &mut std::slice::Iter<'_, Item<'_>>) -> Group {
    let all = items.as_slice();
    let group = match all.first() {
        Some(Item::PushOpacity(a)) => Group { opacity: Some(*a), blend: None },
        Some(Item::PushBlend(blend, a)) => Group { opacity: Some(*a), blend: Some(*blend) },
        _ => return Group::default(),
    };
    if !matches!(all.get(end(&all[1..]) + 2), Some(Item::PopSurface)) {
        return Group::default();
    }
    items.next();
    group
}

/// Номер команды, закрывающей группу, внутри которой начинается `items`.
pub(super) fn end(items: &[Item<'_>]) -> usize {
    let mut depth = 0usize;
    for (i, item) in items.iter().enumerate() {
        match item {
            Item::PushClip(_)
            | Item::PushClipContour(_)
            | Item::PushClipInner(_)
            | Item::PushClipPolygon(_)
            | Item::PushOpacity(_)
            | Item::PushBlend(..)
            | Item::PushFilter(_)
            | Item::PushTransform(..)
            | Item::PushSurface(_)
            | Item::PushMask => depth += 1,
            Item::PopClip
            | Item::PopOpacity
            | Item::PopBlend
            | Item::PopFilter
            | Item::PopTransform
            | Item::PopSurface
            | Item::PopMask => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return i,
            },
            _ => {}
        }
    }
    items.len()
}

/// Есть ли в списке поверхность или слой, которые viz кладёт с билинейной выборкой: после неё так кладутся и
/// остальные — `SoftwareRenderer::current_sampling_` не сбрасывается ни между квадами, ни между
/// кадрами (software_renderer.cc:381).
pub(super) fn smooth(items: &[Item<'_>], map: Map) -> bool {
    items.iter().any(|item| {
        let s = match item {
            Item::PushSurface(s) => s,
            // Преобразование с перспективой — всегда свой слой cc.
            Item::PushTransform(m, _) => return m[6] != 0.0 || m[7] != 0.0,
            _ => return false,
        };
        let [a, b, c, d, e, f, g, h, i] = s.matrix;
        // Место начала поверхности на холсте.
        let (x, y) = (f64::from(s.origin.0), f64::from(s.origin.1));
        let at = |v: f64, from: f32| ((v - f64::from(from)) * f64::from(map.s)) as f32;
        let whole = |v: f32| (v - v.round()).abs() <= 1.0 / 4096.0;
        !s.is_group()
            && !([b, d, g, h] == [0.0; 4]
                && whole(at((a * x + c) / i, map.x))
                && whole(at((e * y + f) / i, map.y)))
    })
}

/// Матрица холста — из пикселей поверхности (от её `origin`).
fn place(base: &Exact, map: Map, s: &Surface, k: (f32, f32)) -> Exact {
    let scale = f64::from(map.s);
    let at = |v: f32, start: f32| (f64::from(v) - f64::from(start)) * scale;
    let unit = |k: f32| if k == map.s { 1.0 } else { scale / f64::from(k) };
    let from = [unit(k.0), 0.0, at(s.origin.0, map.x), 0.0, unit(k.1), at(s.origin.1, map.y), 0.0, 0.0, 1.0];
    transform::mul(&transform::mul(base, &transform::device(map, map, &s.matrix)), &from)
}

/// Пиксели большой поверхности, видимые в `clip` холста, с запасом; `m` — из первых во вторые. Считается в
/// `f64`: далеко от начала слоя шаг `f32` больше пикселя. `None` — часть `clip` за линией схода плоскости.
fn seen(m: &Exact, clip: sk::IRect) -> Option<sk::IRect> {
    let back = transform::inverse(m)?;
    let c = clip.with_outset((1, 1));
    let (mut from, mut to) = ([f64::MAX; 2], [f64::MIN; 2]);
    for (x, y) in [(c.left, c.top), (c.right, c.top), (c.right, c.bottom), (c.left, c.bottom)] {
        let [px, py, w] = [0, 3, 6].map(|r| back[r] * f64::from(x) + back[r + 1] * f64::from(y) + back[r + 2]);
        if w <= 0.0 {
            return None;
        }
        for (i, v) in [px / w, py / w].into_iter().enumerate() {
            (from[i], to[i]) = (from[i].min(v), to[i].max(v));
        }
    }
    let ([left, top], [right, bottom]) = (from.map(|v| (v - 2.0).floor() as i32), to.map(|v| (v + 2.0).ceil() as i32));
    Some(sk::IRect::new(left, top, right, bottom))
}

/// Растрируемая часть большого слоя `whole`. Её угол — на сетке от начала слоя, как у плиток cc
/// (`TilingData::TileBounds`), а не на краю видимого: от угла зависит округление матрицы до `f32` ([`corner`]),
/// и картинка не должна меняться от того, как далеко слой тянется вправо и вниз. Сетка не держится, когда часть
/// от её угла не влезает в [`MAX_AREA`]: тогда растрируется одно видимое, и угол — его край.
fn cut(whole: sk::IRect, visible: sk::IRect) -> Option<sk::IRect> {
    let seen = sk::IRect::intersect(&whole, &visible)?;
    let side = |from: i32, to: i32, start: i32, end: i32| {
        if to.saturating_sub(from) <= TILE { (from, to) } else { (start - start.saturating_sub(from) % TILE, end) }
    };
    let (left, right) = side(whole.left, whole.right, seen.left, seen.right);
    let (top, bottom) = side(whole.top, whole.bottom, seen.top, seen.bottom);
    let part = sk::IRect::new(left, top, right, bottom);
    Some(if fits(part) { part } else { seen })
}

/// Масштаб слоя под перспективой (`LayerImpl::GetIdealContentsScale`, layer_impl.cc:1006): больший
/// размер образа пикселя в начале слоя (`gfx::ComputeApproximateMaxScale`, transform_util.cc:181),
/// целый, не меньше единицы и не больше, чем покрывают пять плиток по 256 пикселей. `m` — из пикселей
/// слоя в пиксели холста.
fn layer_scale(m: &Exact, map: Map, s: &Surface) -> f32 {
    const TILES: f32 = (256.0 - 2.0) * 5.0;
    let px = |v: f32| v * map.s;
    let (x, y) = (f64::from(px(s.rect.x - s.origin.0)), f64::from(px(s.rect.y - s.origin.1)));
    let at = |x: f64, y: f64| {
        let w = m[6] * x + m[7] * y + m[8];
        ((m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w)
    };
    let corners = [at(x, y), at(x + 1.0, y), at(x, y + 1.0), at(x + 1.0, y + 1.0)];
    let size = |axis: fn(&(f64, f64)) -> f64| {
        let v = corners.iter().map(axis);
        v.clone().fold(f64::MIN, f64::max) - v.fold(f64::MAX, f64::min)
    };
    let scale = size(|p| p.0).max(size(|p| p.1)) as f32;
    let cap = (TILES / px(s.rect.width)).min(TILES / px(s.rect.height));
    // У точки схода размер бесконечен или не число: остаётся предел.
    scale.min(cap).round().max(1.0)
}

/// `PixelAlignmentOffset` (draw_property_utils.cc:1822): поверхность, лежащая масштабом и переносом,
/// ставится на целые пиксели, а доля переноса уходит в её содержимое. `screen` и `target` — матрицы
/// поверхности до экрана и до холста; `None` — доли нет или она у них разная.
fn alignment(screen: &Exact, target: &Exact) -> Option<(f32, f32)> {
    let flat = |m: &Exact| [m[1], m[3], m[6], m[7], m[8]] == [0.0, 0.0, 0.0, 0.0, 1.0];
    if !flat(screen) || !flat(target) {
        return None;
    }
    let part = |m: &Exact, i: usize| m[i] as f32;
    // Не больше 0,001 пикселя ошибки на 10 000 пикселей.
    if [0, 4].iter().any(|&i| (part(screen, i) - part(target, i)).abs() > 0.001 / 10_000.0) {
        return None;
    }
    let below = |v: f32| v - v.floor();
    let of = |m: &Exact| (below(part(m, 2)), below(part(m, 5)));
    let (s, t) = (of(screen), of(target));
    if (s.0 - t.0).abs() > 0.001 || (s.1 - t.1).abs() > 0.001 {
        return None;
    }
    let real = |v: f32| (v - v.round()).abs() > 1.0 / 4096.0;
    let shift = (if real(s.0) { s.0 } else { 0.0 }, if real(s.1) { s.1 } else { 0.0 });
    (shift != (0.0, 0.0)).then_some(shift)
}

/// `total` от угла `whole`. Перевод на угол входит в матрицу до округления: под перспективой он,
/// прибавленный в `f32`, сдвигает выборку.
fn corner(total: &Exact, whole: sk::IRect) -> sk::Matrix {
    transform::rounded(&transform::mul(total, &[1.0, 0.0, f64::from(whole.left), 0.0, 1.0, f64::from(whole.top), 0.0, 0.0, 1.0]))
}

/// `IsScaleAndIntegerTranslate`: выборка без сглаживания.
fn integer_move(m: &sk::Matrix) -> bool {
    let whole = |v: f32| (v - v.round()).abs() <= 1.0 / 4096.0;
    m.is_scale_translate() && whole(m.translate_x()) && whole(m.translate_y())
}

/// Длина столбца матрицы поворота — единица и после округления.
fn near(k: f32) -> f32 {
    if (k - 1.0).abs() < 1e-5 { 1.0 } else { k }
}
