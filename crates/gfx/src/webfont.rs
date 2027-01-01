//! Веб-шрифт из байтов: распаковка WOFF/WOFF2 и проверка структуры sfnt по OTS, как
//! `DecodeWebFont` Blink 157 (`platform/fonts/web_font_decoder.cc`): без инкрементной загрузки
//! (`IncrementalFontTransfer` — `test`) весь разбор делает `ots::Process`, а WOFF2 он отдаёт
//! `woff2::ConvertWOFF2ToTTF`. Исходников OTS и `woff2` в `refs` нет: WOFF2 — по спецификации
//! W3C WOFF2 (разд. 4–5) и `woff2_dec.cc`, сверено с `sfwoff2.c` FreeType из сборки Skia.
//! Выход — sfnt с таблицами, которые оставляет OTS (неизвестные выбрасываются,
//! `BlinkOTSContext::GetTableAction` пропускает цветные и вариационные), по возрастанию тегов.

use std::borrow::Cow;
use std::fmt;
use std::io::Read;

/// Почему шрифт отвергнут (Blink пишет это в консоль: `OTS parsing error: ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebFontError {
    /// Пустые данные (`Empty Buffer`).
    Empty,
    /// Больше предела Blink (128 МиБ) или распакованное больше предела выхода OTS (128 МиБ).
    TooLarge,
    /// Неизвестная сигнатура или версия sfnt (`invalid version tag`).
    BadVersion,
    /// Нарушение формата WOFF.
    Woff(&'static str),
    /// Нарушение формата WOFF2 (`Failed to convert WOFF 2.0 font to SFNT`).
    Woff2(&'static str),
    /// Нарушение каталога таблиц sfnt.
    Directory(&'static str),
    /// Нет обязательной таблицы (`missing required table`).
    Missing([u8; 4]),
    /// Таблица не прошла проверку (`Failed to parse table`).
    Table([u8; 4], &'static str),
    /// Нет поддерживаемых контуров (`no supported glyph data table(s) present`).
    NoGlyphs,
    /// Skia не создала гарнитуру (`Unable to instantiate font face from font data.`).
    Typeface,
}

impl fmt::Display for WebFontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = |t: &[u8; 4]| String::from_utf8_lossy(t).into_owned();
        match self {
            WebFontError::Empty => write!(f, "Empty Buffer"),
            WebFontError::TooLarge => write!(f, "font data too large"),
            WebFontError::BadVersion => write!(f, "invalid version tag"),
            WebFontError::Woff(m) => write!(f, "WOFF: {m}"),
            WebFontError::Woff2(m) => write!(f, "Failed to convert WOFF 2.0 font to SFNT: {m}"),
            WebFontError::Directory(m) => write!(f, "{m}"),
            WebFontError::Missing(t) => write!(f, "{}: missing required table", tag(t)),
            WebFontError::Table(t, m) => write!(f, "{}: {m}", tag(t)),
            WebFontError::NoGlyphs => write!(f, "no supported glyph data table(s) present"),
            WebFontError::Typeface => write!(f, "Unable to instantiate font face from font data."),
        }
    }
}

impl std::error::Error for WebFontError {}

type Result<T> = std::result::Result<T, WebFontError>;
type Tag = [u8; 4];

/// `kMaxDecompressedSize` Blink: предел входа.
const MAX_INPUT: usize = 128 << 20;
/// Предел выхода OTS (`ExpandingMemoryStream` в `web_font_decoder.cc`). Свои пределы OTS (150 МиБ
/// на таблицу, 300 МиБ на файл) больше и ничего не добавляют: ошибка та же.
const MAX_DECOMPRESSED: u64 = 128 << 20;
/// `kMaxPlausibleCompressionRatio` (`woff2_dec.cc`): распакованный поток к длине всего файла.
const MAX_COMPRESSION_RATIO: u64 = 100;

const TTCF: Tag = *b"ttcf";
const GLYF: Tag = *b"glyf";
const LOCA: Tag = *b"loca";
const HMTX: Tag = *b"hmtx";
const HEAD: Tag = *b"head";
const HHEA: Tag = *b"hhea";
const MAXP: Tag = *b"maxp";
const COLR: Tag = *b"COLR";

/// Обязательные таблицы OTS (`supported_tables`, `required = true`).
const REQUIRED: [Tag; 8] = [*b"maxp", *b"head", *b"OS/2", *b"cmap", *b"hhea", *b"hmtx", *b"name", *b"post"];

/// Таблицы, которые OTS разбирает и сохраняет, и те, что Blink пропускает без разбора
/// (`TABLE_ACTION_PASSTHRU`). Остальные OTS выбрасывает (`TABLE_ACTION_DEFAULT` для
/// неизвестного тега). Графитовых таблиц в сборке OTS Chromium нет.
const KEPT: [Tag; 41] = [
    *b"maxp", *b"head", *b"OS/2", *b"cmap", *b"hhea", *b"hmtx", *b"name", *b"post", *b"loca", *b"glyf", *b"CFF ",
    *b"VDMX", *b"hdmx", *b"gasp", *b"cvt ", *b"fpgm", *b"prep", *b"LTSH", *b"VORG", *b"kern", *b"vhea", *b"vmtx",
    *b"MATH", *b"GDEF", *b"GPOS", *b"GSUB", *b"BASE", *b"avar", *b"cvar", *b"fvar", *b"gvar", *b"HVAR", *b"MVAR",
    *b"VVAR", *b"STAT", *b"CFF2", *b"CBDT", *b"CBLC", *b"COLR", *b"CPAL", *b"sbix",
];

/// Таблица шрифта: тег и данные (из входа или распакованные).
struct Table<'a> {
    tag: Tag,
    data: Cow<'a, [u8]>,
}

/// Распаковывает и проверяет веб-шрифт; результат — sfnt первого шрифта (у коллекции —
/// шрифт 0, его берёт и Blink: `SkTypeface_Make_Fontations` с индексом 0).
pub(crate) fn decode(data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Err(WebFontError::Empty);
    }
    if data.len() > MAX_INPUT {
        return Err(WebFontError::TooLarge);
    }
    let (flavor, tables) = match be32(data, 0) {
        Some(0x774F_4646) => woff(data)?,
        Some(0x774F_4632) => woff2(data)?,
        _ => sfnt(data)?,
    };
    let out = sanitize(flavor, tables)?;
    if out.len() as u64 > MAX_DECOMPRESSED {
        return Err(WebFontError::TooLarge);
    }
    Ok(out)
}

fn be16(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn tag_at(d: &[u8], at: usize) -> Option<Tag> {
    d.get(at..at.checked_add(4)?)?.try_into().ok()
}

fn round4(x: u64) -> u64 {
    (x + 3) & !3
}

/// Шрифт sfnt (`0x00010000`, `OTTO`, `true`) или коллекция `ttcf` (берётся шрифт 0).
fn sfnt(data: &[u8]) -> Result<(u32, Vec<Table<'_>>)> {
    let dir = Directory::Sfnt;
    let mut offset = 0;
    if be32(data, 0) == Some(u32::from_be_bytes(TTCF)) {
        // Заголовок TTC: версия 1.0/2.0, число шрифтов, смещения.
        let version = be32(data, 4).ok_or(WebFontError::Directory("bad TTC header"))?;
        if version != 0x0001_0000 && version != 0x0002_0000 {
            return Err(WebFontError::Directory("bad TTC version"));
        }
        let n = be32(data, 8).ok_or(WebFontError::Directory("bad TTC header"))?;
        if n == 0 || n > 0x1_0000 {
            return Err(WebFontError::Directory("bad number of fonts in TTC"));
        }
        offset = be32(data, 12).ok_or(WebFontError::Directory("bad TTC header"))? as usize;
    }
    let flavor = be32(data, offset).ok_or(WebFontError::BadVersion)?;
    if !matches!(&flavor.to_be_bytes(), b"\x00\x01\x00\x00" | b"OTTO" | b"true") {
        return Err(WebFontError::BadVersion);
    }
    let n = be16(data, offset + 4).ok_or(WebFontError::Directory("bad sfnt header"))? as usize;
    check_table_count(n)?;
    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let at = offset + 12 + 16 * i;
        let tag = tag_at(data, at).ok_or(WebFontError::Directory("table directory truncated"))?;
        let off = be32(data, at + 8).ok_or(WebFontError::Directory("table directory truncated"))?;
        let len = be32(data, at + 12).ok_or(WebFontError::Directory("table directory truncated"))?;
        entries.push(Entry { tag, offset: off, length: len, orig_length: len });
    }
    let tables = read_entries(data, &entries, dir)?;
    Ok((flavor, tables))
}

/// Запись каталога sfnt/WOFF.
struct Entry {
    tag: Tag,
    offset: u32,
    /// Длина в файле (у WOFF — сжатая).
    length: u32,
    orig_length: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Directory {
    Sfnt,
    Woff,
}

/// OTS `ProcessGeneric`: число таблиц от 1 до 4095.
fn check_table_count(n: usize) -> Result<()> {
    if n == 0 || n >= 4096 {
        return Err(WebFontError::Directory("bad number of tables"));
    }
    Ok(())
}

/// Проверки каталога OTS (`ProcessGeneric`): выравнивание по 4, границы файла, повторы тегов,
/// пересечения таблиц; у WOFF — распаковка zlib и предел суммы длин сжатых таблиц (несжатые в
/// неё не входят, длины без выравнивания).
fn read_entries<'a>(data: &'a [u8], entries: &[Entry], dir: Directory) -> Result<Vec<Table<'a>>> {
    let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(entries.len());
    let mut uncompressed: u64 = 0;
    let mut tables: Vec<Table<'a>> = Vec::with_capacity(entries.len());
    for e in entries {
        if e.offset & 3 != 0 {
            return Err(WebFontError::Directory("misaligned table"));
        }
        let end = u64::from(e.offset) + u64::from(e.length);
        if end > data.len() as u64 {
            return Err(WebFontError::Directory("table overruns end of file"));
        }
        if tables.iter().any(|t| t.tag == e.tag) {
            return Err(WebFontError::Directory("duplicate table"));
        }
        if dir == Directory::Woff && e.length > e.orig_length {
            return Err(WebFontError::Woff("compressed table larger than original"));
        }
        let compressed = dir == Directory::Woff && e.length < e.orig_length;
        if compressed {
            uncompressed += u64::from(e.orig_length);
            if uncompressed > MAX_DECOMPRESSED {
                return Err(WebFontError::TooLarge);
            }
        }
        ranges.push((u64::from(e.offset), end));
        let raw = &data[e.offset as usize..end as usize];
        let bytes = if compressed {
            let mut out = Vec::with_capacity(e.orig_length as usize);
            let mut z = flate2::read::ZlibDecoder::new(raw).take(u64::from(e.orig_length) + 1);
            z.read_to_end(&mut out).map_err(|_| WebFontError::Woff("table decompression failed"))?;
            if out.len() != e.orig_length as usize {
                return Err(WebFontError::Woff("decompressed table length mismatch"));
            }
            Cow::Owned(out)
        } else {
            Cow::Borrowed(raw)
        };
        tables.push(Table { tag: e.tag, data: bytes });
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err(WebFontError::Directory("overlapping tables"));
    }
    Ok(tables)
}

/// WOFF 1.0 (как `ots::ProcessWOFF`).
fn woff(data: &[u8]) -> Result<(u32, Vec<Table<'_>>)> {
    let bad = WebFontError::Woff("truncated header");
    if data.len() < 44 {
        return Err(bad);
    }
    let flavor = be32(data, 4).ok_or(bad.clone())?;
    if flavor == u32::from_be_bytes(TTCF) {
        return Err(WebFontError::Woff("WOFF can't contain a collection"));
    }
    if be32(data, 8) != Some(data.len() as u32) {
        return Err(WebFontError::Woff("incorrect file size in WOFF header"));
    }
    let n = be16(data, 12).ok_or(bad.clone())? as usize;
    check_table_count(n)?;
    if be16(data, 14) != Some(0) {
        return Err(WebFontError::Woff("reserved field in WOFF header is not zero"));
    }
    let len = data.len() as u64;
    let block = |off_at: usize, len_at: usize| -> Result<()> {
        let off = u64::from(be32(data, off_at).unwrap_or(0));
        let size = u64::from(be32(data, len_at).unwrap_or(0));
        if off != 0 && (off >= len || len - off < size) {
            return Err(WebFontError::Woff("invalid metadata or private block"));
        }
        Ok(())
    };
    block(24, 28)?;
    block(36, 40)?;
    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let at = 44 + 20 * i;
        let tag = tag_at(data, at).ok_or(WebFontError::Woff("table directory truncated"))?;
        let field = |k: usize| be32(data, at + 4 * k).ok_or(WebFontError::Woff("table directory truncated"));
        entries.push(Entry { tag, offset: field(1)?, length: field(2)?, orig_length: field(3)? });
    }
    let tables = read_entries(data, &entries, Directory::Woff)?;
    Ok((flavor, tables))
}

/// Читатель потока WOFF2 с проверкой границ.
struct Buf<'a> {
    d: &'a [u8],
    pos: usize,
}

const TRUNC: WebFontError = WebFontError::Woff2("truncated data");

impl<'a> Buf<'a> {
    fn new(d: &'a [u8]) -> Self {
        Buf { d, pos: 0 }
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(TRUNC)?;
        let s = self.d.get(self.pos..end).ok_or(TRUNC)?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(2)?.try_into().map_err(|_| TRUNC)?))
    }
    fn i16(&mut self) -> Result<i16> {
        Ok(self.u16()? as i16)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(4)?.try_into().map_err(|_| TRUNC)?))
    }
    /// `UIntBase128`: до 5 байт, без ведущего `0x80`, без переполнения 32 бит.
    fn base128(&mut self) -> Result<u32> {
        let mut acc: u32 = 0;
        for i in 0..5 {
            let b = self.u8()?;
            if i == 0 && b == 0x80 {
                return Err(WebFontError::Woff2("UIntBase128 with leading zero"));
            }
            if acc & 0xFE00_0000 != 0 {
                return Err(WebFontError::Woff2("UIntBase128 overflow"));
            }
            acc = (acc << 7) | u32::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Ok(acc);
            }
        }
        Err(WebFontError::Woff2("UIntBase128 too long"))
    }
    /// `255UInt16`.
    fn u255(&mut self) -> Result<u16> {
        const WORD: u8 = 253;
        const ONE_MORE_1: u8 = 255;
        const ONE_MORE_2: u8 = 254;
        const LOWEST_U_CODE: u16 = 253;
        let code = self.u8()?;
        Ok(match code {
            WORD => self.u16()?,
            ONE_MORE_1 => u16::from(self.u8()?) + LOWEST_U_CODE,
            ONE_MORE_2 => u16::from(self.u8()?) + LOWEST_U_CODE * 2,
            c => u16::from(c),
        })
    }
}

/// Известные теги WOFF2 (индекс — 6 младших бит флага; 63 — тег следует явно).
const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm", b"glyf", b"loca", b"prep",
    b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern", b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE",
    b"GDEF", b"GPOS", b"GSUB", b"EBSC", b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt",
    b"avar", b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty", b"just", b"lcar",
    b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat", b"Gloc", b"Feat", b"Sill",
];

/// Запись каталога WOFF2.
struct W2Table {
    tag: Tag,
    transformed: bool,
    orig_length: u32,
    /// Смещение и длина в распакованном потоке.
    src_offset: u64,
    src_length: u64,
}

/// WOFF 2.0: заголовок, каталог, коллекция, Brotli, обратные преобразования glyf/loca/hmtx.
fn woff2(data: &[u8]) -> Result<(u32, Vec<Table<'static>>)> {
    let mut b = Buf::new(data);
    b.u32()?; // сигнатура
    let flavor = b.u32()?;
    let length = b.u32()?;
    let num_tables = usize::from(b.u16()?);
    b.u16()?; // reserved
    let total_sfnt_size = b.u32()?;
    let compressed_length = b.u32()?;
    b.u32()?; // majorVersion, minorVersion
    let meta_offset = u64::from(b.u32()?);
    let meta_length = u64::from(b.u32()?);
    b.u32()?; // metaOrigLength
    let priv_offset = u64::from(b.u32()?);
    let priv_length = u64::from(b.u32()?);
    // ots::ProcessWOFF2: итоговый размер из заголовка (`ComputeWOFF2FinalSize`).
    if total_sfnt_size == 0 {
        return Err(WebFontError::Woff2("Size of decompressed WOFF 2.0 is set to 0"));
    }
    if (total_sfnt_size as usize) < data.len() {
        return Err(WebFontError::Woff2("Size of decompressed WOFF 2.0 is less than compressed size"));
    }
    if u64::from(total_sfnt_size) > MAX_DECOMPRESSED {
        return Err(WebFontError::TooLarge);
    }
    // woff2::ReadWOFF2Header.
    if length as usize != data.len() {
        return Err(WebFontError::Woff2("length mismatch"));
    }
    if num_tables == 0 {
        return Err(WebFontError::Woff2("no tables"));
    }
    let len = data.len() as u64;
    for (off, size) in [(meta_offset, meta_length), (priv_offset, priv_length)] {
        if off != 0 && (off >= len || len - off < size) {
            return Err(WebFontError::Woff2("invalid metadata or private block"));
        }
    }
    let mut tables = Vec::with_capacity(num_tables);
    let mut src_offset: u64 = 0;
    for _ in 0..num_tables {
        let flags = b.u8()?;
        let tag = if flags & 0x3F == 0x3F { b.bytes(4)?.try_into().map_err(|_| TRUNC)? } else { *KNOWN_TAGS[usize::from(flags & 0x3F)] };
        let version = flags >> 6;
        let transformed = if tag == GLYF || tag == LOCA { version == 0 } else { version != 0 };
        let orig_length = b.base128()?;
        let mut src_length = u64::from(orig_length);
        if transformed {
            src_length = u64::from(b.base128()?);
            if tag == LOCA && src_length != 0 {
                return Err(WebFontError::Woff2("transformed loca with nonzero length"));
            }
        }
        tables.push(W2Table { tag, transformed, orig_length, src_offset, src_length });
        src_offset = src_offset.checked_add(src_length).ok_or(WebFontError::Woff2("table size overflow"))?;
    }
    let uncompressed_size = src_offset;
    // Коллекция: индексы таблиц шрифта 0 (остальные шрифты Blink не использует).
    let mut indices: Vec<usize> = (0..num_tables).collect();
    let mut font_flavor = flavor;
    if flavor == u32::from_be_bytes(TTCF) {
        let version = b.u32()?;
        if version != 0x0001_0000 && version != 0x0002_0000 {
            return Err(WebFontError::Woff2("bad collection version"));
        }
        let num_fonts = b.u255()?;
        if num_fonts == 0 {
            return Err(WebFontError::Woff2("empty collection"));
        }
        let mut first: Option<(u32, Vec<usize>)> = None;
        for _ in 0..num_fonts {
            let n = b.u255()?;
            let fl = b.u32()?;
            let mut idx = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let i = usize::from(b.u255()?);
                if i >= num_tables {
                    return Err(WebFontError::Woff2("collection table index out of range"));
                }
                idx.push(i);
            }
            first.get_or_insert((fl, idx));
        }
        let (fl, idx) = first.ok_or(WebFontError::Woff2("empty collection"))?;
        font_flavor = fl;
        indices = idx;
    }
    check_table_count(indices.len())?;
    if let Some(m) = repeated_tag(indices.iter().map(|&i| tables[i].tag)) {
        return Err(m);
    }
    let compressed_offset = b.pos as u64;
    let mut end = round4(compressed_offset + u64::from(compressed_length));
    if end > len {
        return Err(WebFontError::Woff2("compressed data overruns file"));
    }
    if meta_offset != 0 {
        if end != meta_offset {
            return Err(WebFontError::Woff2("unexpected metadata offset"));
        }
        end = round4(meta_offset + meta_length);
    }
    if priv_offset != 0 {
        if end != priv_offset {
            return Err(WebFontError::Woff2("unexpected private data offset"));
        }
        end = round4(priv_offset + priv_length);
    }
    if end != round4(len) {
        return Err(WebFontError::Woff2("unexpected data after font"));
    }
    if uncompressed_size == 0 || uncompressed_size > MAX_DECOMPRESSED {
        return Err(WebFontError::Woff2("bad uncompressed size"));
    }
    if uncompressed_size > len * MAX_COMPRESSION_RATIO {
        return Err(WebFontError::Woff2("implausible compression ratio"));
    }
    let src = &data[compressed_offset as usize..(compressed_offset + u64::from(compressed_length)) as usize];
    let mut stream = Vec::with_capacity(uncompressed_size as usize);
    brotli_decompressor::Decompressor::new(src, 4096)
        .take(uncompressed_size + 1)
        .read_to_end(&mut stream)
        .map_err(|_| WebFontError::Woff2("Brotli decompression failed"))?;
    if stream.len() as u64 != uncompressed_size {
        return Err(WebFontError::Woff2("decompressed size mismatch"));
    }
    let font: Vec<&W2Table> = indices.iter().map(|&i| &tables[i]).collect();
    Ok((font_flavor, reconstruct(&font, &stream)?))
}

/// Повтор тега среди таблиц шрифта — отказ до распаковки. В коллекции повтор индекса у шрифта 0
/// отвергает `ReconstructFont` (`woff2_dec.cc`: `font_index == 0 && reused`), вне её повтор тега
/// оставляет в каталоге пустую запись, и шрифт отвергает OTS. Без повторов каждый кусок
/// распакованного потока копируется не больше раза: сумма копий не больше самого потока.
fn repeated_tag(mut tags: impl Iterator<Item = Tag>) -> Option<WebFontError> {
    let mut seen = std::collections::HashSet::new();
    tags.any(|t| !seen.insert(t)).then_some(WebFontError::Directory("duplicate table"))
}

fn slice<'a>(stream: &'a [u8], t: &W2Table) -> &'a [u8] {
    // Длины уже сверены с размером потока при распаковке.
    &stream[t.src_offset as usize..(t.src_offset + t.src_length) as usize]
}

/// Таблицы шрифта из распакованного потока (`ReconstructFont`).
fn reconstruct(font: &[&W2Table], stream: &[u8]) -> Result<Vec<Table<'static>>> {
    let find = |tag: Tag| font.iter().copied().find(|t| t.tag == tag);
    let glyf = find(GLYF);
    let loca = find(LOCA);
    if glyf.is_some() != loca.is_some() || glyf.zip(loca).is_some_and(|(g, l)| g.transformed != l.transformed) {
        return Err(WebFontError::Woff2("glyf and loca must be both present and transformed alike"));
    }
    let mut out = Vec::with_capacity(font.len());
    let mut x_mins: Option<Vec<i16>> = None;
    if let (Some(g), Some(l)) = (glyf, loca)
        && g.transformed
    {
        let r = reconstruct_glyf(slice(stream, g), g.orig_length as usize)?;
        if r.loca.len() as u64 != u64::from(l.orig_length) {
            return Err(WebFontError::Woff2("loca length mismatch"));
        }
        x_mins = Some(r.x_mins);
        out.push(Table { tag: GLYF, data: Cow::Owned(r.glyf) });
        out.push(Table { tag: LOCA, data: Cow::Owned(r.loca) });
    }
    for t in font {
        if t.transformed && (t.tag == GLYF || t.tag == LOCA) {
            continue;
        }
        let src = slice(stream, t);
        let data = if !t.transformed {
            src.to_vec()
        } else if t.tag == HMTX {
            let hhea = find(HHEA).ok_or(WebFontError::Woff2("hmtx transform needs hhea"))?;
            let num_hmetrics = be16(slice(stream, hhea), 34).ok_or(WebFontError::Woff2("bad hhea"))?;
            let mins = match &x_mins {
                Some(m) => m.clone(),
                None => x_mins_from_glyf(font, stream)?,
            };
            let hmtx = reconstruct_hmtx(src, num_hmetrics, &mins)?;
            if hmtx.len() as u64 > u64::from(t.orig_length) {
                return Err(WebFontError::Woff2("hmtx larger than declared origLength"));
            }
            hmtx
        } else {
            return Err(WebFontError::Woff2("unknown table transform"));
        };
        out.push(Table { tag: t.tag, data: Cow::Owned(data) });
    }
    check_output_size(out.iter().map(|t| t.data.len() as u64))?;
    Ok(out)
}

/// Предел sfnt, собранного из WOFF2 (заголовок, каталог, таблицы с выравниванием 4):
/// `totalSfntSize` может быть занижен, поэтому считается настоящий размер.
fn check_output_size(lengths: impl Iterator<Item = u64>) -> Result<()> {
    let total: u64 = 12 + lengths.map(|n| 16 + round4(n)).sum::<u64>();
    if total > MAX_DECOMPRESSED {
        return Err(WebFontError::Woff2("output too large"));
    }
    Ok(())
}

/// xMin глифов из непреобразованных glyf/loca (для преобразованного hmtx), как `get_x_mins`
/// FreeType; пустой глиф — 0.
fn x_mins_from_glyf(font: &[&W2Table], stream: &[u8]) -> Result<Vec<i16>> {
    let find = |tag: Tag| font.iter().copied().find(|t| t.tag == tag).map(|t| slice(stream, t));
    let bad = WebFontError::Woff2("hmtx transform needs glyf");
    let (glyf, loca) = (find(GLYF).ok_or(bad.clone())?, find(LOCA).ok_or(bad.clone())?);
    let num_glyphs = be16(find(MAXP).ok_or(bad.clone())?, 4).ok_or(bad.clone())?;
    let long = be16(find(HEAD).ok_or(bad.clone())?, 50).ok_or(bad.clone())? != 0;
    let off = |i: usize| -> Option<usize> {
        if long { be32(loca, 4 * i).map(|x| x as usize) } else { be16(loca, 2 * i).map(|x| usize::from(x) * 2) }
    };
    (0..usize::from(num_glyphs))
        .map(|i| {
            let (a, z) = (off(i).ok_or(bad.clone())?, off(i + 1).ok_or(bad.clone())?);
            if z <= a {
                return Ok(0);
            }
            be16(glyf, a + 2).map(|x| x as i16).ok_or(bad.clone())
        })
        .collect()
}

struct Glyf {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    x_mins: Vec<i16>,
}

const ARG_1_AND_2_ARE_WORDS: u16 = 1 << 0;
const WE_HAVE_A_SCALE: u16 = 1 << 3;
const MORE_COMPONENTS: u16 = 1 << 5;
const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 1 << 6;
const WE_HAVE_A_TWO_BY_TWO: u16 = 1 << 7;
const WE_HAVE_INSTRUCTIONS: u16 = 1 << 8;
const OVERLAP_SIMPLE: u8 = 1 << 6;

/// Обратное преобразование glyf (WOFF2, разд. 5.1–5.2): потоки контуров, точек, флагов,
/// триплетов, составных, рамок и инструкций -> glyf и loca.
///
/// `limit` — заявленный `origLength` таблицы glyf: восстановленная таблица больше него — отказ
/// (`ComputeWOFF2FinalSize`/`WriteBuffer` в woff2_dec.cc пишут в буфер заявленного размера;
/// исходников woff2 в refs нет — по разд. 5 спецификации WOFF2 и коду из памяти).
fn reconstruct_glyf(src: &[u8], limit: usize) -> Result<Glyf> {
    let mut h = Buf::new(src);
    h.u16()?; // reserved
    let option_flags = h.u16()?;
    let num_glyphs = usize::from(h.u16()?);
    let index_format = h.u16()?;
    let mut sizes = [0u64; 7];
    for s in &mut sizes {
        *s = u64::from(h.u32()?);
    }
    let mut at = h.pos as u64;
    let mut streams: Vec<Buf<'_>> = Vec::with_capacity(7);
    for s in sizes {
        let end = at + s;
        if end > src.len() as u64 {
            return Err(WebFontError::Woff2("glyf substream overruns table"));
        }
        streams.push(Buf::new(&src[at as usize..end as usize]));
        at = end;
    }
    let overlap: Option<&[u8]> = if option_flags & 1 != 0 {
        let n = num_glyphs.div_ceil(8);
        let end = at + n as u64;
        Some(src.get(at as usize..end as usize).ok_or(WebFontError::Woff2("overlap bitmap truncated"))?)
    } else {
        None
    };
    let [mut n_contours, mut n_points, mut flags, mut glyphs, mut composite, mut bbox, mut instructions] =
        <[Buf<'_>; 7]>::try_from(streams).map_err(|_| TRUNC)?;
    let bitmap_len = num_glyphs.div_ceil(32) * 4;
    let bbox_bitmap = bbox.bytes(bitmap_len).map_err(|_| WebFontError::Woff2("bbox bitmap truncated"))?;

    let mut glyf = Vec::new();
    let mut offsets = Vec::with_capacity(num_glyphs + 1);
    let mut x_mins = Vec::with_capacity(num_glyphs);
    let mut points: Vec<(i32, i32, bool)> = Vec::new();
    for i in 0..num_glyphs {
        if glyf.len() > limit {
            return Err(WebFontError::Woff2("glyf larger than declared origLength"));
        }
        offsets.push(glyf.len());
        let has_bbox = bbox_bitmap[i >> 3] & (0x80 >> (i & 7)) != 0;
        let contours = n_contours.i16()?;
        if contours == 0 {
            if has_bbox {
                return Err(WebFontError::Woff2("empty glyph with bbox"));
            }
            x_mins.push(0);
            continue;
        }
        if contours == -1 {
            if !has_bbox {
                return Err(WebFontError::Woff2("composite glyph without bbox"));
            }
            let start = composite.pos;
            let mut have_instructions = false;
            loop {
                let fl = composite.u16()?;
                have_instructions |= fl & WE_HAVE_INSTRUCTIONS != 0;
                let mut n = 2 + if fl & ARG_1_AND_2_ARE_WORDS != 0 { 4 } else { 2 };
                if fl & WE_HAVE_A_SCALE != 0 {
                    n += 2;
                } else if fl & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
                    n += 4;
                } else if fl & WE_HAVE_A_TWO_BY_TWO != 0 {
                    n += 8;
                }
                composite.bytes(n)?;
                if fl & MORE_COMPONENTS == 0 {
                    break;
                }
            }
            let comp = &composite.d[start..composite.pos];
            let rect = bbox.bytes(8)?;
            x_mins.push(i16::from_be_bytes([rect[0], rect[1]]));
            glyf.extend_from_slice(&(-1i16).to_be_bytes());
            glyf.extend_from_slice(rect);
            glyf.extend_from_slice(comp);
            if have_instructions {
                let n = glyphs.u255()?;
                glyf.extend_from_slice(&n.to_be_bytes());
                glyf.extend_from_slice(instructions.bytes(usize::from(n))?);
            }
        } else if contours > 0 {
            // Как `woff2_dec`: последняя точка контура -1 + сумма, не больше 0xFFFF; запись в
            // u16 (у пустых первых контуров -1 становится 0xFFFF, дальше это ловит разбор glyf).
            let mut end_pts = Vec::with_capacity(contours as usize);
            let mut end: i32 = -1;
            for _ in 0..contours {
                end += i32::from(n_points.u255()?);
                if end > 0xFFFF {
                    return Err(WebFontError::Woff2("bad point count"));
                }
                end_pts.push(end as u16);
            }
            let total = (end + 1) as usize;
            let fl = flags.bytes(total)?;
            points.clear();
            let (mut x, mut y) = (0i32, 0i32);
            for &f in fl {
                let on_curve = f >> 7 == 0;
                let f = f & 0x7F;
                let n = match f {
                    0..84 => 1,
                    84..120 => 2,
                    120..124 => 3,
                    _ => 4,
                };
                let d = glyphs.bytes(n)?;
                let sign = |flag: u8, base: i32| if flag & 1 != 0 { base } else { -base };
                let (dx, dy) = match f {
                    0..10 => (0, sign(f, (i32::from(f & 14) << 7) + i32::from(d[0]))),
                    10..20 => (sign(f, (i32::from((f - 10) & 14) << 7) + i32::from(d[0])), 0),
                    20..84 => {
                        let (b0, b1) = (i32::from(f - 20), i32::from(d[0]));
                        (sign(f, 1 + (b0 & 0x30) + (b1 >> 4)), sign(f >> 1, 1 + ((b0 & 0x0C) << 2) + (b1 & 0x0F)))
                    }
                    84..120 => {
                        let b0 = i32::from(f - 84);
                        (
                            sign(f, 1 + ((b0 / 12) << 8) + i32::from(d[0])),
                            sign(f >> 1, 1 + (((b0 % 12) >> 2) << 8) + i32::from(d[1])),
                        )
                    }
                    120..124 => {
                        let b2 = i32::from(d[1]);
                        (sign(f, (i32::from(d[0]) << 4) + (b2 >> 4)), sign(f >> 1, ((b2 & 0x0F) << 8) + i32::from(d[2])))
                    }
                    _ => (
                        sign(f, (i32::from(d[0]) << 8) + i32::from(d[1])),
                        sign(f >> 1, (i32::from(d[2]) << 8) + i32::from(d[3])),
                    ),
                };
                x = x.checked_add(dx).ok_or(WebFontError::Woff2("coordinate overflow"))?;
                y = y.checked_add(dy).ok_or(WebFontError::Woff2("coordinate overflow"))?;
                points.push((x, y, on_curve));
            }
            let instruction_len = glyphs.u255()?;
            let rect: [i16; 4] = if has_bbox {
                let r = bbox.bytes(8)?;
                [0, 2, 4, 6].map(|k| i16::from_be_bytes([r[k], r[k + 1]]))
            } else {
                let fold = |f: fn(i32, i32) -> i32, k: fn(&(i32, i32, bool)) -> i32| {
                    points.iter().map(k).reduce(f).unwrap_or(0) as i16
                };
                [
                    fold(i32::min, |p| p.0),
                    fold(i32::min, |p| p.1),
                    fold(i32::max, |p| p.0),
                    fold(i32::max, |p| p.1),
                ]
            };
            x_mins.push(rect[0]);
            glyf.extend_from_slice(&contours.to_be_bytes());
            for v in rect {
                glyf.extend_from_slice(&v.to_be_bytes());
            }
            for e in end_pts {
                glyf.extend_from_slice(&e.to_be_bytes());
            }
            glyf.extend_from_slice(&instruction_len.to_be_bytes());
            glyf.extend_from_slice(instructions.bytes(usize::from(instruction_len))?);
            let has_overlap = overlap.is_some_and(|o| o[i >> 3] & (0x80 >> (i & 7)) != 0);
            store_points(&points, has_overlap, &mut glyf);
        } else {
            return Err(WebFontError::Woff2("bad contour count"));
        }
        // Глиф выравнивается до 4 байт.
        glyf.resize(glyf.len().div_ceil(4) * 4, 0);
    }
    offsets.push(glyf.len());
    let mut loca = Vec::with_capacity(offsets.len() * 4);
    for o in offsets {
        if index_format == 0 {
            let half = u16::try_from(o / 2).map_err(|_| WebFontError::Woff2("glyf too large for short loca"))?;
            loca.extend_from_slice(&half.to_be_bytes());
        } else {
            loca.extend_from_slice(&(o as u32).to_be_bytes());
        }
    }
    if glyf.len() > limit {
        return Err(WebFontError::Woff2("glyf larger than declared origLength"));
    }
    Ok(Glyf { glyf, loca, x_mins })
}

/// Точки простого глифа в формате glyf: флаги с повтором, затем x и y (`StorePoints`).
fn store_points(points: &[(i32, i32, bool)], has_overlap: bool, out: &mut Vec<u8>) {
    let mut flags: Vec<u8> = Vec::with_capacity(points.len());
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let (mut last_x, mut last_y) = (0i32, 0i32);
    let mut last_flag: Option<u8> = None;
    let mut repeat: u8 = 0;
    for (i, &(x, y, on_curve)) in points.iter().enumerate() {
        let mut flag = u8::from(on_curve);
        if i == 0 && has_overlap {
            flag |= OVERLAP_SIMPLE;
        }
        let (dx, dy) = (x - last_x, y - last_y);
        if dx == 0 {
            flag |= 0x10;
        } else if dx > -256 && dx < 256 {
            flag |= 0x02 | if dx > 0 { 0x10 } else { 0 };
            xs.push(dx.unsigned_abs() as u8);
        } else {
            xs.extend_from_slice(&(dx as i16).to_be_bytes());
        }
        if dy == 0 {
            flag |= 0x20;
        } else if dy > -256 && dy < 256 {
            flag |= 0x04 | if dy > 0 { 0x20 } else { 0 };
            ys.push(dy.unsigned_abs() as u8);
        } else {
            ys.extend_from_slice(&(dy as i16).to_be_bytes());
        }
        if last_flag == Some(flag) && repeat != 255 {
            if let Some(f) = flags.last_mut() {
                // Флаг повтора ставится на последний записанный флаг.
                *f |= 0x08;
            }
            repeat += 1;
        } else {
            if repeat != 0 {
                flags.push(repeat);
            }
            flags.push(flag);
            repeat = 0;
        }
        last_flag = Some(flag);
        last_x = x;
        last_y = y;
    }
    if repeat != 0 {
        flags.push(repeat);
    }
    out.extend_from_slice(&flags);
    out.extend_from_slice(&xs);
    out.extend_from_slice(&ys);
}

/// Обратное преобразование hmtx (WOFF2, разд. 5.4): отсутствующие lsb — xMin глифов.
fn reconstruct_hmtx(src: &[u8], num_hmetrics: u16, x_mins: &[i16]) -> Result<Vec<u8>> {
    let mut b = Buf::new(src);
    let flags = b.u8()?;
    let has_proportional = flags & 1 == 0;
    let has_monospace = flags & 2 == 0;
    if flags & 0xFC != 0 || (has_proportional && has_monospace) {
        return Err(WebFontError::Woff2("bad hmtx transform flags"));
    }
    let nh = usize::from(num_hmetrics);
    let ng = x_mins.len();
    if nh == 0 || nh > ng {
        return Err(WebFontError::Woff2("bad numberOfHMetrics"));
    }
    let advances = (0..nh).map(|_| b.u16()).collect::<Result<Vec<_>>>()?;
    let mut lsbs = Vec::with_capacity(ng);
    for (i, &x_min) in x_mins.iter().enumerate() {
        let present = if i < nh { has_proportional } else { has_monospace };
        lsbs.push(if present { b.i16()? } else { x_min });
    }
    let mut out = Vec::with_capacity(4 * nh + 2 * (ng - nh));
    for (i, lsb) in lsbs.iter().enumerate() {
        if let Some(a) = advances.get(i) {
            out.extend_from_slice(&a.to_be_bytes());
        }
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    Ok(out)
}

/// Проверка таблиц (минимум OTS) и сборка sfnt: только сохраняемые таблицы, теги по
/// возрастанию, выравнивание по 4, контрольные суммы таблиц.
fn sanitize(flavor: u32, mut tables: Vec<Table<'_>>) -> Result<Vec<u8>> {
    let get = |tag: &[u8; 4]| tables.iter().find(|t| &t.tag == tag).map(|t| &*t.data);
    for tag in REQUIRED {
        if get(&tag).is_none() {
            return Err(WebFontError::Missing(tag));
        }
    }
    let fail = |tag: &[u8; 4], m: &'static str| WebFontError::Table(*tag, m);
    // head (OTS head.cc).
    let head = get(b"head").unwrap_or_default();
    if head.len() < 54 {
        return Err(fail(b"head", "table too short"));
    }
    if be16(head, 0) != Some(1) || be32(head, 12) != Some(0x5F0F_3CF5) {
        return Err(fail(b"head", "bad version or magic"));
    }
    let upem = be16(head, 18).unwrap_or(0);
    if !(16..=16384).contains(&upem) {
        return Err(fail(b"head", "bad unitsPerEm"));
    }
    let index_format = be16(head, 50).unwrap_or(u16::MAX);
    if index_format > 1 {
        return Err(fail(b"head", "bad indexToLocFormat"));
    }
    // maxp (OTS maxp.cc).
    let maxp = get(b"maxp").unwrap_or_default();
    let num_glyphs = match be32(maxp, 0) {
        Some(0x0000_5000) if maxp.len() >= 6 => be16(maxp, 4).unwrap_or(0),
        Some(0x0001_0000) if maxp.len() >= 32 => be16(maxp, 4).unwrap_or(0),
        _ => return Err(fail(b"maxp", "bad version or length")),
    };
    if num_glyphs == 0 {
        return Err(fail(b"maxp", "numGlyphs is 0"));
    }
    // hhea/hmtx (OTS metrics.cc).
    let hhea = get(b"hhea").unwrap_or_default();
    if hhea.len() < 36 || be16(hhea, 0) != Some(1) {
        return Err(fail(b"hhea", "bad version or length"));
    }
    let num_hmetrics = usize::from(be16(hhea, 34).unwrap_or(0));
    if num_hmetrics == 0 || num_hmetrics > usize::from(num_glyphs) {
        return Err(fail(b"hhea", "bad numberOfHMetrics"));
    }
    let hmtx_len = 4 * num_hmetrics + 2 * (usize::from(num_glyphs) - num_hmetrics);
    if get(b"hmtx").unwrap_or_default().len() < hmtx_len {
        return Err(fail(b"hmtx", "table too short"));
    }
    // cmap: заголовок и записи подтаблиц в пределах таблицы.
    let cmap = get(b"cmap").unwrap_or_default();
    let n_sub = usize::from(be16(cmap, 2).unwrap_or(0));
    if be16(cmap, 0) != Some(0) || n_sub == 0 || cmap.len() < 4 + 8 * n_sub {
        return Err(fail(b"cmap", "bad header"));
    }
    for i in 0..n_sub {
        let off = be32(cmap, 4 + 8 * i + 4).unwrap_or(u32::MAX) as usize;
        if off.checked_add(4).is_none_or(|e| e > cmap.len()) {
            return Err(fail(b"cmap", "subtable offset out of bounds"));
        }
    }
    if get(b"OS/2").unwrap_or_default().len() < 78 {
        return Err(fail(b"OS/2", "table too short"));
    }
    if get(b"post").unwrap_or_default().len() < 32 {
        return Err(fail(b"post", "table too short"));
    }
    if get(b"name").unwrap_or_default().len() < 6 {
        return Err(fail(b"name", "table too short"));
    }
    // Контуры: glyf+loca, иначе CFF/CFF2, иначе растровые CBDT+CBLC (ots.cc); glyf и loca
    // разбираются только вместе.
    if get(b"glyf").is_some() != get(b"loca").is_some() {
        return Err(fail(b"glyf", "glyf and loca must be present together"));
    }
    if let (Some(glyf), Some(loca)) = (get(b"glyf"), get(b"loca")) {
        let n = usize::from(num_glyphs) + 1;
        let off = |i: usize| -> Option<u64> {
            if index_format == 0 { be16(loca, 2 * i).map(|x| u64::from(x) * 2) } else { be32(loca, 4 * i).map(u64::from) }
        };
        let mut last = 0;
        for i in 0..n {
            let o = off(i).ok_or(fail(b"loca", "table too short"))?;
            if o < last {
                return Err(fail(b"loca", "out of order offset"));
            }
            last = o;
        }
        if last > glyf.len() as u64 {
            return Err(fail(b"loca", "offset beyond glyf"));
        }
    } else if get(b"CFF ").is_none() && get(b"CFF2").is_none() && (get(b"CBDT").is_none() || get(b"CBLC").is_none())
    {
        return Err(WebFontError::NoGlyphs);
    }
    if let Some(t) = tables.iter_mut().find(|t| t.tag == COLR)
        && let Some(safe) = blank_oversized_colr_glyphs(&t.data)
    {
        t.data = Cow::Owned(safe);
    }
    let mut kept: Vec<&Table<'_>> = tables.iter().filter(|t| KEPT.contains(&t.tag)).collect();
    kept.sort_by_key(|t| t.tag);
    write_sfnt(flavor, &kept)
}

/// Глубина графа красок: `MAX_RECURSION_DEPTH` read-fonts из Chrome 157 (`limits.rs:17`).
const MAX_COLR_DEPTH: u32 = 64;
/// Предел шагов обхода графа на всю таблицу. Свой: Chrome обходит граф при рисовании глифа, а не
/// всей таблицы сразу. Краска — это не больше трёх шагов на ссылку, а `PaintSolid` — 5 байт, поэтому
/// граф без общих красок в таблице до 53 МиБ укладывается в предел (файл — до 128 МиБ); глифы, до
/// которых обход не дошёл, не рисуются.
const MAX_COLR_STEPS: u32 = 1 << 25;
/// Пометки [`ColrGraph::memo`]: краска не пройдена, на пути от корня, не укладывается в пределы.
const COLR_UNSEEN: u32 = 0;
const COLR_ACTIVE: u32 = 1;
const COLR_OVERSIZED: u32 = 2;

/// COLR версии 1 веб-шрифта рисует FreeType через Skia, где обход красок рекурсивен и
/// ограничен только проверкой циклов: длинная цепочка преобразований переполняет стек, а сходящиеся
/// ветви `PaintComposite` разворачиваются экспоненциально. Chrome рисует через skrifa с пределами
/// узлов и глубины и сверх них глиф без `ClipBox` не рисует. Поэтому корень таких глифов
/// переводится на пустой `PaintColrLayers`, дописанный в конец таблицы. `None` — таких глифов нет,
/// таблица остаётся прежней; пустая таблица — цвета у шрифта нет. Версию выше 1 FreeType не читает, её рисует `colr.rs` со своими
/// пределами.
fn blank_oversized_colr_glyphs(colr: &[u8]) -> Option<Vec<u8>> {
    if be16(colr, 0) != Some(1) {
        return None;
    }
    // Обход — по таблице уже с добавкой: краска, обрезанная концом таблицы, может дочитаться из неё.
    let mut out = colr.to_vec();
    out.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
    let bad = oversized_colr_records(&out, colr.len())?;
    if bad.is_empty() {
        return None;
    }
    let blank = (colr.len() as u32 - be32(colr, 14)?).to_be_bytes();
    for at in bad {
        out[at..at + 4].copy_from_slice(&blank);
    }
    // Записи корней могут перекрывать заголовок, слои и сами краски: правка записи тогда меняет и
    // граф. Настоящих шрифтов с таким перекрытием нет — цвет снимается целиком.
    if oversized_colr_records(&out, colr.len()).is_none_or(|bad| !bad.is_empty()) {
        out.clear();
    }
    Some(out)
}

/// Места `paintOffset` тех записей `BaseGlyphList`, чьи графы не укладываются в пределы; `len` —
/// длина таблицы без добавки. `None` — FreeType отвергает таблицу по заголовку.
fn oversized_colr_records(d: &[u8], len: usize) -> Option<Vec<usize>> {
    let mut graph = ColrGraph::new(d, len, MAX_COLR_STEPS)?;
    let bad: Vec<usize> =
        (0..graph.num_roots).filter(|&i| graph.root_paint(i).is_some_and(|p| !graph.fits(p))).collect();
    Some(bad.into_iter().map(|i| graph.roots + 6 * i + 2).collect())
}

/// Граф красок COLR версии 1 по байтам таблицы: смещение краски — её узел.
struct ColrGraph<'a> {
    d: &'a [u8],
    /// `BaseGlyphList`, её записи `{glyphID u16, paintOffset u32}` и их число.
    list: usize,
    roots: usize,
    num_roots: usize,
    /// `LayerList` и число слоёв.
    layers: usize,
    num_layers: usize,
    /// По смещению краски: `COLR_UNSEEN`, `COLR_ACTIVE`, `COLR_OVERSIZED` или `узлы << 8 | глубина`.
    memo: Vec<u32>,
    steps: u32,
}

/// Очередной потомок краски.
enum ColrChild {
    /// Потомков больше нет.
    End,
    /// Ссылка никуда не ведёт.
    Missing,
    /// Краска, которую Chrome не рисует, а FreeType читает.
    Foreign,
    At(usize),
}

/// Краска в обходе: сумма узлов и наибольшая глубина уже пройденных потомков.
struct ColrFrame {
    at: usize,
    next: usize,
    nodes: u32,
    depth: u32,
}

impl<'a> ColrGraph<'a> {
    fn new(d: &'a [u8], len: usize, steps: u32) -> Option<ColrGraph<'a>> {
        let list = be32(d, 14)? as usize;
        let roots = list.checked_add(4)?;
        let num_roots = be32(d, list)? as usize;
        if num_roots > len.checked_sub(roots)? / 6 {
            return None;
        }
        let layers = be32(d, 18)? as usize;
        let num_layers = if layers == 0 { 0 } else { be32(d, layers).unwrap_or(0) as usize };
        Some(ColrGraph { d, list, roots, num_roots, layers, num_layers, memo: vec![COLR_UNSEEN; d.len()], steps })
    }

    /// Смещение `offset` от `base`, если оно не нулевое и попадает в таблицу.
    fn target(&self, base: usize, offset: Option<u32>) -> Option<usize> {
        let at = base.checked_add(offset.filter(|&o| o != 0)? as usize)?;
        (at < self.d.len()).then_some(at)
    }

    /// Корневая краска записи `i` списка `BaseGlyphList`.
    fn root_paint(&self, i: usize) -> Option<usize> {
        self.target(self.list, be32(self.d, self.roots + 6 * i + 2))
    }

    /// Корневая краска глифа — тем же делением пополам, что `find_base_glyph_v1_record` FreeType
    /// (`ttcolr.c`): на неупорядоченных записях исход зависит от хода поиска.
    fn glyph_paint(&self, glyph: u16) -> Option<usize> {
        let (mut min, mut max) = (0, self.num_roots);
        while min < max {
            let mid = min + (max - min) / 2;
            match be16(self.d, self.roots + 6 * mid)?.cmp(&glyph) {
                std::cmp::Ordering::Less => min = mid + 1,
                std::cmp::Ordering::Greater => max = mid,
                std::cmp::Ordering::Equal => return self.root_paint(mid),
            }
        }
        None
    }

    /// Потомок `i` краски `at` (OpenType COLR, форматы 1–32). Формат 33 — внутренний у FreeType:
    /// в файле он читается как `PaintGlyph` с потомком (`ttcolr.c`, `read_paint`), skrifa его отвергает.
    fn child(&self, at: usize, i: usize) -> ColrChild {
        let paint = |field: usize| {
            let b = self.d.get(at + field..at + field + 3)?;
            self.target(at, Some(u32::from_be_bytes([0, b[0], b[1], b[2]])))
        };
        let found = match (self.d[at], i) {
            // PaintColrLayers.
            (1, _) if i < usize::from(self.d.get(at + 1).copied().unwrap_or(0)) => be32(self.d, at + 2)
                .map(|first| first as usize + i)
                .filter(|&n| n < self.num_layers)
                .and_then(|n| self.target(self.layers, be32(self.d, self.layers + 4 + 4 * n))),
            // PaintGlyph и преобразования.
            (10 | 12..=31, 0) => paint(1),
            // PaintColrGlyph.
            (11, 0) => be16(self.d, at + 1).and_then(|g| self.glyph_paint(g)),
            // PaintComposite: источник и фон.
            (32, 0) => paint(1),
            (32, 1) => paint(5),
            (33, _) => return ColrChild::Foreign,
            _ => return ColrChild::End,
        };
        found.map_or(ColrChild::Missing, ColrChild::At)
    }

    /// Глубина краски с потомками глубины `depth`. Контур с заливкой skrifa рисует одним
    /// вызовом, не углубляясь.
    fn depth_of(&self, at: usize, depth: u32) -> u32 {
        let filled = self.d[at] == 10 && matches!(self.child(at, 0), ColrChild::At(c) if matches!(self.d[c], 2..=9));
        if filled { 1 } else { depth + 1 }
    }

    /// Укладывается ли граф с корнем `root` в пределы узлов и глубины и нет ли в нём цикла.
    /// Стек обхода — явный и не длиннее `MAX_COLR_DEPTH + 1`: ещё одна краска на пути — и граф корня
    /// заведомо глубже предела. Краски этого пути остаются непройденными: от них самих граф мельче.
    fn fits(&mut self, root: usize) -> bool {
        let mut stack = Vec::new();
        if self.memo[root] == COLR_UNSEEN {
            self.memo[root] = COLR_ACTIVE;
            stack.push(ColrFrame { at: root, next: 0, nodes: 1, depth: 0 });
        }
        while let (deep, Some(f)) = (stack.len() > MAX_COLR_DEPTH as usize, stack.last_mut()) {
            let at = f.at;
            let done = match self.steps.checked_sub(1) {
                None => Some(COLR_OVERSIZED),
                Some(left) => {
                    self.steps = left;
                    match self.child(at, f.next) {
                        ColrChild::End => {
                            let depth = self.depth_of(at, f.depth);
                            Some(if depth > MAX_COLR_DEPTH { COLR_OVERSIZED } else { (f.nodes << 8) | depth })
                        }
                        ColrChild::Missing => {
                            f.next += 1;
                            None
                        }
                        ColrChild::Foreign => Some(COLR_OVERSIZED),
                        ColrChild::At(c) => match self.memo[c] {
                            COLR_UNSEEN if deep => {
                                for f in &stack {
                                    self.memo[f.at] = COLR_UNSEEN;
                                }
                                self.memo[root] = COLR_OVERSIZED;
                                return false;
                            }
                            COLR_UNSEEN => {
                                self.memo[c] = COLR_ACTIVE;
                                stack.push(ColrFrame { at: c, next: 0, nodes: 1, depth: 0 });
                                None
                            }
                            // `COLR_ACTIVE` — потомок уже на пути от корня: цикл.
                            COLR_ACTIVE | COLR_OVERSIZED => Some(COLR_OVERSIZED),
                            size => {
                                f.next += 1;
                                f.nodes += size >> 8;
                                f.depth = f.depth.max(size & 0xFF);
                                (f.nodes > crate::colr::MAX_NODES).then_some(COLR_OVERSIZED)
                            }
                        },
                    }
                }
            };
            if let Some(size) = done {
                self.memo[at] = size;
                stack.pop();
            }
        }
        self.memo[root] != COLR_OVERSIZED
    }
}

/// sfnt: заголовок, каталог (теги по возрастанию), таблицы с выравниванием по 4.
fn write_sfnt(flavor: u32, tables: &[&Table<'_>]) -> Result<Vec<u8>> {
    let n = tables.len() as u16;
    let entry_selector = 15 - n.leading_zeros() as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let mut out = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    for v in [n, search_range, entry_selector, n * 16 - search_range] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    let mut body = Vec::new();
    for t in tables {
        let sum = t.data.chunks(4).fold(0u32, |acc, c| {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            acc.wrapping_add(u32::from_be_bytes(w))
        });
        out.extend_from_slice(&t.tag);
        out.extend_from_slice(&sum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(t.data.len() as u32).to_be_bytes());
        body.extend_from_slice(&t.data);
        body.resize(body.len().div_ceil(4) * 4, 0);
        offset = 12 + 16 * tables.len() + body.len();
    }
    out.extend_from_slice(&body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base128_and_255uint16() {
        assert_eq!(Buf::new(&[0x3F]).base128(), Ok(63));
        assert_eq!(Buf::new(&[0x81, 0x00]).base128(), Ok(128));
        assert!(Buf::new(&[0x80, 0x01]).base128().is_err());
        assert!(Buf::new(&[0x90, 0x80, 0x80, 0x80, 0x00]).base128().is_err());
        assert!(Buf::new(&[0xFF; 6]).base128().is_err());
        assert_eq!(Buf::new(&[252]).u255(), Ok(252));
        assert_eq!(Buf::new(&[255, 0]).u255(), Ok(253));
        assert_eq!(Buf::new(&[254, 0]).u255(), Ok(506));
        assert_eq!(Buf::new(&[253, 0x12, 0x34]).u255(), Ok(0x1234));
    }

    /// Флаги с повтором и короткие/длинные смещения (`StorePoints`).
    #[test]
    fn store_points_encoding() {
        let mut out = Vec::new();
        store_points(&[(0, 0, true), (10, 0, true), (20, 0, true), (20, 300, false)], true, &mut out);
        // 0: x и y те же + overlap; 1–2: x короткий положительный, y тот же (повтор 1);
        // 3: x тот же, y длинный.
        assert_eq!(out, vec![0x71, 0x33 | 0x08, 1, 0x10, 10, 10, 0x01, 0x2C]);
    }

    fn data(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/data/webfont/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// Таблицы sfnt: тег -> данные.
    fn tables(sfnt: &[u8]) -> Vec<(Tag, &[u8])> {
        let n = usize::from(be16(sfnt, 4).unwrap());
        (0..n)
            .map(|i| {
                let at = 12 + 16 * i;
                let (off, len) = (be32(sfnt, at + 8).unwrap() as usize, be32(sfnt, at + 12).unwrap() as usize);
                (tag_at(sfnt, at).unwrap(), &sfnt[off..off + len])
            })
            .collect()
    }

    /// WOFF без потерь: тот же sfnt, что из TTF. WOFF2 восстанавливает glyf/loca в другой
    /// кодировке точек, остальные таблицы — байт в байт.
    #[test]
    fn woff_and_woff2_restore_ttf_tables() {
        let ttf = decode(&data("KaTeX_Main-Regular.ttf")).unwrap();
        assert_eq!(decode(&data("KaTeX_Main-Regular.woff")).unwrap(), ttf);
        let woff2 = decode(&data("KaTeX_Main-Regular.woff2")).unwrap();
        let (a, b) = (tables(&ttf), tables(&woff2));
        assert_eq!(a.iter().map(|t| t.0).collect::<Vec<_>>(), b.iter().map(|t| t.0).collect::<Vec<_>>());
        for ((tag, x), (_, y)) in a.iter().zip(&b) {
            if tag == &HEAD {
                // Кодировщик WOFF2 ставит бит 11 `flags` и пересчитывает `checksumAdjustment`
                // (WOFF2, разд. 5); остальное — как в TTF.
                let mask = |h: &[u8]| {
                    let mut h = h.to_vec();
                    h[8..12].fill(0);
                    h[16] &= !0x08;
                    h
                };
                assert_eq!(mask(x), mask(y), "head");
            } else if tag != &GLYF && tag != &LOCA {
                assert!(x == y, "{}", String::from_utf8_lossy(tag));
            }
        }
        // Выход отсортирован по тегам и содержит только известные OTS таблицы.
        assert!(b.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(b.iter().all(|t| KEPT.contains(&t.0)));
        for name in ["roboto-regular.woff2", "Inter-VF.subset.ttf"] {
            let out = decode(&data(name)).unwrap();
            assert!(tables(&out).iter().any(|t| &t.0 == b"glyf"), "{name}");
        }
    }

    /// WOFF из таблиц TTF (без сжатия) и сжатых `extra`: тег, данные zlib, объявленная длина.
    fn woff_with(extra: &[(Tag, &[u8], u32)]) -> Vec<u8> {
        let ttf = data("KaTeX_Main-Regular.ttf");
        let mut all: Vec<(Tag, &[u8], u32)> = tables(&ttf).iter().map(|&(t, d)| (t, d, d.len() as u32)).collect();
        all.extend_from_slice(extra);
        let (mut dir, mut body) = (Vec::new(), Vec::new());
        let start = 44 + 20 * all.len();
        for (tag, d, orig) in &all {
            dir.extend_from_slice(tag);
            for v in [(start + body.len()) as u32, d.len() as u32, *orig, 0] {
                dir.extend_from_slice(&v.to_be_bytes());
            }
            body.extend_from_slice(d);
            body.resize(body.len().next_multiple_of(4), 0);
        }
        let mut out = vec![0; 44];
        out[..4].copy_from_slice(b"wOFF");
        out[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        out[8..12].copy_from_slice(&((start + body.len()) as u32).to_be_bytes());
        out[12..14].copy_from_slice(&(all.len() as u16).to_be_bytes());
        out.extend(dir);
        out.extend(body);
        out
    }

    /// Границы — съёмка CfT 157.0.8103.78: сумма длин сжатых таблиц ровно 128 МиБ принята, на
    /// байт больше — `decompressed sum exceeds output size (128MB)`; несжатые не считаются.
    #[test]
    fn woff_decompressed_limit() {
        use std::io::Write;
        const LIMIT: u32 = 128 << 20;
        // Данные короче объявленного: предел пройден — отказ уже на длине таблицы.
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&[0; 64]).unwrap();
        let short = z.finish().unwrap();
        let mismatch = Err(WebFontError::Woff("decompressed table length mismatch"));
        assert_eq!(decode(&woff_with(&[(*b"ZZZA", &short, LIMIT)])), mismatch);
        assert_eq!(decode(&woff_with(&[(*b"ZZZA", &short, LIMIT + 1)])), Err(WebFontError::TooLarge));
        // Сумма, а не каждая таблица отдельно; длины без выравнивания.
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&vec![0; (31 << 20) + 1]).unwrap();
        let big = z.finish().unwrap();
        let first = (*b"ZZZA", &big[..], (31 << 20) + 1);
        let rest = LIMIT - first.2;
        assert_eq!(decode(&woff_with(&[first, (*b"ZZZB", &short, rest)])), mismatch);
        assert_eq!(decode(&woff_with(&[first, (*b"ZZZB", &short, rest + 1)])), Err(WebFontError::TooLarge));
        // Больше прежних 30 МиБ — шрифт годен.
        let ttf = decode(&data("KaTeX_Main-Regular.ttf")).unwrap();
        assert_eq!(decode(&woff_with(&[first])).unwrap(), ttf);
    }

    /// `totalSfntSize` — та же съёмка: 128 МиБ принято, на байт больше — отказ.
    #[test]
    fn woff2_declared_size_limit() {
        let mut f = data("KaTeX_Main-Regular.woff2");
        f[16..20].copy_from_slice(&(128u32 << 20).to_be_bytes());
        assert!(decode(&f).is_ok());
        f[16..20].copy_from_slice(&((128u32 << 20) + 1).to_be_bytes());
        assert_eq!(decode(&f), Err(WebFontError::TooLarge));
    }

    /// Настоящий размер выхода WOFF2 при заниженном `totalSfntSize` — та же съёмка: ровно 128 МиБ
    /// принято, на 4 байта больше — отказ.
    #[test]
    fn woff2_output_size_limit() {
        const TABLE: u64 = (128 << 20) - 12 - 2 * 16 - 8;
        assert_eq!(check_output_size([5, TABLE].into_iter()), Ok(()));
        assert!(check_output_size([5, TABLE + 1].into_iter()).is_err());
    }

    /// Степень сжатия — та же съёмка: поток 20 000 000 байт в файле 200 000 принят (сжатых данных
    /// 37 169, 538 : 1), в файле 199 996 — отказ. Здесь поток пуст, и принятая степень видна
    /// по следующей ошибке — длине потока.
    #[test]
    fn woff2_compression_ratio_uses_file_length() {
        let file = |len: usize| {
            let mut f = vec![0u8; len];
            f[..4].copy_from_slice(b"wOF2");
            f[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
            f[8..12].copy_from_slice(&(len as u32).to_be_bytes());
            f[12..14].copy_from_slice(&1u16.to_be_bytes());
            f[16..20].copy_from_slice(&20_000_028u32.to_be_bytes());
            f[20..24].copy_from_slice(&1u32.to_be_bytes());
            // Каталог: `ZZZA`, 20 000 000 в UIntBase128; сжатые данные; private до конца файла.
            f[48..57].copy_from_slice(&[0x3F, b'Z', b'Z', b'Z', b'A', 0x89, 0xC4, 0xDA, 0x00]);
            f[57] = 0x06; // пустой поток Brotli
            f[40..44].copy_from_slice(&60u32.to_be_bytes());
            f[44..48].copy_from_slice(&(len as u32 - 60).to_be_bytes());
            f
        };
        assert_eq!(decode(&file(200_000)), Err(WebFontError::Woff2("decompressed size mismatch")));
        assert_eq!(decode(&file(199_996)), Err(WebFontError::Woff2("implausible compression ratio")));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(decode(&[]), Err(WebFontError::Empty));
        assert_eq!(decode(b"abcdefgh"), Err(WebFontError::BadVersion));
        assert!(matches!(decode(b"wOFF\0\x01\0\0"), Err(WebFontError::Woff(_))));
        assert!(matches!(decode(b"wOF2\0\x01\0\0"), Err(WebFontError::Woff2(_))));
    }

    /// COLR версии 1: корни глифов 1, 2, … — смещения в `paints`, слои — тоже.
    fn colr_v1(roots: &[usize], layers: &[usize], paints: &[u8]) -> Vec<u8> {
        let list = 34;
        let layer_list = list + 4 + 6 * roots.len();
        let first = layer_list + 4 + 4 * layers.len();
        let mut t = vec![0u8; list];
        t[1] = 1;
        t[14..18].copy_from_slice(&(list as u32).to_be_bytes());
        t[18..22].copy_from_slice(&(layer_list as u32).to_be_bytes());
        t.extend((roots.len() as u32).to_be_bytes());
        for (i, r) in roots.iter().enumerate() {
            t.extend((i as u16 + 1).to_be_bytes());
            t.extend(((first + r - list) as u32).to_be_bytes());
        }
        t.extend((layers.len() as u32).to_be_bytes());
        for l in layers {
            t.extend(((first + l - layer_list) as u32).to_be_bytes());
        }
        t.extend(paints);
        t
    }

    /// Какие глифы (1, 2, …) остались при своих красках: корень заглушенного — за концом входа.
    fn kept_roots(table: &[u8]) -> Vec<bool> {
        let n = be32(table, 34).unwrap() as usize;
        let Some(out) = blank_oversized_colr_glyphs(table) else { return vec![true; n] };
        assert_eq!(out[table.len()..], [1, 0, 0, 0, 0, 0]);
        let root = |t: &[u8], i: usize| be32(t, 38 + 6 * i + 2).unwrap() as usize;
        (0..n)
            .map(|i| {
                let kept = root(&out, i) == root(table, i);
                assert!(kept || root(&out, i) + 34 == table.len());
                kept
            })
            .collect()
    }

    const SOLID: [u8; 5] = [2, 0, 0, 0x40, 0];
    /// `PaintTranslate` и `PaintComposite`, чей потомок (обе ветви) — следующая краска.
    const TRANSLATE: [u8; 8] = [14, 0, 0, 8, 0, 0, 0, 0];
    const COMPOSITE: [u8; 8] = [32, 0, 0, 8, 3, 0, 0, 8];

    #[test]
    fn colr_guard_limits_nodes() {
        // 13 уровней PaintComposite и заливка — 16383 узла, каждый PaintTranslate — ещё один.
        let mut paints = TRANSLATE.repeat(2);
        paints.extend(COMPOSITE.repeat(13));
        paints.extend(SOLID);
        assert_eq!(kept_roots(&colr_v1(&[0, 8, 16], &[], &paints)), [false, true, true]);
    }

    #[test]
    fn colr_guard_limits_depth() {
        let mut paints = TRANSLATE.repeat(64);
        paints.extend(SOLID);
        assert_eq!(kept_roots(&colr_v1(&[0, 8], &[], &paints)), [false, true], "глубина 65 и 64");
        // PaintGlyph с заливкой — один уровень.
        let mut paints = TRANSLATE.repeat(64);
        paints.extend([10, 0, 0, 6, 0, 1]);
        paints.extend(SOLID);
        assert_eq!(kept_roots(&colr_v1(&[0, 8], &[], &paints)), [false, true], "заливка контура");
        // Цепочка длиннее любого стека вызовов.
        let mut paints = TRANSLATE.repeat(200_000);
        paints.extend(SOLID);
        let table = colr_v1(&[0, 8 * 199_999], &[], &paints);
        assert_eq!(kept_roots(&table), [false, true]);
        // Обход бросает её у предела, а не на дне.
        let mut graph = ColrGraph::new(&table, table.len(), MAX_COLR_STEPS).unwrap();
        assert!(!graph.fits(graph.root_paint(0).unwrap()));
        assert!(MAX_COLR_STEPS - graph.steps <= 2 * MAX_COLR_DEPTH, "{}", MAX_COLR_STEPS - graph.steps);
        // Краски брошенного пути годны как корни.
        let mut paints = TRANSLATE.repeat(100);
        paints.extend(SOLID);
        assert_eq!(kept_roots(&colr_v1(&[0, 8 * 50], &[], &paints)), [false, true], "глубина 101 и 51");
    }

    /// Краска 33 — внутренняя у FreeType: он читает её как `PaintGlyph` и идёт в потомка, Chrome глиф
    /// с ней не рисует. Соседний глиф остаётся.
    #[test]
    fn colr_guard_rejects_freetype_only_paint() {
        const GLYPH2: [u8; 7] = [33, 0, 0, 7, 0, 0, 1];
        let mut paints = TRANSLATE.to_vec();
        paints.extend(GLYPH2.repeat(200_000));
        let solid = paints.len();
        paints.extend(SOLID);
        let last = solid - GLYPH2.len();
        assert_eq!(kept_roots(&colr_v1(&[0, 8, last, solid], &[], &paints)), [false, false, false, true]);
    }

    #[test]
    fn colr_guard_finds_cycles_and_layers() {
        // Глиф 1 -> PaintColrGlyph 2 -> PaintColrGlyph 1; глиф 3 — PaintColrGlyph 4, глиф 4 — слои
        // 0 и 1 (заливки); глиф 5 — слой 2, то есть он сам.
        let mut paints = vec![11u8, 0, 2, 11, 0, 1, 11, 0, 4];
        paints.extend([1, 2, 0, 0, 0, 0]);
        paints.extend([1, 1, 0, 0, 0, 2]);
        paints.extend(SOLID);
        let table = colr_v1(&[0, 3, 6, 9, 15], &[21, 21, 15], &paints);
        assert_eq!(kept_roots(&table), [false, false, true, true, false]);
    }

    /// Таблица без плохих глифов и таблицы версий 0 и 2 не меняются; обрезанная не роняет разбор.
    #[test]
    fn colr_guard_leaves_ordinary_tables_alone() {
        let mut paints = COMPOSITE.repeat(3);
        paints.extend(SOLID);
        let table = colr_v1(&[0], &[], &paints);
        assert_eq!(blank_oversized_colr_glyphs(&table), None);
        let mut cyclic = colr_v1(&[0], &[], &[11, 0, 1]);
        assert!(blank_oversized_colr_glyphs(&cyclic).is_some());
        for version in [0, 2] {
            cyclic[1] = version;
            assert_eq!(blank_oversized_colr_glyphs(&cyclic), None);
        }
        for n in 0..table.len() {
            blank_oversized_colr_glyphs(&table[..n]);
        }
    }

    /// Запись глифа 0x0101 ведёт внутрь смещения глифа 1: после правки цикла глифа 1 там
    /// оказывается `PaintColrGlyph` 0x0101, то есть новый цикл. Цвет снимается целиком.
    #[test]
    fn colr_guard_survives_overlapping_records() {
        let mut table = vec![0u8; 34];
        (table[1], table[17]) = (1, 34);
        table.extend([0, 0, 0, 2, 0, 1, 0, 0, 0, 16, 1, 1, 0, 0, 0, 8]);
        table.extend([11, 0, 1]);
        // Новое смещение глифа 1 — 0x0B01.
        table.resize(34 + 0x0B01, 0);
        assert_eq!(blank_oversized_colr_glyphs(&table), Some(Vec::new()));
    }

    /// Шаги обхода кончились — глифы, до которых он не дошёл, не рисуются.
    #[test]
    fn colr_guard_steps_run_out() {
        let table = colr_v1(&[0, 5], &[], &[SOLID, SOLID].concat());
        let mut graph = ColrGraph::new(&table, table.len(), 1).unwrap();
        let (a, b) = (graph.root_paint(0).unwrap(), graph.root_paint(1).unwrap());
        assert!(graph.fits(a) && !graph.fits(b));
    }
}
