//! Отметки времени окна `--show` (`UNTRA_SHOW_TRACE`): сколько идёт каждый этап от просьбы кадра до экрана.
//! Пишет только поток зрителя и только в свою память, файл — после конца показа. Решений по отметкам никто не
//! принимает: зритель с ними просит, спит и рисует так же, как без них.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::view::Seen;
use super::viewer::Output;

/// Отметок в памяти: дальше новые занимают место самых старых.
const ROOM: usize = 4096;
/// Страница не менялась столько после своего кадра на экране — до следующего кадра простой, в кадры в секунду он не входит.
const CALM: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    /// Зритель впервые увидел этот номер картинки страницы.
    Seen { tab: u64, generation: u64 },
    Ask { tab: u64, size: (u32, u32) },
    /// Кадр взят; `cost` — цена съёма для потока страницы.
    Taken { tab: u64, generation: u64, cost: Duration },
    Raster { tab: u64, generation: u64, took: Duration, ok: bool },
    /// Картинка окна собрана. `page` — номер кадра страницы на ней, 0 — кадра нет; `new` — прошлая была с другим.
    Composed { picture: u64, tab: u64, generation: u64, page: u64, new: bool, took: Duration },
    Sent { picture: u64, out: usize, took: Duration },
    /// Окно закончило рисовать картинку в первый раз.
    Painted { picture: u64, out: usize },
}

impl Mark {
    /// Столбцы после времени: см. [`HEAD`].
    fn row(&self) -> String {
        let us = |d: Duration| d.as_micros();
        match *self {
            Mark::Seen { tab, generation } => format!("seen\t{tab}\t{generation}\t-\t-\t-\t-"),
            Mark::Ask { tab, size: (w, h) } => format!("ask\t{tab}\t-\t-\t-\t-\t{w}x{h}"),
            Mark::Taken { tab, generation, cost } => format!("taken\t{tab}\t{generation}\t-\t-\t{}\t-", us(cost)),
            Mark::Raster { tab, generation, took, ok } => {
                format!("raster\t{tab}\t{generation}\t-\t-\t{}\t{}", us(took), if ok { "ok" } else { "failed" })
            }
            Mark::Composed { picture, tab, generation, page: _, new, took } => {
                format!("composed\t{tab}\t{generation}\t{picture}\t-\t{}\t{}", us(took), if new { "frame" } else { "marks" })
            }
            Mark::Sent { picture, out, took } => format!("sent\t-\t-\t{picture}\t{out}\t{}\t-", us(took)),
            Mark::Painted { picture, out } => format!("painted\t-\t-\t{picture}\t{out}\t-\t-"),
        }
    }
}

const HEAD: &str = "ms\tmark\ttab\tgeneration\tpicture\tout\ttook_us\twhat";

pub(crate) struct Trace {
    dir: PathBuf,
    start: Instant,
    /// Кольцо: место отметки номер `n` — `n % ROOM`.
    ring: Vec<(Instant, Mark)>,
    total: usize,
    /// Показываемая вкладка; 0 — нет.
    tab: u64,
    /// Последняя отметка `Seen`: вкладка и номер.
    seen: Option<(u64, u64)>,
    /// Картинка страницы на последнем годном кадре вкладки.
    generation: u64,
    /// Кадр страницы на последней собранной картинке.
    page: u64,
    pictures: u64,
    /// Конец прошлого шага сборки и отдачи.
    last: Instant,
}

impl Trace {
    /// Файл `show-<pid>.tsv` появится в `dir` после [`Trace::save`].
    pub fn new(dir: PathBuf) -> Trace {
        let start = Instant::now();
        Trace { dir, start, ring: Vec::with_capacity(ROOM), total: 0, tab: 0, seen: None, generation: 0, page: 0, pictures: 0, last: start }
    }

    fn put(&mut self, at: Instant, mark: Mark) {
        if self.ring.len() < ROOM {
            self.ring.push((at, mark));
        } else {
            self.ring[self.total % ROOM] = (at, mark);
        }
        self.total += 1;
    }

    /// Зритель посмотрел журнал вкладки; `now` — сразу после растра взятого кадра.
    pub fn looked(&mut self, now: Instant, seen: Option<&Seen>) {
        let tab = seen.map_or(0, |s| s.id);
        if tab != self.tab {
            (self.tab, self.generation) = (tab, 0);
        }
        let Some(s) = seen else {
            self.seen = None;
            return;
        };
        if let Some(shot) = &s.shot {
            let (generation, ok) = (shot.generation, shot.image.is_some());
            self.put(now.checked_sub(shot.raster).unwrap_or(now), Mark::Taken { tab, generation, cost: shot.cost });
            self.put(now, Mark::Raster { tab, generation, took: shot.raster, ok });
            if ok {
                self.generation = generation;
            }
        }
        // 0 — страница картинки ещё не назвала.
        let generation = s.state.generation;
        if generation > 0 && self.seen != Some((tab, generation)) {
            self.seen = Some((tab, generation));
            self.put(now, Mark::Seen { tab, generation });
        }
    }

    pub fn asked(&mut self, size: (u32, u32)) {
        self.put(Instant::now(), Mark::Ask { tab: self.tab, size });
    }

    /// Собрана следующая картинка окна с кадром страницы номер `page` (`Scene::page_id`).
    pub fn composed(&mut self, started: Instant, page: u64) {
        let now = Instant::now();
        let new = page != 0 && page != self.page;
        (self.page, self.last) = (page, now);
        self.pictures += 1;
        let generation = if page == 0 { 0 } else { self.generation };
        self.put(now, Mark::Composed { picture: self.pictures, tab: self.tab, generation, page, new, took: now.saturating_duration_since(started) });
    }

    /// Картинка отдана выводу номер `out`.
    pub fn sent(&mut self, out: usize) {
        let now = Instant::now();
        self.put(now, Mark::Sent { picture: self.pictures, out, took: now.saturating_duration_since(self.last) });
        self.last = now;
    }

    /// Забирает у выводов, что и когда они нарисовали.
    pub fn painted(&mut self, outs: &[Box<dyn Output>]) {
        for (out, o) in outs.iter().enumerate() {
            for (picture, at) in o.painted() {
                self.put(at, Mark::Painted { picture, out });
            }
        }
    }

    pub fn save(self) -> Result<(), String> {
        let path = self.dir.join(format!("show-{}.tsv", std::process::id()));
        std::fs::create_dir_all(&self.dir).and_then(|()| std::fs::write(&path, self.text())).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn text(&self) -> String {
        let mut marks = self.ring.clone();
        if marks.len() == ROOM {
            marks.rotate_left(self.total % ROOM);
        }
        // Окно сообщает о нарисованном позже, чем рисует.
        marks.sort_by_key(|m| m.0);
        let mut out = format!("{HEAD}\n");
        for (at, m) in &marks {
            let _ = writeln!(out, "{:.3}\t{}", ms(at.saturating_duration_since(self.start)), m.row());
        }
        let _ = writeln!(out, "# marks overwritten\t{}", self.total - marks.len());
        out + &summary(&marks)
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Собранная картинка окна.
struct Picture {
    tab: u64,
    generation: u64,
    page: u64,
    /// Конец сборки. Не конец отдачи: окно рисует на своём потоке и отметку `sent` может обогнать.
    ready: Instant,
}

/// Итог по отметкам, упорядоченным по времени: строки `# имя\tчисло\tмедиана\tp95`, время — мс.
/// Вывод о нарисованном не сообщает (не окно) — на экране картинка считается с отдачи, и имя этапа другое.
fn summary(marks: &[(Instant, Mark)]) -> String {
    let screen = marks.iter().any(|m| matches!(m.1, Mark::Painted { .. }));
    let (mut wait, mut capture, mut raster, mut fresh, mut same) = (vec![], vec![], vec![], vec![], vec![]);
    let (mut send, mut paint, mut late) = (vec![], vec![], vec![]);
    // Просьба без ответа: её повтор ожидания заново не начинает.
    let mut asked: Option<(Instant, u64)> = None;
    // Смены картинки страницы, которых на экране ещё нет: когда увидены, вкладка и номер.
    let mut waiting: VecDeque<(Instant, u64, u64)> = VecDeque::new();
    let mut left = 0;
    let mut pictures: BTreeMap<u64, Picture> = BTreeMap::new();
    let mut shown: BTreeSet<u64> = BTreeSet::new();
    let (mut frames, mut page) = (0u32, 0);
    // Прошлый кадр страницы на экране: когда, вкладка и когда после него увидели следующую смену.
    let mut flow: Option<(Instant, u64, Option<Instant>)> = None;
    let (mut steps, mut moving) = (0u32, Duration::ZERO);
    for &(at, mark) in marks {
        let on_screen = match mark {
            Mark::Seen { tab, generation } => {
                let before = waiting.len();
                waiting.retain(|w| w.1 == tab);
                left += before - waiting.len();
                waiting.push_back((at, tab, generation));
                if let Some((_, _, next)) = flow.as_mut().filter(|f| f.1 == tab) {
                    next.get_or_insert(at);
                }
                None
            }
            Mark::Ask { tab, .. } => {
                asked = asked.filter(|a| a.1 == tab).or(Some((at, tab)));
                None
            }
            Mark::Taken { tab, cost, .. } => {
                capture.push(cost);
                if let Some((from, _)) = asked.take().filter(|a| a.1 == tab) {
                    wait.push(at.saturating_duration_since(from).saturating_sub(cost));
                }
                None
            }
            Mark::Raster { took, .. } => {
                raster.push(took);
                None
            }
            Mark::Composed { picture, tab, generation, page, new, took } => {
                let times = if new { &mut fresh } else { &mut same };
                times.push(took);
                pictures.insert(picture, Picture { tab, generation, page, ready: at });
                None
            }
            Mark::Sent { picture, out, took } => {
                send.push(took);
                (out == 0 && !screen).then_some(picture)
            }
            Mark::Painted { picture, .. } => {
                if let Some(p) = pictures.get(&picture) {
                    paint.push(at.saturating_duration_since(p.ready));
                }
                Some(picture)
            }
        };
        // Сборка картинки уже вытеснена из кольца — сказать о ней нечего.
        let Some((n, p)) = on_screen.and_then(|n| pictures.get(&n).map(|p| (n, p))) else { continue };
        shown.insert(n);
        let next_frame = p.page != 0 && p.page != page;
        page = p.page;
        let count = waiting.iter().take_while(|w| w.1 == p.tab && w.2 <= p.generation).count();
        if count > 0 {
            late.push(at.saturating_duration_since(waiting[0].0));
            waiting.drain(..count);
        }
        if next_frame {
            frames += 1;
            if let Some((from, _, Some(next))) = flow.filter(|f| f.1 == p.tab)
                && next.saturating_duration_since(from) <= CALM
            {
                steps += 1;
                moving += at.saturating_duration_since(from);
            }
            // Смена, которую этот кадр не показал, уже ждёт.
            flow = Some((at, p.tab, waiting.front().map(|_| at)));
        }
    }
    let mut out = String::from("# stage\tn\tmedian_ms\tp95_ms\n");
    let whole = if screen { "seen to painted, oldest change" } else { "seen to sent, oldest change" };
    let stages = [
        ("ask to pickup by the viewer, less capture", wait),
        ("capture", capture),
        ("raster", raster),
        ("compose, new frame", fresh),
        ("compose, marks only", same),
        ("send", send),
        ("composed to painted", paint),
        (whole, late),
    ];
    for (name, mut times) in stages {
        times.sort();
        let at = |percent: usize| rank(&times, percent).map_or("-".into(), |d| format!("{:.3}", ms(d)));
        let _ = writeln!(out, "# {name}\t{}\t{}\t{}", times.len(), at(50), at(95));
    }
    let _ = writeln!(out, "# pictures\t{}", pictures.len());
    // Пропущенная: окно нарисовало более новую. Без отметок окна — неизвестно.
    let last = shown.last().copied().unwrap_or(0);
    let missed = |newer: bool| match screen {
        true => pictures.keys().filter(|&n| !shown.contains(n) && (*n > last) == newer).count().to_string(),
        false => "-".into(),
    };
    let _ = writeln!(out, "# pictures skipped by the window\t{}", missed(false));
    let _ = writeln!(out, "# pictures not painted by the end\t{}", missed(true));
    let _ = writeln!(out, "# changes never shown: other tab, end\t{left}\t{}", waiting.len());
    let _ = writeln!(out, "# page frames on screen\t{frames}");
    let span = moving.as_secs_f64();
    let rate = if span > 0.0 { format!("{:.2}", f64::from(steps) / span) } else { "-".into() };
    let _ = writeln!(out, "# frames per second while the page changes: steps, seconds, rate\t{steps}\t{span:.3}\t{rate}");
    out
}

/// Значение, не меньше которого `percent` % упорядоченных `times`.
fn rank(times: &[Duration], percent: usize) -> Option<Duration> {
    times.get((times.len() * percent).div_ceil(100).max(1) - 1).copied()
}

#[cfg(test)]
impl Trace {
    /// Сколько отметок каждого вида: `Seen`, `Ask`, `Taken`, `Raster`, `Composed`, `Sent`, `Painted`.
    pub fn kinds(&self) -> [usize; 7] {
        let mut n = [0; 7];
        for (_, m) in &self.ring {
            n[match m {
                Mark::Seen { .. } => 0,
                Mark::Ask { .. } => 1,
                Mark::Taken { .. } => 2,
                Mark::Raster { .. } => 3,
                Mark::Composed { .. } => 4,
                Mark::Sent { .. } => 5,
                Mark::Painted { .. } => 6,
            }] += 1;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: &str = "frames per second while the page changes: steps, seconds, rate";

    fn d(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Строка итога без имени.
    fn line<'a>(text: &'a str, name: &str) -> &'a str {
        text.lines().find_map(|l| l.strip_prefix("# ")?.strip_prefix(name)?.strip_prefix('\t')).unwrap_or_else(|| panic!("нет «{name}»: {text}"))
    }

    fn composed(picture: u64, generation: u64, page: u64, new: bool) -> Mark {
        Mark::Composed { picture, tab: 1, generation, page, new, took: d(2) }
    }

    fn at(t: Instant, marks: &[(u64, Mark)]) -> Vec<(Instant, Mark)> {
        marks.iter().map(|&(n, m)| (t + d(n), m)).collect()
    }

    #[test]
    fn the_ring_keeps_the_newest_marks_in_the_same_memory() {
        let mut t = Trace::new(PathBuf::new());
        let room = t.ring.capacity();
        for n in 0..ROOM as u32 + 10 {
            t.asked((n, 1));
        }
        assert_eq!((t.ring.len(), t.ring.capacity()), (ROOM, room));
        let text = t.text();
        assert!(!text.contains("\t9x1\n") && text.contains("\t10x1\n") && text.contains(&format!("\t{}x1\n", ROOM + 9)), "{text}");
        assert_eq!(line(&text, "marks overwritten"), "10");
    }

    #[test]
    fn a_skipped_picture_is_counted_apart_and_the_oldest_change_is_timed() {
        let sent = |picture| Mark::Sent { picture, out: 0, took: d(1) };
        let painted = |picture| Mark::Painted { picture, out: 0 };
        let seen = |generation| Mark::Seen { tab: 1, generation };
        let marks = at(
            Instant::now(),
            &[
                (0, seen(1)),
                (0, Mark::Ask { tab: 1, size: (8, 6) }),
                // Повтор просьбы: ждут с первой.
                (20, Mark::Ask { tab: 1, size: (8, 6) }),
                (30, Mark::Taken { tab: 1, generation: 1, cost: d(10) }),
                (35, Mark::Raster { tab: 1, generation: 1, took: d(5), ok: true }),
                (40, composed(1, 1, 1, true)),
                (41, sent(1)),
                (50, seen(2)),
                (60, composed(2, 2, 2, true)),
                (61, sent(2)),
                (70, seen(3)),
                // Первую картинку окно не нарисовало: смену 1 на экран вывела вторая.
                (100, painted(2)),
                (110, composed(3, 2, 2, false)),
                (111, sent(3)),
                (120, painted(3)),
                (130, composed(4, 3, 3, true)),
                (131, sent(4)),
                (200, painted(4)),
                (210, composed(5, 3, 3, false)),
                (1000, seen(4)),
            ],
        );
        let text = summary(&marks);
        for (name, want) in [
            ("ask to pickup by the viewer, less capture", "1\t20.000\t20.000"),
            ("capture", "1\t10.000\t10.000"),
            ("raster", "1\t5.000\t5.000"),
            ("compose, new frame", "3\t2.000\t2.000"),
            ("compose, marks only", "2\t2.000\t2.000"),
            ("send", "4\t1.000\t1.000"),
            ("composed to painted", "3\t40.000\t70.000"),
            ("seen to painted, oldest change", "2\t100.000\t130.000"),
            ("pictures", "5"),
            ("pictures skipped by the window", "1"),
            ("pictures not painted by the end", "1"),
            ("changes never shown: other tab, end", "0\t1"),
            ("page frames on screen", "2"),
            (RATE, "1\t0.100\t10.00"),
        ] {
            assert_eq!(line(&text, name), want, "{name}");
        }
    }

    /// Кадр `n` вкладки `tab`: смена увидена в `seen`, на экране в `shown`.
    fn frame(n: u64, tab: u64, seen: u64, shown: u64) -> [(u64, Mark); 3] {
        let composed = Mark::Composed { picture: n, tab, generation: n, page: n, new: true, took: d(1) };
        [(seen, Mark::Seen { tab, generation: n }), (shown - 1, composed), (shown, Mark::Painted { picture: n, out: 0 })]
    }

    fn rate(frames: &[[(u64, Mark); 3]]) -> String {
        let mut marks = frames.concat();
        marks.sort_by_key(|m| m.0);
        line(&summary(&at(Instant::now(), &marks)), RATE).into()
    }

    #[test]
    fn idle_time_is_not_in_the_frame_rate_and_a_stall_is() {
        // Анимация, 5 с покоя, снова анимация: покой не в счёт.
        let idle = [frame(1, 1, 0, 10), frame(2, 1, 20, 110), frame(3, 1, 120, 210), frame(4, 1, 5210, 5300), frame(5, 1, 5310, 5500)];
        assert_eq!(rate(&idle), "3\t0.400\t7.50");
        // Страница менялась, а кадр шёл 3 с: это задержка показа, а не покой.
        assert_eq!(rate(&[frame(1, 1, 0, 10), frame(2, 1, 20, 3010)]), "1\t3.000\t0.33");
        // Смена увидена раньше, чем окно нарисовало прошлый кадр.
        assert_eq!(rate(&[frame(1, 1, 0, 100), frame(2, 1, 50, 200)]), "1\t0.100\t10.00");
        assert_eq!(rate(&[frame(1, 1, 0, 10), frame(2, 2, 20, 110)]), "0\t0.000\t-", "кадры разных вкладок");
    }

    #[test]
    fn a_picture_painted_before_the_sent_mark_is_timed_from_its_composition() {
        let marks = at(Instant::now(), &[(10, composed(1, 1, 1, true)), (14, Mark::Painted { picture: 1, out: 0 }), (15, Mark::Sent { picture: 1, out: 0, took: d(5) })]);
        assert_eq!(line(&summary(&marks), "composed to painted"), "1\t4.000\t4.000");
    }

    #[test]
    fn without_a_window_nothing_is_said_about_painting() {
        let marks = at(
            Instant::now(),
            &[
                (0, Mark::Seen { tab: 2, generation: 7 }),
                // Перешли на другую вкладку: той смены уже не покажут.
                (10, Mark::Seen { tab: 1, generation: 1 }),
                (20, composed(1, 1, 1, true)),
                (30, Mark::Sent { picture: 1, out: 0, took: d(10) }),
                (40, Mark::Sent { picture: 1, out: 1, took: d(10) }),
            ],
        );
        let text = summary(&marks);
        assert_eq!(line(&text, "seen to sent, oldest change"), "1\t20.000\t20.000");
        assert_eq!(line(&text, "composed to painted"), "0\t-\t-");
        assert_eq!(line(&text, "pictures skipped by the window"), "-");
        assert_eq!(line(&text, "changes never shown: other tab, end"), "1\t0");
        assert!(!text.contains("seen to painted"), "{text}");
    }

    #[test]
    fn an_empty_trace_has_no_numbers() {
        let text = Trace::new(PathBuf::new()).text();
        assert!(text.starts_with(HEAD), "{text}");
        assert_eq!(line(&text, "capture"), "0\t-\t-");
        assert_eq!(line(&text, RATE), "0\t0.000\t-");
    }

    #[test]
    fn percentiles_are_real_values() {
        let times: Vec<_> = (1..=20).map(d).collect();
        assert_eq!((rank(&times, 50), rank(&times, 95), rank(&times[..1], 95), rank(&[], 50)), (Some(d(10)), Some(d(19)), Some(d(1)), None));
    }
}
