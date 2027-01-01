//! `TextEncoder` и `TextDecoder` (Encoding Standard §8); декодеры — `codec`.

use crate::codec::Session;
use encoding_rs::Encoding;
use untra_bindings::{
    DomTypes, TextDecodeOptions, TextDecoderMethods, TextDecoderOptions, TextEncoderEncodeIntoResult,
    TextEncoderMethods,
};
use untra_js::{BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct TextEncoder {
    wrapper: WrapperSlot,
}

impl Wrappable for TextEncoder {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextEncoder"
    }
}

impl<D: DomTypes> TextEncoderMethods<D> for TextEncoder {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(Gc::new(cx, TextEncoder { wrapper: WrapperSlot::new() }))
    }

    fn encoding<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "utf-8".into()
    }

    /// UTF-8 строки (`USVString`: одиночные суррогаты уже U+FFFD) — новый `Uint8Array`.
    fn encode<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, input: String) -> Fallible<JsBuffer<'s>> {
        // Отказ V8 создать массив (больше `kMaxLength`) — как у V8 при выделении буфера.
        JsBuffer::new(cx, BufferKind::Uint8, input.into_bytes())
            .ok_or_else(|| Error::Range("Array buffer allocation failed".into()))
    }

    /// «encode or fail» с конца: целые символы, пока влезают в `destination`.
    fn encode_into<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        source: String,
        destination: JsBuffer<'s>,
    ) -> TextEncoderEncodeIntoResult {
        let capacity = destination.byte_length(cx);
        let mut written = 0usize;
        let mut read = 0u64;
        for c in source.chars() {
            if written + c.len_utf8() > capacity {
                break;
            }
            written += c.len_utf8();
            read += c.len_utf16() as u64;
        }
        let bytes = &source.as_bytes()[..written];
        destination.write(cx, bytes);
        TextEncoderEncodeIntoResult { read: Some(read), written: Some(written as u64) }
    }
}

#[derive(Trace)]
pub struct TextDecoder {
    wrapper: WrapperSlot,
    #[no_trace]
    encoding: &'static Encoding,
    #[no_trace]
    fatal: bool,
    #[no_trace]
    ignore_bom: bool,
    /// Состояние между вызовами `decode` (поля `TextDecoder` в Chrome).
    #[no_trace]
    session: GcCell<Session>,
}

impl Wrappable for TextDecoder {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextDecoder"
    }
}

impl<D: DomTypes> TextDecoderMethods<D> for TextDecoder {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        label: String,
        options: TextDecoderOptions,
    ) -> Fallible<Gc<'s, Self>> {
        let encoding = Encoding::for_label(label.as_bytes())
            .filter(|e| *e != encoding_rs::REPLACEMENT)
            .ok_or_else(|| Error::Range(format!("The encoding label provided ('{label}') is invalid.")))?;
        Ok(Gc::new(
            cx,
            TextDecoder {
                wrapper: WrapperSlot::new(),
                encoding,
                fatal: options.fatal,
                ignore_bom: options.ignore_bom,
                session: GcCell::new(Session::default()),
            },
        ))
    }

    fn encoding<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.encoding.name().to_ascii_lowercase()
    }

    fn fatal<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.fatal
    }

    fn ignore_bom<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.ignore_bom
    }

    /// Ошибка при `fatal` — `TypeError`; состояние сеанса — `codec::Session`.
    fn decode<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        input: Option<JsBuffer<'s>>,
        options: TextDecodeOptions,
    ) -> Fallible<String> {
        let bytes = input.map(|b| b.to_vec(cx)).unwrap_or_default();
        let stream = options.stream;
        let (fatal, encoding, ignore_bom) = (this.fatal, this.encoding, this.ignore_bom);
        let result = this.session.with(cx, |st| st.decode(encoding, fatal, ignore_bom, &bytes, stream));
        result.ok_or_else(|| Error::Type("The encoded data was not valid.".into()))
    }
}
