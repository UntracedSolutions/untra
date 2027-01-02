// Copyright 2012, 2016 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78:
//   net/base/mime_util.cc (`ExtractMimeTypeFromMediaType`, `ParseMimeTypeWithoutParameter`) — `extract_mime`,
//   third_party/blink/renderer/platform/network/mime/mime_type_registry.cc (`IsXMLMIMEType`) — `is_xml_mime`.

//! `XMLHttpRequest` (XHR Standard §3) поверх ядра untra-web (ADR 033): состояние,
//! заголовки автора, тело и события хода — здесь; сеть, CORS, фильтр заголовков
//! ответа и срок — `untra_web::start`.

use crate::events::{self, Listeners, Target};
use crate::inflight::Held;
use crate::{Dom, Node};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods, HeadersMethods,
    RequestCredentials, RequestMode, RequestRedirect, XMLHttpRequestEventTargetMethods, XMLHttpRequestMethods,
    XMLHttpRequestResponseType as Kind, XMLHttpRequestUploadMethods,
    ArrayBufferOrArrayBufferViewOrBlobOrDocumentOrFormDataOrStringOrURLSearchParams,
};
use untra_js::event_loop::{TaskSource, post_delayed_task};
use untra_js::{
    BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsObject, JsValue, Member, MemberVec, Root, Scope, Trace,
    TracedRef, WeakMember, Wrappable, WrapperSlot, to_js,
};
use untra_web::{BodyInit, Extracted, Failure, Guard, Headers, NetRequest, NetResponse, Progress, Referrer, RequestSource, Unread};

thread_local! {
    /// Запросы в полёте: номер → ручка ядра (`Handle` не `Send` — в GC-объект не кладётся;
    /// владеет цикл страницы, см. [`Held`]).
    static ACTIVE: RefCell<HashMap<u64, Held<untra_web::Handle>>> = RefCell::new(HashMap::new());
}

static IDS: AtomicU64 = AtomicU64::new(1);

const UNSENT: u16 = 0;
const OPENED: u16 = 1;
const HEADERS_RECEIVED: u16 = 2;
const LOADING: u16 = 3;
const DONE: u16 = 4;

/// Ответ (XHR «response»); `None` в [`State`] — «network error».
#[derive(Default)]
struct Resp {
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    url: String,
    /// `NetResponse::expected_length` (0 — неизвестна): `total` событий хода.
    total: u64,
}

struct State {
    ready: u16,
    send: bool,
    sync: bool,
    method: String,
    url: Option<untra_url::Url>,
    timeout: u32,
    credentials: bool,
    kind: Kind,
    /// Объект `upload` уже отдан странице (Blink создаёт `upload_` лениво): без него
    /// ход отправки не запрашивается и событий `upload` нет.
    upload_created: bool,
    /// Ход отправки запрошен (`SetReportUploadProgress`: `upload` был к созданию запроса).
    upload_report: bool,
    /// Blink `upload_events_allowed_`: события `upload` разрешены (то же происхождение,
    /// слушатели при `send`, метод или заголовки не из CORS-safelist).
    upload_events_allowed: bool,
    upload_complete: bool,
    response: Option<Resp>,
    /// Blink `mime_type_override_` (`overrideMimeType`; `open()` его не сбрасывает).
    mime_override: Option<String>,
    /// Blink `parsed_response_`: документ ответа уже построен (или отвергнут).
    doc_parsed: bool,
    /// Номер текущего запроса (0 — нет): ход и исход чужого номера отброшены.
    request: u64,
}

#[derive(Trace)]
pub struct Xhr {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    upload: Member<XhrUpload>,
    /// XHR «author request headers» (охранник `request`: запрещённые не попадают).
    headers: Member<Headers>,
    /// XHR «response object» (`json`, `arraybuffer`, `blob`).
    cached: TracedRef,
    /// Blink `response_document_`.
    doc: Member<Node>,
    /// Окно контекста исполнения XHR (Blink `GetExecutionContext()`); пусто — воркер.
    owner: WeakMember<crate::Window>,
    #[no_trace]
    state: GcCell<State>,
}

#[derive(Trace)]
pub struct XhrUpload {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
}

/// Blink `ResourceError::IsCancellation`: код сети `net::ERR_ABORTED`.
fn is_cancellation(message: &str) -> bool {
    message.contains("net::ERR_ABORTED")
}

impl Wrappable for Xhr {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "XMLHttpRequest"
    }
}

impl Wrappable for XhrUpload {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "XMLHttpRequestUpload"
    }
}

fn invalid_state(message: &str) -> Error {
    Error::Dom { name: "InvalidStateError", message: message.into() }
}

/// RFC 9110 «token».
fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Fetch «normalize» значения: без ведущих и хвостовых HTTP-пробелов.
fn normalize_value(v: &str) -> &str {
    v.trim_matches(|c| matches!(c, '\t' | '\n' | '\r' | ' '))
}

/// Fetch «normalize» метода: стандартные — заглавными.
fn normalize_method(m: &str) -> String {
    for s in ["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"] {
        if m.eq_ignore_ascii_case(s) {
            return s.into();
        }
    }
    m.into()
}

/// Blink `FindCharsetInMediaType` (xml_http_request.cc): нестрогий поиск значения `charset`
/// с позиции `from`; `(начало, длина)` в знаках, длина 0 — не найдено.
fn find_charset(s: &[char], from: usize) -> (usize, usize) {
    let at = |i: usize| s.get(i).copied().unwrap_or('\0');
    let mut pos = from;
    while pos < s.len() {
        let Some(found) = (pos..s.len().saturating_sub(6))
            .find(|&i| s[i..i + 7].iter().collect::<String>().eq_ignore_ascii_case("charset"))
        else {
            return (pos, 0);
        };
        pos = found;
        if pos == 0 {
            return (pos, 0);
        }
        if s[pos - 1] > ' ' && s[pos - 1] != ';' {
            pos += 7;
            continue;
        }
        pos += 7;
        while pos < s.len() && s[pos] <= ' ' {
            pos += 1;
        }
        pos += 1;
        if at(pos - 1) == '=' {
            break;
        }
    }
    while pos < s.len() && (s[pos] <= ' ' || s[pos] == '"' || s[pos] == '\'') {
        pos += 1;
    }
    let start = pos;
    while pos < s.len() && s[pos] > ' ' && s[pos] != '"' && s[pos] != '\'' && s[pos] != ';' {
        pos += 1;
    }
    (start, pos.saturating_sub(start))
}

/// Blink `ExtractCharsetFromMediaType`.
fn charset_in_media_type(value: &str) -> String {
    let s: Vec<char> = value.chars().collect();
    let (start, len) = find_charset(&s, 0);
    s[start.min(s.len())..(start + len).min(s.len())].iter().collect()
}

/// Значение `Content-Type` автора с каждым `charset` из [`find_charset`], заменённым на `UTF-8`
/// (Blink `ReplaceCharsetInMediaType`).
fn utf8_charset(value: &str) -> String {
    const UTF8: [char; 5] = ['U', 'T', 'F', '-', '8'];
    let mut s: Vec<char> = value.chars().collect();
    let mut pos = 0;
    loop {
        let (start, len) = find_charset(&s, pos);
        if len == 0 {
            return s.into_iter().collect();
        }
        s.splice(start..start + len, UTF8);
        pos = start + UTF8.len();
    }
}

/// `net::ExtractMimeTypeFromMediaType` (net/base/mime_util.cc): `type/subtype` до `;` (и `,`
/// при `comma`), регистр как есть; `None` — не разобран (`ParseMimeTypeWithoutParameter`).
fn extract_mime(value: &str, comma: bool) -> Option<String> {
    const WS: [char; 6] = ['\t', '\n', '\x0B', '\x0C', '\r', ' '];
    let mut end = value.find(';').unwrap_or(value.len());
    if comma {
        end = end.min(value.find(',').unwrap_or(value.len()));
    }
    let parts: Vec<&str> = value[..end].split('/').collect();
    let [top, sub] = parts[..] else { return None };
    let (top, sub) = (top.trim_start_matches(WS), sub.trim_end_matches(WS));
    (is_token(top) && is_token(sub)).then(|| format!("{top}/{sub}"))
}

/// Blink `MIMETypeRegistry::IsXMLMIMEType` (mime_type_registry.cc:190): `text/xml`,
/// `application/xml` и `…+xml` из знаков RFC 3023 с не больше чем одним `/`.
fn is_xml_mime(mime: &str) -> bool {
    if mime.eq_ignore_ascii_case("text/xml") || mime.eq_ignore_ascii_case("application/xml") {
        return true;
    }
    let s: Vec<char> = mime.chars().collect();
    let n = s.len();
    if n < 7 || s[0] == '/' || s[n - 5] == '/' || !s[n - 4..].iter().collect::<String>().eq_ignore_ascii_case("+xml") {
        return false;
    }
    let mut slash = false;
    for &c in &s[..n - 4] {
        if c.is_ascii_alphanumeric() || "_-+~!$^{}|.%'`#&*".contains(c) {
            continue;
        }
        if c != '/' || slash {
            return false;
        }
        slash = true;
    }
    true
}

/// Fetch «CORS-safelisted method».
fn cors_safelisted_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

/// Fetch «CORS-unsafe request-header byte».
fn cors_unsafe_byte(b: u8) -> bool {
    (b < 0x20 && b != b'\t') || b"\"():<>?@[\\]{}".contains(&b) || b == 0x7f
}

/// Fetch «CORS-safelisted request-header» (то же, что решает предварительный запрос в `untra-net`).
fn cors_safelisted(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    match name {
        "accept" => !value.bytes().any(cors_unsafe_byte),
        "accept-language" | "content-language" => {
            value.bytes().all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b))
        }
        "content-type" => {
            let essence = value.split(';').next().unwrap_or("").trim_matches(|c| c == ' ' || c == '\t');
            !value.bytes().any(cors_unsafe_byte)
                && ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"]
                    .iter()
                    .any(|e| essence.eq_ignore_ascii_case(e))
        }
        "range" => value.strip_prefix("bytes=").is_some_and(|r| {
            let (a, b) = r.split_once('-').unwrap_or(("", "x"));
            !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
                && a.parse::<u64>().is_ok_and(|a| b.is_empty() || b.parse::<u64>().is_ok_and(|b| a <= b))
        }),
        _ => false,
    }
}

/// Есть заголовки не из CORS-safelist (Chromium `CorsUnsafeRequestHeaderNames` не пуст): имя
/// не из safelist или значения safelist в сумме длиннее 1024 байт.
fn cors_unsafe_headers(list: &[(String, String)]) -> bool {
    let mut safe_len = 0;
    for (n, v) in list {
        if !cors_safelisted(&n.to_ascii_lowercase(), v) {
            return true;
        }
        safe_len += v.len();
    }
    safe_len > 1024
}

/// UTF-8 без BOM (`json`, ответ без распознанного `charset`).
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Делит строку по `delim` вне двойных кавычек (с `\\` внутри кавычек), кавычки остаются.
fn split_unquoted(s: &str, delim: char) -> Vec<String> {
    let mut parts = Vec::new();
    let (mut cur, mut quoted, mut escaped) = (String::new(), false, false);
    for c in s.chars() {
        if quoted && escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == delim && !quoted {
            parts.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(c);
    }
    parts.push(cur);
    parts
}

/// Одно значение `Content-Type` (Chromium `net::HttpUtil::ParseContentType`): сущность должна
/// содержать `/`, `*/*` отбрасывается; возвращает сущность строчными и первый `charset`
/// (раскавыченный только по `"`, одинарные кавычки Chromium не снимает; пустая строка —
/// параметр есть, метки нет).
fn parse_content_type(value: &str) -> Option<(String, Option<String>)> {
    const LWS: [char; 4] = [' ', '\t', '\r', '\n'];
    if value == "*/*" {
        return None;
    }
    let parts = split_unquoted(value, ';');
    let head = parts[0].trim_start_matches(LWS);
    let essence_end = head.find(|c: char| LWS.contains(&c) || c == '(').unwrap_or(head.len());
    if !head[..essence_end].contains('/') {
        return None;
    }
    let essence = head[..essence_end].to_ascii_lowercase();
    let charset = parts.iter().skip(1).find_map(|p| {
        let (name, v) = p.split_once('=')?;
        if !name.trim_matches(LWS).eq_ignore_ascii_case("charset") {
            return None;
        }
        let v = v.trim_matches(LWS);
        let v = match v.strip_prefix('"').and_then(|r| r.strip_suffix('"')).filter(|_| v.len() >= 2) {
            Some(inner) => {
                let mut out = String::new();
                let mut esc = false;
                for c in inner.chars() {
                    if c == '\\' && !esc {
                        esc = true;
                    } else {
                        esc = false;
                        out.push(c);
                    }
                }
                out
            }
            None => v.to_string(),
        };
        Some(v)
    });
    Some((essence, charset))
}

/// Метка `charset` объединённого значения `Content-Type` ответа (Chromium
/// `HttpResponseHeaders::GetMimeTypeAndCharset`): значение делится по `,` вне кавычек, пустые
/// пропускаются, каждое разбирается по очереди. Метка заменяется, если у значения есть
/// `charset` либо сменилась сущность после того, как метка уже была; при той же сущности без
/// `charset` прежняя метка сохраняется.
pub(crate) fn charset_of(content_type: &str) -> Option<String> {
    mime_and_charset(content_type).1
}

/// Сущность (последняя разобранная) значения `Content-Type`; пусто, если ни одно не разобрано.
pub(crate) fn essence_of(content_type: &str) -> String {
    mime_and_charset(content_type).0
}

fn mime_and_charset(content_type: &str) -> (String, Option<String>) {
    const LWS: [char; 4] = [' ', '\t', '\r', '\n'];
    let (mut mime, mut charset, mut had) = (String::new(), None, false);
    for v in split_unquoted(content_type, ',') {
        let v = v.trim_matches(LWS);
        if v.is_empty() {
            continue;
        }
        let Some((m, c)) = parse_content_type(v) else { continue };
        let same = m == mime;
        if !same {
            mime = m;
        }
        if (!same && had) || c.is_some() {
            had = true;
            charset = Some(c.unwrap_or_default().to_ascii_lowercase());
        }
    }
    (mime, charset)
}

/// BOM в начале тела (Blink `TextResourceDecoder::CheckForBOM`): UTF-8 или UTF-16, перебивает `charset`.
fn bom_label(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some("utf-8"),
        [0xFE, 0xFF, ..] => Some("utf-16be"),
        [0xFF, 0xFE, ..] => Some("utf-16le"),
        _ => None,
    }
}

/// Метка кодировки класса `replacement` (Encoding Standard, таблица меток).
fn is_replacement_label(label: &str) -> bool {
    let l = label.trim_matches([' ', '\t', '\r', '\n', '\x0C']).to_ascii_lowercase();
    matches!(l.as_str(), "replacement" | "csiso2022kr" | "hz-gb-2312" | "iso-2022-cn" | "iso-2022-cn-ext" | "iso-2022-kr")
}

/// Текст ответа по «final charset» (Blink `XMLHttpRequest::CreateDecoder`): кодировка из
/// `Content-Type` ответа, если метка известна — декодером `TextDecoder` untra-web (поведение
/// Chrome 157, без `fatal`); иначе UTF-8; BOM UTF-8/UTF-16 перебивает `charset`. `json` сюда не
/// попадает — всегда UTF-8 (`CreateUTF8Decode`).
pub(crate) fn decode_charset<'s>(cx: &mut Scope<'s, '_>, bytes: &[u8], charset: Option<&str>) -> String {
    let bom = bom_label(bytes);
    let Some(label) = bom.or(charset.filter(|c| !c.is_empty())) else { return decode(bytes) };
    if bom.is_none() && is_replacement_label(label) {
        // Encoding Standard: декодер `replacement` — один U+FFFD на непустой вход.
        return if bytes.is_empty() { String::new() } else { "\u{FFFD}".to_string() };
    }
    let Ok(dec) = <untra_web::TextDecoder as untra_bindings::TextDecoderMethods<Dom>>::constructor(
        cx,
        label.to_string(),
        untra_bindings::TextDecoderOptions { fatal: false, ignore_bom: false },
    ) else {
        return decode(bytes);
    };
    let Some(buf) = JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes.to_vec()) else { return decode(bytes) };
    <untra_web::TextDecoder as untra_bindings::TextDecoderMethods<Dom>>::decode(
        dec,
        cx,
        Some(buf),
        untra_bindings::TextDecodeOptions { stream: false },
    )
    .unwrap_or_else(|_| decode(bytes))
}

impl Default for State {
    fn default() -> Self {
        State {
            ready: UNSENT,
            send: false,
            sync: false,
            method: String::new(),
            url: None,
            timeout: 0,
            credentials: false,
            kind: Kind::Empty,
            upload_created: false,
            upload_report: false,
            // Blink xml_http_request.h: `upload_events_allowed_ = true`; `open()` его не сбрасывает.
            upload_events_allowed: true,
            upload_complete: false,
            response: None,
            mime_override: None,
            doc_parsed: false,
            request: 0,
        }
    }
}

impl Xhr {
    fn upload_of<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, XhrUpload> {
        this.upload.get(cx).expect("у XMLHttpRequest есть upload")
    }

    fn ready(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> u16 {
        this.state.with(cx, |s| s.ready)
    }

    /// Номер запроса ещё текущий (не прерван, не открыт заново).
    fn current(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, id: u64) -> bool {
        this.state.with(cx, |s| s.request == id && s.send)
    }

    /// Прервать запрос в полёте без событий (XHR «terminate the ongoing fetch»).
    fn terminate(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let id = this.state.with(cx, |s| std::mem::take(&mut s.request));
        let held = ACTIVE.with(|a| a.borrow_mut().remove(&id));
        if let Some(h) = held.as_ref().and_then(Held::get) {
            h.abort();
        }
    }

    fn readystatechange<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        events::fire(cx, Target::Xhr(this), "readystatechange", false);
    }

    /// XHR «open()» шаги 5–14.
    fn open_impl<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        method: String,
        url: String,
        sync: bool,
        user: Option<String>,
        password: Option<String>,
    ) -> Fallible<()> {
        if !is_token(&method) {
            return Err(Error::Dom { name: "SyntaxError", message: format!("'{method}' is not a valid HTTP method.") });
        }
        if ["CONNECT", "TRACE", "TRACK"].iter().any(|f| method.eq_ignore_ascii_case(f)) {
            return Err(Error::Dom { name: "SecurityError", message: format!("'{method}' HTTP method is unsupported.") });
        }
        let method = normalize_method(&method);
        // Blink `ExecutionContext::CompleteURL`: у окна — база и кодировка документа, у воркера —
        // его URL и UTF-8.
        let parsed = match crate::global::Global::current(cx) {
            Some(crate::global::Global::Window(w)) => crate::Window::encoding_parse(w, cx, &url),
            Some(g @ crate::global::Global::Worker(_)) => {
                let base = g.base_url(cx);
                crate::address::encoding_parse(Some(&base), &url, encoding_rs::UTF_8)
            }
            None => crate::address::encoding_parse(None, &url, encoding_rs::UTF_8),
        };
        let Ok(mut url) = parsed else {
            return Err(Error::Dom { name: "SyntaxError", message: "Invalid URL".into() });
        };
        if !url.host().is_empty() {
            if let Some(u) = user {
                url.set_user(&u);
            }
            if let Some(p) = password {
                url.set_pass(&p);
            }
        }
        // Синхронный запрос с `responseType` или `timeout` из документа (Blink `open`: только окно).
        if sync && Self::in_window(this, cx) {
            let (timeout, kind) = this.state.with(cx, |s| (s.timeout, s.kind));
            let message = if kind != Kind::Empty {
                "Synchronous requests from a document must not set a response type."
            } else if timeout != 0 {
                "Synchronous requests must not set a timeout."
            } else {
                ""
            };
            if !message.is_empty() {
                return Err(Error::Dom { name: "InvalidAccessError", message: message.into() });
            }
        }
        Self::terminate(this, cx);
        let headers = Headers::new(cx, Guard::Request);
        this.headers.set(cx, Some(headers));
        this.cached.set(cx, None);
        this.doc.set(cx, None);
        let was = this.state.with(cx, |s| {
            s.doc_parsed = false;
            s.send = false;
            s.upload_report = false;
            s.sync = sync;
            s.method = method;
            s.url = Some(url);
            s.response = None;
            std::mem::replace(&mut s.ready, OPENED)
        });
        if was != OPENED {
            Self::readystatechange(this, cx);
        }
        Ok(())
    }

    /// XHR «request error steps» `event` (`error`, `abort`, `timeout`).
    fn request_error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: &str) {
        let (upload_was_complete, allowed) = this.state.with(cx, |s| {
            s.ready = DONE;
            s.send = false;
            s.response = None;
            (std::mem::replace(&mut s.upload_complete, true), s.upload_events_allowed)
        });
        this.cached.set(cx, None);
        Self::readystatechange(this, cx);
        if !upload_was_complete && allowed {
            let up = Self::upload_of(this, cx);
            events::fire_progress(cx, Target::Upload(up), event, 0, 0);
            events::fire_progress(cx, Target::Upload(up), "loadend", 0, 0);
        }
        events::fire_progress(cx, Target::Xhr(this), event, 0, 0);
        events::fire_progress(cx, Target::Xhr(this), "loadend", 0, 0);
    }

    /// Шаг ядра для запроса `id` (XHR «process request end-of-body», «process response»,
    /// «process response body»).
    fn step<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: u64, step: Progress<'_>) {
        if !Self::current(this, cx, id) {
            return;
        }
        match step {
            // Blink `DidSendData`: только при запрошенном ходе отправки.
            Progress::Sent(n) => {
                let (report, allowed) = this.state.with(cx, |s| (s.upload_report, s.upload_events_allowed));
                if report {
                    let up = Self::upload_of(this, cx);
                    if allowed {
                        events::fire_progress(cx, Target::Upload(up), "progress", n, n);
                    }
                    let was_complete = this.state.with(cx, |s| std::mem::replace(&mut s.upload_complete, true));
                    if !was_complete && allowed {
                        events::fire_progress(cx, Target::Upload(up), "load", n, n);
                        events::fire_progress(cx, Target::Upload(up), "loadend", n, n);
                    }
                }
            }
            Progress::Headers(r) => {
                let resp = Self::resp_of(r);
                this.doc.set(cx, None);
                this.state.with(cx, |s| {
                    s.response = Some(resp);
                    s.doc_parsed = false;
                    s.ready = HEADERS_RECEIVED;
                });
                Self::readystatechange(this, cx);
            }
            // Пустое тело: без `LOADING` и `progress` (как Chrome 157).
            Progress::Received { loaded: 0, .. } => {}
            Progress::Received { loaded, total } => {
                this.state.with(cx, |s| {
                    s.ready = LOADING;
                    if let Some(r) = &mut s.response {
                        r.total = total;
                    }
                });
                Self::readystatechange(this, cx);
                if Self::current(this, cx, id) {
                    events::fire_progress(cx, Target::Xhr(this), "progress", loaded, total);
                }
            }
        }
    }

    /// Исход запроса `id`: XHR «handle response end-of-body» или «request error steps».
    fn finish<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: u64, result: Result<NetResponse, Failure>) {
        let held = ACTIVE.with(|a| a.borrow_mut().remove(&id));
        drop(held);
        if !Self::current(this, cx, id) {
            return;
        }
        match result {
            // Blink `XMLHttpRequest::DidFail`: `IsCancellation` (`net::ERR_ABORTED`) — событие `abort`.
            Err(Failure::Network(m)) if is_cancellation(&m) => Self::request_error(this, cx, "abort"),
            Err(Failure::Network(_) | Failure::Access(_)) => Self::request_error(this, cx, "error"),
            Err(Failure::Timeout) => Self::request_error(this, cx, "timeout"),
            Ok(_) => Self::loaded(this, cx, id),
        }
    }

    /// Ответ сети — ответ XHR (URL без фрагмента).
    fn resp_of(r: &NetResponse) -> Resp {
        Resp {
            status: r.status,
            status_text: r.status_text.clone(),
            headers: r.headers.clone(),
            body: r.body.clone(),
            url: {
                let mut u = r.url.clone();
                u.set_fragment(None);
                u.to_string()
            },
            total: r.expected_length(),
        }
    }

    /// XHR «handle response end-of-body» для запроса `id`: `DONE`, `readystatechange`, `load`, `loadend`.
    fn loaded<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: u64) {
        // Номер остаётся до `load`: обработчик `readystatechange`, вызвавший `open()`
        // или `abort()`, снимает его — тогда `load`/`loadend` не шлются (как Chrome 157:
        // `DispatchReadyStateChangeEvent` проверяет, что состояние всё ещё `DONE`).
        let (loaded, total) = this.state.with(cx, |s| {
            s.ready = DONE;
            s.send = false;
            s.response.as_ref().map_or((0, 0), |r| (r.body.len() as u64, r.total))
        });
        Self::readystatechange(this, cx);
        let still = this.state.with(cx, |s| {
            let still = s.ready == DONE && s.request == id;
            if still {
                s.request = 0;
            }
            still
        });
        if !still {
            return;
        }
        events::fire_progress(cx, Target::Xhr(this), "load", loaded, total);
        events::fire_progress(cx, Target::Xhr(this), "loadend", loaded, total);
    }

    /// Ошибка синхронного запроса (Blink `InternalAbort` + `HandleRequestError` при `!async_`:
    /// `DONE` без событий) и исключение `ThrowForLoadFailureIfNeeded`.
    fn sync_error(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &'static str, reason: Option<&str>) -> Error {
        this.cached.set(cx, None);
        this.doc.set(cx, None);
        let url = this.state.with(cx, |s| {
            s.ready = DONE;
            s.send = false;
            s.request = 0;
            s.response = None;
            s.url.as_ref().map(|u| u.as_str().to_owned()).unwrap_or_default()
        });
        // KURL `ElidedString`: длиннее 1024 знаков — 511 + «...» + 510.
        let chars: Vec<char> = url.chars().collect();
        let url = if chars.len() <= 1024 {
            url
        } else {
            format!("{}...{}", chars[..511].iter().collect::<String>(), chars[chars.len() - 510..].iter().collect::<String>())
        };
        let message = match reason {
            Some(r) => format!("Failed to load '{url}': {r}"),
            None => format!("Failed to load '{url}'."),
        };
        Error::Dom { name, message }
    }

    /// Тело `send()`: байты и `Content-Type` по умолчанию (`Err` — файл не прочитался) и размер по
    /// Blink ([`BodyInit::extract_sized`]).
    fn body<'s>(cx: &mut Scope<'s, '_>, body: XhrBody<'s>) -> (Result<Extracted, Unread>, u64) {
        let init = match body {
            XhrBody::Document(d) => {
                let html = d.doc_type() == crate::node::DocType::Html;
                let text = if html {
                    crate::element::serialize_html(cx, d, false)
                } else {
                    crate::xml::serialize_fragment(cx, d, false)
                };
                let ty = if html { "text/html;charset=UTF-8" } else { "application/xml;charset=UTF-8" };
                let size = text.len() as u64;
                return (Ok(Extracted { bytes: text.into_bytes(), content_type: Some(ty.into()) }), size);
            }
            XhrBody::Init(b) => b,
        };
        init.extract_sized(cx, encoding_rs::UTF_8)
    }

    fn header_value(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str) -> Option<String> {
        this.state.with(cx, |s| {
            let r = s.response.as_ref()?;
            let values: Vec<&str> =
                r.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect();
            (!values.is_empty()).then(|| values.join(", "))
        })
    }

    /// Контекст исполнения XHR — окно (Blink `GetExecutionContext()->IsWindow()`).
    fn in_window(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.owner.get(cx).is_some()
    }

    /// Ответ по HTTP(S) (Blink `ResourceResponse::IsHTTP`).
    fn is_http(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| {
            s.response.as_ref().is_some_and(|r| r.url.starts_with("http:") || r.url.starts_with("https:"))
        })
    }

    /// Blink `FinalResponseMIMETypeInternal`: тип из `overrideMimeType`, иначе у HTTP — из
    /// `Content-Type` (через запятую) или пусто, у прочих — тип ответа.
    fn final_mime(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> String {
        let over = this.state.with(cx, |s| s.mime_override.clone());
        if let Some(m) = over.and_then(|o| extract_mime(&o, false)) {
            return m;
        }
        let header = Self::header_value(this, cx, "content-type");
        if Self::is_http(this, cx) {
            return header.and_then(|h| extract_mime(&h, true)).unwrap_or_default();
        }
        header.map(|h| essence_of(&h)).unwrap_or_default()
    }

    /// Blink `GetResponseMIMEType`: пустой итоговый тип — `text/xml`.
    fn response_mime(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> String {
        let m = Self::final_mime(this, cx);
        if m.is_empty() { "text/xml".into() } else { m }
    }

    /// Blink `ResponseIsHTML`.
    fn is_html(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        Self::final_mime(this, cx).eq_ignore_ascii_case("text/html")
    }

    /// Blink `FinalResponseCharset`: метка `charset` ответа, перебитая непустой меткой
    /// `overrideMimeType` (даже неизвестной); `None` — метки нет или кодировка неизвестна.
    fn final_charset(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Option<String> {
        let over = this.state.with(cx, |s| s.mime_override.as_deref().map(charset_in_media_type));
        let label = match over.filter(|c| !c.is_empty()) {
            Some(c) => c,
            None => Self::header_value(this, cx, "content-type").and_then(|v| charset_of(&v))?,
        };
        let known = encoding_rs::Encoding::for_label(label.trim().as_bytes()).is_some() || is_replacement_label(&label);
        known.then_some(label)
    }

    /// Blink `InitResponseDocument` + `responseXML`: документ ответа строится один раз
    /// (`parsed_response_`); `None` — не тот тип, воркер или XML с ошибкой разбора.
    fn document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let (ready, has, parsed, kind) =
            this.state.with(cx, |s| (s.ready, s.response.is_some(), s.doc_parsed, s.kind));
        if ready != DONE || !has {
            return None;
        }
        if parsed {
            return this.doc.get(cx);
        }
        this.state.with(cx, |s| s.doc_parsed = true);
        let html = Self::is_html(this, cx);
        let mime = Self::response_mime(this, cx);
        let window = this.owner.get(cx);
        if (Self::is_http(this, cx) && !is_xml_mime(&mime) && !html) || (html && kind == Kind::Empty) || window.is_none() {
            return None;
        }
        let text = Self::text(this, cx);
        // Blink `Document::WellFormed`: XML с ошибкой разбора — `null`.
        if !html && crate::xml_parse::parse(&text, &mut |_| Ok(())).is_err() {
            return None;
        }
        let ty = if html { crate::node::DocType::Html } else { crate::node::DocType::Xml };
        let doc = Node::new(cx, crate::node::NodeKind::Document { ty });
        crate::node::set_creator_window(cx, doc, window);
        let rare = doc.ensure_rare(cx);
        let url = this.state.with(cx, |s| s.response.as_ref().map(|r| r.url.clone()));
        rare.doc_url.set(cx, url);
        rare.mime.set(cx, Some(mime));
        if html {
            crate::parser::set_dsd_allow(cx, doc, false);
            crate::parser::parse_html_inert(cx, doc, text.as_bytes());
        } else {
            crate::xml::parse_xml_document(cx, doc, &text);
        }
        crate::node::set_ready(cx, doc, untra_bindings::DocumentReadyState::Complete);
        this.doc.set(cx, Some(doc));
        Some(doc)
    }
}

/// Аргумент `send()`: `(Document or XMLHttpRequestBodyInit)`.
type SendBody<'s> = ArrayBufferOrArrayBufferViewOrBlobOrDocumentOrFormDataOrStringOrURLSearchParams<'s, Dom>;

/// Тело `send()` после разбора объединения привязок.
enum XhrBody<'s> {
    Document(Gc<'s, Node>),
    Init(BodyInit<'s>),
}

impl<'s> XhrBody<'s> {
    fn new(cx: &mut Scope<'s, '_>, b: SendBody<'s>) -> Self {
        match b {
            SendBody::Document(d) => XhrBody::Document(d),
            SendBody::ArrayBuffer(b) | SendBody::ArrayBufferView(b) => XhrBody::Init(BodyInit::Bytes(b.to_vec(cx))),
            SendBody::Blob(b) => XhrBody::Init(BodyInit::Blob(b)),
            SendBody::FormData(f) => XhrBody::Init(BodyInit::FormData(f)),
            SendBody::String(s) => XhrBody::Init(BodyInit::Text(s)),
            SendBody::URLSearchParams(p) => XhrBody::Init(BodyInit::SearchParams(p)),
        }
    }
}

impl XMLHttpRequestMethods<Dom> for Xhr {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let upload = Gc::new(cx, XhrUpload { wrapper: WrapperSlot::new(), listeners: MemberVec::new() });
        let x = Gc::new(
            cx,
            Xhr {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                upload: Member::empty(),
                headers: Member::empty(),
                cached: TracedRef::empty(),
                doc: Member::empty(),
                owner: WeakMember::empty(),
                state: GcCell::new(State::default()),
            },
        );
        if let Some(crate::global::Global::Window(w)) = crate::global::Global::current(cx) {
            x.owner.set(cx, Some(w));
        }
        x.upload.set(cx, Some(upload));
        let headers = Headers::new(cx, Guard::Request);
        x.headers.set(cx, Some(headers));
        Ok(x)
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        Self::ready(this, cx)
    }

    fn open<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, method: String, url: String) -> Fallible<()> {
        Self::open_impl(this, cx, method, url, false, None, None)
    }

    fn open_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        method: String,
        url: String,
        async_: bool,
        username: Option<String>,
        password: Option<String>,
    ) -> Fallible<()> {
        Self::open_impl(this, cx, method, url, !async_, username, password)
    }

    fn set_request_header<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) -> Fallible<()> {
        if Self::ready(this, cx) != OPENED || this.state.with(cx, |s| s.send) {
            return Err(invalid_state("The object's state must be OPENED."));
        }
        let v = normalize_value(&value);
        if !is_token(&name) {
            return Err(Error::Dom { name: "SyntaxError", message: format!("'{name}' is not a valid HTTP header field name.") });
        }
        if v.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
            return Err(Error::Dom { name: "SyntaxError", message: format!("'{v}' is not a valid HTTP header field value.") });
        }
        // Охранник `request` молча отбрасывает запрещённые заголовки (XHR шаг 5).
        let headers = this.headers.get(cx).expect("заголовки автора");
        <Headers as HeadersMethods<Dom>>::append(headers, cx, name, v.to_string())
    }

    fn timeout<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.state.with(cx, |s| s.timeout)
    }

    fn set_timeout<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) -> Fallible<()> {
        if this.state.with(cx, |s| s.sync) && Self::in_window(this, cx) {
            return Err(Error::Dom {
                name: "InvalidAccessError",
                message: "Timeouts cannot be set for synchronous requests made from a document.".into(),
            });
        }
        this.state.with(cx, |s| s.timeout = value);
        Ok(())
    }

    fn with_credentials<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.credentials)
    }

    fn set_with_credentials<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) -> Fallible<()> {
        let ok = this.state.with(cx, |s| matches!(s.ready, UNSENT | OPENED) && !s.send);
        if !ok {
            return Err(invalid_state("The value may only be set if the object's state is UNSENT or OPENED."));
        }
        this.state.with(cx, |s| s.credentials = value);
        Ok(())
    }

    fn upload<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, XhrUpload> {
        this.state.with(cx, |s| s.upload_created = true);
        Self::upload_of(this, cx)
    }

    fn send<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        body: Option<SendBody<'s>>,
    ) -> Fallible<()> {
        if Self::ready(this, cx) != OPENED || this.state.with(cx, |s| s.send) {
            return Err(invalid_state("The object's state must be OPENED."));
        }
        // Blink `InitSend`: синхронный запрос окна под политикой `sync-xhr`.
        if this.state.with(cx, |s| s.sync)
            && let Some(w) = this.owner.get(cx)
            && !crate::permissions_policy::feature_enabled(cx, &w, "sync-xhr")
        {
            return Err(Self::sync_error(this, cx, "NetworkError", None));
        }
        let method = this.state.with(cx, |s| s.method.clone());
        let body = match body {
            Some(b) if method != "GET" && method != "HEAD" => Some(XhrBody::new(cx, b)),
            _ => None,
        };
        let headers = this.headers.get(cx).expect("заголовки автора");
        let mut list: Vec<(String, String)> = Vec::new();
        for (n, v) in Headers::list(headers, cx) {
            match list.iter_mut().find(|(m, _)| *m == n) {
                Some((_, w)) => {
                    w.push_str(", ");
                    w.push_str(&v);
                }
                None => list.push((n, v)),
            }
        }
        // Файл тела не прочитался: загрузка начинается и срывается в сети.
        let mut unread = false;
        let mut body_size = 0;
        let body = body.map(|b| {
            // Blink `UpdateContentTypeAndCharset`: документ, строка и `URLSearchParams`.
            let text = matches!(b, XhrBody::Document(_) | XhrBody::Init(BodyInit::Text(_) | BodyInit::SearchParams(_)));
            let (extracted, size) = Self::body(cx, b);
            body_size = size;
            let Extracted { bytes, content_type: ty } = extracted.unwrap_or_else(|u| {
                unread = true;
                Extracted { bytes: Vec::new(), content_type: u.content_type }
            });
            match list.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
                Some((_, v)) if text => *v = utf8_charset(v),
                Some(_) => {}
                None => list.extend(ty.map(|t| ("Content-Type".to_string(), t))),
            }
            bytes
        });
        let (sync, timeout, credentials, url) = this.state.with(cx, |s| {
            // Blink: `upload_complete_` не зависит от тела — при ошибке, отмене и сроке события `upload` есть и у `GET`.
            s.upload_complete = false;
            s.send = true;
            (s.sync, s.timeout, s.credentials, s.url.clone().expect("URL открытого запроса"))
        });
        // Blink `CreateRequest`: `blob:` — только `GET`, `ftp:` не поддерживается.
        let refused = if url.protocol_is("blob") && method != "GET" {
            Some("'GET' is the only method allowed for 'blob:' URLs.")
        } else if url.protocol_is("ftp") {
            crate::csp::browser_message(crate::ConsoleSource::Javascript, "error", "FTP is not supported.".into());
            Some("Making a request to a FTP URL is not supported.")
        } else {
            None
        };
        if let Some(reason) = refused {
            if sync {
                return Err(Self::sync_error(this, cx, "NetworkError", Some(reason)));
            }
            Self::request_error(this, cx, "error");
            return Ok(());
        }
        // Blink `CreateRequest`: слушатели `upload` проверяются после `loadstart` у XHR
        // (обработчик мог их добавить или снять), затем `loadstart` у `upload`; обработчик мог
        // прервать запрос или начать новый — тогда тихо выходим. Синхронный — без событий хода.
        let current = this.state.with(cx, |s| s.request);
        let invalidated = |this: Gc<'_, Self>, cx: &mut Scope<'_, '_>| {
            Self::ready(this, cx) != OPENED || this.state.with(cx, |s| !s.send || s.request != current)
        };
        if !sync {
            events::fire_progress(cx, Target::Xhr(this), "loadstart", 0, 0);
            if invalidated(this, cx) {
                return Ok(());
            }
        }
        let mut upload_events = false;
        if body.is_some()
            && !sync
            && this.state.with(cx, |s| s.upload_created)
        {
            let up = Self::upload_of(this, cx);
            upload_events = !up.listeners.is_empty(cx);
            events::fire_progress(cx, Target::Upload(up), "loadstart", 0, body_size);
            if invalidated(this, cx) {
                return Ok(());
            }
        }
        // Происхождение контекста исполнения (Blink `GetExecutionContext()->GetSecurityOrigin()`).
        let own = match crate::global::Global::current(cx) {
            Some(crate::global::Global::Window(w)) => Some(Ok(w.kurl(cx))),
            Some(crate::global::Global::Worker(s)) => Some(Err(s.origin())),
            None => None,
        };
        let target = untra_url::Origin::from_url(&url);
        let same_origin = own.is_some_and(|own| match own {
            Ok(own) => {
                let own = untra_url::Origin::from_url(&own);
                !own.is_opaque() && own == target
            }
            // Воркер: сериализованное происхождение глобального объекта (`WorkerScope::origin`).
            Err(own) => !target.is_opaque() && own == target.serialize(),
        });
        let Some(url) = crate::address::to_boundary(&url) else {
            this.state.with(cx, |s| {
                s.ready = DONE;
                s.send = false;
            });
            return Err(Error::Dom { name: "NetworkError", message: "Failed to load.".into() });
        };
        let allowed =
            same_origin || upload_events || !cors_safelisted_method(&method) || cors_unsafe_headers(&list);
        this.state.with(cx, |s| {
            // Ход нужен и для слушателей, добавленных после `send` (Blink `upload_events_allowed_`).
            s.upload_report = s.upload_created;
            s.upload_events_allowed = allowed;
        });
        let request = NetRequest {
            url,
            method,
            headers: list,
            body,
            mode: RequestMode::Cors,
            credentials: if credentials { RequestCredentials::Include } else { RequestCredentials::SameOrigin },
            redirect: RequestRedirect::Follow,
            referrer: Referrer::Client,
            referrer_policy: untra_bindings::ReferrerPolicy::Empty,
            source: RequestSource::Xhr,
            // Chrome 157 (`./x chrome`): флаг — только при теле (у `send(null)`
            // и `GET` предварительного запроса нет, у `send("")` — есть).
            use_cors_preflight: upload_events,
            cache: untra_bindings::RequestCache::Default,
            exempt_headers: Vec::new(),
        };
        let id = IDS.fetch_add(1, Ordering::Relaxed);
        this.state.with(cx, |s| s.request = id);
        if unread {
            if sync {
                return Err(Self::sync_error(this, cx, "NetworkError", None));
            }
            let x = Root::new(this);
            post_delayed_task(cx, TaskSource::Networking, untra_web::UNSENT_LATENCY, move |cx| {
                let x = x.get(cx);
                Self::finish(x, cx, id, Err(Failure::Network("request body file cannot be read".into())));
                Ok(())
            });
            return Ok(());
        }
        let timeout = (timeout != 0).then(|| Duration::from_millis(timeout.into()));
        if sync {
            // Blink `kRequestSynchronously`: ответ целиком без задач цикла; `readystatechange`
            // только у `DONE` (`DispatchReadyStateChangeEvent`), затем `load`/`loadend`.
            return match untra_web::fetch_sync(cx, request, timeout) {
                Ok(r) => {
                    let resp = Self::resp_of(&r);
                    this.doc.set(cx, None);
                    this.state.with(cx, |s| {
                        s.response = Some(resp);
                        s.doc_parsed = false;
                    });
                    Self::loaded(this, cx, id);
                    Ok(())
                }
                Err(Failure::Timeout) => Err(Self::sync_error(this, cx, "TimeoutError", None)),
                // Отмена (`net::ERR_ABORTED`) тоже `NetworkError`: Blink бросает из `send` до отложенной задачи `abort`
                // (`ThrowForLoadFailureIfNeeded`; съёмка Chrome 157).
                Err(Failure::Network(_) | Failure::Access(_)) => Err(Self::sync_error(this, cx, "NetworkError", None)),
            };
        }
        let (a, b) = (Root::new(this), Root::new(this));
        let progress: untra_web::OnProgress = Box::new(move |cx, step| {
            let x = a.get(cx);
            Self::step(x, cx, id, step);
            Ok(())
        });
        let done: untra_web::Done = Box::new(move |cx, result| {
            let x = b.get(cx);
            Self::finish(x, cx, id, result);
            Ok(())
        });
        let handle = untra_web::start(cx, request, timeout, Some(progress), done);
        if handle.is_active() {
            let held = Held::new(cx, handle, |_| {});
            ACTIVE.with(|a| {
                let mut a = a.borrow_mut();
                // Записи закрытых страниц потока.
                a.retain(|_, h| h.alive());
                a.insert(id, held);
            });
        }
        Ok(())
    }

    fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::terminate(this, cx);
        let (ready, send) = this.state.with(cx, |s| (s.ready, s.send));
        if (ready == OPENED && send) || ready == HEADERS_RECEIVED || ready == LOADING {
            Self::request_error(this, cx, "abort");
        }
        this.state.with(cx, |s| {
            if s.ready == DONE {
                s.ready = UNSENT;
                s.response = None;
            }
        });
    }

    fn response_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.response.as_ref().map(|r| r.url.clone()).unwrap_or_default())
    }

    fn status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.state.with(cx, |s| s.response.as_ref().map_or(0, |r| r.status))
    }

    fn status_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.state.with(cx, |s| s.response.as_ref().map(|r| r.status_text.clone()).unwrap_or_default())
    }

    fn get_response_header<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        Self::header_value(this, cx, &name)
    }

    /// Blink `getAllResponseHeaders`: порядок — по имени заглавными (`_` после букв), вывод —
    /// строчными, `имя: значение\r\n`.
    fn get_all_response_headers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let headers = this.state.with(cx, |s| s.response.as_ref().map(|r| r.headers.clone()).unwrap_or_default());
        let mut names: Vec<String> = headers.iter().map(|(n, _)| n.to_ascii_lowercase()).collect();
        names.sort_unstable_by_key(|n| n.to_ascii_uppercase());
        names.dedup();
        let mut out = String::new();
        for n in names {
            let values: Vec<&str> =
                headers.iter().filter(|(m, _)| m.eq_ignore_ascii_case(&n)).map(|(_, v)| v.as_str()).collect();
            out.push_str(&format!("{n}: {}\r\n", values.join(", ")));
        }
        out
    }

    fn response_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Kind {
        this.state.with(cx, |s| s.kind)
    }

    fn set_response_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Kind) -> Fallible<()> {
        // Blink `setResponseType`: вне окна `document` молча не ставится.
        let window = Self::in_window(this, cx);
        if !window && value == Kind::Document {
            return Ok(());
        }
        let (ready, sync) = this.state.with(cx, |s| (s.ready, s.sync));
        if ready == LOADING || ready == DONE {
            return Err(invalid_state("The response type cannot be set if the object's state is LOADING or DONE."));
        }
        if sync && window {
            return Err(Error::Dom {
                name: "InvalidAccessError",
                message: "The response type cannot be changed for synchronous requests made from a document.".into(),
            });
        }
        this.state.with(cx, |s| s.kind = value);
        Ok(())
    }

    fn response<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let (kind, ready) = this.state.with(cx, |s| (s.kind, s.ready));
        if matches!(kind, Kind::Empty | Kind::Text) {
            let text = Self::text(this, cx);
            return JsValue::string(cx, &text);
        }
        if ready != DONE {
            return JsValue::null(cx);
        }
        if let Some(v) = this.cached.get(cx) {
            return v;
        }
        let bytes = this.state.with(cx, |s| s.response.as_ref().map(|r| r.body.clone()));
        let Some(bytes) = bytes else { return JsValue::null(cx) };
        let v: JsValue<'s> = match kind {
            Kind::Arraybuffer => match JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes) {
                Some(b) => b.into(),
                None => return JsValue::null(cx),
            },
            Kind::Blob => {
                let mime = Self::response_mime(this, cx).to_ascii_lowercase();
                let b = untra_web::Blob::new(cx, bytes, &mime);
                let realm = to_js(cx, this);
                untra_js::to_js_in(cx, b, realm).into()
            }
            // Chrome 157 разбирает JSON при каждом чтении (без кэша, в отличие от XHR §3.6.9).
            Kind::Json => return JsValue::parse_json(cx, &decode(&bytes)).unwrap_or_else(|_| JsValue::null(cx)),
            Kind::Document => {
                return match Self::document(this, cx) {
                    Some(d) => to_js(cx, d).into(),
                    None => JsValue::null(cx),
                };
            }
            Kind::Empty | Kind::Text => return JsValue::null(cx),
        };
        this.cached.set(cx, Some(v));
        v
    }

    fn response_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<String> {
        let kind = this.state.with(cx, |s| s.kind);
        if !matches!(kind, Kind::Empty | Kind::Text) {
            return Err(invalid_state(&format!(
                "Failed to read the 'responseText' property from 'XMLHttpRequest': \
                 The value is only accessible if the object's 'responseType' is '' or 'text' (was '{}').",
                kind.as_str()
            )));
        }
        Ok(Self::text(this, cx))
    }

    fn response_xml<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        let kind = this.state.with(cx, |s| s.kind);
        if !matches!(kind, Kind::Empty | Kind::Document) {
            return Err(invalid_state(&format!(
                "The value is only accessible if the object's 'responseType' is '' or 'document' (was '{}').",
                kind.as_str()
            )));
        }
        Ok(Self::document(this, cx))
    }

    /// Blink `overrideMimeType`: тип, не прошедший `ParsedContentType::IsValid` или
    /// `ExtractMimeTypeFromMediaType`, — `application/octet-stream`.
    fn override_mime_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mime: String) -> Fallible<()> {
        if matches!(Self::ready(this, cx), LOADING | DONE) {
            return Err(invalid_state("MimeType cannot be overridden when the state is LOADING or DONE."));
        }
        let valid = crate::beacon::parsed_content_type_valid(&mime) && extract_mime(&mime, false).is_some();
        let value = if valid { mime } else { "application/octet-stream".into() };
        this.state.with(cx, |s| s.mime_override = Some(value));
        Ok(())
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl Xhr {
    /// XHR «text response»: до `LOADING` — пусто.
    fn text(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> String {
        let body = this.state.with(cx, |s| match &s.response {
            Some(r) if matches!(s.ready, LOADING | DONE) => Some(r.body.clone()),
            _ => None,
        });
        let Some(body) = body else { return String::new() };
        // Blink `CreateDecoder`: известная итоговая кодировка, иначе UTF-8 (BOM — как у декодера).
        let charset = Self::final_charset(this, cx);
        decode_charset(cx, &body, charset.as_deref())
    }
}

impl XMLHttpRequestEventTargetMethods<Dom> for Xhr {
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl XMLHttpRequestEventTargetMethods<Dom> for XhrUpload {
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl XMLHttpRequestUploadMethods<Dom> for XhrUpload {}

impl EventTargetMethods<Dom> for Xhr {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Xhr(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Xhr(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Xhr(this), event)
    }
}

impl EventTargetMethods<Dom> for XhrUpload {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Upload(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Upload(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Upload(this), event)
    }
}
