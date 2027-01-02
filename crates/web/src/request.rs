//! `Request` (Fetch Standard §6.3): URL, метод, заголовки (охранник `request` или
//! `request-no-cors`), режимы, тело и миксин Body; логика `init` конструктора — [`InitData`].

use crate::blob_url::{Captured, capture};
use crate::body::{self, Body, Extracted, Kind, Plan, Source};
use crate::streams::{ReadableStream, abort_signals};
use crate::fetch::{self, RequestData};
use crate::headers::init_pairs;
use crate::{Blob, FormData, Guard, Headers};
use untra_bindings::{
    DomTypes, ReferrerPolicy, RequestInit, RequestCache, RequestCredentials, RequestDestination, RequestDuplex, RequestMethods,
    RequestMode, RequestOrString, RequestRedirect,
};
use untra_js::{AnyGc, Error, Fallible, Gc, GcCell, JsPromise, Member, Scope, Trace, TracedRef, Wrappable, WrapperSlot};
use untra_url::Origin;

struct State {
    method: String,
    url: String,
    mode: RequestMode,
    credentials: RequestCredentials,
    cache: RequestCache,
    redirect: RequestRedirect,
    referrer: String,
    referrer_policy: ReferrerPolicy,
    integrity: String,
    keepalive: bool,
    /// Blink `kCorsWithForcedPreflight`: режим тела-потока; наружу виден как `cors`.
    preflight: bool,
    /// Запись хранилища у URL `blob:` (Blink `PublicURLManager::Resolve`, `core/fetch/request.cc:413`): берётся конструктором,
    /// отзыв URL до `fetch()` ей не мешает.
    blob: Option<Captured>,
    body: Body,
    /// Размер тела по Blink ([`body::BodyInit::extract_sized`]) для квоты keepalive.
    body_size: u64,
}

#[derive(Trace)]
pub struct Request {
    wrapper: WrapperSlot,
    headers: Member<Headers>,
    /// `body`: поток тела (`[SameObject]`), создаётся при первом чтении или из конструктора.
    stream: Member<ReadableStream>,
    /// `signal` (`[SameObject]`): `AbortSignal` от [`crate::AbortSignals::dependent`]; без связи с `dom` — нет.
    signal: TracedRef,
    #[no_trace]
    state: GcCell<State>,
}

impl Wrappable for Request {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Request"
    }
}

/// Значения `RequestInit` (всё необязательное), уже приведённые генератором.
#[derive(Default)]
pub struct InitData {
    pub method: Option<String>,
    pub headers: Option<Vec<(String, String)>>,
    pub body: Option<Extracted>,
    pub referrer: Option<String>,
    pub referrer_policy: Option<ReferrerPolicy>,
    pub mode: Option<RequestMode>,
    pub credentials: Option<RequestCredentials>,
    pub cache: Option<RequestCache>,
    pub redirect: Option<RequestRedirect>,
    pub integrity: Option<String>,
    pub keepalive: Option<bool>,
    /// В словаре есть член, которого нет среди полей (`priority`, `privateToken`, `targetAddressSpace`).
    pub other: bool,
}

impl InitData {
    /// Blink `AreAnyMembersPresent` (`request.cc`) без тела, `signal` и `duplex`.
    fn any_present(&self) -> bool {
        self.method.is_some()
            || self.headers.is_some()
            || self.body.is_some()
            || self.referrer.is_some()
            || self.referrer_policy.is_some()
            || self.mode.is_some()
            || self.credentials.is_some()
            || self.cache.is_some()
            || self.redirect.is_some()
            || self.integrity.is_some()
            || self.keepalive.is_some()
            || self.other
    }
}

fn valid_method(m: &str) -> bool {
    !m.is_empty() && m.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Fetch «normalize a method»: `DELETE GET HEAD OPTIONS POST PUT` — в верхний регистр.
fn normalize_method(m: &str) -> String {
    let up = m.to_ascii_uppercase();
    if ["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"].contains(&up.as_str()) { up } else { m.to_string() }
}

impl Request {
    /// Fetch «new Request(input, init)» с текстами Blink.
    pub fn create<'s>(cx: &mut Scope<'s, '_>, input: RequestInput<'s>, mut init: InitData) -> Fallible<Gc<'s, Request>> {
        let body = init.body.take().map(Source::bytes);
        Request::create_inner(cx, input, init, body, false, None)
    }

    /// `AbortSignal` запроса (`signal`): за ним следует `fetch(request)`.
    pub fn abort_signal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.signal.get(cx).and_then(|v| v.as_any_gc(cx))
    }

    /// Fetch «create a dependent abort signal» из `[source]` (Blink `AbortSignal(script_state, signals)`).
    fn follow<'s>(cx: &mut Scope<'s, '_>, r: Gc<'s, Request>, source: Option<AnyGc<'s>>) {
        if let Some(hook) = abort_signals() {
            let signal = hook.dependent(cx, source.into_iter().collect());
            r.signal.set(cx, signal);
        }
    }

    /// `create` с телом `body` (`init.body` уже вынут); `duplex_missing` — в `init` нет `duplex`;
    /// `signal` — `init.signal`, если член есть (`null` — без сигнала, а не сигнал `input`).
    fn create_inner<'s>(
        cx: &mut Scope<'s, '_>,
        input: RequestInput<'s>,
        init: InitData,
        body: Option<Source<'s>>,
        duplex_missing: bool,
        signal: Option<Option<AnyGc<'s>>>,
    ) -> Fallible<Gc<'s, Request>> {
        let init_body = body.is_some();
        let reset = init_body || !duplex_missing || signal.is_some() || init.any_present();
        // Начальные значения: из строки — по умолчанию, из `Request` — его.
        let (mut s, mut list, input_body) = match input {
            RequestInput::Url(u) => {
                let Some(p) = fetch::parse_url(cx, &u) else {
                    return Err(Error::Type(format!("Failed to parse URL from {u}")));
                };
                if !p.user().is_empty() || !p.pass().is_empty() {
                    return Err(Error::Type(format!("Request cannot be constructed from a URL that includes credentials: {u}")));
                }
                let blob = p.protocol_is("blob").then(|| capture(&fetch::security_origin(cx), p.as_str()));
                let s = State {
                    method: "GET".into(),
                    url: p.as_str().to_string(),
                    mode: RequestMode::Cors,
                    credentials: RequestCredentials::SameOrigin,
                    cache: RequestCache::Default,
                    redirect: RequestRedirect::Follow,
                    referrer: "about:client".into(),
                    referrer_policy: ReferrerPolicy::Empty,
                    integrity: String::new(),
                    keepalive: false,
                    preflight: false,
                    blob,
                    body: Body::default(),
                    body_size: 0,
                };
                (s, Vec::new(), None)
            }
            RequestInput::Request(r) => {
                let (locked, disturbed) = body::flags_of(cx, &r.stream);
                let used = r.state.with(cx, |s| s.body.is_used(disturbed)) || locked;
                // Тело из `init` заменяет тело `input`: использованный `input` годится.
                if used && !init_body {
                    return Err(Error::Type("Cannot construct a Request with a Request object that has already been used.".into()));
                }
                let h = Headers::list(r.headers.get(cx).expect("заголовки запроса"), cx);
                let mut s = r.state.with(cx, |s| State {
                    method: s.method.clone(),
                    url: s.url.clone(),
                    mode: s.mode,
                    credentials: s.credentials,
                    cache: s.cache,
                    redirect: s.redirect,
                    referrer: s.referrer.clone(),
                    referrer_policy: s.referrer_policy,
                    integrity: s.integrity.clone(),
                    keepalive: s.keepalive,
                    preflight: s.preflight,
                    blob: s.blob.clone(),
                    body: Body::default(),
                    body_size: 0,
                });
                // Непустой `init` (Blink `AreAnyMembersPresent`) сбрасывает реферер и его политику.
                if reset {
                    s.referrer = "about:client".into();
                    s.referrer_policy = ReferrerPolicy::Empty;
                }
                (s, h, Some(r))
            }
        };
        // Blink: сигнал `input`, его заменяет `init.signal`, если член есть.
        let source = match signal {
            Some(s) => s,
            None => input_body.and_then(|r| Request::abort_signal(r, cx)),
        };
        if init.mode == Some(RequestMode::Navigate) {
            return Err(Error::Type("Cannot construct a Request with a RequestInit whose mode member is set as 'navigate'.".into()));
        }
        if let Some(r) = init.referrer {
            s.referrer = if r.is_empty() {
                String::new()
            } else {
                let Some(u) = fetch::parse_url(cx, &r) else {
                    return Err(Error::Type(format!("Referrer '{r}' is not a valid URL.")));
                };
                // Blink: `about:client` или другой origin — `client`. Непрозрачный origin
                // не равен никакому другому (у Chrome он уникален).
                let origin = Origin::from_url(&fetch::base_kurl(cx));
                let same_origin = !origin.is_opaque() && origin == Origin::from_url(&u);
                let client = u.protocol_is("about") && u.host().is_empty() && u.path() == "client";
                if client || !same_origin {
                    "about:client".into()
                } else {
                    u.as_str().to_string()
                }
            };
        }
        s.referrer_policy = init.referrer_policy.unwrap_or(s.referrer_policy);
        s.mode = init.mode.unwrap_or(s.mode);
        s.credentials = init.credentials.unwrap_or(s.credentials);
        s.cache = init.cache.unwrap_or(s.cache);
        s.redirect = init.redirect.unwrap_or(s.redirect);
        s.integrity = init.integrity.unwrap_or(s.integrity);
        s.keepalive = init.keepalive.unwrap_or(s.keepalive);
        if s.cache == RequestCache::OnlyIfCached && s.mode != RequestMode::SameOrigin {
            return Err(Error::Type("'only-if-cached' can be set only with 'same-origin' mode".into()));
        }
        if let Some(m) = init.method {
            if !valid_method(&m) {
                return Err(Error::Type(format!("'{m}' is not a valid HTTP method.")));
            }
            if ["CONNECT", "TRACE", "TRACK"].iter().any(|f| m.eq_ignore_ascii_case(f)) {
                return Err(Error::Type(format!("'{m}' HTTP method is unsupported.")));
            }
            s.method = normalize_method(&m);
        }
        if s.mode == RequestMode::NoCors && !["GET", "HEAD", "POST"].contains(&s.method.as_str()) {
            return Err(Error::Type(format!("'{}' is unsupported in no-cors mode.", s.method)));
        }
        let guard = if s.mode == RequestMode::NoCors { Guard::RequestNoCors } else { Guard::Request };
        if let Some(h) = init.headers {
            list = h;
        }
        let headers = Headers::with_pairs(cx, guard, list)?;
        if (init_body || input_body.is_some_and(|r| r.state.with(cx, |s| s.body.data.is_some() || s.body.streamed)))
            && matches!(s.method.as_str(), "GET" | "HEAD")
        {
            return Err(Error::Type("Request with GET/HEAD method cannot have body.".into()));
        }
        let mut new_stream = None;
        if let Some(Source::Stream(st)) = body {
            if init.keepalive == Some(true) {
                return Err(Error::Type("Keepalive request cannot have a ReadableStream body.".into()));
            }
            let (locked, disturbed) = st.body_flags(cx);
            if disturbed {
                return Err(Error::Type("The provided ReadableStream is disturbed".into()));
            }
            if locked {
                return Err(Error::Type("The provided ReadableStream is locked".into()));
            }
            if duplex_missing {
                return Err(Error::Type("The `duplex` member must be specified for a request with a streaming body".into()));
            }
            if !matches!(s.mode, RequestMode::SameOrigin | RequestMode::Cors) {
                return Err(Error::Type("If request is made from ReadableStream, mode should be\"same-origin\" or \"cors\"".into()));
            }
            s.preflight = true;
            s.body = Body::from_stream();
            new_stream = Some(st);
        } else if let Some(Source::Unread(u)) = body {
            if let Some(t) = &u.content_type {
                Headers::append_if_absent(headers, cx, "Content-Type", t);
            }
            s.body = Body::from_stream();
            new_stream = Some(body::unread_stream(cx));
        } else if let Some(Source::Bytes(b, size)) = body {
            if let Some(t) = &b.content_type {
                Headers::append_if_absent(headers, cx, "Content-Type", t);
            }
            s.body = Body::from_bytes(b.bytes);
            s.body_size = size;
        } else if let Some(r) = input_body {
            // Тело входного запроса переходит к новому: тот — «использован».
            let (locked, disturbed) = body::flags_of(cx, &r.stream);
            match r.state.with(cx, |st| st.body.start_read(locked, disturbed)) {
                Ok(Plan::Bytes(Some(d))) => {
                    body::mark_consumed(cx, &r.stream);
                    s.body = Body { data: Some(d), used: false, streamed: false };
                    s.body_size = r.state.with(cx, |st| st.body_size);
                }
                Ok(Plan::Stream) => {
                    r.state.with(cx, |st| st.body.used = true);
                    s.body = Body::from_stream();
                    // Blink `CreateProxy`: у входного запроса остаётся прежний поток (занят), у нового — свой.
                    let old = r.stream.get(cx).expect("поток тела");
                    let [a, b] = ReadableStream::body_tee(old, cx)?;
                    ReadableStream::body_close_lock_disturb(b, cx);
                    new_stream = Some(a);
                }
                _ => {}
            }
        }
        let r = Request::assemble(cx, headers, s);
        r.stream.set(cx, new_stream);
        Request::follow(cx, r, source);
        Ok(r)
    }

    fn assemble<'s>(cx: &mut Scope<'s, '_>, headers: Gc<'s, Headers>, s: State) -> Gc<'s, Request> {
        let r = Gc::new(cx, Request {
                wrapper: WrapperSlot::new(),
                headers: Member::empty(),
                stream: Member::empty(),
                signal: TracedRef::empty(),
                state: GcCell::new(s),
            },);
        r.headers.set(cx, Some(headers));
        r
    }

    /// Размер тела по Blink (`EncodedFormData::SizeInBytes`).
    pub(crate) fn body_size(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> u64 {
        this.state.with(cx, |s| s.body_size)
    }

    /// Запрос как данные, запись хранилища его `blob:` и можно ли отправить его тело. Потоковая выгрузка Chrome — только HTTP/2 и
    /// HTTP/3 (`ERR_H2_OR_QUIC_REQUIRED`), здесь — ошибка сети; она же у непрочитанного файла.
    pub(crate) fn take_data(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Fallible<(RequestData, Option<Captured>, bool)> {
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        let plan = this
            .state
            .with(cx, |s| s.body.start_read(locked, disturbed))
            .map_err(|_| Error::Type("Cannot fetch with a Request object whose body has been used".into()))?;
        let (body, sendable) = match plan {
            Plan::Bytes(b) => {
                body::mark_consumed(cx, &this.stream);
                (b, true)
            }
            Plan::Stream => (None, false),
        };
        let headers = Headers::list(this.headers.get(cx).expect("заголовки запроса"), cx);
        let (data, blob) = this.state.with(cx, |s| (RequestData {
            url: s.url.clone(),
            method: s.method.clone(),
            headers,
            body: body.map(|b| b.to_vec()),
            mode: s.mode,
            credentials: s.credentials,
            cache: s.cache,
            redirect: s.redirect,
            referrer: s.referrer.clone(),
            referrer_policy: s.referrer_policy,
            integrity: s.integrity.clone(),
            keepalive: s.keepalive,
        }, s.blob.clone()));
        Ok((data, blob, sendable))
    }

    fn read<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: Kind) -> Fallible<JsPromise<'s>> {
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        let mime = Headers::get_value(this.headers.get(cx).expect("заголовки запроса"), cx, "content-type");
        let free = !locked && !this.state.with(cx, |s| s.body.is_used(disturbed));
        if free && body::lacks_boundary(kind, mime.as_deref()) {
            return body::invalid_mime(cx);
        }
        let plan = this.state.with(cx, |s| s.body.start_read(locked, disturbed)).map_err(|m| Error::Type(m.into()))?;
        match plan {
            Plan::Bytes(data) => {
                body::mark_consumed(cx, &this.stream);
                body::read(cx, data, kind, mime, "Request")
            }
            Plan::Stream => {
                let stream = this.stream.get(cx).expect("поток тела");
                body::read_stream(cx, stream, kind, mime, "Request", None)
            }
        }
    }
}

/// Первый аргумент конструктора.
pub enum RequestInput<'s> {
    Url(String),
    Request(Gc<'s, Request>),
}

impl<D: DomTypes<Request = Request, Headers = Headers, Blob = Blob, FormData = FormData, ReadableStream = ReadableStream>> RequestMethods<D> for Request {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, input: RequestOrString<'s, D>, init: RequestInit<'s>) -> Fallible<Gc<'s, Self>> {
        let input = match input {
            RequestOrString::Request(r) => RequestInput::Request(r),
            RequestOrString::String(s) => RequestInput::Url(s),
        };
        let body = body::extract_source(cx, init.body)?;
        let duplex_missing = init.duplex.is_none();
        let data = InitData {
            method: init.method,
            headers: init.headers.map(|h| init_pairs(Some(h))).transpose()?,
            body: None,
            referrer: init.referrer,
            referrer_policy: init.referrer_policy,
            mode: init.mode,
            credentials: init.credentials,
            cache: init.cache,
            redirect: init.redirect,
            integrity: init.integrity,
            keepalive: init.keepalive,
            other: init.priority.is_some() || init.private_token.is_some() || init.target_address_space.is_some(),
        };
        Request::create_inner(cx, input, data, body, duplex_missing, init.signal)
    }

    fn method<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.method.clone())
    }

    fn url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.url.clone())
    }

    fn headers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Headers> {
        this.headers.get(cx).expect("заголовки запроса")
    }

    fn destination<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> RequestDestination {
        RequestDestination::Empty
    }

    fn referrer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.referrer.clone())
    }

    fn referrer_policy<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> ReferrerPolicy {
        this.state.with(cx, |s| s.referrer_policy)
    }

    fn mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RequestMode {
        this.state.with(cx, |s| s.mode)
    }

    fn credentials<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RequestCredentials {
        this.state.with(cx, |s| s.credentials)
    }

    fn cache<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RequestCache {
        this.state.with(cx, |s| s.cache)
    }

    fn redirect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RequestRedirect {
        this.state.with(cx, |s| s.redirect)
    }

    fn integrity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.integrity.clone())
    }

    fn keepalive<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.keepalive)
    }

    /// Признаки навигации есть только у запроса навигации (событие `fetch` сервис-воркера);
    /// запрос, созданный страницей, — `false`.
    fn is_reload_navigation<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }

    fn is_history_navigation<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }

    fn signal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        Request::abort_signal(this, cx)
    }

    fn duplex<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> RequestDuplex {
        RequestDuplex::Half
    }

    fn clone<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Request>> {
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        let s = this
            .state
            .with(cx, |s| {
                s.body.duplicate(locked, disturbed).map(|b| State {
                    method: s.method.clone(),
                    url: s.url.clone(),
                    mode: s.mode,
                    credentials: s.credentials,
                    cache: s.cache,
                    redirect: s.redirect,
                    referrer: s.referrer.clone(),
                    referrer_policy: s.referrer_policy,
                    integrity: s.integrity.clone(),
                    keepalive: s.keepalive,
                    preflight: s.preflight,
                    blob: s.blob.clone(),
                    body: b,
                    body_size: s.body_size,
                })
            })
            .map_err(|()| Error::Type("Request body is already used".into()))?;
        let branches = if s.body.streamed { Some(ReadableStream::body_tee(this.stream.get(cx).expect("поток тела"), cx)?) } else { None };
        let headers = Headers::duplicate(this.headers.get(cx).expect("заголовки запроса"), cx);
        let copy = Request::assemble(cx, headers, s);
        if let Some([a, b]) = branches {
            this.stream.set(cx, Some(a));
            copy.stream.set(cx, Some(b));
        } else {
            // Blink `BodyStreamBuffer::Tee` (`ReleaseHandle`): отданный странице поток занят и
            // закрыт, `body` после `clone()` — новый поток тех же байт.
            body::mark_consumed(cx, &this.stream);
            this.stream.set(cx, None);
        }
        // Blink `Request::clone`: новый сигнал, зависимый от сигнала исходного.
        let source = Request::abort_signal(this, cx);
        Request::follow(cx, copy, source);
        Ok(copy)
    }

    fn body_used<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let (_, disturbed) = body::flags_of(cx, &this.stream);
        this.state.with(cx, |s| s.body.is_used(disturbed))
    }

    fn body<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, D::ReadableStream>> {
        let (data, used) = this.state.with(cx, |s| (s.body.data.clone(), s.body.used));
        body::stream_of(cx, &this.stream, data, used)
    }

    fn text_stream<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, D::ReadableStream>> {
        let (data, used) = this.state.with(cx, |s| (s.body.data.clone(), s.body.used));
        body::text_stream(cx, &this.stream, data, used)
    }

    fn array_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Request::read(this, cx, Kind::ArrayBuffer)
    }

    fn blob<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Request::read(this, cx, Kind::Blob)
    }

    fn bytes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Request::read(this, cx, Kind::Bytes)
    }

    fn form_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Request::read(this, cx, Kind::FormData)
    }

    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Request::read(this, cx, Kind::Text)
    }

    fn json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Request::read(this, cx, Kind::Json)
    }
}
