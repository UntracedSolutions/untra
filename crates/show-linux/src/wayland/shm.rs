//! Картинки в общей памяти: файл без имени, который композитор отображает у себя, а мы только пишем в него.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;

use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{Format, WlShm};

use super::inbox::Inbox;
use crate::scale;
use crate::window::Fail;

/// Одну картинку показывают, вторая ждёт своего кадра, третью можно заполнять.
const MAX: usize = 3;

struct Buffer {
    wl: WlBuffer,
    file: File,
    size: (u32, u32),
    /// Композитор ещё читает: до `release` не трогаем.
    busy: bool,
}

/// Буферы одной поверхности.
pub(super) struct Buffers {
    format: Format,
    list: Vec<Buffer>,
}

impl Buffers {
    pub(super) fn new(format: Format) -> Buffers {
        Buffers { format, list: Vec::new() }
    }

    /// Есть ли куда писать следующую картинку.
    pub(super) fn free(&self) -> bool {
        self.list.len() < MAX || self.list.iter().any(|b| !b.busy)
    }

    pub(super) fn released(&mut self, wl: &WlBuffer) {
        if let Some(buffer) = self.list.iter_mut().find(|b| b.wl == *wl) {
            buffer.busy = false;
        }
    }

    /// Буфер с этой картинкой; с этого вызова занят. `None` — свободных нет или картинка не помещается в протокол.
    pub(super) fn fill(
        &mut self,
        shm: &WlShm,
        qh: &QueueHandle<Inbox>,
        size: (u32, u32),
        bgra: &[u8],
    ) -> Result<Option<WlBuffer>, Fail> {
        if scale::bytes(size) != Some(bgra.len()) || bgra.is_empty() {
            return Ok(None);
        }
        self.list.retain(|b| {
            let keep = b.busy || b.size == size;
            if !keep {
                b.wl.destroy();
            }
            keep
        });
        let at = match self.list.iter().position(|b| !b.busy) {
            Some(at) => at,
            None if self.list.len() == MAX => return Ok(None),
            None => {
                let Some(buffer) = create(shm, qh, self.format, size, bgra.len())? else { return Ok(None) };
                self.list.push(buffer);
                self.list.len() - 1
            }
        };
        let buffer = &mut self.list[at];
        buffer.file.write_all_at(bgra, 0)?;
        buffer.busy = true;
        Ok(Some(buffer.wl.clone()))
    }
}

fn create(
    shm: &WlShm,
    qh: &QueueHandle<Inbox>,
    format: Format,
    size: (u32, u32),
    bytes: usize,
) -> Result<Option<Buffer>, Fail> {
    let side = |v: u32| i32::try_from(v).ok();
    let stride = size.0.checked_mul(4).and_then(side);
    let (Some(w), Some(h), Some(stride), Ok(all)) = (side(size.0), side(size.1), stride, i32::try_from(bytes)) else {
        return Ok(None);
    };
    let file = File::from(memfd_create("untra-show", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?);
    file.set_len(bytes as u64)?;
    // Файл не укоротится: композитору не нужно защищаться от чтения за концом.
    fcntl_add_seals(&file, SealFlags::SHRINK | SealFlags::SEAL)?;
    let pool = shm.create_pool(file.as_fd(), all, qh, ());
    let wl = pool.create_buffer(0, w, h, stride, format, qh, ());
    pool.destroy();
    Ok(Some(Buffer { wl, file, size, busy: false }))
}
