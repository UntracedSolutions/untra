//! Снимок страницы в пикселях (CDP `Page.captureScreenshot`, ADR 064): раскладка документа,
//! команды отрисовки `untra-layout` → список отображения `untra-gfx`, растр и PNG/JPEG/WebP.

use std::sync::Arc;

use crate::Window;
use crate::paint_images::Reader;
use crate::style;
use untra_gfx::{self as gfx, DisplayList, Item};
use untra_js::{Gc, Scope};
use untra_layout::{Color, DocumentText, PaintItem, PhysicalRect};

pub use cost::capture_counts_for_testing;
pub use untra_gfx::{MAX_JPEG_QUALITY, Rect as ClipRect, Rgba};
use untra_gfx::show::Recorded;
use untra_gfx::stages::{self, Stage};

mod boxes;
mod cost;
mod cull;
mod decoration;
mod frames;
mod images;
mod scrollbar;
mod shadow;
mod text;
mod transform;

pub use frames::FrameShots;
use frames::{Holes, Viewing};
use images::{Fetch, FrameItem, Layer, image_for};
pub(crate) use images::{ImageSource, fetch_image, missing_outline};
pub(crate) use scrollbar::Theme as ScrollbarTheme;

/// Формат снимка (`Page.captureScreenshot` `format`, `quality` — у JPEG и WebP; WebP 100 — без потерь).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotFormat {
    Png,
    Jpeg { quality: u8 },
    Webp { quality: u8 },
}

/// Параметры снимка. `clip` — область в CSS px документа (без него — окно просмотра или, при
/// `capture_beyond_viewport`, весь документ); `scale` — множитель `clip.scale` (без `clip` — 1),
/// пиксели результата — CSS px × `scale` × `devicePixelRatio` окна; `background_override` —
/// базовый цвет окна под фоном холста (`Emulation.setDefaultBackgroundColorOverride`; `None` —
/// белый, как у Chrome).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenshotParams {
    pub clip: Option<ClipRect>,
    pub scale: f64,
    pub format: ScreenshotFormat,
    pub capture_beyond_viewport: bool,
    pub background_override: Option<Rgba>,
}

impl Default for ScreenshotParams {
    fn default() -> Self {
        ScreenshotParams { clip: None, scale: 1.0, format: ScreenshotFormat::Png, capture_beyond_viewport: false, background_override: None }
    }
}

/// Пиксели снимка: RGBA8 без премультипликации, строки сверху вниз без выравнивания.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenshotImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl ScreenshotImage {
    /// Пиксель `(x, y)`; `None` вне изображения.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[i..i + 4].try_into().ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenshotError {
    /// Размер или масштаб области не больше нуля либо не конечен, качество JPEG или WebP вне `0..=100`.
    InvalidParams,
    /// У документа нет окна с профилем, таблицы агента или раскладки.
    NoLayout,
    /// Больше предела растра по стороне или площади (`untra_gfx::MAX_SIDE`, `MAX_PIXELS`).
    TooLarge { width: u64, height: u64 },
    /// Растр вернул ошибку.
    Raster(String),
    /// Кодировщик вернул ошибку (`ScreenshotCaptured`, `page_handler.cc`).
    Encode,
}

impl std::fmt::Display for ScreenshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScreenshotError::InvalidParams => f.write_str("Invalid parameters"),
            ScreenshotError::NoLayout => f.write_str("Unable to capture screenshot"),
            ScreenshotError::TooLarge { width, height } => write!(f, "Unable to capture screenshot: {width}x{height} is too large"),
            ScreenshotError::Encode => f.write_str("Unable to encode screenshot"),
            ScreenshotError::Raster(e) => write!(f, "Unable to capture screenshot: {e}"),
        }
    }
}

impl std::error::Error for ScreenshotError {}

/// Базовый цвет окна без переопределения (Chrome headless: непрозрачный белый).
const WHITE: Rgba = Rgba::new(255, 255, 255, 255);

/// Снимок окна `window` в формате `p.format`. Раскладка обновляется перед снимком; при
/// `capture_beyond_viewport` документ раскладывается с окном просмотра размером в документ
/// (Chrome на время снимка растягивает вид), прокрутка окна и контейнеров после снимка — прежняя.
/// Без `clip` и `capture_beyond_viewport` — окно просмотра с текущей прокруткой.
pub fn capture_screenshot<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    p: &ScreenshotParams,
) -> Result<Vec<u8>, ScreenshotError> {
    let t0 = std::time::Instant::now();
    let pixels = capture(cx, window, p)?;
    let t = stages::span(Stage::Raster);
    let out = match p.format {
        ScreenshotFormat::Png => gfx::encode_png(&pixels),
        ScreenshotFormat::Jpeg { quality } => gfx::encode_jpeg(&pixels, quality),
        ScreenshotFormat::Webp { quality } => gfx::encode_webp(&pixels, quality),
    }
    .map_err(raster_error);
    drop(t);
    if stages::enabled() {
        stages::report(&format!("screenshot {}x{}", pixels.width(), pixels.height()), t0.elapsed());
    }
    out
}

/// Пиксели снимка без кодирования (как [`capture_screenshot`]; `p.format` только проверяется).
pub fn capture_screenshot_pixels<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    p: &ScreenshotParams,
) -> Result<ScreenshotImage, ScreenshotError> {
    let px = capture(cx, window, p)?;
    Ok(ScreenshotImage { width: px.width(), height: px.height(), rgba: px.data().to_vec() })
}

fn capture<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, p: &ScreenshotParams) -> Result<gfx::Pixels, ScreenshotError> {
    let finite_pos = |v: f32| v.is_finite() && v > 0.0;
    if !(p.scale.is_finite() && p.scale > 0.0)
        || p.clip.is_some_and(|c| !finite_pos(c.width) || !finite_pos(c.height) || !c.x.is_finite() || !c.y.is_finite())
        || matches!(p.format, ScreenshotFormat::Jpeg { quality } if quality > MAX_JPEG_QUALITY)
        || matches!(p.format, ScreenshotFormat::Webp { quality } if quality > gfx::MAX_WEBP_QUALITY)
    {
        return Err(ScreenshotError::InvalidParams);
    }
    let scale = (p.scale * window.device_scale()) as f32;
    let profile = window.profile().ok_or(ScreenshotError::NoLayout)?.clone();
    let measure = style::text_measure(&profile);
    let faces = crate::fonts::DocFonts::new(window);
    let text = measure.as_ref().as_ref().map(|g| g.with_selector(&faces));
    let bars = ScrollbarTheme::new(&profile, measure.as_ref().as_ref());
    let background = p.background_override.unwrap_or(WHITE);
    let dark_blank = crate::color_scheme::dark_blank(cx, window);
    let holes = Holes::new(cx);
    let build = |l: &untra_layout::Layout, tree: &style::LTree<'_, '_, '_>, items: Vec<PaintItem<'_>>, area: ClipRect, shift: (f32, f32)| {
        let mut fetch = |el: u32, src: ImageSource<'_>| fetch_image(tree, el, src);
        let vp = l.viewport();
        let viewport = ClipRect::new(shift.0, shift.1, vp.width.to_f32(), vp.height.to_f32());
        let mut frame = |p: &untra_layout::PaintImages<'_>, r: &untra_layout::BoxRects| holes.item(tree, p, r).or_else(|| missing_outline(tree, p, r));
        let _t = stages::span(Stage::Paint);
        let canvas = l.canvas_background().and_then(|c| c.color);
        let grouped = canvas_in_group(&items);
        let background = crate::color_scheme::window_ground(background, dark_blank || l.dark_root());
        let ground = canvas.filter(|_| !grouped).map_or(background, |c| blend(background, c));
        (display_list(l, &items, grouped, area, shift, viewport, text.as_ref(), &bars, &mut fetch, &mut frame), area, ground)
    };
    if window.child_frame(cx, 0).is_some() {
        // Картинки `data:` кадров — у зрителя (`frames::page`).
        crate::paint_images::next_view();
    }
    let _held;
    let (list, area, ground) = if p.capture_beyond_viewport {
        let size = style::window_paint(cx, window, None, |l, tree, scroll| (document_size(l, tree), scroll.clone()))
            .ok_or(ScreenshotError::NoLayout)?;
        let ((w, h), saved) = size;
        let vp = (w.round().max(1.0) as u32, h.round().max(1.0) as u32);
        frames::measure(cx, window);
        _held = crate::frame_view::hold();
        style::window_paint(cx, window, Some(vp), |l, tree, scroll| {
            let (dw, dh) = document_size(l, tree);
            let area = p.clip.unwrap_or(ClipRect::new(0.0, 0.0, dw, dh));
            let r = build(l, tree, paint_screen(l, tree, scroll, text.as_ref().map(|t| (t, scale))), area, (0.0, 0.0));
            *scroll = saved;
            r
        })
    } else {
        style::window_paint(cx, window, None, |l, tree, scroll| {
            let o = l.window_scroll(scroll);
            let (sx, sy) = (o.x as f32, o.y as f32);
            let vp = l.viewport();
            let area = p.clip.unwrap_or(ClipRect::new(sx, sy, vp.width.to_f32(), vp.height.to_f32()));
            let mut items = paint_screen(l, tree, scroll, text.as_ref().map(|t| (t, scale)));
            // Снимок с `clip` Chrome снимает без полос окна, как и `captureBeyondViewport`.
            if p.clip.is_none() {
                items.extend(l.paint_window_scrollbars(scroll, None));
            }
            build(l, tree, items, area, (sx, sy))
        })
    }
    .ok_or(ScreenshotError::NoLayout)?;
    gfx::rasterize_with(&list, area, scale, Some(ground), &mut |id, slot| frames::page(cx, &holes, id, slot)).map_err(raster_error)
}

/// Какую раскладку можно взять кадру зрителя ([`capture_frame`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureLayout {
    /// Только готовую раскладку страницы.
    Ready,
    /// Отстала от документа — посчитать отдельную, раскладкой зрителя: столько же, сколько стоит
    /// полная раскладка страницы.
    Allow,
}

/// Кадр зрителя ([`capture_frame`]).
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub image: Recorded,
    /// У какого-то вложенного кадра готовой раскладки нет: на его месте прежняя запись или пусто.
    pub partial: bool,
}

/// Кадр окна просмотра `window` для зрителя (`--show`), записанный командами: текущая прокрутка,
/// пиксели — CSS px × `devicePixelRatio`, уменьшенные до `max_w` × `max_h` (масштаб не больше 1).
/// `Ok(None)` — готовой раскладки нет, а `layout` считать её не разрешает; вложенным кадрам её не
/// считают никогда ([`CapturedFrame::partial`]). Странице съём не
/// заметен в любой точке между задачами ([`style::window_view`]): ни состояние, ни события, ни
/// загрузки, ни счётчики версий он не меняет, скрипты не исполняет. `shots` — записи вложенных
/// кадров с прошлых съёмов этой страницы.
pub fn capture_frame<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    max_w: u32,
    max_h: u32,
    layout: CaptureLayout,
    shots: &FrameShots,
) -> Result<Option<CapturedFrame>, ScreenshotError> {
    let cost = cost::Capture::start();
    let listing = cost::listing();
    let dpr = window.device_scale();
    let profile = window.profile().ok_or(ScreenshotError::NoLayout)?.clone();
    let measure = style::text_measure(&profile);
    let faces = crate::fonts::ViewedFonts::new(window);
    let text = measure.as_ref().as_ref().map(|g| g.with_selector(&faces));
    let bars = ScrollbarTheme::new(&profile, measure.as_ref().as_ref());
    crate::paint_images::next_view();
    shots.prune(cx, window);
    let holes = Holes::new(cx);
    let dark_blank = crate::color_scheme::dark_blank(cx, window);
    let view = style::window_view(cx, window, None, layout, |l, fresh, tree, scroll| {
        let o = l.window_scroll(scroll);
        let vp = l.viewport();
        let shift = (o.x as f32, o.y as f32);
        let area = ClipRect::new(shift.0, shift.1, vp.width.to_f32(), vp.height.to_f32());
        let fit = |max: u32, side: f32| f64::from(max) / (f64::from(side) * dpr);
        let scale = (dpr * fit(max_w, area.width).min(fit(max_h, area.height)).min(1.0)) as f32;
        let mut items = {
            let _t = stages::span(Stage::Paint);
            l.paint_screen_with(tree, scroll, fresh, text.as_ref().map(|t| (t, scale)))
        };
        items.extend(l.paint_window_scrollbars(scroll, fresh));
        let mut fetch = |el: u32, src: ImageSource<'_>| image_for(tree, el, src, Reader::Viewer);
        let mut frame = |p: &untra_layout::PaintImages<'_>, r: &untra_layout::BoxRects| holes.item(tree, p, r).or_else(|| missing_outline(tree, p, r));
        let canvas = fresh.map_or_else(|| l.canvas_background(), |f| f.canvas_background());
        let grouped = canvas_in_group(&items);
        let dark = dark_blank || fresh.map_or_else(|| l.dark_root(), |f| f.dark_root());
        let base = crate::color_scheme::window_ground(WHITE, dark);
        let ground = canvas.and_then(|c| c.color).filter(|_| !grouped).map_or(base, |c| blend(base, c));
        let cull = cull::Cull::to(area, scale, faces.size_adjust());
        let color = l.canvas_background().and_then(|c| c.color);
        (listed(color, &items, grouped, area, shift, area, text.as_ref(), &bars, &mut fetch, &mut frame, cull), area, scale, ground)
    });
    let Some((list, area, scale, ground)) = view.ok_or(ScreenshotError::NoLayout)? else {
        if Window::viewport_size(window, cx).is_some_and(|vp| style::view_ready(cx, window, vp)) {
            shots.refused();
        }
        return Ok(None);
    };
    drop(listing);
    let viewing = Viewing::new(shots);
    let image = gfx::record_with(&list, area, scale, ground, &mut |id, slot| viewing.frame(cx, &holes, id, slot)).map_err(raster_error)?;
    cost.finish();
    Ok(Some(CapturedFrame { image, partial: viewing.finish() }))
}

/// Команды отрисовки документа для снимка под таймером стадии `paint`.
fn paint_screen<'l, T: untra_layout::LayoutTree>(
    l: &'l untra_layout::Layout,
    tree: &T,
    scroll: &untra_layout::ScrollState,
    text: Option<(&DocumentText<'_>, f32)>,
) -> Vec<PaintItem<'l>> {
    let _t = stages::span(Stage::Paint);
    l.paint_screen_with(tree, scroll, None, text)
}

/// То же для печати: плоскости 3D-сцен — в порядке документа.
pub(crate) fn paint<'l, T: untra_layout::LayoutTree>(
    l: &'l untra_layout::Layout,
    tree: &T,
    scroll: &untra_layout::ScrollState,
) -> Vec<PaintItem<'l>> {
    let _t = stages::span(Stage::Paint);
    l.paint(tree, scroll)
}

fn raster_error(e: gfx::RasterError) -> ScreenshotError {
    match e {
        gfx::RasterError::TooLarge { width, height } => ScreenshotError::TooLarge { width, height },
        gfx::RasterError::BadScale | gfx::RasterError::Empty | gfx::RasterError::BadQuality => ScreenshotError::InvalidParams,
        gfx::RasterError::Encode => ScreenshotError::Encode,
        e => ScreenshotError::Raster(e.to_string()),
    }
}

/// Размер содержимого окна (`scrollWidth`/`scrollHeight` элемента прокрутки окна); без него
/// (quirks, `body` — контейнер прокрутки) — окно просмотра.
pub(crate) fn document_size<T: untra_layout::LayoutTree>(l: &untra_layout::Layout, tree: &T) -> (f32, f32) {
    let vp = l.viewport();
    let s = l.scrolling_element(tree).map(|el| l.scroll_size(tree, el));
    match s {
        Some(s) => (s.width.to_f32().max(vp.width.to_f32()), s.height.to_f32().max(vp.height.to_f32())),
        None => (vp.width.to_f32(), vp.height.to_f32()),
    }
}

/// Список отображения по командам отрисовки: координаты документа; у команд `fixed` (от начала
/// окна) прибавлена прокрутка окна `shift`. Под всем — фон холста (CSS Backgrounds 3 §2.11.2)
/// на всю область `area`. Текст — отрезками по шрифтам, которыми его мерила раскладка (грани
/// документа и запасные, Blink `ShapeResultBloberizer`); без шрифтов профиля (`text` — `None`) не
/// рисуется. `viewport` — окно в координатах документа (`background-attachment: fixed`), картинки — от `fetch`.
/// `canvas` — рисовать ли фон холста: снимок уже сложил его с базовым цветом окна ([`blend`]), печать
/// рисует сама (без фона — нет): базовый цвет у неё прозрачный (`PaintRootElementGroup`).
/// `frame` — команда вложенного кадра замещаемого элемента.
#[allow(clippy::too_many_arguments)]
pub(crate) fn display_list<'f>(
    l: &untra_layout::Layout,
    items: &[PaintItem<'_>],
    canvas: bool,
    area: ClipRect,
    shift: (f32, f32),
    viewport: ClipRect,
    text: Option<&DocumentText<'f>>,
    bars: &ScrollbarTheme<'f>,
    fetch: &mut Fetch<'_>,
    frame: &mut FrameItem<'_>,
) -> DisplayList<'f> {
    let color = l.canvas_background().and_then(|c| c.color);
    listed(color, items, canvas, area, shift, viewport, text, bars, fetch, frame, cull::Cull::off())
}

/// [`display_list`] без того, что отсеивает `cull`; `color` — фон холста.
#[allow(clippy::too_many_arguments)]
fn listed<'f>(
    color: Option<Color>,
    items: &[PaintItem<'_>],
    canvas: bool,
    area: ClipRect,
    shift: (f32, f32),
    viewport: ClipRect,
    text: Option<&DocumentText<'f>>,
    bars: &ScrollbarTheme<'f>,
    fetch: &mut Fetch<'_>,
    frame: &mut FrameItem<'_>,
    mut cull: cull::Cull,
) -> DisplayList<'f> {
    let mut out = Vec::with_capacity(items.len() + 1);
    if canvas
        && !canvas_in_group(items)
        && let Some(color) = color
    {
        out.push(Item::Fill { rect: area, color: rgba(color) });
    }
    let at = |fixed: bool| if fixed { shift } else { (0.0, 0.0) };
    let (mut planes, mut groups, mut twice) = (Vec::new(), Vec::new(), Vec::new());
    // Картинки мимо кадра не берутся; вложенный кадр остаётся: его место помнит [`Holes`].
    let mut unseen = |_: u32, _: ImageSource<'_>| None;
    let mut items = items.iter().peekable();
    while let Some(item) = items.next() {
        cull.step(item, at);
        match item {
            PaintItem::Box(b) => {
                let pictures = match items.next_if(|i| matches!(i, PaintItem::Images(p) if p.el == b.el)) {
                    Some(PaintItem::Images(p)) => Some(p),
                    _ => None,
                };
                let hidden = pictures.is_some_and(|p| cull.hides_images(p, at(p.fixed)));
                let fetch: &mut Fetch<'_> = if hidden { &mut unseen } else { &mut *fetch };
                boxes::paint(&mut out, b, at(b.fixed), pictures, viewport, fetch, frame);
            }
            PaintItem::Text(t) => {
                if let Some(text) = text
                    && !cull.hides_text(t, at(t.fixed))
                {
                    text::paint(&mut out, t, at(t.fixed), text);
                }
            }
            PaintItem::ClipBegin(c) => out.push(boxes::clip(c, at(c.fixed))),
            PaintItem::ClipPolygon { points, fixed } => {
                let (dx, dy) = at(*fixed);
                out.push(Item::PushClipPolygon(points.iter().map(|&(x, y)| (x + dx, y + dy)).collect()));
            }
            PaintItem::ClipEnd => out.push(Item::PopClip),
            PaintItem::Scrollbars(b) => out.push(bars.item(b, at(b.fixed))),
            PaintItem::OpacityBegin { opacity, surface, .. } => {
                groups.push(transform::group(&mut out, *surface));
                out.push(Item::PushOpacity(*opacity));
            }
            PaintItem::BlendBegin { opacity, blend, surface, clip, .. } => {
                out.extend(clip.iter().map(|c| boxes::clip(c, at(c.fixed))));
                twice.push(clip.is_some());
                groups.push(transform::group(&mut out, *surface));
                out.push(Item::PushBlend(*blend, *opacity));
            }
            PaintItem::OpacityEnd | PaintItem::BlendEnd => {
                out.push(if matches!(item, PaintItem::OpacityEnd) { Item::PopOpacity } else { Item::PopBlend });
                if groups.pop().unwrap_or(false) {
                    out.push(Item::PopSurface);
                }
                if matches!(item, PaintItem::BlendEnd) && twice.pop().unwrap_or(false) {
                    out.push(Item::PopClip);
                }
            }
            PaintItem::FilterBegin { filter, .. } => out.push(Item::PushFilter(Arc::clone(filter))),
            PaintItem::FilterEnd => out.push(Item::PopFilter),
            PaintItem::Canvas { rect: r, color } => {
                if canvas {
                    out.push(Item::Fill { rect: unite(rect(*r, (0.0, 0.0)), area), color: rgba(*color) });
                }
            }
            PaintItem::TransformBegin { matrix, origin, surface, fixed, .. } => {
                let shift = at(*fixed);
                out.push(match surface {
                    Some(s) => transform::surface(matrix, s, shift),
                    None => transform::begin(matrix, *origin, shift),
                });
                planes.push(surface.is_some());
            }
            PaintItem::TransformEnd => {
                out.push(if planes.pop().unwrap_or(false) { Item::PopSurface } else { Item::PopTransform });
            }
            PaintItem::Images(p) => {
                let fetch: &mut Fetch<'_> = if cull.hides_images(p, at(p.fixed)) { &mut unseen } else { &mut *fetch };
                for layer in [Layer::Background, Layer::Content] {
                    boxes::layers(&mut out, p, at(p.fixed), viewport, boxes::alone(p, layer), fetch, frame);
                }
            }
            PaintItem::MaskBegin { .. } => out.push(Item::PushMask),
            PaintItem::MaskEnd(p) => {
                out.push(Item::MaskLayer);
                boxes::layers(&mut out, p, at(p.fixed), viewport, boxes::alone(p, Layer::Mask), fetch, frame);
                out.push(Item::PopMask);
            }
        }
    }
    DisplayList { items: out }
}

/// Фон холста — командой внутри группы корня: до первого бокса только скобки.
fn canvas_in_group(items: &[PaintItem<'_>]) -> bool {
    items
        .iter()
        .take_while(|i| !matches!(i, PaintItem::Box(_) | PaintItem::Text(_) | PaintItem::Images(_)))
        .any(|i| matches!(i, PaintItem::Canvas { .. }))
}

/// Фон холста всегда включает видимую область (`background_rect.Unite`, view_painter.cc:124): она
/// больше документа на полосы прокрутки и на дробную часть места кадра.
fn unite(a: ClipRect, b: ClipRect) -> ClipRect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    ClipRect::new(x, y, (a.x + a.width).max(b.x + b.width) - x, (a.y + a.height).max(b.y + b.height) - y)
}

fn rect(r: PhysicalRect, (dx, dy): (f32, f32)) -> ClipRect {
    ClipRect::new(r.offset.left.to_f32() + dx, r.offset.top.to_f32() + dy, r.size.width.to_f32(), r.size.height.to_f32())
}

/// Фон холста на базовом цвете окна (`base_background_color.Blend(root_element_background_color)`,
/// view_painter.cc:415; `Color::Blend`, color.cc:1279): одна заливка суммой, а не две — округление
/// другое.
fn blend(base: Rgba, over: Color) -> Rgba {
    if base.a == 0 || over.a >= 1.0 {
        return rgba(over);
    }
    if over.a <= 0.0 {
        return base;
    }
    let base_alpha = f32::from(base.a) / 255.0;
    let rest = 1.0 - over.a;
    let alpha = base_alpha * rest + over.a;
    let ch = |b: u8, c: f32| (f32::from(b) / 255.0 * base_alpha * rest + c / 255.0 * over.a) * (1.0 / alpha) * 255.0;
    rgba(Color { r: ch(base.r, over.r), g: ch(base.g, over.g), b: ch(base.b, over.b), a: alpha })
}

/// Каналы 0–255 и альфа 0–1 вычисленного значения → RGBA8.
pub(crate) fn rgba(c: Color) -> Rgba {
    let ch = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    Rgba::new(ch(c.r), ch(c.g), ch(c.b), ch(c.a * 255.0))
}
