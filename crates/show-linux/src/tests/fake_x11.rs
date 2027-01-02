//! Поддельный сервер X11 без расширений: отвечает ровно на то, что спрашивает окно, и запоминает картинки.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use x11rb::protocol::xproto::{
    AtomEnum, BackingStore, ClientMessageEvent, ConfigureNotifyEvent, Depth, EventMask, ExposeEvent, Format,
    ImageOrder, MapNotifyEvent, Property, PropertyNotifyEvent, Screen, Setup, VisualClass, Visualtype,
};
use x11rb::x11_utils::Serialize;

pub(super) const ROOT: u32 = 1;
const VISUAL: u32 = 2;

/// Кто исполняет просьбы окна.
#[derive(Clone, Copy, Default, PartialEq)]
enum Manager {
    /// Тест; на вопросы о рамке менеджер не отвечает.
    #[default]
    Silent,
    /// Тест; о рамке главного окна ответ сразу, остальных — когда скажет тест.
    Answers,
    /// Менеджера нет: сервер.
    None,
    /// То же, но о свойстве, которое окно пишет себе само, сервер сообщает, когда скажет тест.
    Late,
}

impl Manager {
    fn absent(self) -> bool {
        matches!(self, Manager::None | Manager::Late)
    }
}

/// Столько сервер без менеджера исполняет просьбу о размере: окно успевает попросить ещё раз.
const SLOW: std::time::Duration = std::time::Duration::from_millis(2);

/// Событие после запроса.
enum Due {
    Size(u16, u16),
    Frame(u32),
}

#[derive(Default)]
pub(super) struct Seen {
    pub window: u32,
    /// Размер окна на сервере: `None` — каким создано, 1x1.
    pub real: Option<(u16, u16)>,
    /// Размеры, которые окно просило.
    pub sizes: Vec<(u32, u32)>,
    /// Последняя картинка, попавшая в окно: размер и байты.
    pub shown: Option<((u32, u32), Vec<u8>)>,
    pub destroyed: bool,
    /// Сколько раз спросили размер окна.
    pub measures: usize,
    /// Сколько раз спросили, есть ли менеджер.
    pub looks: usize,
    /// Сколько раз спросили, развёрнуто ли окно.
    pub states: usize,
    /// Непоказанные окна, о рамке которых спросили: менеджер отвечает, дойдя до вопроса по порядку.
    pub asked: Vec<u32>,
    /// Последние `WM_NORMAL_HINTS`.
    pub hints: Vec<u32>,
    /// Клиент закрыл соединение.
    pub gone: bool,
    atoms: HashMap<Vec<u8>, u32>,
    manager: Manager,
    due: Vec<Due>,
    /// Свойства окон из чисел по 32 бита.
    values: HashMap<(u32, u32), Vec<u32>>,
    pixmaps: HashMap<u32, ((u32, u32), Vec<u8>)>,
}

impl Seen {
    pub(super) fn atom(&mut self, name: &[u8]) -> u32 {
        let next = 1000 + self.atoms.len() as u32;
        *self.atoms.entry(name.to_vec()).or_insert(next)
    }
}

#[derive(Clone)]
pub(super) struct Server {
    pub seen: Arc<Mutex<Seen>>,
    /// Не читать запросы.
    pub stuck: Arc<AtomicBool>,
    stream: Arc<UnixStream>,
    /// Номер последнего обслуженного запроса: по протоколу он стоит и в ответах, и в событиях и назад не идёт.
    served: Arc<Mutex<u16>>,
}

fn u16_at(b: &[u8], at: usize) -> u32 {
    u16::from_ne_bytes([b[at], b[at + 1]]).into()
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn setup() -> Vec<u8> {
    let visual = Visualtype {
        visual_id: VISUAL,
        class: VisualClass::TRUE_COLOR,
        bits_per_rgb_value: 8,
        colormap_entries: 256,
        red_mask: 0xff_0000,
        green_mask: 0xff00,
        blue_mask: 0xff,
    };
    let screen = Screen {
        root: ROOT,
        default_colormap: 3,
        white_pixel: 0xff_ffff,
        black_pixel: 0,
        current_input_masks: EventMask::NO_EVENT,
        width_in_pixels: 1920,
        height_in_pixels: 1080,
        width_in_millimeters: 508,
        height_in_millimeters: 285,
        min_installed_maps: 1,
        max_installed_maps: 1,
        root_visual: VISUAL,
        backing_stores: BackingStore::NOT_USEFUL,
        save_unders: false,
        root_depth: 24,
        allowed_depths: vec![Depth { depth: 24, visuals: vec![visual] }],
    };
    let little = cfg!(target_endian = "little");
    let order = if little { ImageOrder::LSB_FIRST } else { ImageOrder::MSB_FIRST };
    let setup = Setup {
        status: 1,
        protocol_major_version: 11,
        protocol_minor_version: 0,
        length: 0,
        release_number: 0,
        resource_id_base: 0x20_0000,
        resource_id_mask: 0x1f_ffff,
        motion_buffer_size: 0,
        maximum_request_length: u16::MAX,
        image_byte_order: order,
        bitmap_format_bit_order: order,
        bitmap_format_scanline_unit: 32,
        bitmap_format_scanline_pad: 32,
        min_keycode: 8,
        max_keycode: 255,
        vendor: b"fake".to_vec(),
        pixmap_formats: vec![Format { depth: 24, bits_per_pixel: 32, scanline_pad: 32 }],
        roots: vec![screen],
    };
    let mut bytes = setup.serialize();
    let length = ((bytes.len() - 8) / 4) as u16;
    bytes[6..8].copy_from_slice(&length.to_ne_bytes());
    bytes
}

impl Server {
    /// Принимает соединение и обслуживает его на своём потоке.
    pub(super) fn start(stream: UnixStream) -> Server {
        Server::run(stream, Manager::Silent)
    }

    /// То же с менеджером, который отвечает на `_NET_REQUEST_FRAME_EXTENTS`: о главном окне — сразу, об остальных —
    /// когда скажет тест.
    pub(super) fn start_managed(stream: UnixStream) -> Server {
        Server::run(stream, Manager::Answers)
    }

    /// Без оконного менеджера.
    pub(super) fn start_bare(stream: UnixStream) -> Server {
        Server::run(stream, Manager::None)
    }

    pub(super) fn start_late(stream: UnixStream) -> Server {
        Server::run(stream, Manager::Late)
    }

    /// Появился менеджер, который на вопросы о рамке не отвечает.
    pub(super) fn silent_manager_starts(&self) {
        self.lock().manager = Manager::Silent;
    }

    fn run(stream: UnixStream, manager: Manager) -> Server {
        let server =
            Server { seen: Arc::default(), stuck: Arc::default(), stream: Arc::new(stream), served: Arc::default() };
        server.lock().manager = manager;
        if manager == Manager::Answers {
            let mut seen = server.lock();
            let (supported, request) = (seen.atom(b"_NET_SUPPORTED"), seen.atom(b"_NET_REQUEST_FRAME_EXTENTS"));
            seen.values.insert((ROOT, supported), vec![request]);
        }
        let ours = server.clone();
        std::thread::spawn(move || {
            let _ = ours.serve();
            ours.lock().gone = true;
        });
        server
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn hang_up(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    fn send(&self, bytes: &[u8]) -> std::io::Result<()> {
        (&*self.stream).write_all(bytes)
    }

    fn notify(&self, event: impl Into<[u8; 32]>) {
        self.between_requests(|| event);
    }

    /// Меняет состояние и сообщает о нём: между двумя запросами окна, как у настоящего сервера.
    fn between_requests<E: Into<[u8; 32]>>(&self, change: impl FnOnce() -> E) {
        let served = self.served.lock().unwrap_or_else(|e| e.into_inner());
        let mut event = change().into();
        event[2..4].copy_from_slice(&served.to_ne_bytes());
        let _ = self.send(&event);
    }

    /// Менеджер дал окну размер или, если он прежний, подвинул его.
    pub(super) fn resize(&self, width: u16, height: u16) {
        self.between_requests(|| {
            self.lock().real = Some((width, height));
            self.configured(22, width, height)
        });
    }

    /// То же событие от оконного менеджера, через `SendEvent`; размер окна прежний.
    pub(super) fn manager_says(&self, width: u16, height: u16) {
        self.notify(self.configured(22 | 0x80, width, height));
    }

    fn configured(&self, response_type: u8, width: u16, height: u16) -> ConfigureNotifyEvent {
        let window = self.lock().window;
        ConfigureNotifyEvent {
            response_type,
            sequence: 0,
            event: window,
            window,
            above_sibling: 0,
            x: 0,
            y: 0,
            width,
            height,
            border_width: 0,
            override_redirect: false,
        }
    }

    /// Менеджер показал окно.
    pub(super) fn map(&self) {
        let window = self.lock().window;
        let (response_type, sequence, event, override_redirect) = (19, 0, window, false);
        self.notify(MapNotifyEvent { response_type, sequence, event, window, override_redirect });
    }

    /// Свойство окна `window` сменилось.
    pub(super) fn set(&self, window: u32, name: &[u8], values: &[u32]) {
        let atom = {
            let mut seen = self.lock();
            let atom = seen.atom(name);
            seen.values.insert((window, atom), values.to_vec());
            atom
        };
        let (response_type, sequence, time, state) = (28, 0, 0, Property::NEW_VALUE);
        self.notify(PropertyNotifyEvent { response_type, sequence, window, atom, time, state });
    }

    /// Менеджер дошёл до первого неотвеченного вопроса: всё, о чём просили раньше, он уже сделал.
    pub(super) fn catch_up(&self) {
        let window = self.lock().asked.remove(0);
        self.set(window, b"_NET_FRAME_EXTENTS", &[0; 4]);
    }

    /// Содержимого окна на сервере нет: его показали или оно выросло.
    pub(super) fn expose(&self) {
        let window = self.lock().window;
        let (response_type, sequence, x, y, width, height, count) = (12, 0, 0, 0, 1, 1, 0);
        self.notify(ExposeEvent { response_type, sequence, window, x, y, width, height, count });
    }

    pub(super) fn ask_to_close(&self) {
        let (window, kind, close) = {
            let mut seen = self.lock();
            (seen.window, seen.atom(b"WM_PROTOCOLS"), seen.atom(b"WM_DELETE_WINDOW"))
        };
        let event = ClientMessageEvent::new(32, window, kind, [close, 0, 0, 0, 0]);
        self.notify(event);
    }

    fn serve(&self) -> std::io::Result<()> {
        let mut input = &*self.stream;
        let mut hello = [0; 12];
        input.read_exact(&mut hello)?;
        let padded = |len: u32| len.next_multiple_of(4) as usize;
        let auth = padded(u16_at(&hello, 6)) + padded(u16_at(&hello, 8));
        input.read_exact(&mut vec![0; auth])?;
        self.send(&setup())?;
        loop {
            while self.stuck.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let mut head = [0; 4];
            input.read_exact(&mut head)?;
            let mut body = vec![0; u16_at(&head, 2) as usize * 4 - 4];
            input.read_exact(&mut body)?;
            let mut served = self.served.lock().unwrap_or_else(|e| e.into_inner());
            let reply = self.answer(head[0], &body);
            *served = served.wrapping_add(1);
            if let Some(mut reply) = reply {
                reply[0] = 1;
                reply[2..4].copy_from_slice(&served.to_ne_bytes());
                self.send(&reply)?;
            }
            drop(served);
            let due = std::mem::take(&mut self.lock().due);
            for due in due {
                match due {
                    Due::Size(w, h) => {
                        std::thread::sleep(SLOW);
                        self.resize(w, h);
                    }
                    Due::Frame(window) => self.set(window, b"_NET_FRAME_EXTENTS", &[0; 4]),
                }
            }
        }
    }

    /// Запрос по номеру из основного протокола X11; `Some` — у него есть ответ.
    fn answer(&self, opcode: u8, body: &[u8]) -> Option<Vec<u8>> {
        let (mut reply, mut seen) = (vec![0; 32], self.lock());
        let pair = |at| (u16_at(body, at), u16_at(body, at + 2));
        match opcode {
            // CreateWindow: первым создаётся главное окно.
            1 if seen.window == 0 => seen.window = u32_at(body, 0),
            // GetWindowAttributes: события корня, которые кто-нибудь выбрал.
            3 => {
                seen.looks += 1;
                let redirect = if seen.manager.absent() { 0 } else { EventMask::SUBSTRUCTURE_REDIRECT.into() };
                reply[4..8].copy_from_slice(&3u32.to_ne_bytes());
                reply.extend(u32::to_ne_bytes(redirect));
                reply.extend([0; 8]);
            }
            // DestroyWindow
            4 => seen.destroyed = true,
            // ConfigureWindow: в маске ширина и высота — последние, дальше ничего не просим.
            12 => {
                let (mask, values) = (u16_at(body, 4), &body[8..]);
                if mask & 0b1100 == 0b1100 {
                    let at = (mask & 0b11).count_ones() as usize * 4;
                    let (w, h) = (u32_at(values, at), u32_at(values, at + 4));
                    seen.sizes.push((w, h));
                    if seen.manager.absent() {
                        seen.due.push(Due::Size(w as u16, h as u16));
                    }
                }
            }
            // GetGeometry
            14 => {
                seen.measures += usize::from(u32_at(body, 0) != ROOT);
                let (w, h) = if u32_at(body, 0) == ROOT { (1920, 1080) } else { seen.real.unwrap_or((1, 1)) };
                reply[16..18].copy_from_slice(&w.to_ne_bytes());
                reply[18..20].copy_from_slice(&h.to_ne_bytes());
            }
            // InternAtom
            16 => {
                let atom = seen.atom(&body[4..][..u16_at(body, 0) as usize]);
                reply[8..12].copy_from_slice(&atom.to_ne_bytes());
            }
            // ChangeProperty
            18 => {
                let (window, name) = (u32_at(body, 0), u32_at(body, 4));
                if name == u32::from(AtomEnum::WM_NORMAL_HINTS) {
                    seen.hints = body[20..].as_chunks::<4>().0.iter().map(|v| u32_at(v, 0)).collect();
                }
                if name == seen.atom(b"_NET_FRAME_EXTENTS") {
                    if seen.manager == Manager::Late {
                        seen.asked.push(window);
                    } else {
                        seen.due.push(Due::Frame(window));
                    }
                }
            }
            // GetProperty
            20 => {
                seen.states += usize::from(u32_at(body, 4) == seen.atom(b"_NET_WM_STATE"));
                if let Some(values) = seen.values.get(&(u32_at(body, 0), u32_at(body, 4))) {
                    let count = (values.len() as u32).to_ne_bytes();
                    reply[1] = 32;
                    reply[4..8].copy_from_slice(&count);
                    // Тип: CARDINAL.
                    reply[8..12].copy_from_slice(&6u32.to_ne_bytes());
                    reply[16..20].copy_from_slice(&count);
                    reply.extend(values.iter().flat_map(|v| v.to_ne_bytes()));
                }
            }
            // SendEvent корню: событие — с девятого байта, в нём окно и вид сообщения.
            25 => {
                if u32_at(body, 16) == seen.atom(b"_NET_REQUEST_FRAME_EXTENTS") {
                    let window = u32_at(body, 12);
                    if window == seen.window {
                        seen.due.push(Due::Frame(window));
                    } else {
                        seen.asked.push(window);
                    }
                }
            }
            // CreatePixmap
            53 => {
                let (size, id) = (pair(8), u32_at(body, 0));
                seen.pixmaps.insert(id, (size, Vec::new()));
            }
            // FreePixmap
            54 => drop(seen.pixmaps.remove(&u32_at(body, 0))),
            // CopyArea
            62 => {
                let (from, to) = (u32_at(body, 0), u32_at(body, 4));
                if to == seen.window {
                    seen.shown = seen.pixmaps.get(&from).cloned();
                }
            }
            // PutImage
            72 => {
                if let Some((_, bytes)) = seen.pixmaps.get_mut(&u32_at(body, 0)) {
                    bytes.extend_from_slice(&body[20..]);
                }
            }
            _ => {}
        }
        // GetWindowAttributes, GetGeometry, InternAtom, GetProperty, QueryPointer, TranslateCoordinates,
        // GetInputFocus, QueryExtension: нули — «нет такого».
        [3, 14, 16, 20, 38, 40, 43, 98].contains(&opcode).then_some(reply)
    }
}
