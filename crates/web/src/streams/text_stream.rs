//! `TextEncoderStream` и `TextDecoderStream` (Encoding Standard §9). Порт Blink
//! `modules/encoding/text_encoder_stream.cc`, `text_decoder_stream.cc`,
//! `core/streams/text_decoder_transformer.cc`: `TransformStream` со встроенным
//! преобразователем (`TransformStream::Create` с `TransformStreamTransformer`), у
//! которого нет объекта `transformer` — алгоритмы Rust в данных контроллера.

use super::compression::{Engine, Format, OsFamily};
use super::pipe;
use super::readable::{ReadableStream, create_readable};
use super::transform::{TransformStream, native_parts};
use super::writable::WritableStream;
use crate::codec::Session;
use encoding_rs::Encoding;
use untra_bindings::TextDecoderOptions;
use untra_js::{
    Args, BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsValue, Member, Scope, Trace,
    Wrappable, WrapperSlot,
};

struct Decoder {
    session: Session,
    encoding: &'static Encoding,
    fatal: bool,
    ignore_bom: bool,
}

enum Kind {
    Encoder(EncoderState),
    Decoder(Decoder),
    /// `CompressionStream` / `DecompressionStream`.
    Engine(Engine),
}

/// Состояние встроенного преобразователя; живёт в `TransformStream`.
#[derive(Trace)]
pub(crate) struct TextState {
    #[no_trace]
    kind: GcCell<Kind>,
}

impl TextState {
    fn engine(engine: Engine) -> Self {
        Self { kind: GcCell::new(Kind::Engine(engine)) }
    }
}

const REPLACEMENT: char = '\u{FFFD}';

fn utf8_of(units: &[u16], out: &mut Vec<u8>) {
    let mut buf = [0u8; 4];
    for c in char::decode_utf16(units.iter().copied()) {
        out.extend_from_slice(c.unwrap_or(REPLACEMENT).encode_utf8(&mut buf).as_bytes());
    }
}

/// Состояние кодировщика: отложенный старший суррогат (`pending_high_surrogate_` Blink).
#[derive(Default)]
struct EncoderState {
    pending_high: Option<u16>,
}

impl EncoderState {
    /// «Encode and enqueue a chunk» (`Transform`, `Encode16BitString`): пустой результат —
    /// ничего не ставить в очередь.
    fn encode(&mut self, units: &[u16]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut units = units;
        if units.is_empty() {
            return out;
        }
        if let Some(high) = self.pending_high.take() {
            match units.first() {
                Some(&low) if (0xDC00..=0xDFFF).contains(&low) => {
                    utf8_of(&[high, low], &mut out);
                    units = &units[1..];
                }
                _ => out.extend_from_slice("\u{FFFD}".as_bytes()),
            }
        }
        if let Some(&last) = units.last()
            && (0xD800..=0xDBFF).contains(&last)
        {
            self.pending_high = Some(last);
            units = &units[..units.len() - 1];
        }
        utf8_of(units, &mut out);
        out
    }

    /// «Encode and flush»: отложенный старший суррогат — U+FFFD.
    fn flush(&mut self) -> Option<Vec<u8>> {
        self.pending_high.take().map(|_| "\u{FFFD}".as_bytes().to_vec())
    }
}

/// Один вызов декодера сеанса; пустой вывод (после среза BOM) — `None`; ошибка при
/// `fatal` — `Err`.
fn decode_chunk(
    session: &mut Session,
    encoding: &'static Encoding,
    fatal: bool,
    ignore_bom: bool,
    bytes: &[u8],
    more: bool,
) -> Result<Option<String>, ()> {
    match session.decode(encoding, fatal, ignore_bom, bytes, more) {
        None => Err(()),
        Some(s) if s.is_empty() => Ok(None),
        Some(s) => Ok(Some(s)),
    }
}

fn undefined<'s>(cx: &mut Scope<'s, '_>) -> Fallible<JsValue<'s>> {
    Ok(JsValue::undefined(cx))
}

/// Контекст синхронного вызова страницы у ошибки преобразователя; брошенное значение JS — как есть.
fn with_call_context<T>(r: Fallible<T>) -> Fallible<T> {
    let Some(prefix) = super::writable::sync_call() else {
        return r;
    };
    r.map_err(|e| match e {
        Error::Type(m) => Error::Type(format!("{prefix}{m}")),
        Error::Range(m) => Error::Range(format!("{prefix}{m}")),
        e => e,
    })
}

pub(super) fn transform<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    with_call_context(transform_chunk(cx, a))
}

pub(super) fn flush<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    with_call_context(flush_chunks(cx, a))
}

/// Алгоритм преобразования: «encode and enqueue a chunk» / «decode and enqueue a chunk».
fn transform_chunk<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((controller, state)) = native_parts(cx, a) else {
        return undefined(cx);
    };
    let chunk = a.get(0);
    if state.kind.with(cx, |k| matches!(k, Kind::Engine(_))) {
        // `V8BufferSource`: `ArrayBuffer` или представление, не разделяемое.
        let bytes = match chunk.as_buffer() {
            Some(b) if !b.is_shared(cx) => b.to_vec(cx),
            _ => {
                return Err(Error::Type(
                    "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.".into(),
                ));
            }
        };
        return engine_step(cx, controller, state, Some(bytes));
    }
    let output = if state.kind.with(cx, |k| matches!(k, Kind::Encoder(_))) {
        // `IDLString`: `ToString` куска, одиночные суррогаты сохраняются.
        let input = chunk.to_string_utf16(cx).map_err(|e| Error::value(cx, e))?;
        let bytes = state.kind.with(cx, |k| match k {
            Kind::Encoder(e) => e.encode(&input),
            Kind::Decoder(_) | Kind::Engine(_) => Vec::new(),
        });
        if bytes.is_empty() {
            return undefined(cx);
        }
        JsBuffer::new(cx, BufferKind::Uint8, bytes)
            .ok_or_else(|| Error::Range("Array buffer allocation failed".into()))?
            .into()
    } else {
        let bytes = match chunk.as_buffer() {
            Some(b) if !b.is_shared(cx) => b.to_vec(cx),
            _ => {
                return Err(Error::Type(
                    "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.".into(),
                ));
            }
        };
        match decode(cx, state, &bytes, true)? {
            Some(s) => JsValue::string(cx, &s),
            None => return undefined(cx),
        }
    };
    controller.enqueue(cx, output)?;
    undefined(cx)
}

/// Алгоритм закрытия: «encode and flush» (без отложенного суррогата — пусто) /
/// «flush and enqueue».
fn flush_chunks<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let Some((controller, state)) = native_parts(cx, a) else {
        return undefined(cx);
    };
    if state.kind.with(cx, |k| matches!(k, Kind::Engine(_))) {
        return engine_step(cx, controller, state, None);
    }
    let flushed = state.kind.with(cx, |k| match k {
        Kind::Encoder(e) => Some(e.flush()),
        Kind::Decoder(_) | Kind::Engine(_) => None,
    });
    if let Some(pending) = flushed {
        if let Some(bytes) = pending {
            let chunk: JsValue = JsBuffer::new(cx, BufferKind::Uint8, bytes)
                .ok_or_else(|| Error::Range("Array buffer allocation failed".into()))?
                .into();
            controller.enqueue(cx, chunk)?;
        }
        return undefined(cx);
    }
    if let Some(s) = decode(cx, state, &[], false)? {
        let chunk = JsValue::string(cx, &s);
        controller.enqueue(cx, chunk)?;
    }
    undefined(cx)
}

/// Шаг сжатия или распаковки (`Transform` при `Some`, `Flush` при `None`): куски вывода
/// ставятся в очередь по порядку, затем — ошибка `TypeError`, если она была.
fn engine_step<'s>(
    cx: &mut Scope<'s, '_>,
    controller: Gc<'s, super::transform::TransformStreamDefaultController>,
    state: Gc<'s, TextState>,
    input: Option<Vec<u8>>,
) -> Fallible<JsValue<'s>> {
    let out = state.kind.with(cx, |k| match k {
        Kind::Engine(e) => Some(match &input {
            Some(bytes) => e.write(bytes),
            None => e.finish(),
        }),
        _ => None,
    });
    let out = out.unwrap_or_default();
    for bytes in out.chunks {
        let chunk: JsValue = JsBuffer::new(cx, BufferKind::Uint8, bytes)
            .ok_or_else(|| Error::Range("Array buffer allocation failed".into()))?
            .into();
        controller.enqueue(cx, chunk)?;
    }
    match out.error {
        Some(message) => Err(Error::Type(message)),
        None => undefined(cx),
    }
}

/// Вызов декодера состояния; ошибка при `fatal` — `TypeError`.
fn decode<'s>(
    cx: &mut Scope<'s, '_>,
    state: Gc<'s, TextState>,
    bytes: &[u8],
    more: bool,
) -> Fallible<Option<String>> {
    state
        .kind
        .with(cx, |k| match k {
            Kind::Decoder(d) => decode_chunk(&mut d.session, d.encoding, d.fatal, d.ignore_bom, bytes, more),
            Kind::Encoder(_) | Kind::Engine(_) => Ok(None),
        })
        .map_err(|()| Error::Type("The encoded data is not valid.".into()))
}

#[derive(Trace)]
pub struct TextEncoderStream {
    wrapper: WrapperSlot,
    transform: Member<TransformStream>,
}

impl Wrappable for TextEncoderStream {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextEncoderStream"
    }
}

impl TextEncoderStream {
    /// `new TextEncoderStream()`.
    pub fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let state = Gc::new(cx, TextState { kind: GcCell::new(Kind::Encoder(EncoderState::default())) });
        let transform = TransformStream::construct(cx, None, None, None, Some(state))?;
        let this = Gc::new(cx, TextEncoderStream { wrapper: WrapperSlot::new(), transform: Member::empty() });
        this.transform.set(cx, Some(transform));
        Ok(this)
    }

    pub fn encoding<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "utf-8".into()
    }

    pub fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ReadableStream>> {
        side(cx, &this.transform, |t, cx| t.readable.get(cx))
    }

    pub fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, WritableStream>> {
        side(cx, &this.transform, |t, cx| t.writable.get(cx))
    }
}

#[derive(Trace)]
pub struct TextDecoderStream {
    wrapper: WrapperSlot,
    transform: Member<TransformStream>,
    #[no_trace]
    encoding: &'static Encoding,
    #[no_trace]
    fatal: bool,
    #[no_trace]
    ignore_bom: bool,
}

impl Wrappable for TextDecoderStream {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextDecoderStream"
    }
}

impl TextDecoderStream {
    /// `new TextDecoderStream(label, options)`; метка по умолчанию — `"utf-8"` (IDL).
    pub fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        label: String,
        options: TextDecoderOptions,
    ) -> Fallible<Gc<'s, Self>> {
        let encoding = Encoding::for_label(label.as_bytes())
            .filter(|e| *e != encoding_rs::REPLACEMENT)
            .ok_or_else(|| Error::Range(format!("The encoding label provided ('{label}') is invalid.")))?;
        let decoder = Decoder { session: Session::default(), encoding, fatal: options.fatal, ignore_bom: options.ignore_bom };
        let state = Gc::new(cx, TextState { kind: GcCell::new(Kind::Decoder(decoder)) });
        let transform = TransformStream::construct(cx, None, None, None, Some(state))?;
        let this = Gc::new(
            cx,
            TextDecoderStream {
                wrapper: WrapperSlot::new(),
                transform: Member::empty(),
                encoding,
                fatal: options.fatal,
                ignore_bom: options.ignore_bom,
            },
        );
        this.transform.set(cx, Some(transform));
        Ok(this)
    }

    pub fn encoding<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.encoding.name().to_ascii_lowercase()
    }

    pub fn fatal<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.fatal
    }

    pub fn ignore_bom<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.ignore_bom
    }

    pub fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ReadableStream>> {
        side(cx, &this.transform, |t, cx| t.readable.get(cx))
    }

    pub fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, WritableStream>> {
        side(cx, &this.transform, |t, cx| t.writable.get(cx))
    }
}

/// `CompressionStream` / `DecompressionStream`: `TransformStream` со встроенным движком.
macro_rules! compression_stream {
    ($name:ident) => {
        #[derive(Trace)]
        pub struct $name {
            wrapper: WrapperSlot,
            transform: Member<TransformStream>,
        }

        impl Wrappable for $name {
            fn wrapper_slot(&self) -> &WrapperSlot {
                &self.wrapper
            }
            fn interface_name(&self) -> &'static str {
                stringify!($name)
            }
        }

        impl $name {
            fn build<'s>(
                cx: &mut Scope<'s, '_>,
                format: &str,
                engine: impl FnOnce(Format) -> Engine,
            ) -> Fallible<Gc<'s, Self>> {
                let format = Format::lookup(format).map_err(Error::Type)?;
                let state = Gc::new(cx, TextState::engine(engine(format)));
                let transform = TransformStream::construct(cx, None, None, None, Some(state))?;
                let this = Gc::new(cx, $name { wrapper: WrapperSlot::new(), transform: Member::empty() });
                this.transform.set(cx, Some(transform));
                Ok(this)
            }

            pub fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ReadableStream>> {
                side(cx, &this.transform, |t, cx| t.readable.get(cx))
            }

            pub fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, WritableStream>> {
                side(cx, &this.transform, |t, cx| t.writable.get(cx))
            }
        }
    };
}

compression_stream!(CompressionStream);
compression_stream!(DecompressionStream);

impl CompressionStream {
    /// `new CompressionStream(format)`; `os` — семейство ОС для байта ОС заголовка gzip
    /// (из профиля, передаёт вызывающий).
    pub fn new<'s>(cx: &mut Scope<'s, '_>, format: &str, os: OsFamily) -> Fallible<Gc<'s, Self>> {
        Self::build(cx, format, |f| Engine::Deflate(super::compression::Deflater::new(f, os)))
    }
}

impl DecompressionStream {
    /// `new DecompressionStream(format)`.
    pub fn constructor<'s>(cx: &mut Scope<'s, '_>, format: String) -> Fallible<Gc<'s, Self>> {
        Self::build(cx, &format, |f| Engine::Inflate(super::compression::Inflater::new(f)))
    }
}

/// Поток строк из потока байт (`textStream()`; Blink `Body::textStream`, `Blob::textStream`):
/// UTF-8 с заменой ошибок и срезом BOM, `pipeThrough` без вызовов JS. `source` свободен.
pub(crate) fn decode_utf8<'s>(
    cx: &mut Scope<'s, '_>,
    source: Gc<'s, ReadableStream>,
) -> Fallible<Gc<'s, ReadableStream>> {
    let decoder = Decoder {
        session: Session::default(),
        encoding: encoding_rs::UTF_8,
        fatal: false,
        ignore_bom: false,
    };
    let state = Gc::new(cx, TextState { kind: GcCell::new(Kind::Decoder(decoder)) });
    let transform = TransformStream::construct(cx, None, None, None, Some(state))?;
    let (Some(readable), Some(writable)) = (transform.readable.get(cx), transform.writable.get(cx)) else {
        return Err(Error::Type("The stream is not initialized.".into()));
    };
    let options = pipe::Options { prevent_abort: false, prevent_cancel: false, prevent_close: false };
    let promise = pipe::start(cx, source, writable, options, None)?;
    promise.promise(cx).mark_handled();
    Ok(readable)
}

/// Новый сразу закрытый поток (`textStream()` без тела).
pub(crate) fn closed_stream<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ReadableStream>> {
    let started = JsValue::undefined(cx);
    let stream = create_readable(cx, started, None, None, 1.0, None)?;
    if let Some(controller) = stream.controller.get(cx) {
        controller.close(cx);
    }
    Ok(stream)
}

/// Сторона `TransformStream`, созданного конструктором (оба конца заданы всегда).
fn side<'s, T: Trace + 'static>(
    cx: &mut Scope<'s, '_>,
    transform: &Member<TransformStream>,
    get: impl FnOnce(Gc<'s, TransformStream>, &mut Scope<'s, '_>) -> Option<Gc<'s, T>>,
) -> Fallible<Gc<'s, T>> {
    transform
        .get(cx)
        .and_then(|t| get(t, cx))
        .ok_or_else(|| Error::Type("The stream is not initialized.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(state: &mut EncoderState, s: &[u16]) -> Vec<u8> {
        state.encode(s)
    }

    fn u16s(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn encoder_plain_and_empty() {
        let mut e = EncoderState::default();
        assert_eq!(enc(&mut e, &u16s("aé€")), "aé€".as_bytes());
        assert!(enc(&mut e, &[]).is_empty());
        assert!(e.flush().is_none());
    }

    #[test]
    fn encoder_pair_split_across_chunks() {
        let mut e = EncoderState::default();
        assert!(enc(&mut e, &[0xD83D]).is_empty());
        assert_eq!(enc(&mut e, &[0xDE00]), [0xF0, 0x9F, 0x98, 0x80]);
        assert!(e.flush().is_none());
    }

    #[test]
    fn encoder_pair_split_with_surroundings() {
        let mut e = EncoderState::default();
        assert_eq!(enc(&mut e, &[0x61, 0xD83D]), b"a");
        assert_eq!(enc(&mut e, &[0xDE00, 0x62]), [0xF0, 0x9F, 0x98, 0x80, 0x62]);
    }

    #[test]
    fn encoder_lone_high_waits_for_flush() {
        let mut e = EncoderState::default();
        assert!(enc(&mut e, &[0xD83D]).is_empty());
        assert_eq!(e.flush(), Some(vec![0xEF, 0xBF, 0xBD]));
        assert!(e.flush().is_none());
    }

    #[test]
    fn encoder_high_followed_by_non_low() {
        let mut e = EncoderState::default();
        assert!(enc(&mut e, &[0xD83D]).is_empty());
        assert_eq!(enc(&mut e, &[0x61]), [0xEF, 0xBF, 0xBD, 0x61]);
        assert!(e.flush().is_none());
        // Старший, затем снова старший: первый заменяется, второй откладывается.
        assert!(enc(&mut e, &[0xD83D]).is_empty());
        assert_eq!(enc(&mut e, &[0xD83D]), [0xEF, 0xBF, 0xBD]);
        assert_eq!(e.flush(), Some(vec![0xEF, 0xBF, 0xBD]));
    }

    #[test]
    fn encoder_lone_low_is_replaced_at_once() {
        let mut e = EncoderState::default();
        assert_eq!(enc(&mut e, &[0xDE00]), [0xEF, 0xBF, 0xBD]);
        assert_eq!(enc(&mut e, &[0x61, 0xDE00, 0x62]), [0x61, 0xEF, 0xBF, 0xBD, 0x62]);
        assert!(e.flush().is_none());
    }

    #[test]
    fn encoder_whole_pair_in_one_chunk() {
        let mut e = EncoderState::default();
        assert_eq!(enc(&mut e, &u16s("😀")), [0xF0, 0x9F, 0x98, 0x80]);
    }

    fn dec(s: &mut Session, label: &str, fatal: bool, ignore_bom: bool, b: &[u8], more: bool) -> Result<Option<String>, ()> {
        let encoding = Encoding::for_label(label.as_bytes()).expect("label");
        decode_chunk(s, encoding, fatal, ignore_bom, b, more)
    }

    #[test]
    fn decoder_empty_chunks() {
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", false, false, &[], true), Ok(None));
        assert_eq!(dec(&mut s, "utf-8", false, false, &[], false), Ok(None));
    }

    #[test]
    fn decoder_bom_stripped_once() {
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0xEF, 0xBB, 0xBF, 0x61], true), Ok(Some("a".into())));
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0xEF, 0xBB, 0xBF], true), Ok(Some("\u{FEFF}".into())));
    }

    #[test]
    fn decoder_bom_split_across_chunks() {
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0xEF, 0xBB], true), Ok(None));
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0xBF, 0x61], true), Ok(Some("a".into())));
    }

    #[test]
    fn decoder_ignore_bom_keeps_it() {
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", false, true, &[0xEF, 0xBB, 0xBF, 0x61], true), Ok(Some("\u{FEFF}a".into())));
    }

    #[test]
    fn decoder_split_sequence_and_flush() {
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0xF0, 0x9F], true), Ok(None));
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0x98, 0x80], true), Ok(Some("😀".into())));
        assert_eq!(dec(&mut s, "utf-8", false, false, &[0xE2, 0x82], true), Ok(None));
        assert_eq!(dec(&mut s, "utf-8", false, false, &[], false), Ok(Some("\u{FFFD}".into())));
    }

    #[test]
    fn decoder_fatal() {
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", true, false, &[0xFF], true), Err(()));
        let mut s = Session::default();
        assert_eq!(dec(&mut s, "utf-8", true, false, &[0xE2, 0x82], true), Ok(None));
        assert_eq!(dec(&mut s, "utf-8", true, false, &[], false), Err(()));
    }
}
