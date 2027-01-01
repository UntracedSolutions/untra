// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78:
//   third_party/blink/renderer/platform/graphics/color.cc (FromColorSpace, HueInterpolation,
//     GetAnalogousMissingComponents, SubstituteMissingParameters, InterpolateColors, ToSRGB,
//     ToXYZD50, ConvertToColorSpace, PremultiplyColor, UnpremultiplyColor, ResolveNonFiniteValues,
//     SerializeInternal, SerializeModernHslAndHwb)
//   ui/gfx/color_conversions.cc (Lab, Oklab, Lch, HSL, HWB, sRGB)
// и из Skia (BSD): include/core/SkColorSpace.h (SkNamedGamut, SkNamedTransferFn,
//   SkNamedPrimaries::kProPhotoRGB), modules/skcms/skcms.cc (AdaptToXYZD50, PrimariesToXYZD50,
//   Matrix3x3_invert, Matrix3x3_concat, TransferFunction_invert, powf_).

//! Цвет в своём пространстве (`blink::Color`): перевод между пространствами, интерполяция, запись.
//! Счёт — в `f32` и теми же шагами, что в Blink: `getComputedStyle` показывает шесть значащих цифр.

/// `Color::ColorSpace` (без `kNone`: по умолчанию — `Oklab`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Space {
    /// `rgb()`, каналы 0–255 (`kSRGBLegacy`).
    Legacy,
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98Rgb,
    ProPhotoRgb,
    Rec2020,
    Rec2100Linear,
    XyzD50,
    XyzD65,
    Lab,
    Oklab,
    Lch,
    Oklch,
    Hsl,
    Hwb,
}

use Space::*;

impl Space {
    const NAMES: [(Space, &'static str); 17] = [
        (Legacy, "rgb"),
        (Srgb, "srgb"),
        (SrgbLinear, "srgb-linear"),
        (DisplayP3, "display-p3"),
        (DisplayP3Linear, "display-p3-linear"),
        (A98Rgb, "a98-rgb"),
        (ProPhotoRgb, "prophoto-rgb"),
        (Rec2020, "rec2020"),
        (Rec2100Linear, "rec2100-linear"),
        (XyzD50, "xyz-d50"),
        (XyzD65, "xyz-d65"),
        (Lab, "lab"),
        (Oklab, "oklab"),
        (Lch, "lch"),
        (Oklch, "oklch"),
        (Hsl, "hsl"),
        (Hwb, "hwb"),
    ];

    /// `ColorSpaceToString`.
    pub(crate) fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(s, _)| *s == self).map_or("", |(_, n)| n)
    }

    pub(crate) fn from_name(name: &str) -> Option<Space> {
        Self::NAMES.iter().find(|(_, n)| *n == name).map(|(s, _)| *s)
    }

    /// `color(<пространство> …)` (`IsPredefinedColorSpace`).
    pub(crate) fn is_color_function(self) -> bool {
        !matches!(self, Legacy | Lab | Oklab | Lch | Oklch | Hsl | Hwb)
    }

    /// `IsLegacyColorSpace`.
    fn is_legacy(self) -> bool {
        matches!(self, Legacy | Hsl | Hwb)
    }

    /// `IsLightnessFirstComponent`.
    fn lightness_first(self) -> bool {
        matches!(self, Lab | Oklab | Lch | Oklch)
    }

    /// `IsChromaSecondComponent`.
    fn chroma_second(self) -> bool {
        matches!(self, Lch | Oklch)
    }

    /// `ColorChannelIsHue`.
    pub(crate) fn is_hue(self, i: usize) -> bool {
        (matches!(self, Hsl | Hwb) && i == 0) || (self.chroma_second() && i == 2)
    }
}

/// `Color::HueInterpolationMethod`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Hue {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

/// `blink::Color`: у канала `none` значение не читается, пока признак не снят.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Color {
    pub(crate) space: Space,
    p: [f32; 3],
    none: [bool; 3],
    alpha: f32,
    alpha_none: bool,
}

/// `kAchromaticChromaThreshold`.
const ACHROMATIC_CHROMA: f32 = 0.02;

type V3 = [f32; 3];
type M3 = [[f32; 3]; 3];

/// `AngleToUnitCircleDegrees`.
fn unit_circle(a: f32) -> f32 {
    ((a % 360.0) + 360.0) % 360.0
}

/// `blink::Blend(float, float, double)`.
fn blend(from: f32, to: f32, t: f64) -> f32 {
    (f64::from(from) * (1.0 - t) + f64::from(to) * t) as f32
}

impl Color {
    pub(crate) const BLACK: Color =
        Color { space: Legacy, p: [0.0; 3], none: [false; 3], alpha: 1.0, alpha_none: false };

    /// `Color::FromColorSpace`.
    pub(crate) fn new(space: Space, p: [Option<f32>; 3], alpha: Option<f32>) -> Color {
        let mut c = Color {
            space,
            p: p.map(|v| v.unwrap_or(0.0)),
            none: p.map(|v| v.is_none()),
            alpha: alpha.map_or(0.0, |a| if a.is_nan() { 0.0 } else { a.clamp(0.0, 1.0) }),
            alpha_none: alpha.is_none(),
        };
        if space.lightness_first() && !c.p[0].is_nan() {
            let max = if matches!(space, Lab | Lch) { 100.0 } else { 1.0 };
            c.p[0] = c.p[0].clamp(0.0, max);
        }
        if space.chroma_second() {
            c.p[1] = if c.p[1] < 0.0 { 0.0 } else { c.p[1] };
        }
        c
    }

    pub(crate) fn param(&self, i: usize) -> Option<f32> {
        (!self.none[i]).then_some(self.p[i])
    }

    pub(crate) fn params(&self) -> [Option<f32>; 3] {
        [self.param(0), self.param(1), self.param(2)]
    }

    pub(crate) fn alpha(&self) -> Option<f32> {
        (!self.alpha_none).then_some(self.alpha)
    }

    /// `alpha_ *= multiplier` (`FromColorMix`).
    pub(crate) fn scale_alpha(&mut self, by: f32) {
        self.alpha *= by;
    }

    /// `Color::IsLegacy`.
    pub(crate) fn is_legacy(&self) -> bool {
        self.space.is_legacy() && !self.none.contains(&true) && !self.alpha_none
    }

    /// `Color::ResolveNonFiniteValues`.
    pub(crate) fn resolve_non_finite(&mut self) {
        let fix = |v: f32, low: f32, high: f32| match v {
            v if v.is_finite() => v,
            v if v.is_nan() => 0.0,
            v if v < 0.0 => low,
            _ => high,
        };
        if self.space.lightness_first() {
            self.p[0] = fix(self.p[0], 0.0, 100.0);
        }
        if self.space.chroma_second() && self.p[1] == f32::NEG_INFINITY {
            self.p[1] = 0.0;
        }
        for v in &mut self.p {
            if v.is_nan() {
                *v = 0.0;
            }
        }
        self.alpha = fix(self.alpha, 0.0, 1.0);
    }

    /// `Color::ToSRGB` без сжатия охвата (`kBakedGamutMapping` выключен).
    fn to_srgb(self) -> V3 {
        let [a, b, c] = self.p;
        match self.space {
            Srgb => self.p,
            Legacy => self.p.map(|v| (f64::from(v) / 255.0) as f32),
            SrgbLinear => {
                let inv = SRGB_TF.invert();
                self.p.map(|v| inv.eval(v))
            }
            Hsl => hsl_to_srgb(a, b, c),
            Hwb => hwb_to_srgb(a, b, c),
            _ => {
                let xyz = apply(&invert(&SRGB), self.to_xyz_d50());
                xyz.map(|v| SRGB_TF.apply_inverse(v))
            }
        }
    }

    /// `Color::ToXYZD50`.
    fn to_xyz_d50(self) -> V3 {
        let [a, b, c] = self.p;
        match self.space {
            Lab => lab_to_xyz_d50(a, b, c),
            Oklab => oklab_to_xyz_d50(self.p),
            Lch => {
                let [l, a, b] = lch_to_lab(self.p);
                lab_to_xyz_d50(l, a, b)
            }
            Oklch => oklab_to_xyz_d50(lch_to_lab(self.p)),
            Legacy | Hsl | Hwb => apply(&SRGB, self.to_srgb().map(|v| SRGB_TF.apply(v))),
            space => {
                let (m, t) = parameters(space);
                apply(&m, self.p.map(|v| t.apply(v)))
            }
        }
    }

    /// `Color::ConvertToColorSpace`.
    pub(crate) fn convert(&mut self, to: Space, resolve_missing: bool) {
        if self.space == to {
            return;
        }
        if resolve_missing {
            for i in 0..3 {
                if self.none[i] {
                    self.p[i] = 0.0;
                    self.none[i] = false;
                }
            }
        }
        match to {
            Srgb => self.p = self.to_srgb(),
            Legacy => self.p = self.to_srgb().map(|v| (f64::from(v) * 255.0) as f32),
            Lab if self.space == Lch => self.p = lch_to_lab(self.p),
            Lab => self.p = xyz_d50_to_lab(self.to_xyz_d50()),
            Oklab if self.space == Oklch => self.p = lch_to_lab(self.p),
            Oklab => self.p = xyz_d50_to_oklab(self.to_xyz_d50()),
            Lch | Oklch => {
                let lab = match (self.space, to) {
                    (Lab, Lch) | (Oklab, Oklch) => self.p,
                    (_, Lch) => xyz_d50_to_lab(self.to_xyz_d50()),
                    _ => xyz_d50_to_oklab(self.to_xyz_d50()),
                };
                self.p = lab_to_lch(lab);
                // У `oklab` → `oklch` Blink угол к окружности не приводит.
                if (self.space, to) != (Oklab, Oklch) {
                    self.p[2] = unit_circle(self.p[2]);
                }
                if self.p[1] <= ACHROMATIC_CHROMA {
                    self.none[2] = true;
                }
            }
            Hsl => {
                self.p = srgb_to_hsl(self.to_srgb());
                if self.p[1] == 0.0 {
                    self.none[0] = true;
                }
            }
            Hwb => {
                self.p = srgb_to_hwb(self.to_srgb());
                if self.p[1] + self.p[2] >= 1.0 {
                    self.none[0] = true;
                }
            }
            _ => {
                let (m, t) = parameters(to);
                self.p = apply(&invert(&m), self.to_xyz_d50()).map(|v| t.apply_inverse(v));
            }
        }
        self.space = to;
    }

    /// `Color::ConvertToColorSpaceForInterpolation`.
    pub(crate) fn convert_for_interpolation(&mut self, to: Space) {
        if self.space == to {
            return;
        }
        let carried = self.analogous_missing(to);
        self.convert(to, true);
        for (i, missing) in carried.into_iter().enumerate() {
            if missing {
                self.p[i] = 0.0;
                self.none[i] = true;
            }
        }
    }

    /// `Color::GetAnalogousMissingComponents`.
    fn analogous_missing(&self, to: Space) -> [bool; 3] {
        let [a, b, c] = self.none;
        if a && b && c {
            return self.none;
        }
        let rgb = |s: Space| s == Legacy || s.is_color_function();
        let lab = |s| matches!(s, Lab | Oklab);
        let lch = |s: Space| s.chroma_second();
        match self.space {
            s if rgb(s) && rgb(to) => self.none,
            s if lab(s) && lab(to) => self.none,
            s if lab(s) && lch(to) => [a, b && c, b && c],
            s if lab(s) && to == Hsl => [b && c, b && c, a],
            s if lch(s) && lch(to) => self.none,
            s if lch(s) && to == Hsl => [c, b, a],
            s if lch(s) && to == Hwb => [c, a && b, a && b],
            s if lch(s) && lab(to) => [a, b && c, b && c],
            Hsl if lch(to) => [c, b, a],
            Hsl if lab(to) => [c, a && b, a && b],
            Hsl if to == Hwb => [a, b && c, b && c],
            Hwb if to == Hsl => [a, b && c, b && c],
            Hwb if lch(to) => [b && c, b && c, a],
            _ => [false; 3],
        }
    }

    /// `Color::PremultiplyColor`.
    fn premultiply(&mut self) -> f32 {
        let alpha = self.alpha;
        if self.alpha_none {
            return alpha;
        }
        for i in 0..3 {
            if !self.space.is_hue(i) {
                self.p[i] *= alpha;
            }
        }
        self.alpha = 1.0;
        alpha
    }

    /// `Color::UnpremultiplyColor`.
    fn unpremultiply(&mut self) {
        if self.alpha_none || self.alpha == 0.0 {
            return;
        }
        for i in 0..3 {
            if !self.space.is_hue(i) {
                self.p[i] /= self.alpha;
            }
        }
    }

    /// `Color::InterpolateColors`: `t` — доля второго цвета.
    pub(crate) fn interpolate(space: Space, hue: Hue, mut a: Color, mut b: Color, t: f32) -> Color {
        a.convert_for_interpolation(space);
        b.convert_for_interpolation(space);
        // `SubstituteMissingParameters`.
        for i in 0..3 {
            if a.none[i] && !b.none[i] {
                (a.p[i], a.none[i]) = (b.p[i], false);
            } else if b.none[i] && !a.none[i] {
                (b.p[i], b.none[i]) = (a.p[i], false);
            }
        }
        if a.alpha_none && !b.alpha_none {
            (a.alpha, a.alpha_none) = (b.alpha, false);
        } else if b.alpha_none && !a.alpha_none {
            (b.alpha, b.alpha_none) = (a.alpha, false);
        }
        let (alpha_a, alpha_b) = (a.premultiply(), b.premultiply());
        let t64 = f64::from(t);
        let p = std::array::from_fn(|i| {
            (!(a.none[i] && b.none[i])).then(|| {
                if space.is_hue(i) {
                    interpolate_hue(a.p[i], b.p[i], t64, hue)
                } else {
                    blend(a.p[i], b.p[i], t64)
                }
            })
        });
        let alpha = (!(a.alpha_none && b.alpha_none)).then(|| blend(alpha_a, alpha_b, t64));
        let mut c = Color::new(space, p, alpha);
        c.unpremultiply();
        c
    }

    /// Цвет рисования: sRGB 0–1 и альфа (`Color::toSkColor4f`).
    pub(crate) fn to_paint(self) -> [f32; 4] {
        let [r, g, b] = self.to_srgb();
        [r, g, b, self.alpha]
    }

    /// `SerializeInternal` и `SerializeModernHslAndHwb`: запись современного цвета. Устаревшие
    /// (`is_legacy`) пишет `css::Value::Color`.
    pub(crate) fn modern_text(&self) -> String {
        let percent = |i: usize| i > 0 && matches!(self.space, Hsl | Hwb);
        let channels: Vec<String> = (0..3)
            .map(|i| match self.param(i) {
                None => "none".into(),
                Some(v) => param_text(v, percent(i)),
            })
            .collect();
        let mut s = match self.space {
            space if space.is_color_function() => format!("color({} ", space.name()),
            space => format!("{}(", space.name()),
        };
        s.push_str(&channels.join(" "));
        match self.alpha() {
            None => s.push_str(" / none"),
            Some(1.0) => {}
            Some(a) => {
                s.push_str(" / ");
                s.push_str(&number(a));
            }
        }
        s.push(')');
        s
    }
}

/// `ColorParamToString`.
fn param_text(v: f32, percent: bool) -> String {
    let (v, unit) = if percent { (v * 100.0, "%") } else { (v, "") };
    if !v.is_finite() {
        let word = match v {
            v if v.is_nan() => "NaN",
            v if v < 0.0 => "-infinity",
            _ => "infinity",
        };
        return if percent { format!("calc({word} * 1%)") } else { format!("calc({word})") };
    }
    number(v) + unit
}

/// `StringBuilder::AppendNumber(v, 6)`: `ToPrecision` из double-conversion — показатель степени
/// при порядке вне [-6, 6); хвостовые нули снимаются только без него.
fn number(v: f32) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let sci = format!("{:.5e}", f64::from(v));
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-6..6).contains(&exp) {
        return format!("{mantissa}e{}{}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let s = format!("{:.*}", (5 - exp).max(0) as usize, f64::from(v));
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

/// `Color::HueInterpolation`.
fn interpolate_hue(mut a: f32, mut b: f32, t: f64, hue: Hue) -> f32 {
    let diff = b - a;
    match hue {
        Hue::Shorter if diff > 180.0 => a += 360.0,
        Hue::Shorter if diff < -180.0 => b += 360.0,
        Hue::Longer if diff > 0.0 && diff < 180.0 => a += 360.0,
        Hue::Longer if diff > -180.0 && diff <= 0.0 => b += 360.0,
        Hue::Increasing if b < a => b += 360.0,
        Hue::Decreasing if a < b => a += 360.0,
        _ => {}
    }
    unit_circle(blend(a, b, t))
}

/// `skcms_TransferFunction` вида sRGBish без `e` и `f`: `cx` до `d`, дальше `(ax + b)^g`.
#[derive(Clone, Copy)]
struct Transfer {
    g: f32,
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
}

const fn transfer(g: f32, a: f32, b: f32, c: f32, d: f32) -> Transfer {
    Transfer { g, a, b, c, d, e: 0.0 }
}

const SRGB_TF: Transfer =
    transfer(2.4, (1.0 / 1.055) as f32, (0.055 / 1.055) as f32, (1.0 / 12.92) as f32, 0.04045);
const LINEAR: Transfer = transfer(1.0, 1.0, 0.0, 0.0, 0.0);

impl Transfer {
    fn apply(self, x: f32) -> f32 {
        let (sign, x) = (if x < 0.0 { -1.0 } else { 1.0 }, x.abs());
        sign * if x < self.d { self.c * x } else { (self.a * x + self.b).powf(self.g) + self.e }
    }

    fn apply_inverse(self, y: f32) -> f32 {
        let (sign, y) = (if y < 0.0 { -1.0 } else { 1.0 }, y.abs());
        let d = self.c * self.d;
        sign * if y < d {
            y / self.c
        } else {
            ((y - self.e).powf(1.0 / self.g) - self.b) / self.a
        }
    }

    /// `skcms_TransferFunction_invert`.
    fn invert(self) -> Transfer {
        let d = self.c * self.d;
        let k = powf(self.a, -self.g);
        let mut inv = Transfer {
            g: 1.0 / self.g,
            a: k,
            b: -k * self.e,
            c: if d > 0.0 { 1.0 / self.c } else { 0.0 },
            d,
            e: -self.b / self.a,
        };
        // Обратная функция возвращает единицу точно.
        inv.e = 1.0 - powf(inv.a * self.eval(1.0) + inv.b, inv.g);
        inv
    }

    /// `skcms_TransferFunction_eval`.
    fn eval(self, x: f32) -> f32 {
        let (sign, x) = (if x < 0.0 { -1.0 } else { 1.0 }, x.abs());
        sign * if x < self.d { self.c * x } else { powf(self.a * x + self.b, self.g) + self.e }
    }
}

/// `powf_` из skcms: приближение через `log2f_` и `exp2f_`.
fn powf(x: f32, y: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x == 1.0 {
        return 1.0;
    }
    let bits = x.to_bits();
    let e = bits as i32 as f32 * (1.0 / (1 << 23) as f32);
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f00_0000);
    #[allow(clippy::excessive_precision)] // числа — как в skcms
    let log2 = e - 124.225514990 - 1.498030302 * m - 1.725879990 / (0.3520887068 + m);
    let x = log2 * y;
    if x > 128.0 {
        return f32::INFINITY;
    } else if x < -127.0 {
        return 0.0;
    }
    let fract = x - x.floor();
    #[allow(clippy::excessive_precision)]
    let bits = (1 << 23) as f32
        * (x + 121.274057500 - 1.490129070 * fract + 27.728023300 / (4.84252568 - fract));
    if bits >= i32::MAX as f32 {
        f32::INFINITY
    } else if bits < 0.0 {
        0.0
    } else {
        f32::from_bits(bits as i32 as u32)
    }
}

/// `SkFixedToFloat`.
const fn fixed(v: i32) -> f32 {
    v as f32 * (1.0 / 65536.0)
}

const SRGB: M3 = [
    [fixed(0x6FA2), fixed(0x6299), fixed(0x24A0)],
    [fixed(0x38F5), fixed(0xB785), fixed(0x0F84)],
    [fixed(0x0390), fixed(0x18DA), fixed(0xB6CF)],
];
const ADOBE_RGB: M3 = [
    [fixed(0x9c18), fixed(0x348d), fixed(0x2631)],
    [fixed(0x4fa5), fixed(0xa02c), fixed(0x102f)],
    [fixed(0x04fc), fixed(0x0f95), fixed(0xbe9c)],
];
const DISPLAY_P3: M3 = [
    [0.515102, 0.291965, 0.157153],
    [0.241182, 0.692236, 0.0665819],
    [-0.00104941, 0.0418818, 0.784378],
];
const REC2020: M3 = [
    [0.673459, 0.165661, 0.125100],
    [0.279033, 0.675338, 0.0456288],
    [-0.00193139, 0.0299794, 0.797162],
];
const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// `GetSkColorSpaceParams`.
fn parameters(space: Space) -> (M3, Transfer) {
    match space {
        SrgbLinear => (SRGB, LINEAR),
        DisplayP3 => (DISPLAY_P3, SRGB_TF),
        DisplayP3Linear => (DISPLAY_P3, LINEAR),
        A98Rgb => (ADOBE_RGB, transfer(2.2, 1.0, 0.0, 0.0, 0.0)),
        ProPhotoRgb => (prophoto(), transfer(1.8, 1.0, 0.0, 0.0, 0.0)),
        Rec2020 => (REC2020, transfer(2.22222, 0.909672, 0.0903276, 0.222222, 0.0812429)),
        Rec2100Linear => (REC2020, LINEAR),
        XyzD50 => (IDENTITY, LINEAR),
        XyzD65 => (d65_to_d50(), LINEAR),
        // `ToSRGB`, `ToXYZD50` и `ConvertToColorSpace` остальные пространства сюда не передают.
        _ => (SRGB, SRGB_TF),
    }
}

fn apply(m: &M3, v: V3) -> V3 {
    std::array::from_fn(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

/// `skcms_Matrix3x3_concat`.
fn concat(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|r| {
        std::array::from_fn(|c| a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c])
    })
}

/// `skcms_Matrix3x3_invert`; у всех матриц модуля определитель не ноль.
fn invert(m: &M3) -> M3 {
    let a = |r: usize, c: usize| f64::from(m[c][r]);
    let det = 1.0
        / ((a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0)) * a(2, 2)
            - (a(0, 0) * a(1, 2) - a(0, 2) * a(1, 0)) * a(2, 1)
            + (a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1)) * a(2, 0));
    let b0 = (a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0)) * det;
    let b1 = (a(0, 0) * a(1, 2) - a(0, 2) * a(1, 0)) * det;
    let b2 = (a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1)) * det;
    let (b3, b4, b5) = (a(2, 0) * det, a(2, 1) * det, a(2, 2) * det);
    [
        [
            (a(1, 1) * b5 - a(1, 2) * b4) as f32,
            (a(1, 2) * b3 - a(1, 0) * b5) as f32,
            (a(1, 0) * b4 - a(1, 1) * b3) as f32,
        ],
        [
            (a(0, 2) * b4 - a(0, 1) * b5) as f32,
            (a(0, 0) * b5 - a(0, 2) * b3) as f32,
            (a(0, 1) * b3 - a(0, 0) * b4) as f32,
        ],
        [b2 as f32, -b1 as f32, b0 as f32],
    ]
}

/// `skcms_AdaptToXYZD50`.
fn adapt_to_d50(wx: f32, wy: f32) -> M3 {
    const TO_LMS: M3 =
        [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    const FROM_LMS: M3 = [
        [0.9869929, -0.1470543, 0.1599627],
        [0.4323053, 0.5183603, 0.0492912],
        [-0.0085287, 0.0400428, 0.9684867],
    ];
    let from = apply(&TO_LMS, [wx / wy, 1.0, (1.0 - wx - wy) / wy]);
    let to = apply(&TO_LMS, [0.96422, 1.0, 0.82521]);
    let scale = [
        [to[0] / from[0], 0.0, 0.0],
        [0.0, to[1] / from[1], 0.0],
        [0.0, 0.0, to[2] / from[2]],
    ];
    concat(&FROM_LMS, &concat(&scale, &TO_LMS))
}

fn d65_to_d50() -> M3 {
    adapt_to_d50(0.3127, 0.3290)
}

/// `SkNamedPrimaries::kProPhotoRGB.toXYZD50` (`skcms_PrimariesToXYZD50`).
fn prophoto() -> M3 {
    let (rx, ry, gx, gy, bx, by) = (0.7347f32, 0.2653f32, 0.1596f32, 0.8404f32, 0.0366f32, 0.0001f32);
    let (wx, wy) = (0.34567f32, 0.35850f32);
    let primaries = [[rx, gx, bx], [ry, gy, by], [1.0 - rx - ry, 1.0 - gx - gy, 1.0 - bx - by]];
    let s = apply(&invert(&primaries), [wx / wy, 1.0, (1.0 - wx - wy) / wy]);
    let scaled = concat(&primaries, &[[s[0], 0.0, 0.0], [0.0, s[1], 0.0], [0.0, 0.0, s[2]]]);
    concat(&adapt_to_d50(wx, wy), &scaled)
}

const D50: V3 = [0.9642, 1.0, 0.8251];

fn lab_to_xyz_d50(l: f32, a: f32, b: f32) -> V3 {
    let y = (l + 16.0) / 116.0;
    let f = |t: f32| {
        if t <= 24.0 / 116.0 { (108.0 / 841.0) * (t - 16.0 / 116.0) } else { t * t * t }
    };
    [f(y + a / 500.0) * D50[0], f(y) * D50[1], f(y - b / 200.0) * D50[2]]
}

fn xyz_d50_to_lab(v: V3) -> V3 {
    const LIMIT: f32 = (24.0 / 116.0) * (24.0 / 116.0) * (24.0 / 116.0);
    let f = |t: f32| {
        if t <= LIMIT { (841.0 / 108.0) * t + 16.0 / 116.0 } else { t.powf(1.0 / 3.0) }
    };
    let (x, y, z) = (f(v[0] / D50[0]), f(v[1] / D50[1]), f(v[2] / D50[2]));
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

#[allow(clippy::excessive_precision)] // числа — как в color_conversions.cc
const XYZ_D65_TO_LMS: M3 = [
    [0.8190224432164319, 0.3619062562801221, -0.12887378261216414],
    [0.0329836671980271, 0.9292868468965546, 0.03614466816999844],
    [0.048177199566046255, 0.26423952494422764, 0.6335478258136937],
];
#[allow(clippy::excessive_precision)]
const OKLAB_TO_LMS: M3 = [
    [0.99999999845051981432, 0.39633779217376785678, 0.21580375806075880339],
    [1.0000000088817607767, -0.1055613423236563494, -0.063854174771705903402],
    [1.0000000546724109177, -0.089484182094965759684, -1.2914855378640917399],
];

fn oklab_to_xyz_d50(lab: V3) -> V3 {
    let lms = apply(&OKLAB_TO_LMS, lab).map(|v| v * v * v);
    apply(&d65_to_d50(), apply(&invert(&XYZ_D65_TO_LMS), lms))
}

fn xyz_d50_to_oklab(xyz: V3) -> V3 {
    let lms = apply(&XYZ_D65_TO_LMS, apply(&invert(&d65_to_d50()), xyz));
    // `powExt`.
    let lms = lms.map(|v| if v < 0.0 { -(-v).powf(1.0 / 3.0) } else { v.powf(1.0 / 3.0) });
    apply(&invert(&OKLAB_TO_LMS), lms)
}

fn lch_to_lab([l, c, h]: V3) -> V3 {
    let h = h * (std::f32::consts::PI / 180.0);
    [l, c * h.cos(), c * h.sin()]
}

fn lab_to_lch([l, a, b]: V3) -> V3 {
    [l, (a * a + b * b).sqrt(), b.atan2(a) * (180.0 / std::f32::consts::PI)]
}

fn hsl_to_srgb(h: f32, s: f32, l: f32) -> V3 {
    if s == 0.0 {
        return [l; 3];
    }
    let f = |n: f32| {
        let k = (f64::from(n + h / 30.0) % 12.0) as f32;
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn hwb_to_srgb(h: f32, w: f32, b: f32) -> V3 {
    if w + b >= 1.0 {
        return [w / (w + b); 3];
    }
    hsl_to_srgb(h, 1.0, 0.5).map(|c| c + (w - (w + b) * c))
}

/// `SRGBToHue`: оттенок, наименьший и наибольший каналы.
fn srgb_to_hue([r, g, b]: V3) -> (f32, f32, f32) {
    let (min, max) = (r.min(g).min(b), r.max(g).max(b));
    let d = max - min;
    let hue = if d == 0.0 {
        0.0
    } else if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (hue * 60.0, min, max)
}

fn srgb_to_hsl(rgb: V3) -> V3 {
    let (mut hue, min, max) = srgb_to_hue(rgb);
    // `std::midpoint`.
    let l = (min + max) / 2.0;
    let mut s = if max == min || l == 0.0 || l == 1.0 { 0.0 } else { (max - l) / l.min(1.0 - l) };
    // Вне охвата насыщенность бывает отрицательной: оттенок поворачивается на 180°.
    if s < 0.0 {
        hue += 180.0;
        s = -s;
    }
    if hue >= 360.0 {
        hue -= 360.0;
    }
    [hue, s, l]
}

fn srgb_to_hwb(rgb: V3) -> V3 {
    let (hue, min, max) = srgb_to_hue(rgb);
    [if hue >= 360.0 { hue - 360.0 } else { hue }, min, 1.0 - max]
}
