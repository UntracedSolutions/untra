//! Градиент как картинка плитки: ожидания — из `Gradient::CreateShaderInternal`
//! (platform/graphics/gradient.cc) и `GeneratedImage::DrawPattern` (generated_image.cc).

use untra_gfx::{
    DisplayList, GradientHue, GradientImage, GradientShape, GradientSpace, Image, Item, Pixels, Rect, Rgba, Sampling, rasterize,
};

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

fn horizontal(width: f32, stops: Vec<(f32, [f32; 4])>, repeat: bool) -> GradientImage {
    let shape = GradientShape::Linear { p0: (0.0, 0.0), p1: (width, 0.0) };
    GradientImage { size: (width, 10.0), shape, stops, space: GradientSpace::Srgb, hue: GradientHue::Shorter, repeat }
}

fn draw(g: GradientImage, area: Rect, tile: Rect, spacing: (f32, f32)) -> Pixels {
    let image = Image::from_gradient(g);
    let items = vec![Item::ImageTiled { image, area, tile, spacing, sampling: Sampling::Smooth }];
    rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 100.0, 10.0), 1.0, Some(Rgba::new(255, 255, 255, 255))).unwrap()
}

fn close(p: &Pixels, x: u32, want: [u8; 3]) {
    let c = p.pixel(x, 5).unwrap();
    let ok = c.r.abs_diff(want[0]) <= 2 && c.g.abs_diff(want[1]) <= 2 && c.b.abs_diff(want[2]) <= 2;
    assert!(ok, "x={x}: {c:?}, ожидалось {want:?}");
}

#[test]
fn single_tile() {
    let r = Rect::new(0.0, 0.0, 100.0, 10.0);
    let p = draw(horizontal(100.0, vec![(0.0, RED), (1.0, BLUE)], false), r, r, (0.0, 0.0));
    close(&p, 0, [254, 0, 1]);
    close(&p, 50, [126, 0, 129]);
    close(&p, 99, [1, 0, 254]);
}

/// Премультипликация: у прозрачного конца нет серой каймы.
#[test]
fn premultiplied() {
    let r = Rect::new(0.0, 0.0, 100.0, 10.0);
    let p = draw(horizontal(100.0, vec![(0.0, [0.0; 4]), (1.0, RED)], false), r, r, (0.0, 0.0));
    close(&p, 50, [255, 126, 126]);
}

#[test]
fn repeats_with_spacing() {
    let stops = vec![(0.0, RED), (0.5, RED), (0.5, BLUE), (1.0, BLUE)];
    let p = draw(horizontal(20.0, stops, false), Rect::new(0.0, 0.0, 100.0, 10.0), Rect::new(0.0, 0.0, 20.0, 10.0), (10.0, 0.0));
    for start in [0, 30, 60] {
        close(&p, start + 5, [255, 0, 0]);
        close(&p, start + 15, [0, 0, 255]);
        close(&p, start + 25, [255, 255, 255]);
    }
}

/// `FillSkiaStops`: одна остановка — сплошной цвет, в том числе у повтора.
#[test]
fn one_stop_is_solid() {
    let r = Rect::new(0.0, 0.0, 100.0, 10.0);
    for repeat in [false, true] {
        let p = draw(horizontal(100.0, vec![(0.2, BLUE)], repeat), r, r, (0.0, 0.0));
        close(&p, 1, [0, 0, 255]);
        close(&p, 90, [0, 0, 255]);
    }
}

/// Нечисловые цвет, точки и плитка: шейдера Skia не создаёт, снимок остаётся.
#[test]
fn non_finite_values_do_not_panic() {
    let r = Rect::new(0.0, 0.0, 100.0, 10.0);
    let bad = [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::MAX];
    let circle = |p: f32, r1: f32, aspect: f32| GradientShape::Radial { p0: (p, 0.0), r0: 0.0, p1: (p, 0.0), r1, aspect };
    for v in bad {
        let shapes = [
            GradientShape::Linear { p0: (v, 0.0), p1: (100.0, v) },
            GradientShape::Linear { p0: (0.0, 0.0), p1: (0.0, 0.0) },
            circle(v, 10.0, 1.0),
            circle(0.0, v, 1.0),
            circle(0.0, 10.0, v),
            GradientShape::Conic { center: (v, 0.0), rotation: 0.0, start: 0.0, end: 360.0 },
            GradientShape::Conic { center: (0.0, 0.0), rotation: v, start: 0.0, end: v },
        ];
        for shape in shapes {
            for color in [BLUE, [v; 4], [v, 0.0, 0.0, 1.0]] {
                for at in [1.0, v] {
                    let g = GradientImage { shape, ..horizontal(100.0, vec![(0.0, color), (at, color)], false) };
                    draw(g.clone(), r, r, (0.0, 0.0));
                    draw(g, r, Rect::new(0.0, 0.0, 30.0, 10.0), (0.0, 0.0));
                }
            }
        }
        let good = || horizontal(100.0, vec![(0.0, RED), (1.0, BLUE)], false);
        for (tile, spacing) in [(Rect::new(v, 0.0, 30.0, 10.0), 0.0), (Rect::new(0.0, 0.0, v, 10.0), 0.0), (Rect::new(0.0, 0.0, 30.0, 10.0), v)] {
            draw(good(), r, tile, (spacing, 0.0));
        }
    }
}
