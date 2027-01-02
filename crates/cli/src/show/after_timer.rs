//! Работа страницы ближе цены съёма: пока она есть, кадра нет (ADR 141, п. 1); кончилась — последнюю картинку окно
//! получает само, без её нового изменения и без ввода. Окно, просьбы и вкладка настоящие, цена съёма задана.

use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, mpsc};
use untra_gfx::show::RawFrame;
use untra_mcp::{Evaluated, PageBackend};
use untra_page::{RunLimits, StorageNamespace, Url};

use crate::fullpage::FullPage;

/// Период таймера страницы и цены съёма: не успевает никогда и успевает всегда.
const PERIOD: Duration = Duration::from_millis(200);
const DEAR: Duration = Duration::from_secs(3600);
const CHEAP: Duration = Duration::from_millis(1);
/// Просьбы окна об одной картинке: столько, и через секунду после последней новых нет.
const ASKS: usize = 3;
/// Последняя картинка страницы, BGR.
const LAST: [u8; 3] = [0xc0, 0x60, 0x30];

/// Хозяева потока страницы: как они ждут её работы.
#[derive(Clone, Copy, Debug)]
enum Owner {
    /// `untra mcp`; цикл `untra cdp` — такой же, с теми же `next_work` и `pump`.
    Session,
    Fetch,
    Run,
}

type Job = Box<dyn FnOnce(&mut FullPage) -> bool + Send>;

impl Owner {
    fn live(self, mut page: FullPage, sight: &Sight, rx: &mpsc::Receiver<Job>) {
        if let Owner::Session = self {
            while let Some(job) = untra_mcp::next_job(&mut page, rx) {
                if !job(&mut page) {
                    return;
                }
            }
            return;
        }
        sight.hold(|| {
            while let Ok(job) = rx.try_recv() {
                job(&mut page);
            }
            let slice = Duration::from_millis(10);
            if let Owner::Fetch = self {
                page.pump(slice);
                return page.next_work();
            }
            page.with_page(|p| {
                if p.next_work().is_some_and(|due| due.is_zero()) {
                    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: slice });
                }
                p.serve_watch();
                p.next_work()
            })
            .ok()?
        });
    }
}

/// Середина картинок окна.
#[derive(Clone, Default)]
struct Middle(Arc<Mutex<Vec<[u8; 3]>>>);

impl Output for Middle {
    fn size(&self) -> (u32, u32) {
        (640, 400)
    }

    fn present(&mut self, f: &RawFrame) -> Result<(), String> {
        let at = (f.height as usize / 2 * f.width as usize + f.width as usize / 2) * 4;
        self.0.lock().unwrap().push([f.bgra[at], f.bgra[at + 1], f.bgra[at + 2]]);
        Ok(())
    }
}

/// Кто смотрит на вкладку.
#[derive(Clone, Copy, PartialEq)]
enum Viewer {
    /// Окно `--show`.
    Window,
    /// Просит и забирает кадры сам тест.
    Test,
    None,
}

/// Вкладка со своим потоком.
struct Shown {
    owner: Owner,
    hub: Arc<Hub>,
    tab: Tab,
    jobs: mpsc::Sender<Job>,
    asks: Arc<AtomicUsize>,
    screen: Middle,
    show: Option<Show>,
    page: Option<JoinHandle<()>>,
}

impl Shown {
    /// Страница со сценарием `script`; зритель смотрит, когда в ней верно `ready`, и от съёма ждут цены `cost`.
    fn open(owner: Owner, viewer: Viewer, cost: Duration, script: &str, ready: &'static str) -> Shown {
        // Без частоты кадров у страницы нет своих кадров.
        Shown::open_at(Some(60.0), owner, viewer, cost, script, ready)
    }

    fn open_at(refresh: Option<f64>, owner: Owner, viewer: Viewer, cost: Duration, script: &str, ready: &'static str) -> Shown {
        let screen = Middle::default();
        let out = screen.clone();
        let (look, start) = mpsc::channel::<()>();
        let show = (viewer == Viewer::Window).then(|| {
            Show::spawn(None, None, move || {
                let _ = start.recv();
                Ok((vec![Box::new(out) as Box<dyn Output>], true))
            })
        });
        let hub = show.as_ref().map_or_else(Hub::new, |s| s.hub().clone());
        let tab = hub.register();
        let (jobs, rx) = mpsc::channel::<Job>();
        let asks = Arc::new(AtomicUsize::new(0));
        let (sight, ring, count) = (tab.sight(), jobs.clone(), asks.clone());
        sight.on_ask(move || {
            count.fetch_add(1, SeqCst);
            _ = ring.send(Box::new(|_| true));
        });
        let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
            let mut profile = tests::profile();
            profile.screen.refresh_rate = refresh;
            let loader = Arc::new(crate::netloader::NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
            let storage = StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
            let mut page = FullPage::new(loader, storage, Default::default(), Arc::new(profile), None);
            page.set_sight((viewer != Viewer::None).then(|| sight.clone()));
            owner.live(page, &sight, &rx);
        });
        let html = format!("data:text/html,<!DOCTYPE html><style>html{{background:rgb(200,40,40)}}</style><p id=text>0</p><script>{script}</script>");
        let s = Shown { owner, hub, tab, jobs, asks, screen, show, page: Some(thread.unwrap()) };
        // Разбирается раньше `s`: иначе упавшая подготовка ждала бы зрителя, а он — её.
        let look = look;
        s.on_page(move |p| p.navigate(&Url::parse(&html).unwrap(), Duration::from_secs(20)).map(|_| ())).unwrap();
        s.on_page(move |p| p.with_page(|p| p.expect_capture_cost_for_testing(cost))).unwrap();
        s.until("страница не готова", |s| s.is(ready));
        let _ = look.send(());
        s
    }

    /// Таймер страницы на втором тике меняет её картинку и живёт, пока не велят кончиться; окно открыто после этого.
    fn with_timer(owner: Owner, cost: Duration) -> Shown {
        let script = format!(
            "ticks = 0; over = ended = false; id = setInterval(() => {{ if (++ticks == 2) document.documentElement.style.background = 'rgb(48,96,192)'; \
             if (over) {{ clearInterval(id); ended = true }} }}, {})",
            PERIOD.as_millis()
        );
        Shown::open(owner, Viewer::Window, cost, &script, "ticks > 2")
    }

    /// Команда клиента.
    fn on_page<R: Send + 'static>(&self, f: impl FnOnce(&mut FullPage) -> R + Send + 'static) -> R {
        let sight = self.tab.sight();
        self.aside(move |p| {
            sight.command(Instant::now());
            let r = f(p);
            sight.command(Instant::now());
            r
        })
    }

    /// Задание потоку страницы, о котором зритель не знает: паузы, как после команды, нет.
    fn aside<R: Send + 'static>(&self, f: impl FnOnce(&mut FullPage) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        self.jobs.send(Box::new(move |p| tx.send(f(p)).is_ok())).unwrap();
        rx.recv().expect("поток страницы кончился")
    }

    fn eval(&self, js: &'static str) -> String {
        match self.on_page(move |p| p.evaluate(js, false)).unwrap() {
            Evaluated::Json(v) => v,
            Evaluated::Opaque(v) => panic!("{js}: {v}"),
        }
    }

    fn is(&self, js: &'static str) -> bool {
        self.eval(js) == "true"
    }

    fn asked(&self) -> usize {
        self.asks.load(SeqCst)
    }

    /// Возвратов страницы к отказанной просьбе.
    fn returns(&self) -> usize {
        self.tab.sight().returns()
    }

    /// Последняя картинка страницы в окне.
    fn arrived(&self) -> bool {
        self.screen.0.lock().unwrap().last().is_some_and(|c| c.iter().zip(LAST).all(|(a, b)| a.abs_diff(b) <= 3))
    }

    fn generation(&self) -> u64 {
        self.tab.sight().watch.state(0).generation
    }

    fn until(&self, what: &str, f: impl Fn(&Shown) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f(self) {
            let middle = self.screen.0.lock().unwrap().last().copied();
            assert!(Instant::now() < end, "{:?}, {what}: просьб {}, возвратов {}, середина окна {middle:?}", self.owner, self.asked(), self.returns());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let _ = self.jobs.send(Box::new(|_| false));
        drop(self.show.take());
        self.hub.close();
        if let Some(t) = self.page.take() {
            let _ = t.join();
        }
    }
}

/// Окно потратило просьбы, картинка страницы та же, а таймер кончился: сам или командой `stop`.
fn frame_after_the_timer(owner: Owner, stop: &'static str) {
    // От хода ниже отличается только цена съёма: ни раскладка, ни части отрисовки кадру не мешают.
    let s = Shown::with_timer(owner, CHEAP);
    s.until("кадра нет и у дешёвого съёма", Shown::arrived);
    assert!(!s.is("ended"));
    drop(s);

    let s = Shown::with_timer(owner, DEAR);
    let picture = s.generation();
    let (mut asked, mut quiet) = (0, Instant::now());
    // После последней просьбы таймер живёт ещё несколько тиков: отказ помнится, пока кадра нет.
    while asked < ASKS || quiet.elapsed() < 8 * PERIOD {
        let state = s.tab.sight().watch.state(0);
        assert_eq!(state.resting, None, "отказ — отдых после съёма");
        assert_eq!((state.loading, state.in_flight, state.generation), (false, 0, picture));
        assert!(!s.arrived(), "{owner:?}: дорогой съём при живом таймере");
        if s.asked() != asked {
            (asked, quiet) = (s.asked(), Instant::now());
        }
        assert!(quiet.elapsed() < Duration::from_secs(20), "{owner:?}: просьб {asked}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!((asked, s.returns()), (ASKS, 0), "{owner:?}: пока таймер жив, к просьбе не возвращаются");
    s.eval(stop);
    s.until("таймер жив", |s| s.is("ended"));
    s.until("таймер кончился, а кадра нет", Shown::arrived);
    let returns = usize::from(!matches!(owner, Owner::Run));
    assert_eq!((s.asked(), s.returns(), s.generation()), (ASKS, returns, picture), "{owner:?}: просьбы, возвраты, картинка страницы");
}

#[test]
fn a_session_shows_the_last_picture_after_the_timer() {
    frame_after_the_timer(Owner::Session, "over = true");
}

#[test]
fn a_session_shows_the_last_picture_after_a_command_stops_the_timer() {
    frame_after_the_timer(Owner::Session, "clearInterval(id); ended = true");
}

#[test]
fn fetch_shows_the_last_picture_after_the_timer() {
    frame_after_the_timer(Owner::Fetch, "over = true");
}

/// `untra run` смотрит на просьбу каждый шаг, возвраты ему не нужны.
#[test]
fn run_shows_the_last_picture_after_the_timer() {
    frame_after_the_timer(Owner::Run, "over = true");
}

/// Таймер то частый, то редкий: в просветах съём успевает, но идёт не чаще отдыха после прежних, а возврат к просьбе —
/// не больше одного на просвет. Картинка меняется в начале частой работы: свой кадр страницы съёму отказывает, а в
/// просвете своего кадра у неё нет.
#[test]
fn captures_between_bursts_of_work_keep_their_rest() {
    let script = "works = 0; (function step() { if (++works % 20 == 1) text.textContent = works; setTimeout(step, works % 20 ? 10 : 400) })()";
    // Больше шага частой работы и меньше просвета; отдых — секунда, на два просвета.
    let cost = Duration::from_millis(20);
    let s = Shown::open(Owner::Session, Viewer::Test, cost, script, "works > 2");
    let (sight, shown) = (s.tab.sight(), s.hub.current().unwrap());
    let began = Instant::now();
    let mut costs = Vec::new();
    shown.ask(320, 200);
    while began.elapsed() < Duration::from_secs(6) {
        if let Some(f) = sight.watch.take_frame() {
            costs.push(f.cost);
            shown.ask(320, 200);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let (spent, returns) = (began.elapsed(), s.returns());
    let rests: Duration = costs.iter().rev().skip(1).map(|c| *c * 50).sum();
    assert!(costs.len() > 1 && returns > 0, "кадров {}, возвратов {returns}", costs.len());
    assert!(rests <= spent, "за {spent:?} снято {costs:?}");
    let works: usize = s.eval("works").parse().unwrap();
    assert!(returns <= works / 20, "возвратов {returns}, работ {works}");
}

/// Вечный таймер чаще цены съёма: зритель не стоит странице ни возврата, ни кадра, ни раскладки, и порядок её задач тот же.
#[test]
fn the_viewer_of_a_busy_page_costs_it_nothing() {
    let script = "ticks = 0; log = []; go = done = false; setInterval(() => ticks++, 4); (async () => {\
        while (!go) await new Promise(r => setTimeout(r, 4));\
        for (let i = 1; i < 60; i++) {\
            text.textContent = 'x'.repeat(i); const seen = []; const put = s => seen.push(s);\
            requestAnimationFrame(() => { put('frame'); Promise.resolve().then(() => put('micro')); setTimeout(() => put('after frame')) });\
            await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r))));\
            log.push(seen.join() + ' ' + text.offsetWidth + ' ' + text.offsetHeight)\
        } done = true })()";
    let live = |viewer| {
        let s = Shown::open(Owner::Session, viewer, DEAR, script, "ticks > 0");
        // Загрузка ждёт и таймеры: начатый с ней сценарий кончился бы до первой просьбы.
        s.aside(|p| p.evaluate("go = true", false)).unwrap();
        s.until("сценарий не кончился", |s| {
            // Просьба не должна кончаться вместе с попытками окна.
            if viewer == Viewer::Test {
                s.hub.current().unwrap().ask(320, 200);
            }
            // Команда на каждый взгляд держала бы страницу в паузе после команд, и возврата не было бы и без цены.
            std::thread::sleep(Duration::from_millis(50));
            matches!(s.aside(|p| p.evaluate("done", false)).unwrap(), Evaluated::Json(v) if v == "true")
        });
        let watch = &s.tab.sight().watch;
        assert!(watch.take_frame().is_none(), "дорогой съём при живом таймере");
        assert_eq!(watch.crowded().map(|c| c.cost), (viewer == Viewer::Test).then_some(DEAR), "возвращаться было к чему");
        assert_eq!(s.returns(), 0);
        (s.eval("log.join(';')"), s.on_page(|p| p.with_page(|p| p.layout_count_for_testing())).unwrap())
    };
    let plain = live(Viewer::None);
    assert!(plain.0.contains("frame,micro,after frame") && plain.1 >= 59, "{plain:?}");
    assert_eq!(live(Viewer::Test), plain);
}

/// Страница, чей вложенный кадр вида `frame` становится цвета `color`, а раскладки после этого не считает: своих кадров
/// отрисовки у страницы нет, и он остаётся неготовым, пока его не разложит она сама. Окно открыто после этого, съём
/// стоит `cost`. `then` исполняется вместе со сменой цвета.
fn with_unready_frame(owner: Owner, viewer: Viewer, cost: Duration, frame: &str, color: &str, then: &str) -> Shown {
    // Раскладка вложенного кадра после загрузки (`document.fonts.ready`) к смене цвета уже прошла.
    let script = format!(
        "ready = false; f = document.createElement('iframe'); f.style = '{frame}'; f.srcdoc = '<p>кадр</p>';\
         f.onload = () => setTimeout(() => {{ const d = f.contentDocument; d.body.offsetWidth; d.documentElement.style.background = '{color}';\
         text.offsetWidth; {then}; ready = true }}, 100);\
         document.body.append(f)"
    );
    let s = Shown::open_at(None, owner, viewer, cost, &script, "ready");
    if viewer == Viewer::Test {
        return s;
    }
    s.until("первого кадра нет", |s| s.screen.0.lock().unwrap().last().is_some_and(|c| *c != [0x18, 0x16, 0x15]));
    s
}

/// Кто продолжит, когда отдых после неполного кадра кончится.
#[derive(Clone, Copy, Debug, PartialEq)]
enum After {
    /// Картинка сменилась: окну сказан срок, и до него оно не просит.
    Window,
    /// Картинка та же: страница возвращается к просьбе сама.
    Page,
}

/// Окно получило кадр с неготовым вложенным кадром, и страница отдыхает. За отдых её таймер делает `turn` и кончается;
/// `frame` — вид вложенного кадра. До конца отдыха съёмов нет, конец знает `after`, и после него последняя картинка
/// доходит до окна. Отдых задан ценой съёма дольше любого прогона: настоящий, в секунды, на занятой машине
/// кончается раньше таймера.
fn frame_after_a_partial_one(frame: &str, color: &str, turn: &str, after: After) {
    let s = with_unready_frame(Owner::Session, Viewer::Window, DEAR, frame, color, "0");
    assert_eq!(s.on_page(|p| p.with_page(|p| p.frame_is_partial_for_testing())).unwrap(), Some(true), "вложенный кадр готов");
    assert!(!s.arrived());
    let timer = format!(
        "over = ended = false; ticks = 0; id = setInterval(() => {{ if (++ticks == 2) {{ {turn} }} if (over) {{ clearInterval(id); ended = true }} }}, {})",
        PERIOD.as_millis()
    );
    let (sight, asked) = (s.tab.sight(), s.asked());
    s.on_page(move |p| p.evaluate(&timer, false)).unwrap();
    s.until("таймер стоит", |s| s.is("ticks > 2"));
    if after == After::Window {
        s.until("срок окну не сказан", |_| sight.watch.state(0).resting.is_some());
    }
    // На потоке страницы: посреди её взгляда на просьбу отказ пуст.
    let ends = || {
        let watch = sight.watch.clone();
        s.aside(move |_| (watch.state(0).resting, watch.crowded().and_then(|c| c.rest)))
    };
    let (told, kept) = ends();
    assert_eq!((told.is_some(), kept.is_some()), (after == After::Window, after == After::Page), "конец отдыха знает один");
    let end = told.or(kept).unwrap();
    assert!(end > Instant::now() + DEAR, "срок — не конец отдыха");
    assert!(!s.arrived(), "съём в отдыхе");
    s.eval("over = true");
    // Мимо зрителя: команда вернула бы страницу к просьбе и сама.
    s.until("таймер жив", |s| matches!(s.aside(|p| p.evaluate("ended", false)).unwrap(), Evaluated::Json(v) if v == "true"));
    if after == After::Page {
        assert!(!s.arrived(), "съём в отдыхе");
        assert_eq!(ends(), (None, Some(end)), "отказ забыт");
        let (sight, second) = (sight.clone(), Duration::from_secs(1));
        let sleeps = s.aside(move |_| [end - second, end].map(|now| sight.sleep(now, None)));
        assert_eq!(sleeps, [Some(second), Some(Duration::ZERO)], "сон страницы до конца отдыха");
        assert_eq!((s.asked(), s.returns()), (asked, 0), "просьбы и возвраты в отдыхе");
    }
    // Отдых кончился.
    let over = move |p: &mut FullPage| {
        p.with_page(|p| {
            p.forget_capture_costs_for_testing();
            if after == After::Page {
                p.serve_watch();
            }
        })
    };
    s.aside(over).unwrap();
    if after == After::Window {
        s.hub.current().unwrap().ask(640, 400);
    }
    s.until("последней картинки нет", Shown::arrived);
}

/// Просьба нового размера застала отдых после неполного кадра на тихой странице: кадр придёт без новой просьбы.
#[test]
fn a_request_refused_in_the_rest_after_a_partial_frame_is_served() {
    // Отдых — секунда.
    let s = with_unready_frame(Owner::Session, Viewer::Test, Duration::from_millis(20), "", "lime", "0");
    let (shown, watch) = (s.hub.current().unwrap(), &s.tab.sight().watch);
    shown.ask(320, 200);
    s.until("первого кадра нет", |_| watch.take_frame().is_some());
    shown.ask(300, 200);
    std::thread::sleep(Duration::from_millis(300));
    assert!(watch.take_frame().is_none(), "съём в отдыхе");
    assert_eq!(watch.state(0).resting, None, "окну срок неполного кадра не говорят");
    s.until("просьба в отдыхе пропала", |_| watch.take_frame().is_some_and(|f| f.max == (300, 200)));
    assert_eq!((s.asked(), s.returns()), (2, 1));
}

/// Вложенный кадр не готов никогда: страница возвращается к просьбе не чаще отдыха, при частом таймере — ни разу, а
/// тихая страница сессии — не больше раза.
#[test]
fn a_frame_that_is_never_ready_does_not_spin_the_page() {
    // Отдых — полсекунды.
    let (cost, rest) = (Duration::from_millis(10), Duration::from_millis(500));
    for (owner, period) in [(Owner::Session, 0), (Owner::Session, 4), (Owner::Session, 100), (Owner::Fetch, 0)] {
        let s = with_unready_frame(owner, Viewer::Window, cost, "", "lime", "0");
        let (began, before) = (Instant::now(), s.returns());
        // Частый таймер не дал бы и первого кадра.
        if period > 0 {
            s.aside(move |p| p.evaluate(&format!("setInterval(() => {{}}, {period})"), false)).unwrap();
        }
        // Команд нет: после каждой к просьбе возвращаются.
        std::thread::sleep(Duration::from_secs(4));
        let (returns, most) = (s.returns() - before, began.elapsed().as_millis() / rest.as_millis() + 1);
        assert_eq!(s.aside(|p| p.with_page(|p| p.frame_is_partial_for_testing())).unwrap(), Some(true), "вложенный кадр готов");
        let bounds = match (owner, period) {
            (_, 4) => 0..=0,
            (Owner::Session, 0) => 0..=1,
            _ => 2..=most as usize,
        };
        assert!(bounds.contains(&returns), "{owner:?}, таймер {period} мс: возвратов {returns}, ждали {bounds:?}");
    }
}

#[test]
fn a_change_in_the_rest_after_a_partial_frame_is_shown() {
    frame_after_a_partial_one("", "lime", "document.documentElement.style.background = 'rgb(48,96,192)'; text.offsetWidth", After::Window);
}

#[test]
fn an_inner_frame_ready_in_the_rest_after_a_partial_frame_is_shown() {
    frame_after_a_partial_one("position:fixed;left:0;top:0;width:100%;height:100%;border:0", "rgb(48,96,192)", "f.contentDocument.body.offsetWidth", After::Page);
}

/// Возврат к отказанной просьбе — один на работу страницы или команду, у показываемой вкладки и дальше цены съёма.
/// Срок здесь задан, а не взят у страницы: её таймер в 200 мс отказывает и на возврате. По часам второй отказ подряд
/// почти не случается — возврат бывает, только когда срок уже больше цены, и `serve_watch` видит тот же срок: разойтись
/// они могут, лишь если срок перешёл через цену между сном и взглядом.
#[test]
fn the_page_returns_to_a_refused_request_once_per_work() {
    let hub = Hub::new();
    let tab = hub.register();
    let (s, t, ms) = (tab.sight(), Instant::now(), Duration::from_millis);
    let opts = untra_page::LoadOptions { profile: Some(Arc::new(tests::profile())), watch: Some(s.watch.clone()), ..untra_page::LoadOptions::DEFAULT };
    let mut page = untra_page::Page::load_with(b"<!DOCTYPE html><p>x<script>setInterval(() => {}, 200)</script>", opts).unwrap();
    page.expect_capture_cost_for_testing(ms(1000));
    assert_eq!((s.sleep(t, None), s.watch.crowded()), (None, None), "без просьбы");
    hub.current().unwrap().ask(320, 200);
    assert_eq!(s.sleep(t, None), Some(ms(0)));
    assert!(s.wake());
    page.serve_watch();
    s.looked();
    assert_eq!(s.watch.crowded().map(|c| (c.cost, c.rest)), Some((ms(1000), None)));
    let far = [None, Some(ms(1500))];
    for due in far {
        assert_eq!(s.sleep(t, due), due, "на просьбу только что смотрели");
        // Своя работа: частая — просьба ждёт, далёкая — раз смотрят снова.
        assert!(!s.wake());
        assert_eq!(s.sleep(t, Some(ms(900))), Some(ms(900)), "съём не успеет");
        assert!(!s.wake());
        assert_eq!(s.sleep(t, due), Some(ms(0)));
        assert!(s.wake());
        page.serve_watch();
        s.looked();
    }
    assert_eq!((s.sleep(t, None), s.returns()), (None, 2));
    s.command(t);
    assert_eq!(s.sleep(t + ms(100), None), Some(ms(200)), "после команды — её пауза");
    s.command(t);
    let other = hub.register();
    other.touch();
    assert_eq!(s.sleep(t, None), None, "вкладку не показывают");
    tab.touch();
    assert_eq!(s.sleep(t, None), Some(ms(300)));
    hub.drop_frames(None);
    assert_eq!((s.watch.crowded(), s.sleep(t, None)), (None, None), "отказ скрытой вкладки забыт");
}
