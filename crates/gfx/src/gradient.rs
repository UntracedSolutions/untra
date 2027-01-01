//! Градиент как картинка (Blink `GradientGeneratedImage`, platform/graphics/gradient.cc).

use skia_safe as sk;
use sk::gradient::{self, interpolation as ip, shaders};

/// Линия, окружности или точка градиента в CSS px от угла картинки, углы — в градусах.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GradientShape {
    Linear { p0: (f32, f32), p1: (f32, f32) },
    /// `aspect` — ширина эллипса к высоте.
    Radial { p0: (f32, f32), r0: f32, p1: (f32, f32), r1: f32, aspect: f32 },
    /// `rotation` — от верха по часовой стрелке; `start`, `end` — углы позиций 0 и 1.
    Conic { center: (f32, f32), rotation: f32, start: f32, end: f32 },
}

/// Пространство интерполяции (`SkGradient::Interpolation::ColorSpace`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GradientSpace {
    Srgb,
    SrgbLinear,
    Lab,
    Oklab,
    Lch,
    Oklch,
    Hsl,
    Hwb,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
}

/// Путь по кругу оттенков.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GradientHue {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

/// Градиент размером `size` CSS px: остановки по возрастанию позиции, цвета — sRGB без
/// премультипликации, каналы могут выходить за `[0, 1]`.
#[derive(Clone, PartialEq, Debug)]
pub struct GradientImage {
    pub size: (f32, f32),
    pub shape: GradientShape,
    pub stops: Vec<(f32, [f32; 4])>,
    pub space: GradientSpace,
    pub hue: GradientHue,
    pub repeat: bool,
}

impl GradientImage {
    /// `Gradient::CreateShaderInternal`: края дополняются до 0 и 1 (`FillSkiaStops`), кроме
    /// `longer hue`; шейдера нет — сплошной последний цвет (`fallback_color`). Нечисловой цвет Skia
    /// сплошным не берёт: `None`, краска без шейдера.
    pub(crate) fn shader(&self, local: &sk::Matrix) -> Option<sk::Shader> {
        let mut pos: Vec<f32> = Vec::with_capacity(self.stops.len() + 2);
        let mut colors: Vec<sk::Color4f> = Vec::with_capacity(self.stops.len() + 2);
        let pad = self.hue != GradientHue::Longer;
        if self.stops.is_empty() {
            pos.push(0.0);
            colors.push(sk::Color4f::new(0.0, 0.0, 0.0, 0.0));
        }
        for (i, &(at, [r, g, b, a])) in self.stops.iter().enumerate() {
            let c = sk::Color4f::new(r, g, b, a);
            if i == 0 && at > 0.0 && pad {
                pos.push(0.0);
                colors.push(c);
            }
            pos.push(at);
            colors.push(c);
        }
        let last = colors[colors.len() - 1];
        if pos[pos.len() - 1] < 1.0 && pad {
            pos.push(1.0);
            colors.push(last);
        }
        let interpolation = gradient::Interpolation {
            in_premul: ip::InPremul::Yes,
            color_space: match self.space {
                GradientSpace::Srgb => ip::ColorSpace::SRGB,
                GradientSpace::SrgbLinear => ip::ColorSpace::SRGBLinear,
                GradientSpace::Lab => ip::ColorSpace::Lab,
                GradientSpace::Oklab => ip::ColorSpace::OKLab,
                GradientSpace::Lch => ip::ColorSpace::LCH,
                GradientSpace::Oklch => ip::ColorSpace::OKLCH,
                GradientSpace::Hsl => ip::ColorSpace::HSL,
                GradientSpace::Hwb => ip::ColorSpace::HWB,
                GradientSpace::DisplayP3 => ip::ColorSpace::DisplayP3,
                GradientSpace::A98Rgb => ip::ColorSpace::A98RGB,
                GradientSpace::ProphotoRgb => ip::ColorSpace::ProphotoRGB,
                GradientSpace::Rec2020 => ip::ColorSpace::Rec2020,
            },
            hue_method: match self.hue {
                GradientHue::Shorter => ip::HueMethod::Shorter,
                GradientHue::Longer => ip::HueMethod::Longer,
                GradientHue::Increasing => ip::HueMethod::Increasing,
                GradientHue::Decreasing => ip::HueMethod::Decreasing,
            },
        };
        let tile = if self.repeat { sk::TileMode::Repeat } else { sk::TileMode::Clamp };
        let grad = gradient::Gradient::new(gradient::Colors::new(&colors, Some(&pos), tile, None), interpolation);
        let mut m = *local;
        let shader = match self.shape {
            GradientShape::Linear { p0, p1 } => shaders::linear_gradient((p0, p1), &grad, &m),
            GradientShape::Radial { p0, r0, p1, r1, aspect } => {
                if aspect != 1.0 {
                    m.pre_scale((1.0, 1.0 / aspect), sk::Point::from(p0));
                }
                shaders::two_point_conical_gradient((p0, r0.max(0.0)), (p1, r1.max(0.0)), &grad, &m)
            }
            GradientShape::Conic { center, rotation, start, end } => {
                // Углы Skia — от оси x, а не от y.
                m.pre_rotate(rotation - 90.0, sk::Point::from(center));
                shaders::sweep_gradient(center, (start, end), &grad, &m)
            }
        };
        let finite = last.as_array().iter().all(|v| v.is_finite());
        shader.or_else(|| finite.then(|| sk::shaders::color_in_space(last, sk::ColorSpace::new_srgb())))
    }
}
