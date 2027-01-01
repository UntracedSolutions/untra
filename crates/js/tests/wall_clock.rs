//! `Date.now()` идёт по тем же часам, что `performance.timeOrigin` (`SystemTime`):
//! платформа V8 берёт время у процесса, а не у `v8::base::Time` (в Windows он
//! отстаёт до ~16 мс). Платформа — своя прослойка C++ над `DefaultPlatform`
//! (ADR 057): изоляты на разных потоках создаются и уничтожаются с ней.
#![forbid(unsafe_code)]

use std::time::{SystemTime, UNIX_EPOCH};
use untra_js_core::glue;
use untra_js_core::v8;

fn wall_millis() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as f64
}

fn date_now_follows_system_time() {
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let src = v8::String::new(s, "Date.now()").unwrap();
        let script = v8::Script::compile(s, src, None).unwrap();
        // Около 50 мс подряд: грубые часы Windows стоят до 16 мс и выпали бы из
        // промежутка в большинстве проб.
        let end = wall_millis() + 50.0;
        loop {
            let before = wall_millis();
            let now = script.run(s).unwrap().number_value(s).unwrap();
            let after = wall_millis();
            assert!(before <= now && now <= after, "Date.now() {now} вне [{before}, {after}]");
            if after >= end {
                break;
            }
        }
    });
}

#[test]
fn date_now_and_system_time_are_one_clock() {
    untra_js::init(untra_js::InitOptions::default());
    date_now_follows_system_time();
    let threads: Vec<_> = (0..4)
        .map(|_| std::thread::spawn(|| (0..3).for_each(|_| date_now_follows_system_time())))
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}
