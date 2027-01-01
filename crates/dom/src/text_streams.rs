//! Привязка `TextDecoderStream` и `TextEncoderStream` (Encoding Standard; Blink
//! `modules/encoding/text_decoder_stream.cc`, `text_encoder_stream.cc`, `Exposed=(Window,Worker)`).
//! Движки и `TransformStream` — в `untra_web` (`streams/text_stream.rs`); здесь — тонкие вызовы.

use untra_bindings::{TextDecoderOptions, TextDecoderStreamMethods, TextEncoderStreamMethods};
use untra_js::{Fallible, Gc, Scope, Trace};
use untra_web::{ReadableStream, TextDecoderStream, TextEncoderStream, WritableStream};

use crate::Dom;

/// Сторона потока: обе создаёт конструктор (`TransformStream::Create`).
fn side<'s, T: Trace + 'static>(r: Fallible<Gc<'s, T>>) -> Gc<'s, T> {
    match r {
        Ok(s) => s,
        Err(_) => unreachable!("стороны потока созданы конструктором"),
    }
}

impl TextDecoderStreamMethods<Dom> for TextDecoderStream {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        label: String,
        options: TextDecoderOptions,
    ) -> Fallible<Gc<'s, Self>> {
        TextDecoderStream::constructor(cx, label, options)
    }

    fn encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        TextDecoderStream::encoding(this, cx)
    }

    fn fatal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        TextDecoderStream::fatal(this, cx)
    }

    fn ignore_bom<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        TextDecoderStream::ignore_bom(this, cx)
    }

    fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, ReadableStream> {
        side(TextDecoderStream::readable(this, cx))
    }

    fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WritableStream> {
        side(TextDecoderStream::writable(this, cx))
    }
}

impl TextEncoderStreamMethods<Dom> for TextEncoderStream {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        TextEncoderStream::constructor(cx)
    }

    fn encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        TextEncoderStream::encoding(this, cx)
    }

    fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, ReadableStream> {
        side(TextEncoderStream::readable(this, cx))
    }

    fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WritableStream> {
        side(TextEncoderStream::writable(this, cx))
    }
}
