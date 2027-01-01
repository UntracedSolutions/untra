//! Задачи переднего плана V8 (`v8::TaskRunner` изолята): асинхронная компиляция
//! WebAssembly, очистка `FinalizationRegistry`, шаги сборщика. В Chrome их
//! исполняет планировщик Blink на потоке изолята (`V8PerIsolateData`, очередь
//! задач V8) вперемешку с задачами страницы. Здесь платформа процесса —
//! прослойка `platform.cc` (ADR 057): каждую поставленную задачу она отдаёт сюда, задача
//! ложится в очередь своего изолята и будит его цикл событий; цикл исполняет её
//! в общем порядке задач (`event_loop`). Фоновые задачи (пул потоков) остаются
//! у платформы V8.
//!
//! Отложенные задачи V8 (редуктор памяти, повышение уровня wasm) — служебные
//! задачи движка, а не время страницы: их срок — по реальному времени, цикл они
//! не держат и не будят, а исполняются, когда цикл проходит мимо после срока.

use crate::event_loop::Shared;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// Платформа процесса: задачи переднего плана — в очередь изолята.
pub(crate) struct Platform;

impl v8::PlatformImpl for Platform {
    fn post_task(&self, isolate: *mut c_void, task: v8::Task) {
        post(isolate, task, 0.0);
    }

    fn post_non_nestable_task(&self, isolate: *mut c_void, task: v8::Task) {
        // Вложенных циклов нет: любая задача исполняется на внешнем уровне.
        post(isolate, task, 0.0);
    }

    fn post_delayed_task(&self, isolate: *mut c_void, task: v8::Task, delay: f64) {
        post(isolate, task, delay);
    }

    fn post_non_nestable_delayed_task(&self, isolate: *mut c_void, task: v8::Task, delay: f64) {
        post(isolate, task, delay);
    }

    fn post_idle_task(&self, _isolate: *mut c_void, task: v8::IdleTask) {
        // Платформа без задач простоя (`IdleTasksEnabled` — нет): V8 их не ставит.
        drop(task);
    }
}

unsafe extern "C" {
    fn untra_platform_new(
        context: *mut c_void,
        wall_millis: extern "C" fn() -> f64,
    ) -> *mut v8::Platform;
}

/// Новая платформа процесса (`platform.cc`).
pub(crate) fn new_platform() -> v8::SharedRef<v8::Platform> {
    // Двойной ящик — вид контекста, который ждут экспорты `PlatformImpl` крейта `v8`.
    let imp: Box<dyn v8::PlatformImpl> = Box::new(Platform);
    let context = Box::into_raw(Box::new(imp)).cast::<c_void>();
    // SAFETY: контекст переходит платформе и освобождается её деструктором;
    // прослойка отдаёт во владение новый объект `v8::Platform` (не null).
    let platform = unsafe { v8::UniquePtr::from_raw(untra_platform_new(context, wall_millis)) };
    platform.unwrap().make_shared()
}

/// Настенное время V8 (`Date.now()`), мс от эпохи с долями до микросекунды, как
/// `base::Time` Chromium. Часы — те же, что у `performance.timeOrigin` (`SystemTime`).
extern "C" fn wall_millis() -> f64 {
    let micros = match SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_micros() as f64,
        Err(e) => -(e.duration().as_micros() as f64),
    };
    micros / 1000.0
}

/// Очередь задач V8 одного изолята; живёт, пока жив цикл событий изолята.
pub(crate) struct Queue {
    key: usize,
    inner: Mutex<Inner>,
    /// Ящик цикла: постановка будит его ожидание.
    wake: Arc<Shared>,
}

#[derive(Default)]
struct Inner {
    ready: VecDeque<v8::Task>,
    delayed: Vec<(Instant, v8::Task)>,
    /// Цикл уничтожен: поздние задачи отбрасываются (как у остановленного
    /// `DefaultForegroundTaskRunner`).
    closed: bool,
}

/// Изолят (`v8::Isolate*`) → очередь.
static QUEUES: LazyLock<Mutex<HashMap<usize, Arc<Queue>>>> = LazyLock::new(Default::default);

fn queues() -> MutexGuard<'static, HashMap<usize, Arc<Queue>>> {
    QUEUES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// С любого потока. Изолят без очереди (ещё не создан цикл или уже уничтожен) —
/// задача отбрасывается.
fn post(isolate: *mut c_void, task: v8::Task, delay: f64) {
    let q = queues().get(&(isolate as usize)).cloned();
    let Some(q) = q else {
        drop(task);
        return;
    };
    let mut g = q.lock();
    if g.closed {
        drop(g);
        drop(task);
        return;
    }
    if delay > 0.0 {
        let due = Duration::try_from_secs_f64(delay)
            .ok()
            .and_then(|d| Instant::now().checked_add(d));
        // Срок за пределами представимого — задача не наступит никогда.
        match due {
            Some(due) => g.delayed.push((due, task)),
            None => {
                drop(g);
                drop(task);
            }
        }
        return;
    }
    g.ready.push_back(task);
    drop(g);
    q.wake.poke();
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Есть готовая задача или отложенная, чей срок наступил.
    pub(crate) fn has_ready(&self) -> bool {
        let g = self.lock();
        if !g.ready.is_empty() {
            return true;
        }
        let now = Instant::now();
        g.delayed.iter().any(|(t, _)| *t <= now)
    }

    /// Готовые задачи и отложенные, чей срок наступил, — в порядке постановки
    /// (отложенные — по сроку).
    pub(crate) fn take(&self) -> Vec<v8::Task> {
        let mut g = self.lock();
        let mut out: Vec<v8::Task> = g.ready.drain(..).collect();
        if !g.delayed.is_empty() {
            let now = Instant::now();
            let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut g.delayed).into_iter().partition(|(t, _)| *t <= now);
            g.delayed = rest;
            let mut due = due;
            due.sort_by_key(|(t, _)| *t);
            out.extend(due.into_iter().map(|(_, task)| task));
        }
        out
    }
}

/// Очередь изолята `isolate` с пробуждением цикла через `wake`.
pub(crate) fn register(isolate: &v8::Isolate, wake: Arc<Shared>) -> Arc<Queue> {
    let key = raw(isolate) as usize;
    let q = Arc::new(Queue {
        key,
        inner: Mutex::new(Inner::default()),
        wake,
    });
    queues().insert(key, q.clone());
    q
}

/// Цикл уничтожен (изолят ещё жив): очередь снимается, стоявшие задачи
/// освобождаются здесь, поздние — отбрасываются при постановке.
pub(crate) fn unregister(q: &Queue) {
    queues().remove(&q.key);
    let (ready, delayed) = {
        let mut g = q.lock();
        g.closed = true;
        (std::mem::take(&mut g.ready), std::mem::take(&mut g.delayed))
    };
    drop(ready);
    drop(delayed);
}

fn raw(isolate: &v8::Isolate) -> *mut c_void {
    // SAFETY: `as_raw_isolate_ptr` — `repr(transparent)` над `v8::Isolate*`.
    unsafe { std::mem::transmute(isolate.as_raw_isolate_ptr()) }
}
