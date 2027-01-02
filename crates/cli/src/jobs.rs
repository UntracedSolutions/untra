//! Очередь заданий потока страницы. Между заданиями поток крутит цикл событий отрезками; отрезок, который ждёт
//! доставок (открытый сокет, идущая загрузка), отправка задания прерывает — иначе каждая команда ждала бы его конца.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvError, RecvTimeoutError, SendError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use untra_page::LoopWaker;

/// Звонок очереди: сколько заданий ждёт и кого будить.
#[derive(Default)]
pub(crate) struct Bell {
    waiting: AtomicUsize,
    /// Цикл страницы, который сейчас исполняет отрезок.
    page: Mutex<Option<LoopWaker>>,
}

impl Bell {
    fn set(&self, page: Option<LoopWaker>) {
        *self.page.lock().unwrap_or_else(PoisonError::into_inner) = page;
    }

    /// Отрезок `run` цикла с пробуждением `page`: его условие остановки — ждёт задание. Пробуждение ставится раньше
    /// первой проверки условия: задание, которого она не застала, разбудит цикл.
    pub(crate) fn during<R>(&self, page: LoopWaker, run: impl FnOnce(&dyn Fn() -> bool) -> R) -> R {
        self.set(Some(page));
        let out = run(&|| self.waiting.load(SeqCst) > 0);
        self.set(None);
        out
    }
}

/// Задание и учтено ли оно звонком.
type Item<T> = (T, bool);

pub(crate) struct JobSender<T>(Sender<Item<T>>, Arc<Bell>);

impl<T> Clone for JobSender<T> {
    fn clone(&self) -> Self {
        JobSender(self.0.clone(), self.1.clone())
    }
}

impl<T> JobSender<T> {
    /// Ставит задание; отрезок цикла кончается на ближайшей границе задач.
    pub(crate) fn send(&self, job: T) -> Result<(), SendError<T>> {
        self.1.waiting.fetch_add(1, SeqCst);
        let sent = self.0.send((job, true)).map_err(|e| {
            self.1.waiting.fetch_sub(1, SeqCst);
            SendError(e.0.0)
        });
        if let Some(page) = &*self.1.page.lock().unwrap_or_else(PoisonError::into_inner) {
            page.wake();
        }
        sent
    }

    /// Ставит задание, не прерывая отрезка.
    pub(crate) fn send_quiet(&self, job: T) -> Result<(), SendError<T>> {
        self.0.send((job, false)).map_err(|e| SendError(e.0.0))
    }
}

pub(crate) struct JobReceiver<T>(Receiver<Item<T>>, Arc<Bell>);

impl<T> JobReceiver<T> {
    fn taken(&self, (job, counted): Item<T>) -> T {
        if counted {
            self.1.waiting.fetch_sub(1, SeqCst);
        }
        job
    }

    pub(crate) fn recv(&self) -> Result<T, RecvError> {
        self.0.recv().map(|i| self.taken(i))
    }

    pub(crate) fn recv_timeout(&self, wait: Duration) -> Result<T, RecvTimeoutError> {
        self.0.recv_timeout(wait).map(|i| self.taken(i))
    }

    pub(crate) fn bell(&self) -> Arc<Bell> {
        self.1.clone()
    }
}

pub(crate) fn jobs<T>() -> (JobSender<T>, JobReceiver<T>) {
    let (tx, rx) = channel();
    let bell = Arc::new(Bell::default());
    (JobSender(tx, bell.clone()), JobReceiver(rx, bell))
}
