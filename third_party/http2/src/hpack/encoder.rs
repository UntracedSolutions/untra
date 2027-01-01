// Copyright 2014 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Untra: кодер HPACK — перенесено из Chromium 157.0.8103.78,
// net/third_party/quiche/src/quiche/http2/hpack/hpack_encoder.cc
// (`HpackEncoder` с настройками, которые задаёт `SpdyFramer` в режиме
// ENABLE_COMPRESSION: `DefaultPolicy`, Хаффман, крошки cookie); тесты —
// по hpack_encoder_test.cc.

use super::table::Table;
use super::{huffman, Header};
use crate::tracing;

use bytes::{BufMut, BytesMut};
use http::header::HeaderName;

#[derive(Debug)]
pub struct Encoder {
    table: Table,
    /// `min_table_size_setting_received_`.
    min_table_size_setting_received: usize,
    /// `should_emit_table_size_`.
    should_emit_table_size: bool,
}

/// Представление поля: имя и значение (`HpackEncoder::Representation`).
type Representation<'a> = (&'a [u8], &'a [u8]);

impl Encoder {
    pub fn new(max_size: usize, capacity: usize) -> Encoder {
        Encoder {
            table: Table::new(max_size, capacity),
            min_table_size_setting_received: usize::MAX,
            should_emit_table_size: false,
        }
    }

    /// SETTINGS_HEADER_TABLE_SIZE пира: `ApplyHeaderTableSizeSetting`.
    ///
    /// Верхней границы (`SetHeaderTableSizeBound`) Chromium не задаёт —
    /// `table_size_upper_bound_` остаётся `SIZE_MAX`.
    pub fn update_max_size(&mut self, size_setting: usize) {
        if size_setting == self.table.settings_size_bound() {
            return;
        }
        if size_setting < self.table.settings_size_bound() {
            self.min_table_size_setting_received =
                size_setting.min(self.min_table_size_setting_received);
        }
        self.table.set_settings_header_table_size(size_setting);
        self.should_emit_table_size = true;
    }

    /// Кодирует блок заголовков: `EncodeHeaderBlock` — псевдозаголовки
    /// первыми, `cookie` режется на крошки, затем `EncodeRepresentations`.
    pub fn encode<I>(&mut self, headers: I, dst: &mut BytesMut)
    where
        I: IntoIterator<Item = Header<Option<HeaderName>>>,
    {
        let _span = tracing::trace_span!("hpack::encode");

        let headers: Vec<Header<Option<HeaderName>>> = headers.into_iter().collect();
        let mut pseudo_headers: Vec<Representation<'_>> = Vec::new();
        let mut regular_headers: Vec<Representation<'_>> = Vec::new();
        let mut last_name: Option<&HeaderName> = None;

        for header in &headers {
            let (name, value): Representation<'_> = match header {
                Header::Field {
                    name: Some(name),
                    value,
                } => {
                    last_name = Some(name);
                    (name.as_str().as_bytes(), value.as_bytes())
                }
                // Ещё одно значение того же имени, что и у предыдущего поля.
                Header::Field { name: None, value } => {
                    let name = last_name
                        .expect("encoding header without name, but no previous name to use");
                    (name.as_str().as_bytes(), value.as_bytes())
                }
                Header::Authority(v) => (b":authority", v.as_ref()),
                Header::Method(v) => (b":method", v.as_str().as_bytes()),
                Header::Scheme(v) => (b":scheme", v.as_ref()),
                Header::Path(v) => (b":path", v.as_ref()),
                Header::Protocol(v) => (b":protocol", v.as_str().as_bytes()),
                Header::Status(v) => (b":status", v.as_str().as_bytes()),
            };
            if name == b"cookie" {
                cookie_to_crumbs((name, value), &mut regular_headers);
            } else if name.first() == Some(&b':') {
                pseudo_headers.push((name, value));
            } else {
                regular_headers.push((name, value));
            }
        }

        self.maybe_emit_table_size(dst);
        for (name, value) in pseudo_headers.into_iter().chain(regular_headers) {
            if let Some(index) = self.table.get_by_name_and_value(name, value) {
                emit_index(index, dst);
            } else if default_policy(name) {
                self.emit_indexed_literal((name, value), dst);
            } else {
                self.emit_non_indexed_literal((name, value), dst);
            }
        }
    }

    /// `EmitIndexedLiteral`: литерал с добавлением в динамическую таблицу.
    fn emit_indexed_literal(&mut self, representation: Representation<'_>, dst: &mut BytesMut) {
        let (name, value) = representation;
        // kLiteralIncrementalIndexOpcode = {0b01, 2}
        match self.table.get_by_name(name) {
            Some(name_index) => encode_int(name_index, 6, 0b0100_0000, dst),
            None => {
                encode_int(0, 6, 0b0100_0000, dst);
                emit_string(name, dst);
            }
        }
        emit_string(value, dst);
        self.table.try_add_entry(name, value);
    }

    /// `EmitNonIndexedLiteral`: литерал без индексации (не «никогда не
    /// индексировать» — `kLiteralNeverIndexOpcode` quiche не шлёт).
    fn emit_non_indexed_literal(&self, representation: Representation<'_>, dst: &mut BytesMut) {
        let (name, value) = representation;
        // kLiteralNoIndexOpcode = {0b0000, 4}
        match self.table.get_by_name(name) {
            Some(name_index) => encode_int(name_index, 4, 0, dst),
            None => {
                encode_int(0, 4, 0, dst);
                emit_string(name, dst);
            }
        }
        emit_string(value, dst);
    }

    /// `MaybeEmitTableSize`.
    fn maybe_emit_table_size(&mut self, dst: &mut BytesMut) {
        if !self.should_emit_table_size {
            return;
        }
        // min(CurrentHeaderTableSizeSetting(), table_size_upper_bound_ = SIZE_MAX)
        let target_size = self.table.settings_size_bound();
        if self.min_table_size_setting_received < target_size {
            encode_size_update(self.min_table_size_setting_received, dst);
        }
        encode_size_update(target_size, dst);
        self.min_table_size_setting_received = usize::MAX;
        self.should_emit_table_size = false;
    }
}

impl Default for Encoder {
    fn default() -> Encoder {
        // kDefaultHeaderTableSizeSetting
        Encoder::new(4096, 0)
    }
}

/// `DefaultPolicy`: индексируются все обычные поля и из псевдозаголовков —
/// только `:authority` (всегда есть, редко меняется, средней длины).
fn default_policy(name: &[u8]) -> bool {
    match name.first() {
        None => false,
        Some(b':') => name == b":authority",
        Some(_) => true,
    }
}

/// `CookieToCrumbs`: значение `cookie` режется по `;` на отдельные поля
/// (RFC 9113 §8.2.3); пробелы и табуляции по краям значения отбрасываются,
/// после `;` — один пробел.
fn cookie_to_crumbs<'a>(cookie: Representation<'a>, out: &mut Vec<Representation<'a>>) {
    let (name, value) = cookie;
    let is_ws = |b: &u8| *b == b' ' || *b == b'\t';
    let cookie_value = match value.iter().position(|b| !is_ws(b)) {
        None => &value[..0],
        Some(first) => {
            let last = value.iter().rposition(|b| !is_ws(b)).unwrap_or(first);
            &value[first..=last]
        }
    };
    let mut pos = 0;
    loop {
        match cookie_value[pos..].iter().position(|&b| b == b';') {
            None => {
                out.push((name, &cookie_value[pos..]));
                break;
            }
            Some(off) => {
                let end = pos + off;
                out.push((name, &cookie_value[pos..end]));
                // Пропустить следующий пробел, если есть.
                pos = end + 1;
                if pos != cookie_value.len() && cookie_value[pos] == b' ' {
                    pos += 1;
                }
            }
        }
    }
}

/// `EmitIndex`: kIndexedOpcode = {0b1, 1}.
fn emit_index(index: usize, dst: &mut BytesMut) {
    encode_int(index, 7, 0b1000_0000, dst);
}

/// `EmitString`: Хаффман, только если код строго короче строки.
fn emit_string(s: &[u8], dst: &mut BytesMut) {
    let encoded_size = huffman::encoded_len(s);
    if encoded_size < s.len() {
        // kStringLiteralHuffmanEncoded = {0x1, 1}
        encode_int(encoded_size, 7, 0b1000_0000, dst);
        huffman::encode(s, dst);
    } else {
        // kStringLiteralIdentityEncoded = {0x0, 1}
        encode_int(s.len(), 7, 0, dst);
        dst.put_slice(s);
    }
}

/// kHeaderTableSizeUpdateOpcode = {0b001, 3}.
fn encode_size_update(val: usize, dst: &mut BytesMut) {
    encode_int(val, 5, 0b0010_0000, dst)
}

/// Encode an integer into the given destination buffer
fn encode_int<B: BufMut>(
    mut value: usize,   // The integer to encode
    prefix_bits: usize, // The number of bits in the prefix
    first_byte: u8,     // The base upon which to start encoding the int
    dst: &mut B,
) {
    if encode_int_one_byte(value, prefix_bits) {
        dst.put_u8(first_byte | value as u8);
        return;
    }

    let low = (1 << prefix_bits) - 1;

    value -= low;

    dst.put_u8(first_byte | low as u8);

    while value >= 128 {
        dst.put_u8(0b1000_0000 | value as u8);

        value >>= 7;
    }

    dst.put_u8(value as u8);
}

/// Returns true if the in the int can be fully encoded in the first byte.
fn encode_int_one_byte(value: usize, prefix_bits: usize) -> bool {
    value < (1 << prefix_bits) - 1
}

#[cfg(test)]
mod test {
    use super::*;
    use http::header::HeaderValue;
    use http::*;

    /// Таблица как в `HpackEncoderTest::SetUp`: key1, key2, cookie a=bb,
    /// cookie c=dd (каждая 42 байта), предел — ровно их размер.
    fn fixture() -> Encoder {
        let mut encoder = Encoder::default();
        encoder.table.try_add_entry(b"key1", b"value1");
        encoder.table.try_add_entry(b"key2", b"value2");
        encoder.table.try_add_entry(b"cookie", b"a=bb");
        encoder.table.try_add_entry(b"cookie", b"c=dd");
        let size = encoder.table.size();
        encoder.table.set_max_size(size);
        assert_eq!(4 * 42, size);
        encoder
    }

    /// Ожидаемый вывод, собранный как `expected_` в hpack_encoder_test.cc.
    #[derive(Default)]
    struct Expected(BytesMut);

    impl Expected {
        fn index(mut self, index: usize) -> Self {
            emit_index(index, &mut self.0);
            self
        }
        fn indexed_literal_name(mut self, name_index: usize, value: &str) -> Self {
            encode_int(name_index, 6, 0x40, &mut self.0);
            emit_string(value.as_bytes(), &mut self.0);
            self
        }
        fn indexed_literal(mut self, name: &str, value: &str) -> Self {
            encode_int(0, 6, 0x40, &mut self.0);
            emit_string(name.as_bytes(), &mut self.0);
            emit_string(value.as_bytes(), &mut self.0);
            self
        }
        fn non_indexed_literal_name(mut self, name_index: usize, value: &str) -> Self {
            encode_int(name_index, 4, 0, &mut self.0);
            emit_string(value.as_bytes(), &mut self.0);
            self
        }
        fn size_update(mut self, size: usize) -> Self {
            encode_size_update(size, &mut self.0);
            self
        }
    }

    #[test]
    fn single_dynamic_index() {
        let mut encoder = fixture();
        let res = encode(&mut encoder, vec![header("key2", "value2")]);
        assert_eq!(Expected::default().index(64).0, res);
    }

    #[test]
    fn single_static_index() {
        let mut encoder = fixture();
        let res = encode(&mut encoder, vec![method("POST")]);
        assert_eq!([0x80 | 3], *res);
    }

    #[test]
    fn single_static_index_too_large() {
        let mut encoder = fixture();
        encoder.table.set_max_size(1);
        let res = encode(&mut encoder, vec![method("POST")]);
        assert_eq!([0x80 | 3], *res);
        assert_eq!(0, encoder.table.len());
    }

    #[test]
    fn single_literal_with_index_name() {
        let mut encoder = fixture();
        let res = encode(&mut encoder, vec![header("key2", "value3")]);
        assert_eq!(Expected::default().indexed_literal_name(64, "value3").0, res);
        assert_eq!(Some((&b"key2"[..], &b"value3"[..])), encoder.table.newest());
    }

    #[test]
    fn single_literal_with_literal_name() {
        let mut encoder = fixture();
        let res = encode(&mut encoder, vec![header("key3", "value3")]);
        assert_eq!(Expected::default().indexed_literal("key3", "value3").0, res);
        assert_eq!(Some((&b"key3"[..], &b"value3"[..])), encoder.table.newest());
    }

    #[test]
    fn single_literal_too_large() {
        let mut encoder = fixture();
        encoder.table.set_max_size(1);
        // Не влезающее в таблицу поле всё равно шлётся литералом с индексацией.
        let res = encode(&mut encoder, vec![header("key3", "value3")]);
        assert_eq!(Expected::default().indexed_literal("key3", "value3").0, res);
        assert_eq!(0, encoder.table.len());
    }

    #[test]
    fn emit_than_evict() {
        let mut encoder = fixture();
        let res = encode(
            &mut encoder,
            vec![header("key1", "value1"), header("key3", "value3")],
        );
        let expected = Expected::default().index(65).indexed_literal("key3", "value3");
        assert_eq!(expected.0, res);
    }

    #[test]
    fn cookie_header_is_crumbled() {
        let mut encoder = fixture();
        let res = encode(&mut encoder, vec![header("cookie", "a=bb; c=dd; e=ff")]);
        let expected = Expected::default()
            .index(63)
            .index(62)
            .indexed_literal_name(32, "e=ff");
        assert_eq!(expected.0, res);
    }

    #[test]
    fn multi_valued_headers_not_crumbled() {
        let mut encoder = fixture();
        let res = encode(&mut encoder, vec![header("foo", "bar, baz")]);
        assert_eq!(Expected::default().indexed_literal("foo", "bar, baz").0, res);
    }

    #[test]
    fn strings_dynamically_select_huffman_coding() {
        let mut dst = BytesMut::new();
        // Сжимаемая строка — Хаффман.
        emit_string(b"feedbeef", &mut dst);
        assert_eq!(&[0x80 | 6, 0x94, 0xA5, 0x92, 0x32, 0x96, b'_'], &dst[..]);
        // Несжимаемая — как есть.
        let mut dst = BytesMut::new();
        emit_string(b"@@@@@@", &mut dst);
        assert_eq!(b"\x06@@@@@@", &dst[..]);
        // Равная длина — тоже как есть («только если короче»).
        let mut dst = BytesMut::new();
        emit_string(b"", &mut dst);
        assert_eq!([0], *dst);
    }

    #[test]
    fn multiple_encoding_passes() {
        let mut encoder = fixture();

        // Pass 1.
        let res = encode(
            &mut encoder,
            vec![header("key1", "value1"), header("cookie", "a=bb")],
        );
        assert_eq!(Expected::default().index(65).index(63).0, res);

        // Pass 2: "e=ff" вытесняет key1.
        let res = encode(
            &mut encoder,
            vec![header("key2", "value2"), header("cookie", "c=dd; e=ff")],
        );
        let expected = Expected::default()
            .index(64)
            .index(62)
            .indexed_literal_name(32, "e=ff");
        assert_eq!(expected.0, res);

        // Pass 3: "b=cc" вытесняет key2.
        let res = encode(
            &mut encoder,
            vec![header("key2", "value2"), header("cookie", "a=bb; b=cc; c=dd")],
        );
        let expected = Expected::default()
            .index(65)
            .index(64)
            .indexed_literal_name(32, "b=cc")
            .index(64);
        assert_eq!(expected.0, res);
    }

    #[test]
    fn pseudo_headers_first() {
        let mut encoder = fixture();
        let res = encode(
            &mut encoder,
            vec![
                path("/spam/eggs.html"),
                authority("www.example.com"),
                header("-foo", "bar"),
                header("foo", "bar"),
                header("cookie", "c=dd"),
            ],
        );
        let expected = Expected::default()
            .non_indexed_literal_name(4, "/spam/eggs.html")
            .indexed_literal_name(1, "www.example.com")
            .indexed_literal("-foo", "bar")
            .indexed_literal("foo", "bar")
            .indexed_literal_name(32, "c=dd");
        assert_eq!(expected.0, res);
    }

    #[test]
    fn regular_header_before_pseudo_is_moved_after() {
        let mut encoder = Encoder::default();
        let res = encode(&mut encoder, vec![header("foo", "bar"), method("GET")]);
        let expected = Expected::default().index(2).indexed_literal("foo", "bar");
        assert_eq!(expected.0, res);
    }

    #[test]
    fn non_authority_pseudo_headers_not_indexed() {
        let mut encoder = Encoder::default();
        let res = encode(&mut encoder, vec![method("PATCH"), scheme("wss")]);
        let expected = Expected::default()
            .non_indexed_literal_name(2, "PATCH")
            .non_indexed_literal_name(6, "wss");
        assert_eq!(expected.0, res);
        assert_eq!(0, encoder.table.len());
    }

    #[test]
    fn sensitive_values_are_indexed() {
        let mut value = HeaderValue::from_static("Basic Zm9vOmJhcg==");
        value.set_sensitive(true);
        let mut encoder = Encoder::default();
        let res = encode(
            &mut encoder,
            vec![Header::Field {
                name: Some(http::header::AUTHORIZATION),
                value,
            }],
        );
        let expected = Expected::default().indexed_literal_name(23, "Basic Zm9vOmJhcg==");
        assert_eq!(expected.0, res);
        assert_eq!(1, encoder.table.len());
    }

    #[test]
    fn nameless_header_reuses_previous_name() {
        let mut encoder = Encoder::default();
        let res = encode(
            &mut encoder,
            vec![
                header("hello", "world"),
                Header::Field {
                    name: None,
                    value: HeaderValue::from_static("zomg"),
                },
            ],
        );
        let expected = Expected::default()
            .indexed_literal("hello", "world")
            .indexed_literal_name(62, "zomg");
        assert_eq!(expected.0, res);
    }

    #[test]
    fn cookie_to_crumbs() {
        fn crumbs(v: &str) -> Vec<&str> {
            let mut out = Vec::new();
            super::cookie_to_crumbs((b"cookie", v.as_bytes()), &mut out);
            out.into_iter().map(|(_, v)| std::str::from_utf8(v).unwrap()).collect()
        }
        assert_eq!(
            vec!["foo=1", "bar=2 ", "bar=3", " bing=4", ""],
            crumbs(" foo=1;bar=2 ; bar=3;  bing=4; ")
        );
        assert_eq!(
            vec!["", "", "foo = bar ", "", "", "baz =bing"],
            crumbs(";;foo = bar ;; ;baz =bing")
        );
        assert_eq!(
            vec!["baz=bing", "foo=bar", "baz=bing"],
            crumbs("baz=bing; foo=bar; baz=bing")
        );
        assert_eq!(vec!["baz=bing"], crumbs("baz=bing"));
        assert_eq!(vec![""], crumbs(""));
        assert_eq!(
            vec!["foo", "bar", "baz", "baz", "bing", ""],
            crumbs("foo;bar; baz;baz;bing;")
        );
        assert_eq!(
            vec!["foo=1", "bar=2 ", "bar=3", ""],
            crumbs(" \t foo=1;bar=2 ; bar=3;\t  ")
        );
        assert_eq!(
            vec!["foo=1", "bar=2 ", "bar=3"],
            crumbs(" \t foo=1;bar=2 ; bar=3 \t  ")
        );
    }

    #[test]
    fn header_table_size_update() {
        let mut encoder = fixture();
        encoder.update_max_size(1024);
        let res = encode(&mut encoder, vec![header("key3", "value3")]);
        let expected = Expected::default()
            .size_update(1024)
            .indexed_literal("key3", "value3");
        assert_eq!(expected.0, res);
        assert_eq!(Some((&b"key3"[..], &b"value3"[..])), encoder.table.newest());
    }

    #[test]
    fn header_table_size_update_with_min() {
        let mut encoder = fixture();
        let starting_size = encoder.table.settings_size_bound();
        encoder.update_max_size(starting_size - 2);
        encoder.update_max_size(starting_size - 1);
        // Нижняя отметка шлётся, чтобы пир вытеснил записи.
        let res = encode(&mut encoder, vec![header("key3", "value3")]);
        let expected = Expected::default()
            .size_update(starting_size - 2)
            .size_update(starting_size - 1)
            .indexed_literal("key3", "value3");
        assert_eq!(expected.0, res);
    }

    #[test]
    fn header_table_size_update_with_existing_size() {
        let mut encoder = fixture();
        let size = encoder.table.settings_size_bound();
        encoder.update_max_size(size);
        let res = encode(&mut encoder, vec![header("key3", "value3")]);
        assert_eq!(Expected::default().indexed_literal("key3", "value3").0, res);
    }

    #[test]
    fn header_table_size_updates_with_greater_size() {
        let mut encoder = fixture();
        let starting_size = encoder.table.settings_size_bound();
        encoder.update_max_size(starting_size + 1);
        encoder.update_max_size(starting_size + 2);
        // Одно обновление — до итогового размера.
        let res = encode(&mut encoder, vec![header("key3", "value3")]);
        let expected = Expected::default()
            .size_update(starting_size + 2)
            .indexed_literal("key3", "value3");
        assert_eq!(expected.0, res);
        assert_eq!(starting_size + 2, encoder.table.max_size());
    }

    #[test]
    fn evicting_headers() {
        let mut encoder = Encoder::default();
        // 64 записи по 64 байта заполняют 4096.
        for i in 0..64 {
            let key = format!("x-hello-world-{:02}", i);
            let res = encode(&mut encoder, vec![header(&key, &key)]);
            assert_eq!(Expected::default().indexed_literal(&key, &key).0, res);
            let res = encode(&mut encoder, vec![header(&key, &key)]);
            assert_eq!(Expected::default().index(62).0, res);
        }
        assert_eq!(4096, encoder.table.size());
        assert_eq!(64, encoder.table.len());

        let key = "x-hello-world-64";
        let res = encode(&mut encoder, vec![header(key, key)]);
        assert_eq!(Expected::default().indexed_literal(key, key).0, res);
        assert_eq!(64, encoder.table.len());

        for i in 1..65 {
            let key = format!("x-hello-world-{:02}", i);
            let res = encode(&mut encoder, vec![header(&key, &key)]);
            assert_eq!([0x80 | (61 + (65 - i)) as u8], *res);
        }
    }

    #[test]
    fn large_size_update() {
        let mut encoder = Encoder::default();
        encoder.update_max_size(1912930560);
        let mut dst = BytesMut::with_capacity(6);
        encoder.maybe_emit_table_size(&mut dst);
        assert_eq!([63, 225, 129, 148, 144, 7], &dst[..]);
    }

    fn encode(e: &mut Encoder, hdrs: Vec<Header<Option<HeaderName>>>) -> BytesMut {
        let mut dst = BytesMut::with_capacity(1024);
        e.encode(hdrs, &mut dst);
        dst
    }

    fn method(s: &str) -> Header<Option<HeaderName>> {
        Header::Method(Method::from_bytes(s.as_bytes()).unwrap())
    }

    fn path(s: &'static str) -> Header<Option<HeaderName>> {
        Header::Path(super::super::BytesStr::from_static(s))
    }

    fn authority(s: &'static str) -> Header<Option<HeaderName>> {
        Header::Authority(super::super::BytesStr::from_static(s))
    }

    fn scheme(s: &'static str) -> Header<Option<HeaderName>> {
        Header::Scheme(super::super::BytesStr::from_static(s))
    }

    fn header(name: &str, val: &str) -> Header<Option<HeaderName>> {
        let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
        let value = HeaderValue::from_bytes(val.as_bytes()).unwrap();

        Header::Field {
            name: Some(name),
            value,
        }
    }
}
