//! `ImageBitmap`, `ImageBitmapRenderingContext` и `createImageBitmap` (Blink `core/imagebitmap`,
//! `modules/canvas/imagebitmap`). Пиксели — `untra_gfx::Pixels` (RGBA без премультипликации),
//! отсоединённый (`close()`, передача в контекст) `ImageBitmap` их не держит (`IsNeutered`).
//! Растр кадра контекста не копируется в растр холста: холст отдаёт его как исходник
//! (`toDataURL`, `drawImage`), как `GetImage()` у Blink.

use std::sync::Arc;

use crate::Dom;
use crate::canvas::{self, Context2D};
use crate::image_size::{self, Content, ImageSize};
use crate::node::{Node, dom_err};
use crate::offscreen_canvas::{self, Host, HostSlot};
use crate::paint_images;
use untra_bindings::{ImageBitmapMethods, ImageBitmapOptions, ImageBitmapRenderingContextMethods, PremultiplyAlpha};
use untra_gfx as gfx;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsPromise, Member, Root, Scope, Serialized, Trace, TracedPromise, Wrappable, WrapperSlot};

pub(crate) type Image = Arc<gfx::Pixels>;

#[derive(Trace)]
pub struct ImageBitmap {
    wrapper: WrapperSlot,
    /// `None` — отсоединён.
    #[no_trace]
    px: GcCell<Option<Image>>,
    /// Размер до отсоединения: `width`/`height` после `close()` — 0 (Blink `ImageBitmap::width`).
    #[no_trace]
    size: (u32, u32),
    /// Blink `StaticBitmapImage::OriginClean`: `false` — пиксели чужой картинки.
    #[no_trace]
    origin_clean: bool,
    /// Тип альфы картинки — `kPremul_SkAlphaType` (Blink `StaticBitmapImage::GetAlphaType`): `false` у
    /// `premultiplyAlpha: 'none'`. Пиксели хранятся без премультипликации; признак смотрит загрузка
    /// текстур WebGL.
    #[no_trace]
    premultiplied: bool,
}

impl Wrappable for ImageBitmap {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ImageBitmap"
    }
}

impl ImageBitmap {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, px: Image, origin_clean: bool, premultiplied: bool) -> Gc<'s, ImageBitmap> {
        let size = (px.width(), px.height());
        Gc::new(cx, ImageBitmap { wrapper: WrapperSlot::new(), px: GcCell::new(Some(px)), size, origin_clean, premultiplied })
    }

    pub(crate) fn origin_clean(&self) -> bool {
        self.origin_clean
    }

    pub(crate) fn premultiplied(&self) -> bool {
        self.premultiplied
    }

    /// Пиксели (`None` — отсоединён).
    pub(crate) fn image(&self, cx: &mut Scope<'_, '_>) -> Option<Image> {
        self.px.with(cx, |p| p.clone())
    }
}

impl ImageBitmapMethods<Dom> for ImageBitmap {
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if this.image(cx).is_some() { this.size.0 } else { 0 }
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if this.image(cx).is_some() { this.size.1 } else { 0 }
    }
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.px.set(cx, None);
    }
    /// HTML «serialization steps»: ширина, высота, тип альфы, RGBA; отсоединённый и с чужой картинкой —
    /// отказ (Blink `V8ScriptValueSerializer::WriteDOMObject`).
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        let Some(px) = this.image(cx) else {
            Serialized::refuse_object("An ImageBitmap is detached and could not be cloned.");
            return Vec::new();
        };
        if !this.origin_clean {
            Serialized::refuse_object("Non-origin-clean ImageBitmap cannot be cloned.");
            return Vec::new();
        }
        let mut out = Vec::with_capacity(9 + px.data().len());
        out.extend_from_slice(&px.width().to_le_bytes());
        out.extend_from_slice(&px.height().to_le_bytes());
        out.push(u8::from(this.premultiplied));
        out.extend_from_slice(px.data());
        out
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        let (head, rest) = data.split_at_checked(9)?;
        let w = u32::from_le_bytes(head[..4].try_into().ok()?);
        let h = u32::from_le_bytes(head[4..8].try_into().ok()?);
        let px = gfx::Pixels::new(w, h, rest.to_vec()).ok()?;
        Some(ImageBitmap::new(cx, Arc::new(px), true, head[8] != 0))
    }
}

/// `ImageBitmapRenderingContext`: кадр холста — последний переданный `ImageBitmap`.
#[derive(Trace)]
pub struct Renderer {
    wrapper: WrapperSlot,
    host: HostSlot,
    /// Кадр (`image_` Blink) и его `OriginClean`; `None` — холст не рисуется (`IsPaintable`).
    #[no_trace]
    image: GcCell<Option<(Image, bool)>>,
    /// `origin_clean_` холста: чужой кадр снимает навсегда — ни следующий кадр, ни размер не вернут.
    #[no_trace]
    origin_clean: GcCell<bool>,
}

impl Wrappable for Renderer {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ImageBitmapRenderingContext"
    }
}

impl Renderer {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, host: Host<'s>) -> Gc<'s, Renderer> {
        let r = Gc::new(cx, Renderer { wrapper: WrapperSlot::new(), host: HostSlot::empty_for(host), image: GcCell::new(None), origin_clean: GcCell::new(true) });
        r.host.set(cx, host);
        r
    }

    /// Кадр холста.
    pub(crate) fn image(&self, cx: &mut Scope<'_, '_>) -> Option<Image> {
        self.image.with(cx, |i| i.as_ref().map(|(px, _)| px.clone()))
    }

    /// Blink `CanvasRenderingContextHost::OriginClean`.
    pub(crate) fn origin_clean(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.origin_clean.get(cx)
    }

    /// Blink `GetImageAndResetInternal`: кадр уходит, вместо него — прозрачный того же размера.
    pub(crate) fn take_image(&self, cx: &mut Scope<'_, '_>) -> Option<(Image, bool)> {
        let (px, clean) = self.image.with(cx, |i| i.clone())?;
        let clear = gfx::Pixels::new(px.width(), px.height(), vec![0u8; px.data().len()]).ok()?;
        self.image.set(cx, Some((Arc::new(clear), true)));
        Some((px, clean))
    }
}

impl ImageBitmapRenderingContextMethods<Dom> for Renderer {
    fn canvas<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RendererCanvas<'s> {
        match this.host.get(cx) {
            Host::Element(el) => RendererCanvas::HTMLCanvasElement(el),
            Host::Offscreen(c) => RendererCanvas::OffscreenCanvas(c),
        }
    }

    /// Blink `ImageBitmapRenderingContext::transferFromImageBitmap`: отсоединённый — `InvalidStateError`;
    /// `null` — прозрачный кадр размера холста; иначе кадр — пиксели `bitmap`, который отсоединяется.
    fn transfer_from_image_bitmap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, bitmap: Option<Gc<'s, ImageBitmap>>) -> Fallible<()> {
        let frame = match bitmap {
            Some(b) => {
                let px = b.image(cx).ok_or_else(|| dom_err("InvalidStateError", "The input ImageBitmap has been detached"))?;
                b.px.set(cx, None);
                if !b.origin_clean {
                    this.origin_clean.set(cx, false);
                }
                (px, b.origin_clean)
            }
            None => {
                let size = this.host.get(cx).size(cx);
                // Blink `ResetInternalBitmapToBlackTransparent`: растр 0×0 и больше предела Skia не
                // выделяется — прежний кадр остаётся.
                let Some(px) = transparent(size) else { return Ok(()) };
                (Arc::new(px), true)
            }
        };
        this.image.set(cx, Some(frame));
        Ok(())
    }
}

/// Прозрачный кадр растра Skia (`SkSurfaces::Raster`); `None` — нулевая сторона или больше
/// `i32::MAX` байт (`SkSurfaceValidateRasterInfo`): предел проверяется до выделения памяти.
pub(crate) fn transparent((w, h): (u32, u32)) -> Option<gfx::Pixels> {
    let bytes = u64::from(w) * u64::from(h) * 4;
    if bytes == 0 || bytes > i32::MAX as u64 {
        return None;
    }
    gfx::Pixels::new(w, h, vec![0u8; bytes as usize]).ok()
}

/// Прозрачный кадр холста `size` (Blink `CanvasRenderingContextHost::CreateTransparentImage`):
/// размер вне `IsValidImageSize` — нет кадра.
pub(crate) fn transparent_canvas(size: (u32, u32)) -> Option<gfx::Pixels> {
    if offscreen_canvas::valid_image_size(size) { transparent(size) } else { None }
}

/// Исходник `ImageBitmapSource`/`CanvasImageSource` холста: пиксели кадра (`None` — не рисуется).
pub(crate) fn canvas_image<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Image> {
    if let Some(r) = el.rare(cx).and_then(|r| r.bitmap_context.get(cx)) {
        return r.image(cx);
    }
    if let Some(g) = el.rare(cx).and_then(|r| r.webgl_context.get(cx)) {
        // Blink `GetSourceImageForCanvas`: `PaintRenderingResultsToSnapshot(kBackBuffer)`,
        // потерянный контекст — прозрачная картинка.
        let px = g.snapshot().or_else(|| transparent_canvas(canvas::canvas_size(cx, &el)));
        return px.map(Arc::new);
    }
    let ctx: Option<Gc<'s, Context2D>> = el.rare(cx).and_then(|r| r.canvas_context.get(cx));
    // Blink `HTMLCanvasElement::GetSourceImageForCanvas`: без кадра контекста — прозрачный кадр.
    let px = ctx.and_then(|c| c.snapshot(cx)).or_else(|| transparent_canvas(canvas::canvas_size(cx, &el)));
    px.map(Arc::new)
}

/// `ImageBitmap` без картинки (Blink `ImageBitmapSource::FulfillImageBitmap`).
fn not_allocated() -> Error {
    dom_err("InvalidStateError", "The ImageBitmap could not be allocated.")
}

/// Вырезка `createImageBitmap(src, sx, sy, sw, sh)`: вне источника — прозрачный чёрный
/// (Blink `ImageBitmap::ImageBitmap` с `crop_rect`).
fn crop(src: &gfx::Pixels, sx: i32, sy: i32, sw: i32, sh: i32) -> Fallible<gfx::Pixels> {
    if sw == 0 {
        return Err(Error::Range("The crop rect width is 0.".into()));
    }
    if sh == 0 {
        return Err(Error::Range("The crop rect height is 0.".into()));
    }
    let (x, w) = if sw < 0 { (i64::from(sx) + i64::from(sw), -i64::from(sw)) } else { (i64::from(sx), i64::from(sw)) };
    let (y, h) = if sh < 0 { (i64::from(sy) + i64::from(sh), -i64::from(sh)) } else { (i64::from(sy), i64::from(sh)) };
    // Предел растра Skia (`i32::MAX` байт). Стороны — модули `i32`: `w * h` помещается в `i64`, `w * h * 4` — нет.
    if w * h > i64::from(i32::MAX) / 4 {
        return Err(not_allocated());
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    // Общая часть вырезки и источника — построчно; остальное прозрачно.
    let (x0, x1) = (x.max(0), (x + w).min(i64::from(src.width())));
    let (y0, y1) = (y.max(0), (y + h).min(i64::from(src.height())));
    if x0 < x1 {
        let n = (x1 - x0) as usize * 4;
        for py in y0..y1 {
            let from = (py * i64::from(src.width()) + x0) as usize * 4;
            let to = ((py - y) * w + (x0 - x)) as usize * 4;
            out[to..to + n].copy_from_slice(&src.data()[from..from + n]);
        }
    }
    gfx::Pixels::new(w as u32, h as u32, out).map_err(|_| not_allocated())
}

/// Blink `ImageElementBase::CheckUsability` и `CreateImageBitmap`: пиксели изображения `img` в его
/// собственном размере (SVG — `SVGImage::Size`: умолчание 300×150) и отметка источника —
/// `WouldTaintOrigin()` без исключения для `data:`, в отличие от `drawImage`.
fn element_pixels<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, options: &ImageBitmapOptions) -> Fallible<(Image, bool)> {
    let err = |m: &str| Err(dom_err("InvalidStateError", m));
    let content = image_size::content_of(cx, img);
    let size = match content {
        _ if !image_size::image_complete(cx, img) => return err("The image source is not usable."),
        Content::Empty | Content::Pending => return err("The image source is not usable."),
        Content::Error => return err("The HTMLImageElement provided is in the 'broken' state."),
        // Размер AVIF неизвестен (долг SPEC).
        Content::Loaded(None) => return Err(not_allocated()),
        Content::Loaded(Some(size)) => size,
    };
    let (zero_w, zero_h) = match size {
        ImageSize::Raster { width, height } => (width == 0, height == 0),
        ImageSize::Svg(n) => (n.width == Some(0.0), n.height == Some(0.0)),
    };
    if zero_w {
        return err("The image source's width is 0.");
    }
    if zero_h {
        return err("The image source's height is 0.");
    }
    let (w, h) = match size {
        ImageSize::Raster { width, height } => (width, height),
        ImageSize::Svg(n) => {
            let resized = options.resize_width.is_some() && options.resize_height.is_some();
            if !resized && (n.width.is_none() || n.height.is_none()) {
                return err("The image element contains an SVG image without natural dimensions, and no resize options are specified.");
            }
            let (w, h) = image_size::concrete_object_size(n, (300.0, 150.0));
            (w.round() as u32, h.round() as u32)
        }
    };
    let src = paint_images::element_source(cx, img).ok_or_else(|| dom_err("InvalidStateError", "The image source is not usable."))?;
    Ok((Arc::new(src.pixels(w, h).ok_or_else(not_allocated)?), src.origin_clean))
}

/// Промис с `ImageBitmap` до задачи, которая его исполнит.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
    bitmap: Member<ImageBitmap>,
}

/// `createImageBitmap(source[, sx, sy, sw, sh])` окна и воркера (Blink `ImageBitmapFactories::CreateImageBitmap`):
/// проверки источника, вырезка; промис исполняется задачей. Ошибка — отклонение (диспетчер генератора).
/// Кадры `video` и `Blob` в dom не декодируются (долг SPEC) — `InvalidStateError`;
/// `ImageBitmapOptions` (`resize*`, ориентация, цвет) не применяются, `premultiplyAlpha` — только признак.
pub(crate) fn create_image_bitmap<'s>(
    cx: &mut Scope<'s, '_>,
    source: BitmapSource<'s>,
    rect: Option<(i32, i32, i32, i32)>,
    options: &ImageBitmapOptions,
) -> Fallible<JsPromise<'s>> {
    if rect.is_some_and(|(_, _, w, _)| w == 0) {
        return Err(Error::Range("The crop rect width is 0.".into()));
    }
    if rect.is_some_and(|(_, _, _, h)| h == 0) {
        return Err(Error::Range("The crop rect height is 0.".into()));
    }
    if options.resize_width == Some(0) || options.resize_height == Some(0) {
        return Err(dom_err("InvalidStateError", "The options's resizeWidth or resizeHeight is 0."));
    }
    let not_usable = || dom_err("InvalidStateError", "The image source is not usable.");
    let (src, clean): (Image, bool) = match source {
        BitmapSource::HTMLCanvasElement(el) => {
            let clean = canvas::origin_clean(cx, el);
            let (w, h) = canvas::canvas_size(cx, &el);
            if w == 0 {
                return Err(dom_err("InvalidStateError", "The image source's width is 0."));
            }
            if h == 0 {
                return Err(dom_err("InvalidStateError", "The image source's height is 0."));
            }
            // Blink `GetSourceImageForCanvas`: холст без кадра — прозрачный кадр размера холста.
            let px = match canvas_image(cx, el) {
                Some(px) => px,
                None => Arc::new(transparent_canvas((w, h)).ok_or_else(not_allocated)?),
            };
            (px, clean)
        }
        BitmapSource::OffscreenCanvas(c) => {
            let (w, h) = offscreen_canvas::size(cx, &c);
            if w == 0 {
                return Err(dom_err("InvalidStateError", "The image source's width is 0."));
            }
            if h == 0 {
                return Err(dom_err("InvalidStateError", "The image source's height is 0."));
            }
            // Blink `OffscreenCanvas::GetSourceImageForCanvas`: без контекста — `kInvalidSourceImageStatus`.
            let px = if offscreen_canvas::has_context(cx, &c) { offscreen_canvas::source_image(cx, &c) } else { None };
            (px.ok_or_else(not_allocated)?, offscreen_canvas::origin_clean(cx, &c))
        }
        BitmapSource::ImageBitmap(b) => (b.image(cx).ok_or_else(not_usable)?, b.origin_clean),
        BitmapSource::ImageData(d) => {
            let px = d.pixels(cx).ok_or_else(|| dom_err("InvalidStateError", "The image data has been detached."))?;
            (Arc::new(px), true)
        }
        BitmapSource::HTMLImageElement(img) => element_pixels(cx, img, options)?,
        BitmapSource::HTMLVideoElement(_) | BitmapSource::Blob(_) => return Err(not_usable()),
    };
    let px = match rect {
        Some((x, y, w, h)) => Arc::new(crop(&src, x, y, w, h)?),
        None => src,
    };
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let premultiplied = !matches!(options.premultiply_alpha, PremultiplyAlpha::None);
    let bitmap = ImageBitmap::new(cx, px, clean, premultiplied);
    let pending = Gc::new(cx, Pending { promise: TracedPromise::empty(), bitmap: Member::empty() });
    pending.promise.set(cx, Some(promise));
    pending.bitmap.set(cx, Some(bitmap));
    let pending = Root::new(pending);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let p = pending.get(cx);
        let promise = p.promise.get(cx).expect("промис");
        let bitmap = p.bitmap.get(cx).expect("bitmap");
        let v = untra_js::to_js(cx, bitmap);
        promise.resolve(cx, v.into())
    });
    Ok(promise)
}

/// `ImageBitmapSource` (HTML «imagebitmapsource»).
pub(crate) type BitmapSource<'s> = untra_bindings::BlobOrHTMLCanvasElementOrHTMLImageElementOrHTMLVideoElementOrImageBitmapOrImageDataOrOffscreenCanvas<'s, Dom>;

type RendererCanvas<'s> = untra_bindings::HTMLCanvasElementOrOffscreenCanvas<'s, Dom>;
