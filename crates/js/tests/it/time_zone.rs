//! `TimeZoneGroup`: пояс `Date` и `Intl` — у изолята своей группы, а не у процесса. Образец — Blink
//! `TimeZoneController` (`core/timezone/timezone_controller.cc`), где граница — процесс рендерера.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use untra_js::event_loop::{self, RunLimits};
use untra_js::{Runtime, TimeZoneGroup};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8;

/// Пояс `Intl` и смещение `Date` зимой и летом 2026 года, минуты.
const PROBE: &str = "[Intl.DateTimeFormat().resolvedOptions().timeZone, new Date(2026, 0, 15).getTimezoneOffset(), \
    new Date(2026, 6, 15).getTimezoneOffset()].join()";
const TOKYO: &str = "Asia/Tokyo,-540,-540";
const BERLIN: &str = "Europe/Berlin,-60,-120";
const NEW_YORK: &str = "America/New_York,300,240";

struct Realm {
    ctx: GlobalRef<v8::Context>,
    rt: Runtime,
}

impl Realm {
    fn new(group: &TimeZoneGroup) -> Self {
        Self::with(Some(group))
    }

    fn with(group: Option<&TimeZoneGroup>) -> Self {
        let mut rt = Runtime::new();
        let ctx = rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let ctx = glue::new_context(hs, None);
            let s = &mut v8::ContextScope::new(hs, ctx);
            if let Some(g) = group {
                g.join(glue::cx(s));
            }
            GlobalRef::new(s, ctx)
        });
        Realm { ctx, rt }
    }

    fn probe(&mut self) -> String {
        let ctx = &self.ctx;
        self.rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let ctx = ctx.get(hs);
            let s = &mut v8::ContextScope::new(hs, ctx);
            let src = v8::String::new(s, PROBE).expect("строка");
            v8::Script::compile(s, src, None).and_then(|x| x.run(s)).expect("проба").to_rust_string_lossy(s)
        })
    }

    fn set(&mut self, group: &TimeZoneGroup, zone: Option<&str>) -> Result<(), String> {
        let ctx = &self.ctx;
        self.rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let ctx = ctx.get(hs);
            let s = &mut v8::ContextScope::new(hs, ctx);
            group.set(glue::cx(s), zone)
        })
    }

    fn run(&mut self) {
        let limits = RunLimits { max_tasks: 1000, max_time: Duration::from_secs(10) };
        self.rt.scope(|rs| event_loop::run_until_idle(rs, limits));
    }
}

fn group(base: &str, zone: Option<&str>) -> TimeZoneGroup {
    untra_js::init(untra_js::InitOptions::default());
    TimeZoneGroup::new(Some(base), zone).expect("пояс")
}

/// Кеш дат уже построен: смена видна сразу и в `Date`, и в `Intl`; снятие возвращает исходный пояс;
/// неизвестный пояс ничего не меняет.
#[test]
fn override_applies_to_a_running_isolate() {
    let g = group("Europe/Berlin", None);
    let mut r = Realm::new(&g);
    assert_eq!(r.probe(), BERLIN);
    r.set(&g, Some("Asia/Tokyo")).expect("пояс");
    assert_eq!(r.probe(), TOKYO);
    for bad in ["", "No/Such_Zone", "Etc/Unknown", "Азия/Токио", "Asia/Tokyo\0"] {
        assert!(r.set(&g, Some(bad)).is_err(), "{bad:?}");
        assert_eq!(r.probe(), TOKYO, "{bad:?}");
    }
    r.set(&g, None).expect("снятие");
    assert_eq!(r.probe(), BERLIN);
    assert!(TimeZoneGroup::new(Some("No/Such_Zone"), None).is_err());
    assert!(TimeZoneGroup::new(None, Some("No/Such_Zone")).is_err());
}

/// Смещение с цифрами Unicode: исходный пояс — как у ICU, переопределение — только ASCII (Blink `Ascii()`).
#[test]
fn unicode_digits_only_in_the_base_zone() {
    let ascii = Realm::new(&group("GMT+9", None)).probe();
    let g = group("GMT+٩", None);
    let mut r = Realm::new(&g);
    assert_eq!(r.probe(), ascii);
    assert!(r.set(&g, Some("GMT+٥")).is_err());
    assert_eq!(r.probe(), ascii);
    assert!(TimeZoneGroup::new(Some("Азия/Токио"), None).is_err());
}

/// Изолят чужой группы на другом потоке смены не видит — ни живой, ни созданный после неё; изолят
/// той же группы видит её задачей цикла, новый — сразу.
#[test]
fn other_groups_keep_their_zone() {
    let (ours, other) = (group("Europe/Berlin", None), group("America/New_York", None));
    let mut r = Realm::new(&ours);
    let (to_test, from) = mpsc::channel();
    let threads: Vec<_> = [other.clone(), ours.clone()]
        .into_iter()
        .map(|g| {
            let (to_test, (to, from_test)) = (to_test.clone(), mpsc::channel::<()>());
            let th = std::thread::spawn(move || {
                let mut r = Realm::new(&g);
                to_test.send(r.probe()).expect("тест");
                from_test.recv().expect("тест");
                r.run();
                r.probe()
            });
            (to, th)
        })
        .collect();
    let mut before = [from.recv().expect("поток"), from.recv().expect("поток")];
    before.sort();
    assert_eq!(before, [NEW_YORK, BERLIN]);
    r.set(&ours, Some("Asia/Tokyo")).expect("пояс");
    let after: Vec<String> = threads
        .into_iter()
        .map(|(to, th)| {
            to.send(()).expect("поток");
            th.join().expect("поток")
        })
        .collect();
    assert_eq!(after, [NEW_YORK, TOKYO]);
    for (g, want) in [(other, NEW_YORK), (ours, TOKYO)] {
        assert_eq!(std::thread::spawn(move || Realm::new(&g).probe()).join().expect("поток"), want);
    }
    assert_eq!(r.probe(), TOKYO);
}

/// Изоляты, созданные во время смен с другого потока: чужая группа не видит их ни разу, своя сходится к
/// последнему поясу, `Date` и `Intl` не расходятся ни в одном чтении.
#[test]
fn isolates_created_during_a_change_settle_on_the_last_zone() {
    let (ours, other) = (group("Europe/Berlin", None), group("America/New_York", None));
    let mut r = Realm::new(&ours);
    let stop = Arc::new(AtomicBool::new(false));
    let threads: Vec<_> = [(ours.clone(), true), (other, false)]
        .into_iter()
        .map(|(g, own)| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut made = 0;
                loop {
                    let last = stop.load(Ordering::Acquire);
                    let mut r = Realm::new(&g);
                    made += 1;
                    for _ in 0..3 {
                        let got = r.probe();
                        let want: &[&str] = if own { &[BERLIN, TOKYO] } else { &[NEW_YORK] };
                        assert!(want.contains(&got.as_str()), "{got}");
                        r.run();
                    }
                    if last && made >= 3 {
                        return r.probe();
                    }
                }
            })
        })
        .collect();
    for i in 0..200 {
        r.set(&ours, (i % 2 == 0).then_some("Asia/Tokyo")).expect("пояс");
        assert_eq!(r.probe(), if i % 2 == 0 { TOKYO } else { BERLIN });
    }
    r.set(&ours, Some("Asia/Tokyo")).expect("пояс");
    stop.store(true, Ordering::Release);
    let last: Vec<String> = threads.into_iter().map(|t| t.join().expect("поток")).collect();
    assert_eq!(last, [TOKYO, NEW_YORK]);
}

/// Поток покидает группу вместе с `Runtime`: следующий изолят того же потока, вне групп, видит общий пояс.
#[test]
fn zone_leaves_the_thread_with_its_runtime() {
    untra_js::init(untra_js::InitOptions::default());
    let shared = Realm::with(None).probe();
    for (zone, want) in [("Asia/Tokyo", TOKYO), ("America/New_York", NEW_YORK)] {
        assert_eq!(Realm::new(&group("Europe/Berlin", Some(zone))).probe(), want);
        assert_eq!(Realm::with(None).probe(), shared);
    }
}

/// Псевдоним действующего переопределения его не меняет, псевдоним исходного пояса первым не виден
/// (Blink `SetTimeZoneOverride`, `ChangeTimeZoneOverride`, `ClearTimeZoneOverride`).
#[test]
fn aliases_follow_the_blink_controller() {
    const ID: &str = "Asia/Kolkata";
    let g = group(ID, None);
    let mut r = Realm::new(&g);
    let base = r.probe();
    r.set(&g, Some("Asia/Calcutta")).expect("пояс");
    assert_eq!((r.probe(), g.zone_override().as_deref()), (base.clone(), Some("Asia/Calcutta")));
    r.set(&g, Some("Asia/Tokyo")).expect("пояс");
    r.set(&g, Some("Japan")).expect("пояс");
    assert_eq!((r.probe().as_str(), g.zone_override().as_deref()), (TOKYO, Some("Asia/Tokyo")));
    assert!(r.set(&g, Some("No/Such_Zone")).is_err());
    assert_eq!(g.zone_override().as_deref(), Some("Asia/Tokyo"));
    r.set(&g, None).expect("пояс");
    assert_eq!((r.probe(), g.zone_override()), (base, None));
}
