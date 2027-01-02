//! Поток зрителя: читает журналы страниц, складывает картинку и отдаёт её окну или в каталог.
//! Заданий страницам не ставит и держит только короткие замки реестра и журнала.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Once;
use std::time::{Duration, Instant};

use untra_gfx::show::{Painter, RawFrame};
use untra_page::WatchFrame;
#[cfg(target_os = "linux")]
use untra_show_linux as desk;
#[cfg(windows)]
use untra_show_win as desk;

use super::hub::{Current, Hub};
use super::trace::Trace;
use super::view::{Place, Seen, Shot, Step, View};

/// Картинок в каталоге: дальше старые из записанных уступают место новым.
const DUMP_MAX: usize = 500;
/// Наибольшая высота картинки в каталоге: выше — уже, пропорции те же.
const DUMP_HIGH: u32 = 8192;

/// Куда уходит картинка окна.
pub(crate) trait Output {
    /// Размер следующей картинки; `(0, 0)` — показывать негде.
    fn size(&self) -> (u32, u32);
    /// Физических пикселей на точку 96 DPI.
    fn scale(&self) -> f32 {
        1.0
    }
    fn present(&mut self, frame: &RawFrame) -> Result<(), String>;
    fn set_title(&mut self, _title: &str) {}
    /// Принять пропорции страницы `w`:`h`, ширина прежняя.
    fn set_aspect(&mut self, _w: u32, _h: u32) {}
    fn closed(&self) -> bool {
        false
    }
    /// Какие по счёту картинки из отданных [`Output::present`] нарисованы на экране с прошлого вызова и когда.
    fn painted(&self) -> Vec<(u64, Instant)> {
        Vec::new()
    }
}

/// Размер картинки без окна для страницы `w`:`h`, не шире `wide`.
fn shaped(wide: u32, w: u32, h: u32) -> (u32, u32) {
    let ratio = f64::from(h.max(1)) / f64::from(w.max(1));
    let high = (f64::from(wide) * ratio).min(f64::from(DUMP_HIGH));
    let side = |n: f64| (n.round() as u32).max(1);
    (side(high / ratio).min(wide), side(high))
}

/// Нумерованные PNG в каталоге (`UNTRA_SHOW_DUMP`).
pub(crate) struct Dump {
    dir: PathBuf,
    /// Ширина, заданная при запуске.
    wide: u32,
    size: (u32, u32),
    written: VecDeque<PathBuf>,
    last: usize,
}

impl Dump {
    pub fn new(dir: PathBuf, size: (u32, u32)) -> Result<Dump, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Dump { dir, wide: size.0, size, written: VecDeque::new(), last: 0 })
    }
}

impl Output for Dump {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn set_aspect(&mut self, w: u32, h: u32) {
        self.size = shaped(self.wide, w, h);
    }

    fn present(&mut self, frame: &RawFrame) -> Result<(), String> {
        let png = frame.encode_png().map_err(|e| format!("PNG: {e:?}"))?;
        self.last += 1;
        let path = self.dir.join(format!("{:06}.png", self.last));
        // Читатель каталога не видит недописанный файл.
        let part = path.with_extension("part");
        std::fs::write(&part, png).and_then(|()| std::fs::rename(&part, &path)).map_err(|e| format!("{}: {e}", path.display()))?;
        self.written.push_back(path);
        if self.written.len() > DUMP_MAX
            && let Some(old) = self.written.pop_front()
        {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }
}

/// Картинки не нужны никому, только отметки времени (`UNTRA_SHOW_TRACE`): запись PNG их бы исказила.
pub(crate) struct Blank {
    wide: u32,
    size: (u32, u32),
}

impl Blank {
    pub fn new(size: (u32, u32)) -> Blank {
        Blank { wide: size.0, size }
    }
}

impl Output for Blank {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn present(&mut self, _frame: &RawFrame) -> Result<(), String> {
        Ok(())
    }

    fn set_aspect(&mut self, w: u32, h: u32) {
        self.size = shaped(self.wide, w, h);
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) struct Window(desk::Window);

#[cfg(any(windows, target_os = "linux"))]
impl Window {
    /// `size` — в точках 96 DPI; не помещается на экране — окно меньше, пропорции те же. `traced` — запоминать, когда
    /// картинки нарисованы.
    pub fn open(size: (u32, u32), traced: bool) -> Result<Window, String> {
        let window = desk::Window::open("Untra", size.0, size.1)?;
        if traced {
            window.time_paints();
        }
        Ok(Window(window))
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl Output for Window {
    fn size(&self) -> (u32, u32) {
        self.0.size()
    }

    fn scale(&self) -> f32 {
        self.0.dpi() as f32 / 96.0
    }

    fn present(&mut self, frame: &RawFrame) -> Result<(), String> {
        self.0.present(frame.width, frame.height, frame.bgra.clone());
        Ok(())
    }

    fn set_title(&mut self, title: &str) {
        self.0.set_title(title);
    }

    fn set_aspect(&mut self, w: u32, h: u32) {
        self.0.set_aspect(w, h);
    }

    fn closed(&self) -> bool {
        self.0.closed()
    }

    fn painted(&self) -> Vec<(u64, Instant)> {
        self.0.painted()
    }
}

/// Пиксели снятого кадра. Дорого, поэтому на своём потоке и вне замков. Не вышли — остаётся прежняя картинка.
fn developed(f: WatchFrame) -> Shot {
    let started = Instant::now();
    let image = catch_unwind(AssertUnwindSafe(|| f.image.raster())).ok().and_then(Result::ok);
    if image.is_none() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| super::note("a page frame could not be drawn and is skipped"));
    }
    Shot { image, generation: f.generation, max: f.max, cost: f.cost, raster: started.elapsed() }
}

/// Что зритель помнит от одного взгляда на журнал до другого.
struct Desk {
    painter: Painter,
    view: View,
    title: String,
}

impl Desk {
    fn new() -> Desk {
        Desk { painter: Painter::new(), view: View::new(), title: String::new() }
    }

    /// Всё, что делается с увиденным в журнале. `trace` только пишет: часы читаются ради неё, ответ от неё не зависит.
    fn turn(&mut self, now: Instant, seen: Option<Seen>, current: Option<&Current>, outs: &mut [Box<dyn Output>], mut trace: Option<&mut Trace>) -> Result<Step, String> {
        if let Some(t) = &mut trace {
            t.painted(outs);
            t.looked(now, seen.as_ref());
        }
        let place = Place { size: outs[0].size(), scale: outs[0].scale() };
        let step = self.view.step(now, place, seen);
        if let Some((w, h)) = step.aspect {
            outs.iter_mut().for_each(|o| o.set_aspect(w, h));
        }
        if let (Some((w, h)), Some(c)) = (step.ask, current) {
            if let Some(t) = &mut trace {
                t.asked((w, h));
            }
            c.ask(w, h);
        }
        let name = self.view.title();
        if name != self.title {
            outs.iter_mut().for_each(|o| o.set_title(&name));
            self.title = name;
        }
        if step.draw {
            let started = trace.is_some().then(Instant::now);
            let drawn = self.view.draw(now);
            let scene = drawn.scene();
            let picture = self.painter.compose(&scene, place.size.0, place.size.1);
            if let (Some(t), Some(started)) = (&mut trace, started) {
                t.composed(started, scene.page_id);
            }
            for (n, o) in outs.iter_mut().enumerate() {
                o.present(&picture)?;
                if let Some(t) = &mut trace {
                    t.sent(n);
                }
            }
        }
        Ok(step)
    }
}

/// Показ до закрытия окна, просьбы закончить или срока `end`; размер и масштаб картинки задаёт первый из `outs`.
pub(crate) fn run(hub: &Hub, mut outs: Vec<Box<dyn Output>>, end: Option<Instant>, mut trace: Option<&mut Trace>) -> Result<(), String> {
    let shown = watch(hub, &mut outs, end, trace.as_deref_mut());
    if let Some(t) = trace {
        t.painted(&outs);
    }
    shown
}

fn watch(hub: &Hub, outs: &mut [Box<dyn Output>], end: Option<Instant>, mut trace: Option<&mut Trace>) -> Result<(), String> {
    let mut desk = Desk::new();
    loop {
        let now = Instant::now();
        let left = end.map(|e| e.saturating_duration_since(now));
        if outs.is_empty() || outs.iter().any(|o| o.closed()) || left.is_some_and(|l| l.is_zero()) {
            return Ok(());
        }
        desk.view.retain(|id| hub.has(id));
        let current = hub.current();
        hub.drop_frames(current.as_ref().map(|c| c.id));
        let seen = current.as_ref().map(|c| {
            // Кадр — до состояния: номер картинки в состоянии тогда не старше кадра.
            let shot = c.watch.take_frame().map(developed);
            Seen { id: c.id, index: c.index, count: c.count, state: c.watch.state(desk.view.since(c.id)), shot }
        });
        // Пиксели кадра могли занять заметное время: отдых считается после них.
        let now = Instant::now();
        let step = desk.turn(now, seen, current.as_ref(), outs, trace.as_deref_mut())?;
        if hub.sleep(left.map_or(step.wake, |l| l.min(step.wake)).max(Duration::from_millis(1))) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::profile;
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::{Arc, Mutex, PoisonError};
    use untra_page::{LoadOptions, MouseButton, Page, PointerKind, PointerMark, RunLimits, WatchState};

    /// Что сделал зритель, по порядку.
    #[derive(Debug, PartialEq)]
    enum Did {
        Step(Step),
        /// Просьба дошла до страницы.
        Asked(usize),
        Aspect(u32, u32),
        Title(String),
        /// Размер и сумма пикселей.
        Picture(u32, u32, u64),
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<Did>>>);

    impl Log {
        fn put(&self, did: Did) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(did);
        }
    }

    /// Вывод, который, как окно, сообщает о нарисованном.
    #[derive(Default)]
    struct Screen {
        log: Log,
        pictures: u64,
        paints: Mutex<Vec<(u64, Instant)>>,
        /// Записей в `log` и взглядов зрителя с последней из них.
        calm: Cell<(usize, u32)>,
    }

    impl Output for Screen {
        fn size(&self) -> (u32, u32) {
            (80, 60)
        }
        fn present(&mut self, frame: &RawFrame) -> Result<(), String> {
            let mut sum = DefaultHasher::new();
            frame.bgra.hash(&mut sum);
            self.log.put(Did::Picture(frame.width, frame.height, sum.finish()));
            self.pictures += 1;
            self.paints.lock().unwrap().push((self.pictures, Instant::now()));
            Ok(())
        }
        fn set_title(&mut self, title: &str) {
            self.log.put(Did::Title(title.into()));
        }
        fn set_aspect(&mut self, w: u32, h: u32) {
            self.log.put(Did::Aspect(w, h));
        }
        fn painted(&self) -> Vec<(u64, Instant)> {
            self.paints.lock().unwrap().drain(..).collect()
        }
        /// Кадр просили, и пять взглядов подряд зритель ничего не сделал.
        fn closed(&self) -> bool {
            let log = self.log.0.lock().unwrap();
            let (done, looks) = self.calm.get();
            let looks = if log.len() == done { looks + 1 } else { 0 };
            self.calm.set((log.len(), looks));
            looks >= 5 && log.iter().any(|d| matches!(d, Did::Asked(_)))
        }
    }

    /// Запись увиденного: взгляд раз в 35 мс от `t`. Картинка страницы меняется, кадры приходят (один — без пикселей),
    /// мышь ходит и нажимает, вкладка сменяется другой, с другими пропорциями, в конце вкладок нет.
    fn record(t: Instant) -> Vec<(Instant, Option<Seen>)> {
        let look = |n: u64| {
            let now = t + Duration::from_millis(35 * n);
            let id = if (30..60).contains(&n) { 2 } else { 1 };
            let generation = n / 7 + 1;
            let pointer = n.is_multiple_of(11).then_some(PointerMark { seq: n, at: now, x: 10.0 * n as f32, y: 90.0, buttons: 0, kind: if n.is_multiple_of(2) { PointerKind::Move } else { PointerKind::Down(MouseButton::Left) } });
            let state = WatchState {
                seq: n,
                cursor: pointer.as_ref().map(|p| (p.x, p.y)),
                pointer: pointer.into_iter().collect(),
                generation,
                title: format!("p{generation}"),
                viewport: if id == 1 { (800.0, 600.0) } else { (400.0, 600.0) },
                ..WatchState::default()
            };
            let image = (n != 17).then(|| RawFrame { width: 8, height: 6, bgra: vec![n as u8; 8 * 6 * 4] });
            let shot = (n % 7 == 3).then_some(Shot { image, generation, max: (80, 60), cost: Duration::from_millis(1), raster: Duration::from_micros(300) });
            (now, Some(Seen { id, index: id as usize, count: 2, state, shot }))
        };
        let mut all: Vec<_> = (0..90).map(look).collect();
        all.extend((90..95).map(|n| (t + Duration::from_millis(35 * n), None)));
        all
    }

    fn replay(mut trace: Option<&mut Trace>) -> Vec<Did> {
        let (log, hub) = (Log::default(), Hub::new());
        let tabs = [hub.register(), hub.register()];
        for (n, tab) in tabs.iter().enumerate() {
            let log = log.clone();
            tab.sight().on_ask(move || log.put(Did::Asked(n)));
        }
        let mut outs: Vec<Box<dyn Output>> = vec![Box::new(Screen { log: log.clone(), ..Screen::default() })];
        let mut desk = Desk::new();
        for (now, seen) in record(Instant::now()) {
            if let Some(s) = &seen {
                tabs[s.id as usize - 1].touch();
            }
            let current = hub.current().filter(|_| seen.is_some());
            let step = desk.turn(now, seen, current.as_ref(), &mut outs, trace.as_deref_mut()).unwrap();
            log.put(Did::Step(step));
        }
        log.0.lock().unwrap().drain(..).collect()
    }

    #[test]
    fn a_trace_changes_nothing_the_viewer_does() {
        let plain = replay(None);
        let count = |f: fn(&Did) -> bool| plain.iter().filter(|d| f(d)).count();
        let (asks, pictures) = (count(|d| matches!(d, Did::Asked(_))), count(|d| matches!(d, Did::Picture(..))));
        assert!(asks > 5 && pictures > 10 && count(|d| matches!(d, Did::Aspect(..))) > 0, "запись бедна: {plain:?}");
        let mut trace = Trace::new(PathBuf::new());
        assert_eq!(replay(Some(&mut trace)), plain);
        let [seen, asked, taken, raster, composed, sent, painted] = trace.kinds();
        assert_eq!((asked, composed, sent), (asks, pictures, pictures));
        // 90 взглядов: номер новый раз в 7 и ещё раз — после смены вкладки посреди номера.
        assert_eq!((seen, taken, raster), (15, 13, 13));
        // Последнюю картинку забирает уже `run`.
        assert!(painted + 1 >= pictures, "{painted} из {pictures}");
    }

    thread_local! {
        /// Страница теста: `Page` не `Send`, а звонок просьбы — `Send`.
        static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
    }

    /// Весь показ ([`run`]) неподвижной страницы. Она на том же потоке и отвечает прямо на просьбу, поэтому порядок
    /// действий от скорости машины не зависит.
    fn watched(trace: Option<&mut Trace>) -> Vec<Did> {
        let (log, hub) = (Log::default(), Hub::new());
        let tab = hub.register();
        let opts = LoadOptions { profile: Some(Arc::new(profile())), watch: Some(tab.sight().watch), ..LoadOptions::DEFAULT };
        let mut page = Page::load_with(b"<!DOCTYPE html><title>t</title><body style='background: #3060c0'>", opts).unwrap();
        // До конца, вместе с окном тишины сети: перед близкой работой страница кадр не снимает, а во время показа её
        // цикл здесь никто не прокачивает.
        let end = Instant::now() + Duration::from_secs(20);
        while let Some(due) = page.next_work() {
            assert!(Instant::now() < end, "тишины нет");
            std::thread::sleep(due);
            page.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_secs(20) });
        }
        // Кадр снимают только с раскладки, которую страница посчитала сама.
        page.evaluate("document.body.offsetWidth").unwrap();
        page.serve_watch();
        PAGE.set(Some(page));
        let asked = log.clone();
        tab.sight().on_ask(move || {
            asked.put(Did::Asked(0));
            PAGE.with_borrow_mut(|p| p.as_mut().unwrap().serve_watch());
        });
        let outs: Vec<Box<dyn Output>> = vec![Box::new(Screen { log: log.clone(), ..Screen::default() })];
        let shown = run(&hub, outs, Some(Instant::now() + Duration::from_secs(20)), trace);
        drop(PAGE.take());
        shown.unwrap();
        log.0.lock().unwrap().drain(..).collect()
    }

    #[test]
    fn a_whole_show_of_a_page_is_the_same_with_a_trace() {
        let plain = watched(None);
        let count = |f: fn(&Did) -> bool| plain.iter().filter(|d| f(d)).count();
        let (asks, pictures) = (count(|d| matches!(d, Did::Asked(_))), count(|d| matches!(d, Did::Picture(..))));
        assert!(asks > 0 && pictures > 1, "показ беден: {plain:?}");
        let mut trace = Trace::new(PathBuf::new());
        assert_eq!(watched(Some(&mut trace)), plain);
        let [seen, asked, taken, raster, composed, sent, painted] = trace.kinds();
        assert!(seen > 0 && taken > 0 && raster == taken, "{seen} {taken} {raster}");
        assert_eq!((asked, composed, sent, painted), (asks, pictures, pictures, pictures));
    }

    #[test]
    fn a_dumped_picture_keeps_the_shape_within_the_limit() {
        let mut d = Dump { dir: PathBuf::new(), wide: 1280, size: (1280, 720), written: VecDeque::new(), last: 0 };
        // Предел уменьшает и ширину; следующая страница обычных пропорций её возвращает.
        for (page, size) in [((390, 844), (1280, 2770)), ((100, 10_000), (82, 8192)), ((1, 10_000_000), (1, 8192)), ((10_000_000, 1), (1280, 1)), ((1280, 720), (1280, 720))] {
            d.set_aspect(page.0, page.1);
            assert_eq!(d.size, size, "{page:?}");
            let picture = Painter::new().compose(&View::new().draw(Instant::now()).scene(), d.size.0, d.size.1);
            assert!(picture.encode_png().is_ok(), "{page:?}");
        }
    }
}
