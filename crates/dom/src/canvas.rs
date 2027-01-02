//! HTML «The canvas element» (§4.12.5): контекст 2D и его объекты (Blink
//! `HTMLCanvasElement`, `CanvasRenderingContext2D`, `Canvas2DRecorderContext`, `CanvasPath`,
//! `ImageData`, `TextMetrics`, `CanvasGradient`, `CanvasPattern`, `Path2D`). Растр — `untra_gfx::Canvas2D`
//! (ADR 069): он не `Send`, поэтому живёт в реестре потока страницы, а объект GC держит
//! только номер (освобождение — при сборке объекта или смене размера).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use crate::Dom;
use crate::node::{Node, dom_err};
use crate::offscreen_canvas::{Host, HostSlot};
use untra_bindings::{
    CanvasContextCreationAttributesModule, CanvasDirection, CanvasFillRule, CanvasFontKerning, CanvasFontStretch,
    CanvasFontVariantCaps, CanvasGradientMethods, CanvasPatternMethods, CanvasToneMapping, CanvasToneMappingMode, CanvasWillReadFrequently, CanvasRenderingContext2DMethods, CanvasRenderingContext2DSettings,
    CanvasTextAlign, CanvasTextBaseline, CanvasTextRendering, DOMMatrix2DInit, DOMMatrixInit,
    DOMPointInitOrUnrestrictedDouble, Float16ArrayOrFloat32ArrayOrUint8ClampedArray, ImageDataMethods,
    ImageDataPixelFormat, ImageDataSettings, ImageSmoothingQuality, Path2DMethods, Path2DOrString, Platform,
    PredefinedColorSpace, TextMetricsMethods,
};
use untra_css as css;
use untra_gfx as gfx;
use untra_js::{
    BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsFunction, JsValue, MemberVec, Scope, Trace,
    TracedRef, Wrappable, WrapperSlot,
};

// ---- реестр растров потока ----

static NEXT_BITMAP: AtomicU64 = AtomicU64::new(1);
/// Номера собранных растров с потоком-владельцем: сборка может идти не в потоке страницы.
static DEAD: Mutex<Vec<(ThreadId, u64)>> = Mutex::new(Vec::new());

thread_local! {
    static BITMAPS: RefCell<HashMap<u64, gfx::Canvas2D>> = RefCell::new(HashMap::new());
}

/// Номер растра в реестре потока; при сбросе растр освобождается при следующем обращении.
struct BitmapId {
    id: u64,
    owner: ThreadId,
}

impl Drop for BitmapId {
    fn drop(&mut self) {
        DEAD.lock().unwrap_or_else(|e| e.into_inner()).push((self.owner, self.id));
    }
}

impl BitmapId {
    fn new(c: gfx::Canvas2D) -> BitmapId {
        let id = NEXT_BITMAP.fetch_add(1, Ordering::Relaxed);
        BITMAPS.with(|b| b.borrow_mut().insert(id, c));
        BitmapId { id, owner: std::thread::current().id() }
    }
}

/// Освобождение растров этого потока, чьи номера уже сброшены.
fn reap(bitmaps: &mut HashMap<u64, gfx::Canvas2D>) {
    let me = std::thread::current().id();
    let mut d = DEAD.lock().unwrap_or_else(|e| e.into_inner());
    d.retain(|(t, id)| {
        if *t == me {
            bitmaps.remove(id);
        }
        *t != me
    });
}

/// `f` над растром `id` (сначала — освобождение собранных растров этого потока).
fn with_bitmap<R>(id: u64, f: impl FnOnce(&mut gfx::Canvas2D) -> R) -> Option<R> {
    BITMAPS.with(|b| {
        let mut b = b.borrow_mut();
        reap(&mut b);
        b.get_mut(&id).map(f)
    })
}

// ---- состояние контекста ----

/// `fillStyle`/`strokeStyle`: цвет (с исходными 8-битными компонентами для сериализации)
/// или градиент и узор по номеру (объекты — в `Context2D::grads` и `Context2D::patterns`).
#[derive(Clone)]
enum Paint {
    Color([u8; 3], f32),
    Gradient(u64),
    Pattern(u64),
}

/// `CanvasRenderingContext2DState`: зеркало состояния растра для геттеров.
#[derive(Clone)]
struct St {
    ctm: Matrix,
    fill: Paint,
    stroke: Paint,
    alpha: f64,
    op: &'static str,
    line_width: f64,
    cap: &'static str,
    join: &'static str,
    miter: f64,
    dash: Vec<f64>,
    dash_offset: f64,
    shadow: [f64; 3],
    shadow_color: ([u8; 3], f32),
    /// `None` — начальный `10px sans-serif` (разбирается по платформе контекста).
    font: Option<CanvasFont>,
    align: CanvasTextAlign,
    baseline: CanvasTextBaseline,
    direction: CanvasDirection,
    kerning: CanvasFontKerning,
    stretch: CanvasFontStretch,
    caps: CanvasFontVariantCaps,
    rendering: CanvasTextRendering,
    letter_spacing: String,
    word_spacing: String,
    lang: String,
    smoothing: bool,
    quality: ImageSmoothingQuality,
}

impl Default for St {
    fn default() -> St {
        St {
            ctm: IDENTITY,
            fill: Paint::Color([0, 0, 0], 1.0),
            stroke: Paint::Color([0, 0, 0], 1.0),
            alpha: 1.0,
            op: "source-over",
            line_width: 1.0,
            cap: "butt",
            join: "miter",
            miter: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            shadow: [0.0; 3],
            shadow_color: ([0, 0, 0], 0.0),
            font: None,
            align: CanvasTextAlign::Start,
            baseline: CanvasTextBaseline::Alphabetic,
            direction: CanvasDirection::Inherit,
            kerning: CanvasFontKerning::Auto,
            stretch: CanvasFontStretch::Normal,
            caps: CanvasFontVariantCaps::Normal,
            rendering: CanvasTextRendering::Auto,
            letter_spacing: "0px".into(),
            word_spacing: "0px".into(),
            lang: "inherit".into(),
            smoothing: true,
            quality: ImageSmoothingQuality::Low,
        }
    }
}

#[derive(Default)]
struct Inner {
    st: St,
    stack: Vec<St>,
    /// Текущий путь: команды с матрицей на момент добавления (для повтора после
    /// операций с `Path2D`, которые занимают путь растра).
    path: Vec<(Matrix, PathOp)>,
}

#[derive(Trace)]
pub struct Context2D {
    wrapper: WrapperSlot,
    host: HostSlot,
    /// Градиенты, на которые ссылаются состояние и стек `save()`.
    grads: MemberVec<CanvasGradient>,
    /// Узоры, на которые ссылаются состояние и стек `save()`.
    patterns: MemberVec<CanvasPattern>,
    #[no_trace]
    bitmap: GcCell<Option<Arc<BitmapId>>>,
    #[no_trace]
    inner: GcCell<Inner>,
    #[no_trace]
    attrs: GcCell<CanvasRenderingContext2DSettings>,
    /// Откат на CPU после чтений (`BaseRenderingContext2D::read_count_`, `willReadFrequently`).
    #[no_trace]
    readback: GcCell<Readback>,
    /// `origin_clean_` холста (`HTMLCanvasElement`, `OffscreenCanvas`): `false` — на нём чужая
    /// картинка, пиксели скрипту не отдаются. `ctx.reset()` не снимает, новый размер — снимает.
    #[no_trace]
    origin_clean: GcCell<bool>,
}

/// Состояние отката холста на CPU. Blink различает `willReadFrequently` «не задан» и `false`
/// (`CanvasContextCreationAttributesCore::WillReadFrequently`), в `attrs` — только «`true`».
struct Readback {
    will: CanvasWillReadFrequently,
    desynchronized: bool,
    /// `read_count_`: чтения `getImageData` ускоренного холста с незаданным `willReadFrequently`.
    reads: u32,
    /// Подложка создана (`HasBacking`): рисование, `save`, преобразования, `clearRect`, `clip`,
    /// `putImageData` (`GetOrCreatePaintCanvas`, `InitializeBacking`); `getImageData` её не создаёт
    /// (base_rendering_context_2d.cc:472). Новый размер подложку сбрасывает (`SizeChanged` →
    /// `ResetBacking`), подсказку — нет.
    backed: bool,
    /// `preferred_2d_raster_mode_ == kPreferGPU`: изначально `kPreferCPU`
    /// (canvas_rendering_context_host.h:192), `InitializeBacking` пересчитывает её
    /// (`UpdatePreferred2DRasterMode`), `DisableAcceleration` снимает. Без подложки
    /// `Is2DCanvasAccelerated` смотрит на неё (base_rendering_context_2d.cc:232-242).
    gpu_hint: bool,
}

impl Readback {
    /// `kFallbackToCPUAfterReadbacks` (base_rendering_context_2d.h:112).
    const FALLBACK_AFTER_READBACKS: u32 = 2;

    /// Растр CPU с создания: `willReadFrequently: true` (`HTMLCanvasElement::UpdatePreferred2DRasterMode`,
    /// html_canvas_element.cc:1696-1712) или ускорение уже отключено у созданной подложки.
    fn force_cpu(&self) -> bool {
        (self.backed && !self.gpu_hint) || self.will == CanvasWillReadFrequently::True
    }
}

impl Wrappable for Context2D {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.host.is_offscreen() { "OffscreenCanvasRenderingContext2D" } else { "CanvasRenderingContext2D" }
    }
}

/// Размер растра `canvas` (HTML: `width`/`height` — «rules for parsing non-negative
/// integers», ошибка — 300 × 150).
pub(crate) fn canvas_size(cx: &mut Scope<'_, '_>, el: &Node) -> (u32, u32) {
    let get = |cx: &mut Scope<'_, '_>, name: &str, def: u32| {
        el.attribute(cx, name)
            .and_then(|v| crate::forms::non_negative_int(&v))
            .unwrap_or(def)
    };
    (get(cx, "width", 300), get(cx, "height", 150))
}

fn new_bitmap(w: u32, h: u32, (raster, windows, rules): (gfx::CanvasRaster, bool, gfx::GraphiteRules)) -> Option<Arc<BitmapId>> {
    gfx::Canvas2D::with_raster(w, h, raster, windows).ok().map(|mut c| {
        c.set_graphite_rules(rules);
        Arc::new(BitmapId::new(c))
    })
}

/// Растр canvas — только из класса GPU профиля холста (`gpu_class`, ADR 112); без него — CPU.
/// Второе — платформа текста: ОС профиля Windows.
fn raster_of(profile: Option<Arc<untra_profile::Profile>>, force_cpu: bool) -> (gfx::CanvasRaster, bool, gfx::GraphiteRules) {
    let windows = profile.as_ref().is_some_and(|p| p.meta.os.family == untra_profile::types::OsFamily::Windows);
    let class = profile.and_then(|p| p.gpu_class.clone());
    let raster = match class.as_ref().map(|c| c.backend) {
        Some(untra_profile::types::CanvasBackend::Graphite) if !force_cpu => gfx::CanvasRaster::Graphite,
        _ => gfx::CanvasRaster::Cpu,
    };
    let rules = class.map_or_else(gfx::GraphiteRules::default, |c| gfx::GraphiteRules {
        unorm_write_truncate_12: c.unorm_write_truncate_12,
        blend_input_unorm8: c.blend_input_unorm8,
        filter_fraction_8bit: c.filter_fraction_8bit,
        readback_rcp_down_1ulp: c.readback_rcp_down_1ulp,
        msaa_resolve_half_down: c.msaa_resolve_half_down,
    });
    (raster, windows, rules)
}

impl Context2D {
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        host: Host<'s>,
        attrs: CanvasRenderingContext2DSettings,
        will: CanvasWillReadFrequently,
    ) -> Gc<'s, Context2D> {
        let (w, h) = host.size(cx);
        let readback = Readback { will, desynchronized: attrs.desynchronized, reads: 0, backed: false, gpu_hint: false };
        let raster = raster_of(host.profile(cx), readback.force_cpu());
        let c = Gc::new(
            cx,
            Context2D {
                wrapper: WrapperSlot::new(),
                host: HostSlot::empty_for(host),
                grads: MemberVec::new(),
                patterns: MemberVec::new(),
                bitmap: GcCell::new(new_bitmap(w, h, raster)),
                inner: GcCell::new(Inner::default()),
                attrs: GcCell::new(attrs),
                readback: GcCell::new(readback),
                origin_clean: GcCell::new(true),
            },
        );
        c.host.set(cx, host);
        c
    }

    pub(crate) fn host<'s>(&self, cx: &Scope<'s, '_>) -> Host<'s> {
        self.host.get(cx)
    }

    /// Снимок кадра с очисткой растра; состояние контекста и путь остаются (Blink
    /// `OffscreenCanvasRenderingContext2D::TransferToImageBitmap`: `GetImage`, `ResetBacking`).
    /// Очистка — запись прозрачных пикселей: отсечение, матрица и режим наложения на неё не влияют.
    pub(crate) fn take_frame(&self, cx: &mut Scope<'_, '_>) -> Option<gfx::Pixels> {
        let px = self.snapshot(cx)?;
        let clear = gfx::Pixels::new(px.width(), px.height(), vec![0u8; px.data().len()]).ok()?;
        self.gfx(cx, |c| c.put_image_data(&clear, 0, 0));
        Some(px)
    }

    /// Снимок растра (RGBA без премультипликации); холст без растра — `None`.
    pub(crate) fn snapshot(&self, cx: &mut Scope<'_, '_>) -> Option<gfx::Pixels> {
        self.gfx(cx, |c| c.snapshot().ok()).flatten()
    }

    fn id(&self, cx: &mut Scope<'_, '_>) -> Option<u64> {
        self.bitmap.with(cx, |b| b.as_ref().map(|b| b.id))
    }

    /// `f` над растром; холст без растра (нулевой или слишком большой) — ничего.
    fn gfx<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&mut gfx::Canvas2D) -> R) -> Option<R> {
        let id = self.id(cx)?;
        with_bitmap(id, f)
    }

    fn st<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&St) -> R) -> R {
        self.inner.with(cx, |i| f(&i.st))
    }

    fn set_st(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&mut St)) {
        self.inner.with(cx, |i| f(&mut i.st));
    }

    /// `GetOrCreatePaintCanvas` → `InitializeBacking`: подложка создаётся при первом рисовании,
    /// `save`, преобразовании, `clearRect`, `clip`, `isPointIn*`, `putImageData`; подсказка пересчитывается
    /// (`UpdatePreferred2DRasterMode`: GPU, если растр холста ускоряемый и нет `willReadFrequently`).
    fn ensure_backing(&self, cx: &mut Scope<'_, '_>) {
        if self.readback.with(cx, |r| r.backed) {
            return;
        }
        let Some(gpu) = self.gfx(cx, |c| c.is_accelerated()) else { return };
        self.readback.with(cx, |r| {
            r.backed = true;
            r.gpu_hint = gpu;
        });
    }

    /// `BaseRenderingContext2D::getImageData` (base_rendering_context_2d.cc:810-825): чтение
    /// ускоренного холста при незаданном `willReadFrequently` (не `desynchronized`) считается;
    /// со 2-го (`kFallbackToCPUAfterReadbacks`) ускорение отключается до самого чтения, и оно, и
    /// дальнейшее рисование — на CPU. Холст без подложки ускоренным считается по подсказке
    /// (`Is2DCanvasAccelerated`); откат на нём снимает подсказку, а следующая подложка снова GPU.
    /// У `OffscreenCanvasRenderingContext2D` отката нет: `DisableAcceleration` — пустой метод
    /// `Canvas2DRecorderContext` (canvas_2d_recorder_context.h:450).
    fn count_readback(&self, cx: &mut Scope<'_, '_>) {
        if self.host.is_offscreen() {
            return;
        }
        let (counts, backed, hint) = self.readback.with(cx, |r| {
            (r.will == CanvasWillReadFrequently::Undefined && !r.desynchronized, r.backed, r.gpu_hint)
        });
        if !counts || (!backed && !hint) || !self.gfx(cx, |c| c.is_accelerated()).unwrap_or(false) {
            return;
        }
        let fall = self.readback.with(cx, |r| {
            r.reads += 1;
            r.reads >= Readback::FALLBACK_AFTER_READBACKS
        });
        if fall {
            if backed {
                self.gfx(cx, gfx::Canvas2D::disable_acceleration);
            }
            self.readback.with(cx, |r| r.gpu_hint = false);
        }
    }

    /// `IsAccelerated` растра.
    pub(crate) fn is_accelerated(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.gfx(cx, |c| c.is_accelerated()).unwrap_or(false)
    }

    /// `fillRect` узором, картинка которого не на GPU, отключает ускорение холста до рисования
    /// (`kLargePatternDrawnToGPU`, canvas_2d_recorder_context.cc:1741); у `OffscreenCanvas` — нет.
    fn pattern_fallback(&self, cx: &mut Scope<'_, '_>) {
        let Paint::Pattern(id) = self.st(cx, |s| s.fill.clone()) else { return };
        if self.host.is_offscreen() || self.pattern(cx, id).is_none_or(|p| p.accelerated) {
            return;
        }
        self.ensure_backing(cx);
        if self.is_accelerated(cx) {
            self.gfx(cx, gfx::Canvas2D::disable_acceleration);
            self.readback.with(cx, |r| r.gpu_hint = false);
        }
    }

    /// Blink `CanvasRenderingContextHost::OriginClean`.
    pub(crate) fn origin_clean(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.origin_clean.get(cx)
    }

    /// Присвоен размер холста (Blink `HTMLCanvasElement::Reset`, `OffscreenCanvas::SetSize`): сброс
    /// контекста, растр пуст — отметка чужой картинки снята, в том числе при прежнем размере.
    pub(crate) fn size_set(&self, cx: &mut Scope<'_, '_>) {
        self.reset_all(cx);
        self.origin_clean.set(cx, true);
    }

    /// HTML «reset the rendering context to its default state»: новый растр размера холста,
    /// состояние, стек и путь по умолчанию.
    pub(crate) fn reset_all(&self, cx: &mut Scope<'_, '_>) {
        let host = self.host.get(cx);
        let (w, h) = host.size(cx);
        // Другой размер — подложка сбрасывается: `SizeChanged` → `ResetBacking`
        // (canvas_rendering_context_2d.cc:1057); подсказка остаётся, новую посчитает
        // `InitializeBacking` при первом рисовании (:1196; html_canvas_element.cc:1710);
        // `read_count_` не сбрасывается — откат повторится перед следующим `getImageData`.
        // Тот же размер — подложка прежняя (html_canvas_element.cc:891), CPU остаётся.
        let resized = self.gfx(cx, |c| (c.width(), c.height())) != Some((w, h));
        let force_cpu = self.readback.with(cx, |r| {
            if resized {
                r.backed = false;
            }
            r.force_cpu()
        });
        let raster = raster_of(host.profile(cx), force_cpu);
        self.bitmap.set(cx, new_bitmap(w, h, raster));
        self.inner.set(cx, Inner::default());
        while !self.grads.is_empty(cx) {
            self.grads.remove(cx, 0);
        }
        while !self.patterns.is_empty(cx) {
            self.patterns.remove(cx, 0);
        }
        self.drew(cx);
    }

    fn gradient<'s>(&self, cx: &mut Scope<'s, '_>, id: u64) -> Option<Gc<'s, CanvasGradient>> {
        (0..self.grads.len(cx)).filter_map(|i| self.grads.get(cx, i)).find(|g| g.id == id)
    }

    fn pattern<'s>(&self, cx: &mut Scope<'s, '_>, id: u64) -> Option<Gc<'s, CanvasPattern>> {
        (0..self.patterns.len(cx)).filter_map(|i| self.patterns.get(cx, i)).find(|p| p.id == id)
    }

    /// Убирает из `grads` и `patterns` объекты, на которые больше нет ссылок.
    fn prune(&self, cx: &mut Scope<'_, '_>) {
        let used: Vec<u64> = self.inner.with(cx, |i| {
            std::iter::once(&i.st)
                .chain(i.stack.iter())
                .flat_map(|s| [&s.fill, &s.stroke])
                .filter_map(|p| match p {
                    Paint::Gradient(id) | Paint::Pattern(id) => Some(*id),
                    Paint::Color(..) => None,
                })
                .collect()
        });
        let mut i = self.grads.len(cx);
        while i > 0 {
            i -= 1;
            if self.grads.get(cx, i).is_some_and(|g| !used.contains(&g.id)) {
                self.grads.remove(cx, i);
            }
        }
        let mut i = self.patterns.len(cx);
        while i > 0 {
            i -= 1;
            if self.patterns.get(cx, i).is_some_and(|p| !used.contains(&p.id)) {
                self.patterns.remove(cx, i);
            }
        }
    }

    /// Стиль растра из состояния: стопы градиента, матрица узора и сглаживание — на момент рисования
    /// (`CanvasStyle::ApplyToFlags`, canvas_style.cc:147; `UpdateFilterQuality`,
    /// canvas_rendering_context_2d_state.cc:799).
    fn style_of(&self, cx: &mut Scope<'_, '_>, p: &Paint) -> gfx::Style {
        match p {
            Paint::Color(rgb, a) => gfx::Style::Color(gfx::Color::rgba(rgb[0], rgb[1], rgb[2], *a)),
            Paint::Gradient(id) => match self.gradient(cx, *id) {
                Some(g) => gfx::Style::Gradient(g.data.get(cx)),
                None => gfx::Style::Color(gfx::Color::BLACK),
            },
            Paint::Pattern(id) => match self.pattern(cx, *id) {
                Some(p) => {
                    let filter = self.st(cx, |s| match s.quality {
                        _ if !s.smoothing => gfx::Filter::Nearest,
                        ImageSmoothingQuality::Low => gfx::Filter::Low,
                        ImageSmoothingQuality::Medium => gfx::Filter::Medium,
                        ImageSmoothingQuality::High => gfx::Filter::High,
                    });
                    // Blink `AffineTransform::ToSkMatrix` (affine_transform.h:198): `ClampToWithNaNTo0<float>` —
                    // `NaN` — 0, бесконечность — предел `f32`.
                    let float = |v: f64| if v.is_nan() { 0.0 } else { v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32 };
                    let matrix = p.matrix.get(cx).map(float);
                    gfx::Style::Pattern(gfx::Pattern { image: p.image.clone(), repeat: p.repeat, matrix, filter })
                }
                None => gfx::Style::Color(gfx::Color::BLACK),
            },
        }
    }

    /// Растр холста страницы изменился.
    fn drew(&self, cx: &mut Scope<'_, '_>) {
        if let Host::Element(el) = self.host(cx) {
            crate::frame_view::canvas_changed(cx, el);
        }
    }

    /// Рисование с текущими стилями.
    fn draw(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&mut gfx::Canvas2D)) {
        self.ensure_backing(cx);
        let (fill, stroke) = self.st(cx, |s| (s.fill.clone(), s.stroke.clone()));
        let (fill, stroke) = (self.style_of(cx, &fill), self.style_of(cx, &stroke));
        self.gfx(cx, |c| {
            c.set_fill_style(fill);
            c.set_stroke_style(stroke);
            f(c);
        });
        self.drew(cx);
    }

    /// Команда текущего пути: в растр и в запись (при необратимой матрице Blink путь не
    /// меняет).
    fn path_op(&self, cx: &mut Scope<'_, '_>, op: PathOp) {
        let ctm = self.st(cx, |s| s.ctm);
        if !invertible(&ctm) {
            return;
        }
        self.gfx(cx, |c| apply(c, &ctm, &op));
        self.inner.with(cx, |i| i.path.push((ctm, op)));
    }

    /// Действие над `Path2D` в текущей матрице, затем — повтор записанного пути контекста.
    fn with_path<R>(&self, cx: &mut Scope<'_, '_>, path: &Path2D, f: impl FnOnce(&mut gfx::Canvas2D) -> R) -> Option<R> {
        let ops = path.ops.get(cx);
        let (ctm, rec) = self.inner.with(cx, |i| (i.st.ctm, i.path.clone()));
        let (fill, stroke) = self.st(cx, |s| (s.fill.clone(), s.stroke.clone()));
        let (fill, stroke) = (self.style_of(cx, &fill), self.style_of(cx, &stroke));
        self.gfx(cx, |c| {
            c.set_fill_style(fill);
            c.set_stroke_style(stroke);
            c.begin_path();
            for op in ops.iter() {
                apply(c, &ctm, op);
            }
            let r = f(c);
            c.begin_path();
            for (m, op) in &rec {
                set_matrix(c, m);
                apply(c, m, op);
            }
            set_matrix(c, &ctm);
            r
        })
    }

    fn transform_by(&self, cx: &mut Scope<'_, '_>, m: Matrix) {
        self.ensure_backing(cx);
        if m.iter().any(|v| !v.is_finite()) {
            return;
        }
        let ctm = self.st(cx, |s| s.ctm);
        let n = mul(&ctm, &m);
        self.set_st(cx, |s| s.ctm = n);
        self.gfx(cx, |c| set_matrix(c, &n));
    }

    fn set_ctm(&self, cx: &mut Scope<'_, '_>, m: Matrix) {
        if m.iter().any(|v| !v.is_finite()) {
            return;
        }
        self.ensure_backing(cx);
        self.set_st(cx, |s| s.ctm = m);
        self.gfx(cx, |c| set_matrix(c, &m));
    }

    fn profile(&self, cx: &mut Scope<'_, '_>) -> Option<Arc<untra_profile::Profile>> {
        self.host.get(cx).profile(cx)
    }

    fn platform(&self, cx: &mut Scope<'_, '_>) -> Platform {
        self.profile(cx).map_or_else(Platform::host, |p| crate::style::platform_of(&p))
    }

    fn set_paint<'s>(&self, cx: &mut Scope<'s, '_>, stroke: bool, value: JsValue<'s>) -> Fallible<()> {
        let paint = if let Some(g) = value.downcast::<CanvasGradient>(cx) {
            if self.gradient(cx, g.id).is_none() {
                self.grads.push(cx, g);
            }
            Paint::Gradient(g.id)
        } else if let Some(p) = value.downcast::<CanvasPattern>(cx) {
            // Чужая картинка пачкает холст уже при присвоении (`origin_tainted_by_content_`,
            // canvas_2d_recorder_context.cc:963, 1083).
            if !p.origin_clean {
                self.origin_clean.set(cx, false);
            }
            if self.pattern(cx, p.id).is_none() {
                self.patterns.push(cx, p);
            }
            Paint::Pattern(p.id)
        } else {
            let text = value.to_string(cx).map_err(|e| Error::value(cx, e))?;
            match self.parse_color(cx, &text) {
                Some(ParsedColor::Rgba(_, rgb, a)) => Paint::Color(rgb, a),
                Some(ParsedColor::Current) => {
                    let (rgb, a) = self.current_color(cx);
                    Paint::Color(rgb, a)
                }
                None => return Ok(()),
            }
        };
        self.set_st(cx, |s| if stroke { s.stroke = paint } else { s.fill = paint });
        self.prune(cx);
        Ok(())
    }

    /// Цвет `fillStyle`/`strokeStyle`/`shadowColor` (Blink `ParseColorOrCurrentColor`). Цвета темы ОС
    /// есть только у холста документа (`GetColorProvider`), `OffscreenCanvas` раздела профиля не берёт.
    /// Схема светлая: контекст узнаёт тёмную с ближайшим пересчётом стиля холста
    /// (`HTMLCanvasElement::DidRecalcStyle`), это не сделано.
    fn parse_color(&self, cx: &mut Scope<'_, '_>, text: &str) -> Option<ParsedColor> {
        let platform = self.platform(cx);
        parse_color(text, platform).or_else(|| {
            let page = matches!(self.host.get(cx), Host::Element(_));
            let profile = page.then(|| self.profile(cx)).flatten();
            system_color(text, profile.map(|p| crate::paint_images::system_words(&p, platform)))
        })
    }

    /// `currentcolor` в `fillStyle`/`strokeStyle`/`shadowColor` (Blink
    /// `CanvasRenderingContext2D::GetCurrentColor`): у подключённого холста — `color` его
    /// встроенного стиля (`CSSParser::ParseColor`), иначе, без цвета и у `OffscreenCanvas` — чёрный.
    fn current_color(&self, cx: &mut Scope<'_, '_>) -> ([u8; 3], f32) {
        const BLACK: ([u8; 3], f32) = ([0, 0, 0], 1.0);
        let Host::Element(canvas) = self.host.get(cx) else { return BLACK };
        if !crate::shadow::is_connected(cx, canvas) {
            return BLACK;
        }
        let Some(text) = canvas.attribute(cx, "style") else { return BLACK };
        let quirks = crate::node::doc_of(cx, canvas).is_some_and(|d| d.quirks(cx) == crate::node::Quirks::Full);
        inline_color(&text, quirks, self.platform(cx)).unwrap_or(BLACK)
    }

    fn get_paint<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, stroke: bool) -> JsValue<'s> {
        let p = this.st(cx, |s| if stroke { s.stroke.clone() } else { s.fill.clone() });
        match p {
            Paint::Color(rgb, a) => JsValue::string(cx, &serialize_color(rgb, a)),
            Paint::Gradient(id) => match this.gradient(cx, id) {
                Some(g) => untra_js::to_js(cx, g).into(),
                None => JsValue::string(cx, "#000000"),
            },
            Paint::Pattern(id) => match this.pattern(cx, id) {
                Some(p) => untra_js::to_js(cx, p).into(),
                None => JsValue::string(cx, "#000000"),
            },
        }
    }

    /// Шрифт текущего `font` из шрифтов профиля и действие с ним; второй аргумент — отрезки
    /// `text` со своими шрифтами (запасные шрифты, эмодзи-представление: [`font_pieces`]).
    fn with_font<R>(
        &self,
        cx: &mut Scope<'_, '_>,
        text: &str,
        f: impl FnOnce(Option<&gfx::Font<'_>>, &[(Range<usize>, gfx::Font<'_>)]) -> R,
    ) -> R {
        let platform = self.platform(cx);
        let font = self.st(cx, |s| s.font.clone()).or_else(|| parse_font(DEFAULT_FONT, platform));
        let (Some(font), Some(profile)) = (font, self.profile(cx)) else { return f(None, &[]) };
        let measure = crate::style::text_measure(&profile);
        let Some(text_measure) = measure.as_ref().as_ref() else { return f(None, &[]) };
        let mut style = (*untra_style::ComputedStyle::initial()).clone();
        style.set(css::PropertyId::FontFamily, font.family.clone());
        style.set(css::PropertyId::FontSize, css::Value::Numeric(font.size, css::Unit::Length("px")));
        style.set(css::PropertyId::FontWeight, css::Value::Numeric(font.weight, css::Unit::Number));
        if font.italic {
            style.set(css::PropertyId::FontStyle, css::Value::Ident(css::ValueId::Italic));
        }
        let primary = text_measure.font(&style);
        let query = (font.size as f32, font.weight.clamp(1.0, 1000.0) as u16, font.italic);
        let pieces = font_pieces(text_measure, &style, query, text);
        f(primary.as_ref(), &pieces)
    }

    /// `fillText`/`strokeText` (Blink `DrawTextInternal`).
    fn draw_text(&self, cx: &mut Scope<'_, '_>, text: &str, x: f64, y: f64, max: Option<f64>, stroke: bool) {
        if !x.is_finite() || !y.is_finite() || max.is_some_and(|m| !m.is_finite() || m <= 0.0) {
            return;
        }
        let text = replace_space(text);
        let layout = self.text_layout(cx);
        let (fill, stroke_style) = self.st(cx, |s| (s.fill.clone(), s.stroke.clone()));
        let (fill, stroke_style) = (self.style_of(cx, &fill), self.style_of(cx, &stroke_style));
        let Some(id) = self.id(cx) else { return };
        self.ensure_backing(cx);
        self.with_font(cx, &text.clone(), |font, pieces| {
            let Some(font) = font else { return };
            with_bitmap(id, |c| {
                c.set_fill_style(fill);
                c.set_stroke_style(stroke_style);
                c.draw_text_pieces(font, pieces, &text, x, y, layout, max, stroke);
            });
        });
        self.drew(cx);
    }

    /// `textAlign`, `textBaseline` и `direction` состояния для `gfx` (`DrawTextInternal`, `measureText`).
    fn text_layout(&self, cx: &mut Scope<'_, '_>) -> gfx::TextLayout {
        let (align, baseline, dir) = self.st(cx, |s| (s.align, s.baseline, s.direction));
        gfx::TextLayout {
            align: match align {
                CanvasTextAlign::Start => gfx::TextAlign::Start,
                CanvasTextAlign::End => gfx::TextAlign::End,
                CanvasTextAlign::Left => gfx::TextAlign::Left,
                CanvasTextAlign::Right => gfx::TextAlign::Right,
                CanvasTextAlign::Center => gfx::TextAlign::Center,
            },
            baseline: match baseline {
                CanvasTextBaseline::Top => gfx::TextBaseline::Top,
                CanvasTextBaseline::Hanging => gfx::TextBaseline::Hanging,
                CanvasTextBaseline::Middle => gfx::TextBaseline::Middle,
                CanvasTextBaseline::Alphabetic => gfx::TextBaseline::Alphabetic,
                CanvasTextBaseline::Ideographic => gfx::TextBaseline::Ideographic,
                CanvasTextBaseline::Bottom => gfx::TextBaseline::Bottom,
            },
            rtl: matches!(dir, CanvasDirection::Rtl),
        }
    }
}

/// Отрезки `text` по шрифтам (`HarfBuzzShaper::Shape`, `FontFallbackIterator::Next`): текст
/// делится по приоритету запасного шрифта ([`emoji_segments`], `SymbolsIterator`). Для отрезка в
/// эмодзи-представлении порядок как у Blink: сначала шрифты списка `font-family`, затем
/// приоритетный шрифт эмодзи платформы (`Fonts::color_emoji_font`, `kFallbackPriorityFonts`),
/// затем общий запасной путь ([`untra_layout::GfxText::runs`]). Часть отрезка, которую не берёт
/// шрифт списка, уходит эмодзи-шрифту, если у него есть глиф каждого символа этой части.
fn font_pieces<'a>(
    text: &'a untra_layout::GfxText,
    style: &untra_style::ComputedStyle,
    (size_px, weight, italic): (f32, u16, bool),
    s: &str,
) -> Vec<(Range<usize>, gfx::Font<'a>)> {
    let mut out = Vec::new();
    let q = gfx::FontQuery { families: &[], size_px, weight, italic };
    let list: Vec<gfx::Font<'a>> = family_names(style)
        .iter()
        .filter_map(|n| text.fonts().font(&gfx::FontQuery { families: &[n.as_str()], ..q }))
        .collect();
    let emoji_font = text.fonts().color_emoji_font(&q);
    for (range, priority) in emoji_segments(s) {
        let piece = &s[range.clone()];
        let runs = text.runs(piece, style);
        let Some(emoji_font) = emoji_font.as_ref().filter(|_| priority.is_emoji()) else {
            out.extend(runs.into_iter().map(|(r, f)| (range.start + r.start..range.start + r.end, f)));
            continue;
        };
        for (r, f) in runs {
            let part = &piece[r.clone()];
            let letters = || part.chars().filter(|&c| !emoji_joiner(c));
            // Прогон из одних соединителей (ZWJ между звеньями) принадлежит последовательности: шрифт — эмодзи.
            let from_list = letters().next().is_some()
                && list.iter().any(|l| l.family().eq_ignore_ascii_case(f.family()))
                && letters().all(|c| f.has_glyph(c));
            let f = if !from_list && letters().all(|c| emoji_font.has_glyph(c)) { emoji_font.clone() } else { f };
            let r = range.start + r.start..range.start + r.end;
            out.push((r, f));
        }
    }
    out
}

/// Имена семейств `font-family` в порядке списка.
fn family_names(style: &untra_style::ComputedStyle) -> Vec<String> {
    fn one(v: &css::Value, out: &mut Vec<String>) {
        match v {
            css::Value::FamilyName(s) | css::Value::String(s) | css::Value::CustomIdent(s) => out.push(s.clone()),
            css::Value::Ident(id) => out.push(id.name().to_string()),
            css::Value::List(_, l) => l.iter().for_each(|v| one(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(v) = style.get(css::PropertyId::FontFamily) {
        one(v, &mut out);
    }
    out
}

/// Символы, у которых своего глифа в эмодзи-последовательности нет: VS15/VS16, ZWJ, теги.
fn emoji_joiner(c: char) -> bool {
    matches!(c, '\u{FE0E}' | '\u{FE0F}' | '\u{200D}' | '\u{E0020}'..='\u{E007F}')
}

/// Приоритет запасного шрифта отрезка (`FontFallbackPriority`, symbols_iterator.cc:62-71).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Symbols {
    Text,
    EmojiText,
    EmojiEmoji,
    EmojiEmojiWithVs,
}

impl Symbols {
    /// `kEmojiEmoji`, `kEmojiEmojiWithVS`: эмодзи-представление.
    fn is_emoji(self) -> bool {
        matches!(self, Symbols::EmojiEmoji | Symbols::EmojiEmojiWithVs)
    }
}

/// `SymbolsIterator` (symbols_iterator.cc:36-80) со сканером `scan_emoji_presentation`
/// (emoji-segmenter; исходника сканера в refs нет, грамматика сверена с symbols_iterator_test.cc):
/// отрезки по байтам с приоритетом, соседние отрезки одного приоритета слиты. `EmojiEmojiWithVs` —
/// `emoji_character VS16` и keycap, `EmojiText` — `emoji_character VS15` (`kEmojiTextWithVS`).
fn emoji_segments(s: &str) -> Vec<(Range<usize>, Symbols)> {
    use icu_properties::CodePointSetData;
    use icu_properties::props::{Emoji, EmojiModifier, EmojiModifierBase, EmojiPresentation, RegionalIndicator};
    let emoji = CodePointSetData::new::<Emoji>();
    let presentation = CodePointSetData::new::<EmojiPresentation>();
    let modifier = CodePointSetData::new::<EmojiModifier>();
    let base = CodePointSetData::new::<EmojiModifierBase>();
    let regional = CodePointSetData::new::<RegionalIndicator>();
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|&(_, c)| c);
    let digit = |c: char| matches!(c, '0'..='9' | '#' | '*');
    // Элемент эмодзи-последовательности с `i`: конец (индекс символа). `loose` — звено ZWJ-цепочки
    // или её начало (`emoji_character` без VS16 и без Emoji_Presentation); флаг и keycap в
    // цепочке не бывают.
    let element = |i: usize, loose: bool| -> Option<usize> {
        let c = at(i)?;
        if regional.contains(c) {
            // Одиночный региональный индикатор — текст (`kText`).
            return (!loose && at(i + 1).is_some_and(|n| regional.contains(n))).then_some(i + 2);
        }
        if digit(c) {
            return (!loose && at(i + 1) == Some('\u{FE0F}') && at(i + 2) == Some('\u{20E3}')).then_some(i + 3);
        }
        if !emoji.contains(c) {
            return None;
        }
        let mut j = i + 1;
        if base.contains(c) && at(j).is_some_and(|m| modifier.contains(m)) || at(j) == Some('\u{FE0F}') {
            j += 1;
        } else if at(j) == Some('\u{FE0E}') && !loose {
            return None;
        } else if at(j) == Some('\u{20E0}') {
            // Эмодзи + COMBINING ENCLOSING CIRCLE BACKSLASH.
            j += 1;
        } else if !(presentation.contains(c) || loose) {
            return None;
        }
        // Метки тегов `tag_base tag_spec+ tag_term`.
        let tags = (j..chars.len()).take_while(|&k| matches!(at(k), Some('\u{E0020}'..='\u{E007E}'))).count();
        if tags > 0 && at(j + tags) == Some('\u{E007F}') {
            j += tags + 1;
        }
        Some(j)
    };
    // Звено ZWJ-цепочки после `j`: конец звена.
    let link = |j: usize| (at(j) == Some('\u{200D}')).then(|| element(j + 1, true)).flatten();
    let mut out: Vec<(Range<usize>, Symbols)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].1;
        let first = element(i, false).or_else(|| element(i, true).filter(|&e| at(i + 1) != Some('\u{FE0E}') && link(e).is_some()));
        let (end, priority) = match first {
            Some(mut j) => {
                let single = j == i + 2 && at(i + 1) == Some('\u{FE0F}') || digit(c) && j == i + 3;
                let mut chained = false;
                while let Some(k) = link(j) {
                    j = k;
                    chained = true;
                }
                let vs = single && !chained;
                (j, if vs { Symbols::EmojiEmojiWithVs } else { Symbols::EmojiEmoji })
            }
            // `emoji_character` + VS15 (и keycap с VS15) — текстовое представление.
            None if digit(c) && at(i + 1) == Some('\u{FE0E}') && at(i + 2) == Some('\u{20E3}') => (i + 3, Symbols::EmojiText),
            None if !digit(c) && emoji.contains(c) && at(i + 1) == Some('\u{FE0E}') => (i + 2, Symbols::EmojiText),
            None => (i + 1, Symbols::Text),
        };
        let range = chars[i].0..chars.get(end).map_or(s.len(), |&(b, _)| b);
        match out.last_mut() {
            Some(last) if last.1 == priority => last.0.end = range.end,
            _ => out.push((range, priority)),
        }
        i = end;
    }
    out
}

/// HTML «text preparation algorithm» шаг 1: пробельные ASCII — в U+0020.
fn replace_space(s: &str) -> String {
    s.chars().map(|c| if matches!(c, '\t' | '\n' | '\x0C' | '\r') { ' ' } else { c }).collect()
}

fn invertible(m: &Matrix) -> bool {
    let det = m[0] * m[3] - m[1] * m[2];
    det != 0.0 && det.is_finite()
}

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn rule(r: Option<CanvasFillRule>) -> gfx::FillRule {
    match r {
        Some(CanvasFillRule::Evenodd) => gfx::FillRule::EvenOdd,
        _ => gfx::FillRule::NonZero,
    }
}

/// WTF `String::Number(float)` (`ToStringWithFixedPrecision`, 6 значащих цифр): EcmaScript
/// `ToPrecision`; без показателя — без хвостовых нулей, с показателем (порядок вне [-6, 6)) —
/// как есть (`1.00000e+6`).
fn fnum(v: f32) -> String {
    let v = f64::from(v);
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity".into() } else { "Infinity".into() };
    }
    if v == 0.0 {
        return "0".into();
    }
    let sci = format!("{:.5e}", v);
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-6..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mant}e{sign}{}", exp.unsigned_abs());
    }
    let s = format!("{:.*}", (5 - exp) as usize, v);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s }
}

// ---- CanvasPath: общее для контекста и Path2D ----

/// Проверка и разбор аргументов команд `CanvasPath`: `Ok(None)` — команда пропускается.
fn arc_op(x: f64, y: f64, r: f64, s: f64, e: f64, ccw: bool) -> Fallible<Option<PathOp>> {
    if !finite(&[x, y, r, s, e]) {
        return Ok(None);
    }
    if r < 0.0 {
        return Err(dom_err("IndexSizeError", format!("The radius provided ({}) is negative.", fnum(r as f32))));
    }
    Ok(Some(PathOp::Arc([x as f32, y as f32, r as f32, s as f32, e as f32], ccw)))
}

#[allow(clippy::too_many_arguments)]
fn ellipse_op(x: f64, y: f64, rx: f64, ry: f64, rot: f64, s: f64, e: f64, ccw: bool) -> Fallible<Option<PathOp>> {
    if !finite(&[x, y, rx, ry, rot, s, e]) {
        return Ok(None);
    }
    if rx < 0.0 {
        return Err(dom_err("IndexSizeError", format!("The major-axis radius provided ({}) is negative.", fnum(rx as f32))));
    }
    if ry < 0.0 {
        return Err(dom_err("IndexSizeError", format!("The minor-axis radius provided ({}) is negative.", fnum(ry as f32))));
    }
    Ok(Some(PathOp::Ellipse([x, y, rx, ry, rot, s, e].map(|v| v as f32), ccw)))
}

fn arc_to_op(x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Fallible<Option<PathOp>> {
    if !finite(&[x1, y1, x2, y2, r]) {
        return Ok(None);
    }
    if r < 0.0 {
        return Err(dom_err("IndexSizeError", format!("The radius provided ({}) is negative.", fnum(r as f32))));
    }
    Ok(Some(PathOp::ArcTo([x1, y1, x2, y2, r].map(|v| v as f32))))
}

/// Blink `CanvasPath::roundRect`.
fn round_rect_op(x: f64, y: f64, w: f64, h: f64, radii: &[DOMPointInitOrUnrestrictedDouble]) -> Fallible<Option<PathOp>> {
    if radii.is_empty() || radii.len() > 4 {
        return Err(Error::Range(format!(
            "{} radii provided. Between one and four radii are necessary.",
            radii.len()
        )));
    }
    let [mut x, mut y, mut w, mut h] = [x, y, w, h].map(|v| v as f32);
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return Ok(None);
    }
    let mut r = [(0.0f32, 0.0f32); 4];
    for (i, v) in radii.iter().enumerate() {
        r[i] = match v {
            DOMPointInitOrUnrestrictedDouble::DOMPointInit(p) => {
                let (rx, ry) = (p.x as f32, p.y as f32);
                if !rx.is_finite() || !ry.is_finite() {
                    return Ok(None);
                }
                if rx < 0.0 {
                    return Err(Error::Range(format!("X-radius value {} is negative.", fnum(rx))));
                }
                if ry < 0.0 {
                    return Err(Error::Range(format!("Y-radius value {} is negative.", fnum(ry))));
                }
                (rx, ry)
            }
            DOMPointInitOrUnrestrictedDouble::UnrestrictedDouble(a) => {
                let a = *a as f32;
                if !a.is_finite() {
                    return Ok(None);
                }
                if a < 0.0 {
                    return Err(Error::Range(format!("Radius value {} is negative.", fnum(a))));
                }
                (a, a)
            }
        };
    }
    if w == 0.0 || h == 0.0 {
        return Ok(Some(PathOp::Rect([x, y, w, h])));
    }
    // Порядок по строкам: верх-лево, верх-право, низ-лево, низ-право.
    let mut c = match radii.len() {
        1 => [r[0]; 4],
        2 => [r[0], r[1], r[1], r[0]],
        3 => [r[0], r[1], r[1], r[2]],
        _ => [r[0], r[1], r[3], r[2]],
    };
    if w < 0.0 {
        x += w;
        w = -w;
        c.swap(0, 1);
        c.swap(2, 3);
    }
    if h < 0.0 {
        y += h;
        h = -h;
        c.swap(0, 2);
        c.swap(1, 3);
    }
    // `gfx`: верх-лево, верх-право, низ-право, низ-лево.
    Ok(Some(PathOp::RoundRect([x, y, w, h], [c[0], c[1], c[3], c[2]])))
}

/// Общие команды пути: `path_op` — запись команды в путь владельца.
macro_rules! canvas_path_methods {
    () => {
        fn close_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
            this.path_op(cx, PathOp::Close);
        }
        fn move_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) {
            if finite(&[x, y]) {
                this.path_op(cx, PathOp::Move(x as f32, y as f32));
            }
        }
        fn line_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) {
            if finite(&[x, y]) {
                this.path_op(cx, PathOp::Line(x as f32, y as f32));
            }
        }
        fn quadratic_curve_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: f64, b: f64, x: f64, y: f64) {
            if finite(&[a, b, x, y]) {
                this.path_op(cx, PathOp::Quad([a, b, x, y].map(|v| v as f32)));
            }
        }
        fn bezier_curve_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: f64, b: f64, c: f64, d: f64, x: f64, y: f64) {
            if finite(&[a, b, c, d, x, y]) {
                this.path_op(cx, PathOp::Bezier([a, b, c, d, x, y].map(|v| v as f32)));
            }
        }
        fn arc_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Fallible<()> {
            if let Some(op) = arc_to_op(x1, y1, x2, y2, r)? {
                this.path_op(cx, op);
            }
            Ok(())
        }
        fn rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, w: f64, h: f64) {
            if finite(&[x, y, w, h]) {
                this.path_op(cx, PathOp::Rect([x, y, w, h].map(|v| v as f32)));
            }
        }
        fn round_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, w: f64, h: f64, radii: Vec<DOMPointInitOrUnrestrictedDouble>) -> Fallible<()> {
            if let Some(op) = round_rect_op(x, y, w, h, &radii)? {
                let at = match op {
                    PathOp::RoundRect(r, _) => Some((r[0], r[1])),
                    _ => None,
                };
                this.path_op(cx, op);
                if let Some((x, y)) = at {
                    this.path_op(cx, PathOp::Move(x, y));
                }
            }
            Ok(())
        }
        fn round_rect_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, w: f64, h: f64, radii: DOMPointInitOrUnrestrictedDouble) -> Fallible<()> {
            Self::round_rect(this, cx, x, y, w, h, vec![radii])
        }
        fn arc<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, r: f64, s: f64, e: f64, ccw: bool) -> Fallible<()> {
            if let Some(op) = arc_op(x, y, r, s, e, ccw)? {
                this.path_op(cx, op);
            }
            Ok(())
        }
        fn ellipse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, rx: f64, ry: f64, rot: f64, s: f64, e: f64, ccw: bool) -> Fallible<()> {
            if let Some(op) = ellipse_op(x, y, rx, ry, rot, s, e, ccw)? {
                this.path_op(cx, op);
            }
            Ok(())
        }
    };
}

/// HTML «canvas» `width`/`height` изменились: контекст сбрасывается (Blink
/// `HTMLCanvasElement::Reset`).
pub(crate) fn size_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(ctx) = el.rare(cx).and_then(|r| r.canvas_context.get(cx)) {
        ctx.size_set(cx);
    }
    // Blink `Reset`: WebGL — `Reshape` буфера рисования под новый размер.
    if let Some(gl) = el.rare(cx).and_then(|r| r.webgl_context.get(cx)) {
        let (w, h) = canvas_size(cx, &el);
        crate::webgl::GlObject::resize(gl, cx, w, h);
    }
}

/// Blink `HTMLCanvasElement::OriginClean`; холст без контекста чист.
pub(crate) fn origin_clean<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(rare) = el.rare(cx) else { return true };
    match (rare.bitmap_context.get(cx), rare.canvas_context.get(cx)) {
        (Some(r), _) => r.origin_clean(cx),
        (_, Some(c)) => c.origin_clean(cx),
        _ => true,
    }
}

/// Документ уничтожен (замена документа кадра, закрытие кадра): растры контекстов его
/// холстов освобождаются сразу (Blink `HTMLCanvasElement::Dispose`); контекст без растра
/// ничего не рисует. Холсты вне дерева документа освобождаются при сборке.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut cur = crate::node::next_in_tree(cx, doc, doc);
    while let Some(n) = cur {
        if let Some(ctx) = n.rare(cx).and_then(|r| r.canvas_context.get(cx)) {
            ctx.bitmap.set(cx, None);
        }
        cur = crate::node::next_in_tree(cx, n, doc);
    }
    BITMAPS.with(|b| reap(&mut b.borrow_mut()));
    crate::webgl::context_destroyed(cx, doc);
}

impl CanvasRenderingContext2DMethods<Dom> for Context2D {
    canvas_path_methods!();

    fn canvas<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        match this.host.get(cx) {
            Host::Element(el) => el,
            Host::Offscreen(_) => unreachable!("контекст OffscreenCanvas — OffscreenCanvasRenderingContext2D"),
        }
    }
    fn get_context_attributes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasRenderingContext2DSettings {
        this.attrs.get(cx)
    }
    fn is_context_lost<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> bool {
        false
    }
    fn save<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.inner.with(cx, |i| i.stack.push(i.st.clone()));
        this.ensure_backing(cx);
        this.gfx(cx, |c| c.save());
    }
    fn restore<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        let popped = this.inner.with(cx, |i| i.stack.pop().map(|s| i.st = s).is_some());
        if popped {
            this.gfx(cx, |c| c.restore());
            this.prune(cx);
        }
        Ok(())
    }
    fn reset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.reset_all(cx);
    }
    fn scale<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) {
        this.transform_by(cx, [x, 0.0, 0.0, y, 0.0, 0.0]);
    }
    fn rotate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: f64) {
        let (s, c) = a.sin_cos();
        this.transform_by(cx, [c, s, -s, c, 0.0, 0.0]);
    }
    fn translate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) {
        this.transform_by(cx, [1.0, 0.0, 0.0, 1.0, x, y]);
    }
    fn transform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        this.transform_by(cx, [a, b, c, d, e, f]);
    }
    fn set_transform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        this.set_ctm(cx, [a, b, c, d, e, f]);
    }
    fn set_transform_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, m: DOMMatrixInit) -> Fallible<()> {
        // Blink `DOMMatrixReadOnly::fromMatrix2D`: только 2D-члены.
        let m = matrix_2d(&m.base)?;
        this.set_ctm(cx, m);
        Ok(())
    }
    fn reset_transform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.set_ctm(cx, IDENTITY);
    }
    fn global_alpha<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.alpha)
    }
    fn set_global_alpha<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        if (0.0..=1.0).contains(&v) {
            this.set_st(cx, |s| s.alpha = v);
            this.gfx(cx, |c| c.set_global_alpha(v as f32));
        }
    }
    fn global_composite_operation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.st(cx, |s| s.op.to_string())
    }
    fn set_global_composite_operation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        if let Some(op) = gfx::COMPOSITE_OPS.iter().find(|o| **o == v) {
            this.set_st(cx, |s| s.op = op);
            this.gfx(cx, |c| c.set_composite(op));
        }
    }
    fn image_smoothing_enabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.st(cx, |s| s.smoothing)
    }
    fn set_image_smoothing_enabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: bool) {
        this.set_st(cx, |s| s.smoothing = v);
    }
    fn image_smoothing_quality<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> ImageSmoothingQuality {
        this.st(cx, |s| s.quality)
    }
    fn set_image_smoothing_quality<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: ImageSmoothingQuality) {
        this.set_st(cx, |s| s.quality = v);
    }
    fn stroke_style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        Self::get_paint(this, cx, true)
    }
    fn set_stroke_style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<()> {
        this.set_paint(cx, true, v)
    }
    fn fill_style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        Self::get_paint(this, cx, false)
    }
    fn set_fill_style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Fallible<()> {
        this.set_paint(cx, false, v)
    }
    fn create_linear_gradient<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x0: f64, y0: f64, x1: f64, y1: f64) -> Gc<'s, CanvasGradient> {
        let [x0, y0, x1, y1] = [x0, y0, x1, y1].map(|v| v as f32);
        CanvasGradient::new(cx, gfx::GradientKind::Linear { x0, y0, x1, y1 })
    }
    fn create_radial_gradient<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Fallible<Gc<'s, CanvasGradient>> {
        if r0 < 0.0 || r1 < 0.0 {
            let m = if r0 < 0.0 { "The r0 provided is less than 0." } else { "The r1 provided is less than 0." };
            return Err(dom_err("IndexSizeError", m));
        }
        let [x0, y0, r0, x1, y1, r1] = [x0, y0, r0, x1, y1, r1].map(|v| v as f32);
        Ok(CanvasGradient::new(cx, gfx::GradientKind::Radial { x0, y0, r0, x1, y1, r1 }))
    }
    fn create_conic_gradient<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, angle: f64, x: f64, y: f64) -> Gc<'s, CanvasGradient> {
        let [angle, x, y] = [angle, x, y].map(|v| v as f32);
        CanvasGradient::new(cx, gfx::GradientKind::Conic { angle, x, y })
    }
    /// Blink `Canvas2DRecorderContext::createPattern` (canvas_2d_recorder_context.cc:2433): вид
    /// источника, повтор, картинка.
    fn create_pattern<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image: CanvasImageSource<'s>, repetition: String) -> Fallible<Option<Gc<'s, CanvasPattern>>> {
        check_source(cx, &image)?;
        let repeat = match repetition.as_str() {
            "" | "repeat" => gfx::Repeat::Both,
            "no-repeat" => gfx::Repeat::None,
            "repeat-x" => gfx::Repeat::X,
            "repeat-y" => gfx::Repeat::Y,
            other => {
                let m = format!("The provided type ('{other}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'.");
                return Err(dom_err("SyntaxError", m));
            }
        };
        let default = this.host.get(cx).size(cx);
        // `Pattern::IsTextureBacked`: снимок ускоренного холста 2D или живого контекста WebGL. Снимок WebGL —
        // текстура при композиции на GPU (`GetSharedImageResourceProvider`, webgl_rendering_context_base.cc:2206),
        // без неё не ускорен и сам холст 2D (`CreateBacking`, canvas_rendering_context_2d.cc:1081): отката нет в
        // обоих случаях. Потерянный контекст — прозрачная картинка CPU (html_canvas_element.cc:2002).
        let webgl = match &image {
            CanvasImageSource::HTMLCanvasElement(el) => el.rare(cx).and_then(|r| r.webgl_context.get(cx)),
            _ => None,
        };
        let accelerated = if let Some(g) = webgl {
            !<crate::webgl::GlObject as untra_bindings::WebGLRenderingContextMethods<Dom>>::is_context_lost(g, cx)
        } else {
            match &image {
                CanvasImageSource::HTMLCanvasElement(el) => el.rare(cx).and_then(|r| r.canvas_context.get(cx)),
                CanvasImageSource::OffscreenCanvas(c) => crate::offscreen_canvas::context_2d(cx, c),
                _ => None,
            }
            .is_some_and(|c| c.is_accelerated(cx))
        };
        let Some((image, origin_clean)) = pattern_image(cx, image, default)? else { return Ok(None) };
        Ok(Some(CanvasPattern::new(cx, image, repeat, origin_clean, accelerated)))
    }
    fn shadow_offset_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.shadow[0])
    }
    fn set_shadow_offset_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        this.set_shadow(cx, 0, v);
    }
    fn shadow_offset_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.shadow[1])
    }
    fn set_shadow_offset_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        this.set_shadow(cx, 1, v);
    }
    fn shadow_blur<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.shadow[2])
    }
    fn set_shadow_blur<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        if v >= 0.0 {
            this.set_shadow(cx, 2, v);
        }
    }
    fn shadow_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let (rgb, a) = this.st(cx, |s| s.shadow_color);
        serialize_color(rgb, a)
    }
    fn set_shadow_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        let c = match this.parse_color(cx, &v) {
            Some(ParsedColor::Rgba(_, rgb, a)) => (rgb, a),
            Some(ParsedColor::Current) => this.current_color(cx),
            None => return,
        };
        this.set_st(cx, |s| s.shadow_color = c);
        this.sync_shadow(cx);
    }
    fn clear_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, w: f64, h: f64) {
        if finite(&[x, y, w, h]) {
            this.ensure_backing(cx);
            this.gfx(cx, |c| c.clear_rect(x as f32, y as f32, w as f32, h as f32));
            this.drew(cx);
        }
    }
    fn draw_image<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image: CanvasImageSource<'s>, x: f64, y: f64) -> Fallible<()> {
        this.draw_source(cx, image, |w, h| ([0.0, 0.0, w, h], [x, y, w, h]))
    }
    fn draw_image_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image: CanvasImageSource<'s>, x: f64, y: f64, w: f64, h: f64) -> Fallible<()> {
        this.draw_source(cx, image, |sw, sh| ([0.0, 0.0, sw, sh], [x, y, w, h]))
    }
    fn draw_image_3<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        image: CanvasImageSource<'s>,
        sx: f64,
        sy: f64,
        sw: f64,
        sh: f64,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) -> Fallible<()> {
        this.draw_source(cx, image, |_, _| ([sx, sy, sw, sh], [dx, dy, dw, dh]))
    }
    fn fill_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, w: f64, h: f64) {
        // `ValidateRectForCanvas` (canvas_rendering_context.h:398): нулевой прямоугольник не рисуется
        // и ускорение не отключает.
        if finite(&[x, y, w, h]) && (w != 0.0 || h != 0.0) {
            this.pattern_fallback(cx);
            this.draw(cx, |c| c.fill_rect(x as f32, y as f32, w as f32, h as f32));
        }
    }
    fn stroke_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, w: f64, h: f64) {
        if finite(&[x, y, w, h]) && (w != 0.0 || h != 0.0) {
            this.draw(cx, |c| c.stroke_rect(x as f32, y as f32, w as f32, h as f32));
        }
    }
    fn begin_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.inner.with(cx, |i| i.path.clear());
        this.gfx(cx, |c| c.begin_path());
    }
    fn fill<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, r: Option<CanvasFillRule>) {
        this.draw(cx, |c| c.fill(rule(r)));
    }
    fn fill_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, path: Gc<'s, Path2D>, r: Option<CanvasFillRule>) {
        this.ensure_backing(cx);
        this.with_path(cx, &path, |c| c.fill(rule(r)));
        this.drew(cx);
    }
    fn stroke<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.draw(cx, |c| c.stroke());
    }
    fn stroke_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, path: Gc<'s, Path2D>) {
        this.ensure_backing(cx);
        this.with_path(cx, &path, |c| c.stroke());
        this.drew(cx);
    }
    fn clip<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, r: Option<CanvasFillRule>) {
        this.ensure_backing(cx);
        this.gfx(cx, |c| c.clip(rule(r)));
    }
    fn clip_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, path: Gc<'s, Path2D>, r: Option<CanvasFillRule>) {
        this.ensure_backing(cx);
        this.with_path(cx, &path, |c| c.clip(rule(r)));
    }
    fn is_point_in_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64, r: Option<CanvasFillRule>) -> bool {
        this.ensure_backing(cx);
        finite(&[x, y]) && this.gfx(cx, |c| c.is_point_in_path(x as f32, y as f32, rule(r))).unwrap_or(false)
    }
    fn is_point_in_path_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, path: Gc<'s, Path2D>, x: f64, y: f64, r: Option<CanvasFillRule>) -> bool {
        this.ensure_backing(cx);
        finite(&[x, y]) && this.with_path(cx, &path, |c| c.is_point_in_path(x as f32, y as f32, rule(r))).unwrap_or(false)
    }
    fn line_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.line_width)
    }
    fn set_line_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        if v.is_finite() && v > 0.0 {
            this.set_st(cx, |s| s.line_width = v);
            this.gfx(cx, |c| c.set_line_width(v as f32));
        }
    }
    fn line_cap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.st(cx, |s| s.cap.to_string())
    }
    fn set_line_cap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        let (name, cap) = match v.as_str() {
            "butt" => ("butt", gfx::LineCap::Butt),
            "round" => ("round", gfx::LineCap::Round),
            "square" => ("square", gfx::LineCap::Square),
            _ => return,
        };
        this.set_st(cx, |s| s.cap = name);
        this.gfx(cx, |c| c.set_line_cap(cap));
    }
    fn line_join<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.st(cx, |s| s.join.to_string())
    }
    fn set_line_join<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        let (name, join) = match v.as_str() {
            "miter" => ("miter", gfx::LineJoin::Miter),
            "round" => ("round", gfx::LineJoin::Round),
            "bevel" => ("bevel", gfx::LineJoin::Bevel),
            _ => return,
        };
        this.set_st(cx, |s| s.join = name);
        this.gfx(cx, |c| c.set_line_join(join));
    }
    fn miter_limit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.miter)
    }
    fn set_miter_limit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        if v.is_finite() && v > 0.0 {
            this.set_st(cx, |s| s.miter = v);
            this.gfx(cx, |c| c.set_miter_limit(v as f32));
        }
    }
    fn set_line_dash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Vec<f64>) {
        if v.iter().any(|x| !x.is_finite() || *x < 0.0) {
            return;
        }
        let mut d = v;
        if d.len() % 2 == 1 {
            d.extend_from_slice(&d.clone());
        }
        let f: Vec<f32> = d.iter().map(|x| *x as f32).collect();
        this.set_st(cx, |s| s.dash = d);
        this.gfx(cx, |c| c.set_line_dash(&f));
    }
    fn get_line_dash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<f64> {
        this.st(cx, |s| s.dash.clone())
    }
    fn line_dash_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.st(cx, |s| s.dash_offset)
    }
    fn set_line_dash_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: f64) {
        if v.is_finite() {
            this.set_st(cx, |s| s.dash_offset = v);
            this.gfx(cx, |c| c.set_line_dash_offset(v as f32));
        }
    }
    fn fill_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: String, x: f64, y: f64, max: Option<f64>) {
        this.draw_text(cx, &text, x, y, max, false);
    }
    fn stroke_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: String, x: f64, y: f64, max: Option<f64>) {
        this.draw_text(cx, &text, x, y, max, true);
    }
    fn measure_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: String) -> Gc<'s, TextMetrics> {
        let text = replace_space(&text);
        let layout = this.text_layout(cx);
        let m = this.with_font(cx, &text, |f, pieces| f.map(|f| f.measure_text_pieces(&text, layout, pieces)).unwrap_or_default());
        Gc::new(cx, TextMetrics { wrapper: WrapperSlot::new(), m })
    }
    fn create_image_data<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, other: Gc<'s, ImageData>) -> Fallible<Gc<'s, ImageData>> {
        ImageData::create(cx, other.width, other.height, other.color_space, other.kind)
    }
    fn create_image_data_2<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sw: i32, sh: i32) -> Fallible<Gc<'s, ImageData>> {
        ImageData::create(cx, sw.unsigned_abs(), sh.unsigned_abs(), PredefinedColorSpace::Srgb, BufferKind::Uint8Clamped)
    }
    fn create_image_data_3<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sw: i32, sh: i32, settings: ImageDataSettings) -> Fallible<Gc<'s, ImageData>> {
        let (space, kind) = settings_of(&settings);
        ImageData::create(cx, sw.unsigned_abs(), sh.unsigned_abs(), space, kind)
    }
    fn get_image_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sx: i32, sy: i32, sw: i32, sh: i32) -> Fallible<Gc<'s, ImageData>> {
        Self::get_image_data_2(this, cx, sx, sy, sw, sh, default_settings())
    }
    fn get_image_data_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sx: i32, sy: i32, sw: i32, sh: i32, settings: ImageDataSettings) -> Fallible<Gc<'s, ImageData>> {
        // Blink `BaseRenderingContext2D::getImageDataInternal`: раньше проверки размеров.
        if !this.origin_clean(cx) {
            return Err(dom_err("SecurityError", "The canvas has been tainted by cross-origin data."));
        }
        if sw == 0 || sh == 0 {
            let m = if sw != 0 { "The source height is 0." } else { "The source width is 0." };
            return Err(dom_err("IndexSizeError", m));
        }
        // Отрицательный размер — прямоугольник в другую сторону.
        let (sx, w) = if sw < 0 { (i64::from(sx) + i64::from(sw), sw.unsigned_abs()) } else { (i64::from(sx), sw as u32) };
        let (sy, h) = if sh < 0 { (i64::from(sy) + i64::from(sh), sh.unsigned_abs()) } else { (i64::from(sy), sh as u32) };
        if !fits_image_data(w, h) {
            return Err(Error::Range("Out of memory at ImageData creation".into()));
        }
        let (space, kind) = settings_of(&settings);
        let (sx, sy) = (sx.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32, sy.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32);
        this.count_readback(cx);
        let px = this.gfx(cx, |c| c.get_image_data(sx, sy, w, h).ok()).flatten();
        let bytes = px.map_or_else(|| vec![0u8; w as usize * h as usize * 4], |p| p.data().to_vec());
        ImageData::from_u8(cx, w, h, space, kind, &bytes)
    }
    fn put_image_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: Gc<'s, ImageData>, dx: i32, dy: i32) -> Fallible<()> {
        let (w, h) = (data.width as i32, data.height as i32);
        Self::put_image_data_2(this, cx, data, dx, dy, 0, 0, w, h)
    }
    fn put_image_data_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: Gc<'s, ImageData>, dx: i32, dy: i32, mut x: i32, mut y: i32, mut w: i32, mut h: i32) -> Fallible<()> {
        let bytes = data.to_u8(cx).ok_or_else(|| dom_err("InvalidStateError", "The source data has been detached."))?;
        // `CanCreateBacking` — до проверки на пустой прямоугольник.
        this.ensure_backing(cx);
        if w < 0 {
            x = x.saturating_add(w);
            w = w.saturating_neg();
        }
        if h < 0 {
            y = y.saturating_add(h);
            h = h.saturating_neg();
        }
        let (iw, ih) = (data.width as i64, data.height as i64);
        let (x0, y0) = (i64::from(x).max(0), i64::from(y).max(0));
        let (x1, y1) = ((i64::from(x) + i64::from(w)).min(iw), (i64::from(y) + i64::from(h)).min(ih));
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let mut sub = Vec::with_capacity(cw * ch * 4);
        for row in y0 as usize..y1 as usize {
            let start = (row * iw as usize + x0 as usize) * 4;
            sub.extend_from_slice(&bytes[start..start + cw * 4]);
        }
        let Ok(px) = gfx::Pixels::new(cw as u32, ch as u32, sub) else { return Ok(()) };
        let (tx, ty) = (i64::from(dx) + x0, i64::from(dy) + y0);
        let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        this.gfx(cx, |c| c.put_image_data(&px, clamp(tx), clamp(ty)));
        this.drew(cx);
        Ok(())
    }
    fn font<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        // Blink `BaseRenderingContext2D::font`: `small-caps` — по текущему `fontVariantCaps`.
        let platform = this.platform(cx);
        let (font, caps) = this.st(cx, |s| (s.font.clone(), s.caps));
        match font.or_else(|| parse_font(DEFAULT_FONT, platform)) {
            Some(f) => f.serialize(caps == CanvasFontVariantCaps::SmallCaps),
            None => DEFAULT_FONT.to_owned(),
        }
    }
    fn set_font<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        let platform = this.platform(cx);
        if let Some(f) = parse_font(&v, platform) {
            // `CanvasRenderingContext2DState::SetFont`: `fontVariantCaps` и `fontStretch` — из шрифта.
            this.set_st(cx, |s| {
                s.caps = if f.small_caps { CanvasFontVariantCaps::SmallCaps } else { CanvasFontVariantCaps::Normal };
                s.stretch = f.stretch;
                s.font = Some(f);
            });
        }
    }
    fn text_align<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasTextAlign {
        this.st(cx, |s| s.align)
    }
    fn set_text_align<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasTextAlign) {
        this.set_st(cx, |s| s.align = v);
    }
    fn text_baseline<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasTextBaseline {
        this.st(cx, |s| s.baseline)
    }
    fn set_text_baseline<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasTextBaseline) {
        this.set_st(cx, |s| s.baseline = v);
    }
    fn direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasDirection {
        this.st(cx, |s| s.direction)
    }
    fn set_direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasDirection) {
        this.set_st(cx, |s| s.direction = v);
    }
    fn font_kerning<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasFontKerning {
        this.st(cx, |s| s.kerning)
    }
    fn set_font_kerning<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasFontKerning) {
        this.set_st(cx, |s| s.kerning = v);
    }
    fn font_stretch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasFontStretch {
        this.st(cx, |s| s.stretch)
    }
    fn set_font_stretch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasFontStretch) {
        this.set_st(cx, |s| s.stretch = v);
    }
    fn font_variant_caps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasFontVariantCaps {
        this.st(cx, |s| s.caps)
    }
    fn set_font_variant_caps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasFontVariantCaps) {
        this.set_st(cx, |s| s.caps = v);
    }
    fn letter_spacing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.st(cx, |s| s.letter_spacing.clone())
    }
    fn set_letter_spacing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        let platform = this.platform(cx);
        if let Some(t) = parse_spacing(&v, platform) {
            this.set_st(cx, |s| s.letter_spacing = t);
        }
    }
    fn word_spacing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.st(cx, |s| s.word_spacing.clone())
    }
    fn set_word_spacing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        let platform = this.platform(cx);
        if let Some(t) = parse_spacing(&v, platform) {
            this.set_st(cx, |s| s.word_spacing = t);
        }
    }
    fn text_rendering<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> CanvasTextRendering {
        this.st(cx, |s| s.rendering)
    }
    fn set_text_rendering<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: CanvasTextRendering) {
        this.set_st(cx, |s| s.rendering = v);
    }
    fn lang<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.st(cx, |s| s.lang.clone())
    }
    fn set_lang<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: String) {
        this.set_st(cx, |s| s.lang = v);
    }
}

impl Context2D {
    fn set_shadow(&self, cx: &mut Scope<'_, '_>, i: usize, v: f64) {
        if v.is_finite() {
            self.set_st(cx, |s| s.shadow[i] = v);
            self.sync_shadow(cx);
        }
    }
    fn sync_shadow(&self, cx: &mut Scope<'_, '_>) {
        let (sh, (rgb, a)) = self.st(cx, |s| (s.shadow, s.shadow_color));
        let color = gfx::Color::rgba(rgb[0], rgb[1], rgb[2], a);
        self.gfx(cx, |c| c.set_shadow(sh[0] as f32, sh[1] as f32, sh[2] as f32, color));
    }
}

/// `letterSpacing`/`wordSpacing`: длина CSS (Blink `setLetterSpacing`: иначе — без изменений).
fn parse_spacing(text: &str, platform: Platform) -> Option<String> {
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
    let parsed = css::parse_value(css::PropertyId::LetterSpacing, text, &ctx)?;
    match parsed.into_iter().next()?.1 {
        css::Value::Numeric(n, css::Unit::Length(u)) => Some(format!("{}{u}", css::format_number(n))),
        _ => None,
    }
}

/// Blink `DOMMatrixReadOnly::fromMatrix2D` (Geometry «validate and fixup (2D)»).
fn matrix_2d(m: &DOMMatrix2DInit) -> Fallible<Matrix> {
    let pick = |a: Option<f64>, m: Option<f64>, def: f64| match (a, m) {
        (Some(a), Some(m)) if !(a == m || (a.is_nan() && m.is_nan())) => {
            Err(Error::Type("Property mismatch on matrix initialization.".into()))
        }
        _ => Ok(m.or(a).unwrap_or(def)),
    };
    Ok([
        pick(m.a, m.m11, 1.0)?,
        pick(m.b, m.m12, 0.0)?,
        pick(m.c, m.m21, 0.0)?,
        pick(m.d, m.m22, 1.0)?,
        pick(m.e, m.m41, 0.0)?,
        pick(m.f, m.m42, 0.0)?,
    ])
}

// ---- CanvasGradient ----

/// Номера градиентов и узоров — общие.
static NEXT_GRADIENT: AtomicU64 = AtomicU64::new(1);

#[derive(Trace)]
pub struct CanvasGradient {
    wrapper: WrapperSlot,
    #[no_trace]
    id: u64,
    #[no_trace]
    data: GcCell<gfx::Gradient>,
}

impl Wrappable for CanvasGradient {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CanvasGradient"
    }
}

impl CanvasGradient {
    fn new<'s>(cx: &mut Scope<'s, '_>, kind: gfx::GradientKind) -> Gc<'s, CanvasGradient> {
        Gc::new(
            cx,
            CanvasGradient {
                wrapper: WrapperSlot::new(),
                id: NEXT_GRADIENT.fetch_add(1, Ordering::Relaxed),
                data: GcCell::new(gfx::Gradient { kind, stops: Vec::new() }),
            },
        )
    }
}

impl CanvasGradientMethods<Dom> for CanvasGradient {
    fn add_color_stop<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, offset: f64, color: String) -> Fallible<()> {
        if !(0.0..=1.0).contains(&offset) {
            return Err(dom_err(
                "IndexSizeError",
                format!("The provided value ({}) is outside the range (0.0, 1.0).", crate::forms::js_number_string(offset)),
            ));
        }
        // Цвет стопа — без окна и профиля: от признаков платформы разбор сейчас не зависит
        // (цвета CSS без runtime-флагов с делением по ОС); платформа — целевая, Windows (ADR 148).
        let c = match parse_color(&color, Platform::Win).or_else(|| system_color(&color, None)) {
            Some(ParsedColor::Rgba(c, ..)) => c,
            Some(ParsedColor::Current) => gfx::Color::BLACK,
            None => {
                return Err(dom_err("SyntaxError", format!("The value provided ('{color}') could not be parsed as a color.")));
            }
        };
        this.data.with(cx, |g| g.stops.push((offset as f32, c)));
        Ok(())
    }
}

// ---- CanvasPattern ----

/// Blink `CanvasPattern` (canvas_pattern.cc): картинка снята при создании.
#[derive(Trace)]
pub struct CanvasPattern {
    wrapper: WrapperSlot,
    #[no_trace]
    id: u64,
    /// `None` — прозрачный узор.
    #[no_trace]
    image: Option<gfx::BitmapImage>,
    #[no_trace]
    repeat: gfx::Repeat,
    #[no_trace]
    origin_clean: bool,
    /// Картинка на GPU (`Pattern::IsTextureBacked`).
    #[no_trace]
    accelerated: bool,
    #[no_trace]
    matrix: GcCell<Matrix>,
}

impl Wrappable for CanvasPattern {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CanvasPattern"
    }
}

impl CanvasPattern {
    fn new<'s>(cx: &mut Scope<'s, '_>, image: Option<gfx::BitmapImage>, repeat: gfx::Repeat, origin_clean: bool, accelerated: bool) -> Gc<'s, CanvasPattern> {
        let id = NEXT_GRADIENT.fetch_add(1, Ordering::Relaxed);
        Gc::new(cx, CanvasPattern { wrapper: WrapperSlot::new(), id, image, repeat, origin_clean, accelerated, matrix: GcCell::new(IDENTITY) })
    }
}

impl CanvasPatternMethods<Dom> for CanvasPattern {
    fn set_transform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, transform: DOMMatrix2DInit) -> Fallible<()> {
        let m = matrix_2d(&transform)?;
        this.matrix.set(cx, m);
        Ok(())
    }
}

// ---- Path2D ----

#[derive(Trace)]
pub struct Path2D {
    wrapper: WrapperSlot,
    #[no_trace]
    ops: GcCell<Arc<Vec<PathOp>>>,
}

impl Wrappable for Path2D {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Path2D"
    }
}

impl Path2D {
    fn path_op(&self, cx: &mut Scope<'_, '_>, op: PathOp) {
        self.ops.with(cx, |o| Arc::make_mut(o).push(op));
    }
}

impl Path2DMethods<Dom> for Path2D {
    canvas_path_methods!();

    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: Option<Path2DOrString<'s, Dom>>) -> Fallible<Gc<'s, Self>> {
        let ops = match init {
            Some(Path2DOrString::Path2D(p)) => p.ops.get(cx),
            // Путь из данных SVG — долг (SPEC dom): пустой путь, как при ошибке в первой команде.
            Some(Path2DOrString::String(_)) | None => Arc::new(Vec::new()),
        };
        Ok(Gc::new(cx, Path2D { wrapper: WrapperSlot::new(), ops: GcCell::new(ops) }))
    }
    fn add_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, path: Gc<'s, Path2D>, m: DOMMatrix2DInit) -> Fallible<()> {
        let m = matrix_2d(&m)?;
        if !finite(&m) || !invertible(&m) {
            return Ok(());
        }
        let ops = path.ops.get(cx);
        this.path_op(cx, PathOp::Sub(m, ops));
        Ok(())
    }
}

// ---- ImageData ----

/// Blink `kMaxImageDataSizeInBytes` = `partition_alloc::MaxAllocationSize()`:
/// `MaxDirectMapped()` = 2³¹ − `kSuperPageSize` (2 МиБ) на 64-битных сборках Chrome 157.
const MAX_IMAGE_DATA_BYTES: u64 = (1 << 31) - (1 << 21);

/// Blink `ValidateAndCreate` без данных: предел — число элементов 4·w·h (каналы), не байтов,
/// при любом `pixelFormat`.
fn fits_image_data(w: u32, h: u32) -> bool {
    u64::from(w) * u64::from(h) * 4 <= MAX_IMAGE_DATA_BYTES
}

/// Blink `ImageData::AllocateAndValidateDataArray`: байты буфера `pixelFormat` (4·w·h элементов
/// по 1, 2 или 4 байта) не больше предела.
fn fits_image_data_bytes(w: u32, h: u32, kind: BufferKind) -> bool {
    u64::from(w) * u64::from(h) * 4 * element_size(kind) as u64 <= MAX_IMAGE_DATA_BYTES
}

#[derive(Trace)]
pub struct ImageData {
    wrapper: WrapperSlot,
    #[no_trace]
    width: u32,
    #[no_trace]
    height: u32,
    #[no_trace]
    color_space: PredefinedColorSpace,
    #[no_trace]
    kind: BufferKind,
    data: TracedRef,
}

impl Wrappable for ImageData {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ImageData"
    }
}

/// `PredefinedColorSpace` в порядке IDL (номер — в снимке `[Serializable]`).
const COLOR_SPACES: [PredefinedColorSpace; 8] = [
    PredefinedColorSpace::Srgb,
    PredefinedColorSpace::Rec2020,
    PredefinedColorSpace::DisplayP3,
    PredefinedColorSpace::Rec2100Hlg,
    PredefinedColorSpace::Rec2100Pq,
    PredefinedColorSpace::SrgbLinear,
    PredefinedColorSpace::DisplayP3Linear,
    PredefinedColorSpace::Rec2100Linear,
];

/// `ImageDataSettings` по умолчанию (`{}`: `pixelFormat` — `rgba-unorm8`).
fn default_settings() -> ImageDataSettings {
    ImageDataSettings { color_space: None, pixel_format: ImageDataPixelFormat::RgbaUnorm8 }
}

fn settings_of(s: &ImageDataSettings) -> (PredefinedColorSpace, BufferKind) {
    let kind = match s.pixel_format {
        ImageDataPixelFormat::RgbaFloat16 => BufferKind::Float16,
        ImageDataPixelFormat::RgbaFloat32 => BufferKind::Float32,
        ImageDataPixelFormat::RgbaUnorm8 => BufferKind::Uint8Clamped,
    };
    (s.color_space.unwrap_or(PredefinedColorSpace::Srgb), kind)
}

fn element_size(k: BufferKind) -> usize {
    match k {
        BufferKind::Float16 => 2,
        BufferKind::Float32 => 4,
        _ => 1,
    }
}

impl ImageData {
    fn wrap<'s>(cx: &mut Scope<'s, '_>, w: u32, h: u32, space: PredefinedColorSpace, kind: BufferKind, bytes: Vec<u8>) -> Fallible<Gc<'s, ImageData>> {
        let buf = JsBuffer::new(cx, kind, bytes).ok_or_else(|| Error::Range("Out of memory at ImageData creation".into()))?;
        let d = Gc::new(cx, ImageData { wrapper: WrapperSlot::new(), width: w, height: h, color_space: space, kind, data: TracedRef::empty() });
        d.data.set(cx, Some(buf.into()));
        Ok(d)
    }

    /// Blink `ImageData::ValidateAndCreate` без данных (режим ошибок контекста 2D).
    fn create<'s>(cx: &mut Scope<'s, '_>, w: u32, h: u32, space: PredefinedColorSpace, kind: BufferKind) -> Fallible<Gc<'s, ImageData>> {
        check_size(w, Some(h))?;
        if !fits_image_data(w, h) {
            return Err(Error::Range("Out of memory at ImageData creation.".into()));
        }
        // `AllocateAndValidateDataArray`: байты буфера формата — тот же предел.
        if !fits_image_data_bytes(w, h, kind) {
            return Err(Error::Range("Out of memory at ImageData creation".into()));
        }
        Self::wrap(cx, w, h, space, kind, vec![0u8; w as usize * h as usize * 4 * element_size(kind)])
    }

    /// Из RGBA8 без премультипликации в формат `kind`.
    fn from_u8<'s>(cx: &mut Scope<'s, '_>, w: u32, h: u32, space: PredefinedColorSpace, kind: BufferKind, px: &[u8]) -> Fallible<Gc<'s, ImageData>> {
        let bytes = match kind {
            BufferKind::Float32 => px.iter().flat_map(|v| (f32::from(*v) / 255.0).to_le_bytes()).collect(),
            BufferKind::Float16 => px.iter().flat_map(|v| f32_to_f16(f32::from(*v) / 255.0).to_le_bytes()).collect(),
            _ => px.to_vec(),
        };
        Self::wrap(cx, w, h, space, kind, bytes)
    }

    /// Пиксели `createImageBitmap(imageData)` (`None` — буфер отсоединён).
    pub(crate) fn pixels(&self, cx: &mut Scope<'_, '_>) -> Option<gfx::Pixels> {
        gfx::Pixels::new(self.width, self.height, self.to_u8(cx)?).ok()
    }

    /// RGBA8 данных (`None` — буфер отсоединён).
    fn to_u8(&self, cx: &mut Scope<'_, '_>) -> Option<Vec<u8>> {
        let buf = self.data.get(cx)?.as_buffer()?;
        if buf.is_detached(cx) {
            return None;
        }
        let raw = buf.to_vec(cx);
        let q = |f: f32| (f.clamp(0.0, 1.0) * 255.0).round() as u8;
        Some(match self.kind {
            BufferKind::Float32 => raw.as_chunks::<4>().0.iter().map(|c| q(f32::from_le_bytes(*c))).collect(),
            BufferKind::Float16 => raw.as_chunks::<2>().0.iter().map(|c| q(f16_to_f32(u16::from_le_bytes(*c)))).collect(),
            _ => raw,
        })
    }
}

/// Blink `ValidateAndCreate`: проверки ширины и высоты.
fn check_size(w: u32, h: Option<u32>) -> Fallible<()> {
    if w == 0 {
        return Err(dom_err("IndexSizeError", "The source width is zero or not a number."));
    }
    if w > i32::MAX as u32 {
        return Err(dom_err("IndexSizeError", "The requested image size exceeds the supported range."));
    }
    if let Some(h) = h {
        if h == 0 {
            return Err(dom_err("IndexSizeError", "The source height is zero or not a number."));
        }
        if h > i32::MAX as u32 {
            return Err(dom_err("IndexSizeError", "The requested image size exceeds the supported range."));
        }
    }
    Ok(())
}

fn f32_to_f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let r = m >> shift;
        let rem = m & ((1 << shift) - 1);
        let r = if rem > half || (rem == half && r & 1 == 1) { r + 1 } else { r };
        return sign | r as u16;
    }
    let r = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    let r = if rem > 0x1000 || (rem == 0x1000 && r & 1 == 1) { r + 1 } else { r };
    sign | r as u16
}

fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let man = f32::from(h & 0x3ff);
    match exp {
        0 => sign * man * 2f32.powi(-24),
        0x1f => if man == 0.0 { sign * f32::INFINITY } else { f32::NAN },
        e => sign * (1.0 + man / 1024.0) * 2f32.powi(e - 15),
    }
}

impl ImageDataMethods<Dom> for ImageData {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, sw: u32, sh: u32) -> Fallible<Gc<'s, Self>> {
        Self::constructor_2(cx, sw, sh, default_settings())
    }
    fn constructor_2<'s>(cx: &mut Scope<'s, '_>, sw: u32, sh: u32, settings: ImageDataSettings) -> Fallible<Gc<'s, Self>> {
        check_size(sw, Some(sh))?;
        let (space, kind) = settings_of(&settings);
        if !fits_image_data(sw, sh) {
            return Err(Error::Range("Out of memory at ImageData creation.".into()));
        }
        ImageData::create(cx, sw, sh, space, kind)
    }
    fn constructor_3<'s>(cx: &mut Scope<'s, '_>, data: JsBuffer<'s>, sw: u32, sh: Option<u32>, settings: ImageDataSettings) -> Fallible<Gc<'s, Self>> {
        ImageData::from_array(cx, data, sw, sh, &settings)
    }
    fn constructor_4<'s>(cx: &mut Scope<'s, '_>, data: JsBuffer<'s>, sw: u32, sh: Option<u32>, settings: ImageDataSettings) -> Fallible<Gc<'s, Self>> {
        ImageData::from_array(cx, data, sw, sh, &settings)
    }
    fn constructor_5<'s>(cx: &mut Scope<'s, '_>, data: JsBuffer<'s>, sw: u32, sh: Option<u32>, settings: ImageDataSettings) -> Fallible<Gc<'s, Self>> {
        ImageData::from_array(cx, data, sw, sh, &settings)
    }
    fn width<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> u32 {
        this.width
    }
    fn height<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> u32 {
        this.height
    }
    fn color_space<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> PredefinedColorSpace {
        this.color_space
    }
    fn pixel_format<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> ImageDataPixelFormat {
        match this.kind {
            BufferKind::Float16 => ImageDataPixelFormat::RgbaFloat16,
            BufferKind::Float32 => ImageDataPixelFormat::RgbaFloat32,
            _ => ImageDataPixelFormat::RgbaUnorm8,
        }
    }
    /// `[Serializable]` (Blink `V8ScriptValueSerializer::WriteDOMObject`, `kImageDataTag`):
    /// ширина, высота, цветовое пространство, формат и копия пикселей. Отсоединённый буфер
    /// — без пикселей, такой снимок не восстанавливается.
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&this.width.to_le_bytes());
        out.extend_from_slice(&this.height.to_le_bytes());
        let space = COLOR_SPACES.iter().position(|c| *c == this.color_space).unwrap_or(0);
        out.push(u8::try_from(space).unwrap_or(0));
        out.push(match this.kind {
            BufferKind::Float16 => 1,
            BufferKind::Float32 => 2,
            _ => 0,
        });
        if let Some(buf) = this.data.get(cx).and_then(|v| v.as_buffer()).filter(|b| !b.is_detached(cx)) {
            out.extend_from_slice(&buf.to_vec(cx));
        }
        out
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        let (head, px) = data.split_at_checked(10)?;
        let w = u32::from_le_bytes(head[0..4].try_into().ok()?);
        let h = u32::from_le_bytes(head[4..8].try_into().ok()?);
        let space = *COLOR_SPACES.get(usize::from(head[8]))?;
        let kind = match head[9] {
            0 => BufferKind::Uint8Clamped,
            1 => BufferKind::Float16,
            2 => BufferKind::Float32,
            _ => return None,
        };
        check_size(w, Some(h)).ok()?;
        let n = (w as usize).checked_mul(h as usize)?.checked_mul(4 * element_size(kind))?;
        if px.len() != n {
            return None;
        }
        ImageData::wrap(cx, w, h, space, kind, px.to_vec()).ok()
    }
    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Float16ArrayOrFloat32ArrayOrUint8ClampedArray<'s> {
        let buf = this.data.get(cx).and_then(|v| v.as_buffer()).expect("данные ImageData");
        match this.kind {
            BufferKind::Float16 => Float16ArrayOrFloat32ArrayOrUint8ClampedArray::Float16Array(buf),
            BufferKind::Float32 => Float16ArrayOrFloat32ArrayOrUint8ClampedArray::Float32Array(buf),
            _ => Float16ArrayOrFloat32ArrayOrUint8ClampedArray::Uint8ClampedArray(buf),
        }
    }
}

impl ImageData {
    /// Blink `ValidateAndCreate` с данными: объект держит переданный массив.
    fn from_array<'s>(cx: &mut Scope<'s, '_>, data: JsBuffer<'s>, sw: u32, sh: Option<u32>, settings: &ImageDataSettings) -> Fallible<Gc<'s, ImageData>> {
        check_size(sw, sh)?;
        let kind = data.kind();
        let (space, want) = settings_of(settings);
        // Blink: `pixelFormat` по умолчанию `rgba-unorm8` — вид массива сверяется всегда.
        if want != kind {
            let m = match kind {
                BufferKind::Float16 => "Float16Array must use rgba-float16 pixelFormat.",
                BufferKind::Float32 => "Float32Array must use rgba-float32 pixelFormat.",
                _ => "Uint8ClampedArray must use rgba-unorm8 pixelFormat.",
            };
            return Err(dom_err("InvalidStateError", m));
        }
        let bytes = data.byte_length(cx);
        if bytes == 0 {
            return Err(dom_err("InvalidStateError", "The input data has zero elements."));
        }
        if bytes as u64 > MAX_IMAGE_DATA_BYTES {
            return Err(dom_err("NotSupportedError", "The input data is too large."));
        }
        let elements = bytes / element_size(kind);
        if !elements.is_multiple_of(4) {
            return Err(dom_err("InvalidStateError", "The input data length is not a multiple of 4."));
        }
        let pixels = elements / 4;
        if !pixels.is_multiple_of(sw as usize) {
            return Err(dom_err("IndexSizeError", "The input data length is not a multiple of (4 * width)."));
        }
        let expected = pixels / sw as usize;
        let h = match sh {
            Some(h) if h as usize != expected => {
                return Err(dom_err("IndexSizeError", "The input data length is not equal to (4 * width * height)."));
            }
            Some(h) => h,
            None => u32::try_from(expected).ok().filter(|h| *h <= i32::MAX as u32).ok_or_else(|| {
                dom_err("IndexSizeError", "The requested image size exceeds the supported range.")
            })?,
        };
        let d = Gc::new(cx, ImageData { wrapper: WrapperSlot::new(), width: sw, height: h, color_space: space, kind, data: TracedRef::empty() });
        d.data.set(cx, Some(data.into()));
        Ok(d)
    }
}

/// Нормализованный прямоугольник `[x, y, w, h]` (Blink `NormalizeRect`: стороны без знака).
fn norm_rect([x, y, w, h]: [f64; 4]) -> [f64; 4] {
    [x.min(x + w), y.min(y + h), w.abs(), h.abs()]
}

pub(crate) type CanvasImageSource<'s> = untra_bindings::CSSImageValueOrHTMLCanvasElementOrHTMLImageElementOrHTMLVideoElementOrImageBitmapOrOffscreenCanvas<'s, Dom>;

impl Context2D {
    /// Blink `Canvas2DRecorderContext::drawImage`: ошибки вида источника (`ToCanvasImageSource`),
    /// нечисловые координаты — без рисования, состояние картинки, пустые стороны, обрезка исходного
    /// прямоугольника по картинке вместе с приёмником (`ClipRectsToImageRect`), отметка холста
    /// чужой картинкой, рисование. `place` — прямоугольники источника и приёмника по размеру картинки.
    fn draw_source<'s>(&self, cx: &mut Scope<'s, '_>, src: CanvasImageSource<'s>, place: impl Fn(f64, f64) -> ([f64; 4], [f64; 4])) -> Fallible<()> {
        check_source(cx, &src)?;
        // `GetOrCreatePaintCanvas`: холст без растра.
        if self.gfx(cx, |_| ()).is_none() {
            return Ok(());
        }
        let (s, d) = place(0.0, 0.0);
        if !finite(&s) || !finite(&d) {
            return Ok(());
        }
        let default = self.host.get(cx).size(cx);
        let Some(img) = source_image(cx, src, default)? else { return Ok(()) };
        // Размер неизвестен (AVIF): отметка холста — по непустым прямоугольникам, обрезать не по чему.
        let (iw, ih) = img.size.unwrap_or((1.0, 1.0));
        let (s, d) = place(iw, ih);
        let (mut s, mut d) = (norm_rect(s), norm_rect(d));
        if s[2] == 0.0 || s[3] == 0.0 || d[2] == 0.0 || d[3] == 0.0 {
            return Ok(());
        }
        if img.size.is_some() {
            let (kx, ky) = (d[2] / s[2], d[3] / s[3]);
            let (x0, y0) = (s[0].max(0.0), s[1].max(0.0));
            let (x1, y1) = ((s[0] + s[2]).min(iw), (s[1] + s[3]).min(ih));
            if x1 <= x0 || y1 <= y0 {
                return Ok(());
            }
            d = [d[0] + (x0 - s[0]) * kx, d[1] + (y0 - s[1]) * ky, (x1 - x0) * kx, (y1 - y0) * ky];
            s = [x0, y0, x1 - x0, y1 - y0];
        }
        if !img.origin_clean {
            self.origin_clean.set(cx, false);
        }
        if let Some(px) = &img.px {
            let (pw, ph) = (f64::from(px.width()), f64::from(px.height()));
            if img.fitted {
                // Растр SVG — в целых пикселях, размер картинки — дробный.
                let (rx, ry) = (pw / iw, ph / ih);
                s = [s[0] * rx, s[1] * ry, s[2] * rx, s[3] * ry];
            } else {
                // `platform/graphics/static_bitmap_image.cc`, `StaticBitmapImage::DrawHelper`: исходный
                // прямоугольник обрезан растром (урезанный буфер рисования WebGL меньше холста), приёмник —
                // прежний.
                s = [s[0], s[1], (s[0] + s[2]).min(pw) - s[0], (s[1] + s[3]).min(ph) - s[1]];
                if s[2] <= 0.0 || s[3] <= 0.0 {
                    return Ok(());
                }
            }
            self.draw_pixels(cx, px, s, d);
        }
        Ok(())
    }

    /// Часть `s` растра в прямоугольник `d`: узор без повтора под матрицей «исходник → приёмник».
    fn draw_pixels(&self, cx: &mut Scope<'_, '_>, img: &Arc<gfx::Pixels>, s: [f64; 4], d: [f64; 4]) {
        let (kx, ky) = (d[2] / s[2], d[3] / s[3]);
        let pattern = gfx::Style::Pattern(gfx::Pattern {
            image: gfx::BitmapImage::from_pixels(img, false),
            repeat: gfx::Repeat::None,
            matrix: IDENTITY.map(|v| v as f32),
            filter: gfx::Filter::Nearest,
        });
        self.draw(cx, |c| {
            c.save();
            c.translate(d[0] as f32, d[1] as f32);
            c.scale(kx as f32, ky as f32);
            c.translate(-s[0] as f32, -s[1] as f32);
            c.set_fill_style(pattern);
            c.fill_rect(s[0] as f32, s[1] as f32, s[2] as f32, s[3] as f32);
            c.restore();
        });
    }
}

/// Картинка `CanvasImageSource` (Blink `GetSourceImageForCanvas`, `ElementSize`, `WouldTaintCanvasOrigin`).
struct SourceImage {
    /// `None` — загружена, но не декодируется (AVIF): не рисуется.
    px: Option<Arc<gfx::Pixels>>,
    /// Размер в пикселях картинки (`ElementSize`); `None` — неизвестен.
    size: Option<(f64, f64)>,
    /// Растр растянут на `size` (`img`); иначе координаты источника — пиксели растра.
    fitted: bool,
    origin_clean: bool,
}

/// Исключения Blink `ToCanvasImageSource`: холст нулевой стороны и отсоединённый `ImageBitmap`.
fn check_source<'s>(cx: &mut Scope<'s, '_>, src: &CanvasImageSource<'s>) -> Fallible<()> {
    let m = match src {
        CanvasImageSource::HTMLCanvasElement(el) if matches!(canvas_size(cx, el), (0, _) | (_, 0)) => {
            "The image argument is a canvas element with a width or height of 0."
        }
        CanvasImageSource::ImageBitmap(b) if b.image(cx).is_none() => "The image source is detached",
        CanvasImageSource::OffscreenCanvas(c) if matches!(crate::offscreen_canvas::size(cx, c), (0, _) | (_, 0)) => {
            "The image argument is an OffscreenCanvas element with a width or height of 0."
        }
        _ => return Ok(()),
    };
    Err(dom_err("InvalidStateError", m))
}

/// Картинка источника, прошедшего [`check_source`]; `None` — не рисуется (Blink: размер 0, неполная
/// картинка). `default` — размер холста, умолчание для SVG без собственных размеров.
fn source_image<'s>(cx: &mut Scope<'s, '_>, src: CanvasImageSource<'s>, default: (u32, u32)) -> Fallible<Option<SourceImage>> {
    let (px, origin_clean) = match src {
        CanvasImageSource::HTMLCanvasElement(el) => {
            let (px, origin_clean) = (crate::bitmap::canvas_image(cx, el), origin_clean(cx, el));
            // `html_canvas_element.cc`, `HTMLCanvasElement::ElementSize`: размер холста, а не картинки (кроме
            // `bitmaprenderer`), — они расходятся у урезанного буфера рисования WebGL.
            if el.rare(cx).and_then(|r| r.webgl_context.get(cx)).is_some() {
                let (w, h) = canvas_size(cx, &el);
                return Ok(px.map(|px| SourceImage { size: Some((f64::from(w), f64::from(h))), px: Some(px), fitted: false, origin_clean }));
            }
            (px, origin_clean)
        }
        CanvasImageSource::ImageBitmap(b) => (b.image(cx), b.origin_clean()),
        CanvasImageSource::OffscreenCanvas(c) => (crate::offscreen_canvas::source_image(cx, &c), crate::offscreen_canvas::origin_clean(cx, &c)),
        CanvasImageSource::HTMLImageElement(img) => return element_image(cx, img, default),
        // Кадров `video` и `CSSImageValue` в dom нет (долг SPEC): как неполная картинка — без рисования.
        _ => return Ok(None),
    };
    Ok(px.map(|px| SourceImage { size: Some((f64::from(px.width()), f64::from(px.height()))), px: Some(px), fitted: false, origin_clean }))
}

/// Blink `ImageElementBase::GetSourceImageForCanvas`: не загружена — `None`, ошибка загрузки или
/// декодирования — исключение; размер — пиксели картинки с поправкой EXIF без плотности `srcset`, у SVG —
/// `ConcreteObjectSize` с умолчанием `default`. `data:` холст не пачкает (`WouldTaintCanvasOrigin`).
fn element_image<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, default: (u32, u32)) -> Fallible<Option<SourceImage>> {
    use crate::image_size::{Content, ImageSize};
    if !crate::image_size::image_complete(cx, img) {
        return Ok(None);
    }
    let size = match crate::image_size::content_of(cx, img) {
        Content::Empty | Content::Pending => return Ok(None),
        Content::Error => return Err(dom_err("InvalidStateError", "The HTMLImageElement provided is in the 'broken' state.")),
        Content::Loaded(size) => size.map(|s| match s {
            ImageSize::Raster { width, height } => (f64::from(width), f64::from(height)),
            ImageSize::Svg(n) => {
                let (w, h) = crate::image_size::concrete_object_size(n, (default.0 as f32, default.1 as f32));
                (f64::from(w), f64::from(h))
            }
        }),
    };
    let Some(src) = crate::paint_images::element_source(cx, img) else { return Ok(None) };
    let origin_clean = src.origin_clean || src.data;
    let Some((w, h)) = size else { return Ok(Some(SourceImage { px: None, size: None, fitted: true, origin_clean })) };
    // `ToRoundedSize`: сторона меньше половины пикселя — пустая картинка.
    let (rw, rh) = (w.round() as u32, h.round() as u32);
    if rw == 0 || rh == 0 {
        return Ok(None);
    }
    Ok(Some(SourceImage { px: src.pixels(rw, rh).map(Arc::new), size: Some((w, h)), fitted: true, origin_clean }))
}

/// Картинка узора и отметка её источника, прошедшего [`check_source`]: внешнее `None` — `createPattern`
/// отдаёт `null`, внутреннее — прозрачный узор (Blink `kInvalidSourceImageStatus`: пустой `BitmapImage`).
/// `default` — размер холста, умолчание для SVG без собственных размеров.
fn pattern_image<'s>(cx: &mut Scope<'s, '_>, src: CanvasImageSource<'s>, default: (u32, u32)) -> Fallible<Option<(Option<gfx::BitmapImage>, bool)>> {
    use crate::image_size::{Content, ImageSize};
    let (px, premultiplied, origin_clean) = match src {
        CanvasImageSource::HTMLCanvasElement(el) => (crate::bitmap::canvas_frame(cx, el), true, origin_clean(cx, el)),
        CanvasImageSource::ImageBitmap(b) => (b.image(cx), b.premultiplied(), b.origin_clean()),
        CanvasImageSource::OffscreenCanvas(c) => {
            if !crate::offscreen_canvas::has_context(cx, &c) {
                return Ok(Some((None, true)));
            }
            (crate::offscreen_canvas::source_image(cx, &c), true, crate::offscreen_canvas::origin_clean(cx, &c))
        }
        CanvasImageSource::HTMLImageElement(img) => {
            if !crate::image_size::image_complete(cx, img) {
                return Ok(None);
            }
            let size = match crate::image_size::content_of(cx, img) {
                Content::Empty | Content::Pending => return Ok(None),
                Content::Error => return Err(dom_err("InvalidStateError", "Source image is in the 'broken' state.")),
                Content::Loaded(size) => size,
            };
            let Some(src) = crate::paint_images::element_source(cx, img) else { return Ok(None) };
            let image = match size {
                // AVIF не декодируется (долг SPEC).
                None => None,
                Some(ImageSize::Raster { width, height }) => {
                    if width == 0 || height == 0 {
                        return Ok(None);
                    }
                    src.raster()
                }
                Some(ImageSize::Svg(n)) => {
                    let (w, h) = crate::image_size::concrete_object_size(n, (default.0 as f32, default.1 as f32));
                    let (w, h) = (w.round() as u32, h.round() as u32);
                    if w == 0 || h == 0 {
                        return Ok(None);
                    }
                    src.pixels(w, h).and_then(|px| gfx::BitmapImage::from_pixels(&px, true))
                }
            };
            return Ok(Some((image, src.origin_clean || src.data)));
        }
        // Кадров `video` и `CSSImageValue` в dom нет (долг SPEC): картинки нет.
        _ => return Ok(Some((None, true))),
    };
    Ok(px.map(|px| (gfx::BitmapImage::from_pixels(&px, premultiplied), origin_clean)))
}

// ---- TextMetrics ----

/// `TextMetrics`: все значения `gfx::Font::measure_text` (без шрифта — нули).
#[derive(Trace)]
pub struct TextMetrics {
    wrapper: WrapperSlot,
    #[no_trace]
    m: gfx::TextMetrics,
}

impl Wrappable for TextMetrics {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextMetrics"
    }
}

impl TextMetricsMethods<Dom> for TextMetrics {
    fn width<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.width
    }
    fn actual_bounding_box_left<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.actual_bounding_box_left
    }
    fn actual_bounding_box_right<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.actual_bounding_box_right
    }
    fn font_bounding_box_ascent<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.font_bounding_box_ascent
    }
    fn font_bounding_box_descent<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.font_bounding_box_descent
    }
    fn actual_bounding_box_ascent<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.actual_bounding_box_ascent
    }
    fn actual_bounding_box_descent<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.actual_bounding_box_descent
    }
    fn hanging_baseline<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.hanging_baseline
    }
    fn alphabetic_baseline<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.alphabetic_baseline
    }
    fn ideographic_baseline<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> f64 {
        this.m.ideographic_baseline
    }
}

// ---- HTMLCanvasElement ----

impl untra_bindings::HTMLCanvasElementMethods<Dom> for Node {
    fn get_context<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: String, attrs: CanvasContextCreationAttributesModule) -> Fallible<Option<untra_bindings::CanvasRenderingContext2DOrGPUCanvasContextOrImageBitmapRenderingContextOrWebGL2RenderingContextOrWebGLRenderingContext<'s, Dom>>> {
        let existing = this.rare(cx).and_then(|r| r.canvas_context.get(cx));
        let bitmap = this.rare(cx).and_then(|r| r.bitmap_context.get(cx));
        let webgl = this.rare(cx).and_then(|r| r.webgl_context.get(cx));
        type Ctx<'s> = untra_bindings::CanvasRenderingContext2DOrGPUCanvasContextOrImageBitmapRenderingContextOrWebGL2RenderingContextOrWebGLRenderingContext<'s, Dom>;
        if let Some(c) = crate::webgpu_canvas::element_context(cx, this, &id) { return Ok(c.map(Ctx::GPUCanvasContext)) }
        let version = match id.as_str() {
            "webgl" | "experimental-webgl" => Some(untra_webgl::Version::WebGl1),
            "webgl2" => Some(untra_webgl::Version::WebGl2),
            _ => None,
        };
        if let Some(version) = version {
            // HTML «context mode»: другой режим — `null`; тот же — прежний контекст.
            if existing.is_some() || bitmap.is_some() {
                return Ok(None);
            }
            let c = match webgl {
                Some(c) if c.version() == Some(version) => c,
                Some(_) => return Ok(None),
                None => match crate::webgl::create_context(cx, this, version, &attrs) {
                    Some(c) => {
                        this.ensure_rare(cx).webgl_context.set(cx, Some(c));
                        c
                    }
                    None => return Ok(None),
                },
            };
            return Ok(Some(match version {
                untra_webgl::Version::WebGl1 => Ctx::WebGLRenderingContext(c),
                untra_webgl::Version::WebGl2 => Ctx::WebGL2RenderingContext(c),
            }));
        }
        if webgl.is_some() {
            return Ok(None);
        }
        if id == "bitmaprenderer" {
            // HTML «context mode»: после `2d` — `null`.
            if existing.is_some() {
                return Ok(None);
            }
            let c = match bitmap {
                Some(c) => c,
                None => {
                    let c = crate::bitmap::Renderer::new(cx, Host::Element(this));
                    this.ensure_rare(cx).bitmap_context.set(cx, Some(c));
                    c
                }
            };
            return Ok(Some(Ctx::ImageBitmapRenderingContext(c)));
        }
        if id != "2d" || bitmap.is_some() {
            return Ok(None);
        }
        if let Some(c) = existing {
            return Ok(Some(Ctx::CanvasRenderingContext2D(c)));
        }
        let settings = settings_from(&attrs);
        let c = Context2D::new(cx, Host::Element(this), settings, attrs.will_read_frequently);
        this.ensure_rare(cx).canvas_context.set(cx, Some(c));
        Ok(Some(Ctx::CanvasRenderingContext2D(c)))
    }
    fn to_data_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _ty: String, _quality: Option<JsValue<'s>>) -> Fallible<String> {
        exportable(cx, this)?;
        Ok(png_of(cx, this).map_or_else(|| "data:,".to_string(), |b| format!("data:image/png;base64,{}", base64(&b))))
    }
    fn to_blob<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, callback: JsFunction<'s>, _ty: String, _quality: Option<JsValue<'s>>) -> Fallible<()> {
        exportable(cx, this)?;
        let bytes = png_of(cx, this);
        let holder = Gc::new(cx, BlobCallback { cb: TracedRef::empty() });
        holder.cb.set(cx, Some(callback.into()));
        let holder = untra_js::Root::new(holder);
        untra_js::event_loop::post_task(cx, untra_js::event_loop::TaskSource::DomManipulation, move |cx| {
            let h = holder.get(cx);
            let Some(f) = h.cb.get(cx).and_then(|v| v.as_function()) else { return Ok(()) };
            let arg: JsValue<'_> = match bytes {
                Some(b) => {
                    let blob = untra_web::Blob::new(cx, b, "image/png");
                    untra_js::to_js(cx, blob).into()
                }
                None => JsValue::null(cx),
            };
            let undef = JsValue::undefined(cx);
            f.call(cx, undef, &[arg]).map(|_| ())
        });
        Ok(())
    }
}

/// Первая проверка `HTMLCanvasElement::toDataURL` и `toBlob`.
fn exportable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Fallible<()> {
    if origin_clean(cx, el) { Ok(()) } else { Err(dom_err("SecurityError", "Tainted canvases may not be exported.")) }
}

/// Колбэк `toBlob` до задачи.
#[derive(Trace)]
struct BlobCallback {
    cb: TracedRef,
}

/// PNG растра холста (`None` — холст без растра: нулевой размер).
fn png_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Vec<u8>> {
    let (w, h) = canvas_size(cx, &el);
    if w == 0 || h == 0 {
        return None;
    }
    if let Some(r) = el.rare(cx).and_then(|r| r.bitmap_context.get(cx)) {
        // Blink `IsPaintable`: без кадра холст не рисуется (`data:,`).
        return gfx::encode_canvas_png(&*r.image(cx)?).ok();
    }
    if let Some(g) = el.rare(cx).and_then(|r| r.webgl_context.get(cx)) {
        // Blink `Snapshot`: потерянный контекст — прозрачная картинка размера холста.
        let px = g.snapshot().or_else(|| crate::bitmap::transparent_canvas((w, h)))?;
        return gfx::encode_canvas_png(&px).ok();
    }
    let px = match el.rare(cx).and_then(|r| r.canvas_context.get(cx)) {
        Some(c) => c.gfx(cx, |c| c.snapshot().ok()).flatten(),
        None => crate::bitmap::transparent_canvas((w, h)),
    }?;
    gfx::encode_canvas_png(&px).ok()
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

pub(crate) fn settings_from(a: &CanvasContextCreationAttributesModule) -> CanvasRenderingContext2DSettings {
    CanvasRenderingContext2DSettings {
        alpha: a.alpha,
        desynchronized: a.desynchronized,
        color_space: a.color_space,
        // `toneMapping` (`CanvasToneMapping` — экспериментальная) — по умолчанию.
        tone_mapping: CanvasToneMapping { mode: CanvasToneMappingMode::Standard },
        color_type: a.color_type,
        // Blink `ToCanvasRenderingContext2DSettings`: только явное `true`.
        will_read_frequently: a.will_read_frequently == CanvasWillReadFrequently::True,
    }
}

// ---- цвета, шрифт, пути (вспомогательное) ----

// ---- цвета ----

/// Blink `ParseCanvasColorString` (`CSSParser::ParseColor`): цвет CSS без CSS-wide слов;
/// `currentcolor` — `Current`. Нет разбора — `None`.
enum ParsedColor {
    Rgba(gfx::Color, [u8; 3], f32),
    Current,
}

fn parse_color(text: &str, platform: Platform) -> Option<ParsedColor> {
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
    let t = text.trim_matches(|c: char| c.is_ascii_whitespace());
    let parsed = css::parse_value_fast(css::PropertyId::Color, t, &ctx)?;
    let (_, v) = parsed.into_iter().next()?;
    let rgba = match v {
        css::Value::Color(c) => c,
        css::Value::Ident(css::ValueId::Currentcolor) => return Some(ParsedColor::Current),
        css::Value::Ident(id) => css::named_color(id)?,
        _ => return None,
    };
    Some(color_of(rgba))
}

/// Системное слово (`CSSParser::ParseSystemColor`) в светлой схеме; `page` — цвета от браузера, без них
/// — цвета движка. `None` — не оно или цвет неизвестен.
fn system_color(text: &str, page: Option<crate::paint_images::SystemWords>) -> Option<ParsedColor> {
    let id = css::ValueId::from_name(&text.trim_matches(|c: char| c.is_ascii_whitespace()).to_ascii_lowercase())?;
    match page {
        Some((selection, theme)) => untra_style::page_word(id, selection, theme),
        None => untra_style::default_word(id),
    }
    .map(color_of)
}

/// `color` встроенного стиля `style` (Blink `InlineStyle()->GetPropertyValue(kColor)`), разобранный
/// `CSSParser::ParseColor`: только цвет — `currentcolor`, системные цвета и прочее дают `None`.
fn inline_color(style: &str, quirks: bool, platform: Platform) -> Option<([u8; 3], f32)> {
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks };
    let value = css::parse_declaration_list(style, &ctx).value(css::PropertyId::Color, &enabled);
    match parse_color(&value, platform)? {
        ParsedColor::Rgba(_, rgb, a) => Some((rgb, a)),
        ParsedColor::Current => None,
    }
}

fn color_of(c: css::Rgba) -> ParsedColor {
    let ch = |v: f64| v.clamp(0.0, 255.0).round() as u8;
    let a = c.a.clamp(0.0, 1.0) as f32;
    let rgb = [ch(c.r), ch(c.g), ch(c.b)];
    ParsedColor::Rgba(gfx::Color::rgba(rgb[0], rgb[1], rgb[2], a), rgb, a)
}

/// Blink `Color::SerializeAsCanvasColor`: непрозрачный — `#rrggbb`, иначе `rgba(r, g, b, a)`
/// (альфа — по CSSOM «alphavalue»: два знака, если они дают тот же 8-битный уровень, иначе три).
fn serialize_color(rgb: [u8; 3], a: f32) -> String {
    if a >= 1.0 {
        return format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
    }
    let int_alpha = ((f64::from(a) + 1e-7) * 255.0).round().clamp(0.0, 255.0);
    let two = ((int_alpha * 100.0 / 255.0).round() / 100.0) as f32;
    let alpha = if (f64::from(two) * 255.0).round() == int_alpha {
        param(f64::from(two), 2)
    } else {
        param(((int_alpha * 1000.0 / 255.0).round() / 1000.0) as f32 as f64, 3)
    };
    format!("rgba({}, {}, {}, {alpha})", rgb[0], rgb[1], rgb[2])
}

/// Blink `ColorParamToString`: не больше `precision` знаков после точки, без хвостовых нулей.
fn param(v: f64, precision: usize) -> String {
    let s = format!("{v:.precision$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s };
    if s == "-0" { "0".to_owned() } else { s }
}

// ---- шрифт ----

/// Разобранный `font` контекста: longhands шрифта для `GfxText::font` и сериализация Blink.
#[derive(Clone)]
struct CanvasFont {
    /// Сериализация до `small-caps` (наклон и насыщенность) и после него (размер и семейства).
    head: String,
    tail: String,
    small_caps: bool,
    stretch: CanvasFontStretch,
    family: css::Value,
    size: f64,
    weight: f64,
    italic: bool,
}

/// Размеры ключевых слов при `medium` = 16 px (Blink `FontSizeFunctions`, таблица для
/// стандартного размера 16, без quirks).
const KEYWORD_SIZES: [(&str, f64); 8] = [
    ("xx-small", 9.0),
    ("x-small", 10.0),
    ("small", 13.0),
    ("medium", 16.0),
    ("large", 18.0),
    ("x-large", 24.0),
    ("xx-large", 32.0),
    ("xxx-large", 48.0),
];

/// Размер шрифта, от которого считаются относительные единицы (Blink `kDefaultFontSize`
/// холста без вычисленного стиля — `10px sans-serif`).
const DEFAULT_FONT_SIZE: f64 = 10.0;

/// Начальный `font` контекста 2D (HTML: `10px sans-serif`).
const DEFAULT_FONT: &str = "10px sans-serif";

fn font_size_px(v: &css::Value) -> Option<f64> {
    match v {
        css::Value::Numeric(n, css::Unit::Length(u)) => {
            let k = match *u {
                "px" => 1.0,
                "pt" => 4.0 / 3.0,
                "pc" => 16.0,
                "in" => 96.0,
                "cm" => 96.0 / 2.54,
                "mm" => 96.0 / 25.4,
                "q" => 96.0 / 101.6,
                "em" | "rem" => DEFAULT_FONT_SIZE,
                _ => return None,
            };
            Some(n * k)
        }
        css::Value::Numeric(n, css::Unit::Percent) => Some(n * DEFAULT_FONT_SIZE / 100.0),
        css::Value::Ident(id) => KEYWORD_SIZES.iter().find(|(k, _)| *k == id.name()).map(|(_, s)| *s),
        _ => None,
    }
}

/// Blink `BaseRenderingContext2D::setFont`: shorthand `font` CSS; CSS-wide слова и
/// неразобранное — `None` (значение не меняется).
fn parse_font(text: &str, platform: Platform) -> Option<CanvasFont> {
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
    let parsed = css::parse_value(css::PropertyId::Font, text, &ctx)?;
    let get = |p: css::PropertyId| parsed.iter().find(|(id, _)| *id == p).map(|(_, v)| v.clone());
    let family = get(css::PropertyId::FontFamily)?;
    if matches!(family, css::Value::Ident(id) if CSS_WIDE.contains(&id.name())) {
        return None;
    }
    let size = font_size_px(&get(css::PropertyId::FontSize)?)?;
    let weight = match get(css::PropertyId::FontWeight) {
        Some(css::Value::Numeric(n, _)) => n,
        Some(css::Value::Ident(id)) if id.name() == "bold" => 700.0,
        Some(css::Value::Ident(id)) if id.name() == "bolder" => 700.0,
        Some(css::Value::Ident(id)) if id.name() == "lighter" => 100.0,
        _ => 400.0,
    };
    let italic = matches!(get(css::PropertyId::FontStyle), Some(css::Value::Ident(id)) if id.name() != "normal")
        || matches!(get(css::PropertyId::FontStyle), Some(css::Value::List(..)));
    let mut block = css::DeclarationBlock::new();
    block.set(css::PropertyId::Font, text, false, &ctx);
    let fam_text = block.value(css::PropertyId::FontFamily, &enabled);
    let small_caps = matches!(get(css::PropertyId::FontVariantCaps), Some(css::Value::Ident(id)) if id.name() == "small-caps");
    let stretch = match get(css::PropertyId::FontStretch) {
        Some(css::Value::Ident(id)) => STRETCH.iter().find(|(k, _)| *k == id.name()).map_or(CanvasFontStretch::Normal, |(_, v)| *v),
        _ => CanvasFontStretch::Normal,
    };
    let mut head = String::new();
    if italic {
        head.push_str("italic ");
    }
    if weight == 700.0 {
        head.push_str("bold ");
    } else if weight != 400.0 {
        head.push_str(&format!("{} ", weight as f32 as i32));
    }
    let tail = format!("{}px {fam_text}", fnum(size as f32));
    Some(CanvasFont { head, tail, small_caps, stretch, family, size, weight, italic })
}

/// Ключевые слова `font-stretch` шорткода `font` (Blink `FontDescription::ToString(Stretch)`).
const STRETCH: [(&str, CanvasFontStretch); 9] = [
    ("ultra-condensed", CanvasFontStretch::UltraCondensed),
    ("extra-condensed", CanvasFontStretch::ExtraCondensed),
    ("condensed", CanvasFontStretch::Condensed),
    ("semi-condensed", CanvasFontStretch::SemiCondensed),
    ("normal", CanvasFontStretch::Normal),
    ("semi-expanded", CanvasFontStretch::SemiExpanded),
    ("expanded", CanvasFontStretch::Expanded),
    ("extra-expanded", CanvasFontStretch::ExtraExpanded),
    ("ultra-expanded", CanvasFontStretch::UltraExpanded),
];

impl CanvasFont {
    /// Blink `BaseRenderingContext2D::font`.
    fn serialize(&self, small_caps: bool) -> String {
        let caps = if small_caps { "small-caps " } else { "" };
        format!("{}{caps}{}", self.head, self.tail)
    }
}

const CSS_WIDE: [&str; 5] = ["inherit", "initial", "unset", "revert", "revert-layer"];

// ---- пути ----

/// Команда пути `CanvasPath` (аргументы уже проверены).
#[derive(Clone)]
enum PathOp {
    Move(f32, f32),
    Line(f32, f32),
    Close,
    Quad([f32; 4]),
    Bezier([f32; 6]),
    ArcTo([f32; 5]),
    Rect([f32; 4]),
    RoundRect([f32; 4], [(f32, f32); 4]),
    Arc([f32; 5], bool),
    Ellipse([f32; 7], bool),
    /// `Path2D.addPath`: путь в своей матрице.
    Sub(Matrix, Arc<Vec<PathOp>>),
}

/// Матрица `a b c d e f` (как `DOMMatrix2DInit`).
type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn mul(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

fn set_matrix(c: &mut gfx::Canvas2D, m: &Matrix) {
    c.set_transform(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32);
}

/// Команда в путь `gfx` при матрице `ctm` (вложенный путь — в `ctm × своя`).
fn apply(c: &mut gfx::Canvas2D, ctm: &Matrix, op: &PathOp) {
    match op {
        PathOp::Move(x, y) => c.move_to(*x, *y),
        PathOp::Line(x, y) => c.line_to(*x, *y),
        PathOp::Close => c.close_path(),
        PathOp::Quad(a) => c.quadratic_curve_to(a[0], a[1], a[2], a[3]),
        PathOp::Bezier(a) => c.bezier_curve_to(a[0], a[1], a[2], a[3], a[4], a[5]),
        PathOp::ArcTo(a) => c.arc_to(a[0], a[1], a[2], a[3], a[4]),
        PathOp::Rect(a) => c.rect(a[0], a[1], a[2], a[3]),
        PathOp::RoundRect(a, r) => c.round_rect(a[0], a[1], a[2], a[3], *r),
        PathOp::Arc(a, ccw) => {
            c.arc(a[0], a[1], a[2], a[3], a[4], *ccw);
        }
        PathOp::Ellipse(a, ccw) => {
            c.ellipse(a[0], a[1], a[2], a[3], a[4], a[5], a[6], *ccw);
        }
        PathOp::Sub(m, ops) => {
            let inner = mul(ctm, m);
            set_matrix(c, &inner);
            for op in ops.iter() {
                apply(c, &inner, op);
            }
            set_matrix(c, ctm);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BufferKind, CanvasFontStretch, ParsedColor, Platform, base64, f16_to_f32, f32_to_f16, fits_image_data, fits_image_data_bytes, fnum, inline_color,
        parse_color, parse_font, serialize_color, emoji_segments, Symbols,
    };

    /// Таблица `symbols_iterator_test.cc` (Chromium 157) целиком: имя, строка теста, ожидаемые
    /// отрезки (приоритет, коды символов). `Empty` (строка 73) — отдельно в тесте.
    type SymbolsCase = (&'static str, u32, &'static [(&'static str, &'static str)]);
    const SYMBOLS_CASES: &[SymbolsCase] = &[
        ("Space", 83, &[("Text", "20")]),
        ("Latin", 87, &[("Text", "41 61")]),
        ("BMPEmoji", 91, &[("EmojiEmoji", "231A 231B 231A 231B 231A 231B 231A 231B")]),
        ("LatinColorEmojiTextEmoji", 95, &[("Text", "61"), ("EmojiEmoji", "231A"), ("Text", "260E")]),
        ("IgnoreVSInMath", 101, &[("Text", "2286 2287 2288 FE0E 2299 229A 229A")]),
        ("IgnoreVS15InText", 105, &[("Text", "61 62 63 64 65 66 FE0E 67 68 6A 69")]),
        ("IgnoreVS16InText", 109, &[("Text", "61 62 63 64 65 66 FE0F 67 68 6A 69")]),
        ("AllHexValuesText", 113, &[("Text", "61 62 63 64 65 66 30 31 32 33 34 35 36 37 38 39 41 42 43 44 45 46")]),
        ("NumbersAndHashNormalAndEmoji", 119, &[("Text", "30 31 32 33 34 35 36 37 38 39 23 2A"), ("EmojiEmojiWithVS", "30 FE0F 20E3 31 FE0F 20E3 32 FE0F 20E3 33 FE0F 20E3 34 FE0F 20E3 35 FE0F 20E3 36 FE0F 20E3 37 FE0F 20E3 38 FE0F 20E3 39 FE0F 20E3 2A FE0F 20E3"), ("Text", "30 31 32 33 34 35 36 37 38 39 23 2A")]),
        ("VS16onDigits", 128, &[("Text", "23"), ("EmojiEmojiWithVS", "23 FE0F 20E3"), ("Text", "23")]),
        ("VS15onDigits", 134, &[("Text", "23"), ("EmojiTextWithVS", "23 FE0E 20E3"), ("Text", "23")]),
        ("EmojiVS15AndVS16", 140, &[("EmojiEmoji", "1F642"), ("EmojiTextWithVS", "1F642 FE0E"), ("EmojiEmojiWithVS", "1F642 FE0F")]),
        ("EmojiVSSplitStartsWithText", 147, &[("Text", "61 62 63"), ("EmojiEmoji", "2614"), ("Text", "2603"), ("EmojiTextWithVS", "2614 FE0E")]),
        ("EmojiVSSplitStartsWithEmoji", 154, &[("EmojiTextWithVS", "2614 FE0E"), ("Text", "61 62 63"), ("EmojiTextWithVS", "2614 FE0E"), ("EmojiEmoji", "2614"), ("EmojiEmojiWithVS", "2614 FE0F")]),
        ("EmojiVSSplitWithExcessiveVS", 163, &[("Text", "2603"), ("EmojiTextWithVS", "2603 FE0E"), ("EmojiEmojiWithVS", "2614 FE0F"), ("EmojiEmoji", "2614")]),
        ("EmojiAndTextVSSplit", 170, &[("Text", "2603"), ("EmojiEmojiWithVS", "2603 FE0F"), ("EmojiTextWithVS", "2614 FE0E"), ("EmojiEmoji", "2614")]),
        ("EmojiTextVSSplit", 177, &[("EmojiEmojiWithVS", "2614 FE0F"), ("Text", "61 2603 62 63"), ("EmojiTextWithVS", "2603 FE0E 2614 FE0E")]),
        ("ZWJWithVS", 184, &[("Text", "61 62 63"), ("EmojiEmoji", "26D3 FE0F 200D 1F4A5 FE0F 1F469 200D 2764 FE0F 200D 1F48B 200D 1F468 26D3 FE0F 200D 1F4A5"), ("Text", "FE0E")]),
        ("MultipleMisplacedVS", 201, &[("Text", "FE0E FE0F"), ("EmojiEmojiWithVS", "1F642 FE0F"), ("EmojiTextWithVS", "1F642 FE0E"), ("EmojiEmojiWithVS", "1F642 FE0F"), ("Text", "FE0E FE0F"), ("EmojiEmojiWithVS", "1F642 FE0F"), ("EmojiTextWithVS", "1F642 FE0E"), ("Text", "FE0E FE0F")]),
        ("SingleFlag", 214, &[("Text", "1F1FA")]),
        ("CombiningCircle", 218, &[("Text", "25CC 301 25CC 300 25CC 308 25CC 302 25CC 304 25CC 30A")]),
        ("CombiningEnclosingCircleBackslash", 222, &[("Text", "41 20E0 42 20E0 43 20E0"), ("EmojiEmoji", "1F6B7 1F6AF 1F6B1 1F51E 1F4F5 1F6AD 1F6AB 1F399 20E0 1F4F8 20E0 1F52B 20E0"), ("Text", "61 20E0 62 20E0 63 20E0")]),
        ("FlagsVsNonFlags", 232, &[("EmojiEmoji", "1F1FA 1F1F8"), ("Text", "1F1F8 61 62 63"), ("EmojiEmoji", "1F1FA 1F1F8"), ("Text", "61 1F1FF")]),
        ("EmojiVS15", 239, &[("EmojiTextWithVS", "2693 FE0E"), ("EmojiEmoji", "26F5")]),
        ("EmojiZWSSequences", 245, &[("EmojiEmoji", "1F469 200D 1F469 200D 1F467 200D 1F466 1F469 200D 2764 FE0F 200D 1F48B 200D 1F468"), ("Text", "61 62 63 64"), ("EmojiEmoji", "1F469 200D 1F469"), ("Text", "200D 65 66 67 68")]),
        ("AllEmojiZWSSequences", 254, &[("EmojiEmoji", "1F48F 1F469 200D 2764 FE0F 200D 1F48B 200D 1F468 1F468 200D 2764 FE0F 200D 1F48B 200D 1F468 1F469 200D 2764 FE0F 200D 1F48B 200D 1F469 1F491 1F469 200D 2764 FE0F 200D 1F468 1F468 200D 2764 FE0F 200D 1F468 1F469 200D 2764 FE0F 200D 1F469 1F46A 1F468 200D 1F469 200D 1F466 1F468 200D 1F469 200D 1F467 1F468 200D 1F469 200D 1F467 200D 1F466 1F468 200D 1F469 200D 1F466 200D 1F466 1F468 200D 1F469 200D 1F467 200D 1F467 1F468 200D 1F468 200D 1F466 1F468 200D 1F468 200D 1F467 1F468 200D 1F468 200D 1F467 200D 1F466 1F468 200D 1F468 200D 1F466 200D 1F466 1F468 200D 1F468 200D 1F467 200D 1F467 1F469 200D 1F469 200D 1F466 1F469 200D 1F469 200D 1F467 1F469 200D 1F469 200D 1F467 200D 1F466 1F469 200D 1F469 200D 1F466 200D 1F466 1F469 200D 1F469 200D 1F467 200D 1F467 1F441 200D 1F5E8")]),
        ("ModifierPlusGender", 273, &[("EmojiEmoji", "26F9 1F3FB 200D 2642")]),
        ("TextMemberZwjSequence", 277, &[("EmojiEmoji", "1F468 200D 2695 FE0F")]),
        ("FacepalmCartwheelShrugModifierFemale", 281, &[("EmojiEmoji", "1F926 200D 2640 1F938 200D 2640 1F937 200D 2640 1F937 1F3FE 200D 2640")]),
        ("AesculapiusMaleFemalEmoji", 287, &[("Text", "61 2695 2640 2642")]),
        ("EyeSpeechBubble", 293, &[("EmojiEmoji", "1F441 200D 1F5E8")]),
        ("Modifier", 297, &[("EmojiEmoji", "1F476 1F3FF")]),
        ("DingbatsMiscSymbolsModifier", 301, &[("EmojiEmoji", "26F9 1F3FB 270D 1F3FB 270A 1F3FC")]),
        ("ExtraZWJPrefix", 306, &[("Text", "200D"), ("EmojiEmoji", "1F469 200D 2764 FE0F 200D 1F48B 200D 1F468")]),
        ("StrayZWJAndVS", 313, &[("Text", "200D FE0E FE0E FE0E 200D 200D"), ("EmojiEmoji", "1F469 200D 2764 FE0F 200D 1F48B 200D 1F468"), ("Text", "200D FE0E FE0E FE0E 200D 200D")]),
        ("Arrows", 323, &[("Text", "78 2192 2190 78 2190 2191 2193 2192")]),
        ("JudgePilot", 327, &[("EmojiEmoji", "1F468 200D 2696 FE0F 1F469 200D 2696 FE0F 1F468 1F3FC 200D 2696 FE0F 1F469 1F3FC 200D 2696 FE0F")]),
        ("EmojiPunctuationText", 332, &[("Text", "2049 2049 2049 2048 2048 2048")]),
        ("Emoji5AdditionsExceptFlags", 342, &[("EmojiEmoji", "1F9D4 1F3FB 1F9D4 1F3FC 1F9D4 1F3FD 1F9D4 1F3FE 1F9D4 1F3FF 1F931 1F931 1F3FB 1F931 1F3FC 1F931 1F3FD 1F931 1F3FE 1F931 1F3FF 1F9D9 1F9D9 1F3FB 1F9D9 1F3FC 1F9D9 1F3FD 1F9D9 1F3FE 1F9D9 1F3FF 1F9D9 200D 2640 FE0F 1F9D9 1F3FB 200D 2640 FE0F 1F9D9 1F3FC 200D 2640 FE0F 1F9D9 1F3FD 200D 2640 FE0F 1F9D9 1F3FE 200D 2640 FE0F 1F9D9 1F3FF 200D 2640 FE0F 1F9D9 200D 2642 FE0F 1F9D9 1F3FB 200D 2642 FE0F 1F9D9 1F3FC 200D 2642 FE0F 1F9D9 1F3FD 200D 2642 FE0F 1F9D9 1F3FE 200D 2642 FE0F 1F9D9 1F3FF 200D 2642 FE0F 1F9DA 1F9DA 1F3FB 1F9DA 1F3FC 1F9DA 1F3FD 1F9DA 1F3FE 1F9DA 1F3FF 1F9DA 200D 2640 FE0F 1F9DA 1F3FB 200D 2640 FE0F 1F9DA 1F3FC 200D 2640 FE0F 1F9DA 1F3FD 200D 2640 FE0F 1F9DA 1F3FE 200D 2640 FE0F 1F9DA 1F3FF 200D 2640 FE0F 1F9DA 200D 2642 FE0F 1F9DA 1F3FB 200D 2642 FE0F 1F9DA 1F3FC 200D 2642 FE0F 1F9DA 1F3FD 200D 2642 FE0F 1F9DA 1F3FE 200D 2642 FE0F 1F9DA 1F3FF 200D 2642 FE0F 1F9DB 1F9DB 1F3FB 1F9DB 1F3FC 1F9DB 1F3FD 1F9DB 1F3FE 1F9DB 1F3FF 1F9DB 200D 2640 FE0F 1F9DB 1F3FB 200D 2640 FE0F 1F9DB 1F3FC 200D 2640 FE0F 1F9DB 1F3FD 200D 2640 FE0F 1F9DB 1F3FE 200D 2640 FE0F 1F9DB 1F3FF 200D 2640 FE0F 1F9DB 200D 2642 FE0F 1F9DB 1F3FB 200D 2642 FE0F 1F9DB 1F3FC 200D 2642 FE0F 1F9DB 1F3FD 200D 2642 FE0F 1F9DB 1F3FE 200D 2642 FE0F 1F9DB 1F3FF 200D 2642 FE0F 1F9DC 1F9DC 1F3FB 1F9DC 1F3FC 1F9DC 1F3FD 1F9DC 1F3FE 1F9DC 1F3FF 1F9DC 200D 2640 FE0F 1F9DC 1F3FB 200D 2640 FE0F 1F9DC 1F3FC 200D 2640 FE0F 1F9DC 1F3FD 200D 2640 FE0F 1F9DC 1F3FE 200D 2640 FE0F 1F9DC 1F3FF 200D 2640 FE0F 1F9DC 200D 2642 FE0F 1F9DC 1F3FB 200D 2642 FE0F 1F9DC 1F3FC 200D 2642 FE0F 1F9DC 1F3FD 200D 2642 FE0F 1F9DC 1F3FE 200D 2642 FE0F 1F9DC 1F3FF 200D 2642 FE0F 1F9DD 1F9DD 1F3FB 1F9DD 1F3FC 1F9DD 1F3FD 1F9DD 1F3FE 1F9DD 1F3FF 1F9DD 200D 2640 FE0F 1F9DD 1F3FB 200D 2640 FE0F 1F9DD 1F3FC 200D 2640 FE0F 1F9DD 1F3FD 200D 2640 FE0F 1F9DD 1F3FE 200D 2640 FE0F 1F9DD 1F3FF 200D 2640 FE0F 1F9DD 200D 2642 FE0F 1F9DD 1F3FB 200D 2642 FE0F 1F9DD 1F3FC 200D 2642 FE0F 1F9DD 1F3FD 200D 2642 FE0F 1F9DD 1F3FE 200D 2642 FE0F 1F9DD 1F3FF 200D 2642 FE0F 1F9DE 1F9DE 200D 2640 FE0F 1F9DE 200D 2642 FE0F 1F9DF 1F9DF 200D 2640 FE0F 1F9DF 200D 2642 FE0F 1F9D6 1F9D6 1F3FB 1F9D6 1F3FC 1F9D6 1F3FD 1F9D6 1F3FE 1F9D6 1F3FF 1F9D6 200D 2640 FE0F 1F9D6 1F3FB 200D 2640 FE0F 1F9D6 1F3FC 200D 2640 FE0F 1F9D6 1F3FD 200D 2640 FE0F 1F9D6 1F3FE 200D 2640 FE0F 1F9D6 1F3FF 200D 2640 FE0F 1F9D6 200D 2642 FE0F 1F9D6 1F3FB 200D 2642 FE0F 1F9D6 1F3FC 200D 2642 FE0F 1F9D6 1F3FD 200D 2642 FE0F 1F9D6 1F3FE 200D 2642 FE0F 1F9D6 1F3FF 200D 2642 FE0F 1F9D7 1F9D7 1F3FB 1F9D7 1F3FC 1F9D7 1F3FD 1F9D7 1F3FE 1F9D7 1F3FF 1F9D7 200D 2640 FE0F 1F9D7 1F3FB 200D 2640 FE0F 1F9D7 1F3FC 200D 2640 FE0F 1F9D7 1F3FD 200D 2640 FE0F 1F9D7 1F3FE 200D 2640 FE0F 1F9D7 1F3FF 200D 2640 FE0F 1F9D7 200D 2642 FE0F 1F9D7 1F3FB 200D 2642 FE0F 1F9D7 1F3FC 200D 2642 FE0F 1F9D7 1F3FD 200D 2642 FE0F 1F9D7 1F3FE 200D 2642 FE0F 1F9D7 1F3FF 200D 2642 FE0F 1F9D8 1F9D8 1F3FB 1F9D8 1F3FC 1F9D8 1F3FD 1F9D8 1F3FE 1F9D8 1F3FF 1F9D8 200D 2640 FE0F 1F9D8 1F3FB 200D 2640 FE0F 1F9D8 1F3FC 200D 2640 FE0F 1F9D8 1F3FD 200D 2640 FE0F 1F9D8 1F3FE 200D 2640 FE0F 1F9D8 1F3FF 200D 2640 FE0F 1F9D8 200D 2642 FE0F 1F9D8 1F3FB 200D 2642 FE0F 1F9D8 1F3FC 200D 2642 FE0F 1F9D8 1F3FD 200D 2642 FE0F 1F9D8 1F3FE 200D 2642 FE0F 1F9D8 1F3FF 200D 2642 FE0F 1F91F 1F91F 1F3FB 1F91F 1F3FC 1F91F 1F3FD 1F91F 1F3FE 1F91F 1F3FF 1F932 1F932 1F3FB 1F932 1F3FC 1F932 1F3FD 1F932 1F3FE 1F932 1F3FF 1F9E0 1F9E1 1F9E3 1F9E4 1F9E5 1F9E6 1F9E2 1F993 1F992 1F994 1F995 1F996 1F997 1F965 1F966 1F968 1F969 1F96A 1F963 1F96B 1F95F 1F960 1F961 1F967 1F964 1F962 1F6F8 1F6F7 1F94C")]),
        ("EmojiSubdivisionFlags", 455, &[("EmojiEmoji", "1F3F4 E0067 E0062 E0077 E006C E0073 E007F 1F3F4 E0067 E0062 E0073 E0063 E0074 E007F 1F3F4"), ("Text", "E0067 E0062")]),
        ("Emoji11Additions", 467, &[("EmojiEmoji", "1F970 1F975 1F976 1F973 1F974 1F97A 1F468 200D 1F9B0 1F468 1F3FB 200D 1F9B0 1F468 1F3FC 200D 1F9B0 1F468 1F3FD 200D 1F9B0 1F468 1F3FE 200D 1F9B0 1F468 1F3FF 200D 1F9B0 1F468 200D 1F9B1 1F468 1F3FB 200D 1F9B1 1F468 1F3FC 200D 1F9B1 1F468 1F3FD 200D 1F9B1 1F468 1F3FE 200D 1F9B1 1F468 1F3FF 200D 1F9B1 1F468 200D 1F9B3 1F468 1F3FB 200D 1F9B3 1F468 1F3FC 200D 1F9B3 1F468 1F3FD 200D 1F9B3 1F468 1F3FE 200D 1F9B3 1F468 1F3FF 200D 1F9B3 1F468 200D 1F9B2 1F468 1F3FB 200D 1F9B2 1F468 1F3FC 200D 1F9B2 1F468 1F3FD 200D 1F9B2 1F468 1F3FE 200D 1F9B2 1F468 1F3FF 200D 1F9B2 1F469 200D 1F9B0 1F469 1F3FB 200D 1F9B0 1F469 1F3FC 200D 1F9B0 1F469 1F3FD 200D 1F9B0 1F469 1F3FE 200D 1F9B0 1F469 1F3FF 200D 1F9B0 1F469 200D 1F9B1 1F469 1F3FB 200D 1F9B1 1F469 1F3FC 200D 1F9B1 1F469 1F3FD 200D 1F9B1 1F469 1F3FE 200D 1F9B1 1F469 1F3FF 200D 1F9B1 1F469 200D 1F9B3 1F469 1F3FB 200D 1F9B3 1F469 1F3FC 200D 1F9B3 1F469 1F3FD 200D 1F9B3 1F469 1F3FE 200D 1F9B3 1F469 1F3FF 200D 1F9B3 1F469 200D 1F9B2 1F469 1F3FB 200D 1F9B2 1F469 1F3FC 200D 1F9B2 1F469 1F3FD 200D 1F9B2 1F469 1F3FE 200D 1F9B2 1F469 1F3FF 200D 1F9B2 1F9B8 1F9B8 1F3FB 1F9B8 1F3FC 1F9B8 1F3FD 1F9B8 1F3FE 1F9B8 1F3FF 1F9B8 200D 2640 FE0F 1F9B8 1F3FB 200D 2640 FE0F 1F9B8 1F3FC 200D 2640 FE0F 1F9B8 1F3FD 200D 2640 FE0F 1F9B8 1F3FE 200D 2640 FE0F 1F9B8 1F3FF 200D 2640 FE0F 1F9B8 200D 2642 FE0F 1F9B8 1F3FB 200D 2642 FE0F 1F9B8 1F3FC 200D 2642 FE0F 1F9B8 1F3FD 200D 2642 FE0F 1F9B8 1F3FE 200D 2642 FE0F 1F9B8 1F3FF 200D 2642 FE0F 1F9B9 1F9B9 1F3FB 1F9B9 1F3FC 1F9B9 1F3FD 1F9B9 1F3FE 1F9B9 1F3FF 1F9B9 200D 2640 FE0F 1F9B9 1F3FB 200D 2640 FE0F 1F9B9 1F3FC 200D 2640 FE0F 1F9B9 1F3FD 200D 2640 FE0F 1F9B9 1F3FE 200D 2640 FE0F 1F9B9 1F3FF 200D 2640 FE0F 1F9B9 200D 2642 FE0F 1F9B9 1F3FB 200D 2642 FE0F 1F9B9 1F3FC 200D 2642 FE0F 1F9B9 1F3FD 200D 2642 FE0F 1F9B9 1F3FE 200D 2642 FE0F 1F9B9 1F3FF 200D 2642 FE0F 1F9B5 1F9B5 1F3FB 1F9B5 1F3FC 1F9B5 1F3FD 1F9B5 1F3FE 1F9B5 1F3FF 1F9B6 1F9B6 1F3FB 1F9B6 1F3FC 1F9B6 1F3FD 1F9B6 1F3FE 1F9B6 1F3FF 1F9B4 1F9B7 1F9B0 1F9B1 1F9B3 1F9B2 1F97D 1F97C 1F97E 1F97F 1F99D 1F999 1F99B 1F998 1F9A1 1F9A2 1F99A 1F99C 1F99E 1F99F 1F9A0 1F96D 1F96C 1F96F 1F9C2 1F96E 1F9C1 1F9ED 1F9F1 1F6F9 1F9F3 1F9E8 1F9E7 1F94E 1F94F 1F94D 1F9FF 1F9E9 1F9F8 1F9F5 1F9F6 1F9EE 1F9FE 1F9F0 1F9F2 1F9EA 1F9EB 1F9EC 1F9F4 1F9F7 1F9F9 1F9FA 1F9FB 1F9FC 1F9FD 1F9EF 1F3F4 200D 2620 FE0F")]),
        ("Emoji17Additions", 542, &[("EmojiEmoji", "1FAEA 1FAEF 1FAC8 1F9D1 200D 1FA70 1F46F 1F93C 1FACD 1F6D8 1FA8A 1FA8E")]),
        ("Emoji17BunnyEars", 550, &[("EmojiEmoji", "1F468 1F3FB 200D 1F430 200D 1F468 1F3FF")]),
        ("Emoji17Wrestling", 558, &[("EmojiEmoji", "1F469 1F3FF 200D 1FAEF 200D 1F469 1F3FB")]),
    ];

    fn hex(h: &str) -> String {
        h.split_whitespace().map(|x| char::from_u32(u32::from_str_radix(x, 16).unwrap()).unwrap()).collect()
    }

    /// `SymbolsIterator`: отрезки и приоритеты как в Blink. Строка каждого случая —
    /// `third_party/blink/renderer/platform/fonts/symbols_iterator_test.cc`.
    #[test]
    fn symbols_iterator_cases() {
        assert!(emoji_segments("").is_empty(), "Empty, symbols_iterator_test.cc:73");
        let mut bad = Vec::new();
        for &(name, line, runs) in SYMBOLS_CASES {
            let text: String = runs.iter().map(|(_, h)| hex(h)).collect();
            let want: Vec<(String, Symbols)> = runs
                .iter()
                .map(|&(k, h)| {
                    let p = match k {
                        "Text" => Symbols::Text,
                        "EmojiTextWithVS" => Symbols::EmojiText,
                        "EmojiEmoji" => Symbols::EmojiEmoji,
                        "EmojiEmojiWithVS" => Symbols::EmojiEmojiWithVs,
                        k => panic!("{name}: приоритет {k}"),
                    };
                    (hex(h), p)
                })
                .collect();
            let got: Vec<(String, Symbols)> = emoji_segments(&text).into_iter().map(|(r, p)| (text[r].to_string(), p)).collect();
            if got != want {
                bad.push(format!("{name} (symbols_iterator_test.cc:{line})"));
            }
        }
        assert!(bad.is_empty(), "не сходится с Blink: {bad:?}");
    }

    /// Отрезки текста по шрифтам (`font_pieces`) на шрифтах Windows из `UNTRA_FONTS_DIR`:
    /// сегментацию строит сама `emoji_segments`; шрифт списка с глифом эмодзи важнее
    /// приоритетного шрифта эмодзи (`font_fallback_iterator.cc:121-129, 165-174`).
    #[test]
    #[ignore = "нужен UNTRA_FONTS_DIR"]
    fn emoji_pieces_follow_font_list_first() {
        let dir = std::path::PathBuf::from(std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR"));
        untra_gfx::set_fonts_dir(&dir).unwrap();
        let profile = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json")).unwrap();
        let prof = untra_profile::load(&profile).unwrap();
        let text = untra_layout::GfxText::new(&prof.fonts).unwrap().windows_rules(true);
        let pieces = |family: &str, s: &str| {
            let font = parse_font(&format!("16px {family}"), Platform::Win).unwrap();
            let mut style = (*untra_style::ComputedStyle::initial()).clone();
            style.set(untra_css::PropertyId::FontFamily, font.family.clone());
            style.set(untra_css::PropertyId::FontSize, untra_css::Value::Numeric(font.size, untra_css::Unit::Length("px")));
            super::font_pieces(&text, &style, (16.0, 400, false), s)
                .into_iter()
                .map(|(r, f)| (s[r].to_string(), f.family().to_string()))
                .collect::<Vec<_>>()
        };
        let own = |a: &str, b: &str| (a.to_string(), b.to_string());
        // Отрезки строит сегментация: текст — шрифтом списка, эмодзи — шрифтом эмодзи.
        assert_eq!(pieces("Arial", "a\u{1F600}b"), [own("a", "Arial"), own("\u{1F600}", "Segoe UI Emoji"), own("b", "Arial")]);
        // Шрифт списка с глифом отрезка берёт его сам, а не шрифт эмодзи.
        assert_eq!(pieces("Segoe UI Symbol", "\u{1F600}"), [own("\u{1F600}", "Segoe UI Symbol")]);
        // Региональный индикатор без пары — текст: приоритетного шрифта эмодзи нет.
        assert_ne!(pieces("Arial", "\u{1F1F8}")[0].1, "Segoe UI Emoji");
        assert_eq!(pieces("Arial", "\u{1F1F8}\u{1F1FA}")[0].1, "Segoe UI Emoji");
    }

    /// WTF `String::Number(float)`: шесть значащих цифр, показатель вне [-6, 6) без
    /// усечения нулей.
    #[test]
    fn wtf_number() {
        assert_eq!(fnum(-1.0), "-1");
        assert_eq!(fnum(-0.5), "-0.5");
        assert_eq!(fnum(-1.0 / 3.0), "-0.333333");
        assert_eq!(fnum(-123_456.7), "-123457");
        assert_eq!(fnum(-1_000_000.0), "-1.00000e+6");
        assert_eq!(fnum(-0.000_001), "-0.000001");
        assert_eq!(fnum(-1e-7), "-1.00000e-7");
        assert_eq!(fnum(f32::NEG_INFINITY), "-Infinity");
    }

    /// `Color::SerializeAsCanvasColor`.
    #[test]
    fn canvas_color() {
        assert_eq!(serialize_color([255, 0, 0], 1.0), "#ff0000");
        assert_eq!(serialize_color([0, 0, 0], 0.5), "rgba(0, 0, 0, 0.5)");
        assert_eq!(serialize_color([1, 2, 3], 0.0), "rgba(1, 2, 3, 0)");
        let c = |t: &str| match parse_color(t, Platform::Mac) {
            Some(ParsedColor::Rgba(_, rgb, a)) => Some(serialize_color(rgb, a)),
            Some(ParsedColor::Current) => Some("currentcolor".into()),
            None => None,
        };
        assert_eq!(c("red").as_deref(), Some("#ff0000"));
        assert_eq!(c(" rgba(0,0,0,0.5) ").as_deref(), Some("rgba(0, 0, 0, 0.5)"));
        assert_eq!(c("CurrentColor").as_deref(), Some("currentcolor"));
        assert_eq!(c("inherit"), None);
        assert_eq!(c("no-such-color"), None);
    }

    /// `BaseRenderingContext2D::font`: наклон, насыщенность, размер в px, семейства;
    /// `small-caps` и `font-stretch` шорткода идут в `fontVariantCaps`/`fontStretch`.
    #[test]
    fn canvas_font() {
        let f = |t: &str| parse_font(t, Platform::Mac);
        assert_eq!(f("10px sans-serif").map(|f| f.serialize(false)).as_deref(), Some("10px sans-serif"));
        assert_eq!(f("bold 12pt Arial").map(|f| f.serialize(false)).as_deref(), Some("bold 16px Arial"));
        assert_eq!(f("italic 300 1em serif").map(|f| f.serialize(false)).as_deref(), Some("italic 300 10px serif"));
        assert_eq!(f("10.123456px serif").map(|f| f.serialize(false)).as_deref(), Some("10.1235px serif"));
        let sc = f("small-caps condensed 10px serif").expect("шрифт");
        assert!(sc.small_caps);
        assert!(matches!(sc.stretch, CanvasFontStretch::Condensed));
        assert_eq!(sc.serialize(true), "small-caps 10px serif");
        assert!(f("inherit").is_none());
        assert!(f("10px").is_none());
    }

    /// `rgba-float16`: половинная точность туда и обратно.
    #[test]
    fn half_float() {
        for v in [0.0f32, 1.0, 0.5, -2.0, 65504.0, 2f32.powi(-24)] {
            assert_eq!(f16_to_f32(f32_to_f16(v)), v);
        }
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(f32::INFINITY), 0x7c00);
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
    }

    /// `kMaxImageDataSizeInBytes` = 2³¹ − 2²¹ сравнивается с 4·w·h без размера элемента
    /// (Chrome 157: `new ImageData(16384, 32736)` создаётся, `(16384, 32737)` — RangeError),
    /// затем байты буфера формата (`rgba-float32` 16384×8192 — RangeError).
    #[test]
    fn image_data_limit() {
        assert!(fits_image_data(16384, 32736));
        assert!(!fits_image_data(16384, 32737));
        assert!(fits_image_data(1, 536_346_624));
        assert!(!fits_image_data(1, 536_346_625));
        assert!(!fits_image_data(1 << 15, 1 << 15));
        assert!(fits_image_data(1, 1));
        assert!(fits_image_data_bytes(16384, 32736, BufferKind::Uint8Clamped));
        assert!(!fits_image_data_bytes(16384, 8192, BufferKind::Float32));
        assert!(fits_image_data_bytes(16384, 8184, BufferKind::Float32));
        assert!(!fits_image_data_bytes(16384, 16384, BufferKind::Float16));
        assert!(fits_image_data_bytes(16384, 16368, BufferKind::Float16));
    }

    /// `currentcolor` холста: `color` встроенного стиля (`CSSParser::ParseColor`), иначе чёрный.
    #[test]
    fn inline_current_color() {
        let c = |s: &str, q: bool| inline_color(s, q, Platform::Mac).map(|(rgb, a)| serialize_color(rgb, a));
        assert_eq!(c("color: red", false).as_deref(), Some("#ff0000"));
        assert_eq!(c("width: 1px; color: rgba(0, 0, 255, 0.5)", false).as_deref(), Some("rgba(0, 0, 255, 0.5)"));
        assert_eq!(c("color: ff0000", false), None);
        assert_eq!(c("color: currentcolor", false), None);
        assert_eq!(c("color: inherit", false), None);
        assert_eq!(c("color: CanvasText", false), None);
        assert_eq!(c("", false), None);
    }

    #[test]
    fn data_url_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }
}
