#![forbid(unsafe_code)]
//! Готовая раскладка для зрителя `--show` (`dom/src/rendering/decided.rs`): правка, не меняющая картинки и
//! кадра не заказавшая, последнего кадра не отнимает; меняющая старой картинкой не показана; странице
//! зритель не виден.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{CaptureLayout, FrameShots};
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome, Watch};

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");

/// Правки, которые картинки не меняют.
const SILENT: &[(&str, &str)] = &[
    ("данные", "d.dataset.n = 1"),
    ("комментарий", "document.body.prepend(new Comment('x'))"),
    ("узел в head", "document.head.append(document.createElement('meta'))"),
    ("скрытый узел", "h.append(document.createElement('p'))"),
    ("скрытый узел снят", "h.replaceChildren()"),
    ("атрибут скрытого", "k.className = 'x'"),
    ("текст скрытого", "k.textContent = 'x'"),
    ("тень скрытого", "(h.shadowRoot || h.attachShadow({mode: 'open'})).innerHTML = '<p><slot></slot></p>'"),
    ("слот скрытого", "s.shadowRoot.append(document.createElement('slot')); s.append('x')"),
    ("много правок", "for (let i = 0; i < 3000; i++) { d.dataset.n = i; k.dataset.n = i; k.className = 'x' + i }"),
    ("скрытый кадр", "f.contentDocument.body.append('x')"),
    ("таблица скрытого кадра", "f.contentDocument.head.append(Object.assign(document.createElement('style'), {textContent: 'p{}'}))"),
    ("кадр вне вида", "g.contentDocument.body.append(document.createElement('p'))"),
];

fn page(scripts: &str, watch: Option<Arc<Watch>>) -> Page {
    let html = format!(
        "<!DOCTYPE html><html><head></head><body style='margin:0'><div id=d style='height:100px;background:rgb(200,0,0)'></div>\
         <div id=h style='display:none'><b id=k></b></div><div id=s style='display:none'></div>\
         <iframe id=f style='display:none'></iframe><iframe id=v></iframe>\
         <img src='data:image/gif;base64,R0lGODlhAQABAIAAAP8AAP///yH5BAAAAAAALAAAAAABAAEAAAICRAEAOw==' width=50 height=50>\
         <p>текст</p><div style='height:5000px'></div><iframe id=g></iframe><script>\
         r = []; c = '200,0,0'; const color = x => {{ c = x; d.style.background = `rgb(${{x}})` }};\
         s.attachShadow({{mode: 'open'}}); v.contentDocument.body.style.background = 'rgb(0,0,90)';\
         v.contentDocument.body.append('кадр'); {scripts}</script>"
    );
    let mut profile = untra_profile::load(WINDOWS).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), watch, ..LoadOptions::DEFAULT };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Картинка готовой раскладки, если она есть, и точка в `#d`.
fn ready(p: &mut Page) -> Option<(Vec<u8>, String)> {
    let shot = p.capture_frame_for_testing(640, 480, CaptureLayout::Ready, &FrameShots::default()).expect("съём")?;
    assert!(!shot.partial, "вложенный кадр не показан");
    let px = shot.image.raster().expect("растр").bgra;
    let at = format!("{},{},{}", px[2], px[1], px[0]);
    Some((px, at))
}

/// Шаг цикла событий страницы со зрителем, который просит кадр всегда; `false` — страница тихая.
fn step(p: &mut Page, w: &Watch) -> bool {
    w.request_frame(640, 480);
    let idle = p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) == RunOutcome::Idle;
    p.serve_watch();
    w.take_frame();
    !idle
}

/// Ход страницы: готовая картинка на каждом шаге — нынешняя. Ответ — последняя и число шагов без неё.
fn watched(what: &str, scripts: &str) -> (Option<Vec<u8>>, u32, Page) {
    let w = Watch::new();
    let mut p = page(scripts, Some(w.clone()));
    let mut none = 0;
    for _ in 0..2000 {
        let more = step(&mut p, &w);
        let now = ready(&mut p);
        if let Some((_, at)) = &now {
            assert_eq!(*at, ev(&mut p, "c"), "{what}: показана старая картинка");
        }
        none += u32::from(now.is_none());
        if !more {
            return (now.map(|n| n.0), none, p);
        }
    }
    panic!("{what}: страница не затихла");
}

/// Картинка после новой раскладки всего документа.
fn relaid(p: &mut Page) -> Vec<u8> {
    ev(p, "d.offsetWidth; d.style.width = '99%'; d.offsetWidth; d.style.width = ''; d.offsetWidth");
    ready(p).expect("раскладка посчитана").0
}

/// Правка, которую страница уже разложила своим кадром, видна зрителю и тогда, когда после неё было
/// изменение, кадра не заказавшее, — и если страница после него прочла стиль.
#[test]
fn laid_out_edit_is_shown_after_a_silent_change() {
    let mut out = Vec::new();
    for (what, turn) in SILENT {
        for read in ["", "; getComputedStyle(d).color", "; getComputedStyle(d).color; d.dataset.m = 1; h.append(document.createElement('i')); getComputedStyle(d).color"] {
            let scripts = format!("setTimeout(() => {{ color('0,0,200'); setTimeout(() => {{ color('0,160,0'); setTimeout(() => {{ {turn}{read} }}, 50) }}, 50) }}, 1000)");
            let (last, _, mut p) = watched(what, &scripts);
            let what = format!("{what}{read}");
            match last {
                None => out.push(format!("{what}: готовой картинки нет")),
                Some(px) if px != relaid(&mut p) => out.push(format!("{what}: картинка не та")),
                Some(_) => {}
            }
        }
    }
    assert!(out.is_empty(), "тихая страница показана не такой, какой разложена:\n{}", out.join("\n"));
}

/// Незаметная правка не стирает ещё не показанную заметную: до раскладки старой картинки нет, после
/// неё — новая. Порядок правок в одной задаче любой.
#[test]
fn silent_change_does_not_hide_a_visible_one() {
    for (what, turn) in SILENT {
        for both in [format!("color('0,160,0'); {turn}"), format!("{turn}; color('0,160,0')"), format!("color('0,160,0'); {turn}; getComputedStyle(d).color")] {
            let (last, none, mut p) = watched(&both, &format!("setTimeout(() => {{ {both} }}, 1000)"));
            assert!(none > 0, "{what}: заметная правка до раскладки не замечена: {both}");
            assert_eq!(last.expect(what), relaid(&mut p), "{both}");
        }
    }
}

/// Заметные правки прочих видов: до своей раскладки старой картинкой не выданы.
#[test]
fn visible_change_is_never_shown_old() {
    for (what, turn) in [
        ("узел", "document.body.prepend(document.createElement('hr'))"),
        ("текст", "document.querySelector('p').firstChild.data = 'другой'"),
        ("показан скрытый", "k.textContent = 'x'; h.style.display = 'block'"),
        ("таблица", "document.head.append(Object.assign(document.createElement('style'), {textContent: 'p { color: red }'}))"),
        ("тень", "d.attachShadow({mode: 'open'}).innerHTML = '<p>x</p>'"),
        ("прокрутка", "scrollTo(0, 40)"),
        ("кадр в виде", "v.contentDocument.body.append('ещё')"),
    ] {
        let w = Watch::new();
        // Кадр страницы стоит между задачами: картинка снимается сразу после правки.
        let mut p = page("", Some(w.clone()));
        while step(&mut p, &w) {}
        let before = ready(&mut p).unwrap_or_else(|| panic!("{what}: страница не разложена")).0;
        ev(&mut p, &format!("{turn}; 0"));
        let shot = p.capture_frame_for_testing(640, 480, CaptureLayout::Ready, &FrameShots::default()).expect("съём");
        if let Some(s) = shot.filter(|s| !s.partial) {
            assert_ne!(s.image.raster().expect("растр").bgra, before, "{what}: показана старая картинка");
        }
        while step(&mut p, &w) {}
        let after = ready(&mut p).unwrap_or_else(|| panic!("{what}: кадр картинки не дал")).0;
        assert_ne!(after, before, "{what}");
        ev(&mut p, "d.dataset.n = 1");
        assert_eq!(ready(&mut p).unwrap_or_else(|| panic!("{what}: застыла после незаметной")).0, after, "{what}");
    }
}

/// Страница видит одно и то же со зрителем и без: порядок и число колбэков кадра и наблюдателей, время,
/// события анимаций, число раскладок, пересборок и пересчётов стилей и шагов цикла событий, среди
/// которых каждый кадр.
#[test]
fn page_does_not_notice_the_viewer() {
    let log = "const log = s => r.push(s + '@' + performance.now());\
        new ResizeObserver(l => l.forEach(x => log('ro' + x.contentRect.height))).observe(d);\
        new IntersectionObserver(l => l.forEach(x => log('io' + x.isIntersecting))).observe(g);\
        for (const t of ['start', 'iteration', 'end']) d.addEventListener('animation' + t, e => log(t + e.elapsedTime));\
        document.head.append(Object.assign(document.createElement('style'), {textContent: '@keyframes m { to { opacity: .5 } } #d { animation: m 40ms 2 1s }'}));\
        let n = 0; const raf = () => { log('raf'); if (++n < 3) requestAnimationFrame(raf) }; requestAnimationFrame(raf);";
    // Свежий цвет линии `::before` последней раскладке не сопоставить: до кадра съёму отказано.
    let line = "; text-decoration: underline";
    let refused = format!("document.head.append(Object.assign(document.createElement('style'), {{textContent: \"#q::before {{ content: 'a'{line} }} .y::before {{ color: red }}\"}}));\
        d.append(q = document.createElement('u')); q.id = 'q';");
    let cases = SILENT.iter().map(|&(what, turn)| (what, "", turn)).chain([("съёму отказано", refused.as_str(), "q.className = 'y'; d.offsetWidth")]);
    for (what, setup, turn) in cases {
        let scripts = format!(
            "{setup} {log} setTimeout(() => {{ color('0,0,200'); d.style.height = '90px'; log('a'); setTimeout(() => {{ {turn}; log('b'); \
             setTimeout(() => {{ {turn}; log('c'); requestAnimationFrame(raf); setTimeout(() => log('d'), 70) }}, 50) }}, 50) }}, 1000)"
        );
        let run = |scripts: &str, watch: Option<Arc<Watch>>| {
            let work = || [untra_dom::layout_count_for_testing(), untra_dom::style_rebuild_count_for_testing(), untra_dom::style_recalc_count_for_testing()];
            let start = work();
            let mut p = page(scripts, watch.clone());
            let (mut steps, mut shown, mut refused) = (0, 0, 0);
            loop {
                if let Some(w) = &watch {
                    w.request_frame(640, 480);
                }
                let end = p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) });
                steps += 1;
                if watch.is_some() {
                    p.serve_watch();
                    match ready(&mut p) {
                        Some(_) => shown += 1,
                        None => refused += u32::from(shown > 0),
                    }
                }
                if end == RunOutcome::Idle {
                    break;
                }
            }
            let end = work();
            let work: Vec<u64> = start.iter().zip(end).map(|(a, b)| b - a).collect();
            (ev(&mut p, "JSON.stringify([r, performance.now()])"), steps, work, (shown, refused))
        };
        let (plain, steps, work, _) = run(&scripts, None);
        let (seen, steps_seen, work_seen, (shown, denied)) = run(&scripts, Some(Watch::new()));
        assert!(plain.contains("\"d@") && plain.matches("raf@").count() >= 4 && plain.contains("ro90@"), "{what}: {plain}");
        assert!(["start0@", "iteration0.04@", "end0.08@"].iter().all(|e| plain.contains(e)), "{what}: {plain}");
        if !setup.is_empty() {
            // Та же страница без линии: картинки нет только там, где раскладка отстала.
            let (.., (_, behind)) = run(&scripts.replace(line, ""), Some(Watch::new()));
            assert!(denied > behind, "{what}: отказа не было, без картинки {denied} шагов и {behind}");
        }
        assert!(shown > 0, "{what}: зритель ничего не увидел");
        assert_eq!((seen, steps_seen, work_seen), (plain, steps, work), "{what}: раскладки, пересборки и пересчёты стилей");
    }
}

/// Незаметные вставка и снятие скрытых узлов меняют номера элементов, а страница остаётся на прежней раскладке:
/// отрисовка с неё — та же картинка. Имя, подготовка, правка.
const RENUMBERED: &[(&str, &str, &str)] = &[
    ("номер за концом списка", "document.head.append(document.createElement('script')); h.append(...Array.from({length: 9}, () => document.createElement('p')));\
        d.style.transform = 'rotate(1deg)'; document.body.append(e = document.createElement('div')); e.style.cssText = 'opacity: .5; position: absolute; top: 20px; width: 50px; height: 50px; background: blue'",
        "h.replaceChildren(); document.head.replaceChildren()"),
    ("чужой родитель", "h.after(e = document.createElement('div')); e.style.cssText = 'transform-style: preserve-3d; position: absolute; top: 0; transform: rotateY(20deg)';\
        e.innerHTML = '<div style=\"position:absolute;opacity:.5;width:90px;height:90px;background:blue;transform:translateZ(40px)\"></div><div style=\"position:absolute;opacity:.5;width:70px;height:120px;background:lime\"></div>';\
        document.head.append(...Array.from({length: 3}, () => document.createElement('meta')))",
        "document.head.replaceChildren()"),
    ("прокрутка", SCROLLERS, "h.replaceChildren()"),
    // Точечная перестройка от таких отказывается, когда индекс уже новый: следом — полная пересборка.
    ("отказ от перестройки: слот", SCROLLERS, "h.append(document.createElement('slot'))"),
    ("отказ от перестройки: option", SCROLLERS, "h.append(document.createElement('option'))"),
    ("отказ от перестройки: три подряд", SCROLLERS,
        "for (const t of ['slot', 'option', 'slot']) { h.append(document.createElement(t)); getComputedStyle(d).color }"),
];

const SCROLLERS: &str = "h.after(...[25, 70].map((y, i) => { const e = document.createElement('div'); e.style.cssText = 'overflow: auto; width: 200px; height: 60px';\
        e.innerHTML = `<div style=\"height:300px;background:linear-gradient(${i ? 'red' : 'lime'}, blue)\"></div>`; e.dataset.y = y; return e }));\
        document.querySelectorAll('[data-y]').forEach(e => e.scrollTop = e.dataset.y); h.append(document.createElement('p'))";

/// Старая раскладка в прежних номерах рисуется целиком по ним: родители, прокрутка.
#[test]
fn renumbered_layout_is_drawn_in_its_own_numbers() {
    let mut out = Vec::new();
    for (what, setup, turn) in RENUMBERED {
        let w = Watch::new();
        let mut p = page(setup, Some(w.clone()));
        while step(&mut p, &w) {}
        let before = ready(&mut p).unwrap_or_else(|| panic!("{what}: страница не разложена")).0;
        let layouts = untra_dom::layout_count_for_testing();
        assert_eq!(ev(&mut p, &format!("{turn}; getComputedStyle(d).color")), "rgb(0, 0, 0)", "{what}");
        let now = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ready(&mut p)));
        assert_eq!(untra_dom::layout_count_for_testing(), layouts, "{what}: раскладка новая, проверять нечего");
        match now {
            Err(_) => out.push(format!("{what}: паника")),
            Ok(None) => out.push(format!("{what}: картинки нет")),
            Ok(Some((px, _))) if px != before => out.push(format!("{what}: картинка другая")),
            Ok(Some(_)) if before != relaid(&mut p) => out.push(format!("{what}: новая раскладка — другая картинка")),
            Ok(Some(_)) => {}
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}

/// Вставка в скрытый узел элемента, который действует на весь документ, — видимая правка: прежней картинки
/// зритель не получает, а следующая — как у полной раскладки, одна вставка или вместе с другой правкой того же
/// хода. `base` и `meta` точечная перестройка не принимает, `style` и `link` принимает. Номера прежней раскладки
/// здесь не проверяются — её никто не рисует; их проверяет [`RENUMBERED`]: «слот», «option», «три подряд».
#[test]
fn document_element_in_a_hidden_parent_is_drawn_anew() {
    for (el, edit) in ["base", "meta", "style", "link"].into_iter().flat_map(|el| [(el, ""), (el, "document.querySelector('img').width = 90; ")]) {
        let w = Watch::new();
        let mut p = page(SCROLLERS, Some(w.clone()));
        while step(&mut p, &w) {}
        let before = ready(&mut p).expect("страница не разложена").0;
        let turn = format!(
            "{edit}h.append(Object.assign(document.createElement('{el}'), \
             {{name: 'theme-color', content: 'red', rel: 'stylesheet', href: 'data:text/css,p{{}}'}})); getComputedStyle(d).color"
        );
        assert_eq!(ev(&mut p, &turn), "rgb(0, 0, 0)", "{edit}{el}");
        assert!(ready(&mut p).is_none(), "{edit}{el}: прежняя картинка после видимой правки");
        while step(&mut p, &w) {}
        let now = ready(&mut p).unwrap_or_else(|| panic!("{edit}{el}: картинки нет")).0;
        assert_eq!(now == before, edit.is_empty(), "{edit}{el}: правка того же хода");
        assert!(now == relaid(&mut p), "{edit}{el}: новая раскладка — другая картинка");
    }
}

/// Номера сменились ещё до первого кадра страницы, когда последняя раскладка уже отстала от стилей:
/// затихшая страница картинку отдаёт.
#[test]
fn numbers_changed_before_the_first_frame() {
    for (what, turn) in SILENT {
        let w = Watch::new();
        let mut p = page(&format!("d.offsetWidth; color('0,0,200'); getComputedStyle(d).color; {turn}; getComputedStyle(d).color"), Some(w.clone()));
        while step(&mut p, &w) {}
        let last = ready(&mut p).unwrap_or_else(|| panic!("{what}: готовой картинки нет")).0;
        assert_eq!(last, relaid(&mut p), "{what}");
    }
}

/// Цену зрителя страница платит, только пока он есть: уходит он со своей страницей.
#[test]
fn viewer_leaves_with_its_page() {
    let has = untra_dom::has_viewer_for_testing;
    let first = page("", Some(Watch::new()));
    assert!(has());
    drop(first);
    assert!(!has(), "страницы нет, а зритель остался");
    let _alone = page("", None);
    assert!(!has(), "зритель у страницы без него");
}

/// Незаметная правка сменила номера элементов, а картинка вне документа загрузилась: показанные картинки
/// прежние, готовый кадр на месте.
#[test]
fn another_image_loaded_after_renumbering_keeps_the_picture() {
    let gif = "data:image/gif;base64,R0lGODlhAQABAIAAAP8AAP///yH5BAAAAAAALAAAAAABAAEAAAICRAEAOw==#2";
    let turn = format!("document.head.append(document.createElement('meta')); getComputedStyle(d).color; i = new Image(); i.onload = () => r.push('загружена'); i.src = '{gif}'");
    keeps_the_picture("", &turn, "загружена");
}

/// Незаметная вставка перед открытым `<dialog>` сменила его номер в верхнем слое: слой тот же.
#[test]
fn renumbered_top_layer_keeps_the_picture() {
    let setup = "q = document.createElement('dialog'); q.append('окно'); document.body.append(q); q.showModal();";
    keeps_the_picture(setup, "document.head.append(document.createElement('meta')); getComputedStyle(d).color; r.push(q.matches(':modal'))", "true");
}

/// После незаметной правки `turn` (номера меняет чтение стиля) картинка есть на каждом шаге, прежняя и верная; `r` страницы — `want`.
fn keeps_the_picture(setup: &str, turn: &str, want: &str) {
    let w = Watch::new();
    let mut p = page(setup, Some(w.clone()));
    while step(&mut p, &w) {}
    let before = ready(&mut p).expect("страница не разложена").0;
    ev(&mut p, &format!("{turn}; 0"));
    loop {
        let more = step(&mut p, &w);
        assert!(ready(&mut p).expect("готовой картинки нет").0 == before, "картинка другая");
        if !more {
            break;
        }
    }
    assert_eq!(ev(&mut p, "r.join()"), want);
    assert!(relaid(&mut p) == before, "готовая картинка не та, что у новой раскладки");
}

/// Цвет и размер на кадре — одной фазы анимации, хотя номера элементов раскладки сменились посреди неё.
#[test]
fn colour_and_size_are_of_one_animation_phase() {
    let w = Watch::new();
    let setup = "a = d.animate({height: ['100px', '200px'], backgroundColor: ['rgb(0, 0, 0)', 'rgb(250, 0, 0)']}, {duration: 1000, easing: 'steps(10)'});\
        setInterval(() => { if (a.playState !== 'finished') { h.replaceChildren(...(h.firstChild ? [] : [document.createElement('p')])); getComputedStyle(d).color } }, 30)";
    let mut p = page(setup, Some(w.clone()));
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..600 {
        step(&mut p, &w);
        // Окно целиком, без уменьшения.
        let Some(shot) = p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &FrameShots::default()).expect("съём") else { continue };
        let image = shot.image.raster().expect("растр");
        let px = image.bgra;
        let height = px.chunks_exact(image.width as usize * 4).take_while(|row| row[2000..2003] == px[..3]).count();
        let phase = usize::from(px[2]) / 25;
        // Конец анимации: цвет страницы.
        if px[2] == 200 && phase == 8 && ev(&mut p, "a.playState") == "finished" {
            break;
        }
        assert_eq!(height, 100 + 10 * phase, "цвет {} на чужом размере; показано {seen:?}", px[2]);
        seen.insert(phase);
    }
    assert!(seen.len() >= 8, "фаз показано: {seen:?}");
}

/// Видимая правка после незаметной, номеров элементов раскладки не прежних: кадр её показывает.
#[test]
fn visible_edit_after_a_silent_one_is_shown() {
    let mut out = Vec::new();
    for (what, turn) in SILENT {
        for read in ["", "; getComputedStyle(d).color"] {
            let turns = [format!("{turn}{read}"), "color('0,0,200')".into(), format!("{turn}{read}"), "color('0,160,0')".into(), format!("{turn}{read}")];
            let turns: Vec<String> = turns.iter().enumerate().map(|(i, t)| format!("setTimeout(() => {{ {t} }}, {})", 1000 + 50 * i)).collect();
            let (last, _, mut p) = watched(what, &format!("color('200,0,0'); {}", turns.join("; ")));
            match last {
                None => out.push(format!("{what}{read}: готовой картинки нет")),
                Some(px) if px != relaid(&mut p) => out.push(format!("{what}{read}: картинка не та")),
                Some(_) => {}
            }
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}

/// Правки, которые сдвигают версию стилей или таблиц, не заказывая кадра прямо в своей записи дерева:
/// имя, подготовка страницы, правка, меняет ли она картинку.
const KINDS: &[(&str, &str, &str, bool)] = &[
    ("setValidity", ELEMENT, "i.setValidity({customError: true}, 'x')", false),
    (":state()", ELEMENT, "i.states.add('x')", false),
    ("customElements.define", "d.append(document.createElement('y-a')); css('y-a { display: block; height: 9px; background: blue } y-a:not(:defined) { background: red }')",
        "customElements.define('y-a', class extends HTMLElement {})", true),
    ("таблица принята", "t = new CSSStyleSheet(); t.replaceSync('#d { background: blue !important }')", "document.adoptedStyleSheets = [t]", true),
    ("принятая таблица сменилась", "t = new CSSStyleSheet(); document.adoptedStyleSheets = [t]", "t.replaceSync('#d { background: blue !important }')", true),
    ("ничья таблица", "t = new CSSStyleSheet()", "t.replaceSync('#d { background: blue !important }')", false),
    ("insertRule", "t = css('')", "t.sheet.insertRule('#d { background: blue !important }')", true),
    ("disabled", "t = css('#d { background: blue !important }')", "t.sheet.disabled = true", true),
    ("изменённая таблица снята", "t = css(''); t.sheet.insertRule('#d { background: blue !important }')", "t.remove()", true),
    ("тип изменённой таблицы", "t = css(''); t.sheet.insertRule('#d { background: blue !important }')", "t.type = 'x/y'", true),
    ("текст изменённой таблицы", "t = css('#d { height: 80px }'); t.sheet.insertRule('#d { background: blue !important }')", "t.firstChild.data = '#d { height: 70px }'", true),
    ("тень с таблицей перенесена", "e = document.createElement('div'); e.attachShadow({mode: 'open'}); t = new CSSStyleSheet(); e.shadowRoot.adoptedStyleSheets = [t]",
        "f.contentDocument.adoptNode(e)", false),
    ("предпочитаемый набор", "", "document.head.append(Object.assign(document.createElement('link'), {rel: 'stylesheet', title: 'a', href: 'data:text/css,%23d{background:blue !important}'}))", true),
    ("имя набора у style", "", "document.head.append(Object.assign(document.createElement('style'), {title: 'a', textContent: '#d { background: blue !important }'}))", true),
    ("assign вне тени", "e = document.createElement('slot'); document.body.append(e)", "e.assign(k)", false),
    ("assign в тени", "e = document.createElement('div'); e.append('x'); document.body.prepend(e); e.attachShadow({mode: 'open', slotAssignment: 'manual'}).append(document.createElement('slot'))",
        "e.shadowRoot.firstChild.assign(e.firstChild)", true),
    ("тень", "e = document.createElement('div'); e.append('x'); document.body.prepend(e)", "e.attachShadow({mode: 'open'})", true),
    ("класс SVG", "css('.x { background: blue }'); d.innerHTML = '<svg id=q width=50 height=50></svg>'", "q.className.baseVal = 'x'", true),
    ("схема корня", "", "document.documentElement.style.colorScheme = 'dark'", true),
    ("meta color-scheme", "", "document.head.append(Object.assign(document.createElement('meta'), {name: 'color-scheme', content: 'dark'}))", true),
    ("схема владельца кадра", "v.srcdoc = '<p>x'; v.style.background = 'rgb(0,90,0)'", "v.style.colorScheme = 'dark'", true),
    ("схема владельца скрытого кадра", "", "f.style.colorScheme = 'dark'", false),
    (":target", "css('#d:target { background: blue !important }')", "location.hash = 'd'", true),
    ("значение поля", "document.body.prepend(e = document.createElement('input'))", "e.value = 'x'", true),
    ("выделение поля", "document.body.prepend(e = document.createElement('input')); e.value = 'x'", "e.setSelectionRange(0, 0)", false),
    ("верхний слой", "document.body.append(e = document.createElement('dialog')); e.append('x')", "e.showModal()", true),
    ("время анимации", PAUSED, "a.currentTime = 700", true),
    ("отмена анимации", PAUSED, "a.cancel()", true),
    ("кадры анимации", PAUSED, "a.effect.setKeyframes({opacity: [0, 0]})", true),
    ("композиция анимации", PAUSED, "a.effect.composite = 'add'", true),
    ("цель анимации", PAUSED, "a.effect.target = k", true),
    ("запись анимации", PAUSED, "a.commitStyles(); a.cancel()", false),
    ("анимация скрытого", "a = k.animate({opacity: [1, 0]}, 1000); a.pause()", "a.currentTime = 700", false),
    ("анимация начата", "", "d.animate({opacity: [1, 0]}, {duration: 100, fill: 'forwards'})", true),
    ("CSS-анимация", "css('@keyframes m { to { opacity: 0 } } .m { animation: m 100ms forwards }')", "d.className = 'm'", true),
    ("CSS-анимация снята", "css('@keyframes m { to { opacity: 0 } } .m { animation: m 100ms forwards }'); d.className = 'm'", "d.className = ''", true),
    ("модальное в скрытом", "k.append(e = document.createElement('dialog')); e.append('x')", "e.showModal()", false),
    ("фрагмент на скрытый", "", "location.hash = 'k'", false),
    ("фрагмент без цели", "", "location.hash = 'nope'", false),
    ("грань, которой нет в тексте", "", "document.fonts.add(new FontFace('Zz', 'local(x)'))", false),
    ("свойство, которого нет в стилях", "", "CSS.registerProperty({name: '--zz', syntax: '*', inherits: false})", false),
    ("фокус и чтение стиля", "css('#e:focus { height: 90px }'); document.body.prepend(e = document.createElement('div')); e.id = 'e'; e.tabIndex = 0", "e.focus(); getComputedStyle(e).height", true),
    ("запись не верхней анимации", TWO, "a.commitStyles()", false),
    ("запись не верхней анимации, геометрия", "a = d.animate({height: ['100px', '50px']}, 1000); a.pause(); a.currentTime = 500; b = d.animate({height: ['30px', '30px']}, 1000); b.pause(); a.commitStyles()", "a.commitStyles()", false),
    ("persist", TWO, "a.persist()", false),
    ("время с чтением расчёта", "a = d.animate({opacity: [1, 0.5]}, {duration: 1000, iterations: Infinity})", "a.effect.getComputedTiming().progress", false),
];

const TWO: &str = "a = d.animate({opacity: [1, 0]}, 1000); a.pause(); a.currentTime = 500; b = d.animate({opacity: [0.3, 0.3]}, 1000); b.pause(); a.commitStyles()";

const ELEMENT: &str = "customElements.define('x-a', class extends HTMLElement { static formAssociated = true; constructor() { super(); globalThis.i = this.attachInternals() } });\
    document.body.prepend(document.createElement('x-a'))";
const PAUSED: &str = "a = d.animate({opacity: [1, 0]}, 1000); a.pause(); a.currentTime = 500";

/// Правки, которые меняют выборку анимации не сразу, а в заказанном кадре: до него нынешняя картинка — прежняя.
const AT_FRAME: &[&str] = &["время анимации", "анимация начата"];

/// После правки любого вида либо заказан кадр, и он даёт новую картинку, либо последняя раскладка годна:
/// страница, которая затихла, картинку зрителю отдаёт.
#[test]
fn every_kind_of_edit_is_decided() {
    let mut out = Vec::new();
    for (what, setup, turn, changes) in KINDS {
        let w = Watch::new();
        let css = "const css = t => { const e = document.createElement('style'); e.textContent = t; document.head.append(e); return e }";
        let mut p = page(&format!("{css}; {setup}"), Some(w.clone()));
        while step(&mut p, &w) {}
        let Some((before, _)) = ready(&mut p) else {
            out.push(format!("{what}: страница не разложена"));
            continue;
        };
        let answer = ev(&mut p, &format!("{turn}; 0"));
        assert_eq!(answer, "0", "{what}");
        let now = p.capture_frame_for_testing(640, 480, CaptureLayout::Ready, &FrameShots::default()).expect("съём");
        let old = now.is_some_and(|s| s.image.raster().expect("растр").bgra == before) && !AT_FRAME.contains(what);
        while step(&mut p, &w) {}
        match ready(&mut p) {
            None => out.push(format!("{what}: страница затихла, а картинки нет")),
            Some((px, _)) if (px != before) != *changes => out.push(format!("{what}: картинка меняется: {}", px != before)),
            Some((px, _)) if px != relaid(&mut p) => out.push(format!("{what}: картинка не нынешняя")),
            Some(_) if old && *changes => out.push(format!("{what}: старая картинка до кадра")),
            Some(_) => {}
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}

/// Правка документа, которого зритель не видит, картинки другого документа не отнимает ни на шаг.
#[test]
fn edit_in_one_document_does_not_lock_another() {
    let w = Watch::new();
    let mut p = page("o = document.implementation.createHTMLDocument('x'); z = f.contentDocument; z.body.append(z.createElement('p'))", Some(w.clone()));
    while step(&mut p, &w) {}
    let before = ready(&mut p).expect("страница не разложена").0;
    for turn in [
        "o.body.append(o.createElement('p')); o.body.className = 'x'",
        "o.adoptedStyleSheets; o.head.append(Object.assign(o.createElement('style'), {textContent: 'p { color: red }'}))",
        "z.body.style.color = 'red'",
        "t = new z.defaultView.CSSStyleSheet(); z.adoptedStyleSheets = [t]; t.replaceSync('p { color: red }')",
        "a = z.body.firstChild.animate({opacity: [1, 0]}, 1000); a.pause(); a.currentTime = 500",
        "z.body.attachShadow({mode: 'open'})",
    ] {
        assert_eq!(ev(&mut p, &format!("{turn}; 0")), "0", "{turn}");
        assert_eq!(ready(&mut p).unwrap_or_else(|| panic!("картинки нет сразу после: {turn}")).0, before, "{turn}");
    }
    ev(&mut p, "color('0,0,200'); 0");
    assert!(ready(&mut p).is_none(), "видимая правка самой страницы не замечена");
    while step(&mut p, &w) {}
    assert_ne!(ready(&mut p).expect("кадр картинки не дал").0, before);
}

/// Зритель пришёл, когда стили после раскладки уже собраны заново: чужих номеров элементов съём не берёт.
/// Правки картинки не меняют (в Chrome 157 — тоже: снимок окна до правки и после один).
#[test]
fn late_viewer_takes_no_stale_numbers() {
    let mut taken = 0;
    for (what, turn) in SILENT {
        let mut p = page(&format!("setTimeout(() => {{ {turn}; getComputedStyle(d).color }}, 1000)"), None);
        assert_eq!(p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(60) }), RunOutcome::Idle);
        if let Some((px, _)) = ready(&mut p) {
            assert_eq!(px, relaid(&mut p), "{what}");
            taken += 1;
        }
    }
    assert!(taken > 0, "съём отказал всем");
}

/// Новые цвета текстов `::before` и `::after` порознь видны съёму и до новой раскладки, а отказала
/// отрисовка их сопоставить (`refused`) — съёма до неё нет. Незаметная правка, сменившая номера элементов,
/// её стилями чужих элементов не красит.
#[test]
fn pseudo_colors_stay_their_own_after_renumbering() {
    let css = "#q::before { content: 'a' } #q::after { content: 'b' } .y::before { color: red } .y::after { color: blue }";
    for (turn, refused) in ["document.head.append(document.createElement('meta'))", "h.append(document.createElement('p'))"]
        .into_iter()
        .flat_map(|t| [(t, false), (t, true)])
    {
        let w = Watch::new();
        let setup = format!("document.head.append(Object.assign(document.createElement('style'), {{textContent: \"{css}\"}})); d.append(q = document.createElement('u')); q.id = 'q'; q.after(document.createElement('i'))");
        let mut p = page(&setup, Some(w.clone()));
        while step(&mut p, &w) {}
        let before = ready(&mut p).expect("страница не разложена").0;
        untra_dom::refuse_repaint_for_testing(refused);
        for turn in ["q.className = 'y'", turn, "getComputedStyle(q).color", turn] {
            ev(&mut p, &format!("{turn}; 0"));
            while step(&mut p, &w) {}
            let now = ready(&mut p);
            assert_eq!(now.is_none(), refused, "{turn}: съём");
            assert!(now.as_ref().is_none_or(|(px, _)| *px != before), "{turn}: старая картинка");
        }
        let last = ready(&mut p);
        let new = relaid(&mut p);
        untra_dom::refuse_repaint_for_testing(false);
        assert_ne!(new, before);
        assert!(last.is_none_or(|(px, _)| px == new), "{turn}: чужие цвета");
    }
}

/// Свежий цвет линии `::before` раскладка съёму не отдаёт (`Layout::repaint`). Пока кадра нет, отказ остаётся
/// отказом: перенос номеров не снимает части заново по чужим элементам.
#[test]
fn refused_colors_are_not_taken_again_in_other_numbers() {
    let css = "#q::before { content: 'a'; text-decoration: underline } .y::before { color: red }";
    let w = Watch::new();
    // За `q` в списке — элементы без боксов: с номером любого из них съём удался бы.
    let setup = format!("document.head.append(Object.assign(document.createElement('style'), {{textContent: \"{css}\"}})); d.append(q = document.createElement('u')); q.id = 'q'; q.after(Object.assign(document.createElement('i'), {{hidden: true}}))");
    let mut p = page(&setup, Some(w.clone()));
    while step(&mut p, &w) {}
    let before = ready(&mut p).expect("страница не разложена").0;
    ev(&mut p, "q.className = 'y'; d.offsetWidth");
    for n in 0..3 {
        assert!(ready(&mut p).is_none(), "переносов {n}: съём не отказал");
        ev(&mut p, "document.head.append(document.createElement('meta')); getComputedStyle(q).color");
    }
    assert!(ready(&mut p).is_none(), "съём не отказал");
    while step(&mut p, &w) {}
    let after = ready(&mut p).expect("кадр картинки не дал").0;
    assert!(after != before && after == relaid(&mut p));
}

/// Элемент под указателем сменился, и страница прочла стиль до кадра: старой картинки нет, новую даёт кадр.
#[test]
fn hover_read_before_the_frame_is_not_shown_old() {
    let w = Watch::new();
    let setup = "document.head.append(Object.assign(document.createElement('style'), {textContent: '#d:hover { height: 90px !important; background: rgb(0,0,200) !important }'}));\
        addEventListener('mousemove', () => r.push(getComputedStyle(d).height))";
    let mut p = page(setup, Some(w.clone()));
    while step(&mut p, &w) {}
    let before = ready(&mut p).expect("страница не разложена").0;
    p.dispatch_mouse(&MouseInput { action: MouseAction::Move, x: 10.0, y: 10.0, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None });
    assert!(ready(&mut p).is_none_or(|(px, _)| px != before), "старая картинка до кадра");
    while step(&mut p, &w) {}
    assert_eq!(ev(&mut p, "r.join()"), "90px");
    let after = ready(&mut p).expect("кадр картинки не дал").0;
    assert!(after != before && after == relaid(&mut p));
}

/// Страница опрашивает бесконечную анимацию без кадров: картинка есть на каждом шаге, и каждая — целая
/// фаза, а не цвет одной с размером другой.
#[test]
fn polled_animation_keeps_the_picture() {
    for read in ["a.effect.getComputedTiming().progress", "getComputedStyle(d).backgroundColor", "d.offsetHeight"] {
        let w = Watch::new();
        let setup = format!(
            "setTimeout(() => {{ a = d.animate([{{height: '100px', background: 'rgb(200,0,0)'}}, {{height: '100px', background: 'rgb(0,160,0)'}}, {{height: '50px', background: 'rgb(0,0,200)'}}], \
             {{duration: 1000, iterations: Infinity, easing: 'steps(3, jump-none)'}}); let n = 0;\
             const poll = () => {{ {read}; ++n < 400 && setTimeout(poll, 5) }}; setTimeout(poll, 200) }}, 500)"
        );
        let mut p = page(&setup, Some(w.clone()));
        let (mut seen, mut none) = (false, 0);
        loop {
            let more = step(&mut p, &w);
            let started = ev(&mut p, "typeof a === 'object' && a.startTime !== null") == "true";
            match p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &FrameShots::default()).expect("съём") {
                Some(shot) => {
                    let shot = shot.image.raster().expect("растр");
                    let point = |y: usize| {
                        let at = y * shot.width as usize * 4;
                        format!("{},{},{}", shot.bgra[at + 2], shot.bgra[at + 1], shot.bgra[at])
                    };
                    let (at, low) = (point(0), point(75));
                    // При высоте 50 ниже точки 50 — рамка следующего кадра страницы.
                    let whole = match &*at {
                        "200,0,0" | "0,160,0" => low == at,
                        "0,0,200" => !["0,0,200", "0,160,0", "200,0,0"].contains(&&*low),
                        _ => false,
                    };
                    assert!(whole, "{read}: верх {at}, низ {low}");
                    seen |= started;
                }
                None => none += u32::from(started),
            }
            if !more {
                break;
            }
        }
        assert!(seen && none == 0, "{read}: шагов без картинки {none}");
    }
}
