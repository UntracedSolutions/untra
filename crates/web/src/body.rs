//! Тело запроса и ответа (Fetch Standard §6.4 «body», миксин Body): состояние «использовано»,
//! извлечение из значения `BodyInit`, чтение (`text()`, `arrayBuffer()`, `bytes()`, `blob()`,
//! `formData()`), кодирование и разбор `multipart/form-data`.
//! Поток тела (`body`, `ReadableStream`): у владельца (`Request`/`Response`) — поле `stream`; тело из
//! `ReadableStream` (`Body::streamed`) читается сбором кусков, тело из байт — лениво созданным байтовым потоком.

use crate::fetcher::FetchBody;
use crate::form_data::FormValue;
use crate::streams::{ReadableStream, ReadableStreamDefaultReader, failed_stream, type_error};
use crate::{Blob, BlobReadError, FormData, UrlSearchParams};
use std::sync::Arc;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Args, BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsObject, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise, ValueKind,
    to_js,
};

/// Тело: байты (нет — «null body») и признак «использовано» (Fetch «disturbed»).
#[derive(Clone, Default)]
pub(crate) struct Body {
    pub(crate) data: Option<Arc<[u8]>>,
    pub(crate) used: bool,
    /// Тело — `ReadableStream` владельца (байт нет).
    pub(crate) streamed: bool,
}

/// Как читать тело, когда оно свободно.
pub(crate) enum Plan {
    Bytes(Option<Arc<[u8]>>),
    Stream,
}

impl Body {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Body {
        Body { data: Some(bytes.into()), used: false, streamed: false }
    }

    /// Чтение: пустое тело отдаётся всегда, непустое — один раз (`Err` — уже прочитано).
    pub(crate) fn take(&mut self) -> Result<Option<Arc<[u8]>>, ()> {
        match &self.data {
            None => Ok(None),
            Some(_) if self.used => Err(()),
            Some(d) => {
                self.used = true;
                Ok(Some(d.clone()))
            }
        }
    }

    pub(crate) fn from_stream() -> Body {
        Body { data: None, used: false, streamed: true }
    }

    /// Начало чтения миксином Body (Blink `Body::RejectInvalidConsumption`): `locked`/`disturbed` — состояние
    /// потока владельца (если он есть).
    pub(crate) fn start_read(&mut self, locked: bool, disturbed: bool) -> Result<Plan, &'static str> {
        // Blink: оба признака — вторая ошибка заменяет первую.
        if disturbed {
            return Err("body stream already read");
        }
        if locked {
            return Err("body stream is locked");
        }
        if self.streamed {
            return Ok(Plan::Stream);
        }
        self.take().map(Plan::Bytes).map_err(|()| "body stream already read")
    }

    /// «Использовано» (Fetch «disturbed»): прочитано миксином или поток «потревожен».
    pub(crate) fn is_used(&self, disturbed: bool) -> bool {
        self.used || disturbed
    }

    /// Копия для `clone()`: те же байты (общий буфер), не использована; из потока — вторая ветвь `tee`
    /// делается владельцем.
    pub(crate) fn duplicate(&self, locked: bool, disturbed: bool) -> Result<Body, ()> {
        if self.used || locked || disturbed {
            return Err(());
        }
        Ok(Body { data: self.data.clone(), used: false, streamed: self.streamed })
    }
}

/// Значение `BodyInit` (Fetch «extract a body») для Rust-стороны: что из него получается
/// на странице, решает вызывающий.
pub enum BodyInit<'s> {
    Text(String),
    Bytes(Vec<u8>),
    Blob(Gc<'s, Blob>),
    SearchParams(Gc<'s, UrlSearchParams>),
    FormData(Gc<'s, FormData>),
}

/// Извлечённое тело: байты и `Content-Type` по умолчанию.
pub struct Extracted {
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
}

/// Тело, файл которого не прочитался: запрос с ним — ошибка сети.
pub struct Unread {
    pub error: BlobReadError,
    /// `Content-Type` по умолчанию, от чтения не зависит.
    pub content_type: Option<String>,
}

impl BodyInit<'_> {
    /// Fetch «extract a body» с кодировкой `enc` записей `FormData` (Blink `FormData::EncodeMultiPartFormData` у
    /// списка записей отправки формы, `ConstructEntryList` с `EncodingForFormSubmission`): имена,
    /// значения и имена файлов — в `enc`, незакодируемое — `&#N;`. Прочие виды тела `enc` не меняет.
    pub fn extract_encoded(self, cx: &mut Scope<'_, '_>, enc: &'static encoding_rs::Encoding) -> Result<Extracted, Unread> {
        self.extract_sized(cx, enc).0
    }

    /// [`BodyInit::extract_encoded`] и размер тела, каким его видит Blink до отправки
    /// (`EncodedFormData::SizeInBytes`, сумма в `unsigned`): файл с диска целиком входит как -1.
    /// По нему считаются квота keepalive и `total` события `loadstart` у `XMLHttpRequest.upload`.
    pub fn extract_sized(
        self,
        cx: &mut Scope<'_, '_>,
        enc: &'static encoding_rs::Encoding,
    ) -> (Result<Extracted, Unread>, u64) {
        let (x, failed, extra) = self.encode(cx, enc);
        let size = u64::from((x.bytes.len() as u64).wrapping_add(extra) as u32);
        match failed {
            None => (Ok(x), size),
            Some(error) => (Err(Unread { error, content_type: x.content_type }), size),
        }
    }

    /// Тело, ошибка чтения первого непрочитанного файла (его байт в теле нет) и добавка к длине
    /// байт до размера по Blink.
    fn encode(self, cx: &mut Scope<'_, '_>, enc: &'static encoding_rs::Encoding) -> (Extracted, Option<BlobReadError>, u64) {
        let (mut failed, mut extra) = (None, 0);
        let x = match self {
            BodyInit::Text(s) => Extracted { bytes: s.into_bytes(), content_type: Some("text/plain;charset=UTF-8".into()) },
            BodyInit::Bytes(bytes) => Extracted { bytes, content_type: None },
            BodyInit::Blob(b) => {
                let t = b.content_type();
                let bytes = b.read().map(|b| b.into_owned()).unwrap_or_else(|e| {
                    failed = Some(e);
                    Vec::new()
                });
                extra = b.form_size().wrapping_sub(bytes.len() as u64);
                Extracted { bytes, content_type: (!t.is_empty()).then(|| t.to_string()) }
            }
            BodyInit::SearchParams(p) => Extracted {
                bytes: UrlSearchParams::encoded(p, cx).into_bytes(),
                content_type: Some("application/x-www-form-urlencoded;charset=UTF-8".into()),
            },
            BodyInit::FormData(f) => {
                let boundary = generate_boundary();
                let entries;
                (entries, failed, extra) = FormData::snapshot(f, cx);
                Extracted {
                    bytes: multipart_encode(&entries, &boundary, enc),
                    content_type: Some(format!("multipart/form-data; boundary={boundary}")),
                }
            }
        };
        (x, failed, extra)
    }
}

/// `any body` как значение `BodyInit` (Fetch «extract a body»): `undefined` и `null` — тела нет;
/// `Blob` (и `File`), `FormData`, `URLSearchParams` — по типу, со своим `Content-Type`; буфер или
/// представление — копия байт; остальное — `USVString` (`ToString`: исключение `toString` — как есть,
/// символ — `TypeError` Blink).
fn extract_any<'s>(cx: &mut Scope<'s, '_>, body: Option<JsValue<'s>>) -> Fallible<Option<Source<'s>>> {
    let Some(v) = body.filter(|v| !v.is_undefined() && !v.is_null()) else { return Ok(None) };
    let init = if let Some(b) = v.downcast::<Blob>(cx) {
        BodyInit::Blob(b)
    } else if let Some(f) = v.downcast::<FormData>(cx) {
        BodyInit::FormData(f)
    } else if let Some(p) = v.downcast::<UrlSearchParams>(cx) {
        BodyInit::SearchParams(p)
    } else if let Some(b) = v.as_buffer().filter(|b| !b.is_shared(cx)) {
        BodyInit::Bytes(b.to_vec(cx))
    } else if v.kind(cx) == ValueKind::Symbol {
        return Err(Error::Type("Cannot convert a Symbol value to a string".into()));
    } else {
        match v.to_string(cx) {
            Ok(s) => BodyInit::Text(s),
            Err(e) => return Err(Error::value(cx, e)),
        }
    };
    Ok(Some(match init.extract_sized(cx, encoding_rs::UTF_8) {
        (Ok(x), size) => Source::Bytes(x, size),
        (Err(u), _) => Source::Unread(u),
    }))
}

/// Тело из значения `any`: байты, готовый `ReadableStream` или непрочитанный файл.
pub(crate) enum Source<'s> {
    /// Байты и размер по Blink ([`BodyInit::extract_sized`]).
    Bytes(Extracted, u64),
    Stream(Gc<'s, ReadableStream>),
    Unread(Unread),
}

impl Source<'_> {
    /// Тело без файлов с диска: размер — длина байт.
    pub(crate) fn bytes(x: Extracted) -> Self {
        let size = x.bytes.len() as u64;
        Source::Bytes(x, size)
    }
}

/// Поток тела, файл которого не прочитался (Blink `BodyStreamBuffer::GetError`).
pub(crate) fn unread_stream<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, ReadableStream> {
    let reason = type_error(cx, "network error");
    failed_stream(cx, reason)
}

pub(crate) fn extract_source<'s>(cx: &mut Scope<'s, '_>, body: Option<JsValue<'s>>) -> Fallible<Option<Source<'s>>> {
    if let Some(s) = body.and_then(|v| v.downcast::<ReadableStream>(cx)) {
        return Ok(Some(Source::Stream(s)));
    }
    extract_any(cx, body)
}

/// Поток тела владельца (`body`): уже созданный или, для тела из байт, созданный при первом чтении и
/// запомненный в `slot` (`[SameObject]`); использованное миксином тело даёт занятый закрытый поток.
pub(crate) fn stream_of<'s>(
    cx: &mut Scope<'s, '_>,
    slot: &Member<ReadableStream>,
    data: Option<Arc<[u8]>>,
    used: bool,
) -> Option<Gc<'s, ReadableStream>> {
    if let Some(s) = slot.get(cx) {
        return Some(s);
    }
    let bytes = data?;
    let stream = crate::streams::stream_from_bytes(cx, bytes);
    slot.set(cx, Some(stream));
    if used {
        ReadableStream::body_close_lock_disturb(stream, cx);
    }
    Some(stream)
}

/// `textStream()` миксина Body (Blink `Body::textStream`): без тела — каждый раз новый закрытый
/// поток; иначе поток тела занимается сразу, кодировка — всегда UTF-8, заголовки не читаются.
pub(crate) fn text_stream<'s>(
    cx: &mut Scope<'s, '_>,
    slot: &Member<ReadableStream>,
    data: Option<Arc<[u8]>>,
    used: bool,
) -> Fallible<Gc<'s, ReadableStream>> {
    let Some(stream) = stream_of(cx, slot, data, used) else {
        return crate::streams::closed_stream(cx);
    };
    let (locked, disturbed) = stream.body_flags(cx);
    if used || disturbed {
        return Err(Error::Type("body stream already read".into()));
    }
    if locked {
        return Err(Error::Type("body stream is locked".into()));
    }
    crate::streams::decode_utf8(cx, stream)
}

/// `(locked, disturbed)` потока владельца.
pub(crate) fn flags_of(cx: &mut Scope<'_, '_>, slot: &Member<ReadableStream>) -> (bool, bool) {
    slot.get(cx).map_or((false, false), |s| s.body_flags(cx))
}

/// Тело из байт прочитано миксином: поток владельца (если создан) занят и закрыт.
pub(crate) fn mark_consumed<'s>(cx: &mut Scope<'s, '_>, slot: &Member<ReadableStream>) {
    if let Some(s) = slot.get(cx) {
        ReadableStream::body_close_lock_disturb(s, cx);
    }
}

/// Сбор тела из потока (Blink `BodyStreamBuffer::StartLoading`): куски — `Uint8Array`.
#[derive(Trace)]
struct Collector {
    promise: TracedPromise,
    reader: Member<ReadableStreamDefaultReader>,
    /// Тело ответа `fetch()`: сорванное сигналом отклоняет чтение причиной.
    fetch: Member<FetchBody>,
    #[no_trace]
    acc: GcCell<Acc>,
}

struct Acc {
    bytes: Vec<u8>,
    kind: Kind,
    mime: String,
    iface: &'static str,
}

thread_local! {
    /// Сборщики, ждущие кусков: номер — в данных реакций, корень держит сборщик до конца чтения.
    static COLLECTORS: std::cell::RefCell<std::collections::HashMap<u32, Root<Collector>>> = std::cell::RefCell::default();
    static COLLECTOR_SEQ: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Снимает все незавершённые чтения тел потока (страница или воркер закрывается, изолят ещё жив):
/// Blink `FetchDataLoader::Cancel` при уничтожении контекста — промисы остаются без исхода.
pub fn cancel_body_reads() {
    drop(COLLECTORS.with(|m| std::mem::take(&mut *m.borrow_mut())));
}

fn collector_of<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<(u32, Gc<'s, Collector>)> {
    let id: u32 = a.data().to_string_lossy(cx).parse().ok()?;
    let root = COLLECTORS.with(|m| m.borrow().get(&id).cloned())?;
    Some((id, root.get(cx)))
}

/// Чтение тела-потока миксином Body: промис исполняется, когда поток закрыт. Тип не форма —
/// тело дочитывается и отклоняется (Blink `FetchDataLoader::CreateLoaderAsFailure`), поэтому
/// срыв сигналом во время чтения отклоняет причиной (`fetch` — тело ответа `fetch()`).
pub(crate) fn read_stream<'s>(
    cx: &mut Scope<'s, '_>,
    stream: Gc<'s, ReadableStream>,
    kind: Kind,
    mime: Option<String>,
    iface: &'static str,
    fetch: Option<Gc<'s, FetchBody>>,
) -> Fallible<JsPromise<'s>> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let reader = ReadableStream::body_reader(stream, cx)?;
    let c = Gc::new(
        cx,
        Collector {
            promise: TracedPromise::empty(),
            reader: Member::empty(),
            fetch: Member::empty(),
            acc: GcCell::new(Acc { bytes: Vec::new(), kind, mime: mime.unwrap_or_default(), iface }),
        },
    );
    c.promise.set(cx, Some(promise));
    c.reader.set(cx, Some(reader));
    c.fetch.set(cx, fetch);
    let id = COLLECTOR_SEQ.with(|n| {
        n.set(n.get().wrapping_add(1));
        n.get()
    });
    COLLECTORS.with(|m| m.borrow_mut().insert(id, Root::new(c)));
    collect_step(cx, id, c);
    Ok(promise)
}

fn collect_step<'s>(cx: &mut Scope<'s, '_>, id: u32, c: Gc<'s, Collector>) {
    let promise = c.promise.get(cx).expect("промис");
    let read = c.reader.get(cx).ok_or(Error::Thrown).and_then(|r| ReadableStreamDefaultReader::body_read(r, cx));
    let read = match read {
        Ok(p) => p,
        Err(e) => return finish(cx, id, promise, Err(e)),
    };
    let data = JsValue::string(cx, &id.to_string());
    let _ = read.promise(cx).then(cx, on_chunk, on_error, data);
}

fn finish<'s>(cx: &mut Scope<'s, '_>, id: u32, promise: JsPromise<'s>, r: Result<JsValue<'s>, Error>) {
    COLLECTORS.with(|m| m.borrow_mut().remove(&id));
    let _ = match r {
        Ok(v) => promise.resolve(cx, v),
        Err(e) => {
            let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
            promise.reject(cx, v)
        }
    };
}

fn on_chunk<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    let Some((id, c)) = collector_of(cx, a) else { return Ok(u) };
    let promise = c.promise.get(cx).expect("промис");
    let Some(result) = a.get(0).as_object() else { return Ok(u) };
    let done = result.get(cx, "done").map(|d| d.as_bool() == Some(true)).unwrap_or(true);
    if done {
        let (bytes, kind, mime, iface) = c.acc.with(cx, |a| (std::mem::take(&mut a.bytes), a.kind, a.mime.clone(), a.iface));
        let r = value_of(cx, &bytes, kind, &mime, iface, bytes.is_empty());
        finish(cx, id, promise, r);
        return Ok(u);
    }
    let value = result.get(cx, "value").unwrap_or(u);
    match value.as_buffer().filter(|b| b.kind() == BufferKind::Uint8 && !b.is_shared(cx)) {
        Some(b) => {
            let v = b.to_vec(cx);
            c.acc.with(cx, |a| a.bytes.extend_from_slice(&v));
            collect_step(cx, id, c);
        }
        None => finish(
            cx,
            id,
            promise, Err(Error::Type("Failed to fetch".into())),
        ),
    }
    Ok(u)
}

fn on_error<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let u = JsValue::undefined(cx);
    if let Some((id, c)) = collector_of(cx, a) {
        let promise = c.promise.get(cx).expect("промис");
        COLLECTORS.with(|m| m.borrow_mut().remove(&id));
        // Сигнал сорвал тело `fetch()` (Blink `BodyStreamBuffer::Abort` → `BodyConsumerBase::Abort`,
        // `ForwardReasonToFetchBodyAbort`): причина сигнала. Иначе Blink
        // `ReadableStreamBytesConsumer::OnRejected` → `DidFetchDataLoadFailed`: причина потока не видна.
        let e = match c.fetch.get(cx).and_then(|f| FetchBody::reason(f, cx)) {
            Some(reason) => Error::value(cx, reason),
            None => Error::Type("Failed to fetch".into()),
        };
        finish(cx, id, promise, Err(e));
    }
    Ok(u)
}

/// Исключение V8 `e` с префиксом в `message` (Blink оборачивает так ошибки, которые бросил
/// сам V8, но не исключения кода страницы): `message` объекта-ошибки заменяется на месте.
pub(crate) fn prefixed<'s>(cx: &mut Scope<'s, '_>, e: JsValue<'s>, prefix: &str) -> Error {
    let message = e.as_object().and_then(|o| o.get(cx, "message").ok().map(|m| (o, m)));
    if let Some((o, m)) = message {
        let text = format!("{prefix}{}", m.to_string_lossy(cx));
        let v = JsValue::string(cx, &text);
        let _ = JsObject::create_data_property(o, cx, "message", v);
    }
    Error::value(cx, e)
}

/// Fetch «Content-Type» тела по умолчанию из случайной границы `multipart/form-data`:
/// Blink `FormDataEncoder::GenerateUniqueBoundaryString` — префикс `----WebKitFormBoundary` и
/// 16 знаков таблицы Blink (`A–Z`, `a–z`, `0–9`, `A`, `B`) по случайным байтам. Случайность
/// та же, что у Chrome (граница видна странице в заголовке и в теле, не в профиле).
pub(crate) fn generate_boundary() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    const MAP: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789AB";
    let mut out = String::from("----WebKitFormBoundary");
    let mut bits = 0u64;
    for i in 0..16 {
        if i % 8 == 0 {
            bits = RandomState::new().build_hasher().finish();
        }
        out.push(MAP[(bits & 0x3f) as usize] as char);
        bits >>= 8;
    }
    out
}

/// HTML «multipart/form-data encoding algorithm» в виде Blink `FormData::EncodeMultiPartFormData`:
/// имя, значение и имя файла — байты в кодировке `enc` (Blink `TextEncoding::Encode` с
/// `kXmlCharRef`: незакодируемое — `&#N;`); значение — с переводом строк в CRLF до кодирования
/// (`NormalizeLineEndingsToCrLf`); имя и имя файла в кавычках — по байтам `AppendQuotedString`:
/// `"` — `%22`, у имени перевод строки (`LF`, `CR`, `CRLF`) — `%0D%0A` (`kNormalizeCRLF`), у имени
/// файла `CR` — `%0D`, `LF` — `%0A` (`kDoNotNormalizeCRLF`). Тип файла — UTF-8 (`mime_type.Utf8()`).
pub(crate) fn multipart_encode(entries: &[(String, FormValue)], boundary: &str, enc: &'static encoding_rs::Encoding) -> Vec<u8> {
    fn crlf(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push_str("\r\n");
                }
                '\n' => out.push_str("\r\n"),
                c => out.push(c),
            }
        }
        out
    }
    fn quoted(out: &mut Vec<u8>, s: &str, enc: &'static encoding_rs::Encoding, normalize: bool) {
        let (b, _, _) = enc.encode(s);
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'\n' if normalize => out.extend_from_slice(b"%0D%0A"),
                b'\n' => out.extend_from_slice(b"%0A"),
                b'\r' if normalize => {
                    out.extend_from_slice(b"%0D%0A");
                    if b.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                }
                b'\r' => out.extend_from_slice(b"%0D"),
                b'"' => out.extend_from_slice(b"%22"),
                c => out.push(c),
            }
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (name, value) in entries {
        out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"").as_bytes());
        quoted(&mut out, name, enc, true);
        out.push(b'"');
        match value {
            FormValue::Text(t) => {
                out.extend_from_slice(b"\r\n\r\n");
                out.extend_from_slice(&enc.encode(&crlf(t)).0);
            }
            FormValue::File { name, content_type, bytes } => {
                let t = if content_type.is_empty() { "application/octet-stream" } else { content_type };
                out.extend_from_slice(b"; filename=\"");
                quoted(&mut out, name, enc, false);
                out.extend_from_slice(format!("\"\r\nContent-Type: {t}\r\n\r\n").as_bytes());
                out.extend_from_slice(bytes);
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// Часть разобранного `multipart/form-data`.
pub(crate) enum Part {
    Text(String),
    File { name: String, content_type: String, bytes: Vec<u8> },
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// Параметр `key` значения заголовка вида `a; k="v"; k2=v2` (имя — без учёта регистра).
fn parameter(header: &str, key: &str) -> Option<String> {
    for p in header.split(';').skip(1) {
        let (k, v) = p.split_once('=')?;
        if k.trim().eq_ignore_ascii_case(key) {
            let v = v.trim();
            return Some(match v.strip_prefix('"') {
                Some(q) => q.split('"').next().unwrap_or("").to_string(),
                None => v.to_string(),
            });
        }
    }
    None
}

/// Разбор тела `multipart/form-data` с границей `boundary`; `None` — не разбирается.
pub(crate) fn multipart_parse(data: &[u8], boundary: &str) -> Option<Vec<(String, Part)>> {
    let delim = format!("--{boundary}").into_bytes();
    let next_delim = format!("\r\n--{boundary}").into_bytes();
    let mut pos = find(data, &delim, 0)? + delim.len();
    let mut out = Vec::new();
    loop {
        if let Some(rest) = data[pos..].strip_prefix(b"--") {
            // Закрывающий разделитель: дальше — отступ транспорта и CRLF (или конец данных).
            let rest = rest.strip_prefix(b"\r\n").map_or_else(
                || {
                    let t = rest
                        .iter()
                        .position(|b| !matches!(b, b' ' | b'\t'))
                        .unwrap_or(rest.len());
                    (t == rest.len() || rest[t..].starts_with(b"\r\n")).then_some(&rest[..0])
                },
                Some,
            );
            return rest.map(|_| out);
        }
        while matches!(data.get(pos), Some(b' ' | b'\t')) {
            pos += 1;
        }
        if !data[pos..].starts_with(b"\r\n") {
            return None;
        }
        pos += 2;
        let head_end = if data[pos..].starts_with(b"\r\n") { pos } else { find(data, b"\r\n\r\n", pos)? };
        let head = String::from_utf8_lossy(&data[pos..head_end]).into_owned();
        let body_start = head_end + if head_end == pos { 2 } else { 4 };
        let body_end = find(data, &next_delim, body_start)?;
        let (mut name, mut filename, mut content_type) = (None, None, String::new());
        for line in head.split("\r\n") {
            let Some((h, v)) = line.split_once(':') else { continue };
            if h.trim().eq_ignore_ascii_case("content-disposition") {
                name = parameter(v, "name");
                filename = parameter(v, "filename");
            } else if h.trim().eq_ignore_ascii_case("content-type") {
                content_type = v.trim().to_string();
            }
        }
        let content = &data[body_start..body_end];
        // Часть без `Content-Disposition` с именем — ошибка разбора.
        let name = name?;
        out.push((
            name,
            match filename {
                Some(f) => Part::File { name: f, content_type, bytes: content.to_vec() },
                None => Part::Text(String::from_utf8_lossy(content).into_owned()),
            },
        ));
        pos = body_end + next_delim.len();
    }
}

/// Что за форма в `Content-Type` (Fetch «formData()»).
enum Form {
    Urlencoded,
    Multipart(String),
}

/// `Content-Type` для `formData()` (Blink `Body::formData`): `Err(true)` — `multipart/form-data` без
/// границы или с пустой (`Invalid MIME type`, тело не читается), `Err(false)` — тип не форма, не разбирается или
/// заголовка нет (тело дочитывается, `Failed to fetch`).
fn form_kind(mime: Option<&str>) -> Result<Form, bool> {
    let Some(m) = mime else { return Err(false) };
    let essence = m.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match essence.as_str() {
        "application/x-www-form-urlencoded" => Ok(Form::Urlencoded),
        "multipart/form-data" => parameter(m, "boundary").filter(|b| !b.is_empty()).map(Form::Multipart).ok_or(true),
        _ => Err(false),
    }
}

/// `formData()` у `multipart/form-data` без границы: свободное тело отклоняется нетронутым
/// ([`invalid_mime`]), его вызывающий не берёт.
pub(crate) fn lacks_boundary(kind: Kind, mime: Option<&str>) -> bool {
    matches!(kind, Kind::FormData) && matches!(form_kind(mime), Err(true))
}

pub(crate) fn invalid_mime<'s>(cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
    rejected(cx, Error::Type("Invalid MIME type".into()))
}

/// Способ чтения тела.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Json,
    Text,
    ArrayBuffer,
    Bytes,
    Blob,
    FormData,
}

/// Промис, который исполнит задача цикла: держит его до исполнения.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

/// Отклонённый промис с ошибкой `e` без префикса члена (как Blink: `TypeError: Invalid MIME type`).
pub(crate) fn rejected<'s>(cx: &mut Scope<'s, '_>, e: Error) -> Fallible<JsPromise<'s>> {
    let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
    p.reject(cx, v).map_err(|_| Error::Thrown)?;
    Ok(p)
}

fn value_of<'s>(cx: &mut Scope<'s, '_>, bytes: &[u8], kind: Kind, mime: &str, iface: &str, empty: bool) -> Result<JsValue<'s>, Error> {
    Ok(match kind {
        Kind::Json => {
            let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            match JsValue::parse_json(cx, &String::from_utf8_lossy(bytes)) {
                Ok(v) => v,
                Err(e) if empty => {
                    // Blink: пустое «null body» — текст без `JSON`.
                    if let Some(o) = e.as_object() {
                        let m = JsValue::string(cx, "Unexpected end of input");
                        let _ = JsObject::create_data_property(o, cx, "message", m);
                    }
                    return Err(Error::value(cx, e));
                }
                Err(e) => return Err(prefixed(cx, e, &format!("Failed to execute 'json' on '{iface}': "))),
            }
        }
        Kind::Text => {
            let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            JsValue::string(cx, &String::from_utf8_lossy(bytes))
        }
        Kind::ArrayBuffer => JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes.to_vec()).expect("ArrayBuffer любой длины").into(),
        Kind::Bytes => JsBuffer::new(cx, BufferKind::Uint8, bytes.to_vec()).expect("Uint8Array любой длины").into(),
        Kind::Blob => {
            let b = Blob::new(cx, bytes.to_vec(), mime);
            to_js(cx, b).into()
        }
        Kind::FormData => {
            let list = match form_kind(Some(mime)) {
                Ok(Form::Urlencoded) => ::url::form_urlencoded::parse(bytes)
                    .map(|(k, v)| (k.into_owned(), Part::Text(v.into_owned())))
                    .collect(),
                Ok(Form::Multipart(b)) => multipart_parse(bytes, &b).ok_or_else(|| Error::Type("Failed to fetch".into()))?,
                Err(_) => return Err(Error::Type("Failed to fetch".into())),
            };
            let f = FormData::empty(cx);
            for (name, part) in list {
                match part {
                    Part::Text(t) => FormData::push_text(f, cx, name, t),
                    Part::File { name: file_name, content_type, bytes } => {
                        let file = Blob::new_file(cx, bytes, &content_type, &file_name, None);
                        FormData::push_file(f, cx, name, file);
                    }
                }
            }
            to_js(cx, f).into()
        }
    })
}

/// Чтение тела миксином Body: `data` — результат [`Body::take`]. Пустое тело отдаётся
/// сразу (промис исполнен), непустое — задачей цикла (Chrome 157: после микрозадач, до
/// таймера 0 мс, поставленного позже; `./x chrome`); `mime` — значение `Content-Type`.
pub(crate) fn read<'s>(
    cx: &mut Scope<'s, '_>,
    data: Option<Arc<[u8]>>,
    kind: Kind,
    mime: Option<String>,
    iface: &'static str,
) -> Fallible<JsPromise<'s>> {
    // Blink `on_no_body_reject`: без тела форма есть только у urlencoded.
    if data.is_none() && matches!(kind, Kind::FormData) && !matches!(form_kind(mime.as_deref()), Ok(Form::Urlencoded)) {
        return invalid_mime(cx);
    }
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let mime = mime.unwrap_or_default();
    let Some(data) = data else {
        match value_of(cx, &[], kind, &mime, iface, true) {
            Ok(v) => promise.resolve(cx, v).map_err(|_| Error::Thrown)?,
            Err(e) => {
                let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
                promise.reject(cx, v).map_err(|_| Error::Thrown)?;
            }
        }
        return Ok(promise);
    };
    let pending = Gc::new(cx, Pending { promise: TracedPromise::empty() });
    pending.promise.set(cx, Some(promise));
    let pending = Root::new(pending);
    post_task(cx, TaskSource::Networking, move |cx| {
        let promise = pending.get(cx).promise.get(cx).expect("промис");
        match value_of(cx, &data, kind, &mime, iface, false) {
            Ok(v) => promise.resolve(cx, v),
            Err(e) => {
                let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
                promise.reject(cx, v)
            }
        }
    });
    Ok(promise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_shape() {
        let b = generate_boundary();
        assert!(b.starts_with("----WebKitFormBoundary"));
        assert_eq!(b.len(), "----WebKitFormBoundary".len() + 16);
        assert!(b["----WebKitFormBoundary".len()..].bytes().all(|c| c.is_ascii_alphanumeric()));
    }

    /// Ожидания — Chrome 157 (`./x chrome`: `new Response(formData).text()`).
    #[test]
    fn multipart_encoding_matches_chrome() {
        let e = vec![
            ("a\n\"b".to_string(), FormValue::Text("x\ny\rz\r\nw".into())),
            ("c".into(), FormValue::File { name: "x\n\"y\\".into(), content_type: String::new(), bytes: b"zz".to_vec() }),
            ("d".into(), FormValue::File { name: "q".into(), content_type: "a/b".into(), bytes: Vec::new() }),
        ];
        let got = String::from_utf8(multipart_encode(&e, "B", encoding_rs::UTF_8)).expect("UTF-8");
        assert_eq!(
            got,
            "--B\r\nContent-Disposition: form-data; name=\"a%0D%0A%22b\"\r\n\r\nx\r\ny\r\nz\r\nw\r\n\
             --B\r\nContent-Disposition: form-data; name=\"c\"; filename=\"x%0A%22y\\\"\r\nContent-Type: application/octet-stream\r\n\r\nzz\r\n\
             --B\r\nContent-Disposition: form-data; name=\"d\"; filename=\"q\"\r\nContent-Type: a/b\r\n\r\n\r\n--B--\r\n"
        );
        assert_eq!(multipart_encode(&[], "B", encoding_rs::UTF_8), b"--B--\r\n");
    }

    /// Кодировка отправки формы (Blink `FormData::EncodeMultiPartFormData` с `encoding_`
    /// windows-1252): байты в ней, незакодируемое — `&#N;`, экранирование — по байтам.
    #[test]
    fn multipart_encoding_in_form_charset() {
        let e = vec![
            ("é\r€ж".to_string(), FormValue::Text("ü\n😂".into())),
            ("f".into(), FormValue::File { name: "ж\r\"é".into(), content_type: "té/x".into(), bytes: vec![0xff] }),
        ];
        let got = multipart_encode(&e, "B", encoding_rs::WINDOWS_1252);
        let mut want = b"--B\r\nContent-Disposition: form-data; name=\"\xe9%0D%0A\x80&#1078;\"\r\n\r\n\xfc\r\n&#128514;\r\n".to_vec();
        want.extend_from_slice(b"--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"&#1078;%0D%22\xe9\"\r\n");
        want.extend_from_slice("Content-Type: té/x\r\n\r\n".as_bytes());
        want.extend_from_slice(b"\xff\r\n--B--\r\n");
        assert_eq!(got, want);
        let utf8 = multipart_encode(&e[..1], "B", encoding_rs::UTF_8);
        assert_eq!(utf8, "--B\r\nContent-Disposition: form-data; name=\"é%0D%0A€ж\"\r\n\r\nü\r\n😂\r\n--B--\r\n".as_bytes());
    }

    /// WPT `html/semantics/forms/form-submission-0/multipart-formdata.window.js`, случаи с
    /// `formEncoding: "windows-1252"` и их ожидания (одинокий суррогат в записи уже U+FFFD —
    /// записи `FormData` хранятся как USV).
    #[test]
    fn multipart_wpt_windows_1252() {
        let enc = encoding_rs::WINDOWS_1252;
        let one = |name: &str, value: FormValue| multipart_encode(&[(name.into(), value)], "B", enc);
        assert_eq!(
            one("aəb", FormValue::Text("c\u{FFFD}d".into())),
            b"--B\r\nContent-Disposition: form-data; name=\"a&#601;b\"\r\n\r\nc&#65533;d\r\n--B--\r\n"
        );
        let file = FormValue::File { name: "💩".into(), content_type: "text/plain".into(), bytes: Vec::new() };
        assert_eq!(
            one("á", file),
            b"--B\r\nContent-Disposition: form-data; name=\"\xE1\"; filename=\"&#128169;\"\r\nContent-Type: text/plain\r\n\r\n\r\n--B--\r\n"
        );
        assert_eq!(
            one("\u{FFFD}", FormValue::Text("\u{FFFD}".into())),
            b"--B\r\nContent-Disposition: form-data; name=\"&#65533;\"\r\n\r\n&#65533;\r\n--B--\r\n"
        );
    }

    #[test]
    fn multipart_round_trip() {
        let e = vec![
            ("a".to_string(), FormValue::Text("1\r\n2".into())),
            ("f".into(), FormValue::File { name: "n.txt".into(), content_type: "t/x".into(), bytes: b"\r\n-B\r\nzz".to_vec() }),
        ];
        let parsed = multipart_parse(&multipart_encode(&e, "B", encoding_rs::UTF_8), "B").expect("разбор");
        assert_eq!(parsed.len(), 2);
        assert!(matches!(&parsed[0], (n, Part::Text(t)) if n == "a" && t == "1\r\n2"));
        assert!(matches!(&parsed[1], (n, Part::File { name, content_type, bytes })
            if n == "f" && name == "n.txt" && content_type == "t/x" && bytes == b"\r\n-B\r\nzz"));
        assert!(multipart_parse(b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nx", "B").is_none());
    }

    #[test]
    fn form_kinds() {
        assert!(matches!(form_kind(Some("application/x-www-form-urlencoded;charset=utf-8")), Ok(Form::Urlencoded)));
        assert!(matches!(form_kind(Some("multipart/form-data; boundary=\"x y\"")), Ok(Form::Multipart(b)) if b == "x y"));
        for m in ["multipart/form-data", "multipart/form-data; boundary=\"\"", "multipart/form-data; boundary=", "Multipart/Form-Data;BOUNDARY=\"\""] {
            assert!(matches!(form_kind(Some(m)), Err(true)), "{m}");
        }
        assert!(matches!(form_kind(Some("text/plain")), Err(false)));
        assert!(matches!(form_kind(Some("nonsense")), Err(false)));
        assert!(matches!(form_kind(None), Err(false)));
    }
}
