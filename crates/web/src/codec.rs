// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// third_party/blink/renderer/platform/wtf/text/text_codec_utf8.cc,
// third_party/blink/renderer/platform/wtf/text/text_codec_utf16.cc,
// third_party/blink/renderer/platform/wtf/text/text_codec_cjk.cc,
// third_party/blink/renderer/platform/wtf/text/encoding_tables.cc,
// third_party/blink/renderer/modules/encoding/text_decoder.cc; лицензия Chromium —
// third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright (C) 2004, 2006, 2008, 2011 Apple Inc. All rights reserved. (text_codec_utf8.cc)
// Copyright (C) 2004, 2006, 2008, 2010 Apple Inc. All rights reserved. (text_codec_utf16.cc)
// Copyright (C) 2020 Apple Inc. All rights reserved. (text_codec_cjk.cc, encoding_tables.cc)
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE INC. ``AS IS'' AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
// PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL APPLE INC. OR
// CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
// EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
// PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
// PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY
// OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// (В text_codec_utf8.cc и text_codec_utf16.cc вместо «APPLE INC.» — «APPLE COMPUTER, INC.».)
//
// Copyright (C) 2013 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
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

//! Декодеры `TextDecoder` с поведением Chrome 157 (`wtf/text/text_codec_utf8.cc`,
//! `text_codec_utf16.cc`, `text_codec_cjk.cc`): где останавливается разбор при
//! `fatal`, что остаётся в состоянии после ошибки и чем кончается поток — как у
//! Chrome, включая его расхождения со стандартом (флаг JIS0212 у EUC-JP переживает
//! ошибку, ISO-2022-JP не выдаёт U+FFFD за второй возвращённый байт, UTF-8 при
//! `fatal` держит недочитанную последовательность до сброса).
//!
//! Таблицы указателей — индексы Encoding Standard; их даёт `encoding_rs` разбором
//! одной целой последовательности новым декодером (своего доступа к индексам у
//! него нет), а состояние между байтами ведут декодеры ниже. С таблицами Chrome 157
//! (ICU) совпадают на всех двухбайтовых EUC-KR, Shift_JIS, GB18030, Big5, EUC-JP
//! с JIS0212 и выборке четырёхбайтовых GB18030 (сверено `./x chrome`), кроме
//! четырёх указателей Big5 — см. `big5_lookup`.

use encoding_rs::{DecoderResult, Encoding};

/// Декодер одного сеанса `TextDecoder` (`TextCodec` в Chrome).
enum Codec {
    Utf8(Utf8),
    Utf16(Utf16),
    Cjk(Cjk),
    /// Однобайтовые и x-user-defined: состояния между байтами нет.
    Single(&'static Encoding),
}

impl Codec {
    fn new(encoding: &'static Encoding) -> Self {
        let cjk = |kind| Codec::Cjk(Cjk::new(kind));
        match encoding {
            e if e == encoding_rs::UTF_8 => Codec::Utf8(Utf8::default()),
            e if e == encoding_rs::UTF_16LE => Codec::Utf16(Utf16::new(true)),
            e if e == encoding_rs::UTF_16BE => Codec::Utf16(Utf16::new(false)),
            e if e == encoding_rs::EUC_JP => cjk(Kind::EucJp),
            e if e == encoding_rs::ISO_2022_JP => cjk(Kind::Iso2022Jp),
            e if e == encoding_rs::SHIFT_JIS => cjk(Kind::ShiftJis),
            e if e == encoding_rs::EUC_KR => cjk(Kind::EucKr),
            e if e == encoding_rs::GBK || e == encoding_rs::GB18030 => cjk(Kind::Gb18030),
            e if e == encoding_rs::BIG5 => cjk(Kind::Big5),
            e => Codec::Single(e),
        }
    }

    /// `TextCodec::Decode`: `stop_on_error` — режим `fatal`; `saw_error` ставится
    /// при любой ошибке, выданный текст при этом вызывающий отбрасывает.
    fn decode(&mut self, bytes: &[u8], flush: bool, stop_on_error: bool, saw_error: &mut bool) -> String {
        match self {
            Codec::Utf8(c) => c.decode(bytes, flush, stop_on_error, saw_error),
            Codec::Utf16(c) => c.decode(bytes, flush, saw_error),
            Codec::Cjk(c) => c.decode(bytes, flush, stop_on_error, saw_error),
            Codec::Single(e) => {
                if stop_on_error {
                    match e.decode_without_bom_handling_and_without_replacement(bytes) {
                        Some(s) => s.into_owned(),
                        None => {
                            *saw_error = true;
                            String::new()
                        }
                    }
                } else {
                    let (s, had_errors) = e.decode_without_bom_handling(bytes);
                    *saw_error |= had_errors;
                    s.into_owned()
                }
            }
        }
    }
}

/// Состояние `TextDecoder` между вызовами `decode` (его поля в Chrome).
#[derive(Default)]
pub(crate) struct Session {
    /// Декодер переживает конец сеанса; сбрасывается только ошибкой `fatal` в
    /// вызове без `stream`.
    codec: Option<Codec>,
    do_not_flush: bool,
    bom_seen: bool,
}

impl Session {
    /// `TextDecoder::Decode` Chrome 157: декодер зовётся и на пустом куске; при
    /// `fatal` ошибка — `None` (`TypeError`), вывод вызова отбрасывается, а
    /// состояние декодера остаётся (сброс — если вызов закрывал сеанс). BOM
    /// срезается у первого непустого вывода сеанса, только у UTF-8/UTF-16.
    pub(crate) fn decode(
        &mut self,
        encoding: &'static Encoding,
        fatal: bool,
        ignore_bom: bool,
        bytes: &[u8],
        stream: bool,
    ) -> Option<String> {
        if !self.do_not_flush {
            self.bom_seen = false;
        }
        self.do_not_flush = stream;
        let codec = self.codec.get_or_insert_with(|| Codec::new(encoding));
        let mut saw_error = false;
        let mut s = codec.decode(bytes, !stream, fatal, &mut saw_error);
        if fatal && saw_error {
            if !stream {
                self.codec = None;
            }
            return None;
        }
        if !ignore_bom && !self.bom_seen && !s.is_empty() {
            self.bom_seen = true;
            let unicode = [encoding_rs::UTF_8, encoding_rs::UTF_16LE, encoding_rs::UTF_16BE].contains(&encoding);
            if unicode && s.starts_with('\u{FEFF}') {
                s.drain(..'\u{FEFF}'.len_utf8());
            }
        }
        Some(s)
    }
}

const REPLACEMENT: char = '\u{FFFD}';

fn push_code_point(out: &mut String, cp: u32) {
    out.push(char::from_u32(cp).unwrap_or(REPLACEMENT));
}

/// Кодовые единицы UTF-16 индекса для целой последовательности `seq` кодировки
/// `encoding`; `None`, если указателя в индексе нет.
fn lookup_units(encoding: &'static Encoding, seq: &[u8]) -> Option<([u16; 4], usize)> {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut buf = [0u16; 4];
    let (result, read, written) = decoder.decode_to_utf16_without_replacement(seq, &mut buf, true);
    (result == DecoderResult::InputEmpty && read == seq.len() && written != 0).then_some((buf, written))
}

/// Кодовые единицы в строку; одиночный суррогат — U+FFFD (`String` его не держит).
fn push_units(out: &mut String, units: &[u16]) {
    out.extend(char::decode_utf16(units.iter().copied()).map(|c| c.unwrap_or(REPLACEMENT)));
}

/// Значение индекса для целой последовательности `seq` кодировки `encoding`:
/// `false`, если указателя в индексе нет.
fn lookup(encoding: &'static Encoding, seq: &[u8], out: &mut String) -> bool {
    let Some((buf, written)) = lookup_units(encoding, seq) else { return false };
    push_units(out, &buf[..written]);
    true
}

/// Big5 как у Blink (`encoding_tables.cc`, `EnsureBig5EncodeTable`): таблица
/// держит одну `UChar32` на указатель, два знака ICU склеиваются
/// `U16_GET_SUPPLEMENTARY` и выводятся `StringBuilder::Append(UChar32)`. Для
/// суррогатной пары это тот же знак; для пар из двух знаков BMP (указатели
/// 1133/1135/1164/1166) — U+0093/U+00B3 и одиночный суррогат U+DF04/U+DF0C.
fn big5_lookup(seq: [u8; 2], out: &mut String) -> bool {
    let Some((buf, written)) = lookup_units(encoding_rs::BIG5, &seq) else { return false };
    if written == 1 {
        push_units(out, &buf[..1]);
        return true;
    }
    // U16_GET_SUPPLEMENTARY над `int32_t`: (lead << 10) + trail − U16_SURROGATE_OFFSET.
    let c = (i32::from(buf[0]) << 10)
        .wrapping_add(i32::from(buf[1]))
        .wrapping_sub((0xD800 << 10) + 0xDC00 - 0x10000);
    if (0..=0xFFFF).contains(&c) {
        push_units(out, &[c as u16]);
    } else {
        // U16_LEAD/U16_TRAIL: сдвиг знаковый, результат усечён до 16 бит.
        push_units(out, &[((c >> 10) + 0xD7C0) as u16, ((c & 0x3FF) | 0xDC00) as u16]);
    }
    true
}

// ---------------------------------------------------------------- UTF-8

/// Длина последовательности по ведущему байту вне ASCII; 0 — байт не ведущий.
fn sequence_length(lead: u8) -> usize {
    match lead {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 0,
    }
}

/// Скалярное значение или `Err(n)` — ошибка, недопустим `n`-й байт (первые `n`
/// байт — наибольшая часть, которую заменяет один U+FFFD).
fn decode_sequence(s: &[u8]) -> Result<u32, usize> {
    let cont = |b: u8| (0x80..=0xBF).contains(&b);
    let second = match s[0] {
        0xE0 => 0xA0..=0xBF,
        0xED => 0x80..=0x9F,
        0xF0 => 0x90..=0xBF,
        0xF4 => 0x80..=0x8F,
        _ => 0x80..=0xBF,
    };
    if !second.contains(&s[1]) {
        return Err(1);
    }
    match s.len() {
        2 => Ok((u32::from(s[0]) & 0x1F) << 6 | (u32::from(s[1]) & 0x3F)),
        3 if !cont(s[2]) => Err(2),
        3 => Ok((u32::from(s[0]) & 0x0F) << 12 | (u32::from(s[1]) & 0x3F) << 6 | (u32::from(s[2]) & 0x3F)),
        _ if !cont(s[2]) => Err(2),
        _ if !cont(s[3]) => Err(3),
        _ => Ok((u32::from(s[0]) & 0x07) << 18
            | (u32::from(s[1]) & 0x3F) << 12
            | (u32::from(s[2]) & 0x3F) << 6
            | (u32::from(s[3]) & 0x3F)),
    }
}

/// `TextCodecUtf8`: незаконченная последовательность копится в `partial`; при
/// `fatal` ошибка в ней оставляет байты на месте (следующий вызов снова ошибка,
/// пока сеанс не закроется), ошибка в теле куска отбрасывает его остаток.
#[derive(Default)]
struct Utf8 {
    partial: [u8; 4],
    len: usize,
}

impl Utf8 {
    fn consume(&mut self, n: usize) {
        self.partial.copy_within(n..self.len, 0);
        self.len -= n;
    }

    /// Добирает из `source` до `count` байт; недостающие — нули (не продолжение),
    /// в длину не входят.
    fn fill(&mut self, count: usize, source: &mut &[u8]) {
        let take = (count - self.len).min(source.len());
        self.partial[self.len..self.len + take].copy_from_slice(&source[..take]);
        self.len += take;
        *source = &source[take..];
        self.partial[self.len..count].fill(0);
    }

    fn handle_partial(&mut self, out: &mut String, source: &mut &[u8], flush: bool, stop: bool, saw_error: &mut bool) {
        while self.len > 0 {
            let lead = self.partial[0];
            if lead < 0x80 {
                out.push(char::from(lead));
                self.consume(1);
                continue;
            }
            let count = sequence_length(lead);
            let decoded = if count == 0 {
                Err(1)
            } else {
                if count > self.len {
                    self.fill(count, source);
                }
                let decoded = decode_sequence(&self.partial[..count]);
                // Неполная, но пока верная последовательность — ждать данных.
                if count > self.len && !flush && decoded == Err(self.len) {
                    return;
                }
                decoded
            };
            match decoded {
                Ok(cp) => {
                    push_code_point(out, cp);
                    self.consume(count);
                }
                Err(n) => {
                    *saw_error = true;
                    if stop {
                        return;
                    }
                    out.push(REPLACEMENT);
                    self.consume(n);
                }
            }
        }
    }

    fn decode(&mut self, bytes: &[u8], flush: bool, stop: bool, saw_error: &mut bool) -> String {
        let mut out = String::with_capacity(bytes.len() + self.len);
        let mut source = bytes;
        loop {
            if self.len > 0 {
                self.handle_partial(&mut out, &mut source, flush, stop, saw_error);
                if self.len > 0 {
                    break;
                }
            }
            while let Some(&lead) = source.first() {
                if lead < 0x80 {
                    let ascii = source.iter().position(|b| *b >= 0x80).unwrap_or(source.len());
                    out.extend(source[..ascii].iter().map(|b| char::from(*b)));
                    source = &source[ascii..];
                    continue;
                }
                let count = sequence_length(lead);
                let decoded = if count == 0 {
                    Err(1)
                } else if count > source.len() {
                    self.partial[..source.len()].copy_from_slice(source);
                    self.len = source.len();
                    source = &[];
                    break;
                } else {
                    decode_sequence(&source[..count])
                };
                match decoded {
                    Ok(cp) => {
                        push_code_point(&mut out, cp);
                        source = &source[count..];
                    }
                    Err(n) => {
                        *saw_error = true;
                        if stop {
                            // Остаток куска Chrome отбрасывает.
                            break;
                        }
                        out.push(REPLACEMENT);
                        source = &source[n..];
                    }
                }
            }
            if self.len == 0 {
                break;
            }
        }
        out
    }
}

// ---------------------------------------------------------------- UTF-16

/// `TextCodecUtf16`: `fatal` разбор не останавливает, кусок читается целиком.
struct Utf16 {
    little_endian: bool,
    lead_byte: Option<u8>,
    lead_surrogate: Option<u16>,
}

impl Utf16 {
    fn new(little_endian: bool) -> Self {
        Utf16 { little_endian, lead_byte: None, lead_surrogate: None }
    }

    fn unit(&mut self, c: u16, out: &mut String, saw_error: &mut bool) {
        let is_lead = (0xD800..=0xDBFF).contains(&c);
        let is_trail = (0xDC00..=0xDFFF).contains(&c);
        if let Some(lead) = self.lead_surrogate.take() {
            if is_trail {
                push_code_point(out, 0x10000 + ((u32::from(lead) - 0xD800) << 10) + (u32::from(c) - 0xDC00));
                return;
            }
            *saw_error = true;
            out.push(REPLACEMENT);
        }
        if is_lead {
            self.lead_surrogate = Some(c);
        } else if is_trail {
            *saw_error = true;
            out.push(REPLACEMENT);
        } else {
            push_code_point(out, u32::from(c));
        }
    }

    fn decode(&mut self, bytes: &[u8], flush: bool, saw_error: &mut bool) -> String {
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            match self.lead_byte.take() {
                None => self.lead_byte = Some(b),
                Some(first) => {
                    let pair = if self.little_endian { [first, b] } else { [b, first] };
                    self.unit(u16::from_le_bytes(pair), &mut out, saw_error);
                }
            }
        }
        if flush && (self.lead_byte.is_some() || self.lead_surrogate.is_some()) {
            self.lead_byte = None;
            self.lead_surrogate = None;
            *saw_error = true;
            out.push(REPLACEMENT);
        }
        out
    }
}

// ---------------------------------------------------------------- CJK

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    EucJp,
    Iso2022Jp,
    ShiftJis,
    EucKr,
    /// GBK и gb18030 — один декодер.
    Gb18030,
    Big5,
}

/// Состояния декодера ISO-2022-JP.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Iso {
    Ascii,
    Roman,
    Katakana,
    LeadByte,
    TrailByte,
    EscapeStart,
    Escape,
}

/// `TextCodecCjk::Decoder` и его наследники. Ошибка при `fatal` возвращает
/// управление сразу: ведущий байт обнуляется, а возвращённый во вход байт, флаг
/// JIS0212, байты gb18030 и режим ISO-2022-JP остаются до следующего вызова.
struct Cjk {
    kind: Kind,
    lead: u8,
    prepended: Option<u8>,
    second_prepended: Option<u8>,
    jis0212: bool,
    iso: Iso,
    iso_output: Iso,
    iso_output_flag: bool,
    gb: [u8; 3],
}

impl Cjk {
    fn new(kind: Kind) -> Self {
        Cjk {
            kind,
            lead: 0,
            prepended: None,
            second_prepended: None,
            jis0212: false,
            iso: Iso::Ascii,
            iso_output: Iso::Ascii,
            iso_output_flag: false,
            gb: [0; 3],
        }
    }

    /// Байт через `ParseByte`; при ошибке U+FFFD (у второго возвращённого байта
    /// ISO-2022-JP — только при `fatal`, как в Chrome). `true` — остановиться.
    fn feed(&mut self, byte: u8, out: &mut String, stop: bool, saw_error: &mut bool, always_replace: bool) -> bool {
        if self.parse_byte(byte, out, saw_error) && (always_replace || stop) {
            *saw_error = true;
            out.push(REPLACEMENT);
            if stop {
                self.lead = 0;
                return true;
            }
        }
        false
    }

    fn feed_prepended(&mut self, out: &mut String, stop: bool, saw_error: &mut bool) -> bool {
        if let Some(b) = self.prepended.take()
            && self.feed(b, out, stop, saw_error, true)
        {
            return true;
        }
        if let Some(b) = self.second_prepended.take()
            && self.feed(b, out, stop, saw_error, false)
        {
            return true;
        }
        false
    }

    fn decode(&mut self, bytes: &[u8], flush: bool, stop: bool, saw_error: &mut bool) -> String {
        let mut out = String::with_capacity(bytes.len());
        if self.feed_prepended(&mut out, stop, saw_error) {
            return out;
        }
        for &b in bytes {
            if self.feed(b, &mut out, stop, saw_error, true) || self.feed_prepended(&mut out, stop, saw_error) {
                return out;
            }
        }
        if flush {
            if self.kind == Kind::Iso2022Jp {
                self.flush_iso(&mut out, saw_error);
            } else {
                if self.lead != 0 {
                    self.lead = 0;
                    *saw_error = true;
                    out.push(REPLACEMENT);
                }
                self.jis0212 = false;
                if self.gb != [0; 3] {
                    self.gb = [0; 3];
                    *saw_error = true;
                    out.push(REPLACEMENT);
                }
            }
        }
        out
    }

    fn flush_iso(&mut self, out: &mut String, saw_error: &mut bool) {
        match self.iso {
            Iso::TrailByte | Iso::EscapeStart => {
                *saw_error = true;
                out.push(REPLACEMENT);
            }
            Iso::Escape => {
                *saw_error = true;
                out.push(REPLACEMENT);
                if self.lead != 0 {
                    out.push(char::from(self.lead));
                }
            }
            Iso::Ascii | Iso::Roman | Iso::Katakana | Iso::LeadByte => {}
        }
        self.lead = 0;
        self.prepended = None;
        self.second_prepended = None;
        self.iso = Iso::Ascii;
        self.iso_output = Iso::Ascii;
        self.iso_output_flag = false;
    }

    /// `ParseByte`: `true` — ошибка.
    fn parse_byte(&mut self, byte: u8, out: &mut String, saw_error: &mut bool) -> bool {
        match self.kind {
            Kind::EucJp => self.euc_jp(byte, out),
            Kind::Iso2022Jp => self.iso_2022_jp(byte, out),
            Kind::ShiftJis => self.shift_jis(byte, out),
            Kind::EucKr => self.euc_kr(byte, out),
            Kind::Gb18030 => self.gb18030(byte, out, saw_error),
            Kind::Big5 => self.big5(byte, out),
        }
    }

    /// Ошибка после ведущего байта: байт ASCII возвращается во вход.
    fn trail_error(&mut self, byte: u8) -> bool {
        if byte.is_ascii() {
            self.prepended = Some(byte);
        }
        true
    }

    fn euc_jp(&mut self, byte: u8, out: &mut String) -> bool {
        let lead = std::mem::take(&mut self.lead);
        if lead != 0 {
            if lead == 0x8E && (0xA1..=0xDF).contains(&byte) {
                push_code_point(out, 0xFF61 - 0xA1 + u32::from(byte));
                return false;
            }
            if lead == 0x8F && (0xA1..=0xFE).contains(&byte) {
                self.jis0212 = true;
                self.lead = byte;
                return false;
            }
            if (0xA1..=0xFE).contains(&lead) && (0xA1..=0xFE).contains(&byte) {
                let found = if std::mem::take(&mut self.jis0212) {
                    lookup(encoding_rs::EUC_JP, &[0x8F, lead, byte], out)
                } else {
                    lookup(encoding_rs::EUC_JP, &[lead, byte], out)
                };
                if found {
                    return false;
                }
            }
            return self.trail_error(byte);
        }
        if byte.is_ascii() {
            out.push(char::from(byte));
            return false;
        }
        if byte == 0x8E || byte == 0x8F || (0xA1..=0xFE).contains(&byte) {
            self.lead = byte;
            return false;
        }
        true
    }

    fn iso_2022_jp(&mut self, byte: u8, out: &mut String) -> bool {
        match self.iso {
            Iso::Ascii | Iso::Roman | Iso::Katakana | Iso::LeadByte if byte == 0x1B => {
                self.iso = Iso::EscapeStart;
                false
            }
            Iso::Ascii | Iso::Roman => {
                self.iso_output_flag = false;
                match byte {
                    0x5C if self.iso == Iso::Roman => out.push('\u{A5}'),
                    0x7E if self.iso == Iso::Roman => out.push('\u{203E}'),
                    0x0E | 0x0F => return true,
                    0x00..=0x7F => out.push(char::from(byte)),
                    _ => return true,
                }
                false
            }
            Iso::Katakana => {
                self.iso_output_flag = false;
                if (0x21..=0x5F).contains(&byte) {
                    push_code_point(out, 0xFF61 - 0x21 + u32::from(byte));
                    return false;
                }
                true
            }
            Iso::LeadByte => {
                self.iso_output_flag = false;
                if (0x21..=0x7E).contains(&byte) {
                    self.lead = byte;
                    self.iso = Iso::TrailByte;
                    return false;
                }
                true
            }
            Iso::TrailByte => {
                if byte == 0x1B {
                    self.iso = Iso::EscapeStart;
                    return true;
                }
                self.iso = Iso::LeadByte;
                // После остановки на ошибке `lead` обнулён: указатель Chrome
                // тогда вне индекса (16-битное вычитание), здесь — `None`.
                let pointer_lead = self.lead.checked_sub(0x21).filter(|l| *l < 94);
                !(pointer_lead.is_some()
                    && (0x21..=0x7E).contains(&byte)
                    && lookup(encoding_rs::EUC_JP, &[self.lead | 0x80, byte | 0x80], out))
            }
            Iso::EscapeStart => {
                if byte == 0x24 || byte == 0x28 {
                    self.lead = byte;
                    self.iso = Iso::Escape;
                    return false;
                }
                self.prepended = Some(byte);
                self.iso_output_flag = false;
                self.iso = self.iso_output;
                true
            }
            Iso::Escape => {
                let lead = std::mem::take(&mut self.lead);
                let state = match (lead, byte) {
                    (0x28, 0x42) => Some(Iso::Ascii),
                    (0x28, 0x4A) => Some(Iso::Roman),
                    (0x28, 0x49) => Some(Iso::Katakana),
                    (0x24, 0x40 | 0x42) => Some(Iso::LeadByte),
                    _ => None,
                };
                if let Some(state) = state {
                    self.iso = state;
                    self.iso_output = state;
                    return std::mem::replace(&mut self.iso_output_flag, true);
                }
                self.prepended = Some(lead);
                self.second_prepended = Some(byte);
                self.iso_output_flag = false;
                self.iso = self.iso_output;
                true
            }
        }
    }

    fn shift_jis(&mut self, byte: u8, out: &mut String) -> bool {
        let lead = std::mem::take(&mut self.lead);
        if lead != 0 {
            if ((0x40..=0x7E).contains(&byte) || (0x80..=0xFC).contains(&byte))
                && lookup(encoding_rs::SHIFT_JIS, &[lead, byte], out)
            {
                return false;
            }
            return self.trail_error(byte);
        }
        if byte.is_ascii() || byte == 0x80 {
            out.push(char::from(byte));
            return false;
        }
        if (0xA1..=0xDF).contains(&byte) {
            push_code_point(out, 0xFF61 - 0xA1 + u32::from(byte));
            return false;
        }
        if (0x81..=0x9F).contains(&byte) || (0xE0..=0xFC).contains(&byte) {
            self.lead = byte;
            return false;
        }
        true
    }

    fn euc_kr(&mut self, byte: u8, out: &mut String) -> bool {
        let lead = std::mem::take(&mut self.lead);
        if lead != 0 {
            if (0x41..=0xFE).contains(&byte) && lookup(encoding_rs::EUC_KR, &[lead, byte], out) {
                return false;
            }
            return self.trail_error(byte);
        }
        if byte.is_ascii() {
            out.push(char::from(byte));
            return false;
        }
        if (0x81..=0xFE).contains(&byte) {
            self.lead = byte;
            return false;
        }
        true
    }

    fn big5(&mut self, byte: u8, out: &mut String) -> bool {
        let lead = std::mem::take(&mut self.lead);
        if lead != 0 {
            if ((0x40..=0x7E).contains(&byte) || (0xA1..=0xFE).contains(&byte))
                && big5_lookup([lead, byte], out)
            {
                return false;
            }
            return self.trail_error(byte);
        }
        if byte.is_ascii() {
            out.push(char::from(byte));
            return false;
        }
        if (0x81..=0xFE).contains(&byte) {
            self.lead = byte;
            return false;
        }
        true
    }

    fn gb18030_reparse(&mut self, byte: u8, out: &mut String, saw_error: &mut bool) {
        if self.gb18030(byte, out, saw_error) {
            *saw_error = true;
            out.push(REPLACEMENT);
        }
    }

    /// Ошибки внутри четырёхбайтовой последовательности выдают U+FFFD сразу и
    /// разбор не останавливают (как `saw_error_` у Chrome).
    fn gb18030(&mut self, byte: u8, out: &mut String, saw_error: &mut bool) -> bool {
        let [first, second, third] = self.gb;
        if third != 0 {
            self.gb = [0; 3];
            if !(0x30..=0x39).contains(&byte) {
                *saw_error = true;
                out.push(REPLACEMENT);
                self.gb18030_reparse(second, out, saw_error);
                self.gb18030_reparse(third, out, saw_error);
                return self.gb18030(byte, out, saw_error);
            }
            return !lookup(encoding_rs::GB18030, &[first, second, third, byte], out);
        }
        if second != 0 {
            if (0x81..=0xFE).contains(&byte) {
                self.gb[2] = byte;
                return false;
            }
            *saw_error = true;
            out.push(REPLACEMENT);
            self.gb = [0; 3];
            self.gb18030_reparse(second, out, saw_error);
            return self.gb18030(byte, out, saw_error);
        }
        if first != 0 {
            if (0x30..=0x39).contains(&byte) {
                self.gb[1] = byte;
                return false;
            }
            self.gb[0] = 0;
            if ((0x40..=0x7E).contains(&byte) || (0x80..=0xFE).contains(&byte))
                && lookup(encoding_rs::GB18030, &[first, byte], out)
            {
                return false;
            }
            return self.trail_error(byte);
        }
        if byte.is_ascii() {
            out.push(char::from(byte));
            return false;
        }
        if byte == 0x80 {
            out.push('\u{20AC}');
            return false;
        }
        if (0x81..=0xFE).contains(&byte) {
            self.gb[0] = byte;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: bool = true;
    const F: bool = false;
    const R: &str = "\u{FFFD}";

    fn encoding(label: &str) -> &'static Encoding {
        Encoding::for_label(label.as_bytes()).expect("метка")
    }

    /// Вызовы одного `TextDecoder`: (байты, stream) → текст или `None` (`TypeError`).
    fn run(label: &str, fatal: bool, calls: &[(&[u8], bool)]) -> Vec<Option<String>> {
        let e = encoding(label);
        let mut session = Session::default();
        calls.iter().map(|(b, stream)| session.decode(e, fatal, false, b, *stream)).collect()
    }

    fn ok(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    /// Значение индекса для одной целой последовательности.
    fn index(label: &str, seq: &[u8]) -> String {
        encoding(label).decode_without_bom_handling(seq).0.into_owned()
    }

    /// Вывод целиком и при любом разрезе на два куска одинаков.
    fn same_for_every_split(label: &str, bytes: &[u8]) -> String {
        let whole = run(label, false, &[(bytes, F)]).remove(0).expect("без fatal");
        for split in 1..bytes.len() {
            let parts = run(label, false, &[(&bytes[..split], S), (&bytes[split..], F)]);
            let joined: String = parts.into_iter().map(|p| p.expect("без fatal")).collect();
            assert_eq!(joined, whole, "{label} {bytes:x?} разрез {split}");
        }
        whole
    }

    #[test]
    fn utf8_fatal_keeps_partial_sequence_until_session_ends() {
        let calls: &[(&[u8], bool)] = &[(&[0xE2], S), (&[0x41], S), (&[], S), (&[0x42], F), (&[0x43], F)];
        assert_eq!(run("utf-8", true, calls), [ok(""), None, None, None, ok("C")]);
    }

    #[test]
    fn utf8_fatal_error_inside_chunk_drops_its_rest() {
        let calls: &[(&[u8], bool)] = &[(&[0xE2, 0x41, 0x42], S), (&[0x43], S), (&[], F)];
        assert_eq!(run("utf-8", true, calls), [None, ok("C"), ok("")]);
        // Та же ошибка в конце куска — уже незаконченная последовательность.
        let calls: &[(&[u8], bool)] = &[(&[0x41, 0xE2, 0x41], S), (&[0x43], S)];
        assert_eq!(run("utf-8", true, calls), [None, None]);
    }

    #[test]
    fn utf8_replacement_across_chunks() {
        let calls: &[(&[u8], bool)] = &[(&[0xF0, 0x90], S), (&[0x41], S), (&[0xF0], S), (&[], F)];
        assert_eq!(run("utf-8", false, calls), [ok(""), ok("\u{FFFD}A"), ok(""), ok(R)]);
    }

    #[test]
    fn bom_only_at_start_of_first_nonempty_output() {
        let bom = [0xEF, 0xBB, 0xBF, 0x41];
        assert_eq!(run("utf-8", false, &[(&bom, F), (&bom, F)]), [ok("A"), ok("A")]);
        assert_eq!(run("utf-8", false, &[(&bom[..1], S), (&bom[1..], F)]), [ok(""), ok("A")]);
        assert_eq!(run("utf-8", false, &[(&[0x41], S), (&bom, F)]), [ok("A"), ok("\u{FEFF}A")]);
        let mut session = Session::default();
        assert_eq!(session.decode(encoding_rs::UTF_8, false, true, &bom, F), ok("\u{FEFF}A"));
    }

    #[test]
    fn utf16_reads_whole_chunk_even_when_fatal() {
        let calls: &[(&[u8], bool)] = &[(&[0x00, 0xD8, 0x41, 0x00], S), (&[], F)];
        assert_eq!(run("utf-16le", true, calls), [None, ok("")]);
        assert_eq!(run("utf-16le", false, &[(&[0x00, 0xD8, 0x41, 0x00], F)]), [ok("\u{FFFD}A")]);
        let calls: &[(&[u8], bool)] = &[(&[0x00, 0xD8], S), (&[], F), (&[0x41, 0x00], F)];
        assert_eq!(run("utf-16le", true, calls), [ok(""), None, ok("A")]);
    }

    #[test]
    fn utf16_state_between_chunks() {
        let le = "\u{1F600}".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        let be = "\u{1F600}".encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>();
        assert_eq!(same_for_every_split("utf-16le", &le), "\u{1F600}");
        assert_eq!(same_for_every_split("utf-16be", &be), "\u{1F600}");
        assert_eq!(run("utf-16le", false, &[(&le[..3], F)]), [ok(R)]);
    }

    #[test]
    fn euc_jp_jis0212_flag_survives_error() {
        let mut expected = format!("{R} ");
        expected.push_str(&index("euc-jp", &[0x8F, 0xA1, 0xA1]));
        assert_eq!(same_for_every_split("euc-jp", &[0x8F, 0xA2, 0x20, 0xA1, 0xA1]), expected);
        let jis0212 = index("euc-jp", &[0x8F, 0xB0, 0xA1]);
        assert_ne!(jis0212, index("euc-jp", &[0xB0, 0xA1]));
        assert_eq!(same_for_every_split("euc-jp", &[0x8F, 0xA2, 0xFF, 0xB0, 0xA1]), format!("{R}{jis0212}"));
    }

    #[test]
    fn euc_jp_jis0212_flag_cleared_by_flush() {
        let calls: &[(&[u8], bool)] = &[(&[0x8F, 0xA2], F), (&[0xB0, 0xA1], F)];
        assert_eq!(run("euc-jp", false, calls), [ok(R), Some(index("euc-jp", &[0xB0, 0xA1]))]);
    }

    #[test]
    fn euc_jp_fatal_keeps_prepended_byte_and_flag() {
        let calls: &[(&[u8], bool)] = &[(&[0x8F, 0xA2, 0x20], S), (&[0xA1, 0xA1], F), (&[0xA1, 0xA1], F)];
        assert_eq!(run("euc-jp", true, calls), [None, None, Some(index("euc-jp", &[0xA1, 0xA1]))]);
        let calls: &[(&[u8], bool)] = &[(&[0x8F, 0xA2, 0x20], S), (&[], S), (&[0xB0, 0xA1], F)];
        assert_eq!(run("euc-jp", true, calls), [None, ok(" "), Some(index("euc-jp", &[0x8F, 0xB0, 0xA1]))]);
    }

    #[test]
    fn iso_2022_jp_end_of_stream_by_state() {
        let cases: &[(&[u8], &str)] = &[
            (&[0x1B], R),
            (&[0x1B, 0x24], "\u{FFFD}$"),
            (&[0x1B, 0x28], "\u{FFFD}("),
            (&[0x1B, 0x24, 0x40, 0x1B, 0x24], "\u{FFFD}$"),
            (&[0x1B, 0x24, 0x42, 0x30], R),
            (&[0x1B, 0x24, 0x42], ""),
        ];
        for (bytes, text) in cases {
            assert_eq!(run("iso-2022-jp", false, &[(bytes, F), (&[0x41], F)]), [ok(text), ok("A")], "{bytes:x?}");
            let fatal = if text.contains(R) { None } else { ok(text) };
            assert_eq!(run("iso-2022-jp", true, &[(bytes, F)]), [fatal], "{bytes:x?}");
        }
    }

    #[test]
    fn iso_2022_jp_second_prepended_byte_replaced_only_when_fatal() {
        assert_eq!(same_for_every_split("iso-2022-jp", &[0x1B, 0x24, 0x0E]), "\u{FFFD}$");
        assert_eq!(same_for_every_split("iso-2022-jp", &[0x1B, 0x28, 0x0E]), "\u{FFFD}(");
        assert_eq!(same_for_every_split("iso-2022-jp", &[0x0E]), R);
        assert_eq!(run("iso-2022-jp", true, &[(&[0x1B, 0x24], S), (&[0x41], F)]), [ok(""), None]);
    }

    #[test]
    fn iso_2022_jp_fatal_keeps_mode() {
        let calls: &[(&[u8], bool)] = &[(&[0x1B, 0x28, 0x4A, 0x0E], S), (&[0x7E], F), (&[0x7E], F)];
        assert_eq!(run("iso-2022-jp", true, calls), [None, ok("\u{203E}"), ok("~")]);
    }

    #[test]
    fn double_byte_fatal_keeps_prepended_ascii() {
        for label in ["shift_jis", "euc-kr", "big5", "gbk", "gb18030"] {
            let calls: &[(&[u8], bool)] = &[(&[0x81, 0x20], S), (&[], S), (&[], F)];
            assert_eq!(run(label, true, calls), [None, ok(" "), ok("")], "{label}");
            assert_eq!(run(label, false, &[(&[0x81, 0x20], F)]), [ok("\u{FFFD} ")], "{label}");
            assert_eq!(run(label, false, &[(&[0x81], F), (&[0x41], F)]), [ok(R), ok("A")], "{label}");
        }
    }

    #[test]
    fn double_byte_lead_survives_empty_chunk() {
        let cases: &[(&str, [u8; 2])] =
            &[("shift_jis", [0x81, 0x87]), ("euc-kr", [0x81, 0x41]), ("big5", [0xFE, 0x40]), ("gbk", [0x81, 0x82])];
        for (label, pair) in cases {
            let calls: &[(&[u8], bool)] = &[(&pair[..1], S), (&[], S), (&pair[1..], F)];
            assert_eq!(run(label, false, calls), [ok(""), ok(""), Some(index(label, pair))], "{label}");
        }
    }

    /// Big5: значение из одного знака (в том числе вне BMP) — как в индексе; из двух
    /// знаков BMP — склейка `U16_GET_SUPPLEMENTARY` Blink без ошибки, и при `fatal`.
    #[test]
    fn big5_pointer_value_as_blink_table() {
        let mut pairs = Vec::new();
        for lead in 0x81..=0xFEu8 {
            for byte in (0x40..=0x7Eu8).chain(0xA1..=0xFE) {
                let want = index("big5", &[lead, byte]);
                if want.starts_with(R) {
                    continue;
                }
                let got = run("big5", true, &[(&[lead, byte], F)]).remove(0);
                if want.chars().count() == 1 {
                    assert_eq!(got, ok(&want), "{lead:x} {byte:x}");
                } else {
                    pairs.push(((lead, byte), want, got));
                }
            }
        }
        // Снято у Chrome 157 (`./x chrome`): U+0093/U+00B3 и одиночный суррогат
        // U+DF04/U+DF0C, который `String` держит как U+FFFD.
        assert_eq!(pairs.len(), 4);
        for ((lead, byte), want, got) in pairs {
            let blink = match want.chars().next() {
                Some('\u{CA}') => "\u{93}\u{FFFD}",
                Some('\u{EA}') => "\u{B3}\u{FFFD}",
                other => panic!("{lead:x} {byte:x}: {other:?}"),
            };
            assert_eq!(got, ok(blink), "{lead:x} {byte:x}");
        }
    }

    #[test]
    fn gb18030_broken_four_byte_sequence() {
        let mut expected = format!("{R}0");
        expected.push_str(&index("gb18030", &[0x81, 0x41]));
        assert_eq!(same_for_every_split("gb18030", &[0x81, 0x30, 0x81, 0x41]), expected);
        assert_eq!(same_for_every_split("gb18030", &[0x81, 0x30, 0x81, 0x30]), index("gb18030", &[0x81, 0x30, 0x81, 0x30]));
        // Ошибка внутри последовательности при `fatal` разбор не останавливает.
        let calls: &[(&[u8], bool)] = &[(&[0x81, 0x30, 0x81], S), (&[0x41], S), (&[0x42], F)];
        assert_eq!(run("gb18030", true, calls), [ok(""), None, ok("B")]);
        assert_eq!(run("gb18030", false, &[(&[0x81, 0x30], F)]), [ok(R)]);
    }

    #[test]
    fn single_byte_has_no_state() {
        let calls: &[(&[u8], bool)] = &[(&[0xAA], S), (&[0x41], F)];
        assert_eq!(run("windows-1253", true, calls), [None, ok("A")]);
    }
}
