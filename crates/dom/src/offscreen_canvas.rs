//! `OffscreenCanvas` и `OffscreenCanvasRenderingContext2D` окна и воркера (Blink
//! `core/offscreencanvas`, `modules/canvas/offscreencanvas2d`). Контекст — то же ядро, что у
//! `CanvasRenderingContext2D` ([`Context2D`]), холст контекста — [`Host`]. Объект — цель событий
//! без родителя, поэтому реализация — `EventTargetImpl` с состоянием холста (как `PermissionStatus`).

use std::sync::Arc;

use crate::Dom;
use crate::bitmap::{self, Image, ImageBitmap, Renderer};
use crate::canvas::{self, CanvasGradient, CanvasImageSource, CanvasPattern, Context2D, ImageData, Path2D, TextMetrics};
use crate::event_target::EventTargetImpl;
use crate::node::{Node, dom_err};
use untra_bindings::{
    CanvasContextCreationAttributesModule, CanvasDirection, CanvasFillRule, CanvasFontKerning, CanvasFontStretch,
    CanvasFontVariantCaps, CanvasRenderingContext2DMethods, CanvasRenderingContext2DSettings, CanvasTextAlign,
    CanvasTextBaseline, CanvasTextRendering, DOMMatrixInit, DOMPointInitOrUnrestrictedDouble, ImageDataSettings,
    ImageEncodeOptions, ImageSmoothingQuality, OffscreenCanvasMethods, OffscreenCanvasRenderingContext2DMethods,
    OffscreenRenderingContextType,
};
use untra_gfx as gfx;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsObject, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise};

/// Тип Rust интерфейса `OffscreenCanvas`; состояние — [`State`].
pub(crate) type OffscreenCanvas = EventTargetImpl;

/// Холст контекста (Blink `CanvasRenderingContextHost`): элемент `canvas` или `OffscreenCanvas`.
#[derive(Clone, Copy)]
pub(crate) enum Host<'s> {
    Element(Gc<'s, Node>),
    Offscreen(Gc<'s, OffscreenCanvas>),
}

impl<'s> Host<'s> {
    pub(crate) fn size(self, cx: &mut Scope<'s, '_>) -> (u32, u32) {
        match self {
            Host::Element(el) => canvas::canvas_size(cx, &el),
            Host::Offscreen(c) => size(cx, &c),
        }
    }

    /// Профиль глобального объекта холста: окна документа элемента, у `OffscreenCanvas` — того, где
    /// он создан (окно или воркер).
    pub(crate) fn profile(self, cx: &mut Scope<'s, '_>) -> Option<Arc<untra_profile::Profile>> {
        match self {
            Host::Element(el) => {
                let doc = Node::owner_document(el, cx)?;
                crate::node::window_of(cx, doc)?.profile().cloned()
            }
            Host::Offscreen(c) => c.offscreen.get(cx)?.profile.clone(),
        }
    }
}

/// Ссылка контекста на его холст.
#[derive(Trace)]
pub(crate) struct HostSlot {
    element: Member<Node>,
    offscreen: Member<OffscreenCanvas>,
    #[no_trace]
    is_offscreen: bool,
}

impl HostSlot {
    /// Пустая ссылка вида `host`; сам холст — [`HostSlot::set`] после создания объекта GC.
    pub(crate) fn empty_for(host: Host<'_>) -> HostSlot {
        HostSlot { element: Member::empty(), offscreen: Member::empty(), is_offscreen: matches!(host, Host::Offscreen(_)) }
    }

    pub(crate) fn set<'s>(&self, cx: &mut Scope<'s, '_>, host: Host<'s>) {
        match host {
            Host::Element(el) => self.element.set(cx, Some(el)),
            Host::Offscreen(c) => self.offscreen.set(cx, Some(c)),
        }
    }

    pub(crate) fn get<'s>(&self, cx: &Scope<'s, '_>) -> Host<'s> {
        match self.offscreen.get(cx) {
            Some(c) => Host::Offscreen(c),
            None => Host::Element(self.element.get(cx).expect("холст контекста")),
        }
    }

    pub(crate) fn is_offscreen(&self) -> bool {
        self.is_offscreen
    }
}

/// Состояние `OffscreenCanvas` (`size_`, `context_`).
#[derive(Trace)]
pub(crate) struct State {
    #[no_trace]
    size: GcCell<(u32, u32)>,
    #[no_trace]
    profile: Option<Arc<untra_profile::Profile>>,
    context_2d: Member<Context2D>,
    bitmap: Member<Renderer>,
    webgpu: Member<crate::webgpu_canvas::GpuCanvasContext>,
}

fn state<'s>(cx: &Scope<'s, '_>, c: &OffscreenCanvas) -> Gc<'s, State> {
    c.offscreen.get(cx).expect("состояние OffscreenCanvas")
}

pub(crate) fn size(cx: &mut Scope<'_, '_>, c: &OffscreenCanvas) -> (u32, u32) {
    state(cx, c).size.get(cx)
}

/// Контекст холста создан.
pub(crate) fn has_context(cx: &mut Scope<'_, '_>, c: &OffscreenCanvas) -> bool {
    let s = state(cx, c);
    s.context_2d.get(cx).is_some() || s.bitmap.get(cx).is_some() || s.webgpu.get(cx).is_some()
}

/// Контекст 2D холста.
pub(crate) fn context_2d<'s>(cx: &mut Scope<'s, '_>, c: &OffscreenCanvas) -> Option<Gc<'s, Context2D>> {
    state(cx, c).context_2d.get(cx)
}

/// Кадр контекста (`context_->GetImage()`); без контекста и без кадра — `None`.
fn context_image(cx: &mut Scope<'_, '_>, c: &OffscreenCanvas) -> Option<Image> {
    let s = state(cx, c);
    if let Some(r) = s.bitmap.get(cx) {
        return r.image(cx);
    }
    s.context_2d.get(cx)?.snapshot(cx).map(Arc::new)
}

/// Blink `OffscreenCanvas::GetSourceImageForCanvas`: кадр контекста; кадра нет — прозрачный
/// (`CreateTransparentImage`), контекста нет — прозрачный растр Skia. Размер вне предела — `None`.
pub(crate) fn source_image(cx: &mut Scope<'_, '_>, c: &OffscreenCanvas) -> Option<Image> {
    if let Some(px) = context_image(cx, c) {
        return Some(px);
    }
    let size = size(cx, c);
    let px = if has_context(cx, c) { bitmap::transparent_canvas(size) } else { bitmap::transparent(size) };
    px.map(Arc::new)
}

/// Blink `CanvasRenderingContextHost::IsValidImageSize` (canvas_rendering_context_host.cc:129).
pub(crate) fn valid_image_size((w, h): (u32, u32)) -> bool {
    const MAX_CANVAS_AREA: u64 = 32768 * 8192;
    const MAX_SKIA_DIM: u32 = 65535;
    w != 0 && h != 0 && u64::from(w) * u64::from(h) <= MAX_CANVAS_AREA && w <= MAX_SKIA_DIM && h <= MAX_SKIA_DIM
}

/// `ClampTo<int>` размера.
fn clamp(v: u32) -> u32 {
    v.min(i32::MAX as u32)
}

/// Blink `OffscreenCanvas::SetSize`: любая установка (и прежнего размера) сбрасывает контекст 2D;
/// кадр `bitmaprenderer` остаётся (`ImageBitmapRenderingContext::Reset` снимает только подложку).
fn set_size(cx: &mut Scope<'_, '_>, c: &OffscreenCanvas, size: (u32, u32)) {
    let s = state(cx, c);
    s.size.set(cx, size);
    if let Some(ctx) = s.context_2d.get(cx) {
        ctx.size_set(cx);
    }
}

/// Blink `OffscreenCanvas::OriginClean`; холст без контекста чист.
pub(crate) fn origin_clean(cx: &mut Scope<'_, '_>, c: &OffscreenCanvas) -> bool {
    let s = state(cx, c);
    match (s.bitmap.get(cx), s.context_2d.get(cx)) {
        (Some(r), _) => r.origin_clean(cx),
        (_, Some(c)) => c.origin_clean(cx),
        _ => true,
    }
}

type Context<'s> = untra_bindings::GPUCanvasContextOrImageBitmapRenderingContextOrOffscreenCanvasRenderingContext2DOrWebGL2RenderingContextOrWebGLRenderingContext<'s, Dom>;

/// Промис `convertToBlob` до задачи, которая его исполнит.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

impl OffscreenCanvasMethods<Dom> for EventTargetImpl {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, width: u32, height: u32) -> Fallible<Gc<'s, Self>> {
        let profile = crate::global::Global::current(cx).and_then(|g| g.profile());
        let s = Gc::new(
            cx,
            State {
                size: GcCell::new((clamp(width), clamp(height))),
                profile,
                context_2d: Member::empty(),
                bitmap: Member::empty(),
                webgpu: Member::empty(),
            },
        );
        let c = EventTargetImpl::new(cx, "OffscreenCanvas");
        c.offscreen.set(cx, Some(s));
        Ok(c)
    }
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        size(cx, &this).0
    }
    fn set_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: u32) {
        let h = size(cx, &this).1;
        set_size(cx, &this, (clamp(v), h));
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        size(cx, &this).1
    }
    fn set_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: u32) {
        let w = size(cx, &this).0;
        set_size(cx, &this, (w, clamp(v)));
    }

    /// Blink `GetCanvasRenderingContext`: контекст другого типа уже есть — `null`.
    /// `webgl`/`webgl2` — долг SPEC (как у `HTMLCanvasElement`): `null`.
    fn get_context<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        ty: OffscreenRenderingContextType,
        attrs: CanvasContextCreationAttributesModule,
    ) -> Fallible<Option<Context<'s>>> {
        let s = state(cx, &this);
        let (two_d, bitmap) = (s.context_2d.get(cx), s.bitmap.get(cx));
        if let Some(c) = s.webgpu.get(cx) {
            return Ok((ty.as_str() == "webgpu").then_some(Context::GPUCanvasContext(c)));
        }
        Ok(match ty.as_str() {
            "webgpu" if two_d.is_none() && bitmap.is_none() => {
                let c = crate::webgpu_canvas::GpuCanvasContext::new(cx, Host::Offscreen(this));
                s.webgpu.set(cx, Some(c));
                Some(Context::GPUCanvasContext(c))
            }
            "2d" if bitmap.is_none() => {
                let c = two_d.unwrap_or_else(|| {
                    let c = Context2D::new(cx, Host::Offscreen(this), canvas::settings_from(&attrs), attrs.will_read_frequently);
                    s.context_2d.set(cx, Some(c));
                    c
                });
                Some(Context::OffscreenCanvasRenderingContext2D(c))
            }
            "bitmaprenderer" if two_d.is_none() => {
                let c = bitmap.unwrap_or_else(|| {
                    let c = Renderer::new(cx, Host::Offscreen(this));
                    s.bitmap.set(cx, Some(c));
                    c
                });
                Some(Context::ImageBitmapRenderingContext(c))
            }
            _ => None,
        })
    }

    /// Blink `OffscreenCanvas::transferToImageBitmap`: кадр уходит в `ImageBitmap`, холст становится
    /// прозрачным, состояние контекста 2D (стили, матрица, путь) остаётся (`ResetBacking`).
    fn transfer_to_image_bitmap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ImageBitmap>> {
        if !has_context(cx, &this) {
            return Err(dom_err("InvalidStateError", "Cannot transfer an ImageBitmap from an OffscreenCanvas with no context"));
        }
        let s = state(cx, &this);
        // Отметка чужой картинки: у 2D — холста (и остаётся на нём), у `bitmaprenderer` — самого кадра.
        let frame = match (s.bitmap.get(cx), s.context_2d.get(cx)) {
            (Some(r), _) => r.take_image(cx),
            (_, Some(c)) => {
                let clean = c.origin_clean(cx);
                c.take_frame(cx).map(|px| (Arc::new(px), clean))
            }
            // Blink `GPUCanvasContext::TransferToImageBitmap`: ненастроенный — прозрачный кадр холста.
            _ if s.webgpu.get(cx).is_some() => {
                let size = size(cx, &this);
                bitmap::transparent_canvas(size).map(|px| (Arc::new(px), true))
            }
            _ => None,
        };
        let (px, clean) = frame.ok_or_else(|| dom_err("UnknownError", "ImageBitmap construction failed"))?;
        Ok(ImageBitmap::new(cx, px, clean, true))
    }

    /// Blink `OffscreenCanvas::convertToBlob`; кодирование — отдельная задача
    /// (`CanvasAsyncBlobCreator`). Формат — всегда PNG (JPEG/WebP — долг SPEC, как у `toBlob`).
    fn convert_to_blob<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _options: ImageEncodeOptions) -> Fallible<JsPromise<'s>> {
        if !origin_clean(cx, &this) {
            return Err(dom_err("SecurityError", "A tainted OffscreenCanvas may not be exported."));
        }
        if !valid_image_size(size(cx, &this)) {
            return Err(dom_err("IndexSizeError", "The size of the OffscreenCanvas is zero."));
        }
        if !has_context(cx, &this) {
            return Err(dom_err("InvalidStateError", "The OffscreenCanvas has no rendering context."));
        }
        let px = context_image(cx, &this)
            .ok_or_else(|| dom_err("NotReadableError", "Readback of the source image has failed."))?;
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let pending = Gc::new(cx, Pending { promise: TracedPromise::empty() });
        pending.promise.set(cx, Some(promise));
        let pending = Root::new(pending);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let promise = pending.get(cx).promise.get(cx).expect("промис");
            match gfx::encode_canvas_png(&px) {
                Ok(bytes) => {
                    let blob = untra_web::Blob::new(cx, bytes, "image/png");
                    let v = untra_js::to_js(cx, blob).into();
                    let _ = promise.resolve(cx, v);
                }
                Err(_) => {
                    let e = dom_err("EncodingError", "Encoding of the source image has failed.");
                    if let Some(reason) = e.into_value(cx) {
                        let _ = promise.reject(cx, reason);
                    }
                }
            }
            Ok(())
        });
        Ok(promise)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// Методы общих миксинов (`BaseRenderingContext2D`, `Canvas2DRecorderContext`, `CanvasPath`):
/// реализация одна — `CanvasRenderingContext2DMethods` ядра.
macro_rules! shared_with_canvas {
    ($(fn $f:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)*) => {
        $(fn $f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, $($a: $t),*) $(-> $r)? {
            <Self as CanvasRenderingContext2DMethods<Dom>>::$f(this, cx, $($a),*)
        })*
    };
}

impl OffscreenCanvasRenderingContext2DMethods<Dom> for Context2D {
    fn canvas<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, OffscreenCanvas> {
        match this.host(cx) {
            Host::Offscreen(c) => c,
            Host::Element(_) => unreachable!("контекст элемента canvas — CanvasRenderingContext2D"),
        }
    }

    shared_with_canvas! {
        fn get_context_attributes() -> CanvasRenderingContext2DSettings;
        fn is_context_lost() -> bool;
        fn save();
        fn restore() -> Fallible<()>;
        fn reset();
        fn scale(x: f64, y: f64);
        fn rotate(a: f64);
        fn translate(x: f64, y: f64);
        fn transform(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64);
        fn set_transform(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64);
        fn set_transform_2(m: DOMMatrixInit) -> Fallible<()>;
        fn reset_transform();
        fn global_alpha() -> f64;
        fn set_global_alpha(v: f64);
        fn global_composite_operation() -> String;
        fn set_global_composite_operation(v: String);
        fn image_smoothing_enabled() -> bool;
        fn set_image_smoothing_enabled(v: bool);
        fn image_smoothing_quality() -> ImageSmoothingQuality;
        fn set_image_smoothing_quality(v: ImageSmoothingQuality);
        fn stroke_style() -> JsValue<'s>;
        fn set_stroke_style(v: JsValue<'s>) -> Fallible<()>;
        fn fill_style() -> JsValue<'s>;
        fn set_fill_style(v: JsValue<'s>) -> Fallible<()>;
        fn create_linear_gradient(x0: f64, y0: f64, x1: f64, y1: f64) -> Gc<'s, CanvasGradient>;
        fn create_radial_gradient(x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Fallible<Gc<'s, CanvasGradient>>;
        fn create_conic_gradient(angle: f64, x: f64, y: f64) -> Gc<'s, CanvasGradient>;
        fn create_pattern(image: CanvasImageSource<'s>, repetition: String) -> Fallible<Option<Gc<'s, CanvasPattern>>>;
        fn shadow_offset_x() -> f64;
        fn set_shadow_offset_x(v: f64);
        fn shadow_offset_y() -> f64;
        fn set_shadow_offset_y(v: f64);
        fn shadow_blur() -> f64;
        fn set_shadow_blur(v: f64);
        fn shadow_color() -> String;
        fn set_shadow_color(v: String);
        fn clear_rect(x: f64, y: f64, w: f64, h: f64);
        fn fill_rect(x: f64, y: f64, w: f64, h: f64);
        fn stroke_rect(x: f64, y: f64, w: f64, h: f64);
        fn draw_image(image: CanvasImageSource<'s>, x: f64, y: f64) -> Fallible<()>;
        fn draw_image_2(image: CanvasImageSource<'s>, x: f64, y: f64, w: f64, h: f64) -> Fallible<()>;
        fn draw_image_3(image: CanvasImageSource<'s>, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> Fallible<()>;
        fn begin_path();
        fn fill(r: Option<CanvasFillRule>);
        fn fill_2(path: Gc<'s, Path2D>, r: Option<CanvasFillRule>);
        fn stroke();
        fn stroke_2(path: Gc<'s, Path2D>);
        fn clip(r: Option<CanvasFillRule>);
        fn clip_2(path: Gc<'s, Path2D>, r: Option<CanvasFillRule>);
        fn is_point_in_path(x: f64, y: f64, r: Option<CanvasFillRule>) -> bool;
        fn is_point_in_path_2(path: Gc<'s, Path2D>, x: f64, y: f64, r: Option<CanvasFillRule>) -> bool;
        fn line_width() -> f64;
        fn set_line_width(v: f64);
        fn line_cap() -> String;
        fn set_line_cap(v: String);
        fn line_join() -> String;
        fn set_line_join(v: String);
        fn miter_limit() -> f64;
        fn set_miter_limit(v: f64);
        fn set_line_dash(v: Vec<f64>);
        fn get_line_dash() -> Vec<f64>;
        fn line_dash_offset() -> f64;
        fn set_line_dash_offset(v: f64);
        fn close_path();
        fn move_to(x: f64, y: f64);
        fn line_to(x: f64, y: f64);
        fn quadratic_curve_to(a: f64, b: f64, x: f64, y: f64);
        fn bezier_curve_to(a: f64, b: f64, c: f64, d: f64, x: f64, y: f64);
        fn arc_to(x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Fallible<()>;
        fn rect(x: f64, y: f64, w: f64, h: f64);
        fn round_rect(x: f64, y: f64, w: f64, h: f64, radii: Vec<DOMPointInitOrUnrestrictedDouble>) -> Fallible<()>;
        fn round_rect_2(x: f64, y: f64, w: f64, h: f64, radii: DOMPointInitOrUnrestrictedDouble) -> Fallible<()>;
        fn arc(x: f64, y: f64, r: f64, s: f64, e: f64, ccw: bool) -> Fallible<()>;
        fn ellipse(x: f64, y: f64, rx: f64, ry: f64, rot: f64, s: f64, e: f64, ccw: bool) -> Fallible<()>;
        fn fill_text(text: String, x: f64, y: f64, max: Option<f64>);
        fn stroke_text(text: String, x: f64, y: f64, max: Option<f64>);
        fn measure_text(text: String) -> Gc<'s, TextMetrics>;
        fn create_image_data(other: Gc<'s, ImageData>) -> Fallible<Gc<'s, ImageData>>;
        fn create_image_data_2(sw: i32, sh: i32) -> Fallible<Gc<'s, ImageData>>;
        fn create_image_data_3(sw: i32, sh: i32, settings: ImageDataSettings) -> Fallible<Gc<'s, ImageData>>;
        fn get_image_data(sx: i32, sy: i32, sw: i32, sh: i32) -> Fallible<Gc<'s, ImageData>>;
        fn get_image_data_2(sx: i32, sy: i32, sw: i32, sh: i32, settings: ImageDataSettings) -> Fallible<Gc<'s, ImageData>>;
        fn put_image_data(data: Gc<'s, ImageData>, dx: i32, dy: i32) -> Fallible<()>;
        fn put_image_data_2(data: Gc<'s, ImageData>, dx: i32, dy: i32, x: i32, y: i32, w: i32, h: i32) -> Fallible<()>;
        fn font() -> String;
        fn set_font(v: String);
        fn text_align() -> CanvasTextAlign;
        fn set_text_align(v: CanvasTextAlign);
        fn text_baseline() -> CanvasTextBaseline;
        fn set_text_baseline(v: CanvasTextBaseline);
        fn direction() -> CanvasDirection;
        fn set_direction(v: CanvasDirection);
        fn font_kerning() -> CanvasFontKerning;
        fn set_font_kerning(v: CanvasFontKerning);
        fn font_stretch() -> CanvasFontStretch;
        fn set_font_stretch(v: CanvasFontStretch);
        fn font_variant_caps() -> CanvasFontVariantCaps;
        fn set_font_variant_caps(v: CanvasFontVariantCaps);
        fn letter_spacing() -> String;
        fn set_letter_spacing(v: String);
        fn word_spacing() -> String;
        fn set_word_spacing(v: String);
        fn text_rendering() -> CanvasTextRendering;
        fn set_text_rendering(v: CanvasTextRendering);
        fn lang() -> String;
        fn set_lang(v: String);
    }
}
