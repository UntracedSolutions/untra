//! Окно Wayland. Корневая поверхность чёрная, на ней две подчинённые: картинка и, если рамку не рисует композитор,
//! полоса заголовка. Расчёты — в логических точках.

mod inbox;
mod mouse;
mod shm;
mod size;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::event::PollFlags;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::Mode;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;

use self::inbox::{Inbox, Output, States, Tick};
use self::mouse::Pointer;
use self::shm::Buffers;
use self::size::{Offer, Size};
use crate::bar::{self, Look, Text, span};
use crate::dial;
use crate::geom::{Rect, Shape, same_aspect};
use crate::place::{MAX_SIDE, picture, shape, whole_offset};
use crate::scale::{bytes, edged, fits, stretch};
use crate::window::{Fail, Frame, Screen, Shared, fail};

/// Рабочая область, пока композитор о ней ничего не сказал.
const ANY_ROOM: u32 = 32_767;

#[derive(Clone, Debug)]
pub(crate) struct Place {
    /// Сокет композитора.
    pub socket: PathBuf,
    /// Просить рамку у композитора.
    pub ask_frame: bool,
}

/// Соединение и очередь событий: ждёт так, что ожидание можно оборвать.
struct Link {
    conn: Connection,
    queue: EventQueue<Inbox>,
    inbox: Inbox,
    shared: Arc<Shared>,
    /// Не дольше этого ждать композитор, пока окно открывается.
    until: Option<Instant>,
}

impl Link {
    /// Отдаёт запросы и ждёт события, при `wake` — и новое от хозяина. `false` — композитор не читает: пока старое не
    /// ушло, новых запросов не добавляем.
    fn pump(&mut self, wake: bool) -> Result<bool, Fail> {
        let left = self.until.map(|until| until.saturating_duration_since(Instant::now()));
        if left.is_some_and(|left| left.is_zero()) {
            return Err(fail("the compositor does not answer"));
        }
        if self.queue.dispatch_pending(&mut self.inbox)? > 0 {
            return Ok(self.flush()?);
        }
        let clear = self.flush()?;
        let Some(read) = self.queue.prepare_read() else { return Ok(clear) };
        let flags = if clear { PollFlags::IN } else { PollFlags::IN | PollFlags::OUT };
        if self.shared.wait(read.connection_fd(), flags, wake && clear, left)? {
            match read.read() {
                Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                done => drop(done?),
            }
            self.queue.dispatch_pending(&mut self.inbox)?;
        }
        Ok(clear)
    }

    fn flush(&self) -> Result<bool, WaylandError> {
        match self.conn.flush() {
            Ok(()) => Ok(true),
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Композитор ответил на всё отправленное.
    fn sync(&mut self) -> Result<(), Fail> {
        self.inbox.synced = false;
        self.conn.display().sync(&self.queue.handle(), Tick::Sync);
        while !self.inbox.synced {
            self.pump(false)?;
        }
        Ok(())
    }

    fn bind<I: Proxy + 'static>(&self, registry: &WlRegistry, most: u32) -> Option<I>
    where
        Inbox: Dispatch<I, ()>,
    {
        let global = self.inbox.globals.iter().find(|g| g.interface == I::interface().name)?;
        Some(registry.bind(global.name, global.version.min(most), &self.queue.handle(), ()))
    }
}

/// Поверхность со своими картинками.
struct Surface {
    wl: WlSurface,
    viewport: Option<WpViewport>,
    buffers: Buffers,
}

impl Surface {
    fn attach(&self, buffer: &wayland_client::protocol::wl_buffer::WlBuffer) {
        self.wl.attach(Some(buffer), 0, 0);
        self.wl.damage(0, 0, i32::MAX, i32::MAX);
    }

    fn stretch_to(&self, (w, h): (u32, u32)) {
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(whole(w).max(1), whole(h).max(1));
        }
    }

    /// Показывать не весь буфер, а картинку внутри каймы из `edged`. Действует со следующим буфером.
    fn inside_edge(&self, size: Option<(u32, u32)>) {
        if let Some(viewport) = &self.viewport {
            // Четыре «−1» — буфер целиком.
            let (at, (w, h)) = size.map_or((-1.0, (-1.0, -1.0)), |(w, h)| (1.0, (w.into(), h.into())));
            viewport.set_source(at, at, w, h);
        }
    }
}

pub(crate) struct Window {
    link: Link,
    qh: QueueHandle<Inbox>,
    registry: WlRegistry,
    compositor: WlCompositor,
    shm: WlShm,
    viewporter: Option<WpViewporter>,
    cursors: Option<WpCursorShapeManagerV1>,
    seat: Option<WlSeat>,
    pointer: Option<Pointer>,

    root: Surface,
    art: Surface,
    art_at: WlSubsurface,
    strip: Surface,
    xdg: XdgSurface,
    top: XdgToplevel,

    aspect: (u32, u32),
    size: Size,
    states: States,
    /// Высота своей полосы сейчас, ноль — её нет.
    bar: u32,
    scale: u32,
    room: (u32, u32),
    look: Option<Look>,
    text: Option<Text>,
    /// Корневая поверхность уже с картинкой (при `wp_viewporter` одной на всё время).
    backed: bool,
    /// Последняя картинка: без `wp_viewporter` растягивать её приходится заново.
    frame: Option<Frame>,
    /// Композитор ещё не показал предыдущую.
    waiting: bool,
    /// Что перерисовать: расположение, полосу, картинку.
    moved: bool,
    redraw_bar: bool,
    redraw_art: bool,
}

impl Window {
    /// `limit` — сколько ждать композитор; без него — пока не оборвут.
    pub(crate) fn open(
        place: &Place,
        shared: Arc<Shared>,
        title: &str,
        want: (u32, u32),
        limit: Option<Duration>,
    ) -> Result<Window, Fail> {
        let until = limit.map(|limit| Instant::now() + limit);
        let conn = dial::wayland(&place.socket)?;
        let queue = conn.new_event_queue();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let mut link = Link { conn, queue, inbox: Inbox::new(), shared, until };
        link.sync()?;
        let missing = |what: &str| fail(format_args!("no {what}"));
        let compositor: WlCompositor = link.bind(&registry, 6).ok_or_else(|| missing("wl_compositor"))?;
        let layers: WlSubcompositor = link.bind(&registry, 1).ok_or_else(|| missing("wl_subcompositor"))?;
        let shm: WlShm = link.bind(&registry, 1).ok_or_else(|| missing("wl_shm"))?;
        let base: XdgWmBase = link.bind(&registry, 6).ok_or_else(|| missing("xdg_wm_base"))?;
        let viewporter: Option<WpViewporter> = link.bind(&registry, 1);
        let fractions: Option<WpFractionalScaleManagerV1> = link.bind(&registry, 1);
        let frames: Option<ZxdgDecorationManagerV1> = link.bind(&registry, 1);
        let cursors = link.bind(&registry, 1);
        let seat = link.bind(&registry, 5);

        let surface = || {
            let wl = compositor.create_surface(&qh, ());
            let viewport = viewporter.as_ref().map(|v| v.get_viewport(&wl, &qh, ()));
            Surface { wl, viewport, buffers: Buffers::new(Format::Xrgb8888) }
        };
        let (root, art, strip) = (surface(), surface(), surface());
        // Указатель видит одну корневую поверхность.
        let nothing = compositor.create_region(&qh, ());
        let layer = |child: &Surface| {
            child.wl.set_input_region(Some(&nothing));
            layers.get_subsurface(&child.wl, &root.wl, &qh, ())
        };
        let (art_at, _) = (layer(&art), layer(&strip));
        nothing.destroy();
        // Дробный масштаб без viewporter показать нечем.
        if let (Some(fractions), Some(_)) = (&fractions, &viewporter) {
            fractions.get_fractional_scale(&root.wl, &qh, ());
        }
        let xdg = base.get_xdg_surface(&root.wl, &qh, ());
        let top = xdg.get_toplevel(&qh, ());
        top.set_title(title.into());
        top.set_app_id("untra".into());
        if let (Some(frames), true) = (&frames, place.ask_frame) {
            frames.get_toplevel_decoration(&top, &qh, ()).set_mode(Mode::ServerSide);
        }
        root.wl.commit();

        let want = (want.0.max(1), want.1.max(1));
        let mut this = Window {
            link,
            qh,
            registry,
            compositor,
            shm,
            viewporter,
            cursors,
            seat,
            pointer: None,
            root,
            art,
            art_at,
            strip,
            xdg,
            top,
            aspect: want,
            size: Size::new(want),
            states: States::default(),
            bar: 0,
            scale: 120,
            room: (ANY_ROOM, ANY_ROOM),
            look: None,
            text: None,
            backed: false,
            frame: None,
            waiting: false,
            moved: false,
            redraw_bar: false,
            redraw_art: false,
        };
        this.globals();
        this.link.sync()?;
        while this.link.inbox.configure.is_none() {
            this.link.pump(false)?;
        }
        this.answer()?;
        this.draw()?;
        // Масштаб многие сообщают, только когда окно уже на экране.
        this.link.sync()?;
        this.answer()?;
        this.draw()?;
        this.publish();
        this.link.until = None;
        Ok(this)
    }

    /// Экраны появляются и исчезают и после открытия окна.
    fn globals(&mut self) {
        let inbox = &mut self.link.inbox;
        for global in inbox.globals.drain(..).filter(|g| g.interface == "wl_output") {
            let wl = self.registry.bind(global.name, global.version.min(2), &self.qh, ());
            inbox.outputs.push(Output { wl, name: global.name, mode: (0, 0), scale: 1, entered: false });
        }
        for name in inbox.gone.drain(..) {
            inbox.outputs.retain(|o| o.name != name);
        }
    }

    /// Экран с окном, а пока композитор его не назвал — первый.
    fn output(&self) -> Option<&Output> {
        let all = &self.link.inbox.outputs;
        all.iter().filter(|o| o.entered).max_by_key(|o| o.scale).or(all.first())
    }

    fn measure(&self) -> (u32, (u32, u32)) {
        let inbox = &self.link.inbox;
        let output = self.output();
        let whole = inbox.whole.or(output.map(|o| o.scale)).unwrap_or(1).clamp(1, 16) * 120;
        let scale = inbox.fraction.map_or(whole, |scale| scale.clamp(12, 16 * 120));
        // Без viewporter целый масштаб ставится самой поверхности, а это умеют не все версии.
        let scale = if self.viewporter.is_none() && self.root.wl.version() < 3 { 120 } else { scale };
        let logical = |v: u32| u32::try_from(u64::from(v) * 120 / u64::from(scale)).unwrap_or(ANY_ROOM);
        let room = [inbox.bounds, output.map_or((0, 0), |o| (logical(o.mode.0), logical(o.mode.1)))];
        let room = room.into_iter().find(|r| r.0 > 0 && r.1 > 0).unwrap_or((ANY_ROOM, ANY_ROOM));
        (scale, room)
    }

    /// Правила размера, который окно выбирает само. Толщину рамки композитор не сообщает, а `configure_bounds` у иных —
    /// весь экран, поэтому под неё остаётся столько же места, сколько занимает своя полоса.
    fn shape(&self) -> Shape {
        let spare = bar::HEIGHT - self.bar.min(bar::HEIGHT);
        let room = (self.room.0, self.room.1.saturating_sub(spare).max(1));
        shape(self.aspect, (0, self.bar), Rect::new(0, 0, room), 96)
    }

    /// Отвечает на `configure` и смену масштаба.
    fn answer(&mut self) -> Result<(), Fail> {
        self.globals();
        let (scale, room) = self.measure();
        self.room = room;
        if scale != self.scale {
            self.scale = scale;
            (self.moved, self.redraw_bar) = (true, true);
        }
        let inbox = &mut self.link.inbox;
        let Some(serial) = inbox.configure.take() else { return Ok(()) };
        self.states = inbox.states;
        // Развёрнутому окну размер навязан, но под него заводится память.
        let size = (inbox.size.0.min(MAX_SIDE), inbox.size.1.min(MAX_SIDE));
        let offer = Offer { size, exact: inbox.states.large, resizing: inbox.states.resizing };
        let bar = if inbox.framed || self.states.fullscreen { 0 } else { bar::HEIGHT };
        let other_bar = std::mem::replace(&mut self.bar, bar) != bar;
        self.xdg.ack_configure(serial);
        let shape = self.shape();
        if other_bar {
            self.least(&shape);
            self.size.reshape(&shape);
        }
        self.size.offered(offer, &shape, bar);
        (self.moved, self.redraw_bar) = (true, true);
        Ok(())
    }

    /// Наименьший размер для композитора.
    fn least(&self, shape: &Shape) {
        let (w, h) = shape.min_size();
        self.top.set_min_size(whole(w), whole(h));
    }

    /// Место картинки под полосой: посередине, но с целого пикселя экрана, иначе композитор её пересчитает.
    fn inner(&self) -> Rect {
        let room = (self.size.window.0, self.size.window.1.saturating_sub(self.bar).max(1));
        let inner = picture(room, self.aspect);
        let (size, side) = (inner.size(), |v: i32| u32::try_from(v).unwrap_or(0));
        let left = whole_offset(side(inner.left), room.0.saturating_sub(size.0), 0, self.scale);
        let top = whole_offset(side(inner.top), room.1.saturating_sub(size.1), self.bar, self.scale);
        Rect::new(whole(left), whole(top), size)
    }

    /// Размер картинки в пикселях экрана.
    fn art_size(&self) -> (u32, u32) {
        let (at, side) = (self.inner(), |v: i32| u32::try_from(v).unwrap_or(0));
        let (w, h) = at.size();
        let top = side(at.top).saturating_add(self.bar);
        (span(side(at.left), w, self.scale).max(1), span(top, h, self.scale).max(1))
    }

    fn publish(&self) {
        let size = if self.states.suspended { (0, 0) } else { self.art_size() };
        let room = (self.bar > 0).then(|| self.look().room());
        self.link.shared.publish(size, (self.scale * 4 + 2) / 5, room);
    }

    fn look(&self) -> Look {
        let can = self.link.inbox.abilities;
        Look {
            width: self.size.window.0,
            scale: self.scale,
            active: self.states.active,
            large: self.states.large,
            minimize: can.minimize,
            maximize: can.maximize,
            hot: self.pointer.as_ref().and_then(Pointer::hot),
        }
    }

    /// Отдаёт композитору всё изменившееся одним разом.
    fn draw(&mut self) -> Result<(), Fail> {
        let mut commit = false;
        if std::mem::take(&mut self.moved) {
            commit = true;
            let (window, inner) = (self.size.window, self.inner());
            self.xdg.set_window_geometry(0, 0, whole(window.0), whole(window.1));
            self.back(window)?;
            self.art_at.set_position(inner.left, inner.top.saturating_add(whole(self.bar)));
            self.art.stretch_to(inner.size());
            self.art.wl.commit();
            self.redraw_art |= self.viewporter.is_none() && self.frame.is_some();
            self.publish();
        }
        if std::mem::take(&mut self.redraw_bar) {
            commit |= self.draw_bar()?;
        }
        if self.redraw_art {
            commit |= self.draw_art()?;
        }
        if commit {
            self.root.wl.commit();
        }
        Ok(())
    }

    /// Чёрное под всем окном.
    fn back(&mut self, window: (u32, u32)) -> Result<(), Fail> {
        self.root.stretch_to(window);
        // Точка в кайме, как у растянутой картинки: иначе у краёв окна просвечивал бы рабочий стол.
        let size = if self.viewporter.is_some() { (3, 3) } else { window };
        if self.backed && self.viewporter.is_some() {
            return Ok(());
        }
        let Some(bytes) = bytes(size).filter(|_| fits(size)) else { return Ok(()) };
        match self.root.buffers.fill(&self.shm, &self.qh, size, &vec![0; bytes])? {
            Some(buffer) => {
                self.root.inside_edge(Some((1, 1)));
                self.root.attach(&buffer);
                self.backed = true;
            }
            // Все заняты: повторить, когда освободится.
            None => self.moved = true,
        }
        Ok(())
    }

    fn draw_bar(&mut self) -> Result<bool, Fail> {
        let look = (self.bar > 0).then(|| self.look());
        let Some(look) = look else {
            if self.look.take().is_some() {
                self.strip.wl.attach(None, 0, 0);
                self.strip.wl.commit();
                self.publish();
                return Ok(true);
            }
            return Ok(false);
        };
        let (size, bgra) = look.draw(self.text.as_ref());
        let Some(buffer) = self.strip.buffers.fill(&self.shm, &self.qh, size, &bgra)? else {
            self.redraw_bar = true;
            return Ok(false);
        };
        if self.viewporter.is_none() {
            self.strip.wl.set_buffer_scale(whole(self.scale / 120));
        }
        self.strip.stretch_to((look.width, bar::HEIGHT));
        self.strip.attach(&buffer);
        self.strip.wl.commit();
        self.look = Some(look);
        self.publish();
        Ok(true)
    }

    fn draw_art(&mut self) -> Result<bool, Fail> {
        let Some(frame) = &self.frame else {
            self.redraw_art = false;
            return Ok(false);
        };
        let number = frame.number;
        let to = self.art_size();
        let mut edge = None;
        let buffer = if self.viewporter.is_some() {
            // Что за краем растянутой картинки, решает композитор: у pixman там прозрачно, и край темнеет.
            let around = if frame.size == to { None } else { edged(&frame.bgra, frame.size) };
            let (size, bgra) = match &around {
                Some((size, bgra)) if fits(*size) => {
                    edge = Some(frame.size);
                    (*size, bgra)
                }
                _ => (frame.size, &frame.bgra),
            };
            self.art.buffers.fill(&self.shm, &self.qh, size, bgra)?
        } else {
            if !self.art.buffers.free() {
                return Ok(false);
            }
            match fits(to).then(|| stretch(&frame.bgra, frame.size, to)).flatten() {
                Some(image) => self.art.buffers.fill(&self.shm, &self.qh, to, &image)?,
                None => None,
            }
        };
        self.redraw_art = false;
        if self.viewporter.is_some() {
            // Дальше растягивает композитор, своя копия не нужна.
            self.frame = None;
        }
        // Картинка не помещается в протокол.
        let Some(buffer) = buffer else { return Ok(false) };
        if self.viewporter.is_none() {
            self.art.wl.set_buffer_scale(whole(self.scale / 120));
        }
        self.art.inside_edge(edge);
        self.art.attach(&buffer);
        self.art.wl.frame(&self.qh, Tick::Shown(number));
        self.art.wl.commit();
        self.waiting = true;
        Ok(true)
    }

    /// `false` — окно закрыто.
    fn step(&mut self) -> Result<bool, Fail> {
        for buffer in std::mem::take(&mut self.link.inbox.released) {
            for surface in [&mut self.root, &mut self.art, &mut self.strip] {
                surface.buffers.released(&buffer);
            }
            if let Some(pointer) = &mut self.pointer {
                pointer.released(&buffer);
            }
        }
        if let Some(number) = self.link.inbox.shown.take() {
            self.waiting = false;
            self.link.shared.painted(number);
        }
        self.answer()?;
        self.mouse()?;
        if self.link.inbox.close {
            return Ok(false);
        }
        let ready = !self.states.suspended && !self.waiting && !self.redraw_art && self.art.buffers.free();
        let new = self.link.shared.take(ready);
        if new.close {
            return Ok(false);
        }
        if let Some(title) = new.title {
            self.top.set_title(title);
        }
        if let Some(text) = new.caption {
            (self.text, self.redraw_bar) = (Some(text), true);
        }
        if let Some(aspect) = new.aspect.filter(|&next| !same_aspect(next, self.aspect)) {
            self.aspect = aspect;
            let shape = self.shape();
            self.least(&shape);
            self.size.reshape(&shape);
            (self.moved, self.redraw_bar) = (true, true);
        }
        if let Some(frame) = new.frame {
            (self.frame, self.redraw_art) = (Some(frame), true);
        }
        self.draw()?;
        Ok(true)
    }
}

impl Screen for Window {
    fn run(&mut self) -> Result<(), Fail> {
        let mut clear = true;
        loop {
            if clear && !self.step()? {
                return Ok(());
            }
            clear = self.link.pump(true)?;
        }
    }
}

/// Размеры окна не больше `ANY_ROOM`, но протокол знаковый.
fn whole(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}
