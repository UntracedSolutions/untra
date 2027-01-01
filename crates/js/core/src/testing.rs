//! Средства для тестов и замеров: принудительная сборка, учёт живых
//! объектов, стресс GC. Странице не видны.

use crate::{RuntimeScope, Scope};
use std::collections::BTreeMap;
use std::sync::Mutex;
use crate::gc::TypeInfo;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

static STRESS_EVERY: AtomicUsize = AtomicUsize::new(0);
static STRESS_COUNTER: AtomicUsize = AtomicUsize::new(0);
static LEAKED_RUNTIMES: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn on_leaked_runtime() {
    LEAKED_RUNTIMES.fetch_add(1, Ordering::Relaxed);
}

/// Сколько `Runtime` процесса не освободили изолят из-за живых `Root`.
pub fn leaked_runtimes() -> usize {
    LEAKED_RUNTIMES.load(Ordering::Relaxed)
}

/// Живые состояния контекстов (отметки `glue::context_mark`) на этом потоке.
pub fn live_context_states() -> usize {
    crate::context::live()
}

/// Объектов с обёрткой в изолированном мире на этом потоке (ADR 060).
pub fn world_wrapped_objects() -> usize {
    crate::world::objects()
}

/// Компиляций модулей процесса, принявших кэш кода (`ConsumeCodeCache` без `rejected`).
pub fn module_code_cache_hits() -> usize {
    crate::module::code_cache_hits()
}

/// Записей кучи сроков цикла, пройденных на этом потоке (обходы и снятие мёртвых).
#[cfg(feature = "testing")]
pub fn timer_heap_steps() -> usize {
    crate::event_loop::timer_heap_steps()
}

/// Текущий вход потока прерван сторожем (`event_loop::set_watchdog`).
#[cfg(feature = "testing")]
pub fn watchdog_fired() -> bool {
    crate::watchdog::fired()
}

/// FPCR.AH каждого потока пула платформы V8 (по задаче на поток, как при
/// включении режима `fpu::Mode::X86Nan`); без FEAT_AFP — `false`. Паника — V8 не запущен.
#[cfg(feature = "testing")]
pub fn platform_workers_ah() -> Vec<bool> {
    let p = crate::runtime::platform_ptr().expect("untra_js::init не вызван");
    crate::fpu::on_platform_workers(p, || crate::fpu::ah().unwrap_or(false))
}

/// FPCR.AH текущего потока для тестов против архива V8 с AH-безопасной
/// кодогенерацией ([`crate::fpu::set_ah`]); `false` — FEAT_AFP нет.
#[cfg(feature = "testing")]
pub fn set_fpcr_ah(on: bool) -> bool {
    // SAFETY: только сборка тестов (`testing`); договор `fpu::set_ah` —
    // архив V8 с патчем — держит тот, кто запускает тест с AH=1.
    unsafe { crate::fpu::set_ah(on) }
}

/// Записей в стеке корней потока (укоренённых ссылок `Gc`).
pub fn root_count() -> usize {
    crate::roots::height()
}

/// Учёт живых объектов по типам без замка: открытая адресация по адресу
/// `TypeInfo` (он свой у каждого типа), запись занимается один раз CAS-ом. На
/// выделение и освобождение — поиск записи (обычно одно чтение) и два
/// атомарных сложения. Таблица полна — запасная карта под замком.
const SLOTS: usize = 1 << 12;

struct Slot {
    info: AtomicPtr<TypeInfo>,
    count: AtomicUsize,
    bytes: AtomicUsize,
}

static TABLE: [Slot; SLOTS] = [const {
    Slot {
        info: AtomicPtr::new(std::ptr::null_mut()),
        count: AtomicUsize::new(0),
        bytes: AtomicUsize::new(0),
    }
}; SLOTS];
static OVERFLOW: Mutex<BTreeMap<&'static str, (usize, usize)>> = Mutex::new(BTreeMap::new());

/// Запись типа `info` (занимается при первом выделении); `None` — таблица полна.
#[inline]
fn slot(info: &'static TypeInfo) -> Option<&'static Slot> {
    let p = std::ptr::from_ref(info).cast_mut();
    let start = ((p as usize >> 3).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) % SLOTS;
    let s = &TABLE[start];
    if s.info.load(Ordering::Acquire) == p {
        return Some(s);
    }
    slot_probe(p, start)
}

/// Поиск записи от `start` с занятием свободной (первое выделение типа, коллизия).
#[cold]
#[inline(never)]
fn slot_probe(p: *mut TypeInfo, start: usize) -> Option<&'static Slot> {
    for i in 0..SLOTS {
        let s = &TABLE[(start + i) % SLOTS];
        let cur = s.info.load(Ordering::Acquire);
        if cur == p {
            return Some(s);
        }
        if cur.is_null() {
            match s.info.compare_exchange(cur, p, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(s),
                Err(other) if other == p => return Some(s),
                Err(_) => {}
            }
        }
    }
    None
}

#[inline]
pub(crate) fn on_alloc(info: &'static TypeInfo) {
    match slot(info) {
        Some(s) => {
            s.count.fetch_add(1, Ordering::Relaxed);
            s.bytes.fetch_add(info.size, Ordering::Relaxed);
        }
        None => overflow_alloc(info),
    }
}

#[cold]
#[inline(never)]
fn overflow_alloc(info: &'static TypeInfo) {
    let mut m = OVERFLOW.lock().unwrap_or_else(|e| e.into_inner());
    let e = m.entry(info.name).or_default();
    e.0 += 1;
    e.1 += info.size;
}

#[inline]
pub(crate) fn on_free(info: &'static TypeInfo) {
    match slot(info) {
        Some(s) => {
            s.count.fetch_sub(1, Ordering::Relaxed);
            s.bytes.fetch_sub(info.size, Ordering::Relaxed);
        }
        None => overflow_free(info),
    }
}

#[cold]
#[inline(never)]
fn overflow_free(info: &'static TypeInfo) {
    let mut m = OVERFLOW.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = m.get_mut(info.name) {
        e.0 -= 1;
        e.1 -= info.size;
    }
}

/// Сумма (штук, байт) по записям, имя типа которых проходит `keep`.
fn sum(keep: impl Fn(&str) -> bool) -> (usize, usize) {
    let mut acc = (0usize, 0usize);
    for s in &TABLE {
        let p = s.info.load(Ordering::Acquire);
        // SAFETY: в таблицу пишутся только адреса `&'static TypeInfo`.
        if let Some(info) = unsafe { p.as_ref() }
            && keep(info.name)
        {
            acc.0 = acc.0.wrapping_add(s.count.load(Ordering::Relaxed));
            acc.1 = acc.1.wrapping_add(s.bytes.load(Ordering::Relaxed));
        }
    }
    for (name, (n, b)) in OVERFLOW.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if keep(name) {
            acc.0 = acc.0.wrapping_add(*n);
            acc.1 = acc.1.wrapping_add(*b);
        }
    }
    acc
}

/// Живые объекты кучи cppgc, выделенные через `Gc::new` (все изоляты процесса).
pub fn live_objects() -> usize {
    sum(|_| true).0
}

/// Их байты в куче cppgc (с заголовками cppgc).
pub fn live_bytes() -> usize {
    sum(|_| true).1
}

/// Живые объекты типа с данным `Trace::NAME`: (штук, байт).
pub fn live_of(name: &str) -> (usize, usize) {
    sum(|n| n == name)
}

/// Полная сборка обеих куч (V8 и cppgc) с консервативным обходом стека, как
/// у V8 вне тестов. Этот путь доступен рабочему коду (замеры `--stats`).
pub fn collect_garbage(scope: &mut RuntimeScope<'_, '_>) {
    scope.pin().low_memory_notification();
}

/// Только для тестов (cargo-feature `testing`, включается лишь из
/// `[dev-dependencies]`; рабочий код не вызывает): полная сборка обеих куч без
/// обхода стека вне JS и колбэков — ссылки `Gc` укоренены точно (стек корней,
/// ADR 014 п. 1), хендлы V8 — в `HandleScope`, поэтому устаревший адрес в
/// кадре Rust или V8 мусор не удерживает и проверки «освобождено» не зависят
/// от содержимого стека. Из колбэка — как [`collect_garbage`].
#[cfg(feature = "testing")]
pub fn collect_garbage_precise(scope: &mut RuntimeScope<'_, '_>) {
    let p = scope.pin();
    if crate::event_loop::js_on_stack() {
        p.low_memory_notification();
        return;
    }
    let heap: *const v8::cppgc::Heap = p.get_cpp_heap().expect("изолят без кучи cppgc");
    // SAFETY: куча принадлежит изоляту `p` и живёт дольше вызова; стек JS
    // пуст (любой колбэк из JS проходит `protect`), а ниже по стеку — кадры
    // `Runtime::scope` и вызывающего кода, где ссылки в кучу cppgc — только
    // укоренённые `Gc`/`Root` и хендлы V8.
    unsafe { without_stack(heap, || p.low_memory_notification()) }
}

// `cppgc::testing::OverrideEmbedderStackStateScope` вокруг `f` (`cppgc_testing.cc`,
// ADR 057): привязки в крейте `v8` нет.
#[cfg(feature = "testing")]
unsafe extern "C" {
    fn untra_without_embedder_stack(
        heap: *const v8::cppgc::Heap,
        f: unsafe extern "C" fn(*mut std::ffi::c_void),
        data: *mut std::ffi::c_void,
    );
}

/// Исполняет `f` с состоянием стека `kNoHeapPointers` для сборок изолята
/// (`EmbedderStackStateScope` явного вызова, как у
/// `Isolate::RequestGarbageCollectionForTesting`). Паника `f` ловится до кадра
/// C++ и продолжается после выхода из области.
///
/// # Safety
/// `heap` — куча cppgc текущего изолята; во время `f` на стеке нет ссылок в
/// кучу cppgc и `TracedReference`, кроме укоренённых иначе.
#[cfg(feature = "testing")]
unsafe fn without_stack<F: FnOnce()>(heap: *const v8::cppgc::Heap, f: F) {
    type Call<T> = (Option<T>, Option<std::thread::Result<()>>);
    unsafe extern "C" fn call<G: FnOnce()>(data: *mut std::ffi::c_void) {
        // SAFETY: `data` — `&mut Call<F>` из `without_stack`, живой на время вызова.
        let call = unsafe { &mut *data.cast::<Call<G>>() };
        let f = call.0.take().expect("область вызывает f один раз");
        call.1 = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)));
    }
    let mut state: Call<F> = (Some(f), None);
    // SAFETY: `heap` жив (см. контракт); прослойка строит область на своём
    // стеке, вызывает `call` один раз с `data` и снимает область на выходе;
    // паника не пересекает кадр C++ (`catch_unwind` в `call`).
    unsafe { untra_without_embedder_stack(heap, call::<F>, (&raw mut state).cast()) };
    if let Some(Err(panic)) = state.1 {
        std::panic::resume_unwind(panic);
    }
}

/// Стресс: полная сборка перед каждым `every`-м выделением через `Gc::new`
/// (0 — выключено).
pub fn set_gc_stress(every: usize) {
    STRESS_EVERY.store(every, Ordering::Relaxed);
}

pub(crate) fn maybe_stress(scope: &mut Scope<'_, '_>) {
    let every = STRESS_EVERY.load(Ordering::Relaxed);
    if every != 0
        && STRESS_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(every)
    {
        scope.pin().low_memory_notification();
    }
}

/// Размеры куч.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeapStats {
    pub v8_used: usize,
    pub v8_total: usize,
    pub cppgc_objects: usize,
    pub cppgc_bytes: usize,
}

pub fn heap_stats(scope: &mut RuntimeScope<'_, '_>) -> HeapStats {
    let s = scope.pin().get_heap_statistics();
    HeapStats {
        v8_used: s.used_heap_size(),
        v8_total: s.total_heap_size(),
        cppgc_objects: live_objects(),
        cppgc_bytes: live_bytes(),
    }
}
