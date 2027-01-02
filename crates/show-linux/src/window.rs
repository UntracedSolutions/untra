//! Окно для вызывающего: состояние под коротким замком и поток, который говорит с сервером.

use std::fmt::Display;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};

use crate::bar::Text;
use crate::geom::title;
use crate::place::MAX_SIDE;
use crate::{scale, wayland, x11};

/// Ошибка потока окна. Хозяину важен только текст отказа в `open`; дальше любая ошибка закрывает окно.
#[derive(Debug)]
pub(crate) struct Fail(pub String);

impl<E: std::error::Error> From<E> for Fail {
    fn from(e: E) -> Fail {
        Fail(e.to_string())
    }
}

pub(crate) fn fail(what: impl Display) -> Fail {
    Fail(what.to_string())
}

pub(crate) struct Frame {
    /// Какая по счёту отдана в `present`.
    pub number: u64,
    pub size: (u32, u32),
    pub bgra: Vec<u8>,
}

#[derive(Default)]
struct State {
    frame: Option<Frame>,
    /// Сколько картинок отдано в `present`, включая пропущенные.
    presented: u64,
    /// Номер последней нарисованной картинки и, если просили, когда нарисованы ещё не забранные.
    painted: u64,
    paints: Option<Vec<(u64, Instant)>>,
    title: Option<String>,
    aspect: Option<(u32, u32)>,
    size: (u32, u32),
    /// Все значения `size`.
    #[cfg(test)]
    sizes: Vec<(u32, u32)>,
    dpi: u32,
    /// Место под текст в своей полосе заголовка и сам текст.
    caption_room: Option<(u32, u32)>,
    caption: Option<Text>,
    /// Сигнал уже подан и не принят: зависшее окно их не копит.
    posted: bool,
    close: bool,
    closed: bool,
    done: bool,
}

/// Что изменилось с прошлого раза.
pub(crate) struct Update {
    pub frame: Option<Frame>,
    pub title: Option<String>,
    pub aspect: Option<(u32, u32)>,
    pub caption: Option<Text>,
    pub close: bool,
}

/// `eventfd`: поднятый виден в `poll`, подача не ждёт.
struct Signal(OwnedFd);

impl Signal {
    fn new() -> io::Result<Signal> {
        Ok(Signal(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?))
    }

    fn raise(&self) {
        let _ = rustix::io::write(&self.0, &1u64.to_ne_bytes());
    }

    fn clear(&self) {
        let _ = rustix::io::read(&self.0, &mut [0; 8]);
    }
}

pub(crate) struct Shared {
    state: Mutex<State>,
    done: Condvar,
    /// В `State` есть новое.
    wake: Signal,
    /// Ждать сервер больше незачем: любое ожидание потока окна кончается ошибкой. Не снимается.
    cut: Signal,
}

impl Shared {
    fn new() -> io::Result<Shared> {
        let state = Mutex::new(State { dpi: 96, ..State::default() });
        Ok(Shared { state, done: Condvar::new(), wake: Signal::new()?, cut: Signal::new()? })
    }

    /// Под замком нет обращений к серверу.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut st = self.lock();
        if st.closed {
            return;
        }
        change(&mut st);
        if !st.posted {
            st.posted = true;
            self.wake.raise();
        }
    }

    /// Забирает новое. Картинку — только если её есть где показать: до тех пор хранится последняя.
    pub(crate) fn take(&self, visible: bool) -> Update {
        self.wake.clear();
        let mut st = self.lock();
        st.posted = false;
        let frame = if visible { st.frame.take() } else { None };
        Update { frame, title: st.title.take(), aspect: st.aspect.take(), caption: st.caption.take(), close: st.close }
    }

    pub(crate) fn publish(&self, size: (u32, u32), dpi: u32, caption_room: Option<(u32, u32)>) {
        let mut st = self.lock();
        (st.size, st.dpi, st.caption_room) = (size, dpi, caption_room);
        #[cfg(test)]
        st.sizes.push(size);
    }

    /// Картинка на экране. Та же ещё раз (окно тянут, открыли из-под другого) — не в счёт.
    pub(crate) fn painted(&self, number: u64) {
        let mut st = self.lock();
        if number > st.painted {
            st.painted = number;
            if let Some(paints) = &mut st.paints {
                paints.push((number, Instant::now()));
            }
        }
    }

    /// Ждёт сокет, новое в `State` (при `wake`) или срок. `Ok(true)` — сокет готов или оборван.
    pub(crate) fn wait(
        &self,
        socket: BorrowedFd<'_>,
        flags: PollFlags,
        wake: bool,
        limit: Option<Duration>,
    ) -> io::Result<bool> {
        let until = limit.map(|limit| Instant::now() + limit);
        loop {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            let left = left.and_then(|left| Timespec::try_from(left).ok());
            let mut fds = [
                PollFd::from_borrowed_fd(socket, flags),
                PollFd::from_borrowed_fd(self.cut.0.as_fd(), PollFlags::IN),
                PollFd::from_borrowed_fd(self.wake.0.as_fd(), if wake { PollFlags::IN } else { PollFlags::empty() }),
            ];
            match poll(&mut fds, left.as_ref()) {
                Ok(_) if !fds[1].revents().is_empty() => return Err(io::ErrorKind::TimedOut.into()),
                Ok(_) => return Ok(!fds[0].revents().is_empty()),
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

/// Конец потока окна при любом исходе, включая панику.
struct Done(Arc<Shared>);

impl Drop for Done {
    fn drop(&mut self) {
        let mut st = self.0.lock();
        (st.closed, st.done, st.size, st.caption_room, st.frame) = (true, true, (0, 0), None, None);
        self.0.done.notify_all();
    }
}

/// Открытое окно на своём потоке.
pub(crate) trait Screen {
    /// До закрытия окна или обрыва соединения.
    fn run(&mut self) -> Result<(), Fail>;
}

/// Где искать сервер.
#[derive(Clone, Debug, Default)]
pub(crate) struct Places {
    pub wayland: Option<wayland::Place>,
    /// Значение `DISPLAY`.
    pub x11: Option<String>,
}

impl Places {
    fn from_env() -> Places {
        let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let named = || {
            let (name, dir) = (PathBuf::from(set("WAYLAND_DISPLAY")?), set("XDG_RUNTIME_DIR"));
            // Полный путь остаётся собой.
            Some(dir.map(|dir| PathBuf::from(dir).join(&name)).unwrap_or(name))
        };
        Places {
            wayland: named().map(|socket| wayland::Place { socket, ask_frame: true }),
            x11: std::env::var("DISPLAY").ok().filter(|name| !name.is_empty()),
        }
    }

    /// Имена для отказа.
    fn names(&self) -> String {
        let wayland = self.wayland.as_ref().map(|place| format!("Wayland display {}", place.socket.display()));
        let x11 = self.x11.as_ref().map(|name| format!("X11 display {name}"));
        wayland.into_iter().chain(x11).collect::<Vec<_>>().join(", ")
    }

    /// Wayland, если он есть и окно на нём открылось, иначе X11; `limit` — срок на всё.
    fn open(
        &self,
        shared: &Arc<Shared>,
        title: &str,
        want: (u32, u32),
        limit: Duration,
    ) -> Result<Box<dyn Screen>, Fail> {
        let mut refused = Vec::new();
        if let Some(place) = &self.wayland {
            // Молчащий композитор не должен отнять всё время у рабочего X11.
            let limit = self.x11.is_some().then_some(limit / 2);
            match wayland::Window::open(place, shared.clone(), title, want, limit) {
                Ok(window) => return Ok(Box::new(window)),
                Err(e) => refused.push(format!("Wayland display {}: {}", place.socket.display(), e.0)),
            }
        }
        if let Some(name) = &self.x11 {
            match x11::Window::open(name, shared.clone(), title, want) {
                Ok(window) => return Ok(Box::new(window)),
                Err(e) => refused.push(format!("X11 display {name}: {}", e.0)),
            }
        }
        Err(if refused.is_empty() {
            fail("no display: neither WAYLAND_DISPLAY nor DISPLAY is set")
        } else {
            fail(refused.join("; "))
        })
    }
}

/// Сколько ждать поток окна.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub open: Duration,
    pub close: Duration,
}

const LIMITS: Limits = Limits { open: Duration::from_secs(10), close: Duration::from_secs(2) };

/// Окно просмотра. Методы не ждут поток окна; `Drop` закрывает окно и ждёт поток не дольше двух секунд.
pub struct Window {
    shared: Arc<Shared>,
    close_limit: Duration,
}

impl Window {
    /// Открывает окно, не забирая фокус. Размер — клиентская область в точках 96 DPI: умножается на масштаб экрана;
    /// окно с рамкой не помещается в рабочую область — меньше, с теми же пропорциями.
    pub fn open(title: &str, width: u32, height: u32) -> Result<Window, String> {
        Window::open_at(Places::from_env(), title, (width, height), LIMITS)
    }

    pub(crate) fn open_at(places: Places, name: &str, want: (u32, u32), limits: Limits) -> Result<Window, String> {
        let shared = Arc::new(Shared::new().map_err(|e| format!("eventfd: {e}"))?);
        // Без буфера: поток узнаёт, что его не дождались, и сам убирает окно.
        let (tx, rx) = sync_channel(0);
        let (theirs, name, asked) = (shared.clone(), title(name), places.names());
        std::thread::Builder::new()
            .name("untra-show".into())
            .spawn(move || run(&theirs, &places, &name, want, limits.open, &tx))
            .map_err(|e| format!("window thread: {e}"))?;
        match rx.recv_timeout(limits.open) {
            Ok(opened) => opened.map(|()| Window { shared, close_limit: limits.close }),
            Err(e) => {
                shared.cut.raise();
                Err(format!("window thread: {e} ({asked})"))
            }
        }
    }

    /// Новая картинка: BGRA сверху вниз без отступов между строками. Неверные размеры или длина — пропуск.
    pub fn present(&self, width: u32, height: u32, bgra: Vec<u8>) {
        let (sides, size) = (1..=MAX_SIDE, (width, height));
        if sides.contains(&width) && sides.contains(&height) && scale::bytes(size) == Some(bgra.len()) {
            self.shared.update(|st| {
                st.presented += 1;
                st.frame = Some(Frame { number: st.presented, size, bgra });
            });
        } else {
            self.shared.lock().presented += 1;
        }
    }

    /// С этого вызова окно запоминает, когда нарисовало каждую картинку: их забирает [`Window::painted`].
    pub fn time_paints(&self) {
        self.shared.lock().paints = Some(Vec::new());
    }

    /// Нарисованное с прошлого вызова: какая по счёту картинка из отданных в `present` и когда сервер впервые её
    /// нарисовал. Номера только растут; пропущенный — картинку сменила следующая. Без `time_paints` — пусто.
    pub fn painted(&self) -> Vec<(u64, Instant)> {
        self.shared.lock().paints.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub fn set_title(&self, name: &str) {
        let name = title(name);
        self.shared.update(|st| st.title = Some(name));
    }

    /// Клиентская область принимает пропорции `width:height` при ширине, которую задал `open` или пользователь; не
    /// помещается в рабочую область — меньше, но сама ширина запоминается. Те же пропорции или нулевая сторона —
    /// ничего.
    pub fn set_aspect(&self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.shared.update(|st| st.aspect = Some((width, height)));
        }
    }

    /// Область картинки в физических пикселях; свёрнутое или закрытое окно — `(0, 0)`.
    pub fn size(&self) -> (u32, u32) {
        self.shared.lock().size
    }

    /// Точек на дюйм у экрана, где сейчас окно: 96 — масштаб 100 %. У закрытого окна — последнее значение.
    pub fn dpi(&self) -> u32 {
        self.shared.lock().dpi
    }

    /// Место под текст заголовка в пикселях, если полосу заголовка окно рисует само: рамку даёт не всякий композитор
    /// Wayland. Шрифтов у окна нет — текст рисует вызывающий и отдаёт в [`Window::set_caption`]; место меняется вместе
    /// с размером окна и масштабом. `None` — рисовать нечего.
    pub fn caption(&self) -> Option<(u32, u32)> {
        self.shared.lock().caption_room
    }

    /// Картинка текста для своей полосы: степень покрытия каждой точки, строки сверху вниз без отступов. По высоте —
    /// посередине, лишнее справа отрезается; цвет выбирает окно. Неверная длина — пропуск.
    pub fn set_caption(&self, width: u32, height: u32, coverage: Vec<u8>) {
        if u64::from(width) * u64::from(height) == coverage.len() as u64 {
            self.shared.update(|st| st.caption = Some(Text { size: (width, height), coverage }));
        }
    }

    /// Всё, что отдавал и мог отдать `size` у открытого окна.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> Vec<(u32, u32)> {
        self.shared.lock().sizes.clone()
    }

    pub fn closed(&self) -> bool {
        self.shared.lock().closed
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.shared.update(|st| st.close = true);
        let waited = self.shared.done.wait_timeout_while(self.shared.lock(), self.close_limit, |st| !st.done);
        drop(waited);
        // Сервер завис — поток его не дождётся; иначе потока уже нет.
        self.shared.cut.raise();
    }
}

fn run(
    shared: &Arc<Shared>,
    places: &Places,
    title: &str,
    want: (u32, u32),
    limit: Duration,
    tx: &SyncSender<Result<(), String>>,
) {
    let _done = Done(shared.clone());
    match places.open(shared, title, want, limit) {
        Ok(mut screen) => {
            if tx.send(Ok(())).is_ok() {
                // Ошибка — оборванное соединение: окна больше нет, об этом скажет `closed`.
                let _ = screen.run();
            }
        }
        Err(e) => drop(tx.send(Err(e.0))),
    }
}
