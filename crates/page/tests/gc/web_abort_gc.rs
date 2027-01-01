//! Связь Streams с `AbortSignal` (`StreamSignals`): снятие алгоритма сразу, цикл событий не
//! занят незавершённой перекачкой, сигнал в цикле с источником собирается. Идёт под
//! `serial()`; проверки идут по очереди из одного теста: счётчик живых объектов общий
//! для потоков теста.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn signals() -> usize {
    live_of("AbortSignal").0
}

/// Бесконечный поток с `pipeTo` и непрерванным сигналом не держит цикл событий.
fn pending_pipe_does_not_keep_loop_busy() {
    let mut p = load();
    ev(&mut p, "globalThis.c = new AbortController(); globalThis.rs = new ReadableStream();
        rs.pipeTo(new WritableStream(), { signal: c.signal }).catch(() => {}); 0");
    let r = p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(0) });
    assert!(matches!(r, RunOutcome::Idle), "цикл занят перекачкой");
}

/// Завершённая перекачка снимает алгоритм сразу: зависимый сигнал больше не активен и собирается.
fn finished_pipe_releases_dependent_signal() {
    let mut p = load();
    p.collect_garbage_precise();
    let base = signals();
    ev(&mut p, "globalThis.c = new AbortController(); globalThis.done = false;
        { const dep = AbortSignal.any([c.signal]);
          new ReadableStream({ start(k) { k.close(); } })
              .pipeTo(new WritableStream(), { signal: dep }).then(() => { done = true; }); } 0");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(0) });
    assert_eq!(ev(&mut p, "done"), "true");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    // Остались только сигнал `c` и сигналы контроллеров записи, которые держит окно (`WritableStream` собран).
    assert!(signals() <= base + 1, "зависимый сигнал удержан: {} при базе {base}", signals());
}

/// Сигнал в цикле с источником перекачки (источник → перекачка → сигнал → алгоритм → источник) собирается.
fn signal_cycle_with_source_is_collected() {
    let mut p = load();
    p.collect_garbage_precise();
    let base = signals();
    ev(&mut p, "(function () {
        for (let i = 0; i < 5; i++) {
            const c = new AbortController(), rs = new ReadableStream();
            rs.sig = c.signal; c.signal.rs = rs;
            rs.pipeTo(new WritableStream(), { signal: c.signal }).catch(() => {});
        }
    })(); 0");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(0) });
    assert!(signals() > base);
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert!(signals() <= base, "сигналы в цикле не собраны: {} при базе {base}", signals());
}

#[test]
fn stream_signal_links() {
    let _serial = crate::serial();
    pending_pipe_does_not_keep_loop_busy();
    finished_pipe_releases_dependent_signal();
    signal_cycle_with_source_is_collected();
}
