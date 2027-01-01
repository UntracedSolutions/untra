//! Сторож: прерывает JS, который занимал процессор дольше срока (ADR 022, ADR 043 п. 2г).
//!
//! Срок взвода — процессорное время его потока ([`cpu`]), а не прошедшее: поток, которому
//! система не дала работать (ввод-вывод, подкачка, остановка процесса), и ожидание внутри
//! JS (`Atomics.wait`, синхронный запрос) задачу не снимают. Расход читает сам сторож: чтение
//! чужих или своих часов — системный вызов, на каждую задачу цикла он дорог. Поэтому за
//! начало отсчёта берётся первый осмотр взвода, через долю срока ([`FIRST_LOOK`]) после него.
//!
//! У каждого потока изолята своё место ([`Post`]) со своим замком: взвод и снятие
//! пишут только в него. Один на процесс поток обходит места и заказы воркеров
//! ([`patrol`]) и спит до момента, объявленного в [`NEXT_LOOK`]. Взвод берёт общий замок и
//! будит сторожа, только если его осмотр раньше объявленного (или момента нет), и сам
//! объявляет свой. Снятие объявленного не отзывает: пока он не прошёл, взводы соседних
//! задач цикла с тем же сроком обходятся чтением реального времени и свободным замком.
//!
//! Порядок замков: [`LEDGER`], затем [`Post::watch`]. Под ними не исполняется ни JS, ни
//! чужой код — только запрос прерывания V8, поэтому ждать их недолго.

mod cpu;

use std::cell::OnceCell;
use std::marker::PhantomData;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// Период повтора прерывания: V8 забывает запрос, как только опустел стек JS, а вход
/// может исполнить JS ещё раз. По ADR 022 — не реже чем раз в 10 мс; половина —
/// запас на опоздание планировщика ОС.
const REPEAT: Duration = Duration::from_millis(5);

/// Первый осмотр взвода — через такую долю срока: настолько позже срока снимается
/// бесконечный цикл и настолько реже, чем задачи, просыпается сторож.
const FIRST_LOOK: u32 = 16;

/// Ближе следующий осмотр не назначается: у потока, которому не хватает процессора,
/// остаток срока убывает сколь угодно малыми долями.
const MIN_LEFT: Duration = Duration::from_millis(1);

// ---------- время ----------

/// Момент реального монотонного времени: наносекунды от первого обращения к сторожу.
type Tick = u64;

/// Срок, который не наступает.
const NEVER: Tick = Tick::MAX;

fn now() -> Tick {
    static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
    ticks(ORIGIN.elapsed())
}

fn ticks(d: Duration) -> Tick {
    Tick::try_from(d.as_nanos()).unwrap_or(NEVER)
}

fn after(delay: Duration) -> Tick {
    now().saturating_add(ticks(delay))
}

/// Паника другого потока под замком данных не портит: каждая запись под ним цельная.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------- место потока изолята ----------

/// Взвод одного входа.
struct Entry {
    /// Сколько процессорного времени отпущено входу.
    budget: Tick,
    /// Раньше этого момента вход не прерывается: `budget` реального времени от взвода.
    due: Tick,
    /// Следующий осмотр.
    look: Tick,
    /// Часы потока при первом осмотре.
    base: Option<Tick>,
    isolate: v8::IsolateHandle,
}

impl Entry {
    /// Осмотр, момент которого наступил: сколько ещё ждать; 0 — срок израсходован. Без
    /// замера расхода срок — реальное время.
    fn left(&mut self, clock: &cpu::Clock, now: Tick) -> Tick {
        let real = self.due.saturating_sub(now);
        let Some(used) = clock.read() else {
            return real;
        };
        let base = *self.base.get_or_insert(used);
        real.max(self.budget.saturating_sub(used.saturating_sub(base)))
    }
}

/// Место потока изолята. Живёт, пока жив поток; взвод на нём не больше одного.
struct Post {
    /// Часы потока. Сторож читает их под замком `watch` при стоящем взводе: поток тогда жив.
    clock: cpu::Clock,
    /// Текущий взвод сработал. Пишется под замком `watch`, читается без него.
    tripped: AtomicBool,
    watch: Mutex<Option<Entry>>,
}

impl Post {
    /// Место текущего потока.
    fn new() -> Self {
        Self {
            clock: cpu::Clock::current(),
            tripped: AtomicBool::new(false),
            watch: Mutex::new(None),
        }
    }

    fn tripped(&self) -> bool {
        self.tripped.load(Ordering::Acquire)
    }

    /// Обход сторожа: срок израсходован — отметка и запрос прерывания, нет — осмотр
    /// откладывается на остаток. Возвращает, когда прийти снова. Замок держится и на время
    /// запроса: снятие взвода видит либо завершённый запрос, либо его отсутствие.
    fn inspect(&self, now: Tick) -> Tick {
        let mut watch = lock(&self.watch);
        let Some(entry) = &mut *watch else {
            return NEVER;
        };
        if now < entry.look {
            return entry.look;
        }
        if !self.tripped() {
            let left = entry.left(&self.clock, now);
            if left != 0 {
                entry.look = now.saturating_add(left.max(ticks(MIN_LEFT)));
                return entry.look;
            }
        }
        self.tripped.store(true, Ordering::Release);
        entry.isolate.terminate_execution();
        now.saturating_add(ticks(REPEAT))
    }

    /// Снимает взвод, если он не сработал. `false` — сработал и остаётся в силе.
    fn stand_down(&self) -> bool {
        let mut watch = lock(&self.watch);
        if self.tripped() {
            return false;
        }
        *watch = None;
        true
    }

    /// Снимает взвод в любом состоянии; сработал — отменяет прерывание.
    fn release(&self) {
        let mut watch = lock(&self.watch);
        if let Some(entry) = watch.take()
            && self.tripped.swap(false, Ordering::AcqRel)
        {
            entry.isolate.cancel_terminate_execution();
        }
    }
}

thread_local! {
    static POST: OnceCell<Arc<Post>> = const { OnceCell::new() };
}

/// Взвод текущего потока сработал — `f` от его места.
#[inline]
fn if_tripped(f: impl FnOnce(&Post)) -> bool {
    POST.try_with(|p| match p.get() {
        Some(post) if post.tripped() => {
            f(post);
            true
        }
        _ => false,
    })
    // Поток завершается, места уже нет — нет и взвода.
    .unwrap_or(false)
}

// ---------- заказ принудительного прерывания ----------

struct Order {
    due: Tick,
    isolate: v8::IsolateHandle,
    yielded: Arc<AtomicBool>,
    fired: Arc<AtomicBool>,
}

impl Order {
    /// Обход сторожа; `false` — заказ завершён.
    fn inspect(&mut self, now: Tick) -> bool {
        if now < self.due {
            return true;
        }
        // Пара с `event_loop::run_worker`: там запись `yielded`, затем чтение `forcing`.
        if self.yielded.load(Ordering::SeqCst) {
            return false;
        }
        self.fired.store(true, Ordering::SeqCst);
        self.due = now.saturating_add(ticks(REPEAT));
        self.isolate.terminate_execution()
    }
}

// ---------- поток-сторож ----------

/// Всё, что обходит сторож.
struct Ledger {
    /// Поток запущен; живёт до конца процесса.
    running: bool,
    posts: Vec<Weak<Post>>,
    orders: Vec<Order>,
}

static LEDGER: Mutex<Ledger> = Mutex::new(Ledger {
    running: false,
    posts: Vec::new(),
    orders: Vec::new(),
});

/// Появился срок раньше [`NEXT_LOOK`].
static SUMMONS: Condvar = Condvar::new();

/// Когда сторож придёт сам; [`NEVER`] — только по вызову. Пишется под замком [`LEDGER`],
/// читается и без него.
static NEXT_LOOK: AtomicU64 = AtomicU64::new(NEVER);

impl Ledger {
    /// Журнал с запущенным сторожем. Паника, если ОС не дала потока: взвод без него
    /// молча бездействовал бы.
    fn open() -> MutexGuard<'static, Self> {
        let mut ledger = lock(&LEDGER);
        if !ledger.running {
            thread::Builder::new()
                .name("untra-watchdog".into())
                .spawn(patrol)
                .expect("untra-js: cannot start the watchdog thread");
            ledger.running = true;
        }
        ledger
    }

    /// Один обход; возвращает ближайший срок.
    fn round(&mut self, now: Tick) -> Tick {
        #[cfg(test)]
        tests::sabotage();
        let mut next = NEVER;
        self.posts.retain(|post| {
            let Some(post) = post.upgrade() else {
                return false;
            };
            next = next.min(post.inspect(now));
            true
        });
        self.orders.retain_mut(|order| {
            let keep = order.inspect(now);
            if keep {
                next = next.min(order.due);
            }
            keep
        });
        next
    }

    /// Объявляет срок `due`, если он раньше прежнего, и будит сторожа. Замок журнала у
    /// вызывающего, поэтому сторож либо уже ждёт сигнала, либо прочтёт новый срок.
    fn summon(&self, due: Tick) {
        if due < NEXT_LOOK.load(Ordering::SeqCst) {
            NEXT_LOOK.store(due, Ordering::SeqCst);
            SUMMONS.notify_one();
        }
    }
}

/// Поток-сторож. Паника обхода не оставляет процесс без защиты: обход начинается заново.
fn patrol() {
    while catch_unwind(keep_watch).is_err() {
        thread::sleep(REPEAT);
        let _ledger = lock(&LEDGER);
        NEXT_LOOK.store(0, Ordering::SeqCst);
    }
}

fn keep_watch() {
    let mut ledger = lock(&LEDGER);
    loop {
        let now = now();
        // Обход, когда объявленный срок наступил.
        if NEXT_LOOK.load(Ordering::SeqCst) <= now {
            // Взвод, записанный после осмотра своего места, видит `NEVER` или срок этого
            // обхода: замок места упорядочивает эту запись раньше его чтения.
            NEXT_LOOK.store(NEVER, Ordering::SeqCst);
            let next = ledger.round(now);
            NEXT_LOOK.store(next, Ordering::SeqCst);
        }
        let next = NEXT_LOOK.load(Ordering::SeqCst);
        let pause = Duration::from_nanos(next.saturating_sub(now));
        ledger = if next == NEVER {
            SUMMONS.wait(ledger).unwrap_or_else(PoisonError::into_inner)
        } else if pause > REPEAT {
            SUMMONS.wait_timeout(ledger, pause).unwrap_or_else(PoisonError::into_inner).0
        } else {
            // `sleep` точнее ожидания с пределом (Windows: 15,6 мс у `Condvar`); более
            // ранний срок опоздает не больше чем на эту паузу.
            drop(ledger);
            thread::sleep(pause);
            lock(&LEDGER)
        };
    }
}

// ---------- взвод входа ----------

/// Взвод одного входа в JS сверху. Снимается [`Watch::finish`] или уничтожением
/// (раскрутка паники); после снятия вход изолята больше не прерывается.
pub(crate) struct Watch {
    post: Arc<Post>,
    /// Взвод принадлежит своему потоку.
    _thread: PhantomData<*const ()>,
}

/// Взводит сторожа на вход: JS, занявший поток на `timeout` процессорного времени,
/// прерывается. `None` — сторож выключен или вход вложенный (действует взвод внешнего).
pub(crate) fn arm(isolate: &v8::Isolate, timeout: Option<Duration>) -> Option<Watch> {
    let timeout = timeout?;
    let post = POST.with(|p| {
        p.get_or_init(|| {
            let post = Arc::new(Post::new());
            let mut ledger = Ledger::open();
            // Места завершённых потоков: без сроков обхода могло давно не быть.
            ledger.posts.retain(|p| p.strong_count() != 0);
            ledger.posts.push(Arc::downgrade(&post));
            post
        })
        .clone()
    });
    let now = now();
    let look = now.saturating_add(ticks(timeout / FIRST_LOOK));
    {
        let mut watch = lock(&post.watch);
        if watch.is_some() {
            return None;
        }
        let budget = ticks(timeout);
        *watch = Some(Entry {
            budget,
            due: now.saturating_add(budget),
            look,
            base: None,
            isolate: isolate.thread_safe_handle(),
        });
    }
    if look < NEXT_LOOK.load(Ordering::SeqCst) {
        // Под замком сравнение повторяется: обход мог уже учесть этот взвод.
        lock(&LEDGER).summon(look);
    }
    Some(Watch {
        post,
        _thread: PhantomData,
    })
}

impl Watch {
    /// Снимает взвод в конце входа (стек JS пуст). `true` — вход был прерван: его
    /// микрозадачи отброшены, изолят снова исполняет JS.
    pub(crate) fn finish(self, isolate: &mut v8::Isolate) -> bool {
        if self.post.stand_down() {
            return false;
        }
        // Вход ещё прерван: взвод в силе, пока очередь не пуста. Прерывание отменяет `drop`.
        drain(isolate);
        true
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.post.release();
    }
}

/// Текущий вход этого потока прерван сторожем.
pub(crate) fn fired() -> bool {
    if_tripped(|_| ())
}

/// Вход прерван — прерывает и следующий JS этого входа. Зовётся перед каждым входом в
/// JS и из каждого колбэка: без срабатывания — одно чтение флага.
#[inline]
pub(crate) fn sticky() {
    if_tripped(|post| {
        if let Some(entry) = &*lock(&post.watch) {
            entry.isolate.terminate_execution();
        }
    });
}

/// Отбрасывает очередь микрозадач начиная с первой, исполняющей JS (стек JS пуст).
/// Прерывание изолята может остаться запрошенным.
///
/// Прерывание V8 проверяет только в JS: нативные микрозадачи ядра и нативные реакции
/// промисов, стоящие раньше, он зовёт, на первом JS очищает остаток. Поэтому доводят до
/// конца начатое DOM «notify mutation observers» и ответ `awaitPromise` протокола отладки.
pub(crate) fn drain(isolate: &mut v8::Isolate) {
    isolate.terminate_execution();
    isolate.perform_microtask_checkpoint();
    // Замыкания очищенного остатка.
    crate::event_loop::drop_native_microtasks(isolate);
}

// ---------- принудительное прерывание воркера ----------

/// Через `delay` прерывает изолят и повторяет, пока его поток не отдан (`yielded`);
/// перед прерыванием ставит `fired`. Зовётся с любого потока, не ждёт.
pub(crate) fn terminate_after(
    handle: v8::IsolateHandle,
    yielded: Arc<AtomicBool>,
    fired: Arc<AtomicBool>,
    delay: Duration,
) {
    let due = after(delay);
    let mut ledger = Ledger::open();
    ledger.orders.push(Order {
        due,
        isolate: handle,
        yielded,
        fired,
    });
    ledger.summon(due);
}

/// После записи `yielded = true`: заказы с этим признаком сняты, поданные ими
/// прерывания завершены (обход идёт под замком журнала).
pub(crate) fn barrier() {
    lock(&LEDGER)
        .orders
        .retain(|order| !order.yielded.load(Ordering::SeqCst));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Runtime, Scope, event_loop, glue};
    use std::cell::RefCell;
    use std::panic::AssertUnwindSafe;
    use std::rc::Rc;
    use std::sync::mpsc::{self, RecvTimeoutError};

    const LONG: Duration = Duration::from_secs(60);
    /// Предел ожидания в тестах: больше — сторож не работает.
    const LIMIT: Duration = Duration::from_secs(60);
    const LOOP: &str = "for (;;) {}";

    /// Следующий обход сторожа паникует.
    static SABOTAGE: AtomicBool = AtomicBool::new(false);

    pub(super) fn sabotage() {
        assert!(!SABOTAGE.swap(false, Ordering::SeqCst), "sabotaged round");
    }

    /// Снимает JS теста, который не снял сторож: иначе неисправный сторож вешал бы прогон.
    /// Тест после этого падает на своих проверках.
    struct Leash {
        _stop: mpsc::Sender<()>,
    }

    impl Leash {
        fn new(isolate: v8::IsolateHandle) -> Self {
            let (_stop, stopped) = mpsc::channel();
            thread::spawn(move || {
                let mut wait = LIMIT * 2;
                while stopped.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                    if wait != REPEAT {
                        eprintln!("the watchdog left the script running for {wait:?}");
                        wait = REPEAT;
                    }
                    isolate.terminate_execution();
                }
            });
            Self { _stop }
        }
    }

    struct Env {
        ctx: glue::GlobalRef<v8::Context>,
        rt: Runtime,
        _leash: Leash,
    }

    impl Env {
        fn new() -> Self {
            crate::init(crate::InitOptions::default());
            let mut rt = Runtime::new();
            let (ctx, isolate) = rt.scope(|rs| {
                let hs = glue::runtime_pin(rs);
                let ctx = glue::new_context(hs, None);
                (glue::GlobalRef::new(hs, ctx), hs.thread_safe_handle())
            });
            Env { ctx, rt, _leash: Leash::new(isolate) }
        }

        fn with<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut v8::PinScope<'s, 'i>) -> R) -> R {
            let ctx = &self.ctx;
            self.rt.scope(|rs| {
                let hs = glue::runtime_pin(rs);
                let ctx = ctx.get(hs);
                f(&mut v8::ContextScope::new(hs, ctx))
            })
        }

        fn handle(&mut self) -> v8::IsolateHandle {
            self.with(|s| s.thread_safe_handle())
        }

        /// Скрипт без взвода; `None` — прерван.
        fn eval(&mut self, src: &str) -> Option<String> {
            self.with(|s| eval(s, src))
        }
    }

    fn eval(s: &mut v8::PinScope<'_, '_>, src: &str) -> Option<String> {
        v8::tc_scope!(let tc, s);
        let code = v8::String::new(tc, src).unwrap();
        let r = v8::Script::compile(tc, code, None)?.run(tc);
        assert!(r.is_some() || tc.has_terminated(), "script threw: {src}");
        r.map(|v| v.to_rust_string_lossy(tc))
    }

    /// Ждёт без JS, пока взвод потока не сработает.
    fn wait_fired() {
        let t = Instant::now();
        while !fired() {
            assert!(t.elapsed() < LIMIT, "the watchdog did not fire");
            std::hint::spin_loop();
        }
    }

    /// Занимает поток без JS: точнее `sleep`.
    fn busy(d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            std::hint::spin_loop();
        }
    }

    #[test]
    fn interrupts_after_deadline_not_before() {
        let mut e = Env::new();
        e.with(|s| {
            for ms in [0, 1, 20, 60] {
                let due = Duration::from_millis(ms);
                let t = Instant::now();
                let watch = arm(s, Some(due)).unwrap();
                assert_eq!(eval(s, LOOP), None);
                assert!(t.elapsed() >= due, "{:?} < {due:?}", t.elapsed());
                assert!(fired());
                assert!(watch.finish(s));
                assert!(!fired());
                assert_eq!(eval(s, "1 + 1").as_deref(), Some("2"));
            }
        });
    }

    #[test]
    fn disabled_nested_and_endless() {
        let mut e = Env::new();
        e.with(|s| {
            assert!(arm(s, None).is_none());
            let outer = arm(s, Some(Duration::MAX)).unwrap();
            // Вложенный вход своего срока не вводит.
            assert!(arm(s, Some(Duration::ZERO)).is_none());
            thread::sleep(Duration::from_millis(20));
            assert_eq!(eval(s, "1").as_deref(), Some("1"));
            assert!(!outer.finish(s));
            assert!(!arm(s, Some(LONG)).unwrap().finish(s));
        });
    }

    /// До снятия прерывается каждый JS входа: через ядро сразу, мимо него — повтором.
    #[test]
    fn stays_interrupted_until_finish() {
        let mut e = Env::new();
        e.with(|s| {
            let watch = arm(s, Some(Duration::from_millis(10))).unwrap();
            for _ in 0..5 {
                assert_eq!(eval(s, LOOP), None);
            }
            for _ in 0..50 {
                sticky();
                assert_eq!(eval(s, "(() => 1)()"), None);
                assert!(fired());
            }
            assert!(watch.finish(s));
            sticky();
            assert_eq!(eval(s, "(() => 1)()").as_deref(), Some("1"));
        });
    }

    /// Уничтожение без `finish`: прерывание снято, очередь микрозадач цела.
    #[test]
    fn drop_cancels_and_keeps_microtasks() {
        let mut e = Env::new();
        e.with(|s| {
            let watch = arm(s, Some(Duration::from_millis(30))).unwrap();
            // Долгая компиляция первого скрипта могла занять весь срок.
            let queued = eval(s, "var n = 0; Promise.resolve().then(() => n++); n").is_some();
            wait_fired();
            let r = catch_unwind(AssertUnwindSafe(|| {
                let _watch = watch;
                panic!("unwinding through an armed entry");
            }));
            assert!(r.is_err() && !fired());
            glue::microtask_checkpoint(s);
            if queued {
                assert_eq!(eval(s, "n").as_deref(), Some("1"));
            }
            let watch = arm(s, Some(Duration::from_millis(5))).unwrap();
            assert_eq!(eval(s, LOOP), None);
            assert!(watch.finish(s));
        });
    }

    /// Несработавший взвод чужого прерывания не отменяет.
    #[test]
    fn unfired_finish_keeps_foreign_termination() {
        let mut e = Env::new();
        e.with(|s| {
            for by_drop in [false, true] {
                let watch = arm(s, Some(LONG)).unwrap();
                s.terminate_execution();
                assert!(!fired());
                if by_drop {
                    drop(watch);
                } else {
                    assert!(!watch.finish(s));
                }
                assert_eq!(eval(s, "(() => 1)()"), None);
            }
            assert_eq!(eval(s, "(() => 1)()").as_deref(), Some("1"));
        });
    }

    /// Простой потока срока не расходует, а цикл после него снимается.
    #[test]
    fn idle_time_is_not_counted() {
        let mut e = Env::new();
        let due = Duration::from_millis(50);
        e.with(|s| {
            eval(s, "(() => 1)()").unwrap();
            let watch = arm(s, Some(due)).unwrap();
            thread::sleep(due * 6);
            assert!(!fired());
            assert_eq!(eval(s, "(() => 1)()").as_deref(), Some("1"));
            assert_eq!(eval(s, LOOP), None);
            assert!(watch.finish(s));
        });
    }

    /// Место со взводом на 100 мс от нуля и первым осмотром на 6-й; моменты осмотров задаёт тест.
    fn post(clock: cpu::Clock, isolate: v8::IsolateHandle) -> Post {
        let budget = ms(100);
        let entry = Entry { budget, due: budget, look: ms(6), base: None, isolate };
        Post { clock, tripped: AtomicBool::new(false), watch: Mutex::new(Some(entry)) }
    }

    fn ms(n: u64) -> Tick {
        ticks(Duration::from_millis(n))
    }

    /// Осмотр откладывается ровно на неизрасходованный остаток, а израсходованный срок
    /// снимает вход на ближайшем осмотре, сколько бы реального времени ни прошло.
    #[test]
    fn looks_follow_the_processor_time() {
        let mut e = Env::new();
        let post = post(cpu::Clock::current(), e.handle());
        let read = || post.clock.read().expect("the system measures threads");
        let burn = |until: Tick| while read() < until {};
        assert_eq!(post.inspect(ms(5)), ms(6));
        let before = read();
        assert_eq!(post.inspect(ms(6)), ms(106));
        let after = read();
        burn(after + ms(40));
        let used = read();
        let late = ms(5000);
        let left = post.inspect(late) - late;
        assert!(left <= ms(100) - (used - after) && left >= ms(100).saturating_sub(read() - before).max(ms(1)), "{left}");
        assert!(!post.tripped());
        burn(after + ms(100));
        post.inspect(late + left);
        assert!(post.tripped());
        assert_eq!(e.eval(LOOP), None);
        e.with(|s| s.cancel_terminate_execution());
    }

    /// Замера нет — срок считается по реальному времени.
    #[test]
    fn without_a_clock_the_deadline_is_real_time() {
        let mut e = Env::new();
        let post = post(cpu::Clock::absent(), e.handle());
        assert_eq!(post.inspect(ms(6)), ms(100));
        assert!(!post.tripped());
        post.inspect(ms(100));
        assert!(post.tripped());
        assert_eq!(e.eval(LOOP), None);
        e.with(|s| s.cancel_terminate_execution());
    }

    /// Процесс остановлен внутри входа дольше срока и продолжен: вход цел, цикл после
    /// него снимается. Останавливается дочерний процесс — этот же тест.
    #[cfg(target_os = "linux")]
    #[test]
    fn stopped_process_is_not_interrupted() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};

        const CHILD: &str = "UNTRA_WATCHDOG_STOPPED_CHILD";
        const NAME: &str = "watchdog::tests::stopped_process_is_not_interrupted";
        let due = Duration::from_millis(50);
        if std::env::var_os(CHILD).is_some() {
            Env::new().with(|s| {
                eval(s, "(() => 1)()").unwrap();
                let watch = arm(s, Some(due)).unwrap();
                println!("armed");
                // Строка приходит, пока процесс стоит.
                std::io::stdin().read_line(&mut String::new()).unwrap();
                // Сторож успевает осмотреть взвод.
                thread::sleep(due * 2);
                assert!(!fired());
                assert_eq!(eval(s, "(() => 1)()").as_deref(), Some("1"));
                assert_eq!(eval(s, LOOP), None);
                assert!(watch.finish(s));
            });
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let signal = |name: &str| {
            let kill = format!("kill -{name} {pid}");
            assert!(Command::new("sh").args(["-c", &kill]).status().unwrap().success());
        };
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap().ends_with("armed")));
        signal("STOP");
        let stat = format!("/proc/{pid}/stat");
        let stopped = || std::fs::read_to_string(&stat).unwrap().rsplit(')').next().unwrap().starts_with(" T");
        let t = Instant::now();
        while !stopped() && t.elapsed() < LIMIT {
            thread::sleep(Duration::from_millis(1));
        }
        let was_stopped = stopped();
        child.stdin.as_ref().unwrap().write_all(b"\n").unwrap();
        thread::sleep(due * 6);
        signal("CONT");
        // Вывод дочитывается: иначе ребёнок упрётся в закрытый канал.
        let output: Vec<String> = lines.map(Result::unwrap).collect();
        assert!(child.wait().unwrap().success(), "{output:?}");
        assert!(was_stopped, "the child was not stopped");
    }

    /// Снятие рядом со срабатыванием: сообщённый исход совпадает со случившимся. Нечётные
    /// входы снимаются, едва сторож сработал; длина чётных подстраивается под его опоздание
    /// (в долях, поэтому догоняет любое) и колеблется у границы исходов.
    #[test]
    fn finish_racing_with_the_deadline() {
        let mut e = Env::new();
        let due = Duration::from_micros(300);
        let mut length = due;
        let (mut hit, mut missed) = (0, 0);
        let start = Instant::now();
        e.with(|s| {
            for i in 0_u32.. {
                if hit >= 50 && missed >= 50 {
                    break;
                }
                assert!(start.elapsed() < LIMIT, "{hit} fired, {missed} not, {length:?}");
                let watch = arm(s, Some(due)).unwrap();
                let instant = i % 2 == 1;
                if instant {
                    wait_fired();
                } else {
                    busy(length);
                }
                let seen = fired();
                let reported = watch.finish(s);
                assert!(reported || !seen);
                assert!(!fired());
                assert_eq!(eval(s, "(() => 1)()").as_deref(), Some("1"), "reported: {reported}");
                if instant {
                    continue;
                }
                if reported {
                    hit += 1;
                    length -= length / 8;
                } else {
                    missed += 1;
                    length += length / 8;
                }
            }
        });
    }

    /// Ранний срок другого потока не ждёт позднего и его взвода не касается.
    #[test]
    fn threads_have_independent_deadlines() {
        let mut e = Env::new();
        e.with(|s| {
            let far = arm(s, Some(LONG)).unwrap();
            let due = Duration::from_millis(200);
            let took = thread::spawn(move || {
                Env::new().with(|s| {
                    let t = Instant::now();
                    let watch = arm(s, Some(due)).unwrap();
                    assert_eq!(eval(s, LOOP), None);
                    assert!(watch.finish(s));
                    t.elapsed()
                })
            })
            .join()
            .unwrap();
            assert!(took >= due && took < LIMIT, "{took:?}");
            assert!(!fired());
            assert_eq!(eval(s, "1").as_deref(), Some("1"));
            assert!(!far.finish(s));
        });
    }

    /// Нативные микрозадачи до первого JS исполняются, начиная с него очередь отброшена.
    #[test]
    fn drain_stops_at_the_first_js() {
        type Log = Rc<RefCell<Vec<&'static str>>>;
        fn queue(s: &mut v8::PinScope<'_, '_>, log: &Log, name: &'static str) {
            let log = log.clone();
            event_loop::queue_native_microtask(Scope::from_pin(s), move |_| {
                log.borrow_mut().push(name);
                Ok(())
            });
        }
        let mut e = Env::new();
        for (reactions, ran) in [
            ("", &["before", "after"][..]),
            ("Promise.resolve().then(() => js++)", &["before"]),
            ("(async () => { await 0; js++; })()", &["before"]),
            ("(function again() { js++; Promise.resolve().then(again); })(); js = 0", &["before"]),
        ] {
            let log = Log::default();
            e.with(|s| {
                eval(s, "var js = 0").unwrap();
                queue(s, &log, "before");
                eval(s, reactions).unwrap();
                queue(s, &log, "after");
                drain(s);
                assert_eq!(*log.borrow(), ran, "{reactions}");
                assert_eq!(Rc::strong_count(&log), 1, "the closures are released");
                s.cancel_terminate_execution();
                glue::microtask_checkpoint(s);
                assert_eq!(eval(s, "js").as_deref(), Some("0"));
                // Следующие микрозадачи исполняются как обычно.
                eval(s, "Promise.resolve().then(() => js++)").unwrap();
                glue::microtask_checkpoint(s);
                assert_eq!(eval(s, "js").as_deref(), Some("1"));
                assert_eq!(*log.borrow(), ran);
            });
        }
    }

    /// Паника обхода: действующий взвод всё равно срабатывает, следующие — тоже.
    #[test]
    fn survives_a_panicking_round() {
        let mut e = Env::new();
        e.with(|s| {
            for _ in 0..3 {
                SABOTAGE.store(true, Ordering::SeqCst);
                let watch = arm(s, Some(Duration::from_millis(20))).unwrap();
                assert_eq!(eval(s, LOOP), None);
                assert!(watch.finish(s));
                assert!(!SABOTAGE.load(Ordering::SeqCst));
            }
        });
    }

    fn flag() -> Arc<AtomicBool> {
        Arc::default()
    }

    /// Ждёт завершения заказа: сторож отпустил его признак.
    fn wait_done(yielded: &Arc<AtomicBool>) {
        let t = Instant::now();
        while Arc::strong_count(yielded) != 1 {
            assert!(t.elapsed() < LIMIT, "the order is still alive");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Заказ прерывает снова и снова, пока поток не отдан; после `barrier` — никогда.
    #[test]
    fn order_repeats_until_yielded() {
        let mut e = Env::new();
        let (yielded, forced) = (flag(), flag());
        let delay = Duration::from_millis(50);
        let t = Instant::now();
        terminate_after(e.handle(), yielded.clone(), forced.clone(), delay);
        assert_eq!(e.eval(LOOP), None);
        assert!(t.elapsed() >= delay && forced.load(Ordering::Acquire));
        // Отмена взводом или ядром заказ не снимает.
        e.with(|s| s.cancel_terminate_execution());
        assert_eq!(e.eval(LOOP), None);
        assert!(!fired());
        yielded.store(true, Ordering::SeqCst);
        barrier();
        e.with(|s| s.cancel_terminate_execution());
        forced.store(false, Ordering::Release);
        // Снятый заказ не возобновляется и с опущенным признаком.
        yielded.store(false, Ordering::SeqCst);
        thread::sleep(REPEAT * 6);
        assert!(!forced.load(Ordering::Acquire));
        assert_eq!(Arc::strong_count(&yielded), 1);
        assert_eq!(e.eval("(() => 1)()").as_deref(), Some("1"));
    }

    /// Поток отдан до срока, изолят уничтожен, срок бесконечен.
    #[test]
    fn order_without_target() {
        let mut e = Env::new();
        let (yielded, forced) = (flag(), flag());
        // Запас на `yielded` под нагрузкой: к сроку признак уже должен стоять.
        terminate_after(e.handle(), yielded.clone(), forced.clone(), Duration::from_millis(500));
        terminate_after(e.handle(), flag(), forced.clone(), Duration::MAX);
        yielded.store(true, Ordering::SeqCst);
        wait_done(&yielded);
        assert!(!forced.load(Ordering::Acquire));
        assert_eq!(e.eval("(() => 1)()").as_deref(), Some("1"));

        let handle = e.handle();
        drop(e);
        let alive = flag();
        terminate_after(handle, alive.clone(), flag(), Duration::ZERO);
        wait_done(&alive);
    }
}
