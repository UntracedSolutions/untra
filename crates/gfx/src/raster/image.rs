//! Команды картинок списка отображения: `Item::Image`, `Item::ImageTiled`.

use skia_safe as sk;
use sk::{ClipOp, Paint};

use super::{Map, Rect, Sampling};
use crate::gradient::GradientImage;
use crate::image::Image;

/// `GraphicsContext::DrawImage` (`ImagePainter::PaintIntoRect`): растровая — `drawImageRect` в
/// привязанный к пикселям `dest`; SVG — документ с размером контейнера `dest`
/// (`SVGImage::DrawForContainer`), обрезанный по `dest`.
pub(super) fn draw_image(canvas: &sk::Canvas, map: Map, image: &Image, dest: Rect, clip: Option<Rect>, sampling: Sampling) {
    if !(dest.width > 0.0 && dest.height > 0.0) {
        return;
    }
    let save = canvas.save();
    if let Some(c) = clip {
        canvas.clip_irect(map.irect(c).sk_irect(), ClipOp::Intersect);
    }
    let d = map.irect(dest);
    let dr = sk::Rect::new(d.l as f32, d.t as f32, d.r as f32, d.b as f32);
    if let Some(img) = image.raster() {
        let mut p = Paint::default();
        p.set_anti_alias(false);
        canvas.draw_image_rect_with_sampling_options(img, None, dr, sampling.sk(), &p);
    } else if let Some(doc) = image.svg() {
        canvas.clip_rect(dr, ClipOp::Intersect, false);
        canvas.translate((dr.left, dr.top));
        canvas.scale((map.s, map.s));
        doc.render_held(canvas, dr.width() / map.s, dr.height() / map.s);
    }
    canvas.restore_to_count(save);
}

/// `Image::DrawPattern` (platform/graphics/image.cc): шейдер плитки с локальной матрицей
/// `translate(tile) × scale(tile / natural)`; по оси, где `area` целиком внутри одной плитки, —
/// `kClamp`, иначе `kRepeat` (`ComputeTileMode`); с промежутком или для SVG — шейдер записи
/// (`PaintShader::MakePaintRecord`) с плиткой `tile + spacing`.
pub(super) fn draw_tiled(canvas: &sk::Canvas, map: Map, image: &Image, area: Rect, tile: Rect, spacing: (f32, f32), sampling: Sampling) {
    if !(tile.width > 0.0 && tile.height > 0.0 && area.width > 0.0 && area.height > 0.0) {
        return;
    }
    let a = map.irect(area);
    let ar = sk::Rect::new(a.l as f32, a.t as f32, a.r as f32, a.b as f32);
    let t = map.rect(tile);
    let (sx, sy) = (spacing.0.max(0.0) * map.s, spacing.1.max(0.0) * map.s);
    if let Some(g) = image.gradient() {
        return draw_gradient(canvas, g, ar, t, (sx, sy));
    }
    let mode = |lo: f32, hi: f32, t0: f32, t1: f32, sp: f32| {
        if sp == 0.0 && lo >= t0 && hi <= t1 { sk::TileMode::Clamp } else { sk::TileMode::Repeat }
    };
    let modes = (mode(ar.left, ar.right, t.left, t.right, sx), mode(ar.top, ar.bottom, t.top, t.bottom, sy));
    let shader = match (image.raster(), image.svg()) {
        (Some(img), _) if sx == 0.0 && sy == 0.0 => {
            let mut m = sk::Matrix::translate((t.left, t.top));
            m.pre_scale((t.width() / img.width() as f32, t.height() / img.height() as f32), None);
            img.to_shader(modes, sampling.sk(), &m)
        }
        (raster, svg) => {
            let mut rec = sk::PictureRecorder::new();
            let bounds = sk::Rect::from_wh(t.width() + sx, t.height() + sy);
            let c = rec.begin_recording(bounds, false);
            if let Some(img) = raster {
                let mut p = Paint::default();
                p.set_anti_alias(false);
                c.draw_image_rect_with_sampling_options(img, None, sk::Rect::from_wh(t.width(), t.height()), sampling.sk(), &p);
            } else if let Some(doc) = svg {
                c.clip_rect(sk::Rect::from_wh(t.width(), t.height()), ClipOp::Intersect, false);
                c.scale((map.s, map.s));
                doc.render(c, tile.width, tile.height);
            }
            let Some(pic) = rec.finish_recording_as_picture(Some(&bounds)) else { return };
            let m = sk::Matrix::translate((t.left, t.top));
            picture_shader(&pic, modes, &m, &bounds)
        }
    };
    let Some(shader) = shader else { return };
    let mut p = Paint::default();
    p.set_anti_alias(false);
    p.set_shader(shader);
    canvas.draw_rect(ar, &p);
}

/// Градиент: область внутри одной плитки — шейдером напрямую (`GradientGeneratedImage::Draw`),
/// иначе повтором записи плитки (`GeneratedImage::DrawPattern`); `t` — плитка в пикселях.
fn draw_gradient(canvas: &sk::Canvas, g: &GradientImage, area: sk::Rect, t: sk::Rect, (sx, sy): (f32, f32)) {
    if !(g.size.0 > 0.0 && g.size.1 > 0.0) {
        return;
    }
    let scale = (t.width() / g.size.0, t.height() / g.size.1);
    let mut p = Paint::default();
    if area.left >= t.left && area.top >= t.top && area.right <= t.right && area.bottom <= t.bottom {
        let mut m = sk::Matrix::translate((t.left, t.top));
        m.pre_scale(scale, None);
        p.set_anti_alias(false);
        p.set_dither(true);
        p.set_shader(g.shader(&m));
        canvas.draw_rect(area, &p);
        return;
    }
    let mut rec = sk::PictureRecorder::new();
    let bounds = sk::Rect::from_wh(t.width() + sx, t.height() + sy);
    let c = rec.begin_recording(bounds, false);
    p.set_anti_alias(true);
    p.set_dither(true);
    p.set_shader(g.shader(&sk::Matrix::scale(scale)));
    c.draw_rect(sk::Rect::from_wh(t.width(), t.height()), &p);
    let Some(pic) = rec.finish_recording_as_picture(Some(&bounds)) else { return };
    let m = sk::Matrix::translate((t.left, t.top));
    let mut p = Paint::default();
    p.set_anti_alias(false);
    let Some(shader) = picture_shader(&pic, (sk::TileMode::Repeat, sk::TileMode::Repeat), &m, &bounds) else { return };
    p.set_shader(shader);
    canvas.draw_rect(area, &p);
}

/// Шейдер повтора записи; `None` — у матрицы нет обратной или плитка пуста: такого шейдера Skia не
/// создаёт (`SkPicture::makeShader`), а обёртка на этом падает.
fn picture_shader(pic: &sk::Picture, modes: (sk::TileMode, sk::TileMode), m: &sk::Matrix, tile: &sk::Rect) -> Option<sk::Shader> {
    (m.invert().is_some() && tile.is_finite() && !tile.is_empty()).then(|| pic.to_shader(modes, sk::FilterMode::Linear, m, Some(tile)))
}
