//! Движки `CompressionStream` и `DecompressionStream` (Compression Standard). Порт Blink
//! `modules/compression/deflate_transformer.cc` и `inflate_transformer.cc`: сжатие уровня 6
//! (`deflateInit2(level 6, Z_DEFLATED, windowBits 15 / +16 gzip / -15 raw, memLevel 8,
//! Z_DEFAULT_STRATEGY)`), куски вывода по буферу 16 КиБ; распаковка — буфер 64 КиБ, ошибки
//! «Junk found after end of compressed data.» и «Compressed input was truncated.».
//! Обёртки (заголовок и конец zlib/gzip) пишутся и проверяются здесь, тело — сырой deflate
//! из `flate2`.

use flate2::{Compress, Compression, Crc, Decompress, FlushCompress, FlushDecompress, Status};

/// Размеры буферов вывода Blink (`DeflateTransformer::kBufferSize`, `InflateTransformer::kBufferSize`).
const DEFLATE_BUFFER: usize = 16384;
const INFLATE_BUFFER: usize = 65536;
/// Уровень сжатия Blink (`deflate_level = 6`).
const LEVEL: u32 = 6;

/// Семейство ОС для байта 9 заголовка gzip (`OS_CODE` zlib Chromium, `zutil.h`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OsFamily {
    Windows,
    Linux,
}

impl OsFamily {
    /// `OS_CODE` по `third_party/zlib/zutil.h` Chromium: `WIN32` (не CYGWIN) — 10, у Linux — 3.
    pub const fn gzip_code(self) -> u8 {
        match self {
            Self::Windows => 10,
            Self::Linux => 3,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Format {
    Gzip,
    Deflate,
    DeflateRaw,
}

impl Format {
    /// `LookupCompressionFormat`.
    pub(crate) fn lookup(name: &str) -> Result<Self, String> {
        match name {
            "gzip" => Ok(Self::Gzip),
            "deflate" => Ok(Self::Deflate),
            "deflate-raw" => Ok(Self::DeflateRaw),
            _ => Err(format!("Unsupported compression format: '{name}'")),
        }
    }
}

/// Результат шага: куски вывода (в порядке постановки в очередь) и ошибка (`TypeError`) после них.
#[derive(Default, Debug)]
pub(crate) struct Output {
    pub(crate) chunks: Vec<Vec<u8>>,
    pub(crate) error: Option<String>,
}

fn adler32(a: u32, data: &[u8]) -> u32 {
    let (mut s1, mut s2) = (a & 0xFFFF, a >> 16);
    for block in data.chunks(5552) {
        for &b in block {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= 65521;
        s2 %= 65521;
    }
    (s2 << 16) | s1
}

enum Check {
    Adler(u32),
    Crc(Crc),
    None,
}

impl Check {
    fn new(format: Format) -> Self {
        match format {
            Format::Deflate => Self::Adler(1),
            Format::Gzip => Self::Crc(Crc::new()),
            Format::DeflateRaw => Self::None,
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Adler(a) => *a = adler32(*a, data),
            Self::Crc(c) => {
                c.update(data);
            }
            Self::None => {}
        }
    }
}

/// `DeflateTransformer`.
pub(crate) struct Deflater {
    format: Format,
    started: bool,
    stream: Compress,
    check: Check,
    total: u32,
    os: OsFamily,
}

impl Deflater {
    pub(crate) fn new(format: Format, os: OsFamily) -> Self {
        Self {
            os,
            format,
            started: false,
            stream: Compress::new(Compression::new(LEVEL), false),
            check: Check::new(format),
            total: 0,
        }
    }

    /// Заголовок пишет первый вызов `deflate` (в том числе при пустом куске).
    fn start(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        match self.format {
            // CMF 0x78 (окно 32 КиБ), FLG: уровень 6 — «по умолчанию» (2), контрольная сумма 31.
            Format::Deflate => out.extend_from_slice(&[0x78, 0x9C]),
            // ID1 ID2 CM FLG MTIME(4) XFL OS: уровень 6 и стратегия по умолчанию — XFL 0.
            Format::Gzip => out.extend_from_slice(&[0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, self.os.gzip_code()]),
            Format::DeflateRaw => {}
        }
    }

    fn run(&mut self, mut input: &[u8], flush: FlushCompress, out: &mut Vec<u8>) -> Result<(), String> {
        let mut buf = vec![0u8; DEFLATE_BUFFER];
        loop {
            let (before_in, before_out) = (self.stream.total_in(), self.stream.total_out());
            let status = self.stream.compress(input, &mut buf, flush);
            let used = (self.stream.total_in() - before_in) as usize;
            let made = (self.stream.total_out() - before_out) as usize;
            input = &input[used..];
            out.extend_from_slice(&buf[..made]);
            match status {
                Err(_) => return Err("Compression failed.".into()),
                Ok(Status::StreamEnd) => break,
                Ok(_) if made < buf.len() && input.is_empty() => break,
                Ok(_) => {}
            }
        }
        Ok(())
    }

    fn split(out: Vec<u8>, error: Option<String>) -> Output {
        Output { chunks: out.chunks(DEFLATE_BUFFER).map(<[u8]>::to_vec).collect(), error }
    }

    /// `Transform`: `deflate(Z_NO_FLUSH)`.
    pub(crate) fn write(&mut self, input: &[u8]) -> Output {
        let mut out = Vec::new();
        self.start(&mut out);
        self.check.update(input);
        self.total = self.total.wrapping_add(input.len() as u32);
        let r = self.run(input, FlushCompress::None, &mut out);
        Self::split(out, r.err())
    }

    /// `Flush`: `deflate(Z_FINISH)`, затем конец zlib/gzip.
    pub(crate) fn finish(&mut self) -> Output {
        let mut out = Vec::new();
        self.start(&mut out);
        if let Err(e) = self.run(&[], FlushCompress::Finish, &mut out) {
            return Self::split(out, Some(e));
        }
        match &self.check {
            Check::Adler(a) => out.extend_from_slice(&a.to_be_bytes()),
            Check::Crc(c) => {
                out.extend_from_slice(&c.sum().to_le_bytes());
                out.extend_from_slice(&self.total.to_le_bytes());
            }
            Check::None => {}
        }
        Self::split(out, None)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Header,
    Body,
    Trailer,
    Done,
}

/// Ошибка данных zlib (`Z_DATA_ERROR`) с текстом `stream.msg`.
fn data_error(msg: &str) -> String {
    format!("The compressed data was not valid: {msg}.")
}

/// Разбор заголовка: `Ok(Some(длина))` — разобран, `Ok(None)` — нужны ещё байты.
fn parse_header(format: Format, b: &[u8]) -> Result<Option<usize>, String> {
    match format {
        Format::DeflateRaw => Ok(Some(0)),
        Format::Deflate => {
            if b.len() < 2 {
                return Ok(None);
            }
            if ((u32::from(b[0]) << 8) + u32::from(b[1])) % 31 != 0 {
                return Err(data_error("incorrect header check"));
            }
            if b[0] & 0x0F != 8 {
                return Err(data_error("unknown compression method"));
            }
            if (b[0] >> 4) + 8 > 15 {
                return Err(data_error("invalid window size"));
            }
            if b[1] & 0x20 != 0 {
                // Состояние DICTID ждёт 4 байта, и лишь потом `Z_NEED_DICT` (у zlib нет `msg`).
                if b.len() < 6 {
                    return Ok(None);
                }
                return Err("The compressed data was not valid.".into());
            }
            Ok(Some(2))
        }
        Format::Gzip => {
            if b.len() >= 2 && (b[0], b[1]) != (0x1F, 0x8B) {
                return Err(data_error("incorrect header check"));
            }
            if b.len() >= 3 && b[2] != 8 {
                return Err(data_error("unknown compression method"));
            }
            if b.len() >= 4 && b[3] & 0xE0 != 0 {
                return Err(data_error("unknown header flags set"));
            }
            if b.len() < 10 {
                return Ok(None);
            }
            let flags = b[3];
            let mut pos = 10;
            if flags & 4 != 0 {
                if b.len() < pos + 2 {
                    return Ok(None);
                }
                pos += 2 + usize::from(u16::from_le_bytes([b[pos], b[pos + 1]]));
                if b.len() < pos {
                    return Ok(None);
                }
            }
            for bit in [8, 16] {
                if flags & bit != 0 {
                    match b[pos.min(b.len())..].iter().position(|&c| c == 0) {
                        Some(i) => pos += i + 1,
                        None => return Ok(None),
                    }
                }
            }
            if flags & 2 != 0 {
                if b.len() < pos + 2 {
                    return Ok(None);
                }
                let mut crc = Crc::new();
                crc.update(&b[..pos]);
                if crc.sum() & 0xFFFF != u32::from(u16::from_le_bytes([b[pos], b[pos + 1]])) {
                    return Err(data_error("header crc mismatch"));
                }
                pos += 2;
            }
            Ok(Some(pos))
        }
    }
}

/// `InflateTransformer`.
pub(crate) struct Inflater {
    format: Format,
    phase: Phase,
    /// Накопленные байты заголовка или конца.
    pending: Vec<u8>,
    stream: Decompress,
    check: Check,
    total: u32,
    /// Первые байты тела — для различения ошибки первого блока (`stream.msg`).
    first: Vec<u8>,
}

/// `stream.msg` zlib для ошибки первого блока; miniz не сообщает причину, поэтому
/// различаются только «invalid block type» и «invalid stored block lengths» первого блока.
fn body_error(first: &[u8]) -> String {
    match first.first().map(|b| (b >> 1) & 3) {
        Some(3) => data_error("invalid block type"),
        Some(0) if first.len() >= 5 => {
            let (len, nlen) = (u16::from_le_bytes([first[1], first[2]]), u16::from_le_bytes([first[3], first[4]]));
            if len == !nlen { "The compressed data was not valid.".into() } else { data_error("invalid stored block lengths") }
        }
        _ => "The compressed data was not valid.".into(),
    }
}

impl Inflater {
    pub(crate) fn new(format: Format) -> Self {
        Self {
            format,
            phase: if format == Format::DeflateRaw { Phase::Body } else { Phase::Header },
            pending: Vec::new(),
            stream: Decompress::new(false),
            check: Check::new(format),
            total: 0,
            first: Vec::new(),
        }
    }

    fn trailer_len(&self) -> usize {
        match self.format {
            Format::Gzip => 8,
            Format::Deflate => 4,
            Format::DeflateRaw => 0,
        }
    }

    fn verify_trailer(&mut self) -> Result<(), String> {
        let t = &self.pending;
        match &self.check {
            Check::Adler(a) => {
                if t[..4] != a.to_be_bytes() {
                    return Err(data_error("incorrect data check"));
                }
            }
            Check::Crc(c) => {
                if t[..4] != c.sum().to_le_bytes() {
                    return Err(data_error("incorrect data check"));
                }
                if t[4..8] != self.total.to_le_bytes() {
                    return Err(data_error("incorrect length check"));
                }
            }
            Check::None => {}
        }
        Ok(())
    }

    /// Тело: сырой deflate в буфер 64 КиБ; возвращает неиспользованный хвост входа.
    fn body<'a>(&mut self, mut input: &'a [u8], out: &mut Output) -> Result<&'a [u8], String> {
        let mut buf = vec![0u8; INFLATE_BUFFER];
        loop {
            let (before_in, before_out) = (self.stream.total_in(), self.stream.total_out());
            let status = self.stream.decompress(input, &mut buf, FlushDecompress::None);
            let used = (self.stream.total_in() - before_in) as usize;
            let made = (self.stream.total_out() - before_out) as usize;
            if self.first.len() < 5 {
                let n = (5 - self.first.len()).min(used);
                self.first.extend_from_slice(&input[..n]);
            }
            input = &input[used..];
            // Как Blink: вывод вызова `inflate`, давшего ошибку, в очередь не ставится.
            let Ok(status) = status else {
                return Err(body_error(&self.first));
            };
            if made > 0 {
                self.check.update(&buf[..made]);
                self.total = self.total.wrapping_add(made as u32);
                out.chunks.push(buf[..made].to_vec());
            }
            match status {
                Status::StreamEnd => {
                    self.phase = if self.trailer_len() == 0 { Phase::Done } else { Phase::Trailer };
                    return Ok(input);
                }
                // Бэкенд может отдать конец потока отдельным вызовом: повторяем, пока есть продвижение.
                _ if used == 0 && made == 0 => return Ok(input),
                _ => {}
            }
        }
    }

    fn feed(&mut self, input: &[u8], out: &mut Output) -> Result<(), String> {
        if self.phase == Phase::Done {
            return if input.is_empty() { Ok(()) } else { Err(JUNK.into()) };
        }
        let mut input = input;
        let after_header: Vec<u8>;
        if self.phase == Phase::Header {
            self.pending.extend_from_slice(input);
            let Some(len) = parse_header(self.format, &self.pending)? else {
                return Ok(());
            };
            after_header = self.pending.split_off(len);
            self.pending.clear();
            self.phase = Phase::Body;
            input = &after_header;
        }
        if self.phase == Phase::Body {
            input = self.body(input, out)?;
        }
        self.finish_tail(input)
    }

    /// Конец zlib/gzip и мусор после него.
    fn finish_tail(&mut self, input: &[u8]) -> Result<(), String> {
        let mut input = input;
        if self.phase == Phase::Trailer {
            let need = self.trailer_len() - self.pending.len();
            let take = need.min(input.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.pending.len() == self.trailer_len() {
                self.verify_trailer()?;
                self.phase = Phase::Done;
            }
        }
        if self.phase == Phase::Done && !input.is_empty() {
            return Err(JUNK.into());
        }
        Ok(())
    }

    /// `Transform`: `inflate(Z_NO_FLUSH)`.
    pub(crate) fn write(&mut self, input: &[u8]) -> Output {
        let mut out = Output::default();
        if let Err(e) = self.feed(input, &mut out) {
            // Ошибка трейлера в том же вызове, что и конец тела: zlib отдаёт ошибку раньше,
            // чем Blink ставит неполный последний буфер в очередь.
            if e != JUNK && out.chunks.last().is_some_and(|c| c.len() < INFLATE_BUFFER) {
                out.chunks.pop();
            }
            out.error = Some(e);
        }
        out
    }

    /// `Flush`: недочитанный поток — «Compressed input was truncated.».
    pub(crate) fn finish(&mut self) -> Output {
        let mut out = Output::default();
        if self.phase != Phase::Done {
            out.error = Some("Compressed input was truncated.".into());
        }
        out
    }
}

const JUNK: &str = "Junk found after end of compressed data.";

/// Преобразователь потока: сжатие или распаковка.
pub(crate) enum Engine {
    Deflate(Deflater),
    Inflate(Inflater),
}

impl Engine {
    pub(crate) fn write(&mut self, input: &[u8]) -> Output {
        match self {
            Self::Deflate(d) => d.write(input),
            Self::Inflate(i) => i.write(input),
        }
    }

    pub(crate) fn finish(&mut self) -> Output {
        match self {
            Self::Deflate(d) => d.finish(),
            Self::Inflate(i) => i.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const HELLO_ZLIB: [u8; 13] = [0x78, 0x9C, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00, 0x06, 0x2C, 0x02, 0x15];
    const HELLO_GZIP: [u8; 25] = [
        0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0, 0x86, 0xA6, 0x10, 0x36, 5, 0, 0, 0,
    ];

    fn flat(o: &Output) -> Vec<u8> {
        o.chunks.concat()
    }

    fn inflate_all(format: Format, parts: &[&[u8]]) -> (Vec<u8>, Option<String>) {
        let mut i = Inflater::new(format);
        let mut data = Vec::new();
        for p in parts {
            let o = i.write(p);
            data.extend(flat(&o));
            if o.error.is_some() {
                return (data, o.error);
            }
        }
        let o = i.finish();
        data.extend(flat(&o));
        (data, o.error)
    }

    fn deflate_all(format: Format, parts: &[&[u8]]) -> Vec<u8> {
        let mut d = Deflater::new(format, OsFamily::Linux);
        let mut data = Vec::new();
        for p in parts {
            data.extend(flat(&d.write(p)));
        }
        data.extend(flat(&d.finish()));
        data
    }

    #[test]
    fn inflate_known_vectors() {
        assert_eq!(inflate_all(Format::Deflate, &[&HELLO_ZLIB]), (b"hello".to_vec(), None));
        assert_eq!(inflate_all(Format::Gzip, &[&HELLO_GZIP]), (b"hello".to_vec(), None));
        assert_eq!(inflate_all(Format::DeflateRaw, &[&HELLO_ZLIB[2..9]]), (b"hello".to_vec(), None));
    }

    #[test]
    fn inflate_byte_by_byte() {
        for (f, v) in [(Format::Deflate, &HELLO_ZLIB[..]), (Format::Gzip, &HELLO_GZIP[..])] {
            let parts: Vec<&[u8]> = v.chunks(1).collect();
            assert_eq!(inflate_all(f, &parts), (b"hello".to_vec(), None));
        }
    }

    #[test]
    fn inflate_truncated() {
        for cut in [1, 5, 12] {
            let (_, e) = inflate_all(Format::Deflate, &[&HELLO_ZLIB[..cut]]);
            assert_eq!(e.as_deref(), Some("Compressed input was truncated."), "cut {cut}");
        }
        let (_, e) = inflate_all(Format::Gzip, &[&HELLO_GZIP[..20]]);
        assert_eq!(e.as_deref(), Some("Compressed input was truncated."));
        let (_, e) = inflate_all(Format::Gzip, &[]);
        assert_eq!(e.as_deref(), Some("Compressed input was truncated."));
    }

    #[test]
    fn inflate_junk() {
        let mut v = HELLO_ZLIB.to_vec();
        v.push(0);
        let (data, e) = inflate_all(Format::Deflate, &[&v]);
        assert_eq!((data, e.as_deref()), (b"hello".to_vec(), Some(JUNK)));
        let (data, e) = inflate_all(Format::Deflate, &[&HELLO_ZLIB, &[1]]);
        assert_eq!((data, e.as_deref()), (b"hello".to_vec(), Some(JUNK)));
        // Пустой кусок после конца — не мусор.
        assert_eq!(inflate_all(Format::Deflate, &[&HELLO_ZLIB, &[]]), (b"hello".to_vec(), None));
        let (_, e) = inflate_all(Format::DeflateRaw, &[&HELLO_ZLIB[2..9], &[0]]);
        assert_eq!(e.as_deref(), Some(JUNK));
        // Второй член gzip — тоже мусор.
        let two = [HELLO_GZIP, HELLO_GZIP].concat();
        let (_, e) = inflate_all(Format::Gzip, &[&two]);
        assert_eq!(e.as_deref(), Some(JUNK));
    }

    #[test]
    fn inflate_invalid() {
        let (_, e) = inflate_all(Format::Deflate, &[&HELLO_GZIP]);
        assert_eq!(e.as_deref(), Some("The compressed data was not valid: incorrect header check."));
        let (_, e) = inflate_all(Format::Gzip, &[&HELLO_ZLIB]);
        assert_eq!(e.as_deref(), Some("The compressed data was not valid: incorrect header check."));
        let mut bad = HELLO_ZLIB;
        bad[12] ^= 1;
        let (data, e) = inflate_all(Format::Deflate, &[&bad]);
        assert!(data.is_empty());
        assert_eq!(e.as_deref(), Some("The compressed data was not valid: incorrect data check."));
        let mut bad = HELLO_GZIP;
        bad[21] = 6;
        let (_, e) = inflate_all(Format::Gzip, &[&bad]);
        assert_eq!(e.as_deref(), Some("The compressed data was not valid: incorrect length check."));
        let (_, e) = inflate_all(Format::DeflateRaw, &[&[0xFF, 0xFF, 0xFF]]);
        assert!(e.is_some());
    }

    #[test]
    fn inflate_gzip_optional_header_fields() {
        let mut v = vec![0x1F, 0x8B, 8, 4 | 8 | 16, 0, 0, 0, 0, 0, 3, 2, 0, 9, 9];
        v.extend_from_slice(b"name\0comment\0");
        v.extend_from_slice(&HELLO_GZIP[10..]);
        let parts: Vec<&[u8]> = v.chunks(3).collect();
        assert_eq!(inflate_all(Format::Gzip, &parts), (b"hello".to_vec(), None));
    }

    #[test]
    fn inflate_large_output_chunks() {
        let plain: Vec<u8> = (0..200_000u32).map(|i| (i % 7) as u8).collect();
        let packed = deflate_all(Format::Deflate, &[&plain]);
        let mut i = Inflater::new(Format::Deflate);
        let o = i.write(&packed);
        assert!(o.error.is_none());
        assert!(o.chunks.iter().all(|c| c.len() <= INFLATE_BUFFER));
        assert_eq!(flat(&o), plain);
    }

    #[test]
    fn deflate_headers() {
        let z = deflate_all(Format::Deflate, &[b"hello"]);
        assert_eq!(&z[..2], &[0x78, 0x9C]);
        assert_eq!(&z[z.len() - 4..], &HELLO_ZLIB[9..]);
        let g = deflate_all(Format::Gzip, &[b"hello"]);
        assert_eq!(&g[..10], &HELLO_GZIP[..10]);
        assert_eq!(&g[g.len() - 8..], &HELLO_GZIP[17..]);
        // Заголовок уходит с первым же вызовом, даже при пустом куске.
        let mut d = Deflater::new(Format::Gzip, OsFamily::Linux);
        assert_eq!(flat(&d.write(&[])), &HELLO_GZIP[..10]);
        assert!(d.write(&[]).chunks.is_empty());
    }

    #[test]
    fn deflate_roundtrip_with_reference_decoders() {
        let plain: Vec<u8> = (0..100_000u32).map(|i| ((i * 31) % 251) as u8).collect();
        let parts: Vec<&[u8]> = plain.chunks(7000).collect();
        for f in [Format::Deflate, Format::Gzip, Format::DeflateRaw] {
            let packed = deflate_all(f, &parts);
            let mut back = Vec::new();
            match f {
                Format::Deflate => flate2::read::ZlibDecoder::new(&packed[..]).read_to_end(&mut back).unwrap(),
                Format::Gzip => flate2::read::GzDecoder::new(&packed[..]).read_to_end(&mut back).unwrap(),
                Format::DeflateRaw => flate2::read::DeflateDecoder::new(&packed[..]).read_to_end(&mut back).unwrap(),
            };
            assert_eq!(back, plain, "{f:?}");
            assert_eq!(inflate_all(f, &[&packed]), (plain.clone(), None), "{f:?}");
        }
    }

    #[test]
    fn deflate_empty_input() {
        for f in [Format::Deflate, Format::Gzip, Format::DeflateRaw] {
            let packed = deflate_all(f, &[]);
            assert_eq!(inflate_all(f, &[&packed]), (Vec::new(), None), "{f:?}");
        }
    }

    #[test]
    fn gzip_os_byte_follows_family() {
        for (os, code) in [(OsFamily::Windows, 10), (OsFamily::Linux, 3)] {
            let mut d = Deflater::new(Format::Gzip, os);
            assert_eq!(flat(&d.write(b"x"))[9], code);
        }
    }

    #[test]
    fn dictid_waits_for_four_bytes() {
        let (_, e) = inflate_all(Format::Deflate, &[&[0x78, 0xBB, 1, 2, 3]]);
        assert_eq!(e.as_deref(), Some("Compressed input was truncated."));
        let (_, e) = inflate_all(Format::Deflate, &[&[0x78, 0xBB, 1, 2, 3, 4]]);
        assert_eq!(e.as_deref(), Some("The compressed data was not valid."));
    }

    #[test]
    fn body_errors_have_msg() {
        let (_, e) = inflate_all(Format::DeflateRaw, &[&[0x07]]);
        assert_eq!(e.as_deref(), Some("The compressed data was not valid: invalid block type."));
        let (_, e) = inflate_all(Format::DeflateRaw, &[&[0x01, 5, 0, 0, 0, 1]]);
        assert_eq!(e.as_deref(), Some("The compressed data was not valid: invalid stored block lengths."));
    }

    #[test]
    fn format_lookup() {
        assert_eq!(Format::lookup("gzip"), Ok(Format::Gzip));
        assert_eq!(Format::lookup("deflate-raw"), Ok(Format::DeflateRaw));
        assert_eq!(Format::lookup("GZIP").unwrap_err(), "Unsupported compression format: 'GZIP'");
    }
}
