// Copyright 2024 Google LLC (ShaderInfo.cpp)
// Copyright 2023 Google LLC (DitherUtils.cpp)
// Copyright 2022 Google LLC (PaintParams.cpp)
// Copyright 2015 Google Inc. (Blend.cpp)
// Copyright (c) 2011 Google Inc. All rights reserved. (LICENSE Skia; sksl_gpu.sksl, sksl_graphite_frag.sksl)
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
// Перенесено из Skia fef60e46: src/gpu/Blend.cpp, src/gpu/graphite (ShaderInfo.cpp, PaintParams.cpp),
// src/sksl/sksl_gpu.sksl, sksl_graphite_frag.sksl, src/gpu/DitherUtils.cpp.

//! Математика растра canvas Chrome 157 с ускорением (Skia Graphite на Dawn/D3D11, ADR 112):
//! смешивание и покрытие во float32 с одним округлением в 8 бит на запись — как шейдер и
//! аппаратное смешивание, а не lowp-конвейер Skia CPU. Ссылки — на исходники Skia 0.157
//! (`skia-bindings`, путь от корня `skia/`).

/// Правила арифметики GPU класса, не общие для всех Graphite (`gpu_class` профиля, ADR 112):
/// у каждого класса измерены свои; по умолчанию все выключены (общий путь Graphite).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GraphiteRules {
    /// Запись float в UNORM8 отбрасывает до 12 двоичных разрядов (`f_to_unorm`).
    pub unorm_write_truncate_12: bool,
    /// Выходы шейдера входят в смешивание уже UNORM8 (`blend`).
    pub blend_input_unorm8: bool,
    /// Дробная часть адреса линейной выборки текстуры — 8 бит (`analytic::sample_linear`).
    pub filter_fraction_8bit: bool,
    /// Чтение пикселей — unpremul шейдером Graphite с делением NVIDIA (`readback_unpremul`); без
    /// правила — CPU-unpremul Skia (деление карты не измерено: у AMD IEEE-деление расходится сильнее).
    pub readback_rcp_down_1ulp: bool,
    /// Пути и обводки — MSAA 4x (`PathRendererStrategy::kTessellation`) с resolve NVIDIA
    /// `(Σ+1)>>2` (`msaa_resolve`); без правила — растр AA Skia (resolve карты не измерен).
    pub msaa_resolve_half_down: bool,
}

/// Цвет с премультипликацией, 0..=1.
pub(crate) type C4 = [f32; 4];

/// Байт текстуры RGBA8 UNORM как float (точное `b / 255`).
pub(crate) fn unorm_to_f(b: u8) -> f32 {
    f32::from(b) / 255.0
}

/// Запись float в UNORM8 (D3D11 FLOAT -> UNORM, допуск спецификации 0.6 ULP): насыщение до
/// 0..=1 и округление к ближайшему. С `unorm_write_truncate_12` (так пишет NVIDIA: микросцена
/// lin_grad, градиент + дизеринг, 6000 пикселей, сходится целиком только при отбрасывании до
/// 1/4096; округление сразу к 1/255 расходится на 366 пикселях) сначала отбрасывает до 12 разрядов.
pub(crate) fn f_to_unorm(v: f32, r: GraphiteRules) -> u8 {
    // NaN -> 0, как у D3D11
    let v = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
    if !r.unorm_write_truncate_12 {
        return (v * 255.0 + 0.5) as u8;
    }
    let q = (v * 4096.0) as u32;
    ((q * 255 + 2048) >> 12) as u8
}

/// Unpremul чтения пикселей ≥ 64×64 (`Context::asyncReadPixels`, src/gpu/graphite/Context.cpp:450-470:
/// `CopyAsDraw` в RGBA8 без премультипликации): `unpremul` шейдера
/// (src/sksl/sksl_shared.sksl:259, `rgb / max(a, 0.0001)`) над текселями UNORM8 и запись в UNORM8.
/// Деление NVIDIA (`readback_rcp_down_1ulp`) — `p * rcp(a)` во float32 на 1 ULP ниже: так сходятся все
/// пиксели 0 < A < 128 шестнадцати эталонов nvidia-graphite (216780 каналов), кроме 29; IEEE-деление
/// расходится в 14907. Альфа не меняется.
pub(crate) fn readback_unpremul(px: [u8; 4], r: GraphiteRules) -> [u8; 4] {
    let inv = 1.0 / unorm_to_f(px[3]).max(0.0001);
    let ch = |p: u8| {
        let v = unorm_to_f(p) * inv;
        let v = if v > 0.0 { f32::from_bits(v.to_bits() - 1) } else { v };
        f_to_unorm(v, r)
    };
    [ch(px[0]), ch(px[1]), ch(px[2]), px[3]]
}

/// Resolve MSAA 4x одного канала UNORM8 по правилу NVIDIA (`msaa_resolve_half_down`): среднее
/// четырёх выборок, половина — вниз, `(Σ+1)>>2`. Эталон fpjs_geometry nvidia-graphite: край кольца
/// с 2 из 4 покрытых выборок по 255 — 127, с 1 и 3 — 64 и 191 (у AMD 2 из 4 — 128).
pub(crate) fn msaa_resolve(s: [u8; 4]) -> u8 {
    ((s.iter().map(|&v| u16::from(v)).sum::<u16>() + 1) >> 2) as u8
}

/// Значение после записи в UNORM8 и обратного чтения.
fn quantize(v: f32, r: GraphiteRules) -> f32 {
    unorm_to_f(f_to_unorm(v, r))
}

/// Режимы смешения в порядке `canvas::BLEND_MODES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    SrcOver,
    SrcIn,
    SrcOut,
    SrcATop,
    DstOver,
    DstIn,
    DstOut,
    DstATop,
    Plus,
    Src,
    Xor,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

pub(crate) const MODES: [Mode; 26] = [
    Mode::SrcOver, Mode::SrcIn, Mode::SrcOut, Mode::SrcATop, Mode::DstOver, Mode::DstIn, Mode::DstOut,
    Mode::DstATop, Mode::Plus, Mode::Src, Mode::Xor, Mode::Multiply, Mode::Screen, Mode::Overlay, Mode::Darken,
    Mode::Lighten, Mode::ColorDodge, Mode::ColorBurn, Mode::HardLight, Mode::SoftLight, Mode::Difference,
    Mode::Exclusion, Mode::Hue, Mode::Saturation, Mode::Color, Mode::Luminosity,
];

impl Mode {
    /// Коэффициентный режим (`SkBlendMode::kLastCoeffMode` = `kScreen`): аппаратное смешивание,
    /// остальные — чтение dst в шейдере (`CanUseHardwareBlending`, на D3D11 нет advanced blend).
    pub(crate) fn hardware(self) -> bool {
        !matches!(
            self,
            Mode::Multiply
                | Mode::Overlay
                | Mode::Darken
                | Mode::Lighten
                | Mode::ColorDodge
                | Mode::ColorBurn
                | Mode::HardLight
                | Mode::SoftLight
                | Mode::Difference
                | Mode::Exclusion
                | Mode::Hue
                | Mode::Saturation
                | Mode::Color
                | Mode::Luminosity
        )
    }
}

/// Один фрагмент: `s` — цвет источника (premul), `k` — покрытие 0..=1, `d` — dst из текстуры.
/// Аппаратные режимы — `BlendFormula` с покрытием (src/gpu/BlendFormula.cpp:120-139, вывод
/// шейдера src/gpu/graphite/ShaderInfo.cpp:1472-1500): первичный выход `s * k`, коэффициенты по
/// таблице; режимы с чтением dst — `sk_FragColor = blend(s, d) * k + d * (1 - k)`
/// (ShaderInfo.cpp:1457-1463).
pub(crate) fn blend(mode: Mode, s: C4, k: f32, d: C4, r: GraphiteRules) -> C4 {
    if !mode.hardware() {
        let b = advanced(mode, s, d);
        return std::array::from_fn(|i| b[i] * k + d[i] * (1.0 - k));
    }
    // С `blend_input_unorm8` выходы шейдера входят в аппаратное смешивание уже в точности формата
    // цели (UNORM8): на NVIDIA так (микросцена rect_alpha: G 65.25 + 5.48 -> 70, не 71).
    let q = |v: f32| if r.blend_input_unorm8 { quantize(v, r) } else { v };
    let p: C4 = std::array::from_fn(|i| q(s[i] * k));
    let k = q(k);
    let (sa, da) = (p[3], d[3]);
    match mode {
        Mode::SrcOver => std::array::from_fn(|i| p[i] + d[i] * (1.0 - sa)),
        Mode::DstOver => std::array::from_fn(|i| p[i] * (1.0 - da) + d[i]),
        Mode::Plus => std::array::from_fn(|i| p[i] + d[i]),
        Mode::Xor => std::array::from_fn(|i| p[i] * (1.0 - da) + d[i] * (1.0 - sa)),
        Mode::SrcATop => std::array::from_fn(|i| p[i] * da + d[i] * (1.0 - sa)),
        Mode::DstOut => std::array::from_fn(|i| d[i] * (1.0 - sa)),
        Mode::Screen => std::array::from_fn(|i| p[i] + d[i] * (1.0 - p[i])),
        // MakeCoverageDstCoeffZeroFormula: вторичный выход — покрытие, dst * (1 - k)
        Mode::Src => std::array::from_fn(|i| p[i] + d[i] * (1.0 - k)),
        Mode::SrcIn => std::array::from_fn(|i| p[i] * da + d[i] * (1.0 - k)),
        Mode::SrcOut => std::array::from_fn(|i| p[i] * (1.0 - da) + d[i] * (1.0 - k)),
        // kISAModulate: вторичный выход (1 - s.a) * k
        Mode::DstIn => std::array::from_fn(|i| d[i] * (1.0 - q((1.0 - s[3]) * k))),
        Mode::DstATop => std::array::from_fn(|i| p[i] * (1.0 - da) + d[i] * (1.0 - q((1.0 - s[3]) * k))),
        _ => unreachable!("режим с чтением dst"),
    }
}

// src/sksl/sksl_gpu.sksl:178-185: на Dawn `mustGuardDivisionEvenAfterExplicitZeroCheck` нет — 0.
const MIN_NORMAL_HALF: f32 = 1.0 / 16384.0;
const HALF_EPSILON: f32 = 1.0 / 4096.0;

/// Формулы src/sksl/sksl_gpu.sksl:86-330 (`blend_*`), имена — Blend.cpp:18-47 `BlendFuncName`.
fn advanced(mode: Mode, s: C4, d: C4) -> C4 {
    let src_over_a = s[3] + (1.0 - s[3]) * d[3];
    let per = |f: &dyn Fn([f32; 2], [f32; 2]) -> f32| -> C4 {
        [f([s[0], s[3]], [d[0], d[3]]), f([s[1], s[3]], [d[1], d[3]]), f([s[2], s[3]], [d[2], d[3]]), src_over_a]
    };
    match mode {
        Mode::Multiply => {
            let mut r = [0.0; 4];
            for i in 0..3 {
                r[i] = (1.0 - s[3]) * d[i] + (1.0 - d[3]) * s[i] + s[i] * d[i];
            }
            r[3] = src_over_a;
            r
        }
        Mode::Overlay => overlay(s, d),
        Mode::HardLight => overlay(d, s),
        Mode::Darken | Mode::Lighten => {
            // blend_lighten/blend_darken: max/min(src-over, dst-over) по rgb
            let mut a: C4 = std::array::from_fn(|i| s[i] + (1.0 - s[3]) * d[i]);
            for i in 0..3 {
                let b = (1.0 - d[3]) * s[i] + d[i];
                a[i] = if mode == Mode::Darken { a[i].min(b) } else { a[i].max(b) };
            }
            a
        }
        Mode::ColorDodge => per(&color_dodge),
        Mode::ColorBurn => per(&color_burn),
        Mode::SoftLight => {
            if d[3] == 0.0 {
                s
            } else {
                per(&soft_light)
            }
        }
        Mode::Difference => {
            let mut r = [0.0; 4];
            for i in 0..3 {
                r[i] = s[i] + d[i] - 2.0 * (s[i] * d[3]).min(d[i] * s[3]);
            }
            r[3] = src_over_a;
            r
        }
        Mode::Exclusion => {
            let mut r = [0.0; 4];
            for i in 0..3 {
                r[i] = d[i] + s[i] - 2.0 * d[i] * s[i];
            }
            r[3] = src_over_a;
            r
        }
        Mode::Hue => hslc(false, true, s, d),
        Mode::Saturation => hslc(true, true, s, d),
        Mode::Color => hslc(false, false, s, d),
        Mode::Luminosity => hslc(true, false, s, d),
        _ => unreachable!("аппаратный режим"),
    }
}

fn overlay_component(s: [f32; 2], d: [f32; 2]) -> f32 {
    if 2.0 * d[0] <= d[1] { 2.0 * s[0] * d[0] } else { s[1] * d[1] - 2.0 * (d[1] - d[0]) * (s[1] - s[0]) }
}

fn overlay(s: C4, d: C4) -> C4 {
    let mut r = [0.0; 4];
    for i in 0..3 {
        r[i] = overlay_component([s[i], s[3]], [d[i], d[3]]);
    }
    r[3] = s[3] + (1.0 - s[3]) * d[3];
    for i in 0..3 {
        r[i] += d[i] * (1.0 - s[3]) + s[i] * (1.0 - d[3]);
    }
    r
}

fn color_dodge(s: [f32; 2], d: [f32; 2]) -> f32 {
    let dx_scale = if d[0] == 0.0 { 0.0 } else { 1.0 };
    let delta = dx_scale * d[1].min(if (s[1] - s[0]).abs() >= MIN_NORMAL_HALF { d[0] * s[1] / (s[1] - s[0]) } else { d[1] });
    delta * s[1] + s[0] * (1.0 - d[1]) + d[0] * (1.0 - s[1])
}

fn color_burn(s: [f32; 2], d: [f32; 2]) -> f32 {
    let dy_term = if d[1] == d[0] { d[1] } else { 0.0 };
    let delta = if s[0].abs() >= MIN_NORMAL_HALF { d[1] - d[1].min((d[1] - d[0]) * s[1] / s[0]) } else { dy_term };
    delta * s[1] + s[0] * (1.0 - d[1]) + d[0] * (1.0 - s[1])
}

fn soft_light(s: [f32; 2], d: [f32; 2]) -> f32 {
    if 2.0 * s[0] <= s[1] {
        d[0] * d[0] * (s[1] - 2.0 * s[0]) / d[1] + (1.0 - d[1]) * s[0] + d[0] * (-s[1] + 2.0 * s[0] + 1.0)
    } else if 4.0 * d[0] <= d[1] {
        let dsqd = d[0] * d[0];
        let dcub = dsqd * d[0];
        let dasqd = d[1] * d[1];
        let dacub = dasqd * d[1];
        (dasqd * (s[0] - d[0] * (3.0 * s[1] - 6.0 * s[0] - 1.0)) + 12.0 * d[1] * dsqd * (s[1] - 2.0 * s[0])
            - 16.0 * dcub * (s[1] - 2.0 * s[0])
            - dacub * s[0])
            / dasqd
    } else {
        d[0] * (s[1] - 2.0 * s[0] + 1.0) + s[0] - (d[1] * d[0]).sqrt() * (s[1] - 2.0 * s[0]) - d[1] * s[0]
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn set_lum(hue_sat: [f32; 3], alpha: f32, lum_color: [f32; 3]) -> [f32; 3] {
    let l = lum(lum_color);
    let shift = l - lum(hue_sat);
    let mut r = hue_sat.map(|v| shift + v);
    let mn = r[0].min(r[1]).min(r[2]);
    let mx = r[0].max(r[1]).max(r[2]);
    if mn < 0.0 && l != mn {
        let k = l / ((l - mn) + MIN_NORMAL_HALF);
        r = r.map(|v| l + (v - l) * k);
    }
    if mx > alpha && mx != l {
        let den = (mx - l) + MIN_NORMAL_HALF;
        r = r.map(|v| l + (v - l) * (alpha - l) / den);
    }
    r
}

fn set_sat(c: [f32; 3], sat_color: [f32; 3]) -> [f32; 3] {
    let mn = c[0].min(c[1]).min(c[2]);
    let mx = c[0].max(c[1]).max(c[2]);
    let diff = mx - mn;
    let sat = sat_color[0].max(sat_color[1]).max(sat_color[2]) - sat_color[0].min(sat_color[1]).min(sat_color[2]);
    if diff >= HALF_EPSILON { c.map(|v| (v - mn) * sat / diff) } else { [0.0; 3] }
}

/// `blend_hslc(flipSat, src, dst)` (sksl_gpu.sksl:313-327).
fn hslc(flip: bool, sat: bool, s: C4, d: C4) -> C4 {
    let alpha = d[3] * s[3];
    let sda = [s[0] * d[3], s[1] * d[3], s[2] * d[3]];
    let dsa = [d[0] * s[3], d[1] * s[3], d[2] * s[3]];
    let (mut l, mut r) = if flip { (dsa, sda) } else { (sda, dsa) };
    if sat {
        l = set_sat(l, r);
        r = dsa;
    }
    let c = set_lum(l, alpha, r);
    [c[0] + d[0] - dsa[0] + s[0] - sda[0], c[1] + d[1] - dsa[1] + s[1] - sda[1], c[2] + d[2] - dsa[2] + s[2] - sda[2], s[3] + d[3] - alpha]
}

/// Таблица дизеринга 8×8 в A8 (`skgpu::MakeDitherLUT`, src/gpu/DitherUtils.cpp:77-97).
const DITHER_LUT: [[u8; 8]; 8] = {
    let mut t = [[0u8; 8]; 8];
    let mut y = 0;
    while y < 8 {
        let mut x = 0;
        while x < 8 {
            let m = ((y & 1) << 5) | ((x & 1) << 4) | ((y & 2) << 2) | ((x & 2) << 1) | ((y & 4) >> 1) | ((x & 4) >> 2);
            let value = m as f32 * (1.0 / 64.0) - (63.0 / 128.0);
            t[y][x] = ((value + 0.5) * 255.0 + 0.5) as u8;
            x += 1;
        }
        y += 1;
    }
    t
};

/// `sk_dither` (src/sksl/sksl_graphite_frag.sksl:738-745) над цветом источника до смешивания
/// (`ShadingParams::handleDithering`, src/gpu/graphite/PaintParams.cpp:403-421): значение таблицы
/// в пикселе устройства `(x, y)` минус 0.5, шаг `1/255` для RGBA8 (`DitherRangeForConfig`,
/// DitherUtils.cpp:24-32), RGB зажат в `[0, a]`.
pub(crate) fn dither(s: C4, x: i32, y: i32) -> C4 {
    let value = unorm_to_f(DITHER_LUT[(y & 7) as usize][(x & 7) as usize]) - 0.5;
    let range = 1.0f32 / 255.0;
    let ch = |v: f32| (v + value * range).clamp(0.0, s[3]);
    [ch(s[0]), ch(s[1]), ch(s[2]), s[3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiply_rounds_once() {
        // разбор s-fp-gpu-math 6.3.1: G 34 (#f2f) под #f9c (G 153) -> 34*153/255 = 20.4 -> 20
        let d = [1.0, unorm_to_f(34), 1.0, 1.0];
        let s = [1.0, unorm_to_f(153), unorm_to_f(204), 1.0];
        let o = blend(Mode::Multiply, s, 1.0, d, GraphiteRules::default());
        assert_eq!(f_to_unorm(o[1], GraphiteRules::default()), 20);
    }

    #[test]
    fn src_over_full_coverage_is_source() {
        let s = [0.2, 0.4, 0.6, 1.0];
        let o = blend(Mode::SrcOver, s, 1.0, [0.9, 0.9, 0.9, 1.0], GraphiteRules::default());
        assert_eq!(o, s);
    }

    #[test]
    fn readback_unpremul_nvidia_rounds_half_down() {
        let nv = GraphiteRules { unorm_write_truncate_12: true, readback_rcp_down_1ulp: true, ..Default::default() };
        // 6/12 и 7/14 — ровно 127.5: у NVIDIA 127 (эталон blind11 (133,45): (234,127,234,12)).
        assert_eq!(readback_unpremul([6, 6, 12, 12], nv), [127, 127, 255, 12]);
        assert_eq!(readback_unpremul([7, 7, 7, 14], nv)[0], 127);
        assert_eq!(readback_unpremul([0, 0, 0, 0], nv), [0; 4]);
        for p in 0..=255u8 {
            assert_eq!(readback_unpremul([p, p, p, 255], nv)[0], p);
        }
    }

    #[test]
    fn msaa_resolve_nvidia_half_down() {
        // край кольца fpjs_geometry nvidia-graphite: 1, 2, 3 из 4 выборок по 255 — 64, 127, 191
        assert_eq!(msaa_resolve([255, 0, 0, 0]), 64);
        assert_eq!(msaa_resolve([255, 255, 0, 0]), 127);
        assert_eq!(msaa_resolve([255, 255, 255, 0]), 191);
        for v in 0..=255u8 {
            assert_eq!(msaa_resolve([v; 4]), v);
        }
    }

    #[test]
    fn dither_table_and_clamp() {
        // m = 0 -> 1/128 * 255 -> 2; m = 63 (x = y = 7) -> 127/128 * 255 -> 253
        assert_eq!(DITHER_LUT[0][0], 2);
        assert_eq!(DITHER_LUT[7][7], 253);
        let o = dither([0.0, 0.5, 0.5, 0.5], 8, 8);
        assert_eq!(o[0], 0.0);
        assert!(o[1] < 0.5 && o[2] == o[1] && o[3] == 0.5);
        assert_eq!(dither([0.5, 0.5, 0.5, 0.5], 7, 7)[0], 0.5);
    }
}
