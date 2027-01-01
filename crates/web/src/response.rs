//! `Response` (Fetch Standard §6.4): статус, заголовки (охранник `response`), тело и
//! миксин Body. `body` — `ReadableStream` (`body.rs`): из конструктора или лениво над байтами.

use crate::body::{self, Body, Extracted, Kind, Plan, Source};
use crate::streams::{ReadableStream, ReadableStreamDefaultReader};
use crate::fetch;
use crate::fetcher::FetchBody;
use crate::headers::init_pairs;
use crate::{Blob, FormData, Guard, Headers};
use untra_bindings::{DomTypes, ResponseInit, ResponseMethods, ResponseType};
use untra_js::{Error, Fallible, Gc, GcCell, JsPromise, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot};

/// Что видит потоковая компиляция WebAssembly у ответа ([`Response::wasm_state`]).
pub(crate) struct WasmState {
    pub(crate) ok: bool,
    /// Значение `Content-Type` (Blink `Response::ContentType`: все значения через «, »).
    pub(crate) content_type: Option<String>,
    pub(crate) locked: bool,
    pub(crate) used: bool,
    /// «null body» (Blink: нет `BodyBuffer`).
    pub(crate) null_body: bool,
    pub(crate) url: String,
}

/// Начатая загрузка тела ([`Response::start_loading`]): байты или читатель потока.
pub(crate) struct Loading<'s> {
    pub(crate) plan: Plan,
    pub(crate) reader: Option<Gc<'s, ReadableStreamDefaultReader>>,
    pub(crate) fetch: Option<Gc<'s, FetchBody>>,
}

struct State {
    status: u16,
    status_text: String,
    kind: ResponseType,
    url: String,
    redirected: bool,
    body: Body,
}

#[derive(Trace)]
pub struct Response {
    wrapper: WrapperSlot,
    headers: Member<Headers>,
    /// Только `fetch()` (с сигналом или с телом из сети): причина срыва и связь с вызовом,
    /// общие с `clone()`.
    fetch: Member<FetchBody>,
    /// `body`: поток тела (`[SameObject]`), создаётся при первом чтении или из конструктора.
    stream: Member<ReadableStream>,
    /// Непрозрачный ответ `fetch()`: тело из сети, странице не видное (Fetch «internal
    /// response»). Держит загрузку, пока жив ответ (Blink: `BodyStreamBuffer` внутреннего
    /// ответа; собран — канал данных закрыт).
    internal: Member<ReadableStream>,
    #[no_trace]
    state: GcCell<State>,
}

impl Wrappable for Response {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Response"
    }
}

/// Fetch «reason-phrase»: HTAB, SP, VCHAR, obs-text.
fn valid_status_text(s: &str) -> bool {
    s.chars().all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}'))
}

impl Response {
    pub(crate) fn has_unread_body<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let (_, disturbed) = body::flags_of(cx, &this.stream);
        this.state.with(cx, |s| !s.body.is_used(disturbed) && s.body.data.as_ref().is_some_and(|d| !d.is_empty()))
    }

    /// Ответ `fetch()` с телом из сети: байты, пришедшие с заголовками (`None` — тела нет).
    pub(crate) fn take_network_body<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
    ) -> Option<std::sync::Arc<[u8]>> {
        this.state.with(cx, |s| s.body.data.take())
    }

    /// Тело ответа `fetch()` — поток из сети.
    pub(crate) fn set_network_stream<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, ReadableStream>,
    ) {
        this.state.with(cx, |s| s.body = Body::from_stream());
        this.stream.set(cx, Some(stream));
    }

    /// Тело непрозрачного ответа `fetch()` — поток из сети, странице не видный.
    pub(crate) fn set_internal_stream<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        stream: Gc<'s, ReadableStream>,
    ) {
        this.internal.set(cx, Some(stream));
    }

    pub(crate) fn set_fetch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, body: Gc<'s, FetchBody>) {
        this.fetch.set(cx, Some(body));
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn assemble<'s>(
        cx: &mut Scope<'s, '_>,
        headers: Gc<'s, Headers>,
        status: u16,
        status_text: String,
        kind: ResponseType,
        url: String,
        redirected: bool,
        body: Body,
    ) -> Gc<'s, Response> {
        let r = Gc::new(
            cx,
            Response {
                wrapper: WrapperSlot::new(),
                headers: Member::empty(),
                fetch: Member::empty(),
                stream: Member::empty(),
                internal: Member::empty(),
                state: GcCell::new(State { status, status_text, kind, url, redirected, body }),
            },
        );
        r.headers.set(cx, Some(headers));
        r
    }

    /// Fetch «initialize a response»: проверки `init` по порядку Blink — статус, `statusText`,
    /// заголовки, тело при пустом статусе, `Content-Type` по умолчанию.
    fn create<'s>(cx: &mut Scope<'s, '_>, body: Option<Source<'s>>, init: ResponseInit) -> Fallible<Gc<'s, Response>> {
        let status = init.status;
        if !(200..=599).contains(&status) {
            return Err(Error::Range(format!("The status provided ({status}) is outside the range [200, 599].")));
        }
        if !valid_status_text(&init.status_text) {
            return Err(Error::Type("Invalid statusText".into()));
        }
        let headers = Headers::with_pairs(cx, Guard::Response, init_pairs(init.headers)?)?;
        if body.is_some() && matches!(status, 101 | 204 | 205 | 304) {
            return Err(Error::Type("Response with null body status cannot have body".into()));
        }
        let mut stored = Body::default();
        let mut stream = None;
        match body {
            Some(Source::Bytes(b, _)) => {
                if let Some(t) = &b.content_type {
                    Headers::append_if_absent(headers, cx, "content-type", t);
                }
                stored = Body::from_bytes(b.bytes);
            }
            Some(Source::Unread(u)) => {
                if let Some(t) = &u.content_type {
                    Headers::append_if_absent(headers, cx, "content-type", t);
                }
                stored = Body::from_stream();
                stream = Some(body::unread_stream(cx));
            }
            Some(Source::Stream(s)) => {
                let (locked, disturbed) = s.body_flags(cx);
                if locked || disturbed {
                    return Err(Error::Type("Response body object should not be disturbed or locked".into()));
                }
                stored = Body::from_stream();
                stream = Some(s);
            }
            None => {}
        }
        let r = Response::assemble(cx, headers, status, init.status_text, ResponseType::Default, String::new(), false, stored);
        r.stream.set(cx, stream);
        Ok(r)
    }

    /// `Response.error()` (Fetch «network error»): статус 0, тип `error`, заголовки `immutable`.
    pub fn network_error<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Response> {
        let headers = Headers::new(cx, Guard::Immutable);
        Response::assemble(cx, headers, 0, String::new(), ResponseType::Error, String::new(), false, Body::default())
    }

    /// Состояние ответа для потоковой компиляции WebAssembly (Blink `StreamFromResponseCallback`).
    pub(crate) fn wasm_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> WasmState {
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        let headers = this.headers.get(cx).expect("заголовки ответа");
        let content_type = Headers::get_value(headers, cx, "content-type");
        this.state.with(cx, |s| WasmState {
            ok: (200..=299).contains(&s.status),
            content_type,
            locked,
            used: s.body.is_used(disturbed),
            null_body: s.body.data.is_none() && !s.body.streamed,
            url: s.url.clone(),
        })
    }

    /// Blink `BodyStreamBuffer::StartLoading` для потребителя вне миксина Body (тело свободно —
    /// проверил вызывающий): тело помечается прочитанным, поток — занятым читателем.
    /// `Err(true)` — тело сорвано сигналом (Blink `AbortLoader`), `Err(false)` — поток не читается.
    pub(crate) fn start_loading<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Result<Loading<'s>, bool> {
        let fetch = this.fetch.get(cx);
        if fetch.is_some_and(|f| FetchBody::reason(f, cx).is_some()) {
            return Err(true);
        }
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        let plan = this.state.with(cx, |s| s.body.start_read(locked, disturbed)).map_err(|_| false)?;
        if let Some(f) = fetch {
            f.consumed();
        }
        let reader = match plan {
            Plan::Bytes(_) => {
                body::mark_consumed(cx, &this.stream);
                None
            }
            Plan::Stream => {
                let stream = this.stream.get(cx).ok_or(false)?;
                Some(ReadableStream::body_reader(stream, cx).map_err(|_| false)?)
            }
        };
        Ok(Loading { plan, reader, fetch })
    }

    fn read<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: Kind) -> Fallible<JsPromise<'s>> {
        let fetch = this.fetch.get(cx);
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        // Blink: сначала `RejectInvalidConsumption` (занято, прочитано), затем
        // `BodyStreamBuffer::StartLoading` — прерванный сигнал отклоняет его причиной.
        let free = !locked && !this.state.with(cx, |s| s.body.is_used(disturbed));
        let headers = this.headers.get(cx).expect("заголовки ответа");
        let mime = Headers::get_value(headers, cx, "content-type");
        // До `StartLoading` не доходит: тело не тронуто, причина сигнала не видна.
        if free && body::lacks_boundary(kind, mime.as_deref()) {
            return body::invalid_mime(cx);
        }
        if let Some(reason) = fetch.filter(|_| free).and_then(|f| FetchBody::reason(f, cx)) {
            let e = Error::value(cx, reason);
            return body::rejected(cx, e);
        }
        let plan = this.state.with(cx, |s| s.body.start_read(locked, disturbed)).map_err(|m| Error::Type(m.into()))?;
        if let Some(f) = fetch {
            f.consumed();
        }
        match plan {
            Plan::Bytes(data) => {
                body::mark_consumed(cx, &this.stream);
                body::read(cx, data, kind, mime, "Response")
            }
            Plan::Stream => {
                let stream = this.stream.get(cx).expect("поток тела");
                body::read_stream(cx, stream, kind, mime, "Response", fetch)
            }
        }
    }
}

impl<D: DomTypes<Response = Response, Headers = Headers, Blob = Blob, FormData = FormData, ReadableStream = ReadableStream>> ResponseMethods<D> for Response {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, body: Option<JsValue<'s>>, init: ResponseInit) -> Fallible<Gc<'s, Self>> {
        // Файл с диска читается по мере чтения ответа (Blink `BlobBytesConsumer`), а не здесь.
        if let Some(blob) = body.and_then(|v| v.downcast::<Blob>(cx))
            && let Some(stream) = blob.disk_stream(cx)
        {
            let r = Response::create(cx, Some(Source::Stream(stream)), init)?;
            if !blob.content_type().is_empty() {
                let headers = r.headers.get(cx).expect("заголовки ответа");
                Headers::append_if_absent(headers, cx, "content-type", blob.content_type());
            }
            return Ok(r);
        }
        let extracted = body::extract_source(cx, body)?;
        Response::create(cx, extracted, init)
    }

    fn error<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Response> {
        Response::network_error(cx)
    }

    /// Fetch «Response.json»: `JSON.stringify` средствами V8; `undefined` — `TypeError`.
    fn static_json<'s>(cx: &mut Scope<'s, '_>, data: JsValue<'s>, init: ResponseInit) -> Fallible<Gc<'s, Response>> {
        let text = match data.to_json(cx) {
            Ok(Some(t)) => t,
            Ok(None) => return Err(Error::Type("The data is not JSON serializable".into())),
            Err(e) => {
                let m = e.as_object().and_then(|o| o.get(cx, "message").ok()).map(|m| m.to_string_lossy(cx)).unwrap_or_default();
                let v8_made = m.starts_with("Converting circular structure to JSON") || m == "Do not know how to serialize a BigInt";
                return Err(if v8_made { body::prefixed(cx, e, "Failed to execute 'json' on 'Response': ") } else { Error::value(cx, e) });
            }
        };
        let body = Extracted { bytes: text.into_bytes(), content_type: Some("application/json".into()) };
        Response::create(cx, Some(Source::bytes(body)), init)
    }

    /// Fetch «redirect»: URL — относительно базового; статус — один из 301, 302, 303, 307, 308.
    fn redirect<'s>(cx: &mut Scope<'s, '_>, url: String, status: u16) -> Fallible<Gc<'s, Response>> {
        let Some(parsed) = fetch::parse_url(cx, &url) else {
            return Err(Error::Type(format!("Failed to parse URL from {url}")));
        };
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(Error::Range("Invalid status code".into()));
        }
        let headers = Headers::from_network(cx, Guard::Immutable, vec![("location".into(), parsed.as_str().to_string())]);
        Ok(Response::assemble(cx, headers, status, String::new(), ResponseType::Default, String::new(), false, Body::default()))
    }

    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> ResponseType {
        this.state.with(cx, |s| s.kind)
    }

    fn url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.url.clone())
    }

    fn redirected<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.redirected)
    }

    fn status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.state.with(cx, |s| s.status)
    }

    fn ok<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| (200..=299).contains(&s.status))
    }

    fn status_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.status_text.clone())
    }

    fn headers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Headers> {
        this.headers.get(cx).expect("заголовки ответа")
    }

    /// Fetch «clone»: тело уже использовано — `TypeError`; байты общие, `Headers` — копия.
    fn clone<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Response>> {
        let (locked, disturbed) = body::flags_of(cx, &this.stream);
        let (status, status_text, kind, url, redirected, body) = this
            .state
            .with(cx, |s| {
                s.body.duplicate(locked, disturbed).map(|b| (s.status, s.status_text.clone(), s.kind, s.url.clone(), s.redirected, b))
            })
            .map_err(|()| Error::Type("Response body is already used".into()))?;
        let streamed = body.streamed;
        let branches = if streamed { Some(ReadableStream::body_tee(this.stream.get(cx).expect("поток тела"), cx)?) } else { None };
        let headers = Headers::duplicate(this.headers.get(cx).expect("заголовки ответа"), cx);
        let copy = Response::assemble(cx, headers, status, status_text, kind, url, redirected, body);
        if let Some([a, b]) = branches {
            this.stream.set(cx, Some(a));
            copy.stream.set(cx, Some(b));
        } else {
            // Blink `BodyStreamBuffer::Tee` (`ReleaseHandle`): отданный странице поток занят и
            // закрыт, `body` после `clone()` — новый поток тех же байт.
            body::mark_consumed(cx, &this.stream);
            this.stream.set(cx, None);
        }
        // Причина срыва сигналом общая: клон отклоняется и до срыва, и при собранном оригинале.
        let fetch = this.fetch.get(cx);
        copy.fetch.set(cx, fetch);
        let internal = this.internal.get(cx);
        copy.internal.set(cx, internal);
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
        Response::read(this, cx, Kind::ArrayBuffer)
    }

    fn blob<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Response::read(this, cx, Kind::Blob)
    }

    fn bytes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Response::read(this, cx, Kind::Bytes)
    }

    fn form_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Response::read(this, cx, Kind::FormData)
    }

    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Response::read(this, cx, Kind::Text)
    }

    fn json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        Response::read(this, cx, Kind::Json)
    }
}
