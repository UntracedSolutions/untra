#![forbid(unsafe_code)]
//! Пересчёт пересечений только по необходимости (Blink `IntersectionObservation::needs_update_`,
//! `LocalFrameView::intersection_observation_state_`): после первой записи кадры без изменений
//! геометрию не считают и записей не дают; изменение раскладки, прокрутка окна и контейнера,
//! размер окна — пересчитывают. `untra_dom::intersection_count_for_testing` — число вычислений
//! геометрии на потоке теста. Профиль windows-x64: окно 929×861.

use std::sync::Arc;
use untra_dom::intersection_count_for_testing as computed;
use untra_dom::intersection_style_reads_for_testing as style_reads;
use untra_page::{DeviceMetrics, LoadOptions, Page};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    // Кадры идут только с частотой экрана (ADR 042).
    p.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(p)), ..LoadOptions::DEFAULT };
    let mut page = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    ev(
        &mut page,
        "window.log = []; window.frames_ = n => new Promise(r => { const f = () => --n <= 0 ? r() : requestAnimationFrame(f); requestAnimationFrame(f); }); 1",
    );
    page
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Выполняет `src`, ждёт кадры и забирает записи журнала.
fn step(p: &mut Page, src: &str) -> String {
    ev(p, &format!("(async () => {{ {src}; await frames_(4); return log.splice(0).join(' '); }})()"))
}

const CB: &str = "e => e.forEach(x => log.push(x.target.id + ':' + x.isIntersecting))";

#[test]
fn layout_and_scroll_updates() {
    let mut p = load(
        "<!DOCTYPE html><body style=margin:0>\
         <div id=s style='overflow:auto;width:100px;height:100px'><div id=inner style='margin-top:300px;height:10px'></div></div>\
         <div id=a style='width:100px;height:50px'></div>\
         <div id=far style='position:absolute;top:5000px;width:10px;height:10px'></div>\
         <div style='height:10000px'></div>",
    );
    let first = step(&mut p, &format!("window.io = new IntersectionObserver({CB}); io.observe(a); io.observe(far); io.observe(inner)"));
    assert_eq!(first, "a:true far:false inner:false");
    let base = computed();
    // Кадры без изменений: ни вычислений, ни записей.
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), base);
    // Изменение раскладки: все наблюдения кадра — заново, запись — только у изменившейся цели.
    assert_eq!(step(&mut p, "a.style.marginTop = '3000px'"), "a:false");
    assert_eq!(computed(), base + 3);
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), base + 3);
    // Прокрутка окна.
    assert_eq!(step(&mut p, "scrollTo(0, 4950)"), "far:true");
    assert_eq!(computed(), base + 6);
    assert_eq!(step(&mut p, "scrollTo(0, 0)"), "far:false");
    // Прокрутка контейнера.
    assert_eq!(step(&mut p, "s.scrollTop = 300"), "inner:true");
    let n = computed();
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), n);
    // Изменение без влияния на пересечения пересчитывает, но записей не даёт.
    assert_eq!(step(&mut p, "a.style.width = '90px'"), "");
    assert_eq!(computed(), n + 3);
}

#[test]
fn viewport_resize_updates() {
    let mut p = load(
        "<!DOCTYPE html><body style=margin:0>\
         <div id=t style='position:absolute;top:904px;width:10px;height:10px'></div>",
    );
    assert_eq!(step(&mut p, &format!("new IntersectionObserver({CB}).observe(t)")), "t:false");
    let base = computed();
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), base);
    let m = DeviceMetrics { width: 800, height: 1004, ..Default::default() };
    p.set_device_metrics_override(m).expect("метрики");
    assert_eq!(step(&mut p, ""), "t:true");
    assert_eq!(computed(), base + 1);
}

#[test]
fn margin_and_threshold_updates() {
    let mut p = load(
        "<!DOCTYPE html><body style=margin:0>\
         <div id=t style='position:absolute;top:961px;width:10px;height:10px'></div>\
         <div id=u style='position:absolute;top:821px;width:10px;height:100px'></div>",
    );
    let setup = "window.cb = name => e => e.forEach(x => log.push(name + ':' + x.target.id + ':' + x.isIntersecting));
        new IntersectionObserver(cb('plain')).observe(t);
        new IntersectionObserver(cb('margin'), {rootMargin: '0px 0px 200px 0px'}).observe(t);
        new IntersectionObserver(cb('half'), {threshold: 0.5}).observe(u)";
    assert_eq!(step(&mut p, setup), "plain:t:false margin:t:true half:u:false");
    // Выход из расширенного корня — запись только у наблюдателя с полями.
    assert_eq!(step(&mut p, "t.style.top = '1104px'"), "margin:t:false");
    // Переход порога 0.5 (0.4 → 0.6) — запись; внутри того же порога (0.6 → 0.7) — нет.
    assert_eq!(step(&mut p, "u.style.top = '801px'"), "half:u:true");
    assert_eq!(step(&mut p, "u.style.top = '791px'"), "");
    // Новое наблюдение даёт первую запись, у прежних записей нет.
    assert_eq!(step(&mut p, "new IntersectionObserver(cb('late'), {threshold: 0.5}).observe(u)"), "late:u:true");
}

#[test]
fn iframe_target_follows_parent() {
    let mut p = load(
        "<!DOCTYPE html><body style=margin:0>\
         <iframe id=f style='position:absolute;top:0;border:0;width:200px;height:100px' \
         srcdoc='<body style=margin:0><div id=t style=height:20px></div>'></iframe>\
         <div style='height:10000px'></div>",
    );
    let setup = format!(
        "await new Promise(r => {{ const w = () => f.contentDocument && f.contentDocument.getElementById('t') ? r() : setTimeout(w, 10); w(); }});
         new f.contentWindow.IntersectionObserver({CB}).observe(f.contentDocument.getElementById('t'))"
    );
    assert_eq!(step(&mut p, &setup), "t:true");
    let base = computed();
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), base);
    // Раскладка родителя и прокрутка родителя — пересчёт цели в дочернем документе.
    assert_eq!(step(&mut p, "f.style.top = '5000px'"), "t:false");
    assert_eq!(step(&mut p, "scrollTo(0, 4950)"), "t:true");
    // Прокрутка внутри кадра.
    assert_eq!(step(&mut p, "f.contentDocument.body.style.height = '1000px'; f.contentWindow.scrollTo(0, 500)"), "t:false");
    let n = computed();
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), n);
}

/// Цель в теневом дереве: первая запись, без пересчёта в кадрах без изменений, пересчёт при
/// раскладке и прокрутке окна.
#[test]
fn shadow_target_updates() {
    let mut p = load("<!DOCTYPE html><body style=margin:0><div id=h></div><div style='height:10000px'></div>");
    let setup = "const r = h.attachShadow({mode: 'open'}); r.innerHTML = '<div id=st style=height:50px></div>';
         window.st = r.getElementById('st');
         new IntersectionObserver(e => e.forEach(x => log.push(x.target === st))).observe(st)";
    assert_eq!(step(&mut p, setup), "true");
    let base = computed();
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), base);
    step(&mut p, "h.style.paddingTop = '10px'");
    assert_eq!(computed(), base + 1);
    step(&mut p, "scrollTo(0, 500)");
    assert_eq!(computed(), base + 2);
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(computed(), base + 2);
}

/// Цель в теневом дереве и назначенная слоту (Blink `GetTargetLayoutObject` — `isConnected` с
/// учётом теней; цепочка содержащих блоков — по плоскому дереву: корень тени → хозяин, назначенный
/// узел → слот). WPT `intersection-observer/shadow-content.html`, `slotted-target.html`.
#[test]
fn shadow_and_slotted_targets() {
    let mut p = load(
        "<!DOCTYPE html><body style=margin:0>\
         <x-in id=a style=display:block></x-in>\
         <x-in id=b style='display:block;overflow:hidden;height:0'></x-in>\
         <div id=d><span id=ds style='display:block;height:20px'></span></div>\
         <div id=e><span id=es style='display:block;height:20px'></span></div>\
         <x-in id=c style=display:block></x-in>",
    );
    let setup = "window.cb = e => e.forEach(x => log.push(x.target.id + ':' + x.isIntersecting + ':' + x.intersectionRatio));
        const shadow = (h, html) => { const r = h.attachShadow({mode: 'open'}); r.innerHTML = html; return r; };
        window.io = new IntersectionObserver(cb, {threshold: 0.5});
        io.observe(shadow(a, '<div id=at style=height:24px></div>').getElementById('at'));
        io.observe(shadow(b, '<div id=bt style=height:24px></div>').getElementById('bt'));
        io.observe(shadow(c, '<div id=ct style=margin-top:3000px;height:24px></div>').getElementById('ct'));
        shadow(d, '<div><slot></slot></div>');
        shadow(e, '<div style=overflow:hidden;height:0><slot></slot></div>');
        io.observe(ds); io.observe(es);
        const off = document.createElement('x-in');
        io.observe(shadow(off, '<div id=ot style=height:24px></div>').getElementById('ot'))";
    assert_eq!(step(&mut p, setup), "at:true:1 bt:false:0 ct:false:0 ds:true:1 es:false:0 ot:false:0");
    // Обрезка хозяином снята — запись по цели в тени.
    assert_eq!(step(&mut p, "b.style.height = 'auto'"), "bt:true:1");
}

/// Стили общих предков за проход читаются раз (Blink берёт отсечения из дерева свойств отрисовки
/// и стилей не читает вовсе): 50 целей и 22 предка — 72 чтения, а не 50 × 22 × 2.
#[test]
fn shared_ancestors_are_read_once_per_pass() {
    let kids: String = (0..50).map(|i| format!("<p id=p{i}>x</p>")).collect();
    let mut p = load(&format!("<!DOCTYPE html><body>{}{kids}{}", "<div>".repeat(20), "</div>".repeat(20)));
    step(&mut p, &format!("window.io = new IntersectionObserver({CB}); document.querySelectorAll('p').forEach(e => io.observe(e))"));
    let (n, reads) = (computed(), style_reads());
    // Один проход: раскладка меняется, пересечения — нет.
    assert_eq!(step(&mut p, "p49.style.height = '40px'"), "");
    assert_eq!(computed(), n + 50);
    assert_eq!(style_reads(), reads + 50 + 22);
    assert_eq!(step(&mut p, ""), "");
    assert_eq!(style_reads(), reads + 50 + 22);
}

/// У целей с общим предком цепочки содержащих блоков разные, а смена его стиля видна в следующем
/// же кадре: `position` предка меняет блок `absolute`, `overflow` и `contain` — отсечение.
#[test]
fn shared_ancestor_style_changes_are_seen() {
    let mut p = load(
        "<!DOCTYPE html><body style=margin:0>\
         <div id=c style='overflow:hidden;width:100px;height:50px;padding-top:1px'>\
         <div id=s style='margin-top:100px;height:10px'></div>\
         <div id=a style='position:absolute;top:200px;width:10px;height:10px'></div>\
         <div id=f style='position:fixed;top:300px;width:10px;height:10px'></div>\
         <div style='position:relative'><div id=r style='position:absolute;top:100px;width:10px;height:10px'></div></div>\
         </div>",
    );
    let observe = format!("window.io = new IntersectionObserver({CB}); [s, a, f, r].forEach(e => io.observe(e))");
    assert_eq!(step(&mut p, &observe), "s:false a:true f:true r:false");
    assert_eq!(step(&mut p, "c.style.position = 'relative'"), "a:false");
    assert_eq!(step(&mut p, "c.style.overflow = 'visible'"), "s:true a:true r:true");
    // `contain: paint` — и содержащий блок для `fixed`; здесь проверяется только отсечение.
    assert_eq!(step(&mut p, "io.unobserve(f); c.style.contain = 'paint'"), "s:false a:false r:false");
}

/// Плотные индексы элементов у документов свои: предок цели в кадре не получает отсечения предка
/// с тем же индексом в родителе (четвёртый элемент обоих документов).
#[test]
fn ancestors_of_two_documents_are_not_mixed() {
    let mut p = load(
        "<!DOCTYPE html><html><head></head><body style=margin:0>\
         <div style='overflow:hidden;height:50px;padding-top:1px'><div id=t style='margin-top:100px;height:10px'></div></div>\
         <iframe id=f style='border:0;width:200px;height:200px'></iframe>",
    );
    let setup = format!(
        "const d = f.contentDocument; d.body.style.margin = 0;
         d.body.innerHTML = '<div style=\"height:50px;padding-top:1px\"><div id=u style=\"margin-top:100px;height:10px\"></div></div>';
         window.io = new IntersectionObserver({CB}); io.observe(t); io.observe(d.getElementById('u'))"
    );
    assert_eq!(step(&mut p, &setup), "t:false u:true");
}
