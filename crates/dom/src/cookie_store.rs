// Перенесено из Chromium 157.0.8103.78: third_party/blink/renderer/modules/cookie_store/
// cookie_store.cc, cookie_change_event.cc (Copyright 2017 The Chromium Authors) и
// net/cookies/cookie_util.cc (`GetCookieDomainWithString`, Copyright 2012 The Chromium Authors).
// Use of this source code is governed by a BSD-style license that can be found in the LICENSE file
// (third_party/chromium-data/LICENSE).

//! Cookie Store API: `cookieStore` окна — чтение, запись и событие `change`.
//!
//! Хранилище — [`ScriptCookies`] хранилища документа (Blink `RestrictedCookieManager`): ответы —
//! задачи источника DOM manipulation, уведомления — его же канал. Нет хранилища, оно не умеет
//! Cookie Store API или кадр снят — `InvalidStateError`, как у Blink без `backend_`.
//!
//! Подписка есть, пока у объекта есть слушатели (любого типа: Blink `AddedEventListener` →
//! `StartObserving`, `RemovedEventListener` без слушателей → `StopObserving`).

use crate::cookies::{CookieChange, CookieChangeCause, ScriptCookie, ScriptCookies, ScriptSameSite, ScriptSetCookie};
use crate::events::{self, Event, Listeners, Target};
use crate::{Dom, Window};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, CookieInit, CookieListItem, CookieSameSite,
    CookieStoreDeleteOptions, CookieStoreGetOptions, CookieStoreMethods, EventTargetMethods,
};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{
    Error, Fallible, Gc, JsObject, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace, TracedPromise, Wrappable,
    WrapperSlot,
};
use untra_url::Url;

/// Нулевое `base::Time` (1601-01-01) в микросекундах от эпохи Unix: у cookie — «срока нет».
const NULL_TIME: i64 = -11_644_473_600_000_000;

#[derive(Trace)]
pub struct CookieStore {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    owner: Member<Window>,
    /// Blink `default_cookie_url_` ([`Window::cookie_url`]).
    #[no_trace]
    url: Url,
    /// Номер действующей подписки: сообщения прежних, ещё бывшие в пути, отбрасываются.
    #[no_trace]
    epoch: Cell<u64>,
    /// Blink `change_listener_receiver_`.
    #[no_trace]
    subscription: RefCell<Option<Box<dyn Send>>>,
}

#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

type Finish<T> = for<'a, 'i> fn(&mut Scope<'a, 'i>, T) -> Fallible<JsValue<'a>>;
type Reply<T> = Box<dyn FnOnce(T) + Send>;

impl CookieStore {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Gc<'s, CookieStore> {
        let url = window.cookie_url(cx);
        let store = Gc::new(
            cx,
            CookieStore {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                owner: Member::empty(),
                url,
                epoch: Cell::new(0),
                subscription: RefCell::new(None),
            },
        );
        store.owner.set(cx, Some(window));
        store
    }

    pub(crate) fn owner<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        self.owner.get(cx)
    }

    /// Blink `SecurityOrigin::CanAccessCookies`: происхождение прозрачное.
    fn can_access(&self, cx: &Scope<'_, '_>) -> bool {
        self.owner.get(cx).is_some_and(|w| w.opaque(cx).is_none()) && crate::address::url_origin(&self.url) != "null"
    }

    fn check_access(&self, cx: &Scope<'_, '_>) -> Fallible<()> {
        if self.can_access(cx) {
            return Ok(());
        }
        Err(Error::Dom { name: "SecurityError", message: "Access to the CookieStore API is denied in this context.".into() })
    }

    /// Хранилище документа; снятый кадр — нет (Blink `HeapMojoRemote` отвязан).
    fn jar(&self, cx: &mut Scope<'_, '_>) -> Option<Arc<dyn crate::CookieStore>> {
        let w = self.owner.get(cx)?;
        if w.is_closed(cx) {
            return None;
        }
        w.cookie_store().cloned()
    }

    /// Исполняет `f` с хранилищем и URL cookies документа (Blink `if (!backend_)`).
    fn with_backend<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&dyn ScriptCookies, &url::Url) -> R) -> Option<R> {
        let jar = self.jar(cx)?;
        let url = crate::address::to_boundary(&self.url)?;
        Some(f(jar.script_cookies()?, &url))
    }

    fn has_backend(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.with_backend(cx, |_, _| ()).is_some()
    }

    /// Blink `StopObserving`.
    fn unsubscribe(&self) {
        let old = self.subscription.borrow_mut().take();
        self.epoch.set(self.epoch.get() + 1);
        drop(old);
    }

    /// Blink `DoRead`: проверки и запрос.
    fn read<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        options: CookieStoreGetOptions,
        finish: Finish<Vec<ScriptCookie>>,
    ) -> Fallible<JsPromise<'s>> {
        self.check_access(cx)?;
        if let Some(url) = &options.url {
            let mut url = Url::join(&self.url, url);
            url.remove_fragment_identifier();
            if url.as_str() != self.url.as_str() {
                return Err(Error::Type("URL must match the document URL".into()));
            }
        }
        if !self.has_backend(cx) {
            return Err(went_away());
        }
        let name = options.name.as_deref().map(|n| strip(n).to_owned());
        let (promise, done) = pending(cx, finish)?;
        self.with_backend(cx, |b, url| b.list(url, name, done));
        Ok(promise)
    }

    /// Blink `DoWrite`.
    fn write<'s>(&self, cx: &mut Scope<'s, '_>, init: CookieInit, finish: Finish<bool>) -> Fallible<JsPromise<'s>> {
        self.check_access(cx)?;
        let jar = self.jar(cx);
        let registrable = |host: &str| jar.as_deref().and_then(|j| crate::submission::registrable_domain(j, host));
        let cookie = set_params(&self.url, init, &registrable)?;
        if !self.has_backend(cx) {
            return Err(went_away());
        }
        let (promise, done) = pending(cx, finish)?;
        self.with_backend(cx, |b, url| b.set(url, cookie, done));
        Ok(promise)
    }
}

fn went_away() -> Error {
    Error::Dom { name: "InvalidStateError", message: "CookieStore backend went away".into() }
}

/// Промис операции и ручка ответа хранилища: ответ — задача цикла, `finish` даёт исход. Ручка
/// отброшена — промис остаётся в ожидании (Blink: разрыв Mojo колбэк не зовёт).
fn pending<'s, T: Send + 'static>(
    cx: &mut Scope<'s, '_>,
    finish: Finish<T>,
) -> Fallible<(JsPromise<'s>, Reply<T>)> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let slot = Gc::new(cx, Pending { promise: TracedPromise::empty() });
    slot.promise.set(cx, Some(promise));
    let slot = Root::new(slot);
    let remote = event_loop::remote(cx, TaskSource::DomManipulation, move |cx, answer: Option<T>| {
        let (Some(answer), Some(p)) = (answer, slot.get(cx).promise.get(cx)) else {
            return Ok(());
        };
        match finish(cx, answer) {
            Ok(v) => p.resolve(cx, v),
            Err(e) => {
                let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
                p.reject(cx, v)
            }
        }
    });
    Ok((promise, Box::new(move |v| remote.deliver(v))))
}

/// Blink `GetAllForUrlToGetResult`.
fn first<'a>(cx: &mut Scope<'a, '_>, cookies: Vec<ScriptCookie>) -> Fallible<JsValue<'a>> {
    match cookies.into_iter().next() {
        Some(c) => Ok(list_item(c, false).to_object(cx).into()),
        None => Ok(JsValue::null(cx)),
    }
}

/// Blink `GetAllForUrlToGetAllResult`.
fn all<'a>(cx: &mut Scope<'a, '_>, cookies: Vec<ScriptCookie>) -> Fallible<JsValue<'a>> {
    let mut items = Vec::with_capacity(cookies.len());
    for c in cookies {
        items.push(list_item(c, false).to_object(cx).into());
    }
    Ok(JsObject::array(cx, &items).into())
}

/// Blink `OnSetCanonicalCookieResult`; приставку контекста у отложенного отказа Blink добавляет сам
/// `ScriptPromiseResolver`.
fn stored<'a>(cx: &mut Scope<'a, '_>, ok: bool, op: &str) -> Fallible<JsValue<'a>> {
    if ok {
        return Ok(JsValue::undefined(cx));
    }
    Err(Error::Type(format!(
        "Failed to execute '{op}' on 'CookieStore': Cookie was malformed and could not be stored, due to problem(s) while parsing."
    )))
}

fn set_done<'a>(cx: &mut Scope<'a, '_>, ok: bool) -> Fallible<JsValue<'a>> {
    stored(cx, ok, "set")
}

fn delete_done<'a>(cx: &mut Scope<'a, '_>, ok: bool) -> Fallible<JsValue<'a>> {
    stored(cx, ok, "delete")
}

/// Blink `StripHttpWhitespace`.
fn strip(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn starts_with_ignoring_case(s: &str, prefix: &str) -> bool {
    s.as_bytes().get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Срок записи, микросекунды от эпохи Unix (Blink `ToCookieParams`, `expiry_time`).
fn expiry(max_age: Option<i64>, expires: Option<f64>) -> Option<i64> {
    let time = match (max_age, expires) {
        (Some(s), _) if s <= 0 => i64::MIN,
        (Some(s), _) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX));
            now.saturating_add(s.saturating_mul(1_000_000))
        }
        // `as` усекает и насыщает, как `saturated_cast` в `base::Milliseconds(double)`.
        (None, Some(ms)) => (ms * 1000.0) as i64,
        (None, None) => return None,
    };
    (time != NULL_TIME).then_some(time)
}

/// Blink `ToCookieParams`: проверки в его порядке. `registrable` — регистрируемый домен хоста.
fn set_params(url: &Url, init: CookieInit, registrable: &dyn Fn(&str) -> Option<String>) -> Fallible<ScriptSetCookie> {
    let fail = |m: &str| Err(Error::Type(m.into()));
    let (name, value) = (strip(&init.name), strip(&init.value));
    if name.is_empty() && value.contains('=') {
        return fail("Cookie value cannot contain '=' if the name is empty");
    }
    if name.is_empty() && value.is_empty() {
        return fail("Cookie name and value both cannot be empty");
    }
    if name.contains('=') {
        return fail("Cookie name cannot contain '='");
    }
    let max_age = init.max_age.flatten();
    if max_age.is_some() && init.expires.is_some() {
        return fail("Cookie expires and maxAge cannot both be specified");
    }
    let expires = expiry(max_age, init.expires);
    if starts_with_ignoring_case(name, "__http-") {
        return fail("Cookies with \"__Http-\" prefix cannot be set using the CookieStore API.");
    }
    if starts_with_ignoring_case(name, "__host-http-") {
        return fail("Cookies with \"__Host-Http-\" prefix cannot be set using the CookieStore API.");
    }
    let host_prefix = starts_with_ignoring_case(name, "__host-");
    let mut domain = String::new();
    if let Some(d) = &init.domain {
        if host_prefix {
            return fail("Cookies with \"__Host-\" prefix cannot have a domain");
        }
        if d.starts_with('.') {
            return fail("Cookie domain cannot start with \".\"");
        }
        let d = d.to_ascii_lowercase();
        if !domain_matches(url.host(), &d, registrable) {
            return fail("Cookie domain must domain-match current host");
        }
        domain = format!(".{d}");
    }
    let mut path = init.path;
    if !path.is_empty() {
        if host_prefix && path != "/" {
            return fail("Cookies with \"__Host-\" prefix cannot have a non-\"/\" path");
        }
        if !path.starts_with('/') {
            return fail("Cookie path must start with \"/\"");
        }
        if !path.ends_with('/') {
            path.push('/');
        }
    }
    if !crate::address::trustworthy(url) || url.protocol() == "file" {
        return fail("Cannot modify a secure cookie on insecure origin");
    }
    let same_site = match init.same_site {
        CookieSameSite::Strict => ScriptSameSite::Strict,
        CookieSameSite::Lax => ScriptSameSite::Lax,
        CookieSameSite::None => ScriptSameSite::None,
    };
    Ok(ScriptSetCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain,
        path,
        expires,
        same_site,
        partitioned: init.partitioned,
    })
}

/// Chromium `GetCookieDomainWithString(url, "." + domain) != nullopt`: `host` — канонический хост
/// URL, `domain` — строчный, без ведущей точки.
fn domain_matches(host: &str, domain: &str, registrable: &dyn Fn(&str) -> Option<String>) -> bool {
    if host.ends_with("..") {
        return false;
    }
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return host.eq_ignore_ascii_case(domain);
    }
    if domain.contains('%') {
        return false;
    }
    let Some(canonical) = canonical_host(domain) else {
        return false;
    };
    let Some(site) = registrable(host) else {
        return host == domain;
    };
    registrable(&canonical).is_some_and(|d| d == site)
        && host.strip_suffix(canonical.as_str()).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Chromium `net::CanonicalizeHost` непустого хоста — разбором `http://<хост>/`; знаки, которые там
/// отделили бы хост или были бы срезаны до разбора, в хосте запрещены — отказ.
fn canonical_host(host: &str) -> Option<String> {
    let ipv6 = host.starts_with('[') && host.ends_with(']');
    let delimiter = |c: char| c <= ' ' || matches!(c, '/' | '\\' | '?' | '#' | '@') || (c == ':' && !ipv6);
    if host.is_empty() || host.chars().any(delimiter) {
        return None;
    }
    let url = Url::parse(&format!("http://{host}/"));
    (url.is_valid() && !url.host().is_empty()).then(|| url.host().to_owned())
}

/// Blink `CookieChangeEvent::ToCookieListItem`: у удалённой cookie нет `value` и `expires`.
fn list_item(c: ScriptCookie, deleted: bool) -> CookieListItem {
    let same_site = c.effective_same_site.or(c.same_site).map(|s| match s {
        ScriptSameSite::Strict => CookieSameSite::Strict,
        ScriptSameSite::Lax => CookieSameSite::Lax,
        ScriptSameSite::None => CookieSameSite::None,
    });
    CookieListItem {
        name: Some(c.name),
        value: (!deleted).then_some(c.value),
        domain: Some(c.domain.strip_prefix('.').map(str::to_owned)),
        path: Some(c.path),
        expires: (!deleted).then(|| c.expires.map(|us| us as f64 / 1000.0)),
        secure: Some(c.secure),
        same_site,
        partitioned: Some(c.partitioned),
    }
}

/// Blink `CookieChangeEvent::ToEventInfo`: `changed` и `deleted` события; `None` — событие не нужно.
fn event_info(change: CookieChange) -> Option<(Vec<CookieListItem>, Vec<CookieListItem>)> {
    match change.cause {
        CookieChangeCause::Inserted | CookieChangeCause::InsertedNoValueChangeOverwrite => {
            Some((vec![list_item(change.cookie, false)], Vec::new()))
        }
        CookieChangeCause::Explicit
        | CookieChangeCause::UnknownDeletion
        | CookieChangeCause::Expired
        | CookieChangeCause::Evicted
        | CookieChangeCause::ExpiredOverwrite => Some((Vec::new(), vec![list_item(change.cookie, true)])),
        CookieChangeCause::Overwrite | CookieChangeCause::InsertedNoChangeOverwrite => None,
    }
}

/// Приводит подписку к списку слушателей (Blink `StartObserving`, `StopObserving`).
pub(crate) fn refresh<'s>(cx: &mut Scope<'s, '_>, store: Gc<'s, CookieStore>) {
    if store.listeners.is_empty(cx) {
        store.unsubscribe();
        return;
    }
    if store.subscription.borrow().is_some() || !store.can_access(cx) || !store.has_backend(cx) {
        return;
    }
    let epoch = store.epoch.get();
    let root = Root::new(store);
    let sender = event_loop::channel(cx, TaskSource::DomManipulation, move |cx, change: CookieChange| {
        let store = root.get(cx);
        on_change(cx, store, epoch, change);
        Ok(())
    });
    let handle = store.with_backend(cx, |b, url| b.subscribe(url, Box::new(move |change| sender.send(change))));
    *store.subscription.borrow_mut() = handle;
}

/// Blink `CookieStore::OnCookieChange`.
fn on_change<'s>(cx: &mut Scope<'s, '_>, store: Gc<'s, CookieStore>, epoch: u64, change: CookieChange) {
    if store.epoch.get() != epoch {
        return;
    }
    if store.owner(cx).is_none_or(|w| w.is_closed(cx)) {
        store.unsubscribe();
        return;
    }
    let Some((changed, deleted)) = event_info(change) else {
        return;
    };
    let event = Event::cookie_change(cx, changed, deleted);
    events::dispatch(cx, Target::Cookies(store), event, None);
    // Слушатель `once` снят рассылкой.
    refresh(cx, store);
}

impl Wrappable for CookieStore {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CookieStore"
    }
}

impl CookieStoreMethods<Dom> for CookieStore {
    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<JsPromise<'s>> {
        Self::get_2(this, cx, CookieStoreGetOptions { name: Some(name), url: None })
    }

    fn get_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: CookieStoreGetOptions) -> Fallible<JsPromise<'s>> {
        if options.name.is_none() && options.url.is_none() {
            return Err(Error::Type("CookieStoreGetOptions must not be empty".into()));
        }
        this.read(cx, options, first)
    }

    fn get_all<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<JsPromise<'s>> {
        this.read(cx, CookieStoreGetOptions { name: Some(name), url: None }, all)
    }

    fn get_all_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: CookieStoreGetOptions) -> Fallible<JsPromise<'s>> {
        this.read(cx, options, all)
    }

    fn set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) -> Fallible<JsPromise<'s>> {
        this.write(cx, init(name, value), set_done)
    }

    fn set_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, cookie_init: CookieInit) -> Fallible<JsPromise<'s>> {
        this.write(cx, cookie_init, set_done)
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<JsPromise<'s>> {
        this.write(cx, removal(&name), delete_done)
    }

    fn delete_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: CookieStoreDeleteOptions) -> Fallible<JsPromise<'s>> {
        let init = CookieInit {
            domain: options.domain,
            path: options.path,
            partitioned: options.partitioned,
            ..removal(&options.name)
        };
        this.write(cx, init, delete_done)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
        refresh(cx, this);
    }
}

/// `CookieInit` с умолчаниями IDL.
fn init(name: String, value: String) -> CookieInit {
    CookieInit {
        name,
        value,
        domain: None,
        path: "/".into(),
        expires: None,
        same_site: CookieSameSite::Strict,
        partitioned: false,
        max_age: None,
    }
}

/// Blink `CookieStore::Delete`: запись с прошедшим сроком; безымянной нужно непустое значение.
fn removal(name: &str) -> CookieInit {
    let name = strip(name).to_owned();
    let value = if name.is_empty() { "deleted" } else { "" };
    CookieInit { expires: Some(0.0), ..init(name, value.into()) }
}

impl EventTargetMethods<Dom> for CookieStore {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Cookies(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Cookies(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        let r = events::dispatch_event(cx, Target::Cookies(this), event);
        refresh(cx, this);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Регистрируемый домен — две последние метки; `test` — публичный суффикс.
    fn two_labels(host: &str) -> Option<String> {
        let l: Vec<&str> = host.split('.').collect();
        (l.len() >= 2 && host.parse::<std::net::IpAddr>().is_err()).then(|| l[l.len() - 2..].join("."))
    }

    fn error(url: &str, i: CookieInit) -> String {
        match set_params(&Url::parse(url), i, &two_labels) {
            Err(Error::Type(m)) => m,
            other => panic!("{other:?}"),
        }
    }

    const URL: &str = "https://www.a.test/dir/page";

    /// Ожидания — по исходнику Blink (`ToCookieParams`).
    #[test]
    fn rejects_in_blink_order() {
        let i = |n: &str, v: &str| init(n.into(), v.into());
        assert_eq!(error(URL, i("", "a=b")), "Cookie value cannot contain '=' if the name is empty");
        assert_eq!(error(URL, i(" \t", " ")), "Cookie name and value both cannot be empty");
        assert_eq!(error(URL, i("a=b", "c")), "Cookie name cannot contain '='");
        let both = CookieInit { expires: Some(1.0), max_age: Some(Some(1)), ..i("__Http-a", "b") };
        assert_eq!(error(URL, both), "Cookie expires and maxAge cannot both be specified");
        assert_eq!(error(URL, i("__hTTp-a", "b")), "Cookies with \"__Http-\" prefix cannot be set using the CookieStore API.");
        assert_eq!(
            error(URL, i("__HOST-http-a", "b")),
            "Cookies with \"__Host-Http-\" prefix cannot be set using the CookieStore API."
        );
        let domain = |n: &str, d: &str| CookieInit { domain: Some(d.into()), ..i(n, "b") };
        assert_eq!(error(URL, domain("__Host-a", ".x")), "Cookies with \"__Host-\" prefix cannot have a domain");
        assert_eq!(error(URL, domain("a", ".a.test")), "Cookie domain cannot start with \".\"");
        assert_eq!(error(URL, domain("a", "b.test")), "Cookie domain must domain-match current host");
        assert_eq!(error(URL, domain("a", "")), "Cookie domain must domain-match current host");
        let path = |n: &str, p: &str| CookieInit { path: p.into(), ..i(n, "b") };
        assert_eq!(error(URL, path("__host-a", "/x")), "Cookies with \"__Host-\" prefix cannot have a non-\"/\" path");
        assert_eq!(error(URL, path("a", "x")), "Cookie path must start with \"/\"");
        let insecure = "Cannot modify a secure cookie on insecure origin";
        assert_eq!(error("http://a.test/", i("a", "b")), insecure);
        assert_eq!(error("file:///x", i("a", "b")), insecure);
    }

    #[test]
    fn normalizes_name_domain_and_path() {
        let i = CookieInit {
            domain: Some("A.Test".into()),
            path: "/dir".into(),
            expires: Some(1500.5),
            ..init("\t a ".into(), " b c ".into())
        };
        let c = set_params(&Url::parse(URL), i, &two_labels).unwrap();
        assert_eq!((c.name.as_str(), c.value.as_str()), ("a", "b c"));
        assert_eq!((c.domain.as_str(), c.path.as_str()), (".a.test", "/dir/"));
        assert_eq!(c.expires, Some(1_500_500));
        let empty = CookieInit { path: String::new(), ..init("a".into(), "b".into()) };
        assert_eq!(set_params(&Url::parse(URL), empty, &two_labels).unwrap().path, "");
    }

    /// Chromium `GetCookieDomainWithString`.
    #[test]
    fn matches_domain() {
        let m = |h: &str, d: &str| domain_matches(h, d, &two_labels);
        assert!(m("www.a.test", "a.test") && m("www.a.test", "www.a.test"));
        assert!(!m("a.test", "www.a.test") && !m("xa.test", "a.test") && !m("www.a.test", "test"));
        assert!(!m("www.a.test", "a%2etest") && !m("www.a.test", "a.test/") && !m("a.test..", "a.test.."));
        assert!(m("127.0.0.1", "127.0.0.1") && !m("127.0.0.1", "0.0.1") && m("[::1]", "[::1]"));
        assert!(m("localhost", "localhost") && !m("localhost", "x"));
    }

    #[test]
    fn expiry_time() {
        assert_eq!(expiry(None, None), None);
        assert_eq!(expiry(None, Some(0.0)), Some(0));
        assert_eq!(expiry(None, Some(NULL_TIME as f64 / 1000.0)), None);
        assert_eq!(expiry(None, Some(f64::MAX)), Some(i64::MAX));
        assert_eq!(expiry(Some(0), None), Some(i64::MIN));
        assert_eq!(expiry(Some(i64::MAX), None), Some(i64::MAX));
    }

    #[test]
    fn event_by_cause() {
        let cookie = ScriptCookie {
            name: "a".into(),
            value: "b".into(),
            domain: ".a.test".into(),
            path: "/".into(),
            expires: Some(1_500),
            secure: true,
            same_site: None,
            effective_same_site: Some(ScriptSameSite::Lax),
            partitioned: false,
        };
        let info = |cause| event_info(CookieChange { cookie: cookie.clone(), cause });
        let (changed, deleted) = info(CookieChangeCause::Inserted).unwrap();
        assert!(deleted.is_empty());
        assert_eq!(changed[0].value.as_deref(), Some("b"));
        assert_eq!(changed[0].domain, Some(Some("a.test".into())));
        assert_eq!(changed[0].expires, Some(Some(1.5)));
        assert!(matches!(changed[0].same_site, Some(CookieSameSite::Lax)));
        let (changed, deleted) = info(CookieChangeCause::ExpiredOverwrite).unwrap();
        assert!(changed.is_empty());
        assert!(deleted[0].value.is_none() && deleted[0].expires.is_none());
        assert!(info(CookieChangeCause::Overwrite).is_none());
        assert!(info(CookieChangeCause::InsertedNoChangeOverwrite).is_none());
    }
}
