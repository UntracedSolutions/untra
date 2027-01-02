//! `Navigator` (HTML §8.9.1) и `NavigatorUAData` (User-Agent Client Hints):
//! значения — из профиля устройства и производных `untra_profile::derive`.
//! Объекты есть только у окна с профилем (без него `window.navigator` —
//! заглушка) и создаются первым обращением.

use crate::{Dom, UserActivation, Window};
use crate::plugins::{self, MimeTypeArray, PluginArray};
use std::sync::Arc;
use untra_bindings::{NavigatorMethods, NavigatorUABrandVersion, NavigatorUADataMethods, UADataValues};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsObject, JsPromise, Member, Root, Scope, Trace, TracedPromise, Wrappable,
    WrapperSlot,
};
use untra_profile::agent::AgentOverride;
use untra_profile::derive::{self, UaData};
use untra_profile::Profile;

/// `Navigator` окна.
#[derive(Trace)]
pub struct Navigator {
    wrapper: WrapperSlot,
    #[no_trace]
    profile: Arc<Profile>,
    /// `userAgentData` — один объект на `Navigator` (создаётся первым обращением).
    ua_data: Member<NavigatorUaData>,
    /// Окно-владелец (у `WorkerNavigator` пусто) и `userActivation` — один объект на `Navigator`.
    window: Member<Window>,
    user_activation: Member<UserActivation>,
    /// `permissions` (`[SameObject]`).
    permissions: Member<crate::permissions::Permissions>,
    /// `storage` и `webkitTemporaryStorage` (он же `webkitPersistentStorage`), `[SameObject]`.
    storage: Member<crate::storage_manager::StorageManager>,
    quota: Member<crate::storage_manager::DeprecatedStorageQuota>,
    /// Происхождение воркера непрозрачное (`StorageManager` отказывает).
    #[no_trace]
    worker_opaque: bool,
    /// `scheduling` (`[SameObject]`).
    scheduling: Member<crate::Scheduling>,
    /// `gpu` и `bluetooth` (`[SameObject]`).
    gpu: Member<crate::webgpu::Gpu>,
    bluetooth: Member<crate::event_target::EventTargetImpl>,
    /// `clipboard` (`[SameObject]`).
    clipboard: Member<crate::event_target::EventTargetImpl>,
    /// `plugins` и `mimeTypes` (`[SameObject]`) — создаются вместе первым обращением.
    plugins: Member<PluginArray>,
    mime_types: Member<MimeTypeArray>,
    /// `WorkerNavigator` воркера: те же значения профиля, другой интерфейс.
    #[no_trace]
    worker: bool,
    /// Blink `NavigatorLanguage::languages_dirty_`: список языков не читался с последней смены
    /// (`[CachedAttribute=IsLanguagesDirty]` `languages`; Blink `SetLanguagesDirty` — по смене `AcceptLanguages`).
    languages_dirty: GcCell<bool>,
    pub(crate) modules: crate::navigator_modules::NavigatorModules,
}

impl Navigator {
    /// `WorkerNavigator` (ADR 043 п. 4): тот же тип и те же функции, что у окна.
    pub(crate) fn new_worker<'s>(cx: &mut Scope<'s, '_>, profile: Arc<Profile>, host: String, opaque: bool) -> Gc<'s, Navigator> {
        Self::create(cx, profile, None, Some(host), opaque)
    }

    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, profile: Arc<Profile>, window: Gc<'s, Window>) -> Gc<'s, Navigator> {
        Self::create(cx, profile, Some(window), None, false)
    }

    fn create<'s>(
        cx: &mut Scope<'s, '_>,
        profile: Arc<Profile>,
        window: Option<Gc<'s, Window>>,
        worker_host: Option<String>,
        worker_opaque: bool,
    ) -> Gc<'s, Navigator> {
        let worker = window.is_none();
        let n = Gc::new(
            cx,
            Navigator {
                wrapper: WrapperSlot::new(),
                profile,
                ua_data: Member::empty(),
                window: Member::empty(),
                user_activation: Member::empty(),
                permissions: Member::empty(),
                storage: Member::empty(),
                quota: Member::empty(),
                worker_opaque,
                scheduling: Member::empty(),
                gpu: Member::empty(),
                bluetooth: Member::empty(),
                clipboard: Member::empty(),
                plugins: Member::empty(),
                mime_types: Member::empty(),
                worker,
                languages_dirty: GcCell::new(true),
                modules: crate::navigator_modules::NavigatorModules::new(worker_host),
            },
        );
        if let Some(w) = window {
            n.window.set(cx, Some(w));
        }
        n
    }

    /// Плагины и типы (HTML §8.9.1.5) из профиля — при первом обращении к любому.
    fn plugin_lists<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> (Gc<'s, PluginArray>, Gc<'s, MimeTypeArray>) {
        if let (Some(p), Some(m)) = (this.plugins.get(cx), this.mime_types.get(cx)) {
            return (p, m);
        }
        let nav = &this.profile.navigator;
        let (p, m) = plugins::create(cx, &nav.plugins, &nav.mime_types);
        this.plugins.set(cx, Some(p));
        this.mime_types.set(cx, Some(m));
        (p, m)
    }
}

impl Wrappable for Navigator {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.worker { "WorkerNavigator" } else { "Navigator" }
    }
}

impl NavigatorMethods<Dom> for Navigator {
    fn geolocation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::geolocation::Geolocation> {
        this.modules.geolocation(cx, this.window.get(cx))
    }
    fn connection<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::NetworkInformation> {
        this.modules.connection(cx, &this.profile, this.window.get(cx))
    }
    fn media_devices<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::event_target::EventTargetImpl> {
        this.modules.media_devices(cx)
    }
    fn user_agent<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match crate::agent().as_deref().and_then(AgentOverride::user_agent) {
            Some(ua) => ua.to_string(),
            None => this.profile.net.user_agent.clone(),
        }
    }
    fn app_version<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match crate::agent().as_deref().and_then(AgentOverride::app_version) {
            Some(v) => v.to_string(),
            None => derive::app_version(&this.profile).to_string(),
        }
    }
    fn platform<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match crate::agent().as_deref().and_then(AgentOverride::platform) {
            Some(p) => p.to_string(),
            None => derive::platform(&this.profile).to_string(),
        }
    }
    /// HTML §8.9.1.1 (NavigatorID): всегда "Netscape".
    fn app_name<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "Netscape".into()
    }
    /// HTML §8.9.1.1: всегда "Mozilla".
    fn app_code_name<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "Mozilla".into()
    }
    /// HTML §8.9.1.1: всегда "Gecko".
    fn product<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "Gecko".into()
    }
    fn product_sub<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.profile.navigator.product_sub.clone()
    }
    fn vendor<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.profile.navigator.vendor.clone()
    }
    fn vendor_sub<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.profile.navigator.vendor_sub.clone()
    }
    fn language<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match crate::agent().and_then(|a| a.languages(&this.profile.locale.ui)?.into_iter().next()) {
            Some(l) => l,
            None => derive::navigator_language(&this.profile).to_string(),
        }
    }
    /// HTML «navigator.languages»: `locale.languages` профиля (Blink `EnsureUpdatedLanguage`
    /// снимает `languages_dirty_`); один и тот же замороженный массив, пока список не сменится —
    /// его держит привязка по [`Self::is_languages_dirty`]. Под командой отладчика с языком массив новый при каждом
    /// чтении, признак остаётся поднятым: первое чтение после сброса даёт список профиля.
    fn languages<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let own = crate::agent().and_then(|a| a.languages(&this.profile.locale.ui));
        this.languages_dirty.set(cx, own.is_some());
        own.unwrap_or_else(|| this.profile.locale.languages.clone())
    }
    /// Blink `NavigatorLanguage::IsLanguagesDirty`: `languages_dirty_` или подмена
    /// `Accept-Language` (`probe::ApplyAcceptLanguageOverride`).
    fn is_languages_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.languages_dirty.get(cx) || crate::agent().is_some_and(|a| !a.accept_language.is_empty())
    }
    fn plugins<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, PluginArray> {
        Self::plugin_lists(this, cx).0
    }
    fn mime_types<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, MimeTypeArray> {
        Self::plugin_lists(this, cx).1
    }
    /// HTML «navigator.onLine»: `false` — только если агент заведомо офлайн; у
    /// агента нет состояния «сеть отключена» (запросы идут через `untra-net`).
    fn on_line<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        true
    }
    fn hardware_concurrency<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u64 {
        u64::from(this.profile.navigator.hardware_concurrency)
    }
    fn device_memory<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        // Закрытое множество (степени двойки, правило `closed-sets`) — точно во `float`.
        this.profile.navigator.device_memory as f32
    }
    fn max_touch_points<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i32 {
        i32::try_from(crate::emulation::max_touch_points(&this.profile)).unwrap_or(i32::MAX)
    }
    fn cookie_enabled<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.profile.navigator.cookie_enabled
    }
    fn webdriver<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.profile.navigator.webdriver
    }
    fn pdf_viewer_enabled<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.profile.navigator.pdf_viewer_enabled
    }
    fn do_not_track<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.profile.navigator.do_not_track.clone()
    }
    /// Член есть только при включённой настройке профиля (`untra_bindings::set_global_privacy_control`).
    fn global_privacy_control<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.profile.navigator.gpc()
    }
    /// HTML §8.9.1.6: всегда `false`.
    fn java_enabled<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    fn send_beacon<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: String,
        data: Option<untra_bindings::ArrayBufferOrArrayBufferViewOrBlobOrFormDataOrReadableStreamOrStringOrURLSearchParams<'s, Dom>>,
    ) -> Fallible<bool> {
        crate::beacon::send_beacon(cx, &url, data)
    }
    /// Blink `NavigatorUserActivation::userActivation`: один объект на `Navigator`.
    fn user_activation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, UserActivation> {
        if let Some(u) = this.user_activation.get(cx) {
            return u;
        }
        let window = this.window.get(cx).expect("userActivation есть только у Navigator окна");
        let u = UserActivation::new(cx, window);
        this.user_activation.set(cx, Some(u));
        u
    }
    /// `NavigatorGPU.gpu`: один объект на `Navigator`.
    fn gpu<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::webgpu::Gpu> {
        if let Some(g) = this.gpu.get(cx) {
            return g;
        }
        let g = crate::webgpu::Gpu::new(cx, this.profile.clone());
        this.gpu.set(cx, Some(g));
        g
    }
    /// `NavigatorBluetooth.bluetooth`: цель событий `Bluetooth`, один объект на `Navigator`.
    fn bluetooth<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::event_target::EventTargetImpl> {
        if let Some(b) = this.bluetooth.get(cx) {
            return b;
        }
        let b = crate::event_target::EventTargetImpl::new_bluetooth(cx, this.profile.features.bluetooth.as_ref().is_some_and(|b| b.availability));
        this.bluetooth.set(cx, Some(b));
        b
    }
    /// `getBattery()` ([`crate::battery`]).
    fn get_battery<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        crate::battery::get_battery(cx, &this.modules, this.profile.features.battery.as_ref(), this)
    }
    /// `NavigatorClipboard.clipboard`: цель событий `Clipboard`, один объект на `Navigator`.
    fn clipboard<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::event_target::EventTargetImpl> {
        if let Some(c) = this.clipboard.get(cx) {
            return c;
        }
        let c = crate::event_target::EventTargetImpl::new(cx, "Clipboard");
        this.clipboard.set(cx, Some(c));
        c
    }
    /// `serviceWorker`: контейнер окна ([`crate::service_worker`]).
    fn service_worker<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, crate::event_target::EventTargetImpl>> {
        crate::service_worker::container(cx, this.window.get(cx))
    }
    /// `NavigatorScheduling.scheduling` (`core/frame/scheduling.h`): один объект на `Navigator`.
    fn scheduling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::Scheduling> {
        if let Some(s) = this.scheduling.get(cx) {
            return s;
        }
        let w = this.window.get(cx);
        let s = crate::Scheduling::new(cx, w);
        this.scheduling.set(cx, Some(s));
        s
    }
    /// `NavigatorPermissions.permissions`: один объект на `Navigator` (и `WorkerNavigator`).
    fn permissions<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::permissions::Permissions> {
        if let Some(p) = this.permissions.get(cx) {
            return p;
        }
        let p = crate::permissions::Permissions::new(cx, this.profile.clone());
        this.permissions.set(cx, Some(p));
        p
    }
    /// `NavigatorStorage.storage`: один объект на `Navigator` (и `WorkerNavigator`).
    fn storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::storage_manager::StorageManager> {
        if let Some(s) = this.storage.get(cx) {
            return s;
        }
        let w = this.window.get(cx);
        let s = crate::storage_manager::StorageManager::new(cx, this.profile.clone(), w, this.worker_opaque);
        this.storage.set(cx, Some(s));
        s
    }
    /// `NavigatorStorageQuota.webkitTemporaryStorage`: тот же объект, что у `webkitPersistentStorage`.
    fn webkit_temporary_storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::storage_manager::DeprecatedStorageQuota> {
        if let Some(q) = this.quota.get(cx) {
            return q;
        }
        let w = this.window.get(cx);
        let q = crate::storage_manager::DeprecatedStorageQuota::new(cx, this.profile.clone(), w);
        this.quota.set(cx, Some(q));
        q
    }
    fn webkit_persistent_storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::storage_manager::DeprecatedStorageQuota> {
        Self::webkit_temporary_storage(this, cx)
    }
    fn user_agent_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NavigatorUaData> {
        let agent = crate::agent();
        if let Some(d) = this.ua_data.get(cx).filter(|d| d.agent == agent) {
            return d;
        }
        let d = Gc::new(
            cx,
            NavigatorUaData {
                wrapper: WrapperSlot::new(),
                profile: this.profile.clone(),
                agent,
                window: Member::empty(),
            },
        );
        d.window.set(cx, this.window.get(cx));
        this.ua_data.set(cx, Some(d));
        d
    }
}

/// `NavigatorUAData` (`navigator.userAgentData`).
#[derive(Trace)]
pub struct NavigatorUaData {
    wrapper: WrapperSlot,
    #[no_trace]
    profile: Arc<Profile>,
    /// Команда отладчика, при которой объект создан: прежний объект держит прежние значения.
    #[no_trace]
    agent: Option<Arc<AgentOverride>>,
    /// Окно (у воркера нет): его политика разрешает высокоэнтропийные значения.
    window: Member<Window>,
}

impl NavigatorUaData {
    fn values(&self) -> UaData {
        self.agent.as_ref().and_then(|a| a.ua_data()).unwrap_or_else(|| ua_data(&self.profile))
    }
}

impl Wrappable for NavigatorUaData {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavigatorUAData"
    }
}

/// Метаданные UA профиля; подсказки не посылаются — пустые (Chrome 157: `brands` [], `mobile` false, `platform` "").
fn ua_data(p: &Profile) -> UaData {
    derive::ua_data(p).unwrap_or_default()
}

fn brand_versions(pairs: Vec<(String, String)>) -> Vec<NavigatorUABrandVersion> {
    pairs
        .into_iter()
        .map(|(brand, version)| NavigatorUABrandVersion {
            brand: Some(brand),
            version: Some(version),
        })
        .collect()
}

/// Низкоэнтропийные значения (UA-CH «getHighEntropyValues» шаг 1, `toJSON`):
/// `brands`, `mobile`, `platform`.
fn low_entropy(ua: UaData) -> UADataValues {
    UADataValues {
        brands: Some(brand_versions(ua.brands)),
        mobile: Some(ua.mobile),
        platform: Some(ua.platform),
        architecture: None,
        bitness: None,
        form_factors: None,
        full_version_list: None,
        model: None,
        platform_version: None,
        ua_full_version: None,
        wow64: None,
    }
}

impl NavigatorUADataMethods<Dom> for NavigatorUaData {
    /// UA-CH: один и тот же замороженный массив.
    fn brands<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<NavigatorUABrandVersion> {
        brand_versions(this.values().brands)
    }
    fn mobile<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.values().mobile
    }
    fn platform<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.values().platform
    }
    /// UA-CH: промис исполняется отдельной задачей (Chrome 157: после микрозадач
    /// вызывающей задачи, до таймера 0 мс, поставленного после вызова).
    fn get_high_entropy_values<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        hints: Vec<String>,
    ) -> Fallible<JsPromise<'s>> {
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        // Blink `AllowedToCollectHighEntropyValues`: возможность `ch-ua-high-entropy-values`
        // документа в момент вызова; иначе — только `brands`, `mobile`, `platform`.
        let allowed = match this.window.get(cx) {
            Some(w) => crate::permissions_policy::feature_enabled(cx, &w, "ch-ua-high-entropy-values"),
            None => true,
        };
        let hints = if allowed { hints } else { Vec::new() };
        let pending = Gc::new(
            cx,
            PendingValues {
                promise: TracedPromise::empty(),
                owner: Member::empty(),
            },
        );
        pending.promise.set(cx, Some(promise));
        pending.owner.set(cx, Some(this));
        let pending = Root::new(pending);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let p = pending.get(cx);
            let owner = p.owner.get(cx).expect("владелец промиса");
            let promise = p.promise.get(cx).expect("промис");
            let values = high_entropy_values(owner.values(), &hints).to_object(cx);
            promise.resolve(cx, values.into())
        });
        Ok(promise)
    }
    /// Blink: объект `{brands, mobile, platform}` (UA-CH — словарь `UALowEntropyJSON`
    /// с этими членами; те же типы и порядок, что у `UADataValues`).
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        low_entropy(this.values()).to_object(cx)
    }
}

/// Промис `getHighEntropyValues` до задачи, которая его исполнит.
#[derive(Trace)]
struct PendingValues {
    promise: TracedPromise,
    owner: Member<NavigatorUaData>,
}

/// UA-CH: низкоэнтропийные значения и запрошенные подсказки, у которых есть
/// источник в метаданных `ua`; неизвестная подсказка пропускается. Порядок ключей
/// результата задаёт словарь `UADataValues` (ua_data_values.idl), не порядок запроса.
fn high_entropy_values(ua: UaData, hints: &[String]) -> UADataValues {
    let mut v = low_entropy(ua.clone());
    for h in hints {
        match h.as_str() {
            "architecture" => v.architecture = Some(ua.architecture.clone()),
            "bitness" => v.bitness = Some(ua.bitness.clone()),
            "model" => v.model = Some(ua.model.clone()),
            "platformVersion" => v.platform_version = Some(ua.platform_version.clone()),
            "uaFullVersion" => v.ua_full_version = Some(ua.full_version.clone()),
            "wow64" => v.wow64 = Some(ua.wow64),
            "formFactors" => v.form_factors = Some(ua.form_factors.clone()),
            "fullVersionList" => v.full_version_list = Some(brand_versions(ua.full_version_list.clone())),
            _ => {}
        }
    }
    v
}

/// `WorkerNavigator`: члены — те же методы `Navigator` (значения окна и воркера совпадают).
impl untra_bindings::WorkerNavigatorMethods<Dom> for Navigator {
    fn global_privacy_control<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        <Self as NavigatorMethods<Dom>>::global_privacy_control(this, cx)
    }
    fn permissions<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::permissions::Permissions> {
        <Self as NavigatorMethods<Dom>>::permissions(this, cx)
    }
    fn storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::storage_manager::StorageManager> {
        <Self as NavigatorMethods<Dom>>::storage(this, cx)
    }
    fn connection<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::NetworkInformation> {
        this.modules.connection(cx, &this.profile, this.window.get(cx))
    }
    fn user_agent<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::user_agent(this, cx)
    }
    fn app_version<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::app_version(this, cx)
    }
    fn platform<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::platform(this, cx)
    }
    fn app_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::app_name(this, cx)
    }
    fn app_code_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::app_code_name(this, cx)
    }
    fn product<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::product(this, cx)
    }
    fn language<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as NavigatorMethods<Dom>>::language(this, cx)
    }
    fn languages<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        <Self as NavigatorMethods<Dom>>::languages(this, cx)
    }
    fn is_languages_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        <Self as NavigatorMethods<Dom>>::is_languages_dirty(this, cx)
    }
    fn on_line<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        <Self as NavigatorMethods<Dom>>::on_line(this, cx)
    }
    fn hardware_concurrency<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        <Self as NavigatorMethods<Dom>>::hardware_concurrency(this, cx)
    }
    fn device_memory<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f32 {
        <Self as NavigatorMethods<Dom>>::device_memory(this, cx)
    }
    fn user_agent_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NavigatorUaData> {
        <Self as NavigatorMethods<Dom>>::user_agent_data(this, cx)
    }
}

#[cfg(test)]
mod tests {
    fn profile() -> untra_profile::Profile {
        untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля")
    }

    /// `formFactors` — тот же вывод, что у заголовка `sec-ch-ua-form-factors`; без запроса поля нет.
    #[test]
    fn form_factors_from_the_shared_derivation() {
        let mut p = profile();
        let v = super::high_entropy_values(super::ua_data(&p), &["formFactors".to_string()]);
        assert_eq!(v.form_factors, Some(vec!["Desktop".to_string()]));
        assert_eq!(super::ua_data(&p).header("sec-ch-ua-form-factors").as_deref(), Some("\"Desktop\""));
        assert!(super::high_entropy_values(super::ua_data(&p), &[]).form_factors.is_none());
        p.net.client_hints.mobile = true;
        let v = super::high_entropy_values(super::ua_data(&p), &["formFactors".to_string()]);
        assert_eq!(v.form_factors, Some(vec!["Mobile".to_string()]));
        assert_eq!(super::ua_data(&p).header("sec-ch-ua-form-factors").as_deref(), Some("\"Mobile\""));
    }

    /// Бренды и версии `userAgentData` у обоих профилей Windows; литералы Chromium (user_agent_utils.cc).
    #[test]
    fn brands_of_both_windows_profiles() {
        fn pairs(v: Option<Vec<super::NavigatorUABrandVersion>>) -> Vec<(String, String)> {
            v.unwrap().into_iter().map(|b| (b.brand.unwrap(), b.version.unwrap())).collect()
        }
        let want = |a: &[(&str, &str)]| a.iter().map(|(b, v)| (b.to_string(), v.to_string())).collect::<Vec<_>>();
        let hints = ["brands", "fullVersionList", "uaFullVersion"].map(String::from);
        let branded = untra_profile::load(include_str!("../../profile/examples/windows-x64-chrome157.json")).unwrap();
        let v = super::high_entropy_values(super::ua_data(&branded), &hints);
        assert_eq!(
            pairs(v.brands.clone()),
            want(&[("Not-A.Brand", "99"), ("Google Chrome", "157"), ("Chromium", "157")])
        );
        assert_eq!(
            pairs(v.full_version_list),
            want(&[
                ("Not-A.Brand", "99.0.0.0"),
                ("Google Chrome", "157.0.8103.79"),
                ("Chromium", "157.0.8103.79")
            ])
        );
        assert_eq!(v.ua_full_version.as_deref(), Some("157.0.8103.79"));
        assert_eq!(pairs(super::low_entropy(super::ua_data(&branded)).brands), pairs(v.brands));
        let v = super::high_entropy_values(super::ua_data(&profile()), &hints);
        assert_eq!(pairs(v.brands), want(&[("Chromium", "157"), ("Not-A.Brand", "99")]));
        assert_eq!(
            pairs(v.full_version_list),
            want(&[("Chromium", "157.0.8103.78"), ("Not-A.Brand", "99.0.0.0")])
        );
        assert_eq!(v.ua_full_version.as_deref(), Some("157.0.8103.78"));
    }
}
