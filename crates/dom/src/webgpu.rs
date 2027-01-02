// Copyright 2019 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/:
//   modules/webgpu/gpu.cc (`GPU::gpu`, `RequestAdapterImpl`, `OnRequestAdapterCallback`,
//   `GetPreferredCanvasFormat`), gpu_adapter.cc (конструктор `GPUAdapter`, `requestDevice`,
//   `CreateAdapterInfoForAdapter`), gpu_supported_limits.cc (`Populate`), gpu_supported_features.cc и wgsl_language_features.cc
//   (`IterationSource`), platform/wtf/hash_table.h (`Expand`, `ReserveCapacityForSize`,
//   `CalculateCapacity`, зондирование `insert`).
// Из third_party/dawn/src/dawn/native/ той же версии: Adapter.cpp (`CreateDeviceInternal`),
//   Limits.cpp (`LIMITS`, `ValidateLimits`), Limits.h (`CheckLimit`).
// Потеря связи с процессом GPU: platform/graphics/gpu/dawn_control_client_holder.cc (`MarkContextLost`),
//   предупреждение консоли — modules/webgpu/gpu_device.cc (`OnDeviceLost`). Порог и срок закрытия
//   после повторных потерь: content/browser/gpu/gpu_data_manager_impl_private.cc
//   (`ExpireOldBlockedDomainsAtTime`, `Are3DAPIsBlockedAtTime`), проверка — modules/webgpu/gpu.cc
//   (`CheckContextProvider`); счёт — на документ, а не на хост и браузер (ADR 162).

//! WebGPU: `navigator.gpu` окна и воркера. Устройства нет: адаптеры — снимок эталона
//! `profile.gpu.webgpu` (по одному на вид запроса), `requestDevice` проверяет
//! запрос, как Chrome, и отклоняется ошибкой создания устройства (ADR 162).
//! Адаптер запроса `null` в снимке (класс nogpu) — `requestAdapter` исполняется `null`, как у
//! Chrome без GPU. Без снимка (`gpu.webgpu` нет — эталон Linux) адаптеров профиль не
//! задаёт: ответ тот же `null`; вечного ожидания нет.

use crate::Dom;
use crate::console_source::ConsoleSource;
use crate::csp::browser_message;
use crate::node::dom_err;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use untra_bindings::{
    GPUAdapterInfoMethods, GPUAdapterMethods, GPUDeviceDescriptor, GPUMethods, GPUPowerPreference, GPURequestAdapterOptions,
    GPUSupportedFeaturesMethods, GPUSupportedLimitsMethods, GPUTextureFormat, UndefinedOrUnsignedLongLong,
    WGSLLanguageFeaturesMethods,
};
use untra_js::event_loop::{self, TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, JsPromise, Member, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};
use untra_profile::Profile;
use untra_profile::types::{OsFamily, WebGpuAdapter, WebGpuAdapterInfo};

/// `GPU` (`navigator.gpu`): один на `Navigator` (Blink — `Supplement<NavigatorBase>`).
#[derive(Trace)]
pub struct Gpu {
    wrapper: WrapperSlot,
    #[no_trace]
    profile: Arc<Profile>,
    /// `[SameObject] wgslLanguageFeatures` — создаётся вместе с `GPU` (Blink — в конструкторе).
    wgsl: Member<NameSet>,
    client: Member<Client>,
    /// Недавние потери связи этого `GPU`, по часам цикла.
    #[no_trace]
    losses: RefCell<Vec<Duration>>,
}

/// Связь с процессом GPU — одна на `GPU` и полученные через неё адаптеры (Blink
/// `DawnControlClientHolder`). Потеряна — её адаптеры устройства уже не дадут.
#[derive(Trace)]
struct Client {
    #[no_trace]
    lost: Cell<bool>,
    gpu: Member<Gpu>,
}

/// Сколько потеря связи учитывается (`kBlockedDomainExpirationPeriod`).
const LOSS_PERIOD: Duration = Duration::from_secs(120);

/// Порог Chrome `Are3DAPIsBlockedAtTime` для одного хоста — у нас для одного документа: прощается одна
/// потеря за [`LOSS_PERIOD`]. Устаревшие записи снимаются.
fn blocked(losses: &mut Vec<Duration>, now: Duration) -> bool {
    losses.retain(|at| now.saturating_sub(*at) <= LOSS_PERIOD);
    losses.len() > 1
}

/// Связи с процессом GPU не будет: эталон профиля снят без GPU — в нём нет ни WebGL, ни одного
/// адаптера WebGPU.
fn no_gpu(p: &Profile) -> bool {
    let Some(w) = &p.gpu.webgpu else { return false };
    let a = &w.adapters;
    let found = [&a.default, &a.low_power, &a.high_performance, &a.compatibility, &a.fallback];
    p.gpu.webgl.is_none() && p.gpu.webgl2.is_none() && found.iter().all(|a| a.is_none())
}

/// Предупреждение консоли от WebGPU.
fn warn(text: String) {
    browser_message(ConsoleSource::Rendering, "warning", text);
}

const NO_PROVIDER: &str = "Failed to create WebGPU Context Provider";

impl Gpu {
    /// Связь для нового адаптера: потерянную сменяет новая (Blink `RequestAdapterImpl`). `None` —
    /// после повторных потерь новой связи нет (`CheckContextProvider`).
    fn live_client<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Client>> {
        if let Some(c) = this.client.get(cx).filter(|c| !c.lost.get()) {
            return Some(c);
        }
        if blocked(&mut this.losses.borrow_mut(), event_loop::now(cx)) {
            warn(NO_PROVIDER.to_string());
            return None;
        }
        let c = Gc::new(cx, Client { lost: Cell::new(false), gpu: Member::empty() });
        c.gpu.set(cx, Some(this));
        this.client.set(cx, Some(c));
        Some(c)
    }

    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, profile: Arc<Profile>) -> Gc<'s, Gpu> {
        // Blink `GatherWGSLLanguageFeatures` — от сборки Dawn, не от GPU: из снимка; без снимка
        // источника нет, набор пуст.
        let wgsl = profile.gpu.webgpu.as_ref().map_or_else(Vec::new, |w| w.wgsl_language_features.clone());
        let wgsl = NameSet::new(cx, SetKind::Wgsl, &wgsl);
        let g = Gc::new(
            cx,
            Gpu { wrapper: WrapperSlot::new(), profile, wgsl: Member::empty(), client: Member::empty(), losses: RefCell::default() },
        );
        g.wgsl.set(cx, Some(wgsl));
        g
    }
}

impl Wrappable for Gpu {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GPU"
    }
}

/// Вид запроса `requestAdapter` — ключ снимка `gpu.webgpu.adapters`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Default,
    LowPower,
    HighPerformance,
    Compatibility,
    Fallback,
}

/// Вид запроса по `GPURequestAdapterOptions`; `None` — Blink `RequestAdapterImpl`: `featureLevel`
/// не `core` и не `compatibility` — адаптер `null` («Unknown feature level»). Снимок знает по
/// одному параметру на запрос; при нескольких решает тот, что выбирает другой адаптер Dawn:
/// `forceFallbackAdapter` (программный адаптер), затем `featureLevel`, затем `powerPreference`.
fn request_of(o: &GPURequestAdapterOptions) -> Option<Request> {
    let level = o.feature_level.as_str();
    if level != "core" && level != "compatibility" {
        return None;
    }
    Some(if o.force_fallback_adapter {
        Request::Fallback
    } else if level == "compatibility" {
        Request::Compatibility
    } else {
        match o.power_preference {
            Some(GPUPowerPreference::LowPower) => Request::LowPower,
            Some(GPUPowerPreference::HighPerformance) => Request::HighPerformance,
            None => Request::Default,
        }
    })
}

/// Адаптер снимка для запроса; `None` — `requestAdapter` даёт `null`.
fn snapshot_adapter(p: &Profile, r: Request) -> Option<&WebGpuAdapter> {
    let a = &p.gpu.webgpu.as_ref()?.adapters;
    match r {
        Request::Default => a.default.as_ref(),
        Request::LowPower => a.low_power.as_ref(),
        Request::HighPerformance => a.high_performance.as_ref(),
        Request::Compatibility => a.compatibility.as_ref(),
        Request::Fallback => a.fallback.as_ref(),
    }
}

/// Промис `requestAdapter` до задачи, которая его исполнит.
#[derive(Trace)]
struct PendingAdapter {
    promise: TracedPromise,
    gpu: Member<Gpu>,
}

impl GPUMethods<Dom> for Gpu {
    /// Blink `GPU::requestAdapter`: промис исполняется ответом процесса GPU — у нас задачей цикла;
    /// каждый вызов — новый `GPUAdapter` (или `null`).
    fn request_adapter<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: GPURequestAdapterOptions,
    ) -> Fallible<JsPromise<'s>> {
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let request = request_of(&options);
        // Канала с GPU ждать не нужно: Blink исполняет промис внутри вызова.
        if request.is_some() && no_gpu(&this.profile) {
            warn(NO_PROVIDER.to_string());
            let v = untra_js::JsValue::null(cx);
            promise.resolve(cx, v).map_err(|e| Error::value(cx, e))?;
            return Ok(promise);
        }
        let pending = Gc::new(cx, PendingAdapter { promise: TracedPromise::empty(), gpu: Member::empty() });
        pending.promise.set(cx, Some(promise));
        pending.gpu.set(cx, Some(this));
        let pending = Root::new(pending);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let p = pending.get(cx);
            let gpu = p.gpu.get(cx).expect("GPU промиса");
            let promise = p.promise.get(cx).expect("промис");
            let profile = gpu.profile.clone();
            let found = request.and_then(|r| snapshot_adapter(&profile, r));
            match found.and_then(|a| Some((a, Gpu::live_client(gpu, cx)?))) {
                Some((a, client)) => {
                    let adapter = GpuAdapter::new(cx, a, client);
                    let v = untra_js::to_js(cx, adapter).into();
                    promise.resolve(cx, v)
                }
                None => {
                    let v = untra_js::JsValue::null(cx);
                    promise.resolve(cx, v)
                }
            }
        });
        Ok(promise)
    }

    /// Blink `GPU::GetPreferredCanvasFormat`: снимок; без него — правило Blink по ОС профиля
    /// (Android и Linux — `rgba8unorm`, иначе `bgra8unorm`).
    fn get_preferred_canvas_format<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> GPUTextureFormat {
        match &this.profile.gpu.webgpu {
            Some(w) => GPUTextureFormat::from_idl(&w.preferred_canvas_format)
                .expect("профиль: preferred_canvas_format — значение GPUTextureFormat"),
            None if this.profile.meta.os.family == OsFamily::Linux => GPUTextureFormat::Rgba8unorm,
            None => GPUTextureFormat::Bgra8unorm,
        }
    }

    fn wgsl_language_features<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NameSet> {
        this.wgsl.get(cx).expect("wgslLanguageFeatures создаётся с GPU")
    }
}

/// Чем кончается запрос, прошедший все проверки: связь с процессом GPU потеряна до ответа (Dawn
/// `RequestDeviceEvent::Complete`). Текст и вид ошибки сняты с Chrome 157 (ADR 162).
const NO_DEVICE: &str = "A valid external Instance reference no longer exists.";

/// Текст отказа `requestDevice`: Chrome начинает его с имени метода и сразу, и позже (снято с Chrome 157,
/// ADR 162), а привязка дописывает имя только к ошибкам преобразования аргументов.
fn refusal(why: impl std::fmt::Display) -> String {
    format!("Failed to execute 'requestDevice' on 'GPUAdapter': {why}")
}

fn refused(why: impl std::fmt::Display) -> Error {
    dom_err("OperationError", refusal(why))
}

/// Промис `requestDevice` до задачи, которая его отклонит.
#[derive(Trace)]
struct PendingDevice {
    promise: TracedPromise,
    client: Member<Client>,
}

/// `GPUAdapter`: значения — адаптер снимка; `features`, `limits`, `info` создаются с ним.
#[derive(Trace)]
pub struct GpuAdapter {
    wrapper: WrapperSlot,
    features: Member<NameSet>,
    limits: Member<GpuSupportedLimits>,
    info: Member<GpuAdapterInfo>,
    client: Member<Client>,
}

impl GpuAdapter {
    fn new<'s>(cx: &mut Scope<'s, '_>, a: &WebGpuAdapter, client: Gc<'s, Client>) -> Gc<'s, GpuAdapter> {
        let features = NameSet::new(cx, SetKind::Features, &a.features);
        let limits = Gc::new(cx, GpuSupportedLimits { wrapper: WrapperSlot::new(), limits: a.limits.clone() });
        let info = Gc::new(cx, GpuAdapterInfo { wrapper: WrapperSlot::new(), info: a.info.clone() });
        let adapter = Gc::new(
            cx,
            GpuAdapter {
                wrapper: WrapperSlot::new(),
                features: Member::empty(),
                limits: Member::empty(),
                info: Member::empty(),
                client: Member::empty(),
            },
        );
        adapter.features.set(cx, Some(features));
        adapter.limits.set(cx, Some(limits));
        adapter.info.set(cx, Some(info));
        adapter.client.set(cx, Some(client));
        adapter
    }
}

impl Wrappable for GpuAdapter {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GPUAdapter"
    }
}

/// Пределы `GPUSupportedLimits` шириной 64 бита; остальные — 32.
const LIMITS_64: [&str; 3] = ["maxUniformBufferBindingSize", "maxStorageBufferBindingSize", "maxBufferSize"];

/// Пределы в порядке проверки Dawn (макрос `LIMITS`): ошибка — о первом нарушенном в нём, а не в
/// запросе страницы.
const DAWN_ORDER: [&str; 36] = [
    "maxComputeWorkgroupStorageSize",
    "maxComputeInvocationsPerWorkgroup",
    "maxComputeWorkgroupSizeX",
    "maxComputeWorkgroupSizeY",
    "maxComputeWorkgroupSizeZ",
    "maxComputeWorkgroupsPerDimension",
    "maxStorageBufferBindingSize",
    "maxBufferSize",
    "maxDynamicUniformBuffersPerPipelineLayout",
    "maxDynamicStorageBuffersPerPipelineLayout",
    "maxSampledTexturesPerShaderStage",
    "maxSamplersPerShaderStage",
    "maxStorageTexturesPerShaderStage",
    "maxStorageTexturesInFragmentStage",
    "maxStorageTexturesInVertexStage",
    "maxUniformBuffersPerShaderStage",
    "maxStorageBuffersPerShaderStage",
    "maxStorageBuffersInFragmentStage",
    "maxStorageBuffersInVertexStage",
    "maxColorAttachmentBytesPerSample",
    "maxInterStageShaderVariables",
    "maxTextureDimension1D",
    "maxTextureDimension2D",
    "maxTextureDimension3D",
    "maxTextureArrayLayers",
    "maxImmediateSize",
    "maxBindGroups",
    "maxBindGroupsPlusVertexBuffers",
    "maxBindingsPerBindGroup",
    "maxUniformBufferBindingSize",
    "minUniformBufferOffsetAlignment",
    "minStorageBufferOffsetAlignment",
    "maxVertexBuffers",
    "maxVertexAttributes",
    "maxVertexBufferArrayStride",
    "maxColorAttachments",
];

/// Blink `GPUSupportedLimits::Populate`: запрос страницы по порядку записей; первая негодная —
/// ошибка. Неизвестное имя со значением `undefined` — только предупреждение консоли.
fn required_limits(asked: Vec<(String, UndefinedOrUnsignedLongLong)>) -> Fallible<BTreeMap<String, u64>> {
    use UndefinedOrUnsignedLongLong as Limit;
    let mut out = BTreeMap::new();
    for (name, value) in asked {
        match (DAWN_ORDER.contains(&name.as_str()), value) {
            (true, Limit::Undefined(())) => {}
            (true, Limit::UnsignedLongLong(v)) => {
                // Верхнее значение типа — «не задан» (`kLimitU32Undefined`, `kLimitU64Undefined`).
                let undefined = if LIMITS_64.contains(&name.as_str()) { u64::MAX } else { u64::from(u32::MAX) };
                if v >= undefined {
                    let m = format!("Required {name} limit ({v}) exceeds the maximum representable value for its type.");
                    return Err(refused(m));
                }
                out.insert(name, v);
            }
            (false, Limit::Undefined(())) => {
                warn(format!("The limit \"{name}\" is not recognized."));
            }
            (false, Limit::UnsignedLongLong(_)) => {
                let m = format!("The limit \"{name}\" with a non-undefined value is not recognized.");
                return Err(refused(m));
            }
        }
    }
    Ok(out)
}

/// Dawn `ValidateLimits`: текст ошибки первого предела, которого адаптер не даёт.
fn limits_error(supported: &BTreeMap<String, u64>, required: &BTreeMap<String, u64>) -> Option<String> {
    DAWN_ORDER.iter().find_map(|name| {
        let (have, want) = (*supported.get(*name)?, *required.get(*name)?);
        let why = if name.starts_with("min") {
            if want < have {
                format!("Required limit ({want}) is lower than the supported limit ({have}).")
            } else if !want.is_power_of_two() {
                format!("Required limit ({want}) is not a power of two.")
            } else {
                return None;
            }
        } else if want > have {
            format!("Required limit ({want}) is greater than the supported limit ({have}).")
        } else {
            return None;
        };
        Some(format!("{why}\n - While validating {name}\n - While validating required limits\n"))
    })
}

impl GPUAdapterMethods<Dom> for GpuAdapter {
    /// Blink `GPUAdapter::requestDevice`: пределы, затем возможности — отказ сразу; остальное решает
    /// процесс GPU, у нас — задача цикла: пределы адаптера (Dawn), затем создание, на котором связь
    /// теряется. Пока она жива, отказ адаптер не расходует; у потерянной — отказ сразу, пределы
    /// адаптера уже не проверяются.
    fn request_device<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, d: GPUDeviceDescriptor) -> Fallible<JsPromise<'s>> {
        let required = required_limits(d.required_limits.unwrap_or_default())?;
        let features = this.features.get(cx).expect("features создаются с адаптером");
        for f in &d.required_features {
            if !features.names.iter().any(|n| n == f.as_str()) {
                return Err(Error::Type(refusal(format_args!("Unsupported feature: {}", f.as_str()))));
            }
        }
        let client = this.client.get(cx).expect("связь задаётся с адаптером");
        if client.lost.get() {
            warn(NO_DEVICE.to_string());
            return Err(refused(NO_DEVICE));
        }
        let limits = this.limits.get(cx).expect("limits создаются с адаптером");
        let over = limits_error(&limits.limits, &required);
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let pending = Gc::new(cx, PendingDevice { promise: TracedPromise::empty(), client: Member::empty() });
        pending.promise.set(cx, Some(promise));
        pending.client.set(cx, Some(client));
        let pending = Root::new(pending);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let p = pending.get(cx);
            let promise = p.promise.get(cx).expect("промис");
            let client = p.client.get(cx).expect("связь запроса");
            let over = over.filter(|_| !client.lost.get());
            if over.is_none() && !client.lost.replace(true) {
                let now = event_loop::now(cx);
                client.gpu.get(cx).expect("GPU связи").losses.borrow_mut().push(now);
            }
            let why = over.as_deref().unwrap_or(NO_DEVICE);
            let done = match refused(why).into_value(cx) {
                Some(reason) => promise.reject(cx, reason),
                None => Ok(()),
            };
            // Blink `GPUDevice::OnDeviceLost`: отказ — ещё и предупреждение консоли; о неудаче проверки
            // Dawn — с заголовком.
            warn(over.map_or_else(|| NO_DEVICE.to_string(), |why| format!("Failed to create device:\n{why}")));
            done
        });
        Ok(promise)
    }
    fn features<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NameSet> {
        this.features.get(cx).expect("features создаются с адаптером")
    }
    fn limits<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, GpuSupportedLimits> {
        this.limits.get(cx).expect("limits создаются с адаптером")
    }
    fn info<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, GpuAdapterInfo> {
        this.info.get(cx).expect("info создаётся с адаптером")
    }
}

/// `GPUAdapterInfo` без `WebGPUDeveloperFeatures` (Blink — конструктор с пятью значениями:
/// `device` и `description` — пустые строки снимка).
#[derive(Trace)]
pub struct GpuAdapterInfo {
    wrapper: WrapperSlot,
    #[no_trace]
    info: WebGpuAdapterInfo,
}

impl Wrappable for GpuAdapterInfo {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GPUAdapterInfo"
    }
}

impl GPUAdapterInfoMethods<Dom> for GpuAdapterInfo {
    fn vendor<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.info.vendor.clone()
    }
    fn architecture<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.info.architecture.clone()
    }
    fn device<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.info.device.clone()
    }
    fn description<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.info.description.clone()
    }
    fn subgroup_min_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.info.subgroup_min_size
    }
    fn subgroup_max_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.info.subgroup_max_size
    }
    fn is_fallback_adapter<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.info.is_fallback_adapter
    }
}

/// `GPUSupportedLimits`: свойство по имени IDL из снимка.
#[derive(Trace)]
pub struct GpuSupportedLimits {
    wrapper: WrapperSlot,
    #[no_trace]
    limits: BTreeMap<String, u64>,
}

impl Wrappable for GpuSupportedLimits {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GPUSupportedLimits"
    }
}

impl GpuSupportedLimits {
    /// Предел `unsigned long`; нет в снимке или не помещается — значения нет.
    fn long(&self, name: &str) -> Option<u32> {
        self.limits.get(name).and_then(|&v| u32::try_from(v).ok())
    }
    fn long_long(&self, name: &str) -> Option<u64> {
        self.limits.get(name).copied()
    }
}

/// Геттеры `GPUSupportedLimits`: метод трейта → имя свойства IDL (`unsigned long` и
/// `unsigned long long`).
macro_rules! limits {
    ($($m:ident $name:literal $t:ident;)*) => {
        impl GPUSupportedLimitsMethods<Dom> for GpuSupportedLimits {
            $(fn $m<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> limits!(@ty $t) {
                this.$t($name).expect("профиль: gpu.webgpu.adapters.*.limits — полный набор пределов")
            })*
        }
    };
    (@ty long) => { u32 };
    (@ty long_long) => { u64 };
}

limits! {
    max_texture_dimension1_d "maxTextureDimension1D" long;
    max_texture_dimension2_d "maxTextureDimension2D" long;
    max_texture_dimension3_d "maxTextureDimension3D" long;
    max_texture_array_layers "maxTextureArrayLayers" long;
    max_bind_groups "maxBindGroups" long;
    max_bind_groups_plus_vertex_buffers "maxBindGroupsPlusVertexBuffers" long;
    max_bindings_per_bind_group "maxBindingsPerBindGroup" long;
    max_dynamic_uniform_buffers_per_pipeline_layout "maxDynamicUniformBuffersPerPipelineLayout" long;
    max_dynamic_storage_buffers_per_pipeline_layout "maxDynamicStorageBuffersPerPipelineLayout" long;
    max_sampled_textures_per_shader_stage "maxSampledTexturesPerShaderStage" long;
    max_samplers_per_shader_stage "maxSamplersPerShaderStage" long;
    max_storage_buffers_per_shader_stage "maxStorageBuffersPerShaderStage" long;
    max_storage_textures_per_shader_stage "maxStorageTexturesPerShaderStage" long;
    max_uniform_buffers_per_shader_stage "maxUniformBuffersPerShaderStage" long;
    max_uniform_buffer_binding_size "maxUniformBufferBindingSize" long_long;
    max_storage_buffer_binding_size "maxStorageBufferBindingSize" long_long;
    min_uniform_buffer_offset_alignment "minUniformBufferOffsetAlignment" long;
    min_storage_buffer_offset_alignment "minStorageBufferOffsetAlignment" long;
    max_vertex_buffers "maxVertexBuffers" long;
    max_buffer_size "maxBufferSize" long_long;
    max_vertex_attributes "maxVertexAttributes" long;
    max_vertex_buffer_array_stride "maxVertexBufferArrayStride" long;
    max_inter_stage_shader_variables "maxInterStageShaderVariables" long;
    max_color_attachments "maxColorAttachments" long;
    max_color_attachment_bytes_per_sample "maxColorAttachmentBytesPerSample" long;
    max_compute_workgroup_storage_size "maxComputeWorkgroupStorageSize" long;
    max_compute_invocations_per_workgroup "maxComputeInvocationsPerWorkgroup" long;
    max_compute_workgroup_size_x "maxComputeWorkgroupSizeX" long;
    max_compute_workgroup_size_y "maxComputeWorkgroupSizeY" long;
    max_compute_workgroup_size_z "maxComputeWorkgroupSizeZ" long;
    max_compute_workgroups_per_dimension "maxComputeWorkgroupsPerDimension" long;
    max_immediate_size "maxImmediateSize" long;
    max_storage_buffers_in_fragment_stage "maxStorageBuffersInFragmentStage" long;
    max_storage_textures_in_fragment_stage "maxStorageTexturesInFragmentStage" long;
    max_storage_buffers_in_vertex_stage "maxStorageBuffersInVertexStage" long;
    max_storage_textures_in_vertex_stage "maxStorageTexturesInVertexStage" long;
}

/// Чей набор строк: `GPUSupportedFeatures` или `WGSLLanguageFeatures` (оба — `readonly
/// setlike<DOMString>` над `HashSet<String>` Blink).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SetKind {
    Features,
    Wgsl,
}

/// `GPUSupportedFeatures` и `WGSLLanguageFeatures`: имена в порядке обхода Blink.
#[derive(Trace)]
pub struct NameSet {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: SetKind,
    #[no_trace]
    names: Vec<String>,
}

impl NameSet {
    fn new<'s>(cx: &mut Scope<'s, '_>, kind: SetKind, names: &[String]) -> Gc<'s, NameSet> {
        Gc::new(cx, NameSet { wrapper: WrapperSlot::new(), kind, names: iteration_order(names) })
    }
}

impl Wrappable for NameSet {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match self.kind {
            SetKind::Features => "GPUSupportedFeatures",
            SetKind::Wgsl => "WGSLLanguageFeatures",
        }
    }
}

impl GPUSupportedFeaturesMethods<Dom> for NameSet {
    fn size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.names.len() as u32
    }
    fn has<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, value: String) -> bool {
        this.names.contains(&value)
    }
    fn iter_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.names.get(index as usize).cloned()
    }
}

impl WGSLLanguageFeaturesMethods<Dom> for NameSet {
    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        <Self as GPUSupportedFeaturesMethods<Dom>>::size(this, cx)
    }
    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> bool {
        <Self as GPUSupportedFeaturesMethods<Dom>>::has(this, cx, value)
    }
    fn iter_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        <Self as GPUSupportedFeaturesMethods<Dom>>::iter_value(this, cx, index)
    }
}

/// Порядок обхода `IterationSource` Blink: набор `HashSet<String>` строится вставками по одной
/// (`AddFeatureName`, конструктор `WGSLLanguageFeatures`; порядок вставки — порядок снимка),
/// затем `IterationSource` копирует его обходом в новый набор с `ReserveCapacityForSize(size)`
/// и обходит копию. Порядок вставки важен только при совпадении корзин.
fn iteration_order(names: &[String]) -> Vec<String> {
    let mut set = HashTable::with_capacity(0);
    for n in names {
        set.insert(n);
    }
    let mut copy = HashTable::with_capacity(calculate_capacity(set.len()));
    for n in set.iter() {
        copy.insert(n);
    }
    copy.iter().map(str::to_string).collect()
}

/// `WTF::CalculateCapacity` с нижней границей `kMinimumTableSize` (8).
fn calculate_capacity(size: usize) -> usize {
    let mut size = size;
    let mut mask = size;
    while mask != 0 {
        size |= mask;
        mask >>= 1;
    }
    ((size + 1) * 2).max(MINIMUM_TABLE_SIZE)
}

const MINIMUM_TABLE_SIZE: usize = 8;

/// `WTF::HashTable` строк без удалений: корзины, хеш `StringImpl::GetHash`, зондирование
/// `i = (i + k) & mask`, рост вдвое при `key_count * kMaxLoad (2) >= table_size` с переносом в
/// порядке старых корзин.
struct HashTable<'a> {
    buckets: Vec<Option<(u32, &'a str)>>,
    len: usize,
}

impl<'a> HashTable<'a> {
    fn with_capacity(capacity: usize) -> Self {
        HashTable { buckets: vec![None; capacity], len: 0 }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn slot(buckets: &[Option<(u32, &'a str)>], h: u32) -> usize {
        let mask = buckets.len() - 1;
        let mut i = h as usize & mask;
        let mut k = 0;
        while buckets[i].is_some() {
            k += 1;
            i = (i + k) & mask;
        }
        i
    }

    /// `HashTable::insert`: пустая таблица сначала растёт до `kMinimumTableSize`; повтор — ничего.
    fn insert(&mut self, s: &'a str) {
        if self.buckets.is_empty() {
            self.buckets = vec![None; MINIMUM_TABLE_SIZE];
        }
        if self.iter().any(|x| x == s) {
            return;
        }
        let h = crate::wtf_hash::string_hash(s);
        let at = Self::slot(&self.buckets, h);
        self.buckets[at] = Some((h, s));
        self.len += 1;
        if self.len * 2 >= self.buckets.len() {
            let mut grown = vec![None; self.buckets.len() * 2];
            for (h, s) in self.buckets.iter().flatten().copied() {
                let at = Self::slot(&grown, h);
                grown[at] = Some((h, s));
            }
            self.buckets = grown;
        }
    }

    fn iter(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.buckets.iter().flatten().map(|&(_, s)| s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// Обход — перестановка набора; повторы схлопываются; пустой набор пуст.
    #[test]
    fn iteration_order_is_a_permutation() {
        let src = names(&["shader-f16", "subgroups", "timestamp-query", "texture-compression-bc", "subgroups"]);
        let mut got = iteration_order(&src);
        assert_eq!(got.len(), 4);
        got.sort();
        assert_eq!(got, names(&["shader-f16", "subgroups", "texture-compression-bc", "timestamp-query"]));
        assert!(iteration_order(&[]).is_empty());
    }

    /// Без совпадений корзин порядок задаёт только хеш: от порядка вставки не зависит.
    #[test]
    fn iteration_order_follows_buckets() {
        let src = names(&["a", "b", "c"]);
        let mut rev = src.clone();
        rev.reverse();
        let cap = calculate_capacity(3);
        let buckets: Vec<usize> = src.iter().map(|s| crate::wtf_hash::string_hash(s) as usize & (cap - 1)).collect();
        let mut uniq = buckets.clone();
        uniq.sort_unstable();
        uniq.dedup();
        if uniq.len() == buckets.len() {
            assert_eq!(iteration_order(&src), iteration_order(&rev));
            let mut by_bucket: Vec<(usize, String)> = buckets.into_iter().zip(src).collect();
            by_bucket.sort();
            assert_eq!(iteration_order(&rev), by_bucket.into_iter().map(|(_, s)| s).collect::<Vec<_>>());
        }
    }

    /// `WTF::CalculateCapacity`: 22 → 64, 15 → 32, 0 → 8.
    #[test]
    fn capacity_like_wtf() {
        assert_eq!(calculate_capacity(22), 64);
        assert_eq!(calculate_capacity(15), 32);
        assert_eq!(calculate_capacity(16), 64);
        assert_eq!(calculate_capacity(0), 8);
    }

    /// Вторая потеря закрывает; запись возрастом ровно в срок ещё действует.
    #[test]
    fn repeated_losses_block() {
        let (first, second) = (Duration::ZERO, Duration::from_secs(1));
        assert!(!blocked(&mut vec![], second));
        assert!(!blocked(&mut vec![first], second));
        assert!(blocked(&mut vec![first, second], second));
        assert!(blocked(&mut vec![first, second], LOSS_PERIOD));
        assert!(!blocked(&mut vec![first, second], LOSS_PERIOD + Duration::from_millis(1)));
    }

    fn opts(level: &str, power: Option<GPUPowerPreference>, fallback: bool) -> GPURequestAdapterOptions {
        GPURequestAdapterOptions {
            feature_level: level.to_string(),
            power_preference: power,
            force_fallback_adapter: fallback,
        }
    }

    /// Blink `RequestAdapterImpl`: неизвестный `featureLevel` — `null`; виды запроса снимка.
    #[test]
    fn request_kinds() {
        assert_eq!(request_of(&opts("core", None, false)), Some(Request::Default));
        assert_eq!(request_of(&opts("core", Some(GPUPowerPreference::LowPower), false)), Some(Request::LowPower));
        assert_eq!(
            request_of(&opts("core", Some(GPUPowerPreference::HighPerformance), false)),
            Some(Request::HighPerformance)
        );
        assert_eq!(request_of(&opts("compatibility", None, false)), Some(Request::Compatibility));
        assert_eq!(request_of(&opts("core", None, true)), Some(Request::Fallback));
        assert_eq!(request_of(&opts("compatibility", None, true)), Some(Request::Fallback));
        assert_eq!(request_of(&opts("Core", None, false)), None);
        assert_eq!(request_of(&opts("", None, true)), None);
    }

    /// nogpu: все адаптеры снимка `null`; NVIDIA: программного адаптера нет, прочие есть.
    #[test]
    fn snapshot_adapters_of_examples() {
        let nogpu = untra_profile::load(include_str!("../../profile/examples/windows-x64-chrome157-nogpu.json")).unwrap();
        for r in [Request::Default, Request::LowPower, Request::HighPerformance, Request::Compatibility, Request::Fallback] {
            assert!(snapshot_adapter(&nogpu, r).is_none());
        }
        assert!(no_gpu(&nogpu));
        let gpu = untra_profile::load(include_str!("../../profile/examples/windows-x64-chrome157.json")).unwrap();
        let w = gpu.gpu.webgpu.as_ref().unwrap();
        assert_eq!(snapshot_adapter(&gpu, Request::Default), w.adapters.default.as_ref());
        assert_eq!(snapshot_adapter(&gpu, Request::Fallback), w.adapters.fallback.as_ref());
        assert!(snapshot_adapter(&gpu, Request::Default).is_some());
        assert!(!no_gpu(&gpu));
    }
}
