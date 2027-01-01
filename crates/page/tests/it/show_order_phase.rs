//! Опыт: откуда лишняя пара записей `ResizeObserver` при смене `src` со зрителем `--show`. Она
//! появляется, когда кадр страницы попал между сменой `src` и ответом. Два объяснения: съём
//! задерживает задачи страницы — тогда доля растёт с ценой съёма; или шаги со съёмом начинаются в
//! другой фазе кадра — тогда при случайной фазе доля от цены не зависит и равна доле без зрителя.
//!
//! Цена добавляется сном потока страницы сразу за съёмом, где съём такой цены и был бы. Правила
//! зрителя (`watch.rs`: отдых в 50 цен, съём не дольше срока до работы) о ней не знают, поэтому их
//! повторяет опыт. При загрузке в пути срок следующего кадра отсюда не виден, и цена берётся всегда:
//! доля при 5 и 10 мс — оценка сверху.

use std::sync::Arc;
use std::time::{Duration, Instant};
use untra_page::{IdleReason, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url, Watch};

const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// Отдых зрителя в ценах съёма (`watch.rs`, `REST`).
const REST: u32 = 50;
/// Кругов, если `UNTRA_SHOW_ORDER_ROUNDS` не задана.
const ROUNDS: u64 = 6;
const STEPS: u64 = 100;
const PIC: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='rgb(0 0 220)'/></svg>";
const TOP: &str = "<!DOCTYPE html><style>body { margin: 0 } iframe { width: 100px; height: 80px; border: 0 }</style>\
    <iframe id=f src='https://other.test/rich'></iframe><script>got = ''; onmessage = e => got = e.data</script>";
/// `set` меняет `src`; `log` отдаёт записи наблюдателя с прошлого раза и мс от смены до `load`.
const FRAME: &str = "<!DOCTYPE html><style>body { margin: 0 } p { margin: 0 }</style><div id=b><img id=i src=/pic.svg><p>Rag</p></div><script>\
    ro = 0; from = took = 0; i.onload = () => took = performance.now() - from;\
    set = src => { from = performance.now(); took = -1; i.src = src };\
    addEventListener('message', e => e.data == 'log' ? (parent.postMessage(ro + ' ' + took, '*'), ro = 0) : set(e.data));\
    addEventListener('load', () => new ResizeObserver(l => ro += l.length).observe(b))</script>";

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (kind, body) = match request.url.path() {
            "/pic.svg" => ("image/svg+xml", PIC),
            "/rich" => ("text/html; charset=utf-8", FRAME),
            _ => ("text/html; charset=utf-8", TOP),
        };
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), kind.into())],
            body: body.into(),
            url: request.url.clone(),
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// Случайная фаза кадра, у всех вариантов одна и та же.
    Random,
    /// Конец отдыха после съёма; без зрителя — паузы прогона со зрителем.
    Rested,
}

#[derive(Clone, Copy)]
struct Variant {
    name: &'static str,
    /// Надбавка к цене съёма; `None` — зрителя нет.
    cost: Option<Duration>,
    start: Start,
}

const fn variant(name: &'static str, cost: Option<u64>, start: Start) -> Variant {
    let cost = match cost {
        Some(ms) => Some(Duration::from_millis(ms)),
        None => None,
    };
    Variant { name, cost, start }
}

/// `Rested` без зрителя повторяет паузы предыдущего варианта.
const VARIANTS: [Variant; 6] = [
    variant("без зрителя, фаза случайна", None, Start::Random),
    variant("съём +0 мс, фаза случайна", Some(0), Start::Random),
    variant("съём +5 мс, фаза случайна", Some(5), Start::Random),
    variant("съём +10 мс, фаза случайна", Some(10), Start::Random),
    variant("съём +0 мс, фаза после отдыха", Some(0), Start::Rested),
    variant("без зрителя, те же паузы", None, Start::Rested),
];

#[derive(Default)]
struct Tally {
    steps: u32,
    /// Шагов с лишними записями.
    extra: u32,
    taken: u32,
    /// Съёмов с картинкой в пути: только они могут отодвинуть ответ.
    loading: u32,
    /// От смены `src` до `load`, мс.
    took: Vec<f64>,
}

impl Tally {
    /// Доля шагов с лишними записями и её границы по Уилсону (95 %).
    fn share(&self) -> (f64, f64, f64) {
        let (n, p, z) = (f64::from(self.steps), f64::from(self.extra) / f64::from(self.steps), 1.96_f64);
        let (mid, half) = (p + z * z / (2. * n), z * (p * (1. - p) / n + z * z / (4. * n * n)).sqrt());
        let d = 1. + z * z / n;
        (p, (mid - half) / d, (mid + half) / d)
    }

    fn line(&mut self) -> String {
        self.took.sort_by(f64::total_cmp);
        let at = |q: usize| self.took.get(self.took.len() * q / 100).copied().unwrap_or(f64::NAN);
        let (p, low, high) = self.share();
        format!(
            "лишних {}/{} = {:.1} % [{:.1}; {:.1}], съёмов {} (с картинкой в пути {}), до load p50 {:.2} p90 {:.2} мс",
            self.extra, self.steps, p * 100., low * 100., high * 100., self.taken, self.loading, at(50), at(90)
        )
    }
}

/// Доли фазы кадра шага `n`: одни на все варианты (splitmix64).
fn phase(n: u64) -> Duration {
    let mut z = n.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    PERIOD.mul_f64(((z ^ (z >> 31)) >> 11) as f64 / (1_u64 << 53) as f64)
}

struct Run {
    p: Page,
    watch: Arc<Watch>,
    cost: Option<Duration>,
    rested: Instant,
}

impl Run {
    fn new(cost: Option<Duration>) -> Run {
        let mut profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
        profile.screen.refresh_rate = Some(60.0);
        let watch = Watch::new();
        let opts = LoadOptions {
            virtual_time: false,
            loader: Some(Arc::new(Server)),
            profile: Some(Arc::new(profile)),
            watch: Some(watch.clone()),
            ..LoadOptions::DEFAULT
        };
        let mut p = Page::load_url(Url::parse("https://a.test/").expect("URL"), opts).expect("загрузка");
        assert_eq!(p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_secs(60) }), RunOutcome::Idle);
        Run { p, watch, cost, rested: Instant::now() }
    }

    /// Просьба зрителя — когда отдых кончился или страница тиха.
    fn ask(&mut self) {
        if self.cost.is_some() && (Instant::now() >= self.rested || self.p.next_work().is_none()) {
            self.watch.request_frame(4000, 4000);
        }
    }

    /// Снятый кадр занимает поток страницы ещё на надбавку.
    fn charge(&mut self, tally: &mut Tally) {
        let (Some(cost), Some(f)) = (self.cost, self.watch.take_frame()) else { return };
        let reason = self.p.idle_reason();
        // Съём такой цены правило не начало бы.
        let fits = match reason {
            IdleReason::Busy { tasks, .. } => tasks == 0,
            IdleReason::Timer { next_in, .. } | IdleReason::Frame { next_in } | IdleReason::IdlePeriod { next_in } => cost < next_in,
            IdleReason::Background { .. } => true,
        };
        if !fits {
            return;
        }
        tally.taken += 1;
        tally.loading += u32::from(matches!(reason, IdleReason::Busy { loads: 1.., .. }));
        std::thread::sleep(cost);
        self.rested = Instant::now() + (f.cost + cost) * REST;
    }

    /// Сообщение кадру и работа страницы до тишины, как у хозяина потока.
    fn post(&mut self, message: &str, tally: &mut Tally) {
        self.p.evaluate(&format!("f.contentWindow.postMessage({message:?}, '*')")).expect("сообщение");
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(30), "{message}: тишины нет");
            self.ask();
            self.p.serve_watch();
            self.charge(tally);
            let Some(work) = self.p.next_work() else { break };
            std::thread::sleep(work.min(Duration::from_millis(1)));
            self.p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_millis(20) });
            self.charge(tally);
        }
    }

    /// Смена `src`: были ли записи наблюдателя (без кадра посередине размер к кадру прежний).
    fn step(&mut self, src: &str, tally: &mut Tally) {
        self.post(src, tally);
        self.post("log", &mut Tally::default());
        let got = self.p.evaluate("got").expect("журнал");
        let (ro, took) = got.split_once(' ').expect("журнал");
        let took: f64 = took.parse().expect("мс");
        assert!(took >= 0., "{src}: картинка не загружена");
        tally.steps += 1;
        tally.extra += u32::from(ro != "0");
        tally.took.push(took);
    }
}

#[test]
#[ignore = "замер"]
fn extra_resize_observer_by_capture_cost() {
    let mut tallies: [Tally; VARIANTS.len()] = Default::default();
    let rounds = std::env::var("UNTRA_SHOW_ORDER_ROUNDS").map_or(ROUNDS, |n| n.parse().expect("кругов"));
    for round in 0..rounds {
        let mut pauses = Vec::new();
        for (v, tally) in VARIANTS.iter().zip(&mut tallies) {
            let mut run = Run::new(v.cost);
            let mut warm = Tally::default();
            run.step("/pic.svg?warm", &mut warm);
            for n in 0..STEPS {
                let pause = match (v.start, v.cost) {
                    (Start::Random, _) => phase(round * STEPS + n),
                    (Start::Rested, Some(_)) => {
                        let left = run.rested.saturating_duration_since(Instant::now());
                        pauses.push(left);
                        left
                    }
                    (Start::Rested, None) => pauses[n as usize],
                };
                std::thread::sleep(pause);
                run.step(&format!("/pic.svg?{n}"), tally);
            }
        }
    }
    for (v, t) in VARIANTS.iter().zip(&mut tallies) {
        println!("{}: {}", v.name, t.line());
    }
    // Разность долей без зрителя и при наибольшей цене, в её ошибках.
    let z = |a: &Tally, b: &Tally| {
        let (n, m) = (f64::from(a.steps), f64::from(b.steps));
        let p = f64::from(a.extra + b.extra) / (n + m);
        let error = (p * (1. - p) * (1. / n + 1. / m)).sqrt();
        if error == 0. { 0. } else { (b.share().0 - a.share().0) / error }
    };
    let (by_cost, by_viewer, by_phase) = (z(&tallies[1], &tallies[3]), z(&tallies[0], &tallies[1]), z(&tallies[1], &tallies[4]));
    println!("z: цена 0 → 10 мс {by_cost:.1}; зритель при случайной фазе {by_viewer:.1}; фаза после отдыха против случайной {by_phase:.1}");
    let verdict = match (by_cost > 3. || by_viewer > 3., by_phase.abs() > 3.) {
        (true, false) => "виноват съём",
        (false, true) => "фаза теста",
        (true, true) => "и съём, и фаза",
        (false, false) => "различий нет: доля от съёма и фазы не зависит",
    };
    println!("вывод: {verdict}");
    assert!(tallies[1..5].iter().all(|t| t.taken > 0), "съёмов нет");
}
