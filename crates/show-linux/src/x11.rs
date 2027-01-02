//! Окно X11. Картинка лежит на сервере и растягивается им же (RENDER); нет RENDER — растягиваем сами.

use std::io::{IoSlice, Result as IoResult};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use rustix::event::PollFlags;
use x11rb::connection::{Connection, RequestConnection, SequenceNumber};
use x11rb::errors::ReplyError;
use x11rb::properties::{AspectRatio, WmHints, WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::render::{self, ConnectionExt as _, PictOp, PictType, Repeat};
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _, EventMask, PropMode};
use x11rb::reexports::x11rb_protocol::parse_display::{ConnectAddress, ParsedDisplay, parse_display};
use x11rb::reexports::x11rb_protocol::xauth::get_auth;
use x11rb::rust_connection::{DefaultStream, PollMode, RustConnection, Stream};
use x11rb::utils::RawFdContainer;
use x11rb::wrapper::ConnectionExt as _;

use crate::dial;
use crate::geom::{Rect, same_aspect};
use crate::place::{Track, fields, picture, shape, upheld, work_area, xft_dpi};
use crate::scale::stretch;
use crate::window::{Fail, Frame, Screen, Shared, fail};

/// Сколько ждать от оконного менеджера размер рамки до показа окна.
const FRAME_LIMIT: Duration = Duration::from_millis(200);
/// Свойства читаются не длиннее этого (в четвёрках байт).
const PROPERTY_MAX: u32 = 1 << 16;
/// С этим размером окно создаётся, настоящий просит у оконного менеджера.
const NEW: (u32, u32) = (1, 1);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        UTF8_STRING,
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        WM_STATE,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_USER_TIME,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL,
        _NET_CURRENT_DESKTOP,
        _NET_FRAME_EXTENTS,
        _NET_REQUEST_FRAME_EXTENTS,
        _NET_SUPPORTED,
        _NET_WORKAREA,
    }
}

/// Сокет сервера: ожидания обрываются, когда окно закрывают, а сервер молчит.
struct Wire {
    stream: DefaultStream,
    shared: Arc<Shared>,
}

impl Stream for Wire {
    fn poll(&self, mode: PollMode) -> IoResult<()> {
        let mut flags = PollFlags::empty();
        flags.set(PollFlags::IN, mode.readable());
        flags.set(PollFlags::OUT, mode.writable());
        self.shared.wait(self.stream.as_fd(), flags, false, None).map(drop)
    }

    fn read(&self, buf: &mut [u8], fds: &mut Vec<RawFdContainer>) -> IoResult<usize> {
        self.stream.read(buf, fds)
    }

    fn write(&self, buf: &[u8], fds: &mut Vec<RawFdContainer>) -> IoResult<usize> {
        self.stream.write(buf, fds)
    }

    fn write_vectored(&self, bufs: &[IoSlice<'_>], fds: &mut Vec<RawFdContainer>) -> IoResult<usize> {
        self.stream.write_vectored(bufs, fds)
    }
}

type Conn = RustConnection<Wire>;

/// Куда подключаться. Имя дисплея бывает и путём к сокету; библиотека такой путь принимает, но сама вместо него берёт
/// `/tmp/.X11-unix/X0` — чужой дисплей.
fn addresses(display: &ParsedDisplay) -> Vec<ConnectAddress<'_>> {
    if display.protocol.as_deref() == Some("unix") && display.host.starts_with('/') {
        return vec![ConnectAddress::Socket(display.host.clone())];
    }
    display.connect_instruction().collect()
}

/// Соединение с дисплеем `name`, обёрнутое `wrap`, и номер экрана.
pub(crate) fn connect<S: Stream>(
    name: &str,
    wrap: impl FnOnce(DefaultStream) -> S,
) -> Result<(RustConnection<S>, usize), Fail> {
    let display = parse_display(Some(name))?;
    let screen = usize::from(display.screen);
    let mut refused = Vec::new();
    for address in addresses(&display) {
        let (stream, (family, peer)) = match dial::x11(&address) {
            Ok(connected) => connected,
            Err(e) => {
                refused.push(format!("{}: {}", dial::name(&address), e.0));
                continue;
            }
        };
        // Нет записи в Xauthority — соединение без неё: сервер может пускать и так.
        let (method, secret) = get_auth(family, &peer, display.display).ok().flatten().unwrap_or_default();
        let conn = RustConnection::connect_to_stream_with_auth_info(wrap(stream), screen, method, secret)?;
        return Ok((conn, screen));
    }
    Err(fail(if refused.is_empty() { "no address to connect to".into() } else { refused.join(", ") }))
}

/// Кто растягивает картинку.
enum Art {
    /// Сервер: картинка в его памяти.
    Server { number: u64, size: (u32, u32), pixmap: u32, source: u32 },
    /// Мы сами при каждой отрисовке.
    Local(Frame),
}

/// RENDER: формат загружаемых картинок и окна.
struct Render {
    format: u32,
    window: u32,
    pad: bool,
}

pub(crate) struct Window {
    conn: Conn,
    shared: Arc<Shared>,
    atoms: Atoms,
    root: u32,
    window: u32,
    gc: u32,
    depth: u8,
    render: Option<Render>,
    art: Option<Art>,
    aspect: (u32, u32),
    dpi: u32,
    /// Клиентская область и рамка: слева, справа, сверху, снизу.
    client: (u32, u32),
    frame: [u32; 4],
    /// Размер дан: до этого `client` — тот, о котором просили.
    placed: bool,
    /// Размер, о котором просили последним.
    requested: (u32, u32),
    track: Track,
    /// Непоказанное окно для вопросов менеджеру (`ask`).
    probe: u32,
    /// Менеджер на такие вопросы отвечает.
    able: bool,
    /// Вопрос задан, ответа нет: `true` — ждём менеджера, `false` — сервер. `again` — с тех пор окно просило о размере
    /// ещё раз.
    asked: Option<bool>,
    again: bool,
    /// Номер запроса, который последним спросил размер окна.
    measured: SequenceNumber,
    /// Пропорции сменились, пока окно было развёрнуто или свёрнуто.
    turned: bool,
    hidden: bool,
    dirty: bool,
}

impl Window {
    pub(crate) fn open(name: &str, shared: Arc<Shared>, title: &str, want: (u32, u32)) -> Result<Window, Fail> {
        let (conn, screen) = connect(name, |stream| Wire { stream, shared: shared.clone() })?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let screen = conn.setup().roots[screen].clone();
        let (root, depth, visual) = (screen.root, screen.root_depth, screen.root_visual);
        let pixels = |depth| conn.setup().pixmap_formats.iter().any(|f| f.depth == depth && f.bits_per_pixel == 32);
        if !pixels(24) {
            return Err(fail("no 32-bit pixmap format of depth 24"));
        }
        let format = render_formats(&conn, visual);
        if format.is_none() {
            let mut types = screen.allowed_depths.iter().flat_map(|d| &d.visuals).filter(|v| v.visual_id == visual);
            let plain = |v: &xproto::Visualtype| (v.red_mask, v.green_mask, v.blue_mask) == (0xff_0000, 0xff00, 0xff);
            if !pixels(depth) || !types.any(plain) {
                return Err(fail("no RENDER extension and the root visual is not 8-8-8"));
            }
        }

        let (window, gc) = (window_id(&conn)?, conn.generate_id()?);
        // Без фона: сервер не закрашивает новое место чёрным, пока окно тянут; картинку сразу перерисовываем сами.
        let look = xproto::CreateWindowAux::new()
            .bit_gravity(xproto::Gravity::NORTH_WEST)
            .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::EXPOSURE | EventMask::PROPERTY_CHANGE);
        let class = xproto::WindowClass::INPUT_OUTPUT;
        conn.create_window(depth, window, root, 0, 0, NEW.0 as u16, NEW.1 as u16, 0, class, visual, &look)?.check()?;
        conn.create_gc(gc, window, &xproto::CreateGCAux::new().foreground(screen.black_pixel).graphics_exposures(0))?;
        // Масштаб и рабочая область меняются свойствами корня.
        conn.change_window_attributes(
            root,
            &xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let probe = new_probe(&conn, root)?;
        let render = match format {
            Some((format, own, pad)) => {
                let picture = conn.generate_id()?;
                conn.render_create_picture(picture, window, own, &render::CreatePictureAux::new())?;
                Some(Render { format, window: picture, pad })
            }
            None => None,
        };
        let mut this = Window {
            conn,
            shared,
            atoms,
            root,
            window,
            gc,
            depth,
            render,
            art: None,
            aspect: (want.0.max(1), want.1.max(1)),
            dpi: 96,
            client: NEW,
            frame: [0; 4],
            placed: false,
            requested: NEW,
            track: Track::default(),
            probe,
            able: false,
            asked: None,
            again: false,
            measured: 0,
            turned: false,
            hidden: false,
            dirty: true,
        };
        this.dpi = this.read_dpi()?;
        this.describe(title)?;
        this.guess_frame()?;
        this.show(want)?;
        Ok(this)
    }

    /// Всё, что оконный менеджер читает до показа окна.
    fn describe(&self, title: &str) -> Result<(), Fail> {
        let (conn, window, atoms) = (&self.conn, self.window, &self.atoms);
        let set = |name: u32, kind: AtomEnum, values: &[u32]| {
            conn.change_property32(PropMode::REPLACE, window, name, kind, values).map(drop)
        };
        self.set_title(title)?;
        conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, b"untra\0Untra\0")?;
        set(atoms.WM_PROTOCOLS, AtomEnum::ATOM, &[atoms.WM_DELETE_WINDOW])?;
        set(atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[atoms._NET_WM_WINDOW_TYPE_NORMAL])?;
        set(atoms._NET_WM_PID, AtomEnum::CARDINAL, &[std::process::id()])?;
        // PID имеет смысл только вместе с именем машины.
        let host = rustix::system::uname();
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLIENT_MACHINE,
            AtomEnum::STRING,
            host.nodename().to_bytes(),
        )?;
        // Ноль — «открыто не по действию пользователя»: фокус остаётся там, где был.
        set(atoms._NET_WM_USER_TIME, AtomEnum::CARDINAL, &[0])?;
        WmHints { input: Some(true), ..WmHints::new() }.set(conn, window)?;
        Ok(())
    }

    fn set_title(&self, title: &str) -> Result<(), Fail> {
        for name in [self.atoms._NET_WM_NAME, AtomEnum::WM_NAME.into()] {
            let (kind, text) = (self.atoms.UTF8_STRING, title.as_bytes());
            self.conn.change_property8(PropMode::REPLACE, self.window, name, kind, text)?;
        }
        Ok(())
    }

    /// Размер рамки, которую поставит оконный менеджер, — если он умеет ответить до показа.
    fn guess_frame(&mut self) -> Result<(), Fail> {
        self.able = self.read_able()?;
        if !self.able {
            return Ok(());
        }
        self.request_frame(self.window)?;
        self.conn.flush()?;
        let until = Instant::now() + FRAME_LIMIT;
        loop {
            while let Some(event) = self.conn.poll_for_event()? {
                if matches!(&event, Event::PropertyNotify(e) if e.atom == self.atoms._NET_FRAME_EXTENTS) {
                    return self.read_frame().map(drop);
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            self.shared.wait(self.conn.stream().stream.as_fd(), PollFlags::IN, false, Some(left))?;
        }
    }

    fn read_able(&self) -> Result<bool, Fail> {
        Ok(self.values(self.root, self.atoms._NET_SUPPORTED)?.contains(&self.atoms._NET_REQUEST_FRAME_EXTENTS))
    }

    fn request_frame(&self, window: u32) -> Result<(), Fail> {
        let event = xproto::ClientMessageEvent::new(32, window, self.atoms._NET_REQUEST_FRAME_EXTENTS, [0; 5]);
        let mask = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT;
        self.conn.send_event(false, self.root, mask, event)?;
        Ok(())
    }

    /// Просьбы о размере получает менеджер, а не сам сервер.
    fn managed(&self) -> Result<bool, Fail> {
        let root = self.conn.get_window_attributes(self.root)?.reply()?;
        Ok(root.all_event_masks.contains(EventMask::SUBSTRUCTURE_REDIRECT))
    }

    /// Окно сменило подсказки и, если `sent`, попросило о размере `size`. Просьбы разбираются по порядку, поэтому следом
    /// идёт вопрос о рамке постороннего окна: пришёл ответ — всё, что сделано по просьбе, уже пришло.
    fn ask(&mut self, size: (u32, u32), sent: bool) -> Result<(), Fail> {
        let managed = self.managed()?;
        if managed && !self.able {
            self.close_question();
            if sent {
                self.track.ask(size, false);
            }
            return Ok(());
        }
        self.track.ask(size, true);
        // Второй вопрос — после ответа на первый: одинаковые менеджер вправе объединить. Менеджера не стало — он уже не
        // ответит.
        self.again = self.asked.is_some_and(|by_manager| managed || !by_manager);
        if self.again { Ok(()) } else { self.question(managed) }
    }

    /// Без менеджера свойство пишем сами: сервер сообщит о нём после всего, что сделал раньше. Менеджера, который не
    /// ответит, не спрашиваем.
    fn question(&mut self, managed: bool) -> Result<(), Fail> {
        if managed && !self.able {
            self.close_question();
            return Ok(());
        }
        self.asked = Some(managed);
        if managed {
            return self.request_frame(self.probe);
        }
        let (name, kind) = (self.atoms._NET_FRAME_EXTENTS, AtomEnum::CARDINAL);
        self.conn.change_property32(PropMode::REPLACE, self.probe, name, kind, &[0; 4])?;
        Ok(())
    }

    fn answered(&mut self) -> Result<(), Fail> {
        if std::mem::take(&mut self.again) {
            let managed = self.managed()?;
            return self.question(managed);
        }
        self.close_question();
        Ok(())
    }

    fn close_question(&mut self) {
        self.again = false;
        if self.asked.take().is_some() {
            self.track.answered();
        }
    }

    fn show(&mut self, want: (u32, u32)) -> Result<(), Fail> {
        let pointer = self.conn.query_pointer(self.root)?.reply()?;
        let work = self.work((i32::from(pointer.root_x), i32::from(pointer.root_y)))?;
        let shape = shape(self.aspect, self.border(), work, self.dpi);
        let at = shape.initial(want, self.dpi);
        self.client = self.client_in(at, work);
        self.track = Track::new(shape.wanted(want, self.dpi), NEW);
        self.hint(Some(at))?;
        self.configure(Some((at.left, at.top)), self.client)?;
        self.conn.map_window(self.window)?.check()?;
        self.ask(self.client, true)?;
        self.publish();
        Ok(())
    }

    fn publish(&self) {
        let size = if self.hidden { (0, 0) } else { picture(self.client, self.aspect).size() };
        self.shared.publish(size, self.dpi, None);
    }

    fn border(&self) -> (u32, u32) {
        let [left, right, top, bottom] = self.frame;
        (left.saturating_add(right), top.saturating_add(bottom))
    }

    fn inner(&self, outer: Rect) -> (u32, u32) {
        let (size, border) = (outer.size(), self.border());
        (size.0.saturating_sub(border.0).max(1), size.1.saturating_sub(border.1).max(1))
    }

    /// Клиентская область, о которой просить ради окна `outer` в рабочей области `work`.
    fn client_in(&self, outer: Rect, work: Rect) -> (u32, u32) {
        upheld(self.inner(outer), self.aspect, self.inner(work).1)
    }

    /// Окно на экране вместе с рамкой.
    fn outer(&self) -> Result<Rect, Fail> {
        let at = self.conn.translate_coordinates(self.window, self.root, 0, 0)?.reply()?;
        let (border, side) = (self.border(), |v: u32| i32::try_from(v).unwrap_or(i32::MAX));
        let left = i32::from(at.dst_x).saturating_sub(side(self.frame[0]));
        let top = i32::from(at.dst_y).saturating_sub(side(self.frame[2]));
        let size = (self.client.0.saturating_add(border.0), self.client.1.saturating_add(border.1));
        Ok(Rect::new(left, top, size))
    }

    /// Рабочая область монитора с точкой `at`.
    fn work(&self, at: (i32, i32)) -> Result<Rect, Fail> {
        let conn = &self.conn;
        let mut monitors = Vec::new();
        // Список мониторов появился в RANDR 1.5; старше или нет вовсе — весь экран.
        if conn.extension_information(x11rb::protocol::randr::X11_EXTENSION_NAME)?.is_some()
            && let Some(version) = known(conn.randr_query_version(1, 5)?.reply())?
            && (version.major_version, version.minor_version) >= (1, 5)
            && let Some(reply) = known(conn.randr_get_monitors(self.root, true)?.reply())?
        {
            let rect = |m: &x11rb::protocol::randr::MonitorInfo| {
                Rect::new(m.x.into(), m.y.into(), (m.width.into(), m.height.into()))
            };
            monitors.extend(reply.monitors.iter().map(rect));
        }
        if monitors.is_empty() {
            let root = conn.get_geometry(self.root)?.reply()?;
            monitors.push(Rect::new(0, 0, (root.width.into(), root.height.into())));
        }
        let desktop = self.values(self.root, self.atoms._NET_CURRENT_DESKTOP)?.first().copied().unwrap_or(0);
        let areas = self.values(self.root, self.atoms._NET_WORKAREA)?;
        let areas = areas.as_chunks::<4>().0;
        let area = areas.get(desktop as usize).or(areas.first());
        // CARDINAL без знака, но столы левее нуля менеджеры пишут как есть.
        let area = area.map(|a| Rect::new(a[0] as i32, a[1] as i32, (a[2], a[3])));
        Ok(work_area(&monitors, area, at))
    }

    fn values(&self, window: u32, name: u32) -> Result<Vec<u32>, Fail> {
        let reply = self.conn.get_property(false, window, name, AtomEnum::ANY, 0, PROPERTY_MAX)?.reply();
        Ok(known(reply)?.and_then(|r| r.value32().map(Iterator::collect)).unwrap_or_default())
    }

    fn read_dpi(&self) -> Result<u32, Fail> {
        let (name, kind) = (AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING);
        let reply = self.conn.get_property(false, self.root, name, kind, 0, PROPERTY_MAX)?.reply();
        Ok(known(reply)?.and_then(|r| xft_dpi(&r.value)).unwrap_or(96))
    }

    /// Сменилась ли рамка.
    fn read_frame(&mut self) -> Result<bool, Fail> {
        let values = self.values(self.window, self.atoms._NET_FRAME_EXTENTS)?;
        let Some(&frame) = values.first_chunk::<4>() else {
            return Ok(false);
        };
        // Толще экрана рамок не бывает: мусор в свойстве не должен сломать расчёты.
        let frame = frame.map(|side| side.min(1000));
        Ok(std::mem::replace(&mut self.frame, frame) != frame)
    }

    /// Пропорции и наименьший размер для оконного менеджера; `at` — ещё и место.
    fn hint(&self, at: Option<Rect>) -> Result<(), Fail> {
        let now = at.map_or_else(|| self.outer(), Ok)?;
        let work = self.work(middle(now))?;
        // Наименьшее окно больше рабочей области менеджер вытянул бы за край.
        let least = shape(self.aspect, self.border(), work, self.dpi).min_size();
        let least = self.client_in(Rect::new(0, 0, least), work);
        // Наибольший общий множитель не нужен, но оба числа должны поместиться в знаковые 32 бита.
        let shift = u32::from(self.aspect.0.max(self.aspect.1) > i32::MAX as u32);
        let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let aspect = AspectRatio::new(side(self.aspect.0 >> shift).max(1), side(self.aspect.1 >> shift).max(1));
        let hints = WmSizeHints {
            // Место, заданное программой, многие менеджеры не учитывают.
            position: at.map(|at| (WmSizeHintsSpecification::UserSpecified, at.left, at.top)),
            size: at.map(|_| (WmSizeHintsSpecification::ProgramSpecified, side(self.client.0), side(self.client.1))),
            min_size: Some((side(least.0), side(least.1))),
            aspect: Some((aspect, aspect)),
            ..WmSizeHints::new()
        };
        hints.set_normal_hints(&self.conn, self.window)?;
        Ok(())
    }

    /// `at` — левый верхний угол рамки.
    fn configure(&mut self, at: Option<(i32, i32)>, size: (u32, u32)) -> Result<(), Fail> {
        let mut change = xproto::ConfigureWindowAux::new().width(size.0).height(size.1);
        if let Some((x, y)) = at {
            change = change.x(x).y(y);
        }
        self.conn.configure_window(self.window, &change)?;
        self.requested = size;
        Ok(())
    }

    /// Обычное окно принимает желаемый размер с нынешними пропорциями, развёрнутое и свёрнутое — когда вернётся.
    fn settle(&mut self) -> Result<(), Fail> {
        self.turned = self.track.folded;
        if self.track.folded {
            return Ok(());
        }
        let now = self.outer()?;
        let work = self.work(middle(now))?;
        let shape = shape(self.aspect, self.border(), work, self.dpi);
        let to = shape.wished(self.track.wish, now);
        let size = self.client_in(to, work);
        let moved = (to.left, to.top) != (now.left, now.top);
        // Пока на прежнюю просьбу нет ответа, `client` — размер до неё.
        let late = self.track.waits() && size != self.requested;
        let asks = moved || size != self.client || late;
        if asks {
            self.configure(moved.then_some((to.left, to.top)), size)?;
        }
        // Нужный размер уже есть, но на новые подсказки менеджер ещё может его сменить.
        self.ask(size, asks)
    }

    /// Занимает ли окно рабочую область так, как велит состояние `states`. Менеджер, который и развёрнутому окну хранит
    /// пропорции, заполняет только одну сторону.
    fn fills(&self, states: &[u32]) -> Result<bool, Fail> {
        let now = self.outer()?;
        let ((w, h), work) = (now.size(), self.work(middle(now))?.size());
        let full = states.contains(&self.atoms._NET_WM_STATE_FULLSCREEN);
        let wide = full || states.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_HORZ);
        let high = full || states.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_VERT);
        Ok(wide && w >= work.0 || high && h >= work.1)
    }

    fn read_state(&mut self) -> Result<(), Fail> {
        let atoms = &self.atoms;
        let states = self.values(self.window, atoms._NET_WM_STATE)?;
        // ICCCM: первое число WM_STATE, 3 — свёрнуто.
        let iconic = self.values(self.window, atoms.WM_STATE)?.first() == Some(&3);
        let hidden = iconic || states.contains(&atoms._NET_WM_STATE_HIDDEN);
        let large =
            [atoms._NET_WM_STATE_FULLSCREEN, atoms._NET_WM_STATE_MAXIMIZED_HORZ, atoms._NET_WM_STATE_MAXIMIZED_VERT];
        let folded = hidden || large.iter().any(|state| states.contains(state));
        self.dirty |= self.hidden && !hidden;
        self.hidden = hidden;
        // Развернули раньше, чем исполнили просьбу: она повторится после возврата.
        self.turned |= folded && !self.track.folded && self.track.waits();
        let filled = folded && !self.track.folded && self.fills(&states)?;
        self.track.fold(folded, filled, Instant::now());
        if self.turned && !folded {
            self.settle()?;
        }
        self.publish();
        Ok(())
    }

    /// Размер окна на сервере. События старше этого вопроса о размере уже ничего не скажут.
    fn measure(&mut self) -> Result<Option<(u32, u32)>, Fail> {
        let asked = self.conn.get_geometry(self.window)?;
        self.measured = asked.sequence_number();
        Ok(known(asked.reply())?.map(|at| (at.width.into(), at.height.into())))
    }

    fn resized(&mut self, size: (u32, u32)) {
        self.placed = true;
        self.track.resized(size, Instant::now());
        if size != self.client {
            self.client = size;
            self.dirty = true;
            self.publish();
        }
    }

    /// `at` — номер последнего запроса, который сервер выполнил до события; `false` — окна больше нет.
    fn event(&mut self, (event, at): (Event, SequenceNumber)) -> Result<bool, Fail> {
        match event {
            Event::ConfigureNotify(e) if e.window == self.window && at >= self.measured => {
                // Присланное менеджером значит «окно подвинуто» или «в размере отказано» (ICCCM 4.1.5), а размер в нём
                // бывает и чужим — окна, у которого раньше был этот номер. Настоящий знает сервер.
                let sent = e.response_type & 0x80 != 0;
                let size = if sent { self.measure()? } else { Some((e.width.into(), e.height.into())) };
                // До показа прежний размер — ещё не ответ: менеджер мог сначала подвинуть окно.
                if let Some(size) = size.filter(|&size| self.placed || size != NEW) {
                    self.resized(size);
                }
            }
            // Просьбы о размере и о показе менеджер получает по порядку: окно показано — размер уже настоящий, даже
            // если остался прежним.
            Event::MapNotify(e) if e.window == self.window && !self.placed => {
                if let Some(size) = self.measure()? {
                    self.resized(size);
                }
            }
            Event::Expose(e) => self.dirty |= e.count == 0,
            Event::ClientMessage(e) => {
                let close = [self.atoms.WM_PROTOCOLS, self.atoms.WM_DELETE_WINDOW];
                return Ok(!(e.format == 32 && [e.type_, e.data.as_data32()[0]] == close));
            }
            Event::DestroyNotify(e) => return Ok(e.window != self.window),
            Event::PropertyNotify(e) if e.window == self.window => {
                if e.atom == self.atoms._NET_FRAME_EXTENTS {
                    // Рамку узнали только сейчас: окно вместе с ней могло не поместиться.
                    if self.read_frame()? {
                        self.hint(None)?;
                        self.settle()?;
                    }
                } else if e.atom == self.atoms._NET_WM_STATE || e.atom == self.atoms.WM_STATE {
                    self.read_state()?;
                }
            }
            Event::PropertyNotify(e) if e.window == self.probe && e.atom == self.atoms._NET_FRAME_EXTENTS => {
                self.answered()?;
            }
            // Менеджер, похоже, сменился, и прежний на вопрос уже не ответит. Если же он тот же, ответ на старый вопрос
            // придёт о старом окне и за новый не сойдёт.
            Event::PropertyNotify(e) if e.window == self.root && e.atom == self.atoms._NET_SUPPORTED => {
                self.able = self.read_able()?;
                if self.asked == Some(true) {
                    self.probe = new_probe(&self.conn, self.root)?;
                    let managed = self.managed()?;
                    self.question(managed)?;
                }
            }
            Event::PropertyNotify(e) if e.window == self.root && e.atom == u32::from(AtomEnum::RESOURCE_MANAGER) => {
                let dpi = self.read_dpi()?;
                if dpi != self.dpi {
                    let from = std::mem::replace(&mut self.dpi, dpi);
                    self.track.rescale(dpi, from);
                    self.hint(None)?;
                    self.settle()?;
                    self.publish();
                }
            }
            // Ошибка запроса без ответа: картинка не поместилась в память сервера или окно уже закрыто. О втором
            // скажет DestroyNotify.
            _ => {}
        }
        Ok(true)
    }

    fn free_art(&mut self) -> Result<(), Fail> {
        if let Some(Art::Server { pixmap, source, .. }) = self.art.take() {
            self.conn.render_free_picture(source)?;
            self.conn.free_pixmap(pixmap)?;
        }
        Ok(())
    }

    fn accept(&mut self, frame: Frame) -> Result<(), Fail> {
        self.dirty = true;
        let Some(render) = &self.render else {
            self.art = Some(Art::Local(frame));
            return Ok(());
        };
        let (format, pad) = (render.format, render.pad);
        if let Some(Art::Server { number, size, pixmap, .. }) = &mut self.art
            && *size == frame.size
        {
            *number = frame.number;
            let pixmap = *pixmap;
            return self.upload(pixmap, 24, &frame.bgra, frame.size);
        }
        self.free_art()?;
        let (pixmap, source) = (self.conn.generate_id()?, self.conn.generate_id()?);
        let (w, h) = short(frame.size);
        self.conn.create_pixmap(24, pixmap, self.window, w, h)?;
        self.upload(pixmap, 24, &frame.bgra, frame.size)?;
        // За краем картинки — её крайние пиксели: иначе у растянутой края темнеют.
        let look = render::CreatePictureAux::new().repeat(pad.then_some(Repeat::PAD));
        self.conn.render_create_picture(source, pixmap, format, &look)?;
        self.art = Some(Art::Server { number: frame.number, size: frame.size, pixmap, source });
        Ok(())
    }

    /// Строками, сколько их помещается в один запрос.
    fn upload(&self, to: u32, depth: u8, bgra: &[u8], (w, h): (u32, u32)) -> Result<(), Fail> {
        let conn = &self.conn;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, to, &xproto::CreateGCAux::new())?;
        let swapped: Vec<u8>;
        let bgra = if conn.setup().image_byte_order == xproto::ImageOrder::MSB_FIRST {
            swapped = bgra.as_chunks::<4>().0.iter().flat_map(|px| [px[3], px[2], px[1], px[0]]).collect();
            &swapped
        } else {
            bgra
        };
        let stride = w as usize * 4;
        let rows = (conn.maximum_request_bytes().saturating_sub(64) / stride).clamp(1, h as usize);
        for (i, part) in bgra.chunks(rows * stride).enumerate() {
            let (y, high) = ((i * rows) as i16, (part.len() / stride) as u16);
            conn.put_image(xproto::ImageFormat::Z_PIXMAP, to, gc, w as u16, high, 0, y, 0, depth, part)?;
        }
        conn.free_gc(gc)?;
        Ok(())
    }

    fn paint(&mut self) -> Result<(), Fail> {
        self.dirty = false;
        let conn = &self.conn;
        let black = |at: &[Rect]| {
            let at: Vec<xproto::Rectangle> = at.iter().map(|&r| rectangle(r)).collect();
            conn.poly_fill_rectangle(self.window, self.gc, &at)
        };
        let Some(art) = &self.art else {
            // До первой картинки — чёрное, иначе в окне был бы мусор.
            black(&[Rect::new(0, 0, self.client)])?;
            return Ok(());
        };
        let to = picture(self.client, self.aspect);
        let at = rectangle(to);
        black(&fields(self.client, to))?;
        let (number, drawn) = match (art, &self.render) {
            (Art::Server { number, size, source, .. }, Some(render)) => {
                let step = |from: u32, to: u32| ((u64::from(from) << 16) / u64::from(to.max(1))) as i32;
                let transform = render::Transform {
                    matrix11: step(size.0, to.size().0),
                    matrix22: step(size.1, to.size().1),
                    matrix33: 1 << 16,
                    ..Default::default()
                };
                let filter: &[u8] = if *size == to.size() { b"nearest" } else { b"bilinear" };
                conn.render_set_picture_transform(*source, transform)?;
                conn.render_set_picture_filter(*source, filter, &[])?;
                let (from, to, none) = (*source, render.window, x11rb::NONE);
                let (w, h) = (at.width, at.height);
                (*number, conn.render_composite(PictOp::SRC, from, none, to, 0, 0, 0, 0, at.x, at.y, w, h)?)
            }
            (Art::Local(frame), _) => {
                let Some(image) = stretch(&frame.bgra, frame.size, to.size()) else {
                    return Ok(());
                };
                // Сначала в память сервера: картинка из нескольких запросов не должна появляться полосами.
                let pixmap = conn.generate_id()?;
                conn.create_pixmap(self.depth, pixmap, self.window, at.width, at.height)?;
                self.upload(pixmap, self.depth, &image, to.size())?;
                let drawn = conn.copy_area(pixmap, self.window, self.gc, 0, 0, at.x, at.y, at.width, at.height)?;
                conn.free_pixmap(pixmap)?;
                (frame.number, drawn)
            }
            (Art::Server { .. }, None) => return Ok(()),
        };
        // Ответ приходит, когда сервер всё выполнил, поэтому медленный сервер получает картинки не чаще, чем рисует.
        if known(drawn.check())?.is_some() && !self.hidden {
            self.shared.painted(number);
        }
        Ok(())
    }
}

impl Screen for Window {
    fn run(&mut self) -> Result<(), Fail> {
        loop {
            while let Some(event) = self.conn.poll_for_event_with_sequence()? {
                if !self.event(event)? {
                    return Ok(());
                }
            }
            let new = self.shared.take(!self.hidden);
            if new.close {
                self.conn.destroy_window(self.window)?;
                self.conn.flush()?;
                return Ok(());
            }
            if let Some(title) = new.title {
                self.set_title(&title)?;
            }
            if let Some(aspect) = new.aspect.filter(|&next| !same_aspect(next, self.aspect)) {
                self.aspect = aspect;
                self.hint(None)?;
                self.settle()?;
                self.publish();
                self.dirty = true;
            }
            if let Some(frame) = new.frame {
                self.accept(frame)?;
            }
            if self.dirty && !self.hidden {
                self.paint()?;
            }
            self.conn.flush()?;
            // Вместе с ответами могли прийти события: сокет о них уже не напомнит.
            if let Some(event) = self.conn.poll_for_event_with_sequence()? {
                if !self.event(event)? {
                    return Ok(());
                }
                continue;
            }
            self.shared.wait(self.conn.stream().stream.as_fd(), PollFlags::IN, true, None)?;
        }
    }
}

/// Номер окна, почти наверняка не тот, что был у недавно закрытого. Сервер отдаёт новому соединению номера прежнего, а менеджер
/// узнаёт о закрытии с опозданием: убирая старое окно, он задал бы его размер новому с тем же номером.
fn window_id(conn: &Conn) -> Result<u32, Fail> {
    static OPENED: AtomicU32 = AtomicU32::new(0);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis() as u32;
    // Гарантии нет: в одном процессе номер повторяется через 65536 шагов или если часы перевели назад, в разных —
    // если счётчик прежнего попал в разницу времени.
    let skip = now.wrapping_add(OPENED.fetch_add(1, Ordering::Relaxed)) % (1 << 16);
    for _ in 0..skip {
        conn.generate_id()?;
    }
    Ok(conn.generate_id()?)
}

/// Непоказанное окно для вопросов менеджеру. Закроется вместе с соединением.
fn new_probe(conn: &Conn, root: u32) -> Result<u32, Fail> {
    let (probe, class) = (conn.generate_id()?, xproto::WindowClass::INPUT_OUTPUT);
    let look = xproto::CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    let (depth, visual) = (x11rb::COPY_DEPTH_FROM_PARENT, x11rb::COPY_FROM_PARENT);
    conn.create_window(depth, probe, root, 0, 0, NEW.0 as u16, NEW.1 as u16, 0, class, visual, &look)?;
    Ok(probe)
}

/// Отказ в запросе — `None`, оборванное соединение — ошибка.
fn known<T>(reply: Result<T, ReplyError>) -> Result<Option<T>, Fail> {
    match reply {
        Ok(reply) => Ok(Some(reply)),
        Err(ReplyError::X11Error(_)) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Формат картинок x8r8g8b8, формат корневого визуала и умеет ли сервер продолжать картинку за край.
fn render_formats(conn: &Conn, visual: u32) -> Option<(u32, u32, bool)> {
    conn.extension_information(render::X11_EXTENSION_NAME).ok()??;
    let version = conn.render_query_version(0, 11).ok()?.reply().ok()?;
    let version = (version.major_version, version.minor_version);
    // Преобразование и фильтры — с 0.6.
    if version < (0, 6) {
        return None;
    }
    let all = conn.render_query_pict_formats().ok()?.reply().ok()?;
    let plain = all.formats.iter().find(|f| {
        let d = &f.direct;
        let shifts = (d.red_shift, d.green_shift, d.blue_shift);
        let masks = [d.red_mask, d.green_mask, d.blue_mask];
        f.type_ == PictType::DIRECT && f.depth == 24 && d.alpha_mask == 0 && shifts == (16, 8, 0) && masks == [0xff; 3]
    })?;
    let mut visuals = all.screens.iter().flat_map(|s| &s.depths).flat_map(|d| &d.visuals);
    let own = visuals.find(|v| v.visual == visual)?;
    Some((plain.id, own.format, version >= (0, 10)))
}

fn middle(at: Rect) -> (i32, i32) {
    let (w, h) = at.size();
    (at.left.saturating_add((w / 2) as i32), at.top.saturating_add((h / 2) as i32))
}

fn short((w, h): (u32, u32)) -> (u16, u16) {
    let side = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    (side(w), side(h))
}

fn rectangle(r: Rect) -> xproto::Rectangle {
    let (width, height) = short(r.size());
    xproto::Rectangle { x: r.left as i16, y: r.top as i16, width, height }
}

#[cfg(test)]
mod tests {
    use super::{ConnectAddress, addresses, parse_display};

    /// У `:7` два адреса; в отказе видны оба. Подключаться к ним в тестах нельзя, отказ приходит раньше.
    #[test]
    fn refusal_names_every_address() {
        let refusal = super::connect(":7", |stream| stream).expect_err("отказ").0;
        assert!(refusal.contains("/tmp/.X11-unix/X7: ") && refusal.contains("localhost:6007: "), "{refusal}");
    }

    /// Путь к сокету — это он сам, а не дисплей `:0`.
    #[test]
    fn socket_path_is_the_only_address() {
        let path = env!("CARGO_MANIFEST_DIR");
        for name in [path.to_owned(), format!("unix:{path}"), format!("{path}.1")] {
            let display = parse_display(Some(&name)).expect("адрес");
            assert_eq!(addresses(&display), [ConnectAddress::Socket(path.into())]);
        }
        let display = parse_display(Some(":7")).expect("адрес");
        assert_eq!(addresses(&display)[0], ConnectAddress::Socket("/tmp/.X11-unix/X7".into()));
    }
}
