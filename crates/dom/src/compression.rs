//! Привязка `CompressionStream` и `DecompressionStream` (Compression Standard; Blink
//! `modules/compression/compression_stream.cc`, `decompression_stream.cc`). Движки и
//! `TransformStream` — в `untra_web` (`streams/compression.rs`); здесь — конструкторы для
//! привязок: у сжатия байт ОС заголовка gzip берётся из профиля текущего глобального
//! объекта (окно или воркер, `Exposed=(Window,Worker)`).

use untra_bindings::{CompressionStreamMethods, DecompressionStreamMethods};
use untra_js::{Fallible, Gc, Scope, Trace};
use untra_profile::types::OsFamily as ProfileOs;
use untra_web::{CompressionStream, DecompressionStream, OsFamily, ReadableStream, WritableStream};

use crate::Dom;
use crate::global::Global;

/// Семейство ОС (`OS_CODE` gzip, `endings: "native"` у `Blob`): из профиля окна или воркера; без профиля — ОС сборки
/// (как у zlib, собранного под хост), на хосте Apple — Windows (ADR 148).
pub(crate) fn os_family(cx: &mut Scope<'_, '_>) -> OsFamily {
    let profile = Global::current(cx).and_then(Global::profile);
    match profile.map(|p| p.meta.os.family) {
        Some(ProfileOs::Windows) => OsFamily::Windows,
        Some(ProfileOs::Linux) => OsFamily::Linux,
        None if cfg!(any(windows, target_vendor = "apple")) => OsFamily::Windows,
        None => OsFamily::Linux,
    }
}

/// Сторона потока: обе создаёт конструктор (`TransformStream::Create`).
fn side<'s, T: Trace + 'static>(r: Fallible<Gc<'s, T>>) -> Gc<'s, T> {
    match r {
        Ok(s) => s,
        Err(_) => unreachable!("стороны потока созданы конструктором"),
    }
}

impl CompressionStreamMethods<Dom> for CompressionStream {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, format: String) -> Fallible<Gc<'s, Self>> {
        let os = os_family(cx);
        CompressionStream::new(cx, &format, os)
    }

    fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, ReadableStream> {
        side(CompressionStream::readable(this, cx))
    }

    fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WritableStream> {
        side(CompressionStream::writable(this, cx))
    }
}

impl DecompressionStreamMethods<Dom> for DecompressionStream {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, format: String) -> Fallible<Gc<'s, Self>> {
        DecompressionStream::constructor(cx, format)
    }

    fn readable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, ReadableStream> {
        side(DecompressionStream::readable(this, cx))
    }

    fn writable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WritableStream> {
        side(DecompressionStream::writable(this, cx))
    }
}
