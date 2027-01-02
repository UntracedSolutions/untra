//! Картинки боксов: слои `background-image` и `mask-image`, содержимое замещаемых элементов.

use untra_gfx::{self as gfx, Item};
use untra_layout::{BoxRects, LayerSource, NaturalSize, PaintImages};

use super::{ClipRect, rect};
use crate::paint_images::Reader;
use crate::style;

/// Откуда картинка бокса: содержимое замещаемого элемента (`inherited` — наследуемое им от
/// элемента, у встроенного `<svg>`) или `url()` стиля (`cors` — запрос с CORS `anonymous`,
/// `mask-image`).
#[derive(Clone, Copy)]
pub(crate) enum ImageSource<'a> {
    Content { inherited: &'a [(String, String)] },
    Style { url: &'a str, cors: bool },
}

/// Картинка и её собственные размеры для элемента; `None` — недоступна (не загружена, ошибка).
pub(crate) type Fetch<'a> = dyn FnMut(u32, ImageSource<'_>) -> Option<(gfx::Image, NaturalSize)> + 'a;

/// Команда вложенного кадра замещаемого элемента и его прямоугольники; `None` — не владелец кадра.
pub(crate) type FrameItem<'a> = dyn FnMut(&PaintImages<'_>, &BoxRects) -> Option<Item<'static>> + 'a;

/// Картинка элемента `el` для отрисовки (`fetch` у [`display_list`]).
pub(crate) fn fetch_image(tree: &style::LTree<'_, '_, '_>, el: u32, src: ImageSource<'_>) -> Option<(gfx::Image, NaturalSize)> {
    image_for(tree, el, src, Reader::Page)
}

pub(super) fn image_for(tree: &style::LTree<'_, '_, '_>, el: u32, src: ImageSource<'_>, reader: Reader) -> Option<(gfx::Image, NaturalSize)> {
    tree.with_element(el, |cx, node| match src {
        ImageSource::Content { .. } if node.is_html_element("img") => crate::paint_images::element_image(cx, node, reader),
        ImageSource::Content { .. } if node.is_html_element("canvas") => crate::bitmap::canvas_content(cx, node),
        ImageSource::Content { inherited } => crate::paint_images::inline_svg(cx, node, inherited),
        ImageSource::Style { url, cors } => crate::paint_images::style_image(cx, node, url, cors, reader),
    })
    .flatten()
}

/// Серая рамка на месте `img` без изображения (Blink `ImagePainter::PaintReplaced`: `!HasImage()`,
/// `Color::kLightGray` в 1 px внутри поля содержимого больше 2×2). Идущая загрузка и ошибка —
/// изображение есть, рамки нет; картинка из `content` — тоже (`LayoutImageResourceStyleImage`).
pub(crate) fn missing_outline(tree: &style::LTree<'_, '_, '_>, p: &PaintImages<'_>, rects: &BoxRects) -> Option<Item<'static>> {
    use crate::image_size::{Content, content_of};
    let size = p.content_box.size;
    if size.width.to_f32() <= 2.0 || size.height.to_f32() <= 2.0 || p.images.content.as_ref().is_some_and(|c| c.from_style) {
        return None;
    }
    tree.with_element(p.el, |cx, node| node.is_html_element("img") && content_of(cx, node) == Content::Empty)
        .filter(|&missing| missing)?;
    let gray = gfx::Rgba { r: 192, g: 192, b: 192, a: 255 };
    Some(Item::Border(gfx::Border { rect: rects.content, widths: [1.0; 4], colors: [gray; 4], styles: [gfx::BorderStyle::Solid; 4] }))
}

/// Что рисовать из картинок бокса.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    /// Слои `background-image`.
    Background,
    /// Содержимое замещаемого элемента.
    Content,
    /// Слои `mask-image`.
    Mask,
}

/// Слои фона и маски — снизу вверх (первый в списке CSS — верхний) по геометрии
/// `BackgroundImageGeometry`; содержимое — по `object-fit` в поле содержимого (Blink
/// `ImagePainter::PaintReplaced`).
pub(super) fn paint(
    out: &mut Vec<Item<'_>>,
    p: &PaintImages<'_>,
    shift: (f32, f32),
    viewport: ClipRect,
    layer: Layer,
    fetch: &mut Fetch<'_>,
    frame: &mut FrameItem<'_>,
) {
    let rects = BoxRects { border: rect(p.border_box, shift), padding: rect(p.padding_box, shift), content: rect(p.content_box, shift) };
    let sampling = if p.images.pixelated { gfx::Sampling::Pixelated } else { gfx::Sampling::Smooth };
    let layers = match layer {
        Layer::Background => &p.images.background,
        Layer::Mask => &p.images.mask,
        Layer::Content => {
            let Some(content) = &p.images.content else { return };
            let source = match &content.source {
                None => ImageSource::Content { inherited: &content.inherited },
                Some(LayerSource::Url(url)) => ImageSource::Style { url, cors: false },
                Some(LayerSource::Gradient(g)) => {
                    let dest = rects.content;
                    if let Some(image) = g.image((dest.width, dest.height)) {
                        out.push(Item::Image { image, dest, clip: Some(dest), sampling });
                    }
                    return;
                }
            };
            if let Some((image, natural)) = fetch(p.el, source) {
                let dest = content.place(rects.content, natural);
                out.push(Item::Image { image, dest, clip: Some(rects.content), sampling });
            } else if content.source.is_none() {
                out.extend(frame(p, &rects));
            }
            return;
        }
    };
    let viewport = (!p.unfixed).then_some(viewport);
    for l in layers.iter().rev() {
        let url = match &l.source {
            LayerSource::Url(url) => url,
            LayerSource::Gradient(g) => {
                if let Some((t, size)) = l.place_generated(&rects, viewport)
                    && let Some(image) = g.image(size)
                {
                    out.push(Item::ImageTiled { image, area: t.area, tile: t.tile, spacing: t.spacing, sampling });
                }
                continue;
            }
        };
        let Some((image, natural)) = fetch(p.el, ImageSource::Style { url, cors: layer == Layer::Mask }) else { continue };
        if let Some(t) = l.place(&rects, natural, viewport) {
            out.push(Item::ImageTiled { image, area: t.area, tile: t.tile, spacing: t.spacing, sampling });
        }
    }
}
