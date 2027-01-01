//! Тело для журнала запросов сессии ([`crate::NetJournal`]): накопление кусками в пределах
//! [`BodyLimits`] — в памяти, сверх [`BodyLimits::max_body`] — в файле каталога сессии.

use crate::netlog_journal::{Body, BodyCapture, BodyLimits, Part, Unread};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Готовое тело: что положить в запись, сколько байт хранится и сколько прошло.
#[derive(Clone)]
pub(crate) struct Stored {
    pub(crate) body: Body,
    pub(crate) bytes: u64,
    pub(crate) total: u64,
}

impl Stored {
    pub(crate) const NONE: Stored = Stored { body: Body::None, bytes: 0, total: 0 };
}

impl Body {
    /// Сколько байт хранится.
    pub(crate) fn held(&self) -> u64 {
        match self {
            Body::Mem(b) | Body::Truncated { kept: b, .. } => b.len() as u64,
            Body::File { len, .. } => *len,
            Body::None | Body::Off | Body::Unread(_) => 0,
        }
    }

    /// Снимает файл вытесненного тела.
    pub(crate) fn remove_file(&self) {
        if let Body::File { path, .. } = self {
            let _ = std::fs::remove_file(path);
        }
    }
}

enum Store {
    /// Сбор выключен: только счёт.
    Off,
    Mem(Vec<u8>),
    File(File, PathBuf),
    /// Сверх предела: начало тела.
    Head(Vec<u8>),
    Lost(String),
}

/// Накопитель одного тела. При выключенном сборе ничего не копирует.
pub(crate) struct Collector {
    limits: BodyLimits,
    store: Store,
    total: u64,
    /// Часть записи — в имени файла.
    part: Part,
}

impl Collector {
    pub(crate) fn new(capture: BodyCapture, part: Part) -> Collector {
        let (limits, store) = match capture {
            BodyCapture::Off => (BodyLimits::default(), Store::Off),
            BodyCapture::On(l) => (l, Store::Mem(Vec::new())),
        };
        Collector { limits, store, total: 0, part }
    }

    /// Тело, известное целиком.
    pub(crate) fn whole(capture: &BodyCapture, id: u64, part: Part, bytes: &[u8]) -> Stored {
        let mut c = Collector::new(capture.clone(), part);
        c.push(id, bytes);
        c.finish()
    }

    pub(crate) fn push(&mut self, id: u64, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        match &mut self.store {
            Store::Off | Store::Lost(_) | Store::Head(_) => {}
            Store::Mem(kept) if self.total <= self.limits.max_body => kept.extend_from_slice(bytes),
            Store::Mem(kept) => {
                let spilled = self.limits.spill_dir.as_deref().filter(|_| self.total <= self.limits.max_session).map(|dir| {
                    let (mut file, path) = create(dir, id, self.part)?;
                    file.write_all(kept).and_then(|()| file.write_all(bytes)).map_err(|e| {
                        let _ = std::fs::remove_file(&path);
                        format!("{}: {e}", path.display())
                    })?;
                    Ok::<_, String>((file, path))
                });
                self.store = match spilled {
                    Some(Ok((file, path))) => Store::File(file, path),
                    Some(Err(e)) => Store::Lost(e),
                    None => {
                        let room = usize::try_from(self.limits.max_body).unwrap_or(usize::MAX) - kept.len();
                        kept.extend_from_slice(&bytes[..room.min(bytes.len())]);
                        Store::Head(std::mem::take(kept))
                    }
                };
            }
            Store::File(file, path) => {
                let next = if self.total > self.limits.max_session {
                    // Одно тело больше всей сессии: остаётся начало.
                    let mut head = Vec::new();
                    match File::open(&*path).and_then(|f| f.take(self.limits.max_body).read_to_end(&mut head)) {
                        Ok(_) => Store::Head(head),
                        Err(e) => Store::Lost(format!("{}: {e}", path.display())),
                    }
                } else if let Err(e) = file.write_all(bytes) {
                    Store::Lost(format!("{}: {e}", path.display()))
                } else {
                    return;
                };
                let _ = std::fs::remove_file(&*path);
                self.store = next;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn in_memory(&self) -> usize {
        match &self.store {
            Store::Mem(b) | Store::Head(b) => b.len(),
            Store::Off | Store::File(..) | Store::Lost(_) => 0,
        }
    }

    pub(crate) fn finish(mut self) -> Stored {
        let total = self.total;
        if total == 0 {
            return Stored::NONE;
        }
        let (body, bytes) = match std::mem::replace(&mut self.store, Store::Off) {
            Store::Off => (Body::Off, 0),
            Store::Mem(mut b) => {
                b.shrink_to_fit();
                (Body::Mem(Arc::new(b)), total)
            }
            Store::File(_, path) => (Body::File { path, len: total }, total),
            Store::Head(mut kept) => {
                kept.shrink_to_fit();
                let bytes = kept.len() as u64;
                (Body::Truncated { kept: Arc::new(kept), total }, bytes)
            }
            Store::Lost(e) => (Body::Unread(Unread::Spill(e)), 0),
        };
        Stored { body, bytes, total }
    }
}

/// Брошенное недописанным файла не оставляет.
impl Drop for Collector {
    fn drop(&mut self) {
        if let Store::File(_, path) = &self.store {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Новый файл тела, доступный только владельцу. Каталог сессии переживает процесс — занятые имена обходятся.
/// Номер кадра — в имени: путь вытесненного не достаётся следующему кадру записи.
fn create(dir: &Path, id: u64, part: Part) -> Result<(File, PathBuf), String> {
    let mut d = std::fs::DirBuilder::new();
    let mut o = File::options();
    o.write(true).create_new(true);
    d.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        d.mode(0o700);
        o.mode(0o600);
    }
    d.create(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let part = match part {
        Part::Request => "request".into(),
        Part::Response => "response".into(),
        Part::Frame(n) => format!("frame-{n}"),
    };
    let mut n = 0u32;
    loop {
        let path = dir.join(if n == 0 { format!("net-{id}-{part}.body") } else { format!("net-{id}-{part}.{n}.body") });
        match o.open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}
