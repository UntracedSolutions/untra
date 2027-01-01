//! Цена проверки класса и атрибута селектором: промах виден по фильтру элемента, строка `class`
//! не читается (Blink `Element::CouldHaveClass`), и фильтр следует за каждым путём записи атрибута.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_dom::class_match_counts_for_testing as counts;
use untra_page::{LoadOptions, Page};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn absent_class_does_not_scan_the_attribute() {
    let mut p = load("<!DOCTYPE html><body><div id=host></div>");
    ev(&mut p, "host.innerHTML = '<p class=\"alpha beta gamma\"><b>x</b></p>'.repeat(1000)");
    // Первый поиск строит фильтры.
    assert_eq!(ev(&mut p, "document.querySelectorAll('.missing').length"), "0");
    let base = counts();
    assert_eq!(ev(&mut p, "document.querySelectorAll('.missing').length"), "0");
    let now = counts();
    // Фильтр от прогона к прогону один и тот же: ложное совпадение было бы у всех элементов сразу.
    assert!(now.checks - base.checks >= 1000, "{base:?} {now:?}");
    assert!(now.scans - base.scans < 10, "{base:?} {now:?}");
    // Чтение атрибутов и правка потомка фильтр не сбрасывают.
    ev(&mut p, "for (const e of host.children) { e.className; e.attributes.length; e.textContent = 'y' }");
    assert_eq!(ev(&mut p, "document.querySelectorAll('p.missing').length"), "0");
    assert!(counts().builds - now.builds < 10, "{now:?} {:?}", counts());
    assert_eq!(ev(&mut p, "document.querySelectorAll('.beta').length"), "1000");
}

/// Каждый путь записи виден следующему поиску: перед записью фильтр уже посчитан.
#[test]
fn every_write_path_is_seen() {
    let mut p = load("<!DOCTYPE html><body><p id=e class='old keep' data-old=1></p><svg id=s class='old'></svg>");
    ev(
        &mut p,
        "q = (n, ...sel) => sel.map(s => +n.matches(s)).join(''); \
         reset = () => { e.setAttribute('class', 'old keep'); q(e, '.new', '.old') }",
    );
    let cases = [
        ("e.setAttribute('class', 'new keep')", "e", "101"),
        ("e.className = 'new'", "e", "100"),
        ("e.classList.add('new')", "e", "111"),
        ("e.classList.replace('old', 'new')", "e", "101"),
        ("e.classList.remove('old')", "e", "001"),
        ("e.classList.toggle('new')", "e", "111"),
        ("e.classList.value = 'keep new'", "e", "101"),
        ("e.getAttributeNode('class').value = 'new'", "e", "100"),
        ("e.attributes.class.nodeValue = 'new'", "e", "100"),
        ("e.setAttributeNS(null, 'class', 'new')", "e", "100"),
        ("e.setAttributeNS('urn:x', 'x:class', 'new')", "e", "011"),
        ("e.removeAttribute('class')", "e", "000"),
        ("e.removeAttributeNS(null, 'class')", "e", "000"),
        ("e.removeAttributeNode(e.getAttributeNode('class'))", "e", "000"),
        ("a = document.createAttribute('class'); a.value = 'new'; e.setAttributeNode(a)", "e", "100"),
        ("e.toggleAttribute('class')", "e", "000"),
        ("c = e.cloneNode(); e.className = ''", "c", "011"),
        ("c = e.cloneNode(); c.className = 'new'", "c", "100"),
        ("c = document.implementation.createHTMLDocument('').adoptNode(e.cloneNode()); c.className += ' new'", "c", "111"),
        ("c = document.importNode(e); c.classList.add('new')", "c", "111"),
        ("d = document.createElement('div'); d.innerHTML = '<i class=\"new keep\"></i>'; c = d.firstChild", "c", "101"),
    ];
    for (write, el, want) in cases {
        ev(&mut p, "reset()");
        ev(&mut p, write);
        assert_eq!(ev(&mut p, &format!("q({el}, '.new', '.old', '.keep')")), want, "{write}");
    }
    // `baseVal` пишет атрибут в обход уведомлений.
    assert_eq!(ev(&mut p, "q(s, '.new', '.old')"), "01");
    assert_eq!(ev(&mut p, "s.className.baseVal = 'new'; q(s, '.new', '.old')"), "10");
}

#[test]
fn attribute_selectors_follow_writes() {
    let mut p = load("<!DOCTYPE html><body><p id=e data-old=1></p><svg id=s viewBox='0 0 1 1'></svg>");
    let q = "[e.matches('[data-new]'), e.matches('[data-old]'), e.matches('[data-new=\"2\"]')].map(Number).join('')";
    assert_eq!(ev(&mut p, q), "010");
    assert_eq!(ev(&mut p, &format!("e.dataset.new = 1; {q}")), "110");
    assert_eq!(ev(&mut p, &format!("e.dataset.new = 2; {q}")), "111");
    assert_eq!(ev(&mut p, &format!("delete e.dataset.old; {q}")), "101");
    assert_eq!(ev(&mut p, &format!("e.toggleAttribute('data-new'); {q}")), "000");
    // Имя с пространством: `[*|href]` находит, `[href]` — нет.
    ev(&mut p, "s.matches('[href]'); s.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '#a')");
    assert_eq!(ev(&mut p, "[s.matches('[*|href]'), s.matches('[href]'), s.matches('[viewBox]')].join()"), "true,false,true");
}

/// Режим причуд сравнивает классы без учёта регистра ASCII, обычный — с учётом.
#[test]
fn case_follows_the_document_mode() {
    let q = "['.BETA', '.beta', '.BeTaX', '.a\\\\ BETA'].map(s => document.querySelectorAll(s).length).join()";
    for (doctype, want) in [("", "1,1,0,0"), ("<!DOCTYPE html>", "0,1,0,0")] {
        let mut p = load(&format!("{doctype}<body><p class='a beta'>"));
        assert_eq!(ev(&mut p, q), want, "{doctype:?}");
    }
}

/// Каскад видит ту же запись, что и поиск.
#[test]
fn cascade_follows_writes() {
    let mut p = load(
        "<!DOCTYPE html><style>p { color: rgb(1, 1, 1) } p.on { color: rgb(2, 2, 2) } p:not(.on)[data-k] { color: rgb(3, 3, 3) }</style>\
         <body><p id=e class='x y'>",
    );
    for (write, want) in [
        ("0", "rgb(1, 1, 1)"),
        ("e.classList.add('on')", "rgb(2, 2, 2)"),
        ("e.dataset.k = ''", "rgb(2, 2, 2)"),
        ("e.attributes.class.value = 'x'", "rgb(3, 3, 3)"),
        ("e.removeAttribute('data-k')", "rgb(1, 1, 1)"),
    ] {
        assert_eq!(ev(&mut p, &format!("{write}; getComputedStyle(e).color")), want, "{write}");
    }
}

/// `id` и прочие атрибуты: разбор страницы, `innerHTML` и все записи видны селектору `[id]` после посчитанного фильтра.
#[test]
fn id_writes_and_parsing_are_seen() {
    let mut p = load("<!DOCTYPE html><body><p id=e class=k></p><p class='k two' title=t></p>");
    assert_eq!(ev(&mut p, "['[id]', '[title]', '.two', '[class~=two]'].map(s => document.querySelectorAll('p' + s).length).join()"), "1,1,1,1");
    ev(&mut p, "w = e; q = n => [n.matches('[id]'), n.matches('[id=z]'), n.matches('#z')].map(Number).join('')");
    let cases = [
        ("w.id = 'z'", "w", "111"),
        ("w.setAttribute('ID', 'z')", "w", "111"),
        ("w.setAttributeNS(null, 'id', 'z')", "w", "111"),
        ("w.attributes.id.value = 'z'", "w", "111"),
        ("w.removeAttribute('id')", "w", "000"),
        ("w.attributes.removeNamedItem('id')", "w", "000"),
        ("w.setAttributeNS('urn:x', 'x:id', 'z')", "w", "100"),
        ("c = w.cloneNode(true); w.removeAttribute('id')", "c", "100"),
        ("c = document.implementation.createHTMLDocument('').adoptNode(w.cloneNode()); c.id = 'z'", "c", "111"),
        ("d = document.createElement('div'); d.innerHTML = '<i id=z></i>'; c = d.firstChild", "c", "111"),
        ("d = document.createElement('div'); d.append(document.createElement('b')); d.firstChild.outerHTML = '<i id=z></i>'; c = d.firstChild", "c", "111"),
    ];
    for (write, el, want) in cases {
        ev(&mut p, "w.setAttribute('id', 'old'); w.removeAttributeNS('urn:x', 'id'); q(w)");
        ev(&mut p, write);
        assert_eq!(ev(&mut p, &format!("q({el})")), want, "{write}");
    }
}

/// Случайные правки через DOM в обоих режимах: селектор отвечает то же, что прямой разбор строки атрибута.
#[test]
fn random_edits_agree_with_plain_parsing() {
    for doctype in ["<!DOCTYPE html>", ""] {
        let mut p = load(&format!("{doctype}<body><p id=e class='a Beta'></p>"));
        let bad = ev(
            &mut p,
            "(() => {
               let seed = 7, n = e, bad = [];
               const next = k => (seed = (seed * 1103515245 + 12345) % 2147483648, Math.floor(seed / 65536) % k);
               const W = ['a', 'A', 'Beta', 'beta', 'field__x-long-name', 'field__X-long-name', 'класс', 'n1'];
               const quirks = document.compatMode === 'BackCompat', low = s => quirks ? s.replace(/[A-Z]/g, c => c.toLowerCase()) : s;
               const ops = [
                 w => n.className = w + ' ' + W[next(8)], w => n.classList.add(w), w => n.classList.remove(w), w => n.classList.toggle(w),
                 w => n.setAttribute('class', w), w => n.removeAttribute('class'), w => n.setAttributeNS('urn:x', 'x:class', w),
                 w => { n = n.cloneNode(); }, w => { n = document.adoptNode(document.implementation.createHTMLDocument('').importNode(n)); },
                 w => { const d = document.createElement('div'); d.innerHTML = n.outerHTML; n = d.firstChild; }, w => n.dataset.k = w, w => { delete n.dataset.k; },
               ];
               for (let i = 0; i < 1500; i++) {
                 const op = next(ops.length); ops[op](W[next(8)]);
                 const words = (n.getAttribute('class') || '').split(/[\\t\\n\\f\\r ]+/).map(low);
                 for (const w of W) if (n.matches('.' + w) !== words.includes(low(w))) bad.push(i + ':' + op + ':' + w);
                 if (n.matches('[data-k]') !== n.hasAttribute('data-k')) bad.push(i + ':' + op + ':data-k');
               }
               return bad.length + ' ' + bad.slice(0, 5);
             })()",
        );
        assert_eq!(bad, "0 ", "{doctype:?}");
    }
}
