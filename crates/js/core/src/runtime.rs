//! Процесс V8 и изолят с кучей cppgc.

use crate::roots::{self, RootStack};
use crate::wrap::Registry;
use crate::{RuntimeScope, cage, testing};
use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::OnceLock;
use v8::cppgc;

struct PlatformBox(v8::SharedRef<v8::Platform>);
// SAFETY: платформа V8 потокобезопасна (её задачи исполняются с любых потоков).
unsafe impl Send for PlatformBox {}
// SAFETY: см. выше.
unsafe impl Sync for PlatformBox {}

static PLATFORM: OnceLock<PlatformBox> = OnceLock::new();
/// Строка флагов, с которой запущен V8 (снимок к ней привязан).
static FLAGS: OnceLock<String> = OnceLock::new();

/// Состояние одного `Runtime`, общее с его корнями (`Root`).
pub(crate) struct RtState {
    roots: Cell<usize>,
    alive: Cell<bool>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<RtState>>> = const { RefCell::new(None) };
}

/// Ссылка корня на свой `Runtime`: счётчик корней — у каждого `Runtime` свой.
pub(crate) struct RtRef(Rc<RtState>);

impl RtRef {
    pub(crate) fn current() -> Self {
        let rt = CURRENT
            .with(|c| c.borrow().clone())
            .expect("untra-js: нет Runtime на этом потоке");
        rt.roots.set(rt.roots.get() + 1);
        RtRef(rt)
    }

    #[track_caller]
    pub(crate) fn assert_alive(&self, what: &str) {
        assert!(self.0.alive.get(), "{what} пережил свой Runtime");
    }
}

impl Clone for RtRef {
    fn clone(&self) -> Self {
        self.0.roots.set(self.0.roots.get() + 1);
        RtRef(self.0.clone())
    }
}

impl Drop for RtRef {
    fn drop(&mut self) {
        self.0.roots.set(self.0.roots.get() - 1);
    }
}

/// Параметры V8 для уровня 3 (ADR 014, проход 3): только типизированные,
/// произвольная строка флагов — у клея ([`crate::glue::init_with_flags`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct InitOptions {
    /// Стресс сборщиков V8: `--stress-compaction --stress-scavenge=5
    /// --stress-marking=100` (тесты модели владения).
    pub stress_gc: bool,
}

/// Инициализация V8 на процесс; параметры применяются только при первом
/// вызове (до создания платформы).
pub fn init(opts: InitOptions) {
    let InitOptions { stress_gc } = opts;
    init_with_flags(if stress_gc { STRESS_GC_FLAGS } else { "" });
}

/// Язык и часовой пояс ICU процесса — те, что видят `Date` и `Intl` (у Chrome:
/// язык интерфейса и пояс ОС профиля; без вызова — от хоста: `TZ`, `LANG`).
/// `locale` — тег BCP 47 (`"de-DE"`), `time_zone` — IANA (`"Europe/Berlin"`) или
/// `"GMT+05:00"`. Состояние ICU общее на процесс: вызов — после [`init`] и до
/// создания `Runtime`, чьи страницы его увидят (кэш поясов изолята строится при
/// первом обращении). Ошибка — V8 не запущен, тег пуст или пояс ICU не знает
/// (прежний пояс остаётся). Поток, вошедший в [`crate::TimeZoneGroup`], видит пояс
/// группы, а не этот.
pub fn set_intl_defaults(locale: &str, time_zone: &str) -> Result<(), String> {
    if PLATFORM.get().is_none() {
        return Err("untra_js::init was not called".into());
    }
    if locale.is_empty() || locale.contains('\0') {
        return Err(format!("ICU locale {locale:?}: empty or contains NUL"));
    }
    crate::time_zone::set_shared(time_zone)?;
    v8::icu::set_default_locale(locale);
    Ok(())
}

/// Флаги V8 для `InitOptions::stress_gc`.
pub const STRESS_GC_FLAGS: &str = "--stress-compaction --stress-scavenge=5 --stress-marking=100";

/// Инициализация V8 со строкой флагов (уровень 2, через `glue`). Флаги
/// применяются только при первом вызове (до создания платформы). Молодое
/// поколение cppgc запрещено: `MemberVec` и стек корней держат ссылки вне
/// клетки, без запоминаемого множества.
pub fn init_with_flags(v8_flags: &str) {
    assert!(
        !v8_flags.contains("cppgc-young") && !v8_flags.contains("cppgc_young"),
        "untra-js: молодое поколение cppgc не поддерживается"
    );
    PLATFORM.get_or_init(|| {
        if !v8_flags.is_empty() {
            v8::V8::set_flags_from_string(v8_flags);
        }
        // Read-only куча V8 общая на процесс (группа изолятов). С расширяемым
        // read-only снимком создатель снимка, оказавшийся первым изолятом
        // процесса, оставляет её открытой для записи: дописывает при
        // `Context::New`, переносит объекты и запечатывает в `create_blob` —
        // пока другие изоляты читают её с других потоков (гонка, падения в
        // десериализаторе). Без расширения куча запечатана сразу, снимок не
        // зависит от порядка изолятов. После флагов клея — не отменяется.
        v8::V8::set_flags_from_string("--no-extensible-ro-snapshot");
        FLAGS.get_or_init(|| v8_flags.to_owned());
        // Платформа по умолчанию, но задачи переднего плана — в цикл изолята
        // (`crate::engine`), как у Blink, а настенные часы — `SystemTime`.
        let platform = crate::engine::new_platform();
        v8::V8::initialize_platform(platform.clone());
        v8::V8::initialize();
        PlatformBox(platform)
    });
    // Режим FPU задан до запуска V8 (`fpu::configure`) — пул платформы получает FPCR.AH здесь.
    crate::fpu::arm_platform_workers();
}

/// Платформа V8 процесса (`v8::Platform*`) для прослоек C++; `None` — V8 не запущен.
pub(crate) fn platform_ptr() -> Option<*mut std::ffi::c_void> {
    let p: &v8::Platform = &PLATFORM.get()?.0;
    Some(std::ptr::from_ref(p).cast_mut().cast())
}

/// Строка флагов V8 процесса; паника, если V8 не запущен.
pub(crate) fn v8_flags() -> &'static str {
    FLAGS.get().expect("untra_js::init was not called")
}

/// Предел стека JS воркера, байт (Chromium `v8_initializer.cc`:
/// `kWorkerMaxStackSize = 500 * 1024`).
const WORKER_MAX_STACK_SIZE: usize = 500 * 1024;

unsafe extern "C" {
    /// `void v8::Isolate::SetStackLimit(uintptr_t)` — экспорт V8
    /// (`include/v8-isolate.h`); крейт `v8` 152.2.0 его не привязывает.
    /// Через прослойку `v8_api.cc` (ADR 057).
    fn untra_isolate_set_stack_limit(isolate: *mut std::ffi::c_void, limit: usize);
    /// Колбэки синхронной компиляции WebAssembly изолята (`wasm_limits.cc`):
    /// `main` — предел главного потока Blink (8 МБ), иначе — без пределов.
    fn untra_wasm_limits(isolate: *mut std::ffi::c_void, main: bool);
}

/// Указатель изолята для прослоек C++.
fn raw_isolate(isolate: &mut v8::Isolate) -> *mut std::ffi::c_void {
    // SAFETY: `UnsafeRawIsolatePtr` — `repr(transparent)` над указателем изолята.
    unsafe { std::mem::transmute(isolate.as_raw_isolate_ptr()) }
}

/// Изолят V8 с кучей cppgc (маркировка и подметание атомарные, ADR 001 п. 3).
/// На потоке живёт не больше одного `Runtime`. Сам изолят наружу не
/// выдаётся: работа с ним — только в [`Runtime::scope`].
pub struct Runtime {
    isolate: ManuallyDrop<v8::OwnedIsolate>,
    roots: ManuallyDrop<cppgc::Persistent<RootStack>>,
    state: Rc<RtState>,
    /// Изолят создателя снимка: без `create_blob` его не уничтожить.
    creator: bool,
}

impl Runtime {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self::with_isolate(false, v8::Isolate::new)
    }

    /// `Runtime` потока воркера (ADR 043 п. 2д): как [`Runtime::new`], но
    /// `Atomics.wait` разрешён (Blink разрешает его везде, кроме главного
    /// потока: `V8PerIsolateData`, `allow_atomics_wait`), и предел стека JS —
    /// 500 КБ (`WORKER_MAX_STACK_SIZE`) ниже места вызова (Blink
    /// `V8Initializer::InitializeWorker`: `SetStackLimit(GetCurrentStackPosition()
    /// - kWorkerMaxStackSize)`). Звать в начале потока воркера: ниже вызова на
    /// потоке должно оставаться больше 500 КБ (`WORKER_MAX_STACK_SIZE`) стека.
    pub fn new_worker() -> Self {
        let here = 0u8;
        let limit = std::hint::black_box(&here as *const u8 as usize) - WORKER_MAX_STACK_SIZE;
        let mut rt = Self::with_isolate(false, v8::Isolate::new);
        // Предел из `CreateParams` V8 перекрывает своим при входе потока
        // (`StackGuard::InitThread`), поэтому — после создания, как у Blink.
        let isolate = raw_isolate(&mut rt.isolate);
        // SAFETY: изолят жив и принадлежит этому потоку (`Runtime` не `Send`),
        // граница — на стеке этого потока, V8 только сравнивает с ней.
        unsafe { untra_isolate_set_stack_limit(isolate, limit) };
        // SAFETY: изолят жив; колбэки — функции прослойки без состояния.
        unsafe { untra_wasm_limits(isolate, false) };
        rt.isolate.set_allow_atomics_wait(true);
        crate::wrap::registry(&mut rt.isolate).worker = true;
        rt
    }

    /// `Runtime` над изолятом, который строит `make` из параметров с кучей
    /// cppgc (обычный, из снимка или создатель снимка — `creator`).
    pub(crate) fn with_isolate(
        creator: bool,
        make: impl FnOnce(v8::CreateParams) -> v8::OwnedIsolate,
    ) -> Self {
        let platform = &PLATFORM.get().expect("untra_js::init was not called").0;
        // Режим FPU процесса (ADR 143): каждый поток изолята, до первого JS.
        crate::fpu::enter_thread();
        let state = Rc::new(RtState {
            roots: Cell::new(0),
            alive: Cell::new(true),
        });
        CURRENT.with(|c| {
            let mut c = c.borrow_mut();
            assert!(c.is_none(), "второй Runtime на одном потоке");
            *c = Some(state.clone());
        });
        let heap = cppgc::Heap::create(
            platform.clone(),
            cppgc::HeapCreateParams {
                marking_support: cppgc::MarkingType::Atomic,
                sweeping_support: cppgc::SweepingType::Atomic,
            },
        );
        let mut isolate = make(v8::CreateParams::default().cpp_heap(heap));
        isolate.set_slot(Registry::default());
        // Изолят окна: `Atomics.wait` запрещён, как на главном потоке Chrome
        // (`Runtime::new_worker` разрешает).
        isolate.set_allow_atomics_wait(false);
        // Микрозадачи — только в контрольных точках ядра (ADR 022).
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        isolate.set_promise_reject_callback(crate::event_loop::on_promise_reject);
        // Предел синхронной компиляции WebAssembly главного потока Blink
        // (`Runtime::new_worker` снимает).
        // SAFETY: изолят жив; колбэки — функции прослойки без состояния.
        unsafe { untra_wasm_limits(raw_isolate(&mut isolate), true) };
        isolate.set_slot(crate::event_loop::EventLoop::new());
        crate::event_loop::attach_engine(&mut isolate, creator);
        let heap = isolate.get_cpp_heap().expect("изолят без кучи cppgc");
        // SAFETY: указатель сразу попадает в `Persistent`, до выделений.
        let stack = unsafe { cppgc::make_garbage_collected(heap, RootStack::new()) };
        let roots = cppgc::Persistent::new(&stack);
        let stack: *const RootStack = roots.get().expect("стек корней");
        cage::init(stack.cast());
        roots::install(stack);
        Runtime {
            isolate: ManuallyDrop::new(isolate),
            roots: ManuallyDrop::new(roots),
            state,
            creator,
        }
    }

    /// Снимает реестр и стек корней и отдаёт изолят создателя снимка (для
    /// `create_blob`). Живые `Root`/`GlobalRef` — паника, изолят оставлен.
    pub(crate) fn into_creator_isolate(self) -> v8::OwnedIsolate {
        assert!(self.creator, "не создатель снимка");
        let mut me = ManuallyDrop::new(self);
        let roots = me.release();
        if roots != 0 {
            eprintln!("untra-js: изолят создателя снимка оставлен");
            panic!("снимок: {roots} Root/GlobalRef пережили построение");
        }
        // SAFETY: `me` больше не используется и не уничтожается (`ManuallyDrop`);
        // поля забираются по одному разу.
        unsafe {
            drop(std::ptr::read(&me.state));
            ManuallyDrop::take(&mut me.isolate)
        }
    }

    /// Общая часть уничтожения: реестр, стек корней, поток. Возвращает число
    /// живых корней.
    fn release(&mut self) -> usize {
        // Задачи (с их `Root`) и хендлы V8 цикла — пока изолят и куча живы.
        drop(self.isolate.remove_slot::<crate::event_loop::EventLoop>());
        if self.isolate.remove_slot::<Registry>().is_some_and(|r| r.console_sink.is_some()) {
            crate::console_sink::detach(&self.isolate);
        }
        crate::time_zone::leave_thread();
        roots::install(std::ptr::null());
        // SAFETY: поле больше не используется; куча ещё жива.
        unsafe { ManuallyDrop::drop(&mut self.roots) };
        self.state.alive.set(false);
        CURRENT.with(|c| *c.borrow_mut() = None);
        self.state.roots.get()
    }

    /// Область изолята без контекста. Ссылки `Gc`, полученные внутри (в том
    /// числе из колбэков), освобождаются из стека корней на выходе.
    pub fn scope<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut RuntimeScope<'s, 'i>) -> R) -> R {
        // `Runtime::scope` занимает `&mut Runtime`, поэтому внешних областей
        // нет и стек корней можно опустошить целиком.
        let _mark = roots::Mark::outermost();
        v8::scope!(let hs, &mut *self.isolate);
        f(RuntimeScope::from_pin(hs))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let roots = self.release();
        if self.creator {
            // Построение снимка прервано (паника): крейт `v8` уничтожает
            // создателя только через `create_blob`.
            eprintln!("untra-js: построение снимка прервано, изолят создателя оставлен");
        } else if roots == 0 {
            // SAFETY: поле больше не используется.
            unsafe { ManuallyDrop::drop(&mut self.isolate) };
        } else {
            // Живые `Root` указывают в кучу изолята: освобождать её нельзя.
            testing::on_leaked_runtime();
            eprintln!("untra-js: {roots} Root пережили Runtime, изолят оставлен");
        }
    }
}
