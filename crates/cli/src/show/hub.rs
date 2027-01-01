//! Реестр вкладок окна `--show`: какую показывать и сколько их всего. Страниц и заданий здесь нет.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use untra_page::Watch;

/// Своя работа страницы раньше этого срока: просьба ждёт её конца, отдельно страницу не будят.
const NEAR: Duration = Duration::from_millis(250);
/// Столько после команды страница кадра сама не снимает: клиент часто сразу шлёт следующую, а начатый съём не прервать.
const PAUSE: Duration = Duration::from_millis(300);

/// Просьба окна о кадре среди своей работы страницы и команд.
#[derive(Default)]
struct Turns {
    /// Окно просило кадр, страница на просьбу ещё не смотрела.
    asked: bool,
    /// Размер последней просьбы.
    size: Option<(u32, u32)>,
    /// Сон сокращён ради просьбы.
    early: bool,
    /// Только что кончилась своя работа страницы: до следующей дальше всего.
    worked: bool,
    /// На просьбу смотрели, и с тех пор ни своей работы страницы, ни команды не было: отказ прежний.
    seen: bool,
    /// Возвратов к отказанной просьбе: сон, который до взгляда прервала команда, — не возврат.
    #[cfg(test)]
    returns: usize,
    commanded: Option<Instant>,
    /// Прерывает сон потока страницы.
    bell: Option<Box<dyn Fn() + Send>>,
}

#[derive(Default)]
pub(crate) struct Hub {
    state: Mutex<State>,
    /// Пора заканчивать (в паре с `state`).
    stop: Condvar,
}

#[derive(Default)]
struct State {
    /// По порядку открытия.
    tabs: Vec<Slot>,
    ids: u64,
    touches: u64,
    stopped: bool,
    /// Зрителя больше нет.
    closed: bool,
}

struct Slot {
    id: u64,
    watch: Arc<Watch>,
    turns: Arc<Mutex<Turns>>,
    /// Номер последней команды клиента; 0 — команд не было.
    touched: u64,
}

/// Вкладка в реестре: снимается вместе с этой ручкой.
pub(crate) struct Tab {
    hub: Arc<Hub>,
    id: u64,
    sight: Sight,
}

/// То, что получает страница вкладки.
#[derive(Clone)]
pub(crate) struct Sight {
    pub watch: Arc<Watch>,
    hub: Arc<Hub>,
    turns: Arc<Mutex<Turns>>,
}

/// Показываемая вкладка: `index` из `count`, с единицы.
pub(crate) struct Current {
    pub id: u64,
    pub watch: Arc<Watch>,
    turns: Arc<Mutex<Turns>>,
    pub index: usize,
    pub count: usize,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::default()
    }

    /// Новая вкладка в конце полосы. Показывать её начинают с первой команды клиента ([`Tab::touch`]).
    pub fn register(self: &Arc<Hub>) -> Tab {
        let sight = Sight { watch: Watch::new(), hub: self.clone(), turns: Arc::default() };
        let mut s = self.lock();
        s.ids += 1;
        let id = s.ids;
        s.tabs.push(Slot { id, watch: sight.watch.clone(), turns: sight.turns.clone(), touched: 0 });
        Tab { hub: self.clone(), id, sight }
    }

    /// Вкладка последней команды; её закрыли — предыдущая из оставшихся; команд не было — первая.
    pub fn current(&self) -> Option<Current> {
        let s = self.lock();
        let mut best = 0;
        for (i, t) in s.tabs.iter().enumerate() {
            if t.touched > s.tabs[best].touched {
                best = i;
            }
        }
        let t = s.tabs.get(best)?;
        Some(Current { id: t.id, watch: t.watch.clone(), turns: t.turns.clone(), index: best + 1, count: s.tabs.len() })
    }

    pub fn has(&self, id: u64) -> bool {
        self.lock().tabs.iter().any(|t| t.id == id)
    }

    /// Просит зрителя закончить.
    pub fn stop(&self) {
        self.lock().stopped = true;
        self.stop.notify_all();
    }

    /// Сон зрителя не дольше `time`; `true` — пора заканчивать.
    pub fn sleep(&self, time: Duration) -> bool {
        let s = self.stop.wait_timeout_while(self.lock(), time, |s| !s.stopped);
        s.unwrap_or_else(PoisonError::into_inner).0.stopped
    }

    /// Зрителя больше нет: кадры отпущены, страницы новых не снимают.
    pub fn close(&self) {
        self.lock().closed = true;
        self.drop_frames(None);
    }

    /// Отпускает кадры, снятые вкладками, кроме `shown`.
    pub fn drop_frames(&self, shown: Option<u64>) {
        for t in self.lock().tabs.iter().filter(|t| Some(t.id) != shown) {
            t.watch.hide();
        }
    }

    pub fn closed(&self) -> bool {
        self.lock().closed
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn lock(turns: &Mutex<Turns>) -> MutexGuard<'_, Turns> {
    turns.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Current {
    /// Просьба кадра не больше `w`×`h`. Только она и прерывает сон страницы.
    pub fn ask(&self, w: u32, h: u32) {
        self.watch.request_frame(w, h);
        let mut t = lock(&self.turns);
        (t.asked, t.size) = (true, Some((w, h)));
        if let Some(ring) = &t.bell {
            ring();
        }
    }
}

impl Tab {
    /// Команда клиента этой вкладке.
    pub fn touch(&self) {
        let mut s = self.hub.lock();
        s.touches += 1;
        let n = s.touches;
        if let Some(t) = s.tabs.iter_mut().find(|t| t.id == self.id) {
            t.touched = n;
        }
    }

    pub fn sight(&self) -> Sight {
        self.sight.clone()
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        let id = self.id;
        self.sight.mute();
        self.hub.lock().tabs.retain(|t| t.id != id);
    }
}

impl Sight {
    /// `ring` прерывает сон потока страницы; зовётся на потоке зрителя и ждать не должен.
    pub fn on_ask(&self, ring: impl Fn() + Send + 'static) {
        self.turns().bell = Some(Box::new(ring));
    }

    /// Грузится новый документ показываемой вкладки: просьба прошлого размера висит с самого начала, чтобы первый кадр
    /// взять с раскладки, которую страница посчитает себе. Сон не прерывает.
    pub fn renew(&self) {
        let shown = self.shown();
        if let Some((w, h)) = self.turns().size.filter(|_| shown) {
            self.watch.request_frame(w, h);
        }
    }

    /// Вкладку показывают.
    fn shown(&self) -> bool {
        self.hub.current().is_some_and(|c| Arc::ptr_eq(&c.watch, &self.watch))
    }

    /// Звонка больше нет: канал заданий, который он держал, может закрыться.
    pub fn mute(&self) {
        self.turns().bell = None;
    }

    /// Сколько спать странице, у которой своя работа через `due`. Без просьбы окна — ровно `due`. К просьбе, отказанной
    /// из-за близкой работы, страница возвращается сама — раз после каждой своей работы или команды и только если до
    /// следующей съём успевает: окно свои попытки к тому времени могло истратить. К отказанной в отдыхе после неполного
    /// кадра — раз, когда отдых кончится, и без работы или команды.
    pub fn sleep(&self, now: Instant, due: Option<Duration>) -> Option<Duration> {
        let mut t = self.turns();
        let worked = std::mem::take(&mut t.worked);
        let pause = t.commanded.map_or(Duration::ZERO, |c| (c + PAUSE).saturating_duration_since(now));
        let again = self.watch.crowded().filter(|c| !t.asked && (!t.seen || c.rest.is_some() && !c.shot) && self.shown());
        let rest = again.and_then(|c| c.rest).map_or(Duration::ZERO, |r| r.saturating_duration_since(now));
        let (look, cost) = (pause.max(rest), again.map_or(Duration::ZERO, |c| c.cost));
        t.early = (t.asked || again.is_some()) && due.is_none_or(|d| d > look + cost && (worked || d >= NEAR));
        if t.early { Some(look) } else { due }
    }

    /// Сон кончился: `true` — ради просьбы окна, своей работы у страницы к нему могло и не быть.
    pub fn wake(&self) -> bool {
        let mut t = self.turns();
        // Опрос (`Sight::hold`) будит и раньше конца отдыха: возвращаться рано.
        let rests = !t.asked && self.watch.crowded().and_then(|c| c.rest).is_some_and(|r| r > Instant::now());
        let early = std::mem::take(&mut t.early) && !rests;
        t.worked = !early;
        t.seen &= early;
        #[cfg(test)]
        {
            t.returns += usize::from(early && !t.asked);
        }
        early
    }

    /// Страница посмотрела на просьбу; отказанную окно повторит само.
    pub fn looked(&self) {
        let mut t = self.turns();
        (t.asked, t.worked, t.seen) = (false, false, true);
    }

    /// Команда клиента исполняется на потоке страницы: зовётся до неё и после.
    pub fn command(&self, now: Instant) {
        let mut t = self.turns();
        (t.early, t.worked, t.seen, t.commanded) = (false, false, false, Some(now));
    }

    fn turns(&self) -> MutexGuard<'_, Turns> {
        lock(&self.turns)
    }

    #[cfg(test)]
    pub fn returns(&self) -> usize {
        self.turns().returns
    }

    /// Есть кому смотреть.
    pub fn open(&self) -> bool {
        !self.hub.closed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hub: &Hub) -> Option<(u64, usize, usize)> {
        hub.current().map(|c| (c.id, c.index, c.count))
    }

    #[test]
    fn the_last_commanded_tab_is_shown() {
        let hub = Hub::new();
        assert_eq!(at(&hub), None);
        let (a, b) = (hub.register(), hub.register());
        assert_eq!(at(&hub), Some((1, 1, 2)), "без команд — первая: открытие вкладки показ не меняет");
        b.touch();
        assert_eq!(at(&hub), Some((2, 2, 2)));
        let c = hub.register();
        assert_eq!(at(&hub), Some((2, 2, 3)));
        a.touch();
        c.touch();
        assert_eq!(at(&hub), Some((3, 3, 3)));
        assert!(Arc::ptr_eq(&hub.current().unwrap().watch, &c.sight().watch));
        drop(c);
        assert_eq!(at(&hub), Some((1, 1, 2)), "закрыли текущую — предыдущая из тронутых");
        drop(a);
        assert_eq!(at(&hub), Some((2, 1, 1)));
        assert!(hub.has(2) && !hub.has(1));
        drop(b);
        assert_eq!(at(&hub), None);
    }

    #[test]
    fn stop_ends_the_sleep_and_close_is_seen_by_pages() {
        let hub = Hub::new();
        let tab = hub.register();
        assert!(!hub.sleep(Duration::ZERO));
        hub.stop();
        assert!(hub.sleep(Duration::from_secs(3600)));
        assert!(tab.sight().open());
        hub.close();
        assert!(!tab.sight().open());
    }

    #[test]
    fn without_a_request_the_page_sleeps_as_without_the_window() {
        let tab = Hub::new().register();
        let (s, t, ms) = (tab.sight(), Instant::now(), Duration::from_millis);
        let dues = [None, Some(ms(0)), Some(ms(10)), Some(ms(1000))];
        let same = |now| dues.iter().all(|d| s.sleep(now, *d) == *d && !s.wake());
        assert!(same(t));
        s.command(t + ms(10));
        assert!(same(t + ms(10)) && same(t + ms(1000)));
        s.looked();
        assert!(same(t + ms(2000)));
    }

    #[test]
    fn a_request_wakes_the_page_once() {
        let hub = Hub::new();
        let tab = hub.register();
        let (s, t, ms) = (tab.sight(), Instant::now(), Duration::from_millis);
        let rings = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = rings.clone();
        s.on_ask(move || _ = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        let ask = || hub.current().unwrap().ask(800, 600);
        ask();
        assert_eq!(rings.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(s.sleep(t, None), Some(ms(0)));
        assert!(s.wake());
        s.looked();
        assert_eq!(s.sleep(t, None), None, "на просьбу уже смотрели");
        // После команды — пауза; следующая команда её продлевает.
        s.command(t);
        ask();
        assert_eq!(s.sleep(t + ms(100), None), Some(ms(200)));
        s.command(t + ms(250));
        assert!(!s.wake(), "сон прервала команда");
        assert_eq!(s.sleep(t + ms(300), None), Some(ms(250)));
        s.mute();
        ask();
        assert_eq!(rings.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn a_request_waits_for_the_end_of_near_work() {
        let hub = Hub::new();
        let tab = hub.register();
        let (s, t, ms) = (tab.sight(), Instant::now(), Duration::from_millis);
        hub.current().unwrap().ask(800, 600);
        assert_eq!(s.sleep(t, Some(ms(40))), Some(ms(40)), "таймер скоро: до него не будят");
        assert!(!s.wake());
        assert_eq!(s.sleep(t + ms(40), Some(ms(50))), Some(ms(0)), "сразу после своей работы");
        assert_eq!(s.sleep(t + ms(45), Some(ms(45))), Some(ms(45)), "позже — уже нет");
        assert_eq!(s.sleep(t, Some(ms(1000))), Some(ms(0)), "работа далеко");
        s.command(t);
        assert_eq!(s.sleep(t, Some(ms(290))), Some(ms(290)), "своя работа раньше конца паузы");
    }
}
