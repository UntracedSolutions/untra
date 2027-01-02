// Copyright 2017 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78: third_party/blink/renderer/core/loader/idleness_detector.cc
//   (`IdlenessDetector`), core/frame/local_frame.cc:1406-1436 (`NetworkBecameAlmostIdle`,
//   `NetworkBecameIdle`: раз на документ кадра), core/frame/settings.json5:722
//   (`NetworkQuietTimeout` = 0,5 с).

//! Тишина сети главного кадра: CDP `Page.lifecycleEvent` «networkAlmostIdle» (не больше 2
//! запросов) и «networkIdle» (ни одного) после [`QUIET_WINDOW`] тишины, отметка времени —
//! начало тишины. Счёт — запросы загрузчика кадров ([`crate::netlog`], Blink
//! `ResourceFetcher::ActiveRequestCount`); навигации (документ верхнего уровня и кадров) идут
//! мимо `ResourceFetcher` и не считаются.

use std::time::{Duration, Instant};

/// `kNetworkQuietWindow` (`NetworkQuietTimeout` настроек — 0,5 с).
pub const QUIET_WINDOW: Duration = Duration::from_millis(500);
/// `kNetworkQuietMaximumConnections`.
const ALMOST_IDLE_REQUESTS: usize = 2;

/// Наступившая тишина: `true` — «networkAlmostIdle», `false` — «networkIdle»; время — её начало.
pub(crate) type Quiet = (bool, Instant);

/// Состояние `IdlenessDetector` кадра. Новый документ (`WillCommitLoad`) — новое состояние:
/// периоды тишины закрыты до `DOMContentLoaded` (`Start`).
#[derive(Default)]
pub(crate) struct Idleness {
    /// Запросы загрузчика кадра, исход которых поток страницы ещё не обработал (`ActiveRequestCount`).
    active: usize,
    /// Из них с исходом от потока сети: поток страницы учтёт его в [`Idleness::check`].
    arrived: usize,
    /// `HasFinishedParsing`: был `DOMContentLoaded` документа.
    parsed: bool,
    in_0: bool,
    in_2: bool,
    /// Отсчёт тишины (`network_N_quiet_`) и её начало (`network_N_quiet_start_time_`).
    quiet_0: Option<Instant>,
    quiet_2: Option<Instant>,
    start_0: Option<Instant>,
    start_2: Option<Instant>,
    /// `notified_initial_network_(almost_)idle_` кадра: событие — раз на документ.
    notified_0: bool,
    notified_2: bool,
}

impl Idleness {
    /// `DomContentLoadedEventFired` → `Start` (и после `document.open()`: события уже были —
    /// повторно не шлются).
    pub(crate) fn start(&mut self, now: Instant) {
        self.parsed = true;
        self.in_0 = true;
        self.in_2 = true;
        self.quiet_0 = None;
        self.quiet_2 = None;
        self.did_load(now);
    }

    /// `OnWillSendRequest`: запрос ещё не учтён, поэтому `+1`.
    pub(crate) fn will_send(&mut self) {
        let count = self.active + 1;
        self.active = count;
        if self.in_2 && count > ALMOST_IDLE_REQUESTS {
            self.quiet_2 = None;
        }
        if self.in_0 && count > 0 {
            self.quiet_0 = None;
        }
    }

    /// Исход запроса от потока сети. У Blink он доходит до детектора задачей главного потока
    /// (`DidFinishLoading`/`DidFailLoading` → `OnDidLoadResource`), той же, что ведёт к `load`: до
    /// неё запрос активен, сколько бы поток ни был занят.
    pub(crate) fn finished(&mut self) {
        self.arrived += 1;
    }

    /// `OnDidLoadResource`.
    fn did_load(&mut self, now: Instant) {
        if !self.parsed || (!self.in_0 && !self.in_2) || self.active > ALMOST_IDLE_REQUESTS {
            return;
        }
        // Ровно 2 — отсчёт заново; меньше — только если его не было.
        if self.in_2 && (self.active == ALMOST_IDLE_REQUESTS || self.quiet_2.is_none()) {
            self.quiet_2 = Some(now);
            self.start_2 = Some(now);
        }
        if self.active == 0 && self.in_0 {
            self.quiet_0 = Some(now);
            self.start_0 = Some(now);
        }
    }

    /// `WillProcessTask` задачи, начатой в `now`: тишина длиннее окна — событие (сначала
    /// «networkAlmostIdle»), период закрыт. Затем — исходы, пришедшие до задачи: их тишина с `now`.
    pub(crate) fn check(&mut self, now: Instant) -> Vec<Quiet> {
        let mut out = Vec::new();
        let over = |q: Option<Instant>| q.is_some_and(|q| now.saturating_duration_since(q) > QUIET_WINDOW);
        if self.in_2 && over(self.quiet_2) {
            self.in_2 = false;
            self.quiet_2 = None;
            if !std::mem::replace(&mut self.notified_2, true) {
                out.extend(self.start_2.map(|t| (true, t)));
            }
        }
        if self.in_0 && over(self.quiet_0) {
            self.in_0 = false;
            self.quiet_0 = None;
            if !std::mem::replace(&mut self.notified_0, true) {
                out.extend(self.start_0.map(|t| (false, t)));
            }
        }
        for _ in 0..std::mem::take(&mut self.arrived) {
            self.active = self.active.saturating_sub(1);
            self.did_load(now);
        }
        out
    }

    /// `DidProcessTask`: время задачи `begin..end` — не тишина. Исход, пришедший посреди неё, ждёт
    /// следующей ([`Idleness::check`]).
    pub(crate) fn task_done(&mut self, begin: Instant, end: Instant) {
        let spent = end.saturating_duration_since(begin);
        if self.in_2 {
            self.quiet_2 = self.quiet_2.map(|q| q + spent);
        }
        if self.in_0 {
            self.quiet_0 = self.quiet_0.map(|q| q + spent);
        }
    }

    /// Конец задачи разбора документа (вне цикла): остаток задачи после `DOMContentLoaded`
    /// (рассылка `load`) — не тишина.
    pub(crate) fn parse_done(&mut self, now: Instant) {
        self.quiet_2 = self.quiet_2.map(|_| now);
        self.quiet_0 = self.quiet_0.map(|_| now);
    }

    /// Когда тишина дойдёт до конца окна (для хозяина потока страницы: у Chrome задачу к этому
    /// времени даёт поток рендерера, в крайнем случае сторож `kNetworkQuietWatchdog`).
    /// Необработанный исход — сразу: задачи цикла у него может и не быть (запрос отменён). Ноль — как у готовой
    /// задачи: хозяин, который качает цикл только по готовой работе, до [`Self::check`] иначе не дойдёт.
    pub(crate) fn due(&self, now: Instant) -> Option<Duration> {
        if self.arrived > 0 && self.parsed && (self.in_0 || self.in_2) {
            return Some(Duration::ZERO);
        }
        // Условие строгое (`> окна`): на самой границе — ещё миллисекунда.
        let left = |end: Instant| if now > end { Duration::ZERO } else { (end - now).max(Duration::from_millis(1)) };
        let end = |on: bool, q: Option<Instant>| q.filter(|_| on).map(|q| left(q + QUIET_WINDOW));
        [end(self.in_2, self.quiet_2), end(self.in_0, self.quiet_0)].into_iter().flatten().min()
    }

    /// `GetNetworkAlmostIdleTime`/`GetNetworkIdleTime` (повтор событий при включении): начало последней тишины,
    /// как у Blink, — и до конца её окна (событие ещё не наступило).
    pub(crate) fn times(&self) -> (Option<Instant>, Option<Instant>) {
        (self.start_2, self.start_0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Исход запроса, обработанный потоком страницы в `at`.
    fn finish(d: &mut Idleness, at: Instant) {
        d.finished();
        assert!(d.check(at).is_empty());
    }

    #[test]
    fn quiet_after_window_from_quiet_start() {
        let t0 = Instant::now();
        let mut d = Idleness::default();
        d.will_send();
        d.will_send();
        d.will_send();
        assert!(d.check(t0 + Duration::from_secs(1)).is_empty(), "до DOMContentLoaded периодов нет");
        d.start(t0);
        assert_eq!(d.due(t0), None, "три запроса: тишины нет");
        finish(&mut d, t0 + Duration::from_millis(10));
        let two = t0 + Duration::from_millis(10);
        assert_eq!(d.times(), (Some(two), None), "начало тишины видно и до конца окна, как у Blink");
        assert!(d.check(two + QUIET_WINDOW).is_empty(), "окно строгое");
        assert_eq!(d.check(two + QUIET_WINDOW + Duration::from_millis(1)), vec![(true, two)]);
        finish(&mut d, t0 + Duration::from_millis(600));
        finish(&mut d, t0 + Duration::from_millis(700));
        let zero = t0 + Duration::from_millis(700);
        assert_eq!(d.due(zero), Some(QUIET_WINDOW));
        assert_eq!(d.check(zero + QUIET_WINDOW + Duration::from_millis(1)), vec![(false, zero)]);
        d.start(zero + Duration::from_secs(1));
        assert!(d.check(zero + Duration::from_secs(3)).is_empty(), "раз на документ");
    }

    /// Время задач — не тишина: начало отсчёта сдвинуто, отметка события прежняя.
    #[test]
    fn busy_task_shifts_quiet() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut d = Idleness::default();
        d.task_done(t0, t0 + ms(900));
        d.start(t0);
        d.task_done(t0, t0 + ms(900));
        assert!(d.check(t0 + ms(1400)).is_empty());
        assert_eq!(d.check(t0 + ms(1401)), vec![(true, t0), (false, t0)]);
        d.task_done(t0, t0 + ms(900));
        assert_eq!(d.due(t0), None);
    }

    /// Исход посреди задачи — отсчёт с её конца, без прибавки всей длительности; `Start`
    /// внутри задачи сдвигается на всю длительность (как у Blink).
    #[test]
    fn outcome_inside_task_counts_from_its_end() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut d = Idleness::default();
        d.start(t0);
        d.will_send();
        d.finished();
        d.task_done(t0 + ms(100), t0 + ms(5000));
        assert_eq!(d.due(t0 + ms(5000)), Some(Duration::ZERO), "исход ждёт обработки");
        assert!(d.check(t0 + ms(5000)).is_empty());
        assert!(d.check(t0 + ms(5500)).iter().all(|(almost, _)| *almost));
        assert_eq!(d.check(t0 + ms(5501)).last(), Some(&(false, t0 + ms(5000))));

        let mut d = Idleness::default();
        d.start(t0 + ms(400));
        d.task_done(t0, t0 + ms(700));
        // Отсчёт (1100) позже начала следующей задачи — всё ещё от `Start`, не исход.
        d.task_done(t0 + ms(710), t0 + ms(711));
        assert!(d.check(t0 + ms(1601)).is_empty());
        let at = t0 + ms(400);
        assert_eq!(d.check(t0 + ms(1602)), vec![(true, at), (false, at)]);
    }

    /// Истёкшее окно — готовая работа, пока её не исполнят; на самой границе — ещё не истёкшее.
    #[test]
    fn expired_window_is_ready_work() {
        let (t0, ms) = (Instant::now(), Duration::from_millis);
        let mut d = Idleness::default();
        d.start(t0);
        assert_eq!(d.due(t0 + ms(400)), Some(ms(100)));
        assert_eq!(d.due(t0 + QUIET_WINDOW), Some(ms(1)));
        assert!(d.check(t0 + QUIET_WINDOW).is_empty());
        assert_eq!(d.due(t0 + ms(501)), Some(Duration::ZERO));
        assert_eq!(d.check(t0 + ms(501)).len(), 2);
        assert_eq!(d.due(t0 + ms(501)), None);
    }

    /// Тихая страница, просьба кадра позже окна тишины: хозяин, который качает цикл только по готовой работе, кадр получает.
    #[test]
    fn late_frame_request_is_served_when_only_ready_work_is_pumped() {
        let ms = Duration::from_millis;
        let watch = crate::Watch::new();
        let profile = untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
        let opts = crate::LoadOptions { profile: Some(std::sync::Arc::new(profile)), watch: Some(watch.clone()), ..crate::LoadOptions::DEFAULT };
        let mut p = crate::Page::load_with(b"<!DOCTYPE html><div id=d>text</div>", opts).unwrap();
        p.evaluate("d.offsetWidth").unwrap();
        // Готового у страницы не осталось: дальше только срок тишины.
        p.run_until_idle(crate::RunLimits { max_tasks: 1_000, max_time: ms(100) });
        p.expect_capture_cost_for_testing(ms(20));
        std::thread::sleep(QUIET_WINDOW + ms(100));
        let served = (0..3).any(|_| {
            if p.next_work().is_some_and(|due| due.is_zero()) {
                p.run_until_idle(crate::RunLimits { max_tasks: 1_000, max_time: ms(10) });
            }
            watch.request_frame(640, 480);
            p.serve_watch();
            watch.take_frame().is_some()
        });
        assert!(served, "кадра нет; работа через {:?}", p.next_work());
    }

    #[test]
    fn new_request_resets_quiet() {
        let t0 = Instant::now();
        let mut d = Idleness::default();
        d.start(t0);
        d.will_send();
        assert_eq!(d.due(t0), Some(QUIET_WINDOW), "один запрос: почти тишина идёт");
        finish(&mut d, t0 + Duration::from_millis(300));
        assert_eq!(d.check(t0 + Duration::from_millis(600)), vec![(true, t0)]);
        assert_eq!(d.check(t0 + Duration::from_millis(801)), vec![(false, t0 + Duration::from_millis(300))]);
        assert_eq!(d.times(), (Some(t0), Some(t0 + Duration::from_millis(300))));
    }

    /// Ответ на картинку ждёт [`Held::answer`], остальное — сразу.
    #[derive(Default)]
    struct Held(std::sync::Mutex<Vec<(crate::Request, crate::Reply)>>);

    impl crate::ResourceLoader for Held {
        fn start(&self, request: crate::Request, reply: crate::Reply) {
            if request.url.path() == "/i" {
                self.0.lock().unwrap().push((request, reply));
            } else {
                respond(request, reply, 200, "<!DOCTYPE html><img src=/i>");
            }
        }
    }

    fn respond(request: crate::Request, reply: crate::Reply, status: u16, body: &str) {
        reply.send(Ok(crate::Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }

    impl Held {
        /// Исход картинки — с другого потока, как у сети.
        fn answer(&self) {
            let (request, reply) = self.0.lock().unwrap().pop().expect("картинка запрошена");
            std::thread::spawn(move || respond(request, reply, 404, "")).join().unwrap();
        }
    }

    /// Ответ пришёл, а поток страницы добрался до него позже окна тишины: `OnDidLoadResource` у Blink —
    /// на главном потоке, поэтому «networkIdle» — после `load`, через окно от обработки ответа.
    #[test]
    fn late_page_thread_does_not_put_idle_before_load() {
        let ms = Duration::from_millis;
        for pumped in [false, true] {
            let l = std::sync::Arc::new(Held::default());
            let opts = crate::LoadOptions { loader: Some(l.clone()), ..crate::LoadOptions::DEFAULT };
            let mut p = crate::Page::load_url(crate::Url::parse("https://a.test/").unwrap(), opts).unwrap();
            let run = |p: &mut crate::Page, max_time| p.run_until_idle(crate::RunLimits { max_tasks: 1000, max_time });
            if pumped {
                run(&mut p, ms(20));
            }
            l.answer();
            std::thread::sleep(QUIET_WINDOW + ms(100));
            let resumed = Instant::now();
            let mut seen = Vec::new();
            while !seen.iter().any(|(n, _)| *n == "networkIdle") {
                assert!(resumed.elapsed() < Duration::from_secs(30), "нет networkIdle: {seen:?}");
                run(&mut p, ms(20));
                seen.extend(p.take_lifecycle_events().into_iter().map(|e| (e.kind.name(), e.at)));
                std::thread::sleep(p.next_work().unwrap_or_default().min(ms(20)));
            }
            let names: Vec<&str> = seen.iter().map(|e| e.0).collect();
            assert_eq!(names, ["DOMContentLoaded", "networkAlmostIdle", "load", "networkIdle"], "прокачка до ответа: {pumped}");
            assert!(seen[3].1 >= resumed, "начало тишины — обработка ответа, а не его приход");
        }
    }
}
