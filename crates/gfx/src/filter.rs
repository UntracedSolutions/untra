// Copyright 2012 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78:
//   cc/paint/render_surface_filters.cc (матрицы функций, `BuildImageFilter`)
//   third_party/blink/renderer/core/paint/filter_effect_builder.cc (`BuildFilterOperations`:
//     округление сдвига тени)

//! Функции CSS `filter` и режимы `mix-blend-mode` для слоёв растра.

use skia_safe as sk;
use sk::{ImageFilter, color_filters, image_filters};

use crate::raster::Rgba;

/// Функция `filter`: доли, угол в градусах, длины в CSS px. Доли у `grayscale`, `sepia`, `invert`
/// и `opacity` — в `0..=1`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FilterOp {
    Grayscale(f32),
    Sepia(f32),
    Saturate(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Brightness(f32),
    Contrast(f32),
    Blur(f32),
    DropShadow { offset: (f32, f32), blur: f32, color: Rgba },
}

/// Режим `mix-blend-mode`, кроме `normal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Blend(pub(crate) sk::BlendMode);

impl Blend {
    /// `None` — `normal` или не режим.
    pub fn from_css(name: &str) -> Option<Blend> {
        if name == "plus-lighter" {
            return Some(Blend(sk::BlendMode::Plus));
        }
        crate::canvas::blend_mode(name).map(Blend)
    }
}

/// Строка матрицы цвета: коэффициенты r, g, b, альфы и слагаемое.
type Row = [f32; 5];

const ALPHA: Row = [0.0, 0.0, 0.0, 1.0, 0.0];

fn matrix([r, g, b]: [[f32; 3]; 3]) -> [Row; 4] {
    [[r[0], r[1], r[2], 0.0, 0.0], [g[0], g[1], g[2], 0.0, 0.0], [b[0], b[1], b[2], 0.0, 0.0], ALPHA]
}

/// Каналы цвета `v·slope + add`.
fn linear(slope: f32, add: f32) -> [Row; 4] {
    [[slope, 0.0, 0.0, 0.0, add], [0.0, slope, 0.0, 0.0, add], [0.0, 0.0, slope, 0.0, add], ALPHA]
}

/// Строка, у которой третий коэффициент дополняет первые два до единицы.
fn unit(r: f32, g: f32) -> [f32; 3] {
    [r, g, 1.0 - (r + g)]
}

fn grayscale(a: f32) -> [Row; 4] {
    matrix([
        unit(0.2126 + 0.7874 * a, 0.7152 - 0.7152 * a),
        unit(0.2126 - 0.2126 * a, 0.7152 + 0.2848 * a),
        unit(0.2126 - 0.2126 * a, 0.7152 - 0.7152 * a),
    ])
}

fn sepia(a: f32) -> [Row; 4] {
    matrix([
        [0.393 + 0.607 * a, 0.769 - 0.769 * a, 0.189 - 0.189 * a],
        [0.349 - 0.349 * a, 0.686 + 0.314 * a, 0.168 - 0.168 * a],
        [0.272 - 0.272 * a, 0.534 - 0.534 * a, 0.131 + 0.869 * a],
    ])
}

fn saturate(a: f32) -> [Row; 4] {
    matrix([
        unit(0.213 + 0.787 * a, 0.715 - 0.715 * a),
        unit(0.213 - 0.213 * a, 0.715 + 0.285 * a),
        unit(0.213 - 0.213 * a, 0.715 - 0.715 * a),
    ])
}

fn hue_rotate(degrees: f32) -> [Row; 4] {
    let (s, c) = degrees.to_radians().sin_cos();
    matrix([
        [0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928],
        [0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283],
        [0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072],
    ])
}

/// Размер слоя фильтра в пикселях устройства без учёта полей размытия. Skia держит содержимое и
/// тень одним слоем: сдвиг тени его растит, а без слоя пропала бы вся группа вместе с содержимым.
#[derive(Clone, Copy)]
pub(crate) struct Layer(f32, f32);

impl Layer {
    pub(crate) fn new(size: sk::ISize) -> Layer {
        Layer(size.width as f32, size.height as f32)
    }

    /// Растит слой на сдвиг `by`; `false` — слой не поместился бы в `i32::MAX` байт, размер прежний.
    fn grow(&mut self, by: sk::Vector) -> bool {
        let (w, h) = (self.0 + by.x.abs(), self.1 + by.y.abs());
        let fits = w * h * 4.0 <= i32::MAX as f32;
        if fits {
            *self = Layer(w, h);
        }
        fits
    }
}

/// Цепочка `ops` фильтром Skia (`RenderSurfaceFilters::BuildImageFilter`); `scale` — пикселей
/// устройства в CSS px. Сдвиг тени — целые пиксели вниз (`ToFlooredVector2d`).
/// Матрица с бесконечностью или NaN функцию выключает, цепочка до неё остаётся (Skia
/// `SkColorFilters::Matrix` — null, `SkImageFilters::ColorFilter` без фильтра — его вход).
/// Тень, с которой слой `layer` не создать, не рисуется; `ctm` — матрица холста.
pub(crate) fn image_filter(ops: &[FilterOp], scale: f32, ctm: &sk::Matrix, layer: &mut Layer) -> Option<ImageFilter> {
    ops.iter().fold(None, |input, op| {
        let m = match *op {
            FilterOp::Blur(sigma) => {
                return image_filters::blur((sigma * scale, sigma * scale), sk::TileMode::Decal, input, None);
            }
            FilterOp::DropShadow { offset: (x, y), blur, color } => {
                let offset = ((x * scale).floor(), (y * scale).floor());
                let sigma = (blur * scale, blur * scale);
                // Поле тени — три отклонения (cc `FilterOperation::MapRect`); бесконечное оставляет
                // группу без области, и она не рисуется вся.
                if !(3.0 * sigma.0).is_finite() {
                    return Some(image_filters::empty());
                }
                if !layer.grow(ctm.map_vector(offset)) {
                    return input;
                }
                let color = sk::Color::from_argb(color.a, color.r, color.g, color.b);
                return image_filters::drop_shadow(offset, sigma, color, None, input, None);
            }
            FilterOp::Grayscale(a) => grayscale(1.0 - a),
            FilterOp::Sepia(a) => sepia(1.0 - a),
            FilterOp::Saturate(a) => saturate(a),
            FilterOp::HueRotate(a) => hue_rotate(a),
            FilterOp::Invert(a) => linear(1.0 - 2.0 * a, a),
            FilterOp::Opacity(a) => {
                let mut m = linear(1.0, 0.0);
                m[3][3] = a;
                m
            }
            FilterOp::Brightness(a) => linear(a, 0.0),
            FilterOp::Contrast(a) => linear(a, -0.5 * a + 0.5),
        };
        let mut rows = [0.0; 20];
        rows.copy_from_slice(m.as_flattened());
        if !rows.iter().all(|v| v.is_finite()) {
            return input;
        }
        image_filters::color_filter(color_filters::matrix_row_major(&rows, None), input, None)
    })
}
