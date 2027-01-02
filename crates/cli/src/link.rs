//! Конец сокета брокер ↔ движок (ADR 070): очередь записи кадров со своим потоком и ожидание
//! ответов по номеру запроса. Общий для брокера и движка; читает кадры владелец потока чтения
//! и отдаёт ответы в [`Link::deliver`].
//!
//! Отправка не пишет в сокет сама: кадр встаёт в очередь, пишет поток записи. Поэтому ни поток
//! чтения, ни задачи рантайма сети не блокируются на сокете, который другая сторона не читает.
//! Срок записи — [`WRITE_STALL`] без продвижения: дольше — сторона считается зависшей, связь
//! закрывается. Противодавление — [`Link::send_flow`] (тела потоков сети ждут места в очереди).
//! Очередь ограничена и без противодавления ([`QUEUE_MAX`], [`QUEUE_MAX_FRAMES`]): переполнение —
//! другая сторона не читает или засыпает запросами, связь считается порченой и закрывается.
//! Запросы другой стороны в полёте считает [`Gauge`] (сверх предела — ошибка запроса).
//! Запросы, которых страница вправе сделать сколько угодно, идут через [`Link::call_paced`]: в полёте их не больше
//! [`PACED_WINDOW`], остальные ждут на этой стороне и уходят по мере ответов в исходном порядке.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::frame::{Dec, Enc, Frame, MAX_FRAME, encode, kind};

/// Запись без продвижения дольше этого срока — другая сторона не читает: связь закрывается.
pub const WRITE_STALL: Duration = Duration::from_secs(10);
/// Очередь записи сверх этого объёма: [`Link::send_flow`] ждёт места.
pub const QUEUE_LIMIT: usize = 4 << 20;
/// Кадров в очереди сверх этого числа: [`Link::send_flow`] ждёт места (мелкие куски тела).
pub const QUEUE_LIMIT_FRAMES: usize = 4096;
/// Жёсткий предел байт очереди записи: противодавление (`QUEUE_LIMIT` + кадр, который его
/// перешагнул) и до четырёх наибольших кадров без противодавления (команды и ответы страниц).
/// Сверх — связь порчена и закрывается.
pub const QUEUE_MAX: usize = QUEUE_LIMIT + 4 * MAX_FRAME;
/// Жёсткий предел числа кадров очереди: `QUEUE_LIMIT_FRAMES` противодавления и ответы на
/// запросы в полёте (у брокера их не больше [`crate::broker::MAX_IN_FLIGHT`], по нескольку
/// кадров на запрос) с запасом. Сверх — связь порчена и закрывается.
pub const QUEUE_MAX_FRAMES: usize = 1 << 16;

/// Запросов [`Link::call_paced`] в полёте. Намного меньше [`crate::broker::MAX_IN_FLIGHT`]: предел брокера общий с
/// загрузками, а место там освобождается только после записи ответа.
pub const PACED_WINDOW: usize = 64;

/// Счёт запросов другой стороны в полёте с пределом.
pub struct Gauge {
    n: Arc<AtomicUsize>,
    max: usize,
}

/// Место в [`Gauge`]; освобождается при `Drop` (у кадра ответа — когда он записан или брошен).
pub struct Ticket(Arc<AtomicUsize>);

impl Gauge {
    pub fn new(max: usize) -> Gauge {
        Gauge { n: Arc::new(AtomicUsize::new(0)), max }
    }

    /// Место, если в полёте меньше предела.
    pub fn take(&self) -> Option<Ticket> {
        self.n.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < self.max).then_some(n + 1)).ok()?;
        Some(Ticket(self.n.clone()))
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.n.load(Ordering::Acquire)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Ошибка запроса к стороне, связь с которой кончилась.
pub(crate) const ENGINE_STOPPED: &str = "engine stopped";

/// Ошибка запроса с ответом: срок вышел или связь закрыта/отказ другой стороны.
#[derive(Debug, PartialEq)]
pub enum CallError {
    Timeout,
    Failed(String),
}

impl From<CallError> for String {
    fn from(e: CallError) -> String {
        match e {
            CallError::Timeout => "engine did not respond in time".into(),
            CallError::Failed(s) => s,
        }
    }
}

/// Ждущий ответа: тело или текст ошибки. Зовётся ответом, без замков; связь кончилась раньше — отбрасывается без вызова.
type Waiter = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

/// Кадр очереди [`Link::call_paced`]; без `done` — кадр без ответа, места в окне не занимает.
struct Paced {
    group: u32,
    id: u32,
    kind: u16,
    body: Vec<u8>,
    done: Option<Waiter>,
}

#[derive(Default)]
struct Pace {
    queue: VecDeque<Paced>,
    in_flight: usize,
    /// Один из потоков отправляет: порядок отправки — порядок очереди.
    sending: bool,
    closed: bool,
}

#[derive(Default)]
struct Queue {
    /// Кадры и места [`Gauge`], которые они держат до записи.
    frames: VecDeque<(Vec<u8>, Option<Ticket>)>,
    /// Байт в очереди и в записи.
    bytes: usize,
    /// Поток записи пишет кадр, взятый из очереди.
    writing: bool,
    closed: bool,
}

impl Queue {
    fn has_space(&self) -> bool {
        self.bytes < QUEUE_LIMIT && self.frames.len() < QUEUE_LIMIT_FRAMES
    }
}

pub struct Link {
    sock: UnixStream,
    q: Mutex<Queue>,
    /// Поток записи ждёт кадров; `flush` — опустошения.
    cv: Condvar,
    /// Задачи `send_flow` ждут места.
    space: tokio::sync::Notify,
    next: AtomicU32,
    /// Ждущие ответа; `None` — сокет закрыт, новых ожиданий нет.
    waiting: Mutex<Option<HashMap<u32, Waiter>>>,
    pace: Mutex<Pace>,
    /// [`Link::finish_paced`] ждёт конца запросов очереди.
    paced: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Link {
    pub fn new(sock: UnixStream) -> Result<Arc<Link>, String> {
        Link::with_stall(sock, WRITE_STALL)
    }

    /// Связь со сроком записи `stall` и её поток записи.
    pub fn with_stall(sock: UnixStream, stall: Duration) -> Result<Arc<Link>, String> {
        let w = sock.try_clone().map_err(|e| format!("engine link: {e}"))?;
        w.set_write_timeout(Some(stall)).map_err(|e| format!("engine link: {e}"))?;
        let link = Arc::new(Link {
            sock,
            q: Mutex::new(Queue::default()),
            cv: Condvar::new(),
            space: tokio::sync::Notify::new(),
            next: AtomicU32::new(1),
            waiting: Mutex::new(Some(HashMap::new())),
            pace: Mutex::default(),
            paced: Condvar::new(),
        });
        let l = link.clone();
        std::thread::Builder::new()
            .name("untra-link-write".into())
            .spawn(move || l.write_loop(w, stall))
            .map_err(|e| format!("engine link: {e}"))?;
        Ok(link)
    }

    fn write_loop(&self, mut w: UnixStream, stall: Duration) {
        loop {
            let (frame, _ticket) = {
                let mut q = lock(&self.q);
                loop {
                    if q.closed {
                        return;
                    }
                    if let Some(f) = q.frames.pop_front() {
                        q.writing = true;
                        break f;
                    }
                    q = self.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            let r = w.write_all(&frame);
            {
                let mut q = lock(&self.q);
                q.writing = false;
                q.bytes = q.bytes.saturating_sub(frame.len());
            }
            self.cv.notify_all();
            self.space.notify_waiters();
            if let Err(e) = r {
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                    eprintln!("untra: engine link: the other side has not read for {} s", stall.as_secs_f32());
                }
                // Разрыв или зависание: ждущие получают ошибку, поток чтения — конец потока.
                self.close();
                return;
            }
        }
    }

    /// Новый номер запроса этой стороны (не 0).
    pub fn id(&self) -> u32 {
        loop {
            let n = self.next.fetch_add(1, Ordering::Relaxed);
            if n != 0 {
                return n;
            }
        }
    }

    /// Кадр в очередь записи; не ждёт ни сокета, ни места. Переполнение очереди ([`QUEUE_MAX`],
    /// [`QUEUE_MAX_FRAMES`]) — связь порчена и закрывается.
    pub fn send(&self, id: u32, kind: u16, body: &[u8]) -> Result<(), String> {
        self.send_held(id, kind, body, None)
    }

    /// Как [`Link::send`]; `ticket` держится, пока кадр не записан или не брошен.
    fn send_held(&self, id: u32, kind: u16, body: &[u8], ticket: Option<Ticket>) -> Result<(), String> {
        let b = encode(id, kind, body).map_err(|e| format!("engine link: {e}"))?;
        let q = lock(&self.q);
        if q.closed {
            return Err(ENGINE_STOPPED.into());
        }
        self.push(q, b, ticket)
    }

    fn push(&self, mut q: std::sync::MutexGuard<'_, Queue>, b: Vec<u8>, ticket: Option<Ticket>) -> Result<(), String> {
        if q.bytes + b.len() > QUEUE_MAX || q.frames.len() >= QUEUE_MAX_FRAMES {
            drop(q);
            eprintln!("untra: engine link: write queue overflow, the other side does not read");
            self.close();
            return Err("engine link: write queue overflow".into());
        }
        q.bytes += b.len();
        q.frames.push_back((b, ticket));
        drop(q);
        self.cv.notify_all();
        Ok(())
    }

    #[cfg(test)]
    pub fn is_closed(&self) -> bool {
        lock(&self.q).closed
    }

    /// Байт и кадров в очереди записи.
    #[cfg(test)]
    pub fn queued(&self) -> (usize, usize) {
        let q = lock(&self.q);
        (q.bytes, q.frames.len())
    }

    /// Как [`Link::send`], но сначала ждёт, пока очередь не станет меньше [`QUEUE_LIMIT`] байт
    /// и [`QUEUE_LIMIT_FRAMES`] кадров:
    /// противодавление для задач рантайма (поток не блокируется). Проверка места и постановка
    /// в очередь — под одним замком.
    pub async fn send_flow(&self, id: u32, kind: u16, body: &[u8]) -> Result<(), String> {
        let b = encode(id, kind, body).map_err(|e| format!("engine link: {e}"))?;
        loop {
            let notified = self.space.notified();
            let mut notified = std::pin::pin!(notified);
            notified.as_mut().enable();
            {
                let q = lock(&self.q);
                if q.closed {
                    return Err(ENGINE_STOPPED.into());
                }
                if q.has_space() {
                    return self.push(q, b, None);
                }
            }
            notified.await;
        }
    }

    /// Есть ли в очереди место для [`Link::send_flow`]: он не ждал бы.
    pub fn has_space(&self) -> bool {
        lock(&self.q).has_space()
    }

    /// Очередь записана (или связь закрыта) не позже `wait`; `false` — срок вышел.
    pub fn flush(&self, wait: Duration) -> bool {
        let end = Instant::now() + wait;
        let mut q = lock(&self.q);
        while !q.closed && (q.writing || !q.frames.is_empty()) {
            let Some(left) = end.checked_duration_since(Instant::now()) else { return false };
            q = self.cv.wait_timeout(q, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    /// Запрос с ответом; `wait` — срок ответа, `None` — до ответа или закрытия связи.
    pub fn call(&self, kind: u16, body: &[u8], wait: Option<Duration>) -> Result<Vec<u8>, CallError> {
        let stopped = || CallError::Failed(ENGINE_STOPPED.into());
        let id = self.id();
        let (tx, rx) = channel();
        let waiter: Waiter = Box::new(move |r| {
            let _ = tx.send(r);
        });
        match lock(&self.waiting).as_mut() {
            Some(w) => w.insert(id, waiter),
            None => return Err(stopped()),
        };
        if let Err(e) = self.send(id, kind, body) {
            self.forget(id);
            return Err(CallError::Failed(e));
        }
        let r = match wait {
            None => rx.recv().map_err(|_| stopped())?,
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(r) => r,
                Err(RecvTimeoutError::Timeout) => {
                    self.forget(id);
                    return Err(CallError::Timeout);
                }
                Err(RecvTimeoutError::Disconnected) => return Err(stopped()),
            },
        };
        r.map_err(CallError::Failed)
    }

    /// Запрос, ответа на который поток не ждёт: `done` зовётся с ответом на потоке чтения кадров, ждать в нём других
    /// ответов нельзя. Обрыв связи (в том числе прежний) и отказ отправки — не ответ: `done` отброшен без вызова.
    /// Сверх [`PACED_WINDOW`] запрос ждёт в очереди; `group` — чей он.
    pub fn call_paced(self: &Arc<Self>, group: u32, kind: u16, body: Vec<u8>, done: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static) {
        self.enqueue(Paced { group, id: self.id(), kind, body, done: Some(Box::new(done)) });
    }

    /// Кадр без ответа в той же очереди: уходит после запросов, сделанных раньше него.
    pub fn send_paced(self: &Arc<Self>, group: u32, id: u32, kind: u16, body: Vec<u8>) {
        self.enqueue(Paced { group, id, kind, body, done: None });
    }

    /// Снять из очереди ещё не ушедший кадр `id`; `false` — его там нет.
    pub fn cancel_paced(&self, id: u32) -> bool {
        let mut p = lock(&self.pace);
        let found = p.queue.iter().position(|c| c.id == id).and_then(|i| p.queue.remove(i));
        drop(p);
        found.is_some()
    }

    /// Отбросить ждущие в очереди кадры, для которых `gone(group, kind)`, обработчики — без вызова.
    pub fn drop_paced(&self, gone: impl Fn(u32, u16) -> bool) {
        let mut p = lock(&self.pace);
        let (gone, kept): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut p.queue).into_iter().partition(|c| gone(c.group, c.kind));
        p.queue = kept;
        drop(p);
        // Без замков: обработчик при отбрасывании вправе звать связь.
        drop(gone);
    }

    /// На запросы очереди ответили все (или связь закрыта) не позже `wait`; `false` — срок вышел.
    pub fn finish_paced(&self, wait: Duration) -> bool {
        let busy = |p: &mut Pace| !p.closed && (p.in_flight > 0 || !p.queue.is_empty());
        let (p, _) = self.paced.wait_timeout_while(lock(&self.pace), wait, busy).unwrap_or_else(|e| e.into_inner());
        p.closed || (p.in_flight == 0 && p.queue.is_empty())
    }

    fn enqueue(self: &Arc<Self>, c: Paced) {
        {
            let mut p = lock(&self.pace);
            if p.closed {
                drop(p);
                return drop(c);
            }
            p.queue.push_back(c);
        }
        self.pump_paced();
    }

    /// Отправить из очереди всё, чему есть место в окне. Сокета не ждёт.
    fn pump_paced(self: &Arc<Self>) {
        let mut p = lock(&self.pace);
        if p.sending {
            return;
        }
        p.sending = true;
        while p.queue.front().is_some_and(|c| c.done.is_none() || p.in_flight < PACED_WINDOW) {
            let Some(c) = p.queue.pop_front() else { break };
            p.in_flight += usize::from(c.done.is_some());
            drop(p);
            // Переполнение очереди записи закрывает связь и берёт замок `pace`: отправка — без него.
            let refused = match c.done {
                Some(done) => !self.request(c.id, c.kind, &c.body, self.landing(done)),
                None => {
                    let _ = self.send(c.id, c.kind, &c.body);
                    false
                }
            };
            p = lock(&self.pace);
            p.in_flight -= usize::from(refused);
        }
        p.sending = false;
        drop(p);
        self.paced.notify_all();
    }

    /// Обработчик запроса из очереди: ответ (и ошибка) освобождает место следующему.
    fn landing(self: &Arc<Self>, done: Waiter) -> Waiter {
        // Не `Arc`: обработчик лежит в самой связи.
        let link = Arc::downgrade(self);
        Box::new(move |r| {
            if let Some(l) = link.upgrade() {
                lock(&l.pace).in_flight -= 1;
                l.pump_paced();
            }
            done(r);
        })
    }

    /// `false` — не отправлен, `done` отброшен без вызова.
    fn request(&self, id: u32, kind: u16, body: &[u8], done: Waiter) -> bool {
        match lock(&self.waiting).as_mut() {
            Some(w) => w.insert(id, done),
            None => return false,
        };
        let sent = self.send(id, kind, body).is_ok();
        if !sent {
            self.forget(id);
        }
        sent
    }

    fn forget(&self, id: u32) -> Option<Waiter> {
        lock(&self.waiting).as_mut().and_then(|w| w.remove(&id))
    }

    /// Ответ на запрос `id` другой стороны: `0` + тело или `1` + текст ошибки; `id` 0 — без ответа.
    pub fn reply(&self, id: u32, r: Result<Vec<u8>, String>) {
        self.reply_held(id, r, None);
    }

    /// Как [`Link::reply`]; `ticket` держится, пока ответ не записан или не брошен.
    pub fn reply_held(&self, id: u32, r: Result<Vec<u8>, String>, ticket: Option<Ticket>) {
        if id == 0 {
            return;
        }
        let body = match r {
            Ok(mut b) => {
                b.insert(0, 0);
                b
            }
            Err(e) => Enc::new().u8(1).str(&e).done(),
        };
        // Разрыв замечает поток чтения (конец потока).
        let _ = self.send_held(id, kind::REPLY, &body, ticket);
    }

    /// Кадр `REPLY` — ждущему его запросу.
    pub fn deliver(&self, f: Frame) {
        let Some(done) = self.forget(f.id) else { return };
        let r = match f.body.split_first() {
            Some((0, rest)) => Ok(rest.to_vec()),
            Some((1, rest)) => Err(Dec::new(rest).str().unwrap_or_else(|e| e)),
            _ => Err("malformed reply".into()),
        };
        done(r);
    }

    /// Связь закрыта: ждущие получают «engine stopped», новые запросы — сразу; очередь
    /// записи бросается, поток записи выходит.
    pub fn close(&self) {
        let waiting = lock(&self.waiting).take();
        let paced = {
            let mut p = lock(&self.pace);
            p.closed = true;
            std::mem::take(&mut p.queue)
        };
        {
            let mut q = lock(&self.q);
            q.closed = true;
            q.frames.clear();
            q.bytes = 0;
        }
        self.cv.notify_all();
        self.paced.notify_all();
        self.space.notify_waiters();
        let _ = self.sock.shutdown(Shutdown::Both);
        // Без замков: `call` видит брошенный канал («engine stopped»), `call_paced` ответа не получает.
        drop((waiting, paced));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::read_frame;

    #[test]
    fn call_without_deadline_waits_for_reply_or_close() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let link = Link::new(a).unwrap();
        let mut r = link.sock.try_clone().unwrap();
        let l = link.clone();
        std::thread::spawn(move || {
            while let Ok(Some(f)) = read_frame(&mut r) {
                l.deliver(f);
            }
        });
        // Другая сторона отвечает не сразу: ожидание без срока дожидается.
        let peer = std::thread::spawn(move || {
            let f = read_frame(&mut b).unwrap().unwrap();
            std::thread::sleep(Duration::from_millis(300));
            b.write_all(&encode(f.id, kind::REPLY, &[0, 42]).unwrap()).unwrap();
            let f = read_frame(&mut b).unwrap().unwrap();
            assert_eq!(f.kind, kind::PUMP);
            b
        });
        assert_eq!(link.call(kind::EVALUATE, &[], None).unwrap(), vec![42]);
        let l = link.clone();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            l.close();
        });
        assert_eq!(link.call(kind::PUMP, &[], None).unwrap_err(), CallError::Failed("engine stopped".into()));
        closer.join().unwrap();
        drop(peer.join().unwrap());
        assert!(link.send(0, kind::CLOSE, &[]).is_err());
    }

    /// Запрос с обработчиком: поток не ждёт, ответ доходит один раз; обрыв связи и отказ отправки обработчик отбрасывают
    /// без вызова, среди ждущих его не остаётся.
    #[test]
    fn call_paced_answers_or_drops() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let link = Link::new(a).unwrap();
        let (tx, rx) = channel();
        // Живых обработчиков — на один меньше.
        let held = Arc::new(());
        let ask = |name: &'static str| {
            let (tx, held) = (tx.clone(), held.clone());
            link.call_paced(1, kind::PUMP, Vec::new(), move |r| {
                tx.send((name, r)).unwrap();
                drop(held);
            });
        };
        ask("answered");
        ask("cut");
        let f = read_frame(&mut b).unwrap().unwrap();
        assert!(rx.try_recv().is_err());
        link.deliver(Frame { id: f.id, kind: kind::REPLY, body: vec![0, 42] });
        assert_eq!(rx.try_recv().unwrap(), ("answered", Ok(vec![42])));
        assert_eq!(Arc::strong_count(&held), 2);
        link.close();
        ask("late");
        assert!(rx.try_recv().is_err());
        assert_eq!(Arc::strong_count(&held), 1);
        assert!(lock(&link.waiting).is_none());
        // Кадр больше предела не отправить.
        let (a, _b) = UnixStream::pair().unwrap();
        let link = Link::new(a).unwrap();
        let (tx, rx) = channel();
        link.call_paced(1, kind::PUMP, vec![0; MAX_FRAME], move |r| tx.send(r).unwrap());
        assert_eq!(rx.try_recv().unwrap_err(), std::sync::mpsc::TryRecvError::Disconnected);
        assert!(lock(&link.waiting).as_ref().unwrap().is_empty());
        assert_eq!(lock(&link.pace).in_flight, 0);
    }

    /// Сверх окна запросы ждут здесь; из очереди их убирают снятие по номеру, удаление группы и обрыв связи.
    #[test]
    fn paced_queue_is_cleared_by_cancel_group_and_close() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let link = Link::new(a).unwrap();
        let held = Arc::new(());
        let ask = |group: u32| {
            let held = held.clone();
            link.call_paced(group, kind::PUMP, Vec::new(), move |_| drop(held));
        };
        let waiting = || lock(&link.pace).queue.iter().map(|c| c.group).collect::<Vec<_>>();
        for _ in 0..PACED_WINDOW {
            ask(1);
        }
        assert!(waiting().is_empty());
        ask(1);
        let id = link.id();
        link.send_paced(2, id, kind::CLOSE, Vec::new());
        ask(2);
        ask(1);
        ask(2);
        assert_eq!(waiting(), [1, 2, 2, 1, 2]);
        assert!(link.cancel_paced(id));
        assert!(!link.cancel_paced(id));
        link.drop_paced(|group, _| group == 2);
        assert_eq!(waiting(), [1, 1]);
        assert_eq!(Arc::strong_count(&held), 1 + PACED_WINDOW + 2);
        // Ответ, в том числе ошибка, пускает следующий запрос.
        for body in [vec![0], Enc::new().u8(1).str("refused").done()] {
            let f = read_frame(&mut b).unwrap().unwrap();
            link.deliver(Frame { id: f.id, kind: kind::REPLY, body });
        }
        assert!(waiting().is_empty());
        ask(1);
        assert_eq!(waiting(), [1]);
        link.close();
        ask(1);
        assert!(waiting().is_empty());
        assert_eq!(Arc::strong_count(&held), 1);
        assert!(link.finish_paced(Duration::ZERO));
    }

    /// Конец очереди: ждущие кадры нужного вида уходят все, прочие отброшены; ожидание кончается с последним ответом.
    #[test]
    fn finish_paced_waits_for_every_kept_request() {
        let (a, mut b) = UnixStream::pair().unwrap();
        b.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let link = Link::new(a).unwrap();
        assert!(link.finish_paced(Duration::ZERO));
        let (tx, rx) = channel();
        for i in 0..PACED_WINDOW * 3 {
            let tx = tx.clone();
            let k = if i % 2 == 0 { kind::PUMP } else { kind::CLOSE };
            link.call_paced(1, k, Vec::new(), move |_| tx.send(i).unwrap());
        }
        drop(tx);
        link.drop_paced(|_, k| k == kind::CLOSE);
        assert!(!link.finish_paced(Duration::ZERO));
        let l = link.clone();
        let wait = std::thread::spawn(move || (l.finish_paced(Duration::from_secs(20)), lock(&l.pace).in_flight));
        // Ушедшие сразу — оба вида, ждавшие — только оставленный.
        let kept = PACED_WINDOW * 2;
        for _ in 0..kept {
            let f = read_frame(&mut b).unwrap().unwrap();
            link.deliver(Frame { id: f.id, kind: kind::REPLY, body: vec![0] });
        }
        assert_eq!(wait.join().unwrap(), (true, 0));
        assert!(rx.iter().eq((0..PACED_WINDOW * 3).filter(|i| *i < PACED_WINDOW || i % 2 == 0)));
    }

    #[test]
    fn stalled_reader_closes_link_and_flow_waits_for_room() {
        let (a, b) = UnixStream::pair().unwrap();
        let link = Link::with_stall(a, Duration::from_millis(300)).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // Другая сторона не читает: очередь растёт до предела, дальше `send_flow` ждёт
        // и не блокирует рантайм (таймер рядом идёт).
        let chunk = vec![7u8; 1 << 20];
        let started = Instant::now();
        let r = rt.block_on(async {
            let tick = tokio::spawn(async { tokio::time::sleep(Duration::from_millis(50)).await });
            let mut sent = 0;
            let r = loop {
                match link.send_flow(1, kind::FETCH_CHUNK, &chunk).await {
                    Ok(()) => sent += 1,
                    Err(e) => break (sent, e),
                }
            };
            tick.await.unwrap();
            r
        });
        assert!(r.0 >= QUEUE_LIMIT >> 20 && r.0 < 64, "{r:?}");
        assert_eq!(r.1, "engine stopped");
        assert!(started.elapsed() < Duration::from_secs(5));
        // Связь закрыта сроком записи: отправка и запрос — сразу ошибка.
        assert!(link.send(0, kind::CLOSE, &[]).is_err());
        assert!(link.call(kind::OPEN, &[], None).is_err());
        drop(b);
    }

    /// Другая сторона не читает, а кадры без противодавления идут: очередь не растёт сверх
    /// [`QUEUE_MAX_FRAMES`] — связь закрывается, очередь бросается.
    #[test]
    fn queue_overflow_closes_link() {
        let (a, b) = UnixStream::pair().unwrap();
        let link = Link::with_stall(a, Duration::from_secs(60)).unwrap();
        let mut sent = 0;
        let e = loop {
            match link.send(0, kind::CONSOLE, &[0; 16]) {
                Ok(()) => sent += 1,
                Err(e) => break e,
            }
            assert!(link.queued().1 <= QUEUE_MAX_FRAMES);
            assert!(sent < 4 * QUEUE_MAX_FRAMES, "queue grows without bound");
        };
        assert_eq!(e, "engine link: write queue overflow");
        assert!(sent >= QUEUE_MAX_FRAMES);
        assert_eq!(link.queued(), (0, 0));
        assert!(link.send(0, kind::CONSOLE, &[]).is_err());
        assert!(link.call(kind::OPEN, &[], None).is_err());
        drop(b);
    }

    /// Место в полёте держит ответ до записи; сверх предела мест нет.
    #[test]
    fn gauge_ticket_lives_until_reply_is_written() {
        let g = Gauge::new(2);
        let t1 = g.take().unwrap();
        let _t2 = g.take().unwrap();
        assert!(g.take().is_none());
        drop(t1);
        let (a, mut b) = UnixStream::pair().unwrap();
        let link = Link::new(a).unwrap();
        // Кадр больше буфера сокета, другая сторона пока не читает: поток записи стоит на нём,
        // и ответ за ним заведомо не записан — место занято без гонки с потоком записи.
        link.send(0, kind::CONSOLE, &vec![0u8; 1 << 20]).unwrap();
        link.reply_held(7, Ok(vec![1]), g.take());
        assert!(g.take().is_none());
        assert_eq!(read_frame(&mut b).unwrap().unwrap().body.len(), 1 << 20);
        assert_eq!(read_frame(&mut b).unwrap().unwrap().id, 7);
        assert!(link.flush(Duration::from_secs(5)));
        let end = Instant::now() + Duration::from_secs(5);
        while g.count() > 1 && Instant::now() < end {
            std::thread::yield_now();
        }
        assert_eq!(g.count(), 1);
    }

    #[test]
    fn flush_waits_until_queue_is_written() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let link = Link::new(a).unwrap();
        link.send(0, kind::CLOSE, &vec![1u8; 1 << 20]).unwrap();
        let peer = std::thread::spawn(move || read_frame(&mut b).unwrap().unwrap().body.len());
        assert!(link.flush(Duration::from_secs(5)));
        assert_eq!(peer.join().unwrap(), 1 << 20);
    }
}
