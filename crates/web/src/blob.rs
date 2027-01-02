//! `Blob` и `File` (File API §3–4): неизменяемые байты. Срезы делят буфер
//! (`Arc`), без копирования. `File` — тот же тип реализации с именем и временем
//! изменения (`D::Blob = D::File`, как у `Node` в `untra-dom`).
//! `endings: "native"` — по ОС профиля (`Environment::os_family`). Файл, выбранный пользователем, остаётся на
//! диске ([`Blob::from_disk`]): читается при каждом обращении к содержимому, чтение может сорваться.

use crate::streams::{OsFamily, ReadableStream, decode_utf8, stream_from_bytes, stream_from_content};
use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use untra_bindings::{
    ArrayBufferOrArrayBufferViewOrBlobOrString, BlobMethods, BlobPropertyBag, DomTypes, EndingType, FileMethods, FilePropertyBag,
};
use std::time::Duration;
use untra_js::event_loop::{TaskSource, post_delayed_task};
use untra_js::{
    BufferKind, Error, Fallible, Gc, JsBuffer, JsObject, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise,
    Wrappable, WrapperSlot, attach_to_clone, clone_attachment,
};

/// Неизменяемые байты: общий буфер и окно в нём.
#[derive(Clone)]
struct Bytes {
    buf: Arc<[u8]>,
    start: usize,
    len: usize,
}

impl Bytes {
    /// Буфер окна: общий, если окно — весь буфер, иначе копия окна.
    fn into_arc(self) -> Arc<[u8]> {
        if self.start == 0 && self.len == self.buf.len() { self.buf } else { Arc::from(self.as_slice()) }
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[self.start..self.start + self.len]
    }
}

/// Чтение `Blob` сорвалось (Blink `FileErrorCode`, `file_reader_loader.cc:183`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobReadError {
    /// Файла нет (`net::ERR_FILE_NOT_FOUND`).
    NotFound,
    NotReadable,
}

impl BlobReadError {
    /// Номер `FileErrorCode` (`file_error.h`).
    pub fn code(self) -> u8 {
        match self {
            BlobReadError::NotFound => 1,
            BlobReadError::NotReadable => 4,
        }
    }

    /// Имя и текст `DOMException` (Blink `file_error::CreateDOMException`).
    pub fn dom(self) -> (&'static str, &'static str) {
        match self {
            BlobReadError::NotFound => (
                "NotFoundError",
                "A requested file or directory could not be found at the time an operation was processed.",
            ),
            BlobReadError::NotReadable => (
                "NotReadableError",
                "The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.",
            ),
        }
    }
}

impl From<std::io::Error> for BlobReadError {
    fn from(e: std::io::Error) -> BlobReadError {
        match e.kind() {
            std::io::ErrorKind::NotFound => BlobReadError::NotFound,
            _ => BlobReadError::NotReadable,
        }
    }
}

/// Время изменения файла, мкс от эпохи Unix (точность `base::Time`).
fn modified_of(meta: &std::fs::Metadata) -> Option<i64> {
    Some(match meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_micros()).unwrap_or(i64::MAX),
    })
}

/// Открытие на чтение без ожидания: у канала без писателя обычное открытие не возвращается.
#[cfg(unix)]
fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NONBLOCK: i32 = if cfg!(any(target_os = "linux", target_os = "android")) { 0x800 } else { 0x4 };
    std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(path)
}

#[cfg(not(unix))]
fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// Файл на диске; размер и время изменения — на момент первого обращения к ним (Blink
/// `File::CaptureSnapshotIfNeeded`), сорвавшийся снимок не запоминается.
struct DiskFile {
    path: PathBuf,
    /// Время изменения при выборе: с другим файл не читается, спрашивали его размер или нет
    /// (съёмка Chrome 157). Файла при выборе не было — не сверяется.
    chosen: Option<i64>,
    snapshot: OnceLock<(u64, i64)>,
}

impl DiskFile {
    fn new(path: &Path) -> DiskFile {
        let chosen = std::fs::metadata(path).ok().and_then(|m| modified_of(&m));
        DiskFile { path: path.to_path_buf(), chosen, snapshot: OnceLock::new() }
    }

    fn snapshot(&self) -> Option<(u64, i64)> {
        if let Some(s) = self.snapshot.get() {
            return Some(*s);
        }
        let meta = std::fs::metadata(&self.path).ok()?;
        let modified = modified_of(&meta)?;
        Some(*self.snapshot.get_or_init(|| (meta.len(), modified)))
    }

    /// Сколько байт окна читать. Каталог, выбранный обычным полем, — `net::ERR_FILE_NOT_FOUND`, изменённый
    /// файл — `net::ERR_UPLOAD_FILE_CHANGED`, канал — пустой файл (съёмка Chrome 157); устройство — так же, без съёмки.
    fn span(&self, meta: &std::fs::Metadata, start: u64, len: Option<u64>) -> Result<u64, BlobReadError> {
        if meta.is_dir() {
            return Err(BlobReadError::NotFound);
        }
        if self.chosen.is_some_and(|t| modified_of(meta) != Some(t)) {
            return Err(BlobReadError::NotReadable);
        }
        let total = if meta.is_file() { meta.len() } else { 0 };
        let rest = total.checked_sub(start).ok_or(BlobReadError::NotReadable)?;
        let want = len.unwrap_or(rest);
        if want > rest { Err(BlobReadError::NotReadable) } else { Ok(want) }
    }

    /// Сведения о файле и сколько байт окна читать, без открытия: каталог в Windows не открывается, а
    /// открытие устройства может на него подействовать.
    fn check(&self, start: u64, len: Option<u64>) -> Result<(std::fs::Metadata, u64), BlobReadError> {
        let meta = std::fs::metadata(&self.path)?;
        let want = self.span(&meta, start, len)?;
        Ok((meta, want))
    }

    /// Открытое окно файла и его длина; `len` нет — до конца. Файл короче окна — ошибка, не файл — `None`.
    fn open(&self, start: u64, len: Option<u64>) -> Result<Option<(std::fs::File, u64)>, BlobReadError> {
        if !self.check(start, len)?.0.is_file() {
            return Ok(None);
        }
        let mut f = open_file(&self.path)?;
        // Путь могли подменить между проверкой и открытием.
        let want = self.span(&f.metadata()?, start, len)?;
        f.seek(SeekFrom::Start(start))?;
        Ok(Some((f, want)))
    }

    /// Копия для клона: размер и время уже известны — те же, нет — каждая копия узнает их сама (Blink
    /// `File::CreateFromSerialization` со своими `snapshot_size_` и `snapshot_modification_time_`).
    fn fork(&self) -> DiskFile {
        DiskFile { path: self.path.clone(), chosen: self.chosen, snapshot: self.snapshot.clone() }
    }
}

/// Содержимое `Blob`.
#[derive(Clone)]
enum Data {
    Memory(Bytes),
    /// Окно файла на диске; `len` нет — весь остаток, сколько его на момент чтения.
    Disk { file: Arc<DiskFile>, start: u64, len: Option<u64> },
    /// Содержимое не прочиталось, когда его копировали: размер известен, чтение — ошибка.
    Failed { len: u64, error: BlobReadError },
    /// Части по порядку, когда среди них есть файл: файл остаётся ссылкой на диск (Blink
    /// `File::AppendTo`). Вложенных `Parts` нет, размер каждой части известен.
    Parts(Arc<[Data]>),
}

impl Data {
    fn memory(bytes: Vec<u8>) -> Data {
        let len = bytes.len();
        Data::Memory(Bytes { buf: bytes.into(), start: 0, len })
    }

    fn len(&self) -> u64 {
        match self {
            Data::Memory(b) => b.len as u64,
            Data::Disk { file, start, len } => {
                len.unwrap_or_else(|| file.snapshot().map_or(0, |(n, _)| n.saturating_sub(*start)))
            }
            Data::Failed { len, .. } => *len,
            Data::Parts(parts) => parts.iter().map(Data::len).sum(),
        }
    }

    fn read(&self) -> Result<Cow<'_, [u8]>, BlobReadError> {
        if let Data::Memory(b) = self {
            return Ok(Cow::Borrowed(b.as_slice()));
        }
        let mut reader = Reader::new(self.clone());
        let size = usize::try_from(reader.check()?).map_err(|_| BlobReadError::NotReadable)?;
        let mut out = Vec::new();
        // Столько памяти нет — ошибка чтения (Blink `FileReaderAccumulator::DidStartLoading`), а не авария.
        out.try_reserve_exact(size).map_err(|_| BlobReadError::NotReadable)?;
        while !reader.fill(&mut out, usize::MAX)? {}
        Ok(Cow::Owned(out))
    }

    /// Части по порядку.
    fn parts(&self) -> &[Data] {
        match self {
            Data::Parts(parts) => parts,
            one => std::slice::from_ref(one),
        }
    }

    /// Содержимое для клона: у целого файла — свой снимок размера и времени.
    fn fork(&self) -> Data {
        match self {
            Data::Disk { file, start, len: None } => Data::Disk { file: Arc::new(file.fork()), start: *start, len: None },
            d => d.clone(),
        }
    }

    /// Окно `[start, start + span)` внутри размера; пустое на файл не ссылается (Blink
    /// `BlobData::AppendBlob` пропускает части нулевой длины).
    fn window(&self, start: u64, span: u64) -> Data {
        match self {
            _ if span == 0 => Data::memory(Vec::new()),
            Data::Memory(b) => {
                Data::Memory(Bytes { buf: b.buf.clone(), start: b.start + start as usize, len: span as usize })
            }
            Data::Disk { file, start: from, .. } => {
                Data::Disk { file: file.clone(), start: from + start, len: Some(span) }
            }
            Data::Failed { error, .. } => Data::Failed { len: span, error: *error },
            Data::Parts(parts) => {
                let (mut out, mut at, end) = (Vec::new(), 0, start + span);
                for p in parts.iter() {
                    let len = p.len();
                    let (from, to) = (start.max(at), end.min(at + len));
                    if from < to {
                        out.push(p.window(from - at, to - from));
                    }
                    at += len;
                }
                Data::Parts(out.into())
            }
        }
    }
}

/// Чтение содержимого кусками (Chromium `BlobReader`): сначала проверяются все файлы, открывается
/// каждый, когда до него дошла очередь.
pub(crate) struct Reader {
    data: Data,
    /// Следующая часть.
    next: usize,
    checked: bool,
    open: Option<Open>,
}

/// Часть, читаемая сейчас; у файла — сколько байт осталось и целый ли это файл.
enum Open {
    Memory(Bytes),
    File(std::fs::File, u64, bool),
}

impl Reader {
    fn new(data: Data) -> Reader {
        Reader { data, next: 0, checked: false, open: None }
    }

    /// Размер на момент чтения; хоть один файл не читается — ошибка (Chromium `BlobReader::CalculateSize`).
    fn check(&mut self) -> Result<u64, BlobReadError> {
        let mut size = 0;
        for p in self.data.parts() {
            size += match p {
                Data::Disk { file, start, len } => file.check(*start, *len)?.1,
                Data::Failed { error, .. } => return Err(*error),
                p => p.len(),
            };
        }
        self.checked = true;
        Ok(size)
    }

    /// Дописывает в `out` следующие байты, не больше `limit`; `true` — содержимое кончилось.
    pub(crate) fn fill(&mut self, out: &mut Vec<u8>, limit: usize) -> Result<bool, BlobReadError> {
        if !self.checked {
            self.check()?;
        }
        let mut room = limit;
        loop {
            match &mut self.open {
                Some(Open::Memory(b)) => {
                    let n = b.len.min(room);
                    out.extend_from_slice(&b.as_slice()[..n]);
                    (b.start, b.len, room) = (b.start + n, b.len - n, room - n);
                    if b.len > 0 {
                        return Ok(false);
                    }
                }
                Some(Open::File(f, left, whole)) => {
                    let want = (*left).min(room as u64);
                    let n = f.take(want).read_to_end(out)?;
                    room -= n;
                    // Файл укоротили, пока его читали: целый дочитан до нового конца (съёмка Chrome 157), у
                    // окна байт не хватает.
                    *left = if (n as u64) < want {
                        if !*whole {
                            return Err(BlobReadError::NotReadable);
                        }
                        0
                    } else {
                        *left - want
                    };
                    if *left > 0 {
                        return Ok(false);
                    }
                }
                None => {}
            }
            self.open = None;
            let Some(part) = self.data.parts().get(self.next) else { return Ok(true) };
            if room == 0 {
                return Ok(false);
            }
            self.next += 1;
            self.open = match part {
                Data::Disk { file, start, len } => file.open(*start, *len)?.map(|(f, n)| Open::File(f, n, len.is_none())),
                Data::Memory(b) => Some(Open::Memory(b.clone())),
                Data::Failed { error, .. } => return Err(*error),
                Data::Parts(_) => unreachable!("вложенных частей нет"),
            };
        }
    }
}

/// Содержимое `Blob` для хранилища `blob:` URL: файл читается при обращении к URL, а не здесь.
#[derive(Clone)]
pub(crate) struct Content(Data);

impl Content {
    #[cfg(test)]
    pub(crate) fn memory(bytes: Vec<u8>) -> Content {
        Content(Data::memory(bytes))
    }

    /// Размер сейчас; снимка файла не снимает.
    pub(crate) fn len(&self) -> Option<u64> {
        match &self.0 {
            Data::Disk { file, start, len: None } => std::fs::metadata(&file.path).ok()?.len().checked_sub(*start),
            d => Some(d.len()),
        }
    }

    /// Байты окна `[start, start + len)`; без окна — все.
    pub(crate) fn read(&self, window: Option<(u64, u64)>) -> Result<Vec<u8>, BlobReadError> {
        match window {
            Some((start, len)) => self.0.window(start, len).read().map(Cow::into_owned),
            None => self.0.read().map(Cow::into_owned),
        }
    }
}

/// Тело загрузки `blob:` ([`crate::download_body`]): содержимое на момент запроса, читается кусками на любом
/// потоке; файлы с диска открываются при чтении.
pub struct DownloadBody {
    reader: Reader,
    content_type: String,
}

impl std::fmt::Debug for DownloadBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadBody").field("content_type", &self.content_type).finish_non_exhaustive()
    }
}

impl DownloadBody {
    pub(crate) fn new(content: Content, content_type: String) -> DownloadBody {
        DownloadBody { reader: Reader::new(content.0), content_type }
    }

    /// `Content-Type` ответа `blob:`; пустая строка — типа нет.
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// Полный размер сейчас; хоть один файл не читается — ошибка.
    pub fn size(&mut self) -> Result<u64, BlobReadError> {
        self.reader.check()
    }

    /// Дописывает в `out` следующие байты, не больше `limit`; `true` — тело кончилось.
    pub fn fill(&mut self, out: &mut Vec<u8>, limit: usize) -> Result<bool, BlobReadError> {
        self.reader.fill(out, limit)
    }
}

/// Свойства `File` (File API §4.1).
#[derive(Clone)]
struct FileInfo {
    name: String,
    /// Нет — время изменения файла на диске.
    last_modified: Option<i64>,
    /// `webkitRelativePath`.
    relative_path: String,
}

#[derive(Trace)]
pub struct Blob {
    wrapper: WrapperSlot,
    #[no_trace]
    data: Data,
    /// File API «type»: уже нормализован.
    #[no_trace]
    content_type: String,
    #[no_trace]
    file: Option<FileInfo>,
}

impl Wrappable for Blob {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.file.is_some() { "File" } else { "Blob" }
    }
}

/// File API «type»: символы вне U+0020–U+007E — пустая строка, иначе строчные.
pub fn normalize_type(t: &str) -> String {
    if t.chars().any(|c| !('\u{20}'..='\u{7e}').contains(&c)) {
        String::new()
    } else {
        t.to_ascii_lowercase()
    }
}

/// Текущее время, мс от эпохи Unix (системные часы хоста, как `performance.timeOrigin`).
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl Blob {
    fn make<'s>(cx: &mut Scope<'s, '_>, data: Data, content_type: String, file: Option<FileInfo>) -> Gc<'s, Blob> {
        Gc::new(cx, Blob { wrapper: WrapperSlot::new(), data, content_type, file })
    }

    /// Новый `Blob` из байт; `content_type` нормализуется.
    pub fn new<'s>(cx: &mut Scope<'s, '_>, bytes: Vec<u8>, content_type: &str) -> Gc<'s, Blob> {
        Self::make(cx, Data::memory(bytes), normalize_type(content_type), None)
    }

    /// Новый `File`; без времени изменения — текущее время хоста.
    pub fn new_file<'s>(
        cx: &mut Scope<'s, '_>,
        bytes: Vec<u8>,
        content_type: &str,
        name: &str,
        last_modified: Option<i64>,
    ) -> Gc<'s, Blob> {
        let info = FileInfo {
            name: name.to_string(),
            last_modified: Some(last_modified.unwrap_or_else(now_ms)),
            relative_path: String::new(),
        };
        Self::make(cx, Data::memory(bytes), normalize_type(content_type), Some(info))
    }

    /// `File` выбранного пользователем файла (Blink `File::CreateForUserProvidedFile`,
    /// `CreateWithRelativePath`): содержимое остаётся на диске; `relative_path` — `webkitRelativePath`.
    pub fn from_disk<'s>(
        cx: &mut Scope<'s, '_>,
        path: &Path,
        content_type: &str,
        name: &str,
        relative_path: &str,
    ) -> Gc<'s, Blob> {
        let file = Arc::new(DiskFile::new(path));
        let info = FileInfo { name: name.to_string(), last_modified: None, relative_path: relative_path.to_string() };
        Self::make(cx, Data::Disk { file, start: 0, len: None }, content_type.to_string(), Some(info))
    }

    /// Копия `File` (Blink `File::Clone`): новый объект с тем же источником.
    pub fn clone_file<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Blob> {
        Self::make(cx, this.data.clone(), this.content_type.clone(), this.file.clone())
    }

    /// Blink `File::HasSameSource`: один и тот же путь на диске или одно и то же содержимое. Файл,
    /// собранный из другого (`new File([file])`), — иной источник.
    pub fn has_same_source(&self, other: &Blob) -> bool {
        match (&self.data, &other.data) {
            (Data::Disk { file: a, .. }, Data::Disk { file: b, .. }) => a.path == b.path,
            (Data::Parts(a), Data::Parts(b)) => Arc::ptr_eq(a, b),
            (Data::Memory(a), Data::Memory(b)) => Arc::ptr_eq(&a.buf, &b.buf) && a.start == b.start && a.len == b.len,
            _ => false,
        }
    }

    /// File API «slice blob»: окно `[start, end)` тех же байт, без копирования; границы — по
    /// спецификации (отрицательные — от конца, за пределами — к размеру).
    pub fn slice_of<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        start: i64,
        end: i64,
        content_type: &str,
    ) -> Gc<'s, Blob> {
        let size = this.data.len() as i64;
        let rel = |v: i64| if v < 0 { (size + v).max(0) } else { v.min(size) };
        let (s, e) = (rel(start), rel(end));
        let span = (e - s).max(0) as u64;
        Self::make(cx, this.data.window(s as u64, span), normalize_type(content_type), None)
    }

    /// XHR «create an entry» (`FormData`): `File` с теми же байтами. Не `File` — имя
    /// `filename` или `blob`, время изменения — сейчас; `File` с `filename` — новый с
    /// этим именем и прежним временем; `File` без него — он сам.
    pub fn to_file<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, filename: Option<String>) -> Gc<'s, Blob> {
        let info = match (&this.file, filename) {
            (Some(_), None) => return this,
            (Some(f), Some(name)) => FileInfo { name, ..f.clone() },
            (None, name) => FileInfo {
                name: name.unwrap_or_else(|| "blob".into()),
                last_modified: Some(now_ms()),
                relative_path: String::new(),
            },
        };
        Self::make(cx, this.data.clone(), this.content_type.clone(), Some(info))
    }

    /// Содержимое на момент вызова; файла на диске может уже не быть.
    pub fn read(&self) -> Result<Cow<'_, [u8]>, BlobReadError> {
        self.data.read()
    }

    /// Размер (`Blob.size`) без чтения содержимого.
    pub fn byte_len(&self) -> u64 {
        self.data.len()
    }

    /// Размер в теле запроса: у файла на диске целиком Blink его не знает и считает как -1
    /// (`FormDataElement::file_length_`, `BlobDataHandle::size` — `kUnknownSize`).
    pub(crate) fn form_size(&self) -> u64 {
        match self.data {
            Data::Disk { len: None, .. } => u64::MAX,
            _ => self.data.len(),
        }
    }

    /// Поток содержимого, если оно на диске: файл читается по мере чтения потока.
    pub(crate) fn disk_stream<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, ReadableStream>> {
        match &self.data {
            Data::Memory(_) => None,
            d => Some(stream_from_content(cx, Reader::new(d.clone()))),
        }
    }

    /// Содержимое для хранилища `blob:` URL.
    pub(crate) fn content(&self) -> Content {
        Content(self.data.clone())
    }

    /// File API «type».
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// Имя, если это `File`; снимка размера и времени не снимает.
    pub fn file_name(&self) -> Option<&str> {
        self.file.as_ref().map(|f| f.name.as_str())
    }

    /// `webkitRelativePath`; не из каталога — пусто.
    pub(crate) fn relative_path(&self) -> &str {
        self.file.as_ref().map_or("", |f| &f.relative_path)
    }

    /// Имя и время изменения, если это `File`.
    pub fn file_info(&self) -> Option<(&str, i64)> {
        self.file.as_ref().map(|f| (f.name.as_str(), self.modified_ms(f)))
    }

    /// `File.lastModified`: время файла на диске; не узнать — текущее (Blink `File::LastModifiedTime`).
    fn modified_ms(&self, f: &FileInfo) -> i64 {
        f.last_modified.unwrap_or_else(|| match &self.data {
            Data::Disk { file, .. } => file.snapshot().map_or_else(now_ms, |(_, m)| m.div_euclid(1000)),
            _ => now_ms(),
        })
    }

    /// Шаги сериализации (HTML «serializable objects»): тип, сведения о файле, содержимое. Байты из
    /// памяти пишутся как есть, файл с диска — вложением клона: он читается из копии, а не здесь (Blink
    /// `V8ScriptValueSerializer::WriteFile` — номер `BlobDataHandle`). В клон для хранения файл пишется
    /// байтами; не прочитался — размером и видом ошибки.
    pub fn encode(&self) -> Vec<u8> {
        let id = match &self.data {
            Data::Memory(_) => None,
            d => {
                // Blink зовёт `File::size()`: размер и время снимаются, если файл есть.
                d.len();
                attach_to_clone(Arc::new(d.fork()))
            }
        };
        let mut out = Vec::new();
        let put = |out: &mut Vec<u8>, s: &str| {
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        };
        put(&mut out, &self.content_type);
        match &self.file {
            Some(f) => {
                // Время с диска приходит вместе с вложением.
                let on_disk = id.is_some() && f.last_modified.is_none();
                out.push(if on_disk { 2 } else { 1 });
                put(&mut out, &f.name);
                put(&mut out, &f.relative_path);
                if !on_disk {
                    out.extend_from_slice(&self.modified_ms(f).to_le_bytes());
                }
            }
            None => out.push(0),
        }
        if let Some(id) = id {
            out.push(3);
            out.extend_from_slice(&id.to_le_bytes());
            return out;
        }
        match self.read() {
            Ok(b) => {
                out.push(0);
                out.extend_from_slice(&b);
            }
            Err(e) => {
                out.push(if e == BlobReadError::NotFound { 1 } else { 2 });
                out.extend_from_slice(&self.byte_len().to_le_bytes());
            }
        }
        out
    }

    /// Объект из [`Blob::encode`]; `want_file` — ожидается `File`. Номер вложения чужого клона — `None`.
    pub fn decode<'s>(cx: &mut Scope<'s, '_>, data: &[u8], want_file: bool) -> Option<Gc<'s, Blob>> {
        fn take<'a>(d: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, b) = d.split_at_checked(n)?;
            *d = b;
            Some(a)
        }
        fn text(d: &mut &[u8]) -> Option<String> {
            let n = u32::from_le_bytes(take(d, 4)?.try_into().ok()?) as usize;
            String::from_utf8(take(d, n)?.to_vec()).ok()
        }
        let mut d = data;
        let content_type = text(&mut d)?;
        let kind = take(&mut d, 1)?[0];
        if kind > 2 || (kind != 0) != want_file {
            return None;
        }
        let file = if want_file {
            let name = text(&mut d)?;
            let relative_path = text(&mut d)?;
            let last_modified = if kind == 1 { Some(i64::from_le_bytes(take(&mut d, 8)?.try_into().ok()?)) } else { None };
            Some(FileInfo { name, last_modified, relative_path })
        } else {
            None
        };
        let data = match take(&mut d, 1)?[0] {
            3 => clone_attachment(u32::from_le_bytes(d.try_into().ok()?))?.downcast_ref::<Data>()?.fork(),
            _ if kind == 2 => return None,
            0 => Data::memory(d.to_vec()),
            k @ (1 | 2) => Data::Failed {
                len: u64::from_le_bytes(d.try_into().ok()?),
                error: if k == 1 { BlobReadError::NotFound } else { BlobReadError::NotReadable },
            },
            _ => return None,
        };
        Some(Self::make(cx, data, content_type, file))
    }
}

/// Задержка чтения: Chrome 157 читает `Blob` через IPC — промис исполняется после
/// таймера 0 мс и до таймера 1 мс (`./x chrome`).
const READ_LATENCY: Duration = Duration::from_micros(500);

/// Промис, который исполнит задача цикла: Blob читается асинхронно.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
    owner: Member<Blob>,
}

fn read_async<'s>(
    this: Gc<'s, Blob>,
    cx: &mut Scope<'s, '_>,
    value: for<'a> fn(&mut Scope<'a, '_>, &[u8]) -> JsValue<'a>,
) -> Fallible<JsPromise<'s>> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let pending = Gc::new(cx, Pending { promise: TracedPromise::empty(), owner: Member::empty() });
    pending.promise.set(cx, Some(promise));
    pending.owner.set(cx, Some(this));
    let pending = Root::new(pending);
    // Chrome: `TaskType::kFileReading` (blob.cc); в `TaskSource` js-core такого источника нет (чужой крейт),
    // а порядок задач — общий FIFO по времени, так что наблюдаемо разницы нет.
    post_delayed_task(cx, TaskSource::DomManipulation, READ_LATENCY, move |cx| {
        let p = pending.get(cx);
        let owner = p.owner.get(cx).expect("владелец промиса");
        let promise = p.promise.get(cx).expect("промис");
        match owner.read() {
            Ok(bytes) => {
                let v = value(cx, &bytes);
                promise.resolve(cx, v)
            }
            Err(e) => {
                let (name, message) = e.dom();
                let reason = Error::Dom { name, message: message.into() }.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
                promise.reject(cx, reason)
            }
        }
    });
    Ok(promise)
}

fn as_text<'a>(cx: &mut Scope<'a, '_>, bytes: &[u8]) -> JsValue<'a> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    JsValue::string(cx, &String::from_utf8_lossy(bytes))
}

fn as_array_buffer<'a>(cx: &mut Scope<'a, '_>, bytes: &[u8]) -> JsValue<'a> {
    JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes.to_vec()).expect("ArrayBuffer любой длины").into()
}

fn as_uint8_array<'a>(cx: &mut Scope<'a, '_>, bytes: &[u8]) -> JsValue<'a> {
    JsBuffer::new(cx, BufferKind::Uint8, bytes.to_vec()).expect("Uint8Array любой длины").into()
}

/// File API «convert line endings to native line ending»: CRLF, одиночные CR и LF — в перевод строки ОС
/// (Blink `platform/wtf/text/line_ending.cc:210` `NormalizeLineEndingsToNative`).
fn to_native_endings(s: &str, os: OsFamily) -> Vec<u8> {
    let native: &[u8] = if os == OsFamily::Windows { b"\r\n" } else { b"\n" };
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\r' => {
                out.extend_from_slice(native);
                if b.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            }
            b'\n' => out.extend_from_slice(native),
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// Часть `BlobPart` (`(ArrayBuffer or ArrayBufferView or Blob or USVString)`).
type Part<'s, D> = ArrayBufferOrArrayBufferViewOrBlobOrString<'s, D>;

/// File API «process blob parts»: строка — UTF-8 (уже `USVString`), буфер — копия его
/// байт, `Blob` — его байты, а файл на диске — ссылка на его окно. `endings: "native"` — строки
/// приводятся к переводу строки ОС профиля ([`crate::Environment`], каждая часть отдельно; Blink
/// `platform/blob/blob_data.cc:163`): на Windows CRLF, иначе LF.
fn process_parts<'s, D: DomTypes<Blob = Blob>>(
    cx: &mut Scope<'s, '_>,
    parts: Vec<Part<'s, D>>,
    native: bool,
) -> Data {
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let native = native.then(|| crate::fetch::os_family(cx));
    for p in parts {
        match p {
            Part::<D>::String(s) => match native {
                Some(os) => bytes.extend_from_slice(&to_native_endings(&s, os)),
                None => bytes.extend_from_slice(s.as_bytes()),
            },
            Part::<D>::ArrayBuffer(b) | Part::<D>::ArrayBufferView(b) => bytes.extend_from_slice(&b.to_vec(cx)),
            Part::<D>::Blob(b) => match &b.data {
                Data::Memory(m) => bytes.extend_from_slice(m.as_slice()),
                d if d.len() == 0 => {}
                // Размер части — на этот момент: выросший файл длиннее не станет.
                d => {
                    if !bytes.is_empty() {
                        out.push(Data::memory(std::mem::take(&mut bytes)));
                    }
                    match d {
                        Data::Parts(inner) => out.extend(inner.iter().cloned()),
                        d => out.push(d.window(0, d.len())),
                    }
                }
            },
        }
    }
    if out.is_empty() {
        return Data::memory(bytes);
    }
    if !bytes.is_empty() {
        out.push(Data::memory(bytes));
    }
    Data::Parts(out.into())
}

impl<D: DomTypes<Blob = Blob, ReadableStream = ReadableStream>> BlobMethods<D> for Blob {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        blob_parts: Option<Vec<Part<'s, D>>>,
        options: BlobPropertyBag,
    ) -> Fallible<Gc<'s, Self>> {
        let native = options.endings == EndingType::Native;
        let data = process_parts::<D>(cx, blob_parts.unwrap_or_default(), native);
        Ok(Blob::make(cx, data, normalize_type(&options.type_), None))
    }

    /// File API «slice»: границы — `[Clamp] long long` (генератор), окно тех же байт.
    fn slice<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        start: i64,
        end: i64,
        content_type: String,
    ) -> Fallible<Gc<'s, Self>> {
        Ok(Blob::slice_of(this, cx, start, end, &content_type))
    }

    fn size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u64 {
        this.data.len()
    }

    fn type_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.content_type.clone()
    }

    /// File API «stream»: байтовый поток (Blink `BodyStreamBuffer` над `BlobBytesConsumer`).
    fn stream<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, D::ReadableStream> {
        match &this.data {
            Data::Memory(b) => stream_from_bytes(cx, b.clone().into_arc()),
            d => stream_from_content(cx, Reader::new(d.clone())),
        }
    }

    /// Blink `Blob::textStream`: поток `stream()` через декодер UTF-8.
    fn text_stream<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, D::ReadableStream>> {
        let bytes = <Blob as BlobMethods<D>>::stream(this, cx);
        decode_utf8(cx, bytes)
    }

    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        read_async(this, cx, as_text)
    }

    fn array_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        read_async(this, cx, as_array_buffer)
    }

    fn bytes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        read_async(this, cx, as_uint8_array)
    }

    fn serialization_steps<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<u8> {
        this.encode()
    }

    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Blob::decode(cx, data, false)
    }
}

impl<D: DomTypes<Blob = Blob>> FileMethods<D> for Blob {
    /// File API «File constructor»: имя — как дано (Chrome 157 не заменяет `/`), без
    /// `lastModified` — текущее время.
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        file_bits: Vec<Part<'s, D>>,
        file_name: String,
        options: FilePropertyBag,
    ) -> Fallible<Gc<'s, Self>> {
        let native = options.base.endings == EndingType::Native;
        let data = process_parts::<D>(cx, file_bits, native);
        let info = FileInfo {
            name: file_name,
            last_modified: Some(options.last_modified.unwrap_or_else(now_ms)),
            relative_path: String::new(),
        };
        Ok(Blob::make(cx, data, normalize_type(&options.base.type_), Some(info)))
    }

    /// Нестандартный `lastModifiedDate`: новый `Date` при каждом чтении (Chrome 157).
    fn last_modified_date<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
        let ms = this.file_info().map_or(0, |(_, m)| m);
        JsObject::date(cx, ms as f64)
    }

    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.file.as_ref().map(|f| f.name.clone()).unwrap_or_default()
    }

    fn last_modified<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> i64 {
        this.file_info().map_or(0, |(_, m)| m)
    }

    fn webkit_relative_path<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.relative_path().to_string()
    }

    fn serialization_steps<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<u8> {
        this.encode()
    }

    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Blob::decode(cx, data, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LF вне Windows: `new Blob(['a\r\nb\rc\n'], {endings:'native'}).size` у Chrome 157 — 6.
    #[test]
    fn native_endings_per_os() {
        assert_eq!(to_native_endings("a\r\nb\rc\n", OsFamily::Linux), b"a\nb\nc\n");
        assert_eq!(to_native_endings("\r\r\n\n\r", OsFamily::Linux), b"\n\n\n\n");
        assert_eq!(to_native_endings("a\r\nb\rc\n", OsFamily::Windows), b"a\r\nb\r\nc\r\n");
    }

    fn disk(path: &Path) -> Data {
        Data::Disk { file: Arc::new(DiskFile::new(path)), start: 0, len: None }
    }

    fn bytes(d: &Data) -> Result<Vec<u8>, BlobReadError> {
        d.read().map(Cow::into_owned)
    }

    /// Куски не длиннее предела и набираются через границы частей; файл открывается в свою очередь,
    /// а его замена до начала чтения срывает всё сразу.
    #[test]
    fn content_is_read_in_pieces() {
        let dir = std::env::temp_dir().join(format!("untra-blob-pieces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("каталог теста");
        let path = dir.join("f");
        std::fs::write(&path, b"0123456789").expect("файл");
        let parts = Data::Parts([Data::memory(b"ab".to_vec()), disk(&path).window(1, 8), Data::memory(b"yz".to_vec())].into());
        let pieces = |d: &Data| {
            let (mut r, mut out) = (Reader::new(d.clone()), Vec::new());
            loop {
                let mut piece = Vec::new();
                let end = r.fill(&mut piece, 4)?;
                out.push(String::from_utf8(piece).expect("текст"));
                if end {
                    return Ok::<_, BlobReadError>(out);
                }
            }
        };
        assert_eq!(pieces(&parts), Ok(vec!["ab12".into(), "3456".into(), "78yz".into()]));
        assert_eq!(bytes(&parts), Ok(b"ab12345678yz".to_vec()));
        assert_eq!(pieces(&Data::memory(Vec::new())), Ok(vec![String::new()]));
        // Файл укоротили после начала чтения: целый дочитывается до нового конца, окну байт не хватает.
        let (mut r, mut out) = (Reader::new(disk(&path)), Vec::new());
        assert_eq!(r.fill(&mut out, 4), Ok(false));
        std::fs::write(&path, b"012345").expect("файл");
        // Неполный кусок и есть конец.
        assert_eq!(r.fill(&mut out, 4), Ok(true));
        assert_eq!(out, b"012345");
        std::fs::write(&path, b"0123456789").expect("файл");
        let (mut r, mut out) = (Reader::new(disk(&path).window(0, 9)), Vec::new());
        assert_eq!(r.fill(&mut out, 4), Ok(false));
        std::fs::write(&path, b"012345").expect("файл");
        assert_eq!(r.fill(&mut out, 4), Err(BlobReadError::NotReadable));
        std::fs::write(&path, b"0123456789").expect("файл");
        // Выбран до замены: ни одного куска, хотя первая часть в памяти.
        let mut r = Reader::new(parts);
        let mut out = Vec::new();
        assert_eq!(r.fill(&mut out, 4), Err(BlobReadError::NotReadable));
        assert!(out.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Вид файла проверяется до открытия: канал без писателя — пустой файл и не вешает поток.
    #[cfg(unix)]
    #[test]
    fn pipe_is_not_opened() {
        let dir = std::env::temp_dir().join(format!("untra-blob-pipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("каталог теста");
        let path = dir.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&path).status().expect("mkfifo");
        assert!(made.success());
        let (tx, rx) = std::sync::mpsc::channel();
        let (pipe, folder) = (disk(&path), disk(&dir));
        assert_eq!(bytes(&folder), Err(BlobReadError::NotFound));
        std::thread::spawn(move || tx.send(bytes(&pipe)));
        let got = rx.recv_timeout(Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, Ok(Ok(Vec::new())));
    }
}
