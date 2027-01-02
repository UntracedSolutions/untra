//! WebGL (Blink `modules/webgl`) поверх `untra-webgl` (ADR 071, 072, 159). Контекст есть у
//! профилей SwiftShader и карт (`config.rs`); у nogpu `getContext('webgl*')` —
//! `null`. Контекст ANGLE не `Send`, поэтому живёт в реестре потока страницы, а объект GC держит
//! номер (как растр 2D в `canvas.rs`). Члены вне `implemented.toml` — заглушки формы (ADR 018),
//! вызов на чужом `this` — `Illegal invocation`.

mod config;
mod convert;
mod ext;
#[macro_use]
mod gl2;
mod query;
mod restore;
mod tex;

pub use config::{WebglReduced, set_angle_dir, webgl_reduced};
#[cfg(feature = "testing")]
pub use config::allow_webgl2_for_testing;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::ThreadId;

use crate::Dom;
use crate::events::{Event, EventKind, UiData};
use crate::node::Node;
use untra_bindings::{
    CanvasContextCreationAttributesModule, CanvasPowerPreference, Float32ArrayOrSequenceUnrestrictedFloat,
    HTMLCanvasElementOrOffscreenCanvas, Int32ArrayOrSequenceLong, PredefinedColorSpace, SequenceUnsignedLongOrUint32Array, WebGLContextAttributes,
    WebGLPowerPreference,
};
use untra_js::event_loop::{self, Sender, TaskSource};
use untra_js::{BufferKind, Fallible, Gc, JsBuffer, JsObject, JsValue, Member, MemberVec, Scope, Trace, WeakMember, Wrappable, WrapperSlot};
use untra_webgl as wg;

// ---- реестр контекстов потока ----

static NEXT_CONTEXT: AtomicU64 = AtomicU64::new(1);
/// Номера собранных контекстов с потоком-владельцем: сборка может идти не в потоке страницы.
static DEAD: Mutex<Vec<(ThreadId, u64)>> = Mutex::new(Vec::new());

thread_local! {
    static CONTEXTS: RefCell<HashMap<u64, wg::Context>> = RefCell::new(HashMap::new());
}

/// Номер контекста ANGLE в реестре потока. Сборка объекта уничтожает контекст сразу, если она идёт
/// в потоке-владельце (иначе — при ближайшем обращении к реестру в нём: вызов WebGL, кадр,
/// уничтожение документа).
struct ContextId {
    id: u64,
    owner: ThreadId,
    /// Задача после сборки ([`restore::restore_evicted`]): в самой сборке к куче обращаться нельзя.
    freed: Sender<()>,
}

impl Drop for ContextId {
    fn drop(&mut self) {
        if std::thread::current().id() != self.owner || !destroy_now(self.id) {
            DEAD.lock().unwrap_or_else(|e| e.into_inner()).push((self.owner, self.id));
        }
        self.freed.send(());
    }
}

impl ContextId {
    fn new(cx: &mut Scope<'_, '_>, c: wg::Context) -> ContextId {
        let id = NEXT_CONTEXT.fetch_add(1, Ordering::Relaxed);
        CONTEXTS.with(|m| m.borrow_mut().insert(id, c));
        let freed = event_loop::channel(cx, TaskSource::DomManipulation, |cx, ()| {
            restore::restore_evicted(cx);
            Ok(())
        });
        ContextId { id, owner: std::thread::current().id(), freed }
    }
}

/// Уничтожить контекст `id` этого потока сейчас; `false` — реестр занят или уже снят (поток
/// завершается) — тогда позже.
fn destroy_now(id: u64) -> bool {
    CONTEXTS
        .try_with(|m| match m.try_borrow_mut() {
            Ok(mut m) => {
                let c = m.remove(&id);
                drop(m);
                drop(c);
                true
            }
            Err(_) => false,
        })
        .unwrap_or(true)
}

/// Уничтожить собранные контексты этого потока, отложенные при сборке.
fn reap() {
    let me = std::thread::current().id();
    let dead: Vec<u64> = {
        let mut d = DEAD.lock().unwrap_or_else(|e| e.into_inner());
        let mine = d.iter().filter(|(t, _)| *t == me).map(|(_, id)| *id).collect();
        d.retain(|(t, _)| *t != me);
        mine
    };
    for id in dead {
        if !destroy_now(id) {
            DEAD.lock().unwrap_or_else(|e| e.into_inner()).push((me, id));
        }
    }
}

/// Число живых (не потерянных — у потерянного контекст ANGLE уже уничтожен) контекстов ANGLE
/// потока (средство тестов: детерминированное уничтожение).
#[doc(hidden)]
pub fn webgl_contexts_for_testing() -> usize {
    reap();
    CONTEXTS.with(|m| m.borrow().values().filter(|c| !c.is_context_lost()).count())
}

/// Только для тестов (признак `testing`): буфер рисования при смене размера не выделяется.
#[cfg(feature = "testing")]
pub fn fail_webgl_allocation_for_testing(on: bool) {
    wg::fail_allocation_for_testing(on);
}

/// `f` над контекстом `id` (сначала — уничтожение собранных контекстов этого потока); контекста
/// нет — `None`.
fn with_context<R>(id: u64, f: impl FnOnce(&mut wg::Context) -> R) -> Option<R> {
    reap();
    CONTEXTS.with(|m| m.borrow_mut().get_mut(&id).map(f))
}

/// Слабая ячейка контекста WebGL в редких данных документа его холста.
#[derive(Trace)]
pub struct GlSlot {
    c: WeakMember<GlObject>,
}

/// Внести контекст в список документа (с чисткой собранных ячеек).
fn attach<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, c: Gc<'s, GlObject>) {
    let rare = doc.ensure_rare(cx);
    let mut i = 0;
    while let Some(s) = rare.webgl_contexts.get(cx, i) {
        if s.c.get(cx).is_none() {
            rare.webgl_contexts.remove(cx, i);
        } else {
            i += 1;
        }
    }
    let slot = Gc::new(cx, GlSlot { c: WeakMember::empty() });
    slot.c.set(cx, Some(c));
    rare.webgl_contexts.push(cx, slot);
}

/// Документ уничтожен (Blink `HTMLCanvasElement::ContextDestroyed` → `WebGLRenderingContextBase::Stop`):
/// каждый живой контекст его холстов (в дереве или нет) теряется без восстановления — событие не
/// приходит, документ мёртв — и контекст ANGLE уничтожается сразу.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(rare) = doc.rare(cx) else { return };
    let mut i = 0;
    while let Some(s) = rare.webgl_contexts.get(cx, i) {
        if let Some(c) = s.c.get(cx)
            && !c.lost()
        {
            c.gl(|g| g.lose_context(wg::LostMode::Synthetic));
        }
        i += 1;
    }
    while rare.webgl_contexts.len(cx) > 0 {
        rare.webgl_contexts.remove(cx, 0);
    }
    reap();
}

/// Есть ли в потоке контекст, в буфер которого рисовали после последнего показа.
fn any_contents_changed() -> bool {
    reap();
    CONTEXTS.with(|m| m.borrow().values().any(|c| c.contents_changed()))
}

/// Композиция кадра (после шагов «update the rendering»): буферы рисования холстов WebGL, у
/// которых есть бокс раскладки в отрисованных документах, показаны (Blink: слой холста отдаёт
/// кадр, `PrepareTransferableResource` → `SetBufferClearNeeded`). Холст вне дерева или без бокса
/// не композируется — его буфер не очищается.
pub(crate) fn composite<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, crate::rendering::WindowBag>) {
    if !any_contents_changed() {
        return;
    }
    for i in 0..docs.v.len(cx) {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if w.is_closed(cx) {
            continue;
        }
        let doc = w.document(cx);
        let mut cur = crate::node::next_in_tree(cx, doc, doc);
        while let Some(n) = cur {
            if let Some(gl) = n.rare(cx).and_then(|r| r.webgl_context.get(cx))
                && gl.gl(|g| g.contents_changed())
                && crate::style::element_layout(cx, n, |l, _, _, i| l.border_box(i)).flatten().is_some()
            {
                gl.gl(|g| g.present());
                gl.mark_flushed();
                crate::frame_view::canvas_changed(cx, n);
            }
            cur = crate::node::next_in_tree(cx, n, doc);
        }
    }
}

/// Пиксели Skia после чтения премультиплицированного RGBA8 в непремультиплицированный
/// (`SkRasterPipeline` highp: `load_8888` → `unpremul` → `store_8888`; Blink
/// `ImageDataBuffer` снимает премультипликацию так перед кодированием).
fn unpremultiply(px: &mut [u8]) {
    for p in px.as_chunks_mut::<4>().0 {
        let a = f32::from(p[3]) * (1.0 / 255.0);
        let inv = 1.0 / a;
        let scale = if inv < f32::INFINITY { inv } else { 0.0 };
        for c in &mut p[..3] {
            let v = f32::from(*c) * (1.0 / 255.0) * scale;
            *c = (v * 255.0).clamp(0.0, 255.0).round_ties_even() as u8;
        }
        p[3] = (a * 255.0).clamp(0.0, 255.0).round_ties_even() as u8;
    }
}

/// Пиксели буфера рисования без премультипликации.
fn pixels(s: wg::Snapshot) -> Option<untra_gfx::Pixels> {
    let mut rgba = s.rgba;
    if s.premultiplied {
        unpremultiply(&mut rgba);
    }
    untra_gfx::Pixels::new(s.width, s.height, rgba).ok()
}

// ---- объекты ----

/// Что за объект WebGL.
enum Kind {
    Context {
        id: ContextId,
        version: wg::Version,
        /// `powerPreference` запроса (`getContextAttributes` отдаёт запрошенное, как Blink).
        power: WebGLPowerPreference,
        /// Номер последнего сброса очереди команд (`GetLastFlushIdCHROMIUM`): по нему ищется старейший
        /// контекст ([`activate`]).
        flushed: Cell<u64>,
        restore: restore::Restore,
        /// `drawing_buffer_color_space_`, `unpack_color_space_`.
        spaces: Cell<[PredefinedColorSpace; 2]>,
    },
    Shader(wg::Shader),
    Program(wg::Program),
    Buffer(wg::Buffer),
    Texture(wg::Texture),
    Framebuffer(wg::Framebuffer),
    Renderbuffer(wg::Renderbuffer),
    /// Объект массива вершин; `oes` — из `OES_vertex_array_object`.
    VertexArray(wg::VertexArray, bool),
    /// `WebGLUniformLocation`: место в программе (сама программа — привязка `PROGRAM_KEY`) и
    /// номер компоновки программы, при котором место получено.
    UniformLocation(i32, u32),
    /// `WebGLActiveInfo`: `size`, `type`, `name`.
    ActiveInfo(i32, u32, String),
    Precision(wg::Precision),
    /// Объект расширения: имя расширения и интерфейс (`EXTENSIONS`).
    Extension(&'static str, &'static str),
}

/// Расширение WebGL → интерфейс его объекта (`modules/webgl/*.idl` Chromium 157,
/// `[LegacyNoInterfaceObject]`): все одобренные расширения регистрации Blink, которые знает
/// `untra-webgl`.
const EXTENSIONS: [(&str, &str); 51] = [
    ("ANGLE_instanced_arrays", "ANGLEInstancedArrays"),
    ("EXT_blend_minmax", "EXTBlendMinMax"),
    ("EXT_clip_control", "EXTClipControl"),
    ("EXT_color_buffer_float", "EXTColorBufferFloat"),
    ("EXT_color_buffer_half_float", "EXTColorBufferHalfFloat"),
    ("EXT_conservative_depth", "EXTConservativeDepth"),
    ("EXT_depth_clamp", "EXTDepthClamp"),
    ("EXT_float_blend", "EXTFloatBlend"),
    ("EXT_frag_depth", "EXTFragDepth"),
    ("EXT_polygon_offset_clamp", "EXTPolygonOffsetClamp"),
    ("EXT_render_snorm", "EXTRenderSnorm"),
    ("EXT_sRGB", "EXTsRGB"),
    ("EXT_shader_texture_lod", "EXTShaderTextureLOD"),
    ("EXT_texture_compression_bptc", "EXTTextureCompressionBPTC"),
    ("EXT_texture_compression_rgtc", "EXTTextureCompressionRGTC"),
    ("EXT_texture_filter_anisotropic", "EXTTextureFilterAnisotropic"),
    ("EXT_texture_mirror_clamp_to_edge", "EXTTextureMirrorClampToEdge"),
    ("EXT_texture_norm16", "EXTTextureNorm16"),
    ("KHR_parallel_shader_compile", "KHRParallelShaderCompile"),
    ("NV_shader_noperspective_interpolation", "NVShaderNoperspectiveInterpolation"),
    ("OES_draw_buffers_indexed", "OESDrawBuffersIndexed"),
    ("OES_element_index_uint", "OESElementIndexUint"),
    ("OES_fbo_render_mipmap", "OESFboRenderMipmap"),
    ("OES_sample_variables", "OESSampleVariables"),
    ("OES_shader_multisample_interpolation", "OESShaderMultisampleInterpolation"),
    ("OES_standard_derivatives", "OESStandardDerivatives"),
    ("OES_texture_float", "OESTextureFloat"),
    ("OES_texture_float_linear", "OESTextureFloatLinear"),
    ("OES_texture_half_float", "OESTextureHalfFloat"),
    ("OES_texture_half_float_linear", "OESTextureHalfFloatLinear"),
    ("OES_vertex_array_object", "OESVertexArrayObject"),
    ("OVR_multiview2", "OVRMultiview2"),
    ("WEBGL_blend_func_extended", "WebGLBlendFuncExtended"),
    ("WEBGL_clip_cull_distance", "WebGLClipCullDistance"),
    ("WEBGL_color_buffer_float", "WebGLColorBufferFloat"),
    ("WEBGL_compressed_texture_astc", "WebGLCompressedTextureASTC"),
    ("WEBGL_compressed_texture_etc", "WebGLCompressedTextureETC"),
    ("WEBGL_compressed_texture_etc1", "WebGLCompressedTextureETC1"),
    ("WEBGL_compressed_texture_pvrtc", "WebGLCompressedTexturePVRTC"),
    ("WEBGL_compressed_texture_s3tc", "WebGLCompressedTextureS3TC"),
    ("WEBGL_compressed_texture_s3tc_srgb", "WebGLCompressedTextureS3TCsRGB"),
    ("WEBGL_debug_renderer_info", "WebGLDebugRendererInfo"),
    ("WEBGL_debug_shaders", "WebGLDebugShaders"),
    ("WEBGL_depth_texture", "WebGLDepthTexture"),
    ("WEBGL_draw_buffers", "WebGLDrawBuffers"),
    ("WEBGL_lose_context", "WebGLLoseContext"),
    ("WEBGL_multi_draw", "WebGLMultiDraw"),
    ("WEBGL_polygon_mode", "WebGLPolygonMode"),
    ("WEBGL_provoking_vertex", "WebGLProvokingVertex"),
    ("WEBGL_render_shared_exponent", "WebGLRenderSharedExponent"),
    ("WEBGL_stencil_texturing", "WebGLStencilTexturing"),
];

/// Тип реализации интерфейсов WebGL: контекст, его объекты и объекты расширений.
#[derive(Trace)]
pub struct GlObject {
    wrapper: WrapperSlot,
    /// Контекст: его холст.
    canvas: Member<Node>,
    /// Объект: контекст, который его создал.
    owner: Member<GlObject>,
    /// Контекст: объекты включённых расширений (Blink `ExtensionTracker` — один объект на имя).
    extensions: MemberVec<GlObject>,
    /// Привязки, которые ведёт Blink (`bound_array_buffer_`, `current_program_`, текстуры блоков,
    /// буферы кадра…): объекты с ключами `bound_keys` (у массива вершин — его `ELEMENT_ARRAY_BUFFER`,
    /// у места uniform — его программа).
    bound: MemberVec<GlObject>,
    #[no_trace]
    bound_keys: RefCell<Vec<u32>>,
    /// Объект отмечен `delete*` (Blink `WebGLObject::MarkedForDeletion`).
    #[no_trace]
    marked: Cell<bool>,
    /// Объекта GL уже нет (Blink `HasObject() == false`): у прикреплённого шейдера и текущей
    /// программы наступает позже отметки ([`GlObject::on_detached`]).
    #[no_trace]
    gone: Cell<bool>,
    /// Blink `attachment_count_`: у шейдера — программы, к которым он прикреплён; у программы — 1,
    /// пока она текущая; у буфера — привязки массивов вершин ([`GlObject::hold_buffer`]). Вложения остальных
    /// объектов считает сама ANGLE (удалённая текстура живёт, пока на неё ссылается непривязанный буфер кадра).
    #[no_trace]
    attachments: Cell<u32>,
    /// Текстура и буфер: цель первой привязки (`WebGLTexture::GetTarget`,
    /// `WebGLBuffer::GetInitialTarget`), 0 — не привязывались; буфер кадра, рендербуфер, массив вершин:
    /// 1 — привязывались (`HasEverBeenBound`); шейдер: его тип; программа: номер компоновки; контекст:
    /// активный блок текстур (с 0).
    #[no_trace]
    tag: Cell<u32>,
    /// Контекст: сколько раз восстановлен; объект: при каком значении создан (Blink
    /// `cached_number_of_context_losses_`) — объекты до потери восстановленному контексту чужие.
    #[no_trace]
    life: Cell<u32>,
    #[no_trace]
    kind: Kind,
}

/// Ключи привязок, которые не цель буфера/текстуры.
const PROGRAM_KEY: u32 = 0x8B8D;
const VERTEX_ARRAY_KEY: u32 = 0x85B5;
const RENDERBUFFER_KEY: u32 = 0x8D41;
const FRAMEBUFFER_KEY: u32 = 0x8D40;
const READ_FRAMEBUFFER_KEY: u32 = 0x8CA8;
const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
const DELETE_STATUS: u32 = 0x8B80;

/// Ключ привязки текстуры `target` блока `unit`.
fn texture_key(unit: u32, target: u32) -> u32 {
    (unit << 16) | (target & 0xFFFF)
}

impl Wrappable for GlObject {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match &self.kind {
            Kind::Context { version: wg::Version::WebGl1, .. } => "WebGLRenderingContext",
            Kind::Context { version: wg::Version::WebGl2, .. } => "WebGL2RenderingContext",
            Kind::Shader(_) => "WebGLShader",
            Kind::Program(_) => "WebGLProgram",
            Kind::Buffer(_) => "WebGLBuffer",
            Kind::Texture(_) => "WebGLTexture",
            Kind::Framebuffer(_) => "WebGLFramebuffer",
            Kind::Renderbuffer(_) => "WebGLRenderbuffer",
            Kind::VertexArray(_, false) => "WebGLVertexArrayObject",
            Kind::VertexArray(_, true) => "WebGLVertexArrayObjectOES",
            Kind::UniformLocation(..) => "WebGLUniformLocation",
            Kind::ActiveInfo(..) => "WebGLActiveInfo",
            Kind::Precision(_) => "WebGLShaderPrecisionFormat",
            Kind::Extension(_, iface) => iface,
        }
    }
}

/// `getContext('webgl' | 'experimental-webgl' | 'webgl2')` холста `canvas`: новый контекст или
/// `None` (`null`) — у профиля нет WebGL этой версии (`config::gpu_config`), ANGLE нет или буфер рисования не выделен.
pub(crate) fn create_context<'s>(
    cx: &mut Scope<'s, '_>,
    canvas: Gc<'s, Node>,
    version: wg::Version,
    attrs: &CanvasContextCreationAttributesModule,
) -> Option<Gc<'s, GlObject>> {
    let profile = Node::owner_document(canvas, cx).and_then(|d| crate::node::window_of(cx, d)?.profile().cloned())?;
    let (class, gpu) = config::gpu_config(&profile, version)?;
    let backend = config::backend()?;
    let (w, h) = crate::canvas::canvas_size(cx, &canvas);
    let requested = wg::ContextAttributes {
        alpha: attrs.alpha,
        depth: attrs.depth,
        stencil: attrs.stencil,
        antialias: attrs.antialias,
        premultiplied_alpha: attrs.premultiplied_alpha,
        preserve_drawing_buffer: attrs.preserve_drawing_buffer,
        fail_if_major_performance_caveat: attrs.fail_if_major_performance_caveat,
        desynchronized: attrs.desynchronized,
        xr_compatible: attrs.xr_compatible,
    };
    let created = match class {
        wg::ContextClass::SwiftShader => backend.create_context(version, requested, &gpu, w, h),
        wg::ContextClass::Card => backend.create_card_context(version, requested, &gpu, w, h),
    };
    let context = match created {
        Ok(c) => c,
        Err(e) => {
            eprintln!("untra: getContext WebGL: {e}");
            return None;
        }
    };
    let power = match attrs.power_preference {
        CanvasPowerPreference::Default => WebGLPowerPreference::Default,
        CanvasPowerPreference::LowPower => WebGLPowerPreference::LowPower,
        CanvasPowerPreference::HighPerformance => WebGLPowerPreference::HighPerformance,
    };
    let kind = Kind::Context {
        id: ContextId::new(cx, context),
        version,
        power,
        flushed: Cell::new(0),
        restore: restore::Restore::default(),
        spaces: Cell::new([PredefinedColorSpace::Srgb; 2]),
    };
    let c = GlObject::new(cx, kind);
    c.canvas.set(cx, Some(canvas));
    if let Some(doc) = Node::owner_document(canvas, cx) {
        activate(cx, doc, c);
        attach(cx, doc, c);
    }
    c.mark_flushed();
    Some(c)
}

/// Предел одновременно живых контекстов главного потока (Blink `CurrentMaxGLContexts`):
/// `webgl_preferences.max_active_webgl_contexts` задаёт `content/`, которого в `refs` нет, —
/// значение снято с Chrome 157.0.8103.78 (20 контекстов подряд — живы 16 последних).
const MAX_ACTIVE_CONTEXTS: usize = 16;

/// `webgl_rendering_context_base.cc`, `ActivateContext` → `ForciblyLoseOldestContext`: пока живых
/// контекстов не меньше предела, теряется тот, чей последний `Flush` раньше всех (`OldestContext`),
/// с предупреждением в консоль и `webglcontextlost`. У Blink набор — на поток процесса, а процесс — на
/// сайт: здесь — документы дерева кадров того же сайта, что и `doc`.
fn activate<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, new: Gc<'s, GlObject>) {
    let Some(win) = crate::node::window_of(cx, doc) else { return };
    loop {
        let (mut live, mut oldest) = (0, None::<Gc<'s, GlObject>>);
        each_context(cx, win, |c| {
            if c.lost() || Gc::ptr_eq(c, new) {
                return;
            }
            live += 1;
            if oldest.is_none_or(|o| c.flushed() < o.flushed()) {
                oldest = Some(c);
            }
        });
        let Some(c) = oldest.filter(|_| live >= MAX_ACTIVE_CONTEXTS) else { return };
        let text = "WARNING: Too many active WebGL contexts. Oldest context will be lost.";
        crate::csp::browser_message(crate::ConsoleSource::Rendering, "warning", text.into());
        c.gl(|g| g.lose_context(wg::LostMode::Synthetic));
        c.evicted();
        GlObject::post_context_lost(c, cx);
    }
}

/// Контексты холстов документов дерева кадров того же сайта, что и `win`.
fn each_context<'s>(cx: &mut Scope<'s, '_>, win: Gc<'s, crate::Window>, mut f: impl FnMut(Gc<'s, GlObject>)) {
    let top = crate::submission::top(cx, win);
    let docs = crate::rendering::documents(cx, top);
    for i in 0..docs.v.len(cx) {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if !crate::submission::same_site_windows(cx, win, w) {
            continue;
        }
        let Some(rare) = w.document(cx).rare(cx) else { continue };
        for i in 0..rare.webgl_contexts.len(cx) {
            if let Some(c) = rare.webgl_contexts.get(cx, i).and_then(|s| s.c.get(cx)) {
                f(c);
            }
        }
    }
}

thread_local! {
    /// Счётчик сбросов очередей GL потока (Blink `GetLastFlushIdCHROMIUM`: номера общие у контекстов).
    static FLUSHES: Cell<u64> = const { Cell::new(0) };
}

impl GlObject {
    fn new<'s>(cx: &mut Scope<'s, '_>, kind: Kind) -> Gc<'s, GlObject> {
        Gc::new(
            cx,
            GlObject {
                wrapper: WrapperSlot::new(),
                canvas: Member::empty(),
                owner: Member::empty(),
                extensions: MemberVec::new(),
                bound: MemberVec::new(),
                bound_keys: RefCell::new(Vec::new()),
                marked: Cell::new(false),
                gone: Cell::new(false),
                attachments: Cell::new(0),
                tag: Cell::new(0),
                life: Cell::new(0),
                kind,
            },
        )
    }

    /// Объект `kind`, созданный контекстом `this`.
    fn child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: Kind) -> Gc<'s, GlObject> {
        let o = GlObject::new(cx, kind);
        o.owner.set(cx, Some(this));
        o.life.set(this.life.get());
        o
    }

    pub(crate) fn version(&self) -> Option<wg::Version> {
        match &self.kind {
            Kind::Context { version, .. } => Some(*version),
            _ => None,
        }
    }

    /// `f` над контекстом ANGLE; у не-контекста или уничтоженного — значение по умолчанию.
    fn gl<R: Default>(&self, f: impl FnOnce(&mut wg::Context) -> R) -> R {
        match &self.kind {
            Kind::Context { id, .. } => with_context(id.id, f).unwrap_or_default(),
            _ => R::default(),
        }
    }

    /// Аргумент-объект `o`, созданный этим контекстом (иначе Blink `ValidateWebGLObject` —
    /// `INVALID_OPERATION`; каркас вызов пропускает).
    fn own<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) -> Option<Gc<'s, GlObject>> {
        o.owner.get(cx).filter(|c| Gc::ptr_eq(*c, this) && o.life.get() == this.life.get()).map(|_| o)
    }

    fn shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) -> Option<wg::Shader> {
        match Self::checked(this, cx, o)?.kind {
            Kind::Shader(s) => Some(s),
            _ => None,
        }
    }

    fn program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) -> Option<wg::Program> {
        match Self::checked(this, cx, o)?.kind {
            Kind::Program(p) => Some(p),
            _ => None,
        }
    }

    /// Место uniform для `uniform*` (Blink `ValidateUniformParameters`): `null` — без действия и
    /// без ошибки; не из текущей программы (или до её перекомпоновки) — `INVALID_OPERATION`.
    fn location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, loc: Option<Gc<'s, GlObject>>) -> Option<i32> {
        let loc = loc?;
        if this.lost() {
            return None;
        }
        let Kind::UniformLocation(l, link) = loc.kind else { return None };
        let program = loc.binding(cx, PROGRAM_KEY);
        let current = this.binding(cx, PROGRAM_KEY);
        match (program, current) {
            (Some(p), Some(c)) if Gc::ptr_eq(p, c) && p.tag.get() == link && Self::own(this, cx, loc).is_some() => Some(l),
            _ => {
                this.synthesize(wg::consts::INVALID_OPERATION);
                None
            }
        }
    }

    fn uniform_f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, loc: Option<Gc<'s, GlObject>>, kind: wg::UniformKind, transpose: bool, v: &[f32]) {
        if let Some(l) = Self::location(this, cx, loc) {
            this.gl(|g| g.uniform_f(kind, l, transpose, v));
        }
    }

    fn uniform_i<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, loc: Option<Gc<'s, GlObject>>, kind: wg::UniformKind, v: &[i32]) {
        if let Some(l) = Self::location(this, cx, loc) {
            this.gl(|g| g.uniform_i(kind, l, v));
        }
    }

    fn floats<'s>(cx: &mut Scope<'s, '_>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) -> Vec<f32> {
        match v {
            Float32ArrayOrSequenceUnrestrictedFloat::Float32Array(b) => {
                b.to_vec(cx).as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
            }
            Float32ArrayOrSequenceUnrestrictedFloat::SequenceUnrestrictedFloat(v) => v,
        }
    }

    fn ints<'s>(cx: &mut Scope<'s, '_>, v: Int32ArrayOrSequenceLong<'s>) -> Vec<i32> {
        match v {
            Int32ArrayOrSequenceLong::Int32Array(b) => b.to_vec(cx).as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes(*c)).collect(),
            Int32ArrayOrSequenceLong::SequenceLong(v) => v,
        }
    }

    /// WebGL2 `uniform*v(…, srcOffset, srcLength)`: вырезка `[srcOffset, srcOffset + srcLength)`
    /// (0 — до конца); выход за данные — `INVALID_VALUE` (`ValidateUniformMatrixParameters`).
    fn sub<T: Copy>(&self, v: Vec<T>, offset: u32, len: u32) -> Option<Vec<T>> {
        let start = offset as usize;
        let end = if len == 0 { Some(v.len()) } else { start.checked_add(len as usize) };
        match end {
            Some(end) if start <= v.len() && end <= v.len() && start <= end => Some(v[start..end].to_vec()),
            _ => {
                self.synthesize(wg::consts::INVALID_VALUE);
                None
            }
        }
    }

    fn buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) -> Option<wg::Buffer> {
        match Self::own(this, cx, o)?.kind {
            Kind::Buffer(b) => Some(b),
            _ => None,
        }
    }

    /// Снимок буфера рисования (`toDataURL`/`toBlob`/`drawImage`), RGBA без премультипликации,
    /// строки сверху вниз; `None` — контекст потерян или уничтожен (Blink: прозрачная картинка).
    pub(crate) fn snapshot(&self) -> Option<untra_gfx::Pixels> {
        let s = self.gl(|g| g.snapshot())?;
        self.mark_flushed();
        pixels(s)
    }

    /// Картинка холста на странице (снимок страницы, кадр зрителя): контекст её чтения не замечает.
    pub(crate) fn displayed(&self) -> Option<untra_gfx::Pixels> {
        self.gl(|g| g.displayed()).and_then(pixels)
    }

    /// Холст сменил размер (`Reshape`). Буфер рисования не выделился — контекст потерян, страница
    /// узнаёт об этом событием (`ForceLostContext`).
    pub(crate) fn resize<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, w: u32, h: u32) {
        if this.lost() {
            return;
        }
        this.gl(|g| g.resize(w, h));
        if this.lost() {
            Self::post_context_lost(this, cx);
        }
    }

    /// Очередь команд контекста сброшена: `flush`, `finish`, снимок или показ буфера рисования
    /// (`DrawingBuffer::CopyToPlatformInternal`), создание.
    fn mark_flushed(&self) {
        if let Kind::Context { flushed, .. } = &self.kind {
            flushed.set(FLUSHES.replace(FLUSHES.get() + 1) + 1);
        }
    }

    fn flushed(&self) -> u64 {
        if let Kind::Context { flushed, .. } = &self.kind { flushed.get() } else { 0 }
    }

    /// После рисования в буфер: холст в дереве — заказ кадра (Blink `MarkContextChanged` →
    /// `SetNeedsDisplay` слоя), в котором буфер будет показан.
    fn drew<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.gl(|g| g.contents_changed())
            && let Some(canvas) = this.canvas.get(cx)
            && crate::shadow::is_connected(cx, canvas)
        {
            untra_js::event_loop::request_frame(cx);
        }
    }

    fn texture(&self) -> Option<wg::Texture> {
        match self.kind {
            Kind::Texture(t) => Some(t),
            _ => None,
        }
    }

    fn renderbuffer(&self) -> Option<wg::Renderbuffer> {
        match self.kind {
            Kind::Renderbuffer(r) => Some(r),
            _ => None,
        }
    }

    /// Привязка `key` этого объекта.
    fn binding<'s>(&self, cx: &mut Scope<'s, '_>, key: u32) -> Option<Gc<'s, GlObject>> {
        let i = self.bound_keys.borrow().iter().position(|&k| k == key)?;
        self.bound.get(cx, i)
    }

    fn set_binding<'s>(&self, cx: &mut Scope<'s, '_>, key: u32, o: Option<Gc<'s, GlObject>>) {
        let at = self.bound_keys.borrow().iter().position(|&k| k == key);
        if let Some(i) = at {
            self.bound.remove(cx, i);
            self.bound_keys.borrow_mut().remove(i);
        }
        if let Some(o) = o {
            self.bound.push(cx, o);
            self.bound_keys.borrow_mut().push(key);
        }
    }

    /// Стоит ли объект `o` в привязке, чей ключ подходит.
    fn holds<'s>(&self, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>, fits: impl Fn(u32) -> bool) -> bool {
        (0..self.bound.len(cx)).any(|i| fits(self.bound_keys.borrow()[i]) && self.bound.get(cx, i).is_some_and(|b| Gc::ptr_eq(b, o)))
    }

    /// Снять объект `o` со всех привязок (удаление объекта).
    fn unbind_everywhere<'s>(&self, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) {
        self.unbind_where(cx, o, |_| true);
    }

    /// То же — только с привязок, чей ключ подходит; сколько снято.
    fn unbind_where<'s>(&self, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>, fits: impl Fn(u32) -> bool) -> usize {
        let (mut i, before) = (0, self.bound.len(cx));
        while i < self.bound.len(cx) {
            if fits(self.bound_keys.borrow()[i]) && self.bound.get(cx, i).is_some_and(|b| Gc::ptr_eq(b, o)) {
                self.bound.remove(cx, i);
                self.bound_keys.borrow_mut().remove(i);
            } else {
                i += 1;
            }
        }
        before - self.bound.len(cx)
    }

    /// Объект, у которого привязка `ELEMENT_ARRAY_BUFFER`: текущий массив вершин или контекст.
    fn vertex_array_holder<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, GlObject> {
        this.binding(cx, VERTEX_ARRAY_KEY).unwrap_or(this)
    }

    fn synthesize(&self, err: u32) {
        self.gl(|g| g.synthesize_error(err));
    }

    /// Шейдер или программа — аргумент (`webgl_rendering_context_base.cc`,
    /// `ValidateWebGLProgramOrShader`): без объекта GL — `INVALID_VALUE`, другого контекста —
    /// `INVALID_OPERATION`; отмеченные к удалению, но ещё прикреплённые, годны. `None` — в GL не идти.
    fn checked<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) -> Option<Gc<'s, GlObject>> {
        if this.lost() {
            return None;
        }
        if o.gone.get() {
            this.synthesize(wg::consts::INVALID_VALUE);
            return None;
        }
        if Self::own(this, cx, o).is_none() {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return None;
        }
        Some(o)
    }

    /// Объект — аргумент привязок и вложений (`webgl_rendering_context_base.cc`,
    /// `ValidateNullableWebGLObject`): `null` — `Some(None)`; отмеченный к удалению или чужой —
    /// `INVALID_OPERATION` и `None`.
    fn bindable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> Option<Option<Gc<'s, GlObject>>> {
        if this.lost() {
            return None;
        }
        match o {
            None => Some(None),
            Some(o) if Self::own(this, cx, o).is_some() && !o.marked.get() => Some(Some(o)),
            Some(_) => {
                this.synthesize(wg::consts::INVALID_OPERATION);
                None
            }
        }
    }

    /// `delete*` (`webgl_rendering_context_base.cc`, `DeleteObject`): `null` и уже отмеченный — без
    /// действия, чужой — `INVALID_OPERATION`; иначе объект отмечен и, если не прикреплён, удалён в GL.
    /// `Some` — снять его с привязок контекста.
    fn delete_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> Option<Gc<'s, GlObject>> {
        let o = o?;
        if this.lost() {
            return None;
        }
        if Self::own(this, cx, o).is_none() {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return None;
        }
        if o.marked.replace(true) {
            return None;
        }
        Self::delete_if_detached(this, cx, o);
        Some(o)
    }

    /// `webgl_object.cc`, `WebGLObject::DeleteObject` после отметки: объект GL удаляется, когда его
    /// ничто не держит; у программы затем открепляются шейдеры (`webgl_program.cc`,
    /// `DeleteObjectImpl`).
    fn delete_if_detached<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) {
        if o.gone.get() || o.attachments.get() != 0 {
            return;
        }
        o.gone.set(true);
        match o.kind {
            Kind::Shader(n) => this.gl(|g| g.delete_shader(n)),
            Kind::Program(n) => {
                this.gl(|g| g.delete_program(n));
                for slot in [wg::consts::VERTEX_SHADER, wg::consts::FRAGMENT_SHADER] {
                    if let Some(s) = o.binding(cx, slot) {
                        o.set_binding(cx, slot, None);
                        Self::on_detached(this, cx, s);
                    }
                }
            }
            Kind::Buffer(n) => this.gl(|g| g.delete_buffer(n)),
            Kind::Texture(n) => this.gl(|g| g.delete_texture(n)),
            Kind::Framebuffer(n) => this.gl(|g| g.delete_framebuffer(n)),
            Kind::Renderbuffer(n) => this.gl(|g| g.delete_renderbuffer(n)),
            Kind::VertexArray(n, _) => {
                this.gl(|g| g.delete_vertex_array(n));
                // `WebGLVertexArrayObjectBase::DispatchDetached`: буферы массива больше не держатся.
                for i in 0..o.bound.len(cx) {
                    if let Some(b) = o.bound.get(cx, i) {
                        Self::on_detached(this, cx, b);
                    }
                }
            }
            _ => {}
        }
    }

    /// `webgl_object.cc`, `WebGLObject::OnDetached`.
    fn on_detached<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) {
        o.attachments.set(o.attachments.get().saturating_sub(1));
        if o.marked.get() {
            Self::delete_if_detached(this, cx, o);
        }
    }

    /// Шейдер прикреплён к программе или откреплён (`webgl_program.cc`, `AttachShader`/`DetachShader`):
    /// место его типа занято другим или им же, а при откреплении — не им, — `INVALID_OPERATION`.
    fn attach_shader_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, shader: Gc<'s, GlObject>, attach: bool) {
        let (Some(p), Some(s)) = (Self::program(this, cx, program), Self::shader(this, cx, shader)) else { return };
        let slot = shader.tag.get();
        let taken = program.binding(cx, slot);
        let ok = if attach { taken.is_none() } else { taken.is_some_and(|t| Gc::ptr_eq(t, shader)) };
        if !ok {
            this.synthesize(wg::consts::INVALID_OPERATION);
        } else if attach {
            program.set_binding(cx, slot, Some(shader));
            this.gl(|g| g.attach_shader(p, s));
            shader.attachments.set(shader.attachments.get() + 1);
        } else {
            program.set_binding(cx, slot, None);
            this.gl(|g| g.detach_shader(p, s));
            Self::on_detached(this, cx, shader);
        }
    }

    /// `useProgram` (`webgl_rendering_context_base.cc`, `useProgram`): отмеченная к удалению, чужая и
    /// не скомпонованная — `INVALID_OPERATION`, текущая остаётся; прежняя текущая откреплена.
    fn set_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Option<Gc<'s, GlObject>>) {
        let Some(program) = Self::bindable(this, cx, program) else { return };
        let name = match program.as_ref().map(|o| &o.kind) {
            Some(&Kind::Program(p)) => Some(p),
            _ => None,
        };
        if name.is_some_and(|p| !this.gl(|g| g.program_linked(p))) {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        let old = this.binding(cx, PROGRAM_KEY);
        let same = match (old, program) {
            (Some(a), Some(b)) => Gc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if same {
            return;
        }
        this.set_binding(cx, PROGRAM_KEY, program);
        // Порядок Blink: прежняя открепляется (и удаляется, если отмечена) до `UseProgram` новой; ANGLE
        // держит её до смены сама.
        if let Some(old) = old {
            Self::on_detached(this, cx, old);
        }
        this.gl(|g| g.use_program(name));
        if let Some(p) = program {
            p.attachments.set(p.attachments.get() + 1);
        }
    }

    /// `is*` буферов, текстур, буферов кадра, рендербуферов и массивов вершин
    /// (`webgl_rendering_context_base.cc`, `isBuffer`…): объект этого контекста, хоть раз привязан и
    /// не отмечен к удалению.
    fn is_bound_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
        o.is_some_and(|o| !this.lost() && Self::own(this, cx, o).is_some() && o.tag.get() != 0 && !o.marked.get())
    }

    /// `isShader`/`isProgram`: отметка удаления не смотрится — прикреплённый шейдер и текущая
    /// программа ещё есть.
    fn is_live_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
        o.is_some_and(|o| !this.lost() && Self::own(this, cx, o).is_some() && !o.gone.get())
    }

    /// Можно ли привязать буфер `o` к `target` после первой привязки: WebGL1 — только к той же цели
    /// (`webgl_rendering_context_base.cc`, `ValidateAndUpdateBufferBindTarget`), WebGL2 — буфер
    /// индексов и прочие не смешиваются, кроме целей копирования (`webgl2_rendering_context_base.cc`,
    /// `ValidateBufferTargetCompatibility`); иначе `INVALID_OPERATION`.
    fn buffer_target_ok(&self, o: &GlObject, target: u32) -> bool {
        let initial = o.tag.get();
        let ok = initial == 0
            || initial == target
            || (self.version() == Some(wg::Version::WebGl2)
                && if initial == ELEMENT_ARRAY_BUFFER { matches!(target, 0x8F36 | 0x8F37) } else { target != ELEMENT_ARRAY_BUFFER });
        if !ok {
            self.synthesize(wg::consts::INVALID_OPERATION);
        }
        ok
    }

    fn new_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: Option<Kind>) -> Option<Gc<'s, GlObject>> {
        Some(Self::child(this, cx, kind?))
    }

    /// Значение `getParameter` для привязок, которые ведёт Blink; `None` — не привязка.
    fn binding_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pname: u32) -> Option<Option<Gc<'s, GlObject>>> {
        let es3 = this.version() == Some(wg::Version::WebGl2);
        let unit = this.tag.get();
        Some(match pname {
            0x8894 => this.binding(cx, wg::consts::ARRAY_BUFFER),            // ARRAY_BUFFER_BINDING
            0x8895 => Self::vertex_array_holder(this, cx).binding(cx, ELEMENT_ARRAY_BUFFER),
            PROGRAM_KEY => this.binding(cx, PROGRAM_KEY),                      // CURRENT_PROGRAM
            0x8CA6 => this.binding(cx, FRAMEBUFFER_KEY),                      // (DRAW_)FRAMEBUFFER_BINDING
            0x8CA7 => this.binding(cx, RENDERBUFFER_KEY),                     // RENDERBUFFER_BINDING
            0x8069 => this.binding(cx, texture_key(unit, 0x0DE1)),            // TEXTURE_BINDING_2D
            0x8514 => this.binding(cx, texture_key(unit, 0x8513)),            // TEXTURE_BINDING_CUBE_MAP
            VERTEX_ARRAY_KEY if es3 || this.gl(|g| g.is_extension_enabled("OES_vertex_array_object")) => this.binding(cx, VERTEX_ARRAY_KEY),
            0x8CAA if es3 => this.binding(cx, READ_FRAMEBUFFER_KEY),          // READ_FRAMEBUFFER_BINDING
            0x8F36 if es3 => this.binding(cx, 0x8F36),                         // COPY_READ_BUFFER_BINDING
            0x8F37 if es3 => this.binding(cx, 0x8F37),                         // COPY_WRITE_BUFFER_BINDING
            0x88ED if es3 => this.binding(cx, 0x88EB),                         // PIXEL_PACK_BUFFER_BINDING
            0x88EF if es3 => this.binding(cx, 0x88EC),                         // PIXEL_UNPACK_BUFFER_BINDING
            0x8C8F if es3 => this.binding(cx, 0x8C8E),                         // TRANSFORM_FEEDBACK_BUFFER_BINDING
            0x8A28 if es3 => this.binding(cx, 0x8A11),                         // UNIFORM_BUFFER_BINDING
            0x806A if es3 => this.binding(cx, texture_key(unit, 0x806F)),     // TEXTURE_BINDING_3D
            0x8C1D if es3 => this.binding(cx, texture_key(unit, 0x8C1A)),     // TEXTURE_BINDING_2D_ARRAY
            // Объектов выборок и обратной связи нет: привязать их нельзя — `null`.
            0x8919 | 0x8E25 if es3 => None,                                    // SAMPLER_BINDING, TRANSFORM_FEEDBACK_BINDING
            _ => return None,
        })
    }

    fn lost(&self) -> bool {
        self.gl(|g| g.is_context_lost())
    }

    fn drawing_buffer_size(&self) -> (i32, i32) {
        if self.lost() {
            return (0, 0);
        }
        self.gl(|g| {
            let (w, h) = g.drawing_buffer_size();
            (w as i32, h as i32)
        })
    }

    fn context_attributes(&self) -> Option<WebGLContextAttributes> {
        let Kind::Context { power, .. } = &self.kind else { return None };
        if self.lost() {
            return None;
        }
        let a = self.gl(|g| Some(g.context_attributes()))?;
        Some(WebGLContextAttributes {
            alpha: a.alpha,
            depth: a.depth,
            stencil: a.stencil,
            antialias: a.antialias,
            premultiplied_alpha: a.premultiplied_alpha,
            preserve_drawing_buffer: a.preserve_drawing_buffer,
            power_preference: *power,
            fail_if_major_performance_caveat: a.fail_if_major_performance_caveat,
            desynchronized: a.desynchronized,
            xr_compatible: a.xr_compatible,
        })
    }

    fn parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pname: u32) -> JsValue<'s> {
        if !this.lost()
            && let Some(o) = Self::binding_parameter(this, cx, pname)
        {
            return match o {
                Some(o) => untra_js::to_js(cx, o).into(),
                None => JsValue::null(cx),
            };
        }
        let v = this.gl(|g| Some(g.get_parameter(pname))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    /// Значение крейта в JS (как `WebGLAny` Blink).
    fn value<'s>(cx: &mut Scope<'s, '_>, v: wg::Value) -> JsValue<'s> {
        let bytes = |b: Vec<[u8; 4]>| b.concat();
        let typed = |cx: &mut Scope<'s, '_>, kind, b: Vec<u8>| {
            JsBuffer::new(cx, kind, b).map_or_else(|| JsValue::null(cx), Into::into)
        };
        match v {
            wg::Value::Null => JsValue::null(cx),
            wg::Value::Bool(b) => JsValue::boolean(cx, b),
            wg::Value::Int(i) => JsValue::number(cx, i as f64),
            wg::Value::Float(f) => JsValue::number(cx, f),
            wg::Value::Str(s) => JsValue::string(cx, &s),
            wg::Value::Ints(v) => typed(cx, BufferKind::Int32, bytes(v.iter().map(|x| x.to_le_bytes()).collect())),
            wg::Value::Floats(v) => typed(cx, BufferKind::Float32, bytes(v.iter().map(|x| x.to_le_bytes()).collect())),
            wg::Value::Uints(v) => typed(cx, BufferKind::Uint32, bytes(v.iter().map(|x| x.to_le_bytes()).collect())),
            wg::Value::Bools(v) => {
                let items: Vec<JsValue<'s>> = v.into_iter().map(|b| JsValue::boolean(cx, b)).collect();
                JsObject::array(cx, &items).into()
            }
        }
    }

    /// `getExtension(name)`: объект расширения (один на имя) или `null`.
    fn extension<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &str) -> Option<JsObject<'s>> {
        let list = this.gl(|g| g.supported_extensions())?;
        let found = list.iter().find(|e| e.eq_ignore_ascii_case(name))?;
        let &(ext, iface) = EXTENSIONS.iter().find(|(e, _)| e == found)?;
        match this.gl(|g| Some(g.get_extension(ext))) {
            Some(Ok(true)) => {}
            Some(Err(e)) => {
                eprintln!("untra: getExtension({ext}): {e}");
                return None;
            }
            _ => return None,
        }
        let n = this.extensions.len(cx);
        let existing = (0..n)
            .filter_map(|i| this.extensions.get(cx, i))
            .find(|o| matches!(o.kind, Kind::Extension(e, _) if e == ext));
        let o = match existing {
            Some(o) => o,
            None => {
                let o = Self::child(this, cx, Kind::Extension(ext, iface));
                this.extensions.push(cx, o);
                o
            }
        };
        Some(untra_js::to_js(cx, o))
    }

    fn precision_format<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: u32, precision: u32) -> Option<Gc<'s, GlObject>> {
        let p = this.gl(|g| g.shader_precision_format(shader, precision))?;
        Some(Self::child(this, cx, Kind::Precision(p)))
    }

    fn create_shader_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: u32) -> Option<Gc<'s, GlObject>> {
        let s = this.gl(|g| g.create_shader(kind))?;
        let o = Self::child(this, cx, Kind::Shader(s));
        o.tag.set(kind);
        Some(o)
    }

    fn create_program_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
        let p = this.gl(|g| g.create_program())?;
        Some(Self::child(this, cx, Kind::Program(p)))
    }

    fn create_buffer_object<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
        let b = this.gl(|g| g.create_buffer())?;
        Some(Self::child(this, cx, Kind::Buffer(b)))
    }

    /// `bufferData` с данными `data` (байты представления или `ArrayBuffer`).
    fn buffer_bytes(&self, target: u32, data: &[u8], usage: u32) {
        self.gl(|g| g.buffer_data(target, data, usage));
    }

    /// `readPixels(x, y, w, h, format, type, pixels)` (Blink `ReadPixelsHelper`): `null` —
    /// `INVALID_VALUE`, при привязанном `PIXEL_PACK_BUFFER` — `INVALID_OPERATION`; остальные проверки и чтение —
    /// `untra_webgl::Context::read_pixels`.
    #[allow(clippy::too_many_arguments)]
    fn read_pixels_into<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        format: u32,
        ty: u32,
        pixels: Option<JsBuffer<'s>>,
    ) {
        if self.lost() {
            return;
        }
        let Some(px) = pixels else {
            let bound = self.gl(|g| g.pixel_pack_buffer_bound());
            self.synthesize(if bound { wg::consts::INVALID_OPERATION } else { wg::consts::INVALID_VALUE });
            return;
        };
        let view = match px.kind() {
            BufferKind::Int8 => wg::ViewType::Int8,
            BufferKind::Uint8 => wg::ViewType::Uint8,
            BufferKind::Uint8Clamped => wg::ViewType::Uint8Clamped,
            BufferKind::Int16 => wg::ViewType::Int16,
            BufferKind::Uint16 => wg::ViewType::Uint16,
            BufferKind::Int32 => wg::ViewType::Int32,
            BufferKind::Uint32 => wg::ViewType::Uint32,
            BufferKind::Float32 => wg::ViewType::Float32,
            _ => wg::ViewType::Other,
        };
        let mut bytes = px.to_vec(cx);
        self.gl(|g| g.read_pixels(x, y, w, h, format, ty, view, &mut bytes));
        px.write(cx, &bytes);
    }

    /// Blink `BufferDataImpl` до GL: цель (`ValidateBufferDataTarget` — привязанный буфер, иначе
    /// `INVALID_OPERATION`; неверная цель — `INVALID_ENUM`), `usage` (`ValidateBufferDataUsage`),
    /// размер (`ValidateValueFitNonNegInt32`, `ValidateBufferDataBufferSize`).
    fn buffer_data_ok<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, size: i64, usage: u32) -> bool {
        if this.lost() {
            return false;
        }
        let es3 = this.version() == Some(wg::Version::WebGl2);
        if GlObject::bound_buffer(this, cx, target).is_none() {
            return false;
        }
        // STREAM/STATIC/DYNAMIC_DRAW; WebGL2 — ещё *_READ и *_COPY.
        let usage_ok = matches!(usage, 0x88E0 | 0x88E4 | 0x88E8) || (es3 && matches!(usage, 0x88E1 | 0x88E2 | 0x88E5 | 0x88E6 | 0x88E9 | 0x88EA));
        if !usage_ok {
            this.synthesize(wg::consts::INVALID_ENUM);
            return false;
        }
        this.gl(|g| g.fit_buffer_size(size)).is_some()
    }
}

/// Члены `WebGLRenderingContextBase`, общие для `WebGLRenderingContext` и `WebGL2RenderingContext`.
macro_rules! context_base {
    () => {
        fn drawing_buffer_width<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
            this.drawing_buffer_size().0
        }
        fn drawing_buffer_height<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
            this.drawing_buffer_size().1
        }
        fn get_context_attributes<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Option<WebGLContextAttributes> {
            this.context_attributes()
        }
        fn is_context_lost<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> bool {
            this.lost()
        }
        fn get_error<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> u32 {
            this.gl(|g| g.get_error())
        }
        fn get_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pname: u32) -> JsValue<'s> {
            GlObject::parameter(this, cx, pname)
        }
        fn get_extension<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<JsObject<'s>> {
            GlObject::extension(this, cx, &name)
        }
        fn get_supported_extensions<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Option<Vec<String>> {
            this.gl(|g| g.supported_extensions())
        }
        fn get_shader_precision_format<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            shadertype: u32,
            precisiontype: u32,
        ) -> Option<Gc<'s, GlObject>> {
            GlObject::precision_format(this, cx, shadertype, precisiontype)
        }
        fn create_shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, ty: u32) -> Option<Gc<'s, GlObject>> {
            GlObject::create_shader_object(this, cx, ty)
        }
        fn shader_source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>, string: String) {
            if let Some(s) = GlObject::shader(this, cx, shader) {
                this.gl(|g| g.shader_source(s, &string));
            }
        }
        fn compile_shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>) {
            if let Some(s) = GlObject::shader(this, cx, shader) {
                this.gl(|g| g.compile_shader(s));
            }
        }
        fn get_shader_info_log<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>) -> Option<String> {
            let s = GlObject::shader(this, cx, shader)?;
            if this.lost() {
                return None;
            }
            Some(this.gl(|g| g.shader_info_log(s)))
        }
        fn create_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
            GlObject::create_program_object(this, cx)
        }
        fn attach_shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, shader: Gc<'s, GlObject>) {
            GlObject::attach_shader_to(this, cx, program, shader, true);
        }
        fn bind_attrib_location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, index: u32, name: String) {
            if let Some(p) = GlObject::program(this, cx, program) {
                this.gl(|g| g.bind_attrib_location(p, index, &name));
            }
        }
        fn link_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>) {
            if let Some(p) = GlObject::program(this, cx, program) {
                this.gl(|g| g.link_program(p));
                // Blink `WebGLProgram::IncreaseLinkCount`: прежние места uniform недействительны.
                program.tag.set(program.tag.get().wrapping_add(1));
            }
        }
        fn get_program_info_log<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>) -> Option<String> {
            let p = GlObject::program(this, cx, program)?;
            if this.lost() {
                return None;
            }
            Some(this.gl(|g| g.program_info_log(p)))
        }
        fn use_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Option<Gc<'s, GlObject>>) {
            GlObject::set_program(this, cx, program);
        }
        fn create_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
            GlObject::create_buffer_object(this, cx)
        }
        fn bind_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, buffer: Option<Gc<'s, GlObject>>) {
            let Some(buffer) = GlObject::bindable(this, cx, buffer) else { return };
            let name = match buffer {
                None => None,
                Some(o) => match GlObject::buffer(this, cx, o) {
                    Some(b) => Some(b),
                    None => {
                        this.synthesize(wg::consts::INVALID_OPERATION);
                        return;
                    }
                },
            };
            if !this.gl(|g| g.valid_buffer_target(target)) || buffer.is_some_and(|o| !this.buffer_target_ok(&o, target)) {
                return;
            }
            if let Some(o) = buffer
                && o.tag.get() == 0
            {
                o.tag.set(target);
            }
            this.gl(|g| g.bind_buffer(target, name));
            if target == ELEMENT_ARRAY_BUFFER {
                GlObject::hold_buffer(this, cx, target, buffer);
            } else {
                this.set_binding(cx, target, buffer);
            }
        }
        /// `bufferData(target, size, usage)`: нули длины `size`.
        fn buffer_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, size: i64, usage: u32) {
            if GlObject::buffer_data_ok(this, cx, target, size, usage) {
                this.buffer_bytes(target, &vec![0; size as usize], usage);
            }
        }
        fn buffer_data_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, data: JsBuffer<'s>, usage: u32) {
            let bytes = data.to_vec(cx);
            if GlObject::buffer_data_ok(this, cx, target, bytes.len() as i64, usage) {
                this.buffer_bytes(target, &bytes, usage);
            }
        }
        /// `bufferData(target, ArrayBuffer?, usage)`; `null` — `INVALID_VALUE` (Blink).
        fn buffer_data_3<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, data: Option<JsBuffer<'s>>, usage: u32) {
            if this.lost() {
                return;
            }
            let Some(d) = data else {
                this.synthesize(wg::consts::INVALID_VALUE);
                return;
            };
            let bytes = d.to_vec(cx);
            if GlObject::buffer_data_ok(this, cx, target, bytes.len() as i64, usage) {
                this.buffer_bytes(target, &bytes, usage);
            }
        }
        fn enable_vertex_attrib_array<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, index: u32) {
            this.gl(|g| g.enable_vertex_attrib_array(index));
        }
        #[allow(clippy::too_many_arguments)]
        fn vertex_attrib_pointer<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            index: u32,
            size: i32,
            ty: u32,
            normalized: bool,
            stride: i32,
            offset: i64,
        ) {
            GlObject::attrib_pointer(this, cx, index, (size, ty, normalized, stride), offset);
        }
        fn viewport<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, x: i32, y: i32, width: i32, height: i32) {
            this.gl(|g| g.viewport(x, y, width, height));
        }
        fn clear_color<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, r: f32, g: f32, b: f32, a: f32) {
            this.gl(|c| c.clear_color(r, g, b, a));
        }
        fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mask: u32) {
            GlObject::note_depth_stencil(this, cx);
            this.gl(|g| g.clear(mask));
            GlObject::drew(this, cx);
        }
        fn draw_arrays<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, first: i32, count: i32) {
            GlObject::note_depth_stencil(this, cx);
            this.gl(|g| g.draw_arrays(mode, first, count));
            GlObject::drew(this, cx);
        }
        #[allow(clippy::too_many_arguments)]
        fn read_pixels<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            format: u32,
            ty: u32,
            pixels: Option<JsBuffer<'s>>,
        ) {
            GlObject::note_depth_stencil(this, cx);
            this.read_pixels_into(cx, x, y, width, height, format, ty, pixels);
        }
        fn finish<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) {
            this.gl(|g| g.finish());
            this.mark_flushed();
        }
        fn flush<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) {
            this.gl(|g| g.flush());
            this.mark_flushed();
        }
        fn canvas<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> HTMLCanvasElementOrOffscreenCanvas<'s, Dom> {
            HTMLCanvasElementOrOffscreenCanvas::HTMLCanvasElement(this.canvas.get(cx).expect("холст контекста WebGL"))
        }

        // ---- состояние ----
        fn enable<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, cap: u32) {
            this.gl(|g| g.set_enabled(cap, true));
        }
        fn disable<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, cap: u32) {
            this.gl(|g| g.set_enabled(cap, false));
        }
        fn is_enabled<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, cap: u32) -> bool {
            this.gl(|g| g.is_enabled(cap))
        }
        fn blend_func<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: u32, d: u32) {
            this.gl(|g| g.blend_func(s, d, s, d));
        }
        fn blend_func_separate<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, sr: u32, dr: u32, sa: u32, da: u32) {
            this.gl(|g| g.blend_func(sr, dr, sa, da));
        }
        fn blend_equation<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, m: u32) {
            this.gl(|g| g.blend_equation(m, m));
        }
        fn blend_equation_separate<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, rgb: u32, a: u32) {
            this.gl(|g| g.blend_equation(rgb, a));
        }
        fn blend_color<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, r: f32, g: f32, b: f32, a: f32) {
            this.gl(|c| c.blend_color(r, g, b, a));
        }
        fn color_mask<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, r: bool, g: bool, b: bool, a: bool) {
            this.gl(|c| c.color_mask(r, g, b, a));
        }
        fn depth_func<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, f: u32) {
            this.gl(|g| g.depth_func(f));
        }
        fn depth_mask<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, on: bool) {
            this.gl(|g| g.depth_mask(on));
        }
        fn depth_range<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, n: f32, f: f32) {
            this.gl(|g| g.depth_range(n, f));
        }
        fn clear_depth<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, d: f32) {
            this.gl(|g| g.clear_depth(d));
        }
        fn clear_stencil<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: i32) {
            this.gl(|g| g.clear_stencil(v));
        }
        fn stencil_func<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, f: u32, r: i32, m: u32) {
            this.gl(|g| g.stencil_func(0x0408, f, r, m));
        }
        fn stencil_func_separate<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, face: u32, f: u32, r: i32, m: u32) {
            this.gl(|g| g.stencil_func(face, f, r, m));
        }
        fn stencil_op<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, a: u32, b: u32, c: u32) {
            this.gl(|g| g.stencil_op(0x0408, a, b, c));
        }
        fn stencil_op_separate<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, face: u32, a: u32, b: u32, c: u32) {
            this.gl(|g| g.stencil_op(face, a, b, c));
        }
        fn stencil_mask<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, m: u32) {
            this.gl(|g| g.stencil_mask(0x0408, m));
        }
        fn stencil_mask_separate<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, face: u32, m: u32) {
            this.gl(|g| g.stencil_mask(face, m));
        }
        fn cull_face<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, m: u32) {
            this.gl(|g| g.cull_face(m));
        }
        fn front_face<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, m: u32) {
            this.gl(|g| g.front_face(m));
        }
        fn line_width<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, w: f32) {
            this.gl(|g| g.line_width(w));
        }
        fn polygon_offset<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, f: f32, u: f32) {
            this.gl(|g| g.polygon_offset(f, u));
        }
        fn sample_coverage<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: f32, inv: bool) {
            this.gl(|g| g.sample_coverage(v, inv));
        }
        fn hint<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, t: u32, m: u32) {
            this.gl(|g| g.hint(t, m));
        }
        fn scissor<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, x: i32, y: i32, w: i32, h: i32) {
            this.gl(|g| g.scissor(x, y, w, h));
        }
        fn pixel_storei<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, p: u32, v: i32) {
            this.gl(|g| g.pixel_store(p, v));
        }
        fn disable_vertex_attrib_array<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32) {
            this.gl(|g| g.disable_vertex_attrib_array(i));
        }
        fn draw_elements<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, count: i32, ty: u32, offset: i64) {
            GlObject::note_depth_stencil(this, cx);
            this.gl(|g| g.draw_elements(mode, count, ty, offset));
            GlObject::drew(this, cx);
        }

        // ---- шейдеры и программы ----
        fn get_shader_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>, pname: u32) -> JsValue<'s> {
            let Some(s) = GlObject::shader(this, cx, shader) else { return JsValue::null(cx) };
            if pname == DELETE_STATUS {
                return JsValue::boolean(cx, shader.marked.get());
            }
            let v = this.gl(|g| Some(g.shader_parameter(s, pname))).unwrap_or(wg::Value::Null);
            GlObject::value(cx, v)
        }
        fn get_program_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, pname: u32) -> JsValue<'s> {
            let Some(p) = GlObject::program(this, cx, program) else { return JsValue::null(cx) };
            if pname == DELETE_STATUS {
                return JsValue::boolean(cx, program.marked.get());
            }
            let v = this.gl(|g| Some(g.program_parameter(p, pname))).unwrap_or(wg::Value::Null);
            GlObject::value(cx, v)
        }
        fn get_uniform_location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, name: String) -> Option<Gc<'s, GlObject>> {
            let p = GlObject::program(this, cx, program)?;
            let l = this.gl(|g| g.uniform_location(p, &name))?;
            let o = GlObject::child(this, cx, Kind::UniformLocation(l, program.tag.get()));
            o.set_binding(cx, PROGRAM_KEY, Some(program));
            Some(o)
        }
        fn get_attrib_location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, name: String) -> i32 {
            match GlObject::program(this, cx, program) {
                Some(p) => this.gl(|g| g.attrib_location(p, &name)),
                None => -1,
            }
        }
        fn get_active_uniform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, index: u32) -> Option<Gc<'s, GlObject>> {
            let p = GlObject::program(this, cx, program)?;
            let info = this.gl(|g| g.active_info(true, p, index)).map(|(s, t, n)| Kind::ActiveInfo(s, t, n));
            GlObject::new_child(this, cx, info)
        }
        fn get_active_attrib<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, index: u32) -> Option<Gc<'s, GlObject>> {
            let p = GlObject::program(this, cx, program)?;
            let info = this.gl(|g| g.active_info(false, p, index)).map(|(s, t, n)| Kind::ActiveInfo(s, t, n));
            GlObject::new_child(this, cx, info)
        }
        fn validate_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>) {
            if let Some(p) = GlObject::program(this, cx, program) {
                this.gl(|g| g.validate_program(p));
            }
        }
        fn detach_shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, shader: Gc<'s, GlObject>) {
            GlObject::attach_shader_to(this, cx, program, shader, false);
        }
        fn delete_shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) {
            GlObject::delete_object(this, cx, o);
        }
        /// `deleteProgram`: текущая программа остаётся текущей, её удаление отложено.
        fn delete_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) {
            GlObject::delete_object(this, cx, o);
        }
        /// `deleteBuffer` (`RemoveBoundBuffer`): привязки контекста и текущего массива вершин сняты; у
        /// других массивов вершин буфер остаётся.
        fn delete_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) {
            if let Some(o) = GlObject::delete_object(this, cx, o) {
                GlObject::forget_buffer(this, cx, o);
            }
        }
        fn is_shader<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
            GlObject::is_live_object(this, cx, o)
        }
        fn is_program<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
            GlObject::is_live_object(this, cx, o)
        }
        fn is_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
            GlObject::is_bound_object(this, cx, o)
        }
        fn is_texture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
            GlObject::is_bound_object(this, cx, o)
        }
        fn is_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
            GlObject::is_bound_object(this, cx, o)
        }
        fn is_renderbuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) -> bool {
            GlObject::is_bound_object(this, cx, o)
        }

        // ---- uniform ----
        fn uniform1f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: f32) {
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(1), false, &[x]);
        }
        fn uniform2f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: f32, y: f32) {
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(2), false, &[x, y]);
        }
        fn uniform3f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: f32, y: f32, z: f32) {
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(3), false, &[x, y, z]);
        }
        fn uniform4f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: f32, y: f32, z: f32, w: f32) {
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(4), false, &[x, y, z, w]);
        }
        fn uniform1i<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: i32) {
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(1), &[x]);
        }
        fn uniform2i<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: i32, y: i32) {
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(2), &[x, y]);
        }
        fn uniform3i<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: i32, y: i32, z: i32) {
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(3), &[x, y, z]);
        }
        fn uniform4i<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: i32, y: i32, z: i32, w: i32) {
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(4), &[x, y, z, w]);
        }
        fn uniform1fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(1), false, &v);
        }
        fn uniform2fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(2), false, &v);
        }
        fn uniform3fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(3), false, &v);
        }
        fn uniform4fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::F(4), false, &v);
        }
        fn uniform1iv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>) {
            let v = GlObject::ints(cx, v);
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(1), &v);
        }
        fn uniform2iv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>) {
            let v = GlObject::ints(cx, v);
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(2), &v);
        }
        fn uniform3iv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>) {
            let v = GlObject::ints(cx, v);
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(3), &v);
        }
        fn uniform4iv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>) {
            let v = GlObject::ints(cx, v);
            GlObject::uniform_i(this, cx, l, wg::UniformKind::I(4), &v);
        }
        fn uniform_matrix2fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::Matrix(2), t, &v);
        }
        fn uniform_matrix3fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::Matrix(3), t, &v);
        }
        fn uniform_matrix4fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            GlObject::uniform_f(this, cx, l, wg::UniformKind::Matrix(4), t, &v);
        }

        // ---- текстуры ----
        fn create_texture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
            let t = this.gl(|g| g.create_texture()).map(Kind::Texture);
            GlObject::new_child(this, cx, t)
        }
        /// `bindTexture`: текстура уже привязана к другой цели — `INVALID_OPERATION`
        /// (`WebGLTexture::GetTarget`), это раньше проверки самой цели.
        fn bind_texture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, t: Option<Gc<'s, GlObject>>) {
            let Some(t) = GlObject::bindable(this, cx, t) else { return };
            let name = match t {
                Some(o) => match o.kind {
                    Kind::Texture(n) if o.tag.get() == 0 || o.tag.get() == target => Some(n),
                    _ => {
                        this.synthesize(wg::consts::INVALID_OPERATION);
                        return;
                    }
                },
                None => None,
            };
            if !this.gl(|g| g.valid_texture_target(target)) {
                return;
            }
            this.gl(|g| g.bind_texture(target, name));
            if let Some(o) = t {
                o.tag.set(target);
            }
            this.set_binding(cx, texture_key(this.tag.get(), target), t);
        }
        fn active_texture<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, unit: u32) {
            if this.gl(|g| g.active_texture(unit)) {
                this.tag.set(unit - 0x84C0);
            }
        }
        fn tex_parameteri<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, p: u32, v: i32) {
            if this.gl(|g| g.valid_texture_target(target)) {
                this.gl(|g| g.tex_parameter_i(target, p, v));
            }
        }
        fn tex_parameterf<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, p: u32, v: f32) {
            if this.gl(|g| g.valid_texture_target(target)) {
                this.gl(|g| g.tex_parameter_f(target, p, v));
            }
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image2_d<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            target: u32,
            level: i32,
            internal: i32,
            w: i32,
            h: i32,
            border: i32,
            format: u32,
            ty: u32,
            pixels: Option<JsBuffer<'s>>,
        ) {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border, format, ty, volume: None }.view(this, cx, pixels, 0);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            target: u32,
            level: i32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            format: u32,
            ty: u32,
            pixels: Option<JsBuffer<'s>>,
        ) {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.view(this, cx, pixels, 0);
        }
        fn tex_image2_d_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, src: Gc<'s, crate::canvas::ImageData>) {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.image_data(this, cx, src);
        }
        fn tex_image2_d_3<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.image(this, cx, src)
        }
        fn tex_image2_d_4<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Element(src))
        }
        fn tex_image2_d_6<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, _: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.video(this);
            Ok(())
        }
        fn tex_image2_d_7<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, src: Gc<'s, crate::bitmap::ImageBitmap>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.bitmap(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, src: Gc<'s, crate::canvas::ImageData>) {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.image_data(this, cx, src);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_3<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.image(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_4<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Element(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_6<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, _: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.video(this);
            Ok(())
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_7<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, src: Gc<'s, crate::bitmap::ImageBitmap>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.bitmap(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image2_d_5<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, src: Gc<'s, crate::offscreen_canvas::OffscreenCanvas>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Offscreen(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image2_d_8<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, format: u32, ty: u32, _: JsObject<'s>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: None, border: 0, format, ty, volume: None }.video_frame(this, cx);
            Ok(())
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_5<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, src: Gc<'s, crate::offscreen_canvas::OffscreenCanvas>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Offscreen(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image2_d_8<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, format: u32, ty: u32, _: JsObject<'s>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: None, border: 0, format, ty, volume: None }.video_frame(this, cx);
            Ok(())
        }
        fn generate_mipmap<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32) {
            if this.gl(|g| g.valid_texture_target(target)) {
                this.gl(|g| g.generate_mipmap(target));
            }
        }
        fn delete_texture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) {
            if let Some(o) = GlObject::delete_object(this, cx, o) {
                GlObject::forget_image(this, cx, o);
            }
        }

        // ---- буферы кадра и рендербуферы ----
        fn create_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
            let f = this.gl(|g| g.create_framebuffer()).map(Kind::Framebuffer);
            GlObject::new_child(this, cx, f)
        }
        fn bind_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, f: Option<Gc<'s, GlObject>>) {
            let Some(f) = GlObject::bindable(this, cx, f) else { return };
            if !this.gl(|g| g.valid_framebuffer_target(target)) {
                return;
            }
            let name = match f.as_ref().map(|o| &o.kind) {
                Some(Kind::Framebuffer(n)) => Some(*n),
                Some(_) => {
                    this.synthesize(wg::consts::INVALID_OPERATION);
                    return;
                }
                None => None,
            };
            this.gl(|g| g.bind_framebuffer(target, name));
            f.inspect(|o| o.tag.set(1));
            if target != READ_FRAMEBUFFER_KEY {
                this.set_binding(cx, FRAMEBUFFER_KEY, f);
            }
            if target != 0x8CA9 {
                this.set_binding(cx, READ_FRAMEBUFFER_KEY, f);
            }
        }
        fn framebuffer_texture2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, att: u32, tt: u32, t: Option<Gc<'s, GlObject>>, level: i32) {
            GlObject::attach_texture(this, cx, (target, att, tt), t, level);
        }
        fn framebuffer_renderbuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, att: u32, rt: u32, r: Option<Gc<'s, GlObject>>) {
            GlObject::attach_renderbuffer(this, cx, (target, att, rt), r);
        }
        fn check_framebuffer_status<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32) -> u32 {
            this.gl(|g| g.check_framebuffer_status(target))
        }
        fn delete_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) {
            if let Some(o) = GlObject::delete_object(this, cx, o) {
                this.unbind_everywhere(cx, o);
            }
        }
        fn create_renderbuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
            let r = this.gl(|g| g.create_renderbuffer()).map(Kind::Renderbuffer);
            GlObject::new_child(this, cx, r)
        }
        /// `bindRenderbuffer`: цель — только `RENDERBUFFER` (`INVALID_ENUM`).
        fn bind_renderbuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, r: Option<Gc<'s, GlObject>>) {
            let Some(r) = GlObject::bindable(this, cx, r) else { return };
            if target != RENDERBUFFER_KEY {
                this.synthesize(wg::consts::INVALID_ENUM);
                return;
            }
            let name = match r.as_ref().map(|o| &o.kind) {
                Some(Kind::Renderbuffer(n)) => Some(*n),
                Some(_) => {
                    this.synthesize(wg::consts::INVALID_OPERATION);
                    return;
                }
                None => None,
            };
            this.gl(|g| g.bind_renderbuffer(name));
            r.inspect(|o| o.tag.set(1));
            this.set_binding(cx, RENDERBUFFER_KEY, r);
        }
        /// `renderbufferStorage`: цель — `RENDERBUFFER` (`INVALID_ENUM`), без привязанного —
        /// `INVALID_OPERATION`.
        fn renderbuffer_storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, internal: u32, w: i32, h: i32) {
            if this.lost() {
                return;
            }
            if target != RENDERBUFFER_KEY {
                this.synthesize(wg::consts::INVALID_ENUM);
                return;
            }
            if this.binding(cx, RENDERBUFFER_KEY).is_none() {
                this.synthesize(wg::consts::INVALID_OPERATION);
                return;
            }
            this.gl(|g| g.renderbuffer_storage(target, internal, w, h));
        }
        fn delete_renderbuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Option<Gc<'s, GlObject>>) {
            if let Some(o) = GlObject::delete_object(this, cx, o) {
                GlObject::forget_image(this, cx, o);
            }
        }

        // ---- запросы объектов ----
        fn buffer_sub_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, offset: i64, data: JsBuffer<'s>) {
            GlObject::sub_data(this, cx, target, offset, data);
        }
        fn get_buffer_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, pname: u32) -> JsValue<'s> {
            GlObject::buffer_parameter(this, cx, target, pname)
        }
        fn get_renderbuffer_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, pname: u32) -> JsValue<'s> {
            GlObject::renderbuffer_parameter(this, cx, target, pname)
        }
        fn get_framebuffer_attachment_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, attachment: u32, pname: u32) -> JsValue<'s> {
            GlObject::attachment_parameter(this, cx, target, attachment, pname)
        }
        fn get_tex_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, pname: u32) -> JsValue<'s> {
            GlObject::tex_parameter(this, cx, target, pname)
        }
        fn get_shader_source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>) -> Option<String> {
            GlObject::shader_source_text(this, cx, shader)
        }
        fn get_attached_shaders<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>) -> Option<Vec<untra_js::AnyGc<'s>>> {
            GlObject::attached_shaders(this, cx, program)
        }
        fn get_uniform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, location: Gc<'s, GlObject>) -> JsValue<'s> {
            GlObject::uniform_value(this, cx, program, location)
        }
        fn get_vertex_attrib<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32, pname: u32) -> JsValue<'s> {
            GlObject::vertex_attrib(this, cx, index, pname)
        }
        fn get_vertex_attrib_offset<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, index: u32, pname: u32) -> i64 {
            this.gl(|g| g.vertex_attrib_offset(index, pname))
        }
        fn vertex_attrib1f<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32, x: f32) {
            this.attrib_values(i, 1, &[x]);
        }
        fn vertex_attrib2f<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32, x: f32, y: f32) {
            this.attrib_values(i, 2, &[x, y]);
        }
        fn vertex_attrib3f<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32, x: f32, y: f32, z: f32) {
            this.attrib_values(i, 3, &[x, y, z]);
        }
        fn vertex_attrib4f<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32, x: f32, y: f32, z: f32, w: f32) {
            this.attrib_values(i, 4, &[x, y, z, w]);
        }
        fn vertex_attrib1fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: u32, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            this.attrib_values(i, 1, &v);
        }
        fn vertex_attrib2fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: u32, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            this.attrib_values(i, 2, &v);
        }
        fn vertex_attrib3fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: u32, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            this.attrib_values(i, 3, &v);
        }
        fn vertex_attrib4fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: u32, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>) {
            let v = GlObject::floats(cx, v);
            this.attrib_values(i, 4, &v);
        }
        fn drawing_buffer_color_space<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> PredefinedColorSpace {
            this.spaces()[0]
        }
        fn set_drawing_buffer_color_space<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, value: PredefinedColorSpace) -> Fallible<()> {
            this.set_space(0, value)
        }
        fn unpack_color_space<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> PredefinedColorSpace {
            this.spaces()[1]
        }
        fn set_unpack_color_space<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, value: PredefinedColorSpace) -> Fallible<()> {
            this.set_space(1, value)
        }
        fn drawing_buffer_format<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> u32 {
            this.gl(|g| g.drawing_buffer_format())
        }
        fn drawing_buffer_storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sizedformat: u32, width: i32, height: i32) {
            let was_lost = this.lost();
            this.gl(|g| g.drawing_buffer_storage(sizedformat, width, height));
            if !was_lost && this.lost() {
                GlObject::post_context_lost(this, cx);
            }
            GlObject::drew(this, cx);
        }
        #[allow(clippy::too_many_arguments)]
        fn copy_tex_image2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internalformat: u32, x: i32, y: i32, width: i32, height: i32, border: i32) {
            if !this.lost() && tex::texture_bound(this, cx, target) {
                GlObject::note_depth_stencil(this, cx);
                this.gl(|g| g.copy_tex_image_2d(target, level, internalformat, x, y, width, height, border));
            }
        }
        #[allow(clippy::too_many_arguments)]
        fn copy_tex_sub_image2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, xoffset: i32, yoffset: i32, x: i32, y: i32, width: i32, height: i32) {
            if !this.lost() && tex::texture_bound(this, cx, target) {
                GlObject::note_depth_stencil(this, cx);
                this.gl(|g| g.copy_tex_sub_image_2d(target, level, (xoffset, yoffset), x, y, width, height));
            }
        }
    };
}

impl GlObject {
    /// Массив вершин: создать (`oes` — объект расширения).
    fn create_vao<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, oes: bool) -> Option<Gc<'s, GlObject>> {
        let v = this.gl(|g| g.create_vertex_array()).map(|v| Kind::VertexArray(v, oes));
        GlObject::new_child(this, cx, v)
    }

    fn bind_vao<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) {
        let Some(v) = GlObject::bindable(this, cx, v) else { return };
        let name = match v.as_ref().map(|o| &o.kind) {
            Some(Kind::VertexArray(n, _)) => Some(*n),
            Some(_) => {
                this.synthesize(wg::consts::INVALID_OPERATION);
                return;
            }
            None => None,
        };
        this.gl(|g| g.bind_vertex_array(name));
        v.inspect(|o| o.tag.set(1));
        this.set_binding(cx, VERTEX_ARRAY_KEY, v);
    }

    /// Удаление массива вершин: привязанный — привязка к массиву по умолчанию.
    fn delete_vao<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) {
        if let Some(o) = GlObject::delete_object(this, cx, v)
            && this.binding(cx, VERTEX_ARRAY_KEY).is_some_and(|b| Gc::ptr_eq(b, o))
        {
            this.set_binding(cx, VERTEX_ARRAY_KEY, None);
        }
    }

    /// WebGL2 `uniform*v(…, srcOffset, srcLength)`.
    fn uniform_fv2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, kind: wg::UniformKind, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, (o, n): (u32, u32)) {
        let v = GlObject::floats(cx, v);
        if let Some((l, v)) = GlObject::uniform_slice(this, cx, l, v, (o, n)) {
            this.gl(|g| g.uniform_f(kind, l, t, &v));
        }
    }

    fn uniform_iv2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, kind: wg::UniformKind, v: Int32ArrayOrSequenceLong<'s>, (o, n): (u32, u32)) {
        let v = GlObject::ints(cx, v);
        if let Some((l, v)) = GlObject::uniform_slice(this, cx, l, v, (o, n)) {
            this.gl(|g| g.uniform_i(kind, l, &v));
        }
    }
}

impl untra_bindings::WebGLRenderingContextMethods<Dom> for GlObject {
    context_base!();
    #[allow(clippy::too_many_arguments)]
    fn compressed_tex_image2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internalformat: u32, width: i32, height: i32, border: i32, data: JsBuffer<'s>) {
        if !this.lost() && tex::texture_bound(this, cx, target) {
            let data = data.to_vec(cx);
            this.gl(|g| g.compressed_tex_image_2d(target, level, internalformat, width, height, border, &data));
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn compressed_tex_sub_image2_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, xoffset: i32, yoffset: i32, width: i32, height: i32, format: u32, data: JsBuffer<'s>) {
        if !this.lost() && tex::texture_bound(this, cx, target) {
            let data = data.to_vec(cx);
            this.gl(|g| g.compressed_tex_sub_image_2d(target, level, xoffset, yoffset, width, height, format, &data));
        }
    }
}

impl untra_bindings::WebGL2RenderingContextMethods<Dom> for GlObject {
    context_base!();
    gl2_draw!();
    gl2_buffers!();
    gl2_framebuffer!();
    gl2_textures!();
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_13<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, src: Gc<'s, crate::offscreen_canvas::OffscreenCanvas>) -> Fallible<()> {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Offscreen(src))
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_15<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, _: JsObject<'s>) -> Fallible<()> {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.video_frame(this, cx);
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_13<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, src: Gc<'s, crate::offscreen_canvas::OffscreenCanvas>) -> Fallible<()> {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Offscreen(src))
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_15<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, _: JsObject<'s>) -> Fallible<()> {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.video_frame(this, cx);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_9<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, border: i32, format: u32, ty: u32, offset: i64) {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border, format, ty, volume: None }.unpack_buffer(this, cx, offset);
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_10<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, src: Gc<'s, crate::canvas::ImageData>) {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.image_data(this, cx, src);
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_11<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.image(this, cx, src)
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_12<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Element(src))
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_14<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, _: Gc<'s, Node>) -> Fallible<()> {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.video(this);
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_16<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, _: i32, format: u32, ty: u32, src: Gc<'s, crate::bitmap::ImageBitmap>) -> Fallible<()> {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: None }.bitmap(this, cx, src)
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_image2_d_17<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, border: i32, format: u32, ty: u32, data: JsBuffer<'s>, offset: i64) {
        tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border, format, ty, volume: None }.view(this, cx, Some(data), offset);
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_9<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, offset: i64) {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.unpack_buffer(this, cx, offset);
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_10<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, src: Gc<'s, crate::canvas::ImageData>) {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.image_data(this, cx, src);
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_11<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.image(this, cx, src)
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_12<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.canvas(this, cx, tex::CanvasSource::Element(src))
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_14<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, _: Gc<'s, Node>) -> Fallible<()> {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.video(this);
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_16<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, src: Gc<'s, crate::bitmap::ImageBitmap>) -> Fallible<()> {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.bitmap(this, cx, src)
    }
    #[allow(clippy::too_many_arguments)]
    fn tex_sub_image2_d_17<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, data: JsBuffer<'s>, offset: i64) {
        tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: None }.view(this, cx, Some(data), offset);
    }

    fn create_vertex_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
        GlObject::create_vao(this, cx, false)
    }
    fn bind_vertex_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) {
        GlObject::bind_vao(this, cx, v);
    }
    fn delete_vertex_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) {
        GlObject::delete_vao(this, cx, v);
    }
    fn is_vertex_array<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) -> bool {
        GlObject::is_bound_object(this, cx, v)
    }
    fn uniform1fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::F(1), false, v, (o, n));
    }
    fn uniform2fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::F(2), false, v, (o, n));
    }
    fn uniform3fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::F(3), false, v, (o, n));
    }
    fn uniform4fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::F(4), false, v, (o, n));
    }
    fn uniform1iv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>, o: u32, n: u32) {
        GlObject::uniform_iv2(this, cx, l, wg::UniformKind::I(1), v, (o, n));
    }
    fn uniform2iv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>, o: u32, n: u32) {
        GlObject::uniform_iv2(this, cx, l, wg::UniformKind::I(2), v, (o, n));
    }
    fn uniform3iv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>, o: u32, n: u32) {
        GlObject::uniform_iv2(this, cx, l, wg::UniformKind::I(3), v, (o, n));
    }
    fn uniform4iv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Int32ArrayOrSequenceLong<'s>, o: u32, n: u32) {
        GlObject::uniform_iv2(this, cx, l, wg::UniformKind::I(4), v, (o, n));
    }
    fn uniform_matrix2fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Matrix(2), t, v, (o, n));
    }
    fn uniform_matrix3fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Matrix(3), t, v, (o, n));
    }
    fn uniform_matrix4fv_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
        GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Matrix(4), t, v, (o, n));
    }

    /// `bufferData(target, srcData, usage, srcOffset, length)`: вне `srcData` — `INVALID_VALUE`
    /// (`ValidateSubSourceAndGetData`), затем проверки `BufferDataImpl`.
    fn buffer_data_4<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, data: JsBuffer<'s>, usage: u32, src_offset: i64, length: u32) {
        if this.lost() {
            return;
        }
        let size = data.kind().element_size();
        let bytes = data.to_vec(cx);
        let Some(range) = query::source_range(bytes.len(), size, src_offset, length) else {
            this.synthesize(wg::consts::INVALID_VALUE);
            return;
        };
        if GlObject::buffer_data_ok(this, cx, target, range.len() as i64, usage) {
            this.buffer_bytes(target, &bytes[range], usage);
        }
    }

    fn buffer_sub_data_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, offset: i64, data: JsBuffer<'s>, src_offset: i64, length: u32) {
        GlObject::sub_data_range(this, cx, target, offset, data, (src_offset, length));
    }

    /// `readPixels(…, dstData, dstOffset)` (WebGL2): запись с элемента `dstOffset`.
    #[allow(clippy::too_many_arguments)]
    fn read_pixels_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        dst_data: JsBuffer<'s>,
        dst_offset: i64,
    ) {
        if this.lost() {
            return;
        }
        if this.gl(|g| g.pixel_pack_buffer_bound()) {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        let len = dst_data.byte_length(cx);
        let size = dst_data.kind().element_size();
        // Смещение за концом приёмника — `INVALID_VALUE` (Blink `ReadPixelsHelper`).
        let Some(o) = usize::try_from(dst_offset).ok().and_then(|o| o.checked_mul(size)).filter(|&o| o <= len) else {
            this.synthesize(wg::consts::INVALID_VALUE);
            return;
        };
        let Some(buffer) = dst_data.buffer(cx) else { return };
        let Some(view) = JsBuffer::new_view(cx, dst_data.kind(), buffer, dst_data.byte_offset() + o, (len - o) / size) else {
            return;
        };
        this.read_pixels_into(cx, x, y, width, height, format, ty, Some(view));
    }

    /// `readPixels(…, offset)` в `PIXEL_PACK_BUFFER`.
    #[allow(clippy::too_many_arguments)]
    fn read_pixels_3<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, x: i32, y: i32, width: i32, height: i32, format: u32, ty: u32, offset: i64) {
        this.gl(|g| g.read_pixels_to_buffer([x, y, width, height], format, ty, offset));
    }
}

impl untra_bindings::WebGLShaderPrecisionFormatMethods<Dom> for GlObject {
    fn range_min<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
        match this.kind {
            Kind::Precision(p) => p.range_min,
            _ => 0,
        }
    }
    fn range_max<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
        match this.kind {
            Kind::Precision(p) => p.range_max,
            _ => 0,
        }
    }
    fn precision<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
        match this.kind {
            Kind::Precision(p) => p.precision,
            _ => 0,
        }
    }
}

impl untra_bindings::WebGLObjectMethods<Dom> for GlObject {}
impl untra_bindings::WebGLActiveInfoMethods<Dom> for GlObject {
    fn size<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
        match &this.kind {
            Kind::ActiveInfo(s, ..) => *s,
            _ => 0,
        }
    }
    fn type_<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> u32 {
        match &this.kind {
            Kind::ActiveInfo(_, t, _) => *t,
            _ => 0,
        }
    }
    fn name<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> String {
        match &this.kind {
            Kind::ActiveInfo(_, _, n) => n.clone(),
            _ => String::new(),
        }
    }
}
impl untra_bindings::WebGLVertexArrayObjectOESMethods<Dom> for GlObject {}

impl untra_bindings::OESVertexArrayObjectMethods<Dom> for GlObject {
    fn create_vertex_array_oes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, GlObject>> {
        let c = this.owner.get(cx)?;
        GlObject::create_vao(c, cx, true)
    }
    fn bind_vertex_array_oes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) {
        if let Some(c) = this.owner.get(cx) {
            GlObject::bind_vao(c, cx, v);
        }
    }
    fn delete_vertex_array_oes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) {
        if let Some(c) = this.owner.get(cx) {
            GlObject::delete_vao(c, cx, v);
        }
    }
    fn is_vertex_array_oes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<Gc<'s, GlObject>>) -> bool {
        this.owner.get(cx).is_some_and(|c| GlObject::is_bound_object(c, cx, v))
    }
}

impl untra_bindings::WebGLBufferMethods<Dom> for GlObject {}
impl untra_bindings::WebGLFramebufferMethods<Dom> for GlObject {}
impl untra_bindings::WebGLProgramMethods<Dom> for GlObject {}
impl untra_bindings::WebGLQueryMethods<Dom> for GlObject {}
impl untra_bindings::WebGLRenderbufferMethods<Dom> for GlObject {}
impl untra_bindings::WebGLSamplerMethods<Dom> for GlObject {}
impl untra_bindings::WebGLShaderMethods<Dom> for GlObject {}
impl untra_bindings::WebGLSyncMethods<Dom> for GlObject {}
impl untra_bindings::WebGLTextureMethods<Dom> for GlObject {}
impl untra_bindings::WebGLTransformFeedbackMethods<Dom> for GlObject {}
impl untra_bindings::WebGLUniformLocationMethods<Dom> for GlObject {}
impl untra_bindings::WebGLVertexArrayObjectMethods<Dom> for GlObject {}

/// Интерфейсы объектов расширений без методов или с заглушками формы; прочие — `ext.rs`.
macro_rules! extension_interfaces {
    ($($t:ident),* $(,)?) => {
        $(impl untra_bindings::$t<Dom> for GlObject {})*
    };
}

extension_interfaces!(
    EXTBlendMinMaxMethods,
    EXTColorBufferFloatMethods,
    EXTColorBufferHalfFloatMethods,
    EXTConservativeDepthMethods,
    EXTDepthClampMethods,
    EXTFloatBlendMethods,
    EXTFragDepthMethods,
    EXTRenderSnormMethods,
    EXTsRGBMethods,
    EXTShaderTextureLODMethods,
    EXTTextureCompressionBPTCMethods,
    EXTTextureCompressionRGTCMethods,
    EXTTextureFilterAnisotropicMethods,
    EXTTextureMirrorClampToEdgeMethods,
    EXTTextureNorm16Methods,
    KHRParallelShaderCompileMethods,
    NVShaderNoperspectiveInterpolationMethods,
    OESDrawBuffersIndexedMethods,
    OESElementIndexUintMethods,
    OESFboRenderMipmapMethods,
    OESSampleVariablesMethods,
    OESShaderMultisampleInterpolationMethods,
    OESStandardDerivativesMethods,
    OESTextureFloatMethods,
    OESTextureFloatLinearMethods,
    OESTextureHalfFloatMethods,
    OESTextureHalfFloatLinearMethods,
    OVRMultiview2Methods,
    WebGLBlendFuncExtendedMethods,
    WebGLClipCullDistanceMethods,
    WebGLColorBufferFloatMethods,
    WebGLCompressedTextureETCMethods,
    WebGLCompressedTextureETC1Methods,
    WebGLCompressedTexturePVRTCMethods,
    WebGLCompressedTextureS3TCMethods,
    WebGLCompressedTextureS3TCsRGBMethods,
    WebGLDebugRendererInfoMethods,
    WebGLDepthTextureMethods,
    WebGLProvokingVertexMethods,
    WebGLRenderSharedExponentMethods,
    WebGLStencilTexturingMethods,
);

impl untra_bindings::WebGLContextEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::WebGLContextEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::WebGlContext, type_, &init.base, false);
        e.set_ui(cx, UiData { data: init.status_message.unwrap_or_default(), ..UiData::default() });
        Ok(e)
    }

    fn status_message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.ui(cx).data
    }
}
