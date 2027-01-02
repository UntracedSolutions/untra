//! Поддельный композитор Wayland: разбирает запросы по проводу, отвечает самым необходимым и запоминает остальное.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Запрос: интерфейс, номер и тело. Файлы, переданные вместе с ним, теряются.
#[derive(Clone, Debug)]
pub(super) struct Request {
    pub interface: String,
    pub object: u32,
    pub opcode: u32,
    pub body: Vec<u8>,
}

impl Request {
    /// Число номер `i` в теле.
    pub(super) fn arg(&self, i: usize) -> i32 {
        i32::from_ne_bytes(self.body[i * 4..][..4].try_into().expect("четыре байта"))
    }
}

#[derive(Default)]
pub(super) struct Seen {
    pub log: Vec<Request>,
    pub gone: bool,
    objects: HashMap<u32, String>,
    /// Ожидающие показа картинки и буферы, присоединённые и ещё не отпущенные.
    callbacks: Vec<u32>,
    buffers: Vec<u32>,
    greeted: bool,
}

impl Seen {
    /// Последний запрос `opcode` к интерфейсу.
    pub(super) fn last(&self, interface: &str, opcode: u32) -> Option<&Request> {
        self.log.iter().rev().find(|r| r.interface == interface && r.opcode == opcode)
    }

    pub(super) fn count(&self, interface: &str, opcode: u32) -> usize {
        self.log.iter().filter(|r| r.interface == interface && r.opcode == opcode).count()
    }
}

#[derive(Clone)]
pub(super) struct Server {
    pub seen: Arc<Mutex<Seen>>,
    /// Не читать запросы.
    pub stuck: Arc<AtomicBool>,
    /// Не показывать картинки и не отпускать буферы.
    pub hold: Arc<AtomicBool>,
    globals: Arc<Vec<(&'static str, u32)>>,
    stream: Arc<UnixStream>,
}

pub(super) const BASIC: [(&str, u32); 5] =
    [("wl_compositor", 6), ("wl_subcompositor", 1), ("wl_shm", 1), ("xdg_wm_base", 6), ("wl_output", 3)];

/// Кто создаётся запросом, номер нового объекта — первый в теле.
fn created(interface: &str, opcode: u32) -> Option<&'static str> {
    Some(match (interface, opcode) {
        ("wl_display", 0) | ("wl_surface", 3) => "wl_callback",
        ("wl_display", 1) => "wl_registry",
        ("wl_compositor", 0) => "wl_surface",
        ("wl_compositor", 1) => "wl_region",
        ("wl_subcompositor", 1) => "wl_subsurface",
        ("wl_shm", 0) => "wl_shm_pool",
        ("wl_shm_pool", 0) => "wl_buffer",
        ("wl_seat", 0) => "wl_pointer",
        ("xdg_wm_base", 2) => "xdg_surface",
        ("xdg_surface", 1) => "xdg_toplevel",
        ("wp_viewporter", 1) => "wp_viewport",
        ("wp_fractional_scale_manager_v1", 1) => "wp_fractional_scale_v1",
        ("zxdg_decoration_manager_v1", 1) => "zxdg_toplevel_decoration_v1",
        _ => return None,
    })
}

fn string(s: &str) -> Vec<u8> {
    let mut out = (s.len() as u32 + 1).to_ne_bytes().to_vec();
    out.extend_from_slice(s.as_bytes());
    out.resize(4 + (s.len() + 1).next_multiple_of(4), 0);
    out
}

fn numbers(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

impl Server {
    /// Обслуживает соединение на своём потоке.
    pub(super) fn start(stream: UnixStream, globals: Vec<(&'static str, u32)>) -> Server {
        let server = Server {
            seen: Arc::default(),
            stuck: Arc::default(),
            hold: Arc::default(),
            globals: Arc::new(globals),
            stream: Arc::new(stream),
        };
        server.lock().objects.insert(1, "wl_display".into());
        let ours = server.clone();
        std::thread::spawn(move || {
            let _ = ours.serve();
            ours.lock().gone = true;
        });
        server
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn hang_up(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    fn send(&self, object: u32, opcode: u32, body: &[u8]) {
        let mut out = numbers(&[object, ((body.len() as u32 + 8) << 16) | opcode]);
        out.extend_from_slice(body);
        // Клиента уже нет — скажет чтение.
        let _ = (&*self.stream).write_all(&out);
    }

    /// Событие единственному объекту с этим интерфейсом.
    pub(super) fn event(&self, interface: &str, opcode: u32, values: &[u32]) {
        let object = self.lock().objects.iter().find(|o| o.1 == interface).map(|o| *o.0);
        self.send(object.unwrap_or_else(|| panic!("нет объекта {interface}")), opcode, &numbers(values));
    }

    /// Предлагает размер; `states` — из `xdg_toplevel.state`.
    pub(super) fn configure(&self, size: (u32, u32), states: &[u32]) {
        let mut values = vec![size.0, size.1, states.len() as u32 * 4];
        values.extend_from_slice(states);
        self.event("xdg_toplevel", 0, &values);
        self.event("xdg_surface", 0, &[7]);
    }

    /// Показывает присоединённое и отпускает буферы.
    pub(super) fn show(&self) {
        let (callbacks, buffers) = {
            let mut seen = self.lock();
            (std::mem::take(&mut seen.callbacks), std::mem::take(&mut seen.buffers))
        };
        for buffer in buffers {
            self.send(buffer, 0, &[]);
        }
        for callback in callbacks {
            self.send(callback, 0, &numbers(&[1]));
            self.send(1, 1, &numbers(&[callback]));
        }
    }

    fn serve(&self) -> std::io::Result<()> {
        let mut input = &*self.stream;
        loop {
            while self.stuck.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let mut head = [0; 8];
            input.read_exact(&mut head)?;
            let word = |at: usize| u32::from_ne_bytes(head[at..at + 4].try_into().expect("четыре байта"));
            let (object, size, opcode) = (word(0), word(4) >> 16, word(4) & 0xffff);
            let mut body = vec![0; size as usize - 8];
            input.read_exact(&mut body)?;
            let interface = self.lock().objects.get(&object).cloned().unwrap_or_default();
            self.answer(Request { interface, object, opcode, body });
        }
    }

    fn answer(&self, request: Request) {
        let number = |at: usize| u32::from_ne_bytes(request.body[at..][..4].try_into().expect("четыре байта"));
        let (interface, opcode) = (request.interface.clone(), request.opcode);
        if let Some(kind) = created(&interface, opcode) {
            self.lock().objects.insert(number(0), kind.into());
        }
        match (interface.as_str(), opcode) {
            ("wl_display", 0) => {
                self.send(number(0), 0, &numbers(&[0]));
                self.send(1, 1, &numbers(&[number(0)]));
            }
            ("wl_display", 1) => {
                for (i, (name, version)) in self.globals.iter().enumerate() {
                    let body = [numbers(&[i as u32]), string(name), numbers(&[*version])].concat();
                    self.send(number(0), 0, &body);
                }
            }
            ("wl_registry", 0) => {
                let (name, id) = (self.globals[number(0) as usize].0, number(request.body.len() - 4));
                self.lock().objects.insert(id, name.into());
                match name {
                    "wl_output" => self.send(id, 1, &numbers(&[1, 1920, 1080, 60_000])),
                    "wl_seat" => self.send(id, 0, &numbers(&[1])),
                    _ => {}
                }
            }
            // Рамку не рисуем.
            ("zxdg_toplevel_decoration_v1", 1) => self.send(request.object, 0, &numbers(&[1])),
            ("wl_surface", 1) if number(0) != 0 => self.lock().buffers.push(number(0)),
            ("wl_surface", 3) => self.lock().callbacks.push(number(0)),
            ("wl_surface", 6) => {
                let first = {
                    let mut seen = self.lock();
                    seen.objects.values().any(|o| o == "xdg_toplevel") && !std::mem::replace(&mut seen.greeted, true)
                };
                if first {
                    self.configure((0, 0), &[]);
                } else if !self.hold.load(Ordering::Relaxed) {
                    self.show();
                }
            }
            _ => {}
        }
        self.lock().log.push(request);
    }
}
