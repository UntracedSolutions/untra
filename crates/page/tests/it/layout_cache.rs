#![forbid(unsafe_code)]
//! Кеш раскладки документа (Blink `Document::UpdateStyleAndLayout` с `NeedsLayout`): запросы
//! геометрии без изменений между ними раскладку не повторяют, любое изменение входа — повторяют
//! (`untra_dom::layout_count_for_testing` — число раскладок на потоке теста). Профиль windows-x64:
//! окно 929×861.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::layout_count_for_testing as layouts;
use untra_page::{DeviceMetrics, LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome};

const HTML: &str = "<!DOCTYPE html><style id=s>body { margin: 0 } .wide { width: 300px } \
    :checked + #c { width: 40px } :target { width: 50px } \
    @media print { #b { width: 60px } }</style>\
    <body><div id=b style='width: 100px; height: 20px'></div><input id=k type=checkbox><div id=c></div>\
    <div id=t>текст</div><a id=a href='#x'>ссылка</a><div id=x></div></body>";

/// Профиль с частотой экрана `refresh_rate`. `None` — режим без кадров: стиль и раскладку обновляют
/// только чтения, поэтому счётчики считают их, а не работу кадров; с кадрами — [`load_framed`].
fn profile(refresh_rate: Option<f64>) -> untra_profile::Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = refresh_rate;
    p
}

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    // Раскладка после загрузки — чтобы следующие проверки считали только свои.
    ev(&mut p, "b.offsetWidth");
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Результат `src` и число раскладок за него.
fn counted(p: &mut Page, src: &str) -> (String, u64) {
    let before = layouts();
    let r = ev(p, src);
    (r, layouts() - before)
}

/// Запросы геометрии разных видов к разным элементам без изменений — без новой раскладки,
/// и в той же задаче, и в следующей; результат тот же.
#[test]
fn queries_without_mutation_reuse_layout() {
    let mut p = load();
    let q = "(() => { const r = []; for (let i = 0; i < 200; i++) { \
        const e = [b, c, t, a, x][i % 5]; \
        r.push(e.getBoundingClientRect().width, e.offsetWidth, e.clientHeight, e.offsetTop, e.getClientRects().length); \
        r.push(document.elementFromPoint(5, 5) === b, scrollY); } \
        return [...new Set(r.map(String))].length + ':' + r.slice(0, 7).join(); })()";
    let (first, n) = counted(&mut p, q);
    assert_eq!(n, 0, "{first}");
    assert!(first.ends_with(":100,100,20,0,1,true,0"), "{first}");
    let (again, n) = counted(&mut p, q);
    assert_eq!((again, n), (first, 0));
}

/// Изменение входа между запросами — одна новая раскладка и свежий результат.
fn fresh(p: &mut Page, mutate: &str, query: &str, want: &str) {
    let (r, n) = counted(p, &format!("{mutate}; [{query}, {query}].join()"));
    assert_eq!((r.as_str(), n), (format!("{want},{want}").as_str(), 1), "{mutate}");
}

#[test]
fn class_attribute_invalidates() {
    let mut p = load();
    fresh(&mut p, "b.className = 'wide'; b.style.width = ''", "b.offsetWidth", "300");
    fresh(&mut p, "b.className = ''", "b.offsetWidth", "929");
}

#[test]
fn style_attribute_invalidates() {
    let mut p = load();
    fresh(&mut p, "b.style.width = '70px'", "b.offsetWidth", "70");
    fresh(&mut p, "b.setAttribute('style', 'width: 80px')", "b.offsetWidth", "80");
}

#[test]
fn style_sheet_text_invalidates() {
    let mut p = load();
    fresh(&mut p, "s.textContent += '#c { width: 33px }'", "c.offsetWidth", "33");
    let add = "const e = document.createElement('style'); e.textContent = '#c { width: 44px }'; document.head.append(e)";
    fresh(&mut p, add, "c.offsetWidth", "44");
}

#[test]
fn tree_mutation_invalidates() {
    let mut p = load();
    let add = "const e = document.createElement('div'); e.id = 'n'; e.setAttribute('style', 'height: 7px'); \
        document.body.insertBefore(e, b)";
    fresh(&mut p, add, "b.offsetTop", "7");
    fresh(&mut p, "document.getElementById('n').remove()", "b.offsetTop", "0");
}

#[test]
fn text_data_invalidates() {
    let mut p = load();
    let h = ev(&mut p, "t.offsetHeight");
    fresh(&mut p, "t.firstChild.data = ''", "t.offsetHeight", "0");
    fresh(&mut p, "t.firstChild.data = 'текст'", "t.offsetHeight", &h);
}

#[test]
fn form_state_invalidates() {
    let mut p = load();
    fresh(&mut p, "k.checked = true", "c.offsetWidth", "40");
    fresh(&mut p, "k.checked = false", "c.offsetWidth", "929");
}

/// Действие страницы вне `evaluate` запроса: раскладок от начала действия до конца запроса — одна.
fn fresh_after(p: &mut Page, act: impl FnOnce(&mut Page), query: &str, want: &str) {
    let before = layouts();
    act(p);
    let r = ev(p, &format!("[{query}, {query}].join()"));
    assert_eq!((r.as_str(), layouts() - before), (format!("{want},{want}").as_str(), 1));
}

fn idle(p: &mut Page) {
    assert_eq!(p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) }), RunOutcome::Idle);
}

#[test]
fn target_invalidates() {
    let mut p = load();
    fresh_after(&mut p, |p| {
        ev(p, "location.hash = 'x'");
        idle(p);
    }, "x.offsetWidth", "50");
}

#[test]
fn viewport_invalidates() {
    let mut p = load();
    let m = DeviceMetrics { width: 800, height: 600, ..Default::default() };
    fresh_after(&mut p, |p| p.set_device_metrics_override(m).expect("метрики"), "c.offsetWidth", "800");
    fresh_after(&mut p, Page::clear_device_metrics_override, "c.offsetWidth", "929");
}

#[test]
fn media_emulation_invalidates() {
    let mut p = load();
    ev(&mut p, "b.style.width = ''; b.offsetWidth");
    fresh_after(&mut p, |p| p.set_emulated_media("print", vec![]), "b.offsetWidth", "60");
    fresh_after(&mut p, |p| p.set_emulated_media("", vec![]), "b.offsetWidth", "929");
}

/// Смена элемента в фокусе или под указателем — вход `:hover`/`:focus` (Blink
/// `PseudoStateChanged`): раскладка повторяется, если сменились свойства раскладки; кольцо
/// фокуса UA (`outline`) — только отрисовка (`ComputedStyle::VisualInvalidationDiff`);
/// состояние, которому не подходит ни один составной селектор с ним (`:hover` у `#b`),
/// раскладку не повторяет.
#[test]
fn focus_and_hover_invalidate() {
    let mut p = load();
    let q = "[b.offsetWidth, k.matches(':focus')].join()";
    assert_eq!(counted(&mut p, &format!("k.focus(); {q}")), ("100,true".to_string(), 0));
    assert_eq!(counted(&mut p, &format!("k.blur(); {q}")), ("100,false".to_string(), 0));
    ev(&mut p, "s.textContent += ' #k:focus { margin-left: 30px }'; b.offsetWidth");
    fresh(&mut p, "k.focus()", "k.offsetLeft", "30");
    fresh(&mut p, "k.blur()", "k.offsetLeft", "4");
    let mv = MouseInput { action: MouseAction::Move, x: 5.0, y: 5.0, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None };
    let before = layouts();
    p.dispatch_mouse(&mv);
    assert_eq!((ev(&mut p, "[b.offsetWidth, b.matches(':hover')].join()"), layouts() - before), ("100,true".to_string(), 0));
    // Тот же элемент под указателем — состояние не меняется.
    fresh_after(&mut p, |p| {
        p.dispatch_mouse(&mv);
        ev(p, "b.className = 'wide'; b.style.width = ''");
    }, "b.offsetWidth", "300");
}

/// `:hover` со сменой только цвета или оформления текста (Blink `StyleDifference` без
/// `NeedsLayout`, `ComputedStyle::ComputeDifference`) раскладку не повторяет, со сменой ширины —
/// повторяет; вычисленные стили — новые.
#[test]
fn paint_only_hover_keeps_layout() {
    const PAGE: &str = "<!DOCTYPE html><style>body { margin: 0 } div { height: 20px; width: 100px } \
        #c:hover { color: rgb(255, 0, 0) } #d:hover { text-decoration: underline } #w:hover { width: 50px }</style>\
        <body><div id=c>a</div><div id=d>b</div><div id=w>c</div></body>";
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    ev(&mut p, "c.offsetWidth");
    let mv = |y: f64| MouseInput { action: MouseAction::Move, x: 5.0, y, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None };
    for (y, q, want, n) in [
        (5.0, "[c.offsetWidth, getComputedStyle(c).color]", "100,rgb(255, 0, 0)", 0),
        (25.0, "[d.offsetWidth, getComputedStyle(d).textDecorationLine]", "100,underline", 0),
        (45.0, "[w.offsetWidth, getComputedStyle(w).width]", "50,50px", 1),
    ] {
        let before = layouts();
        p.dispatch_mouse(&mv(y));
        assert_eq!((ev(&mut p, &format!("{q}.join()")), layouts() - before), (want.to_string(), n), "{q}");
    }
}

// --- Ложная инвалидация: кадры, чтения и мутации вне документа (Blink `Node::SetNeedsStyleRecalc`
// только `InActiveDocument`; `Element::WillModifyAttribute` — `AttributeChangedForElement` лишь
// при смене значения). `untra_dom::style_rebuild_count_for_testing` — пересборки стилей.

use untra_dom::style_point_update_count_for_testing as points;
use untra_dom::style_rebuild_count_for_testing as rebuilds;

/// Элемент для [`FULL`] на страницах не из [`load_page`]: вставляется до первого снимка.
const META: &str = "document.head.append(document.createElement('meta'))";

/// Полная пересборка стилей без смены дерева: правка `<meta>` — вне точечной, новый текст первой
/// таблицы — новые правила и реестр.
const FULL: &str = "document.querySelector('meta').toggleAttribute('data-full'); document.querySelector('style').append(' ')";

/// Результат `src`, число раскладок и пересборок стилей за него.
fn counted2(p: &mut Page, src: &str) -> (String, u64, u64) {
    let (l, s) = (layouts(), rebuilds());
    let r = ev(p, src);
    (r, layouts() - l, rebuilds() - s)
}

/// Страница с кадрами (60 Гц): шаги кадра — стиль, наблюдатели размеров и пересечений, `:hover`.
fn load_framed() -> Page {
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile(Some(60.0)))), ..LoadOptions::DEFAULT };
    crate::testfonts::setup();
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    ev(&mut p, "b.offsetWidth");
    p
}

/// `n` кадров с пустыми колбэками `requestAnimationFrame`.
const FRAMES: &str = "new Promise(r => { let n = 0; const f = () => ++n < 30 ? requestAnimationFrame(f) : r(n); \
    requestAnimationFrame(f); })";

/// Кадры без изменений DOM — ни раскладки, ни пересборки стилей, при наблюдателях пересечений
/// и размеров и известной точке указателя (hit-test `:hover` каждый кадр).
#[test]
fn frames_without_mutation_do_not_relayout() {
    let mut p = load_framed();
    ev(&mut p, "window.seen = 0; new IntersectionObserver(e => seen += e.length).observe(c); \
        new ResizeObserver(e => seen += e.length).observe(b); 0");
    let mv = MouseInput { action: MouseAction::Move, x: 5.0, y: 5.0, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None };
    p.dispatch_mouse(&mv);
    // Первые кадры: записи наблюдателей и `:hover` — по одной раскладке.
    ev(&mut p, FRAMES);
    assert_eq!(ev(&mut p, "seen"), "2");
    let (r, l, s) = counted2(&mut p, FRAMES);
    assert_eq!((r.as_str(), l, s), ("30", 0, 0));
    // Настоящая правка в кадре по-прежнему видна наблюдателю.
    let (r, l, _) = counted2(&mut p, "b.style.width = '90px'; new Promise(r => requestAnimationFrame(() => \
        requestAnimationFrame(() => r(seen + ':' + b.offsetWidth))))");
    assert_eq!((r.as_str(), l), ("3:90", 1));
}

/// Чтения геометрии, атрибутов, состояния форм и коллекций — без раскладки и пересборки стилей.
#[test]
fn reads_do_not_restyle() {
    let mut p = load();
    let (_, l, s) = counted2(&mut p, "[k.checked, k.value, k.validity.valid, k.willValidate, k.indeterminate, \
        t.textContent, b.getAttribute('style'), b.className, document.querySelectorAll('div').length, \
        document.body.children.length, b.getBoundingClientRect().width, getComputedStyle(c).width].join()");
    assert_eq!((l, s), (0, 0));
}

/// Мутации отсоединённого поддерева (элементы, атрибуты, текст, состояние форм, фрагмент) —
/// без раскладки и стилей; вставка поддерева в документ — одна раскладка и новая геометрия.
#[test]
fn detached_mutations_do_not_restyle() {
    let mut p = load();
    let attrs = || untra_dom::tree_bumps_for_testing(untra_dom::TreeBump::Attr, false);
    let a = attrs();
    let (_, l, s) = counted2(&mut p, "const d = document.createElement('div'); d.className = 'wide'; \
        d.setAttribute('style', 'height: 5px'); d.append('текст', document.createElement('span')); \
        d.firstChild.data = 'другой'; d.lastChild.remove(); d.style.height = '9px'; d.id = 'dd'; \
        const i = document.createElement('input'); i.type = 'checkbox'; i.checked = true; d.append(i); \
        const f = document.createDocumentFragment(); f.append(document.createElement('p')); f.firstChild.hidden = true; \
        window.dd = d; b.offsetWidth");
    assert_eq!((l, s), (0, 0));
    // Версия дерева (живые коллекции) сдвигалась: правки учтены, стили — нет.
    assert!(attrs() - a >= 4, "{}", attrs() - a);
    fresh(&mut p, "document.body.insertBefore(dd, b)", "b.offsetTop", "9");
    fresh(&mut p, "dd.style.height = '4px'", "b.offsetTop", "4");
    fresh(&mut p, "dd.remove()", "b.offsetTop", "0");
    // Удалённый снова отсоединён: его правки раскладку не повторяют.
    let (_, l, s) = counted2(&mut p, "dd.style.height = '7px'; b.offsetTop");
    assert_eq!((l, s), (0, 0));
}

/// Узел теневого дерева подключённого хоста — в документе: правка атрибута — точечное обновление
/// стилей и раскладка, вставка текста в обычный элемент тени — так же; у отсоединённого хоста —
/// ничего.
#[test]
fn shadow_tree_of_connected_host_invalidates() {
    let mut p = load();
    ev(&mut p, "window.h = document.createElement('div'); window.sr = h.attachShadow({ mode: 'open' }); \
        sr.innerHTML = '<span style=\"display: block; width: 5px\"></span>'; b.offsetWidth");
    let (_, l, s) = counted2(&mut p, "sr.firstChild.style.width = '6px'; b.offsetWidth");
    assert_eq!((l, s), (0, 0));
    ev(&mut p, "document.body.append(h); b.offsetWidth");
    let pt = points();
    let (_, l, s) = counted2(&mut p, "sr.firstChild.style.width = '7px'; b.offsetWidth");
    assert_eq!((l, s, points() - pt), (1, 0, 1));
    let pt = points();
    let (_, l, s) = counted2(&mut p, "sr.firstChild.append('т'); b.offsetWidth");
    assert_eq!((l, s, points() - pt), (1, 0, 1));
}

/// Узлы другого документа (созданного и кадра) и перенос в документ: вставка видна.
#[test]
fn nodes_from_other_documents_invalidate() {
    let mut p = load();
    ev(&mut p, "window.o = document.implementation.createHTMLDocument(''); window.oe = o.createElement('div'); \
        oe.setAttribute('style', 'height: 11px'); o.body.append(oe); 0");
    fresh(&mut p, "oe.style.height = '12px'; document.body.insertBefore(document.adoptNode(oe), b)", "b.offsetTop", "12");
    fresh(&mut p, "oe.remove()", "b.offsetTop", "0");
    fresh(&mut p, "document.body.insertBefore(o.body.appendChild(o.createElement('div')), b).style.height = '3px'", "b.offsetTop", "3");
    ev(&mut p, "const f = document.createElement('iframe'); f.style.display = 'none'; document.body.append(f); \
        window.q = f.contentDocument.createElement('div'); q.style.height = '13px'; f.contentDocument.body.append(q); 0");
    fresh(&mut p, "document.body.insertBefore(q, b)", "b.offsetTop", "16");
}

/// Документы без окна (`createHTMLDocument`, `DOMParser`) стилей не собирают: их правки, в том
/// числе корня и дочерних узлов документа, стили и раскладку окна не трогают.
#[test]
fn windowless_documents_do_not_restyle() {
    let mut p = load();
    let (_, l, s) = counted2(&mut p, "const o = document.implementation.createHTMLDocument(''); \
        o.body.append(o.createElement('div')); o.documentElement.remove(); o.append(o.createElement('html')); \
        o.prepend(o.createComment('к')); new DOMParser().parseFromString('<p class=x>y', 'text/html'); \
        b.offsetWidth");
    assert_eq!((l, s), (0, 0));
}

/// Содержимое `template` инертно; вставка клона — раскладка с его стилями.
#[test]
fn template_content_inserted_invalidates() {
    let mut p = load();
    ev(&mut p, "window.tp = document.createElement('template'); tp.innerHTML = '<div style=\"height: 15px\"></div>'; \
        document.body.append(tp); b.offsetWidth");
    let (_, l, s) = counted2(&mut p, "tp.content.firstChild.style.height = '16px'; b.offsetTop");
    assert_eq!((l, s), (0, 0));
    fresh(&mut p, "document.body.insertBefore(tp.content.cloneNode(true), b)", "b.offsetTop", "16");
}

/// Смена `id` и `hidden` на другое значение — новая раскладка.
#[test]
fn id_and_hidden_invalidate() {
    let mut p = load();
    fresh(&mut p, "k.checked = true", "c.offsetWidth", "40");
    fresh(&mut p, "c.id = 'z'", "document.getElementById('z').offsetWidth", "929");
    fresh(&mut p, "document.getElementById('z').id = 'c'", "c.offsetWidth", "40");
    // Поле флажка — 3px сверху.
    fresh(&mut p, "b.hidden = true", "k.offsetTop", "3");
    fresh(&mut p, "b.hidden = false", "k.offsetTop", "23");
}

/// Состояние форм — входы `:disabled`, `:placeholder-shown`, `:indeterminate`.
#[test]
fn form_states_invalidate() {
    let mut p = load();
    ev(&mut p, "s.textContent += ':disabled + #c { width: 41px } :placeholder-shown + #x { width: 42px } \
        :indeterminate + #c { width: 43px }'; const v = document.createElement('input'); v.id = 'v'; \
        v.placeholder = 'p'; document.body.insertBefore(v, x); b.offsetWidth");
    fresh(&mut p, "k.disabled = true", "c.offsetWidth", "41");
    fresh(&mut p, "k.disabled = false", "c.offsetWidth", "929");
    fresh(&mut p, "k.indeterminate = true", "c.offsetWidth", "43");
    fresh(&mut p, "k.indeterminate = false", "c.offsetWidth", "929");
    let w = ev(&mut p, "x.offsetWidth");
    assert_eq!(w, "42");
    fresh(&mut p, "v.value = 'a'", "x.offsetWidth", "929");
    fresh(&mut p, "v.value = ''", "x.offsetWidth", "42");
}

/// Версия дерева для живых коллекций, слотов и XPath по-прежнему видит отсоединённые правки
/// (Blink `Document::DomTreeVersion` растёт и вне документа).
#[test]
fn detached_live_collections_still_update() {
    let mut p = load();
    let r = ev(&mut p, "const d = document.createElement('div'); const hc = d.children, nl = d.childNodes, \
        bt = d.getElementsByTagName('p'); const before = [hc.length, nl.length, bt.length]; \
        d.append(document.createElement('p'), 'т'); \
        const h = document.createElement('div'); const sr = h.attachShadow({ mode: 'open' }); sr.innerHTML = '<slot></slot>'; \
        const a0 = sr.firstChild.assignedNodes().length; h.append(document.createElement('span')); \
        const it = document.evaluate('p', d, null, XPathResult.UNORDERED_NODE_ITERATOR_TYPE, null); \
        d.append(document.createElement('p')); let err = ''; try { it.iterateNext(); } catch (e) { err = e.name; } \
        [...before, hc.length, nl.length, bt.length, a0, sr.firstChild.assignedNodes().length, err].join()");
    assert_eq!(r, "0,0,0,2,3,2,0,1,InvalidStateError");
}

/// Запись того же значения (атрибут, `style`, класс, текст, состояние формы) — без раскладки и
/// пересборки стилей (Blink `Element::WillModifyAttribute` сравнивает значения).
#[test]
fn same_value_does_not_relayout() {
    let mut p = load();
    let (_, l, s) = counted2(&mut p, "b.setAttribute('style', b.getAttribute('style')); k.type = k.type; \
        b.id = 'b'; t.firstChild.data = t.firstChild.data; k.checked = k.checked; k.indeterminate = false; \
        b.offsetWidth");
    assert_eq!((l, s), (0, 0));
}

/// Удаление из отсоединённого поддерева не трогает плотный индекс стилей документа: геометрия и
/// стили подключённых элементов на месте, без пересборки.
#[test]
fn detached_removal_keeps_style_index() {
    let mut p = load();
    let (r, l, s) = counted2(&mut p, "const d = document.createElement('div'); d.append(document.createElement('p'), 'т'); \
        d.firstChild.remove(); d.lastChild.remove(); [b.offsetWidth, getComputedStyle(b).width].join()");
    assert_eq!((r.as_str(), l, s), ("100,100px", 0, 0));
    fresh(&mut p, "b.style.width = '70px'", "b.offsetWidth", "70");
}


/// Правки подключённых элементов (класс, `id`, атрибут, `style`, текст, состояние формы) —
/// точечная инвалидация (Blink `StyleEngine::*ChangedForElement`): раскладка одна, полной
/// пересборки стилей нет, геометрия новая.
#[test]
fn element_mutations_restyle_without_rebuild() {
    let mut p = load();
    let point = |p: &mut Page, mutate: &str, query: &str, want: &str| {
        let pt = points();
        let (r, l, s) = counted2(p, &format!("{mutate}; [{query}, {query}].join()"));
        assert_eq!((r.as_str(), l, s, points() - pt), (format!("{want},{want}").as_str(), 1, 0, 1), "{mutate}");
    };
    point(&mut p, "b.className = 'wide'; b.style.width = ''", "b.offsetWidth", "300");
    point(&mut p, "b.className = ''", "b.offsetWidth", "929");
    point(&mut p, "b.setAttribute('style', 'width: 80px; height: 20px')", "b.offsetWidth", "80");
    // Атрибут только для селекторов, без правил с ним: стиль тот же — раскладка прежняя.
    let pt = points();
    let (r, l, s) = counted2(&mut p, "b.setAttribute('data-x', '1'); [b.offsetWidth, b.offsetWidth].join()");
    assert_eq!((r.as_str(), l, s, points() - pt), ("80,80", 0, 0, 1));
    point(&mut p, "k.checked = true", "c.offsetWidth", "40");
    point(&mut p, "k.checked = false", "c.offsetWidth", "929");
    point(&mut p, "x.id = 'y'", "y.offsetWidth", "929");
    point(&mut p, "y.id = 'x'; location.hash = ''", "x.offsetWidth", "929");
    let h = ev(&mut p, "t.offsetHeight");
    point(&mut p, "t.firstChild.data = ''", "t.offsetHeight", "0");
    point(&mut p, "t.firstChild.data = 'текст'", "t.offsetHeight", &h);
    // Вставка и удаление элемента — тоже точечно (Blink `ContainerNode::ChildrenChanged`).
    point(&mut p, "document.body.insertBefore(document.createElement('div'), b).style.height = '6px'", "b.offsetTop", "6");
    point(&mut p, "b.previousSibling.remove()", "b.offsetTop", "0");
}

/// Стили, собранные скриптом при разборе: дальнейший разбор (вставка элементов и текста) и смена
/// готовности документа — без полной пересборки, геометрия новая.
#[test]
fn parsing_after_style_read_does_not_rebuild() {
    let html = "<!DOCTYPE html><meta><style>body { margin: 0 } div { height: 5px }</style><body><div id=b></div>\
        <script>window.w0 = getComputedStyle(b).height</script><div></div>т<div id=c><p></p></div>";
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    let s0 = rebuilds();
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    let inc = ev(&mut p, "[w0, document.readyState, c.offsetTop, c.firstChild.offsetTop].join()");
    assert!(inc.starts_with("5px,complete,"), "{inc}");
    assert_eq!(rebuilds() - s0, 1);
    ev(&mut p, FULL);
    assert_eq!(ev(&mut p, "[w0, document.readyState, c.offsetTop, c.firstChild.offsetTop].join()"), inc);
    assert_eq!(rebuilds() - s0, 2);
}

/// Документ для сверки точечной инвалидации с полной пересборкой: признаки на элементе, у
/// предков, у соседей, в `:has()` и `of S`, состояния форм (группа переключателей, `fieldset`,
/// подсказка, пункты), `:empty`, `:lang()`, `:dir()`, `[hidden]`, `:host()`.
const SERIES: &str = "<!DOCTYPE html><style>body { margin: 0 } .on { width: 11px } .on .kid { width: 12px } \
    .on ~ p { width: 13px } div:has(> .on) { height: 14px } :nth-child(odd of .on) { margin-left: 3px } \
    [data-s=x] > span { width: 15px } :checked + span { width: 16px } input:indeterminate + span { width: 17px } \
    input:disabled { width: 18px } fieldset:disabled { height: 30px } textarea:placeholder-shown { width: 19px } \
    b { display: block } b:empty { width: 20px } :lang(de) span { width: 21px } :dir(rtl) span { height: 22px } \
    option:checked { color: green } select:has(option:checked[value=b]) { width: 99px } #zz + p { width: 23px } \
    #z { width: 24px } q[hidden] { display: block } :not(.on) > .kid { color: red }</style>\
    <div id=g><p id=a1 class=x><span class=kid></span></p><p id=a2><span class=kid></span></p><p></p><p></p></div>\
    <div id=q><span></span></div><form><input type=radio name=r id=r1><span></span>\
    <input type=radio name=r id=r2><span></span><fieldset id=fs><input id=f1><span></span></fieldset>\
    <textarea id=tx placeholder=p></textarea></form><b id=em></b><div id=d1><span>т</span></div>\
    <select id=sel><option value=a>a<option value=b>b</select><div id=z></div><p></p><q id=qq>q</q><div id=h></div>";

/// Элементы документа и теневого дерева `h` (если есть) и вычисленные стили `i`-го одной строкой.
const SNAP_FN: &str = "window.els = () => [...document.querySelectorAll('*'), \
    ...(window.h && h.shadowRoot ? h.shadowRoot.querySelectorAll('*') : [])]; \
    window.snap = i => { const e = els()[i]; const cs = getComputedStyle(e); let s = e.tagName + '#' + e.id; \
    for (let i = 0; i < cs.length; i++) s += ' ' + cs[i] + ':' + cs.getPropertyValue(cs[i]); \
    return s + ' ::before ' + getComputedStyle(e, '::before').width; }; 0";

/// Снимок стилей всех элементов (по элементу на вызов — в пределах сторожа `evaluate`).
fn snapshot(p: &mut Page) -> String {
    let n: usize = ev(p, "els().length").parse().expect("число элементов");
    (0..n).map(|i| ev(p, &format!("snap({i})"))).collect::<Vec<_>>().join("\n")
}

/// Серия правок: стили после точечных обновлений совпадают со стилями после полной пересборки.
#[test]
fn incremental_style_matches_full_rebuild() {
    let setup = "const sr = h.attachShadow({ mode: 'open' }); \
        sr.innerHTML = '<style>:host(.on) span { width: 25px } span { display: block }</style><span></span>'; \
        em.append(''); h.offsetWidth";
    let steps = [
        "a1.classList.add('on')",
        "a1.classList.remove('on'); a2.classList.add('on')",
        "g.lastChild.className = 'on'",
        "q.dataset.s = 'x'",
        "r1.checked = true",
        "r2.checked = true",
        "r2.checked = false",
        "fs.disabled = true",
        "fs.disabled = false; f1.disabled = true",
        "tx.value = 'a'",
        "em.firstChild.data = 'x'",
        "em.firstChild.data = ''",
        "d1.lang = 'de'",
        "d1.dir = 'rtl'",
        "sel.options[1].selected = true",
        "sel.options[1].setAttribute('selected', '')",
        "z.id = 'zz'",
        "q.setAttribute('style', 'color: blue')",
        "qq.hidden = true",
        "h.classList.add('on')",
        "a2.className = ''; q.dataset.s = 'y'; tx.placeholder = ''; d1.removeAttribute('dir'); zz.id = 'z'; qq.hidden = false",
    ];
    check_series(SERIES, setup, &steps);
}

/// Группа переключателей и кнопка по умолчанию формы без `:has()`: состояние другого поля слева
/// от `+`/`~` (Blink `RadioButtonGroup`, `HTMLFormElement::ResetDefaultButton`).
const GROUPS: &str = "<!DOCTYPE html><style>body { margin: 0 } label, span { display: block } \
    input:indeterminate + label { width: 31px } input:checked ~ span { width: 32px } \
    button:default + span { width: 33px }</style>\
    <form id=f1><input type=radio name=r id=r1><label>a</label><input type=radio name=r id=r2 checked><label>b</label>\
    <span></span><button id=b1>x</button><span></span><button id=b2>y</button><span></span></form><form id=f2></form>";

/// Правки группы переключателей и кнопок формы: точечный результат совпадает с полной пересборкой.
#[test]
fn incremental_form_groups_match_full_rebuild() {
    let steps = [
        "r2.checked = false",
        "r1.checked = true",
        "r2.checked = true",
        "r2.name = 's'",
        "r2.name = 'r'",
        "b1.type = 'button'",
        "b1.type = 'submit'",
        "b1.setAttribute('form', 'f2')",
        "b1.removeAttribute('form')",
        "b1.name = 'n'",
        "r1.type = 'checkbox'",
        "r1.type = 'radio'; r1.checked = false; r2.checked = false",
    ];
    check_series(GROUPS, "0", &steps);
}

/// Смена цели `:target` (Blink `Document::SetCSSTarget` → `PseudoStateChanged` у прежней и новой
/// цели): правила цели, соседей, предков через `:has()`, внутри `:not()`/`:is()`, тени цели-хозяина
/// и цели-ребёнка хозяина — точечно и так же, как после полной пересборки.
const TARGETS: &str = "<!DOCTYPE html><style>body { margin: 0 } p, b { display: block } :target { width: 41px } \
    :target + p { width: 42px } :target ~ i { display: block; width: 43px } #u:has(:target) { width: 44px } \
    #u:has(> :target) > em { display: block; width: 45px } li:not(:target) { width: 46px } \
    :is(:target, .x) > b { width: 47px } section:not(:has(:target)) { width: 48px } p:target::before { content: 'x'; \
    display: block; width: 49px }</style>\
    <p id=a><b>a</b></p><p id=a2>a2</p><p id=a3>a3</p><i>i</i>\
    <div id=u><p id=c><b>c</b></p><em>e</em></div><ul><li id=l1>1<li id=l2>2</ul><section><p id=s>s</p></section>\
    <a name=n>n</a><div id=h><span id=k>k</span></div>";

/// Тень хозяина `#h`: правила по цели-хозяину и цели в слоте.
const TARGET_SHADOW: &str = "const sr = h.attachShadow({ mode: 'open' }); \
    sr.innerHTML = '<style>:host(:target) b { width: 51px } ::slotted(:target) { display: block; width: 52px } \
    b { display: block } b:target { width: 53px }</style><b id=in>in</b><slot></slot>'; h.offsetWidth";

#[test]
fn target_change_matches_full_rebuild() {
    let steps = [
        "location.hash = 'a'",
        "location.hash = 'a2'",
        "location.hash = 'c'",
        "location.hash = 'l1'",
        "location.hash = 'l2'",
        "location.hash = 's'",
        "location.hash = 'n'",
        "location.hash = 'h'",
        "location.hash = 'k'",
        // Имя из тени документу не цель: прежняя цель снята.
        "location.hash = 'in'",
        "location.hash = 'a'",
        "location.hash = 'none'",
        // Цель удалена из документа и возвращена — прежняя цель, новая — другой элемент.
        "location.hash = 'a3'; window.gone = a3; a3.remove()",
        "a2.after(gone)",
        "gone.remove(); location.hash = 'c'",
        "a2.after(gone)",
        // Цель перенесена в тень и сменена.
        "h.shadowRoot.append(c)",
        "location.hash = 'a'",
        "location.hash = ''",
    ];
    check_series(TARGETS, TARGET_SHADOW, &steps);
}

/// Смена `:target` вместе с другими правками одного кадра и правила, где цель стоит не у субъекта:
/// `:host-context()`, `:host(:has())`, `:nth-child(… of)`, `:has(+ …)`, `@scope`.
#[test]
fn target_change_with_other_edits_matches_full_rebuild() {
    let html = "<!DOCTYPE html><style>body { margin: 0 } p { display: block } p:has(+ :target) { width: 42px } \
        p:nth-child(1 of :target) { width: 43px } p:nth-child(2 of :not(:target)) { height: 44px } \
        :target p { width: 45px } :target:empty { height: 46px } @scope (:target) { p { margin-top: 3px } } \
        div:not(:has(:target)) { padding-left: 4px }</style>\
        <div id=l><p id=a>a</p><p id=b></p><p id=c>c</p></div><div id=o><div id=h><p id=k>k</p></div></div><iframe id=f></iframe>";
    let setup = "const sr = h.attachShadow({ mode: 'open' }); \
        sr.innerHTML = '<style>:host-context(:target) b { width: 51px } :host(:has(:target)) b { height: 52px } \
        :host(:not(:target)) i { width: 53px } b, i { display: block }</style><b>b</b><i>i</i><slot></slot>'; \
        window.mk = id => { const e = document.createElement('p'); e.id = id; return e; }; h.offsetWidth";
    let steps = [
        "location.hash = 'b'",
        // Несколько смен до чтения стилей, последняя возвращает прежнюю цель.
        "location.hash = 'a'; location.hash = 'c'; location.hash = 'b'",
        "location.hash = 'a'; location.hash = 'c'",
        // Цель — предок хозяина, сам хозяин, его ребёнок.
        "location.hash = 'o'",
        "location.hash = 'h'",
        "location.hash = 'k'",
        // Тот же фрагмент, но элемент с этим `id` теперь другой.
        "l.prepend(mk('k')); location.hash = '#k'; location.href = '#k'",
        // Смена `id` цель не меняет, пока фрагмент не обработан снова.
        "l.firstChild.id = 'z'",
        "location.href = '#k'",
        // Новая цель вставлена, прежняя удалена в том же кадре.
        "location.hash = 'c'",
        "c.remove(); l.append(mk('n')); location.hash = 'n'",
        "l.querySelector('#n').textContent = 'т'; location.hash = 'b'",
        // Цель ушла в другой документ и вернулась.
        "window.b0 = b; f.contentDocument.body.append(b0)",
        "l.append(b0)",
        "f.contentDocument.body.append(b0); location.hash = 'a'",
        "l.prepend(b0)",
    ];
    check_series(html, setup, &steps);
}

/// Фрагмент без смены цели (та же цель; ни прежней, ни новой) — без пересчёта стилей; прокрутка
/// к цели — и при той же цели.
#[test]
fn same_target_does_not_restyle() {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let mut p = load_page(&format!("{TARGETS}<div style='height: 5000px'></div>"));
    ev(&mut p, "location.hash = 'c'; u.offsetWidth");
    idle(&mut p);
    let y = ev(&mut p, "scrollY");
    let (r, s) = (recalcs(), rebuilds());
    let q = "[c.offsetWidth, u.offsetWidth, scrollY].join()";
    assert_eq!(ev(&mut p, &format!("scrollTo(0, 300); location.hash = '#c'; location.href = '#c'; {q}")), format!("41,44,{y}"));
    idle(&mut p);
    assert_eq!((recalcs() - r, rebuilds() - s), (0, 0));
    ev(&mut p, "location.hash = 'none'; u.offsetWidth");
    let (r, s) = (recalcs(), rebuilds());
    ev(&mut p, "location.hash = 'none2'; u.offsetWidth");
    // `#top` без элемента — начало документа.
    assert_eq!(ev(&mut p, "scrollTo(0, 300); location.hash = 'top'; scrollY"), "0");
    assert_eq!((recalcs() - r, rebuilds() - s), (0, 0));
}

/// Фрагмент кадра меняет стили только его документа: у внешнего — ни пересчёта, ни пересборки,
/// ни раскладки.
#[test]
fn frame_fragment_keeps_outer_styles() {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let mut p = load_page("<!DOCTYPE html><style>p:target { width: 9px }</style><p id=m>m</p><div>1</div><div>2</div>\
        <iframe id=f srcdoc=\"<!DOCTYPE html><style>p { width: 60px } p:target { width: 70px }</style><p id=a>a</p><p id=b>b</p>\"></iframe>");
    idle(&mut p);
    ev(&mut p, "window.w = f.contentWindow; [m.offsetWidth, w.a.offsetWidth].join()");
    for (hash, own) in [("a", "70,60"), ("b", "60,70"), ("b", "60,70"), ("zz", "60,60"), ("zy", "60,60")] {
        let (r, s, l) = (recalcs(), rebuilds(), layouts());
        ev(&mut p, &format!("w.location.hash = '{hash}'; m.offsetWidth + getComputedStyle(m).color"));
        assert_eq!((recalcs() - r, rebuilds() - s, layouts() - l), (0, 0, 0), "{hash}");
        assert_eq!(ev(&mut p, "[w.a.offsetWidth, w.b.offsetWidth].join()"), own, "{hash}");
        assert_eq!(rebuilds() - s, 0, "{hash}");
    }
}

/// Вставка, удаление и перенос элементов: положение среди соседей (`:nth-*`, `:first-child`,
/// `+`, `~`), `:empty` родителя, вставленное поддерево и его предки, ячейки таблицы, кнопка по
/// умолчанию формы, правка элемента вне документа между удалением и вставкой.
const STRUCTURE: &str = "<!DOCTYPE html><style>body { margin: 0 } li { display: block } li:first-child { width: 1px } \
    li:nth-child(even) { width: 2px } li:last-child { height: 3px } .m + li { width: 4px } .m ~ li { height: 5px } \
    ul:empty { height: 6px } li:only-child { margin-left: 7px } li:nth-last-of-type(2) { margin-top: 8px } \
    .w .in { width: 9px } .w > li { color: red } button:default + span { width: 10px } span { display: block }</style>\
    <ul id=u><li id=l1>a<li id=l2 class=m>b<li id=l3>c</ul><ul id=e></ul><div id=w><span class=in></span></div>\
    <table id=tb border=1><tr><td>x</td></tr></table><form id=f><span></span><button id=bb>y</button><span></span></form>";

#[test]
fn incremental_structure_matches_full_rebuild() {
    let steps = [
        "u.append(document.createElement('li'))",
        "u.prepend(document.createElement('li'))",
        "window.l2r = l2; l2.remove()",
        "u.insertBefore(l2r, l3)",
        "e.append(document.createElement('li'))",
        "e.firstChild.remove()",
        "e.append(l1)",
        "const x = l3; x.remove(); x.className = 'w'; x.style.width = '33px'; x.append(document.createElement('li')); u.append(x)",
        "w.firstChild.remove(); const s = document.createElement('span'); s.className = 'in'; w.append(s)",
        "w.append(u)",
        "w.className = 'w'",
        "tb.querySelector('tr').append(document.createElement('td'))",
        "f.insertBefore(document.createElement('button'), bb)",
        "f.querySelector('button').remove()",
        "u.append('т'); document.body.append(document.createComment('к'))",
        "document.body.append(document.createElement('p'))",
    ];
    check_series(STRUCTURE, "0", &steps);
}

/// Загрузка `html`, `setup`, затем по шагу: снимок после точечного обновления (без полной
/// пересборки) равен снимку после принудительной полной пересборки.
fn check_series(html: &str, setup: &str, steps: &[&str]) {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    ev(&mut p, &format!("{META}; {setup}"));
    ev(&mut p, SNAP_FN);
    snapshot(&mut p);
    for step in steps {
        let (s0, p0) = (rebuilds(), points());
        assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
        let inc = snapshot(&mut p);
        let updates = (rebuilds() - s0, points() - p0 > 0);
        ev(&mut p, &format!("{FULL}; 0"));
        let all = snapshot(&mut p);
        assert!(inc == all, "{step}: {}", first_difference(&inc, &all));
        assert_eq!((updates, rebuilds() - s0), ((0, true), 1), "{step}");
    }
}

/// Первая различающаяся строка снимков.
fn first_difference(a: &str, b: &str) -> String {
    let line = a.lines().zip(b.lines()).find(|(x, y)| x != y);
    match line {
        Some((x, y)) => {
            let diff: Vec<String> =
                x.split(' ').zip(y.split(' ')).filter(|(u, v)| u != v).map(|(u, v)| format!("{u} != {v}")).collect();
            format!("{} | {}", x.split(' ').next().unwrap_or(""), diff.join(", "))
        }
        None => "разная длина".to_string(),
    }
}

/// Страница для `:hover`: `#h` — правило у субъекта меняет ширину, `.g` — у предка, `#n` —
/// правило без изменения стиля; 200 абзацев без правил с состоянием.
fn load_hover() -> Page {
    let html = format!("<!DOCTYPE html><style>body {{ margin: 0 }} div {{ height: 20px }} #h:hover {{ width: 70px }} \
        .g:hover .q {{ width: 30px }} #n:hover {{ width: auto }} p {{ margin: 0; height: 2px }}</style>\
        <body><div id=h></div><div class=g id=g><div class=q id=q style='height: 5px'></div></div><div id=n></div>{}</body>",
        "<p>x</p>".repeat(200));
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    ev(&mut p, SNAP_FN);
    ev(&mut p, &format!("{META}; h.offsetWidth"));
    p
}

/// Указатель в точку (`x`, `y`): раскладки и пересчитанные стили за переход и `query`.
fn hover_to(p: &mut Page, x: f64, y: f64, query: &str) -> (String, u64, u64) {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let (l, r) = (layouts(), recalcs());
    let mv = MouseInput { action: MouseAction::Move, x, y, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None };
    p.dispatch_mouse(&mv);
    let out = ev(p, query);
    (out, layouts() - l, recalcs() - r)
}

/// Смена `:hover` (Blink `PseudoStateChanged` по наборам инвалидации, `StyleDifference`): без
/// правил, которым подходят элементы под указателем, — ни пересчёта, ни раскладки; правило
/// без изменения стиля — пересчёт элемента без раскладки; изменение — пересчёт затронутых и
/// одна раскладка. Стили после — те же, что после полной пересборки.
#[test]
fn hover_recalcs_only_affected() {
    let mut p = load_hover();
    let q = "[h.offsetWidth, q.offsetWidth, n.offsetWidth].join()";
    // Абзац: ни один составной с `:hover` ему не подходит.
    assert_eq!(hover_to(&mut p, 5.0, 75.0, q), ("929,929,929".to_string(), 0, 0));
    assert_eq!(hover_to(&mut p, 5.0, 77.0, q), ("929,929,929".to_string(), 0, 0));
    // `#n:hover` не меняет стиль: пересчитан только `#n`.
    assert_eq!(hover_to(&mut p, 5.0, 45.0, q), ("929,929,929".to_string(), 0, 1));
    // `#h:hover`: `#h` (и `#n` — ушёл указатель), одна раскладка.
    assert_eq!(hover_to(&mut p, 5.0, 5.0, q), ("70,929,929".to_string(), 1, 2));
    // `.g:hover .q`: поддерево `.g` и `#h`.
    assert_eq!(hover_to(&mut p, 5.0, 25.0, q), ("929,30,929".to_string(), 1, 3));
    let inc = snapshot(&mut p);
    ev(&mut p, &format!("{FULL}; 0"));
    let all = snapshot(&mut p);
    assert!(inc == all, "{}", first_difference(&inc, &all));
}

/// Вставка и снятие `<style>` (Blink `StyleEngine::ApplyRuleSetChanges`): без полной
/// пересборки, пересчёт — вставленный элемент и элементы, с которыми совпали правила
/// изменённой таблицы, а не 200 абзацев; стили после — те же, что после полной пересборки.
#[test]
fn sheet_insertion_restyles_matched_elements() {
    use untra_dom::style_rebuild_count_for_testing as rebuilds;
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let mut p = load_hover();
    let step = |p: &mut Page, src: &str| {
        let (b, r) = (rebuilds(), recalcs());
        let (out, n) = counted(p, src);
        (out, n, rebuilds() - b, recalcs() - r)
    };
    let (out, n, b, r) = step(&mut p, "const s2 = document.createElement('style'); s2.textContent = '#h { width: 70px }'; \
        document.head.append(s2); [h.offsetWidth, q.offsetWidth].join()");
    assert_eq!((out.as_str(), n, b), ("70,929", 1, 0));
    assert!(r <= 3, "пересчитано {r}");
    let inc = snapshot(&mut p);
    let (out, n, b, r) = step(&mut p, "document.head.lastChild.remove(); [h.offsetWidth, q.offsetWidth].join()");
    assert_eq!((out.as_str(), n, b), ("929,929", 1, 0));
    assert!(r <= 3, "пересчитано {r}");
    ev(&mut p, "const s3 = document.createElement('style'); s3.textContent = '#h { width: 70px }'; document.head.append(s3); 0");
    ev(&mut p, &format!("{FULL}; 0"));
    let all = snapshot(&mut p);
    assert!(inc == all, "{}", first_difference(&inc, &all));
}

/// Атрибуты, которые действуют на раскладку только через стиль (`class`, `style`, `title`,
/// `aria-*`, `data-*`): раскладка повторяется, только если пересчитанный стиль требует её
/// (Blink `StyleDifference`): смена цвета — нет, смена ширины — да, и вместе с такими атрибутами.
#[test]
fn style_only_attributes_keep_layout() {
    let mut p = load();
    let q = "[b.offsetWidth, getComputedStyle(b).color].join()";
    for (m, want) in [
        ("b.title = 'x'", "100,rgb(0, 0, 0)"),
        ("b.dataset.k = '1'", "100,rgb(0, 0, 0)"),
        ("b.setAttribute('aria-label', 'y')", "100,rgb(0, 0, 0)"),
        ("b.style.color = 'rgb(255, 0, 0)'", "100,rgb(255, 0, 0)"),
    ] {
        let (r, n) = counted(&mut p, &format!("{m}; {q}"));
        assert_eq!((r.as_str(), n), (want, 0), "{m}");
    }
    fresh(&mut p, "b.style.width = '50px'", "b.offsetWidth", "50");
    fresh(&mut p, "b.title = 'z'; b.style.width = '60px'", "b.offsetWidth", "60");
}

/// Полная пересборка стилей с тем же набором таблиц после удаления элементов вне точечной правки
/// (снят `<fieldset>`): плотные индексы новые, и записи стилей прежней нумерации (элементов и
/// псевдоэлементов за концом нового дерева) пересборку не переживают — пересчёт по смене
/// состояния (`:focus`) после раскладки их не читает (сайт angular: `scrollTo` после такой
/// пересборки — паника «index out of bounds» в `Styles::refresh`).
#[test]
fn full_rebuild_drops_old_numbering() {
    const PAGE: &str = "<!DOCTYPE html><style>body { margin: 0 } #k:focus { color: rgb(255, 0, 0) } \
        p::before { content: 'x' }</style><body><div id=b style='width: 100px'></div><input id=k>\
        <fieldset id=f><p>a</p><p>b</p><p>c</p></fieldset></body>";
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    assert_eq!(ev(&mut p, "getComputedStyle(f.lastChild, '::before').content + b.offsetWidth"), "\"x\"100");
    let (r, n, s) = counted2(&mut p, "f.remove(); b.offsetWidth");
    assert_eq!((r.as_str(), n, s), ("100", 1, 1));
    let (r, n) = counted(&mut p, "k.focus(); [b.offsetWidth, getComputedStyle(k).color].join()");
    assert_eq!((r.as_str(), n), ("100,rgb(255, 0, 0)", 0));
}

// --- Тени: вставка и удаление вне смены назначения слотам не пересобирают стили документа
// (Blink `ContainerNode::ChildrenChanged` метит вставленный узел и соседей).

/// Снимок заново загруженной страницы: `setup` и все `steps` — до первого чтения стилей. В своём
/// потоке: на потоке — одна страница.
fn fresh_snapshot(html: &str, setup: &str, steps: &[(&str, u64)]) -> String {
    let all: Vec<&str> = steps.iter().map(|(s, _)| *s).collect();
    let src = format!("{setup}; {}; {FULL}; 0", all.join("; "));
    on_thread(|| {
        let mut p = load_page(html);
        assert_eq!(ev(&mut p, &src), "0");
        geometry_snapshot(&mut p)
    })
}

fn on_thread<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| s.spawn(f).join().expect("поток страницы"))
}

/// Страница с `<meta>` для [`FULL`].
fn load_page(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile(None))),
        ..LoadOptions::DEFAULT
    };
    let html = html.replacen("<!DOCTYPE html>", "<!DOCTYPE html><meta>", 1);
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

/// Положение и вычисленные стили каждого элемента документа и всех открытых теней: свойства,
/// которые задают правила страниц ниже, и наследуемые от них.
fn geometry_snapshot(p: &mut Page) -> String {
    let out = ev(p, "(() => { const all = r => [...r.querySelectorAll('*')].flatMap(e => e.shadowRoot ? [e, ...all(e.shadowRoot)] : [e]); \
        const names = ['display', 'width', 'height', 'margin-top', 'margin-left', 'padding-top', 'padding-left', 'padding-right', \
            'color', 'font-size', 'line-height', 'letter-spacing']; \
        return all(document).map(e => { const r = e.getBoundingClientRect(), cs = getComputedStyle(e); \
            return [e.tagName + '#' + e.id, 'box:' + [r.x, r.y, r.width, r.height], \
                ...names.map(n => n + ':' + cs.getPropertyValue(n).replaceAll(' ', ''))].join(' '); }).join('\\n'); })()");
    assert!(out.lines().count() > 5, "{out}");
    out
}

/// Шаги `(правка, пересборок)`: после каждого стили и геометрия — как у заново загруженной
/// страницы, где те же правки сделаны до первого чтения стилей.
fn check_fresh(html: &str, setup: &str, steps: &[(&str, u64)]) {
    if let Some(wrong) = fresh_mismatch(html, setup, steps) {
        panic!("{wrong}");
    }
}

/// Первое расхождение шагов [`check_fresh`]: стили и геометрия, затем число пересборок.
fn fresh_mismatch(html: &str, setup: &str, steps: &[(&str, u64)]) -> Option<String> {
    let mut p = load_page(html);
    assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0");
    geometry_snapshot(&mut p);
    for (k, (step, full)) in steps.iter().enumerate() {
        let before = rebuilds();
        assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
        let inc = geometry_snapshot(&mut p);
        let seen = rebuilds() - before;
        let all = fresh_snapshot(html, setup, &steps[..=k]);
        if inc != all {
            return Some(format!("{step}: {}", first_difference(&inc, &all)));
        }
        if seen != *full {
            return Some(format!("{step}: полных пересборок {seen}, ожидалось {full}"));
        }
    }
    None
}

/// `#h` — слоты, вложенная тень и `@scope`; `#h2` — хозяин без слотов; `#sc` — `<style>` с неявной
/// областью `@scope`; правила документа и теней спорят за одни и те же элементы.
const SHADOWS: &str = "<!DOCTYPE html><style>body { margin: 0 } b, i, u { display: block } div:empty { height: 6px } \
    #a > b:nth-child(2n) { width: 3px } #a > b:last-child { height: 7px } .q + b { margin-top: 2px } \
    #h2 { width: 40px; color: rgb(9, 9, 9) } .s { width: 30px; font-size: 20px } .on .s { color: rgb(1, 1, 1) } \
    [slot=n] + span { padding-right: 4px } .k + span { margin-left: 3px }</style>\
    <div id=pre></div><div id=a><b class=q>1</b><b>2</b></div>\
    <div id=sc><style>@scope { b { height: 8px } :scope { padding-left: 4px } }</style><b>s</b></div>\
    <div id=h><span class=s id=s1><b>x</b></span><span id=s2 slot=n></span></div>\
    <div id=w><div id=h2></div></div><div id=w2></div>";
const SHADOWS_SETUP: &str = "window.mk = (t, c) => { const e = document.createElement(t); if (c) e.className = c; return e; }; \
    window.root = (e, s) => { e.attachShadow({ mode: 'open' }).innerHTML = s; return e.shadowRoot; }; \
    window.r = root(h, '<style>:host { display: block; line-height: 21px } :host(.on) { padding-top: 5px } \
        ::slotted(span) { display: block; width: 31px; height: 11px } ::slotted(.s) { letter-spacing: 2px } \
        .in:nth-child(2n) { width: 5px } .in:empty { height: 4px } .in:last-child { margin-top: 6px } \
        @scope { .in { padding-left: 2px } } @scope (.box) { .in { padding-right: 3px } }</style>\
        <div class=box style=\"color: rgb(4, 5, 6)\"><i class=in>1</i><i class=in></i></div>\
        <div id=nest><slot></slot></div><section style=\"font-size: 9px\"><slot name=n></slot></section>'); \
    window.n = root(r.getElementById('nest'), '<style>:host { width: 90px } ::slotted(*) { color: rgb(7, 7, 7) } \
        u:only-child { height: 13px }</style><p><u>n</u></p><slot></slot>'); \
    window.r2 = root(h2, '<style>:host { width: 50px; height: 12px } b { width: 14px }</style><div id=d><b>z</b></div>')";

#[test]
fn incremental_shadow_structure_matches_fresh_page() {
    let steps = [
        // Вне хозяев: сдвиг номеров всех теней, `@scope` документа, `:empty`, `:nth-child`.
        ("pre.append('т')", 0),
        ("pre.append(mk('b'))", 0),
        ("a.prepend(mk('b', 'q'))", 0),
        ("a.lastChild.remove()", 0),
        ("sc.append(mk('b'))", 0),
        ("pre.textContent = ''", 0),
        // Назначенный элемент: наследование через слот, его дети — обычные.
        ("s1.append(mk('b'))", 0),
        ("s2.append('т')", 0),
        ("s1.firstChild.remove()", 0),
        // Состояние хозяина после сдвига: `:host()` и потомки.
        ("h.className = 'on'", 0),
        // Внутри теней, в том числе вложенной.
        ("r.querySelector('.box').append(mk('i', 'in'))", 0),
        ("r.querySelector('.box').prepend(mk('i', 'in'))", 0),
        ("r.querySelector('.in').append('т')", 0),
        ("r.querySelector('.in').remove()", 0),
        ("n.querySelector('p').append(mk('u'))", 0),
        ("n.querySelector('p').firstChild.remove()", 0),
        // Хозяин без слотов: перенос, новый со своими стилями перед прочими, удаление.
        ("w2.append(h2)", 0),
        ("r2.getElementById('d').append(mk('b'))", 0),
        ("window.h3 = mk('div'); window.r3 = root(h3, '<style>:host { height: 17px } b { width: 18px }</style><b>3</b>'); pre.append(h3)", 0),
        ("h2.remove()", 0),
        ("h3.style.color = 'rgb(3, 3, 3)'; pre.prepend('т')", 0),
        ("r3.querySelector('style').append('b { height: 19px }'); w.append(r2.host)", 0),
        ("h3.remove()", 0),
    ];
    check_fresh(SHADOWS, SHADOWS_SETUP, &steps);
}

/// Смена назначения и плоского дерева — полная пересборка с тем же итогом; правка, не попавшая в
/// плоское дерево, не теряется.
#[test]
fn slot_assignment_changes_match_fresh_page() {
    let steps = [
        ("h.prepend(mk('span', 's'))", 1),
        ("h.append('т')", 1),
        ("s2.remove()", 1),
        // Сам слот, в том числе внутри вставленного или снятого поддерева, и его запасное содержимое.
        ("r.append(mk('slot'))", 1),
        ("r.lastChild.append(mk('b'), 'т')", 1),
        ("r.lastChild.remove()", 1),
        ("{ const e = mk('div'); e.append(mk('i'), mk('p')); e.lastChild.append(mk('slot')); r.prepend(e) }", 1),
        ("r.firstChild.remove()", 1),
        ("w2.append(h)", 1),
        ("pre.append(mk('b'))", 0),
        ("h2.append(mk('span', 's'))", 1),
        ("h2.firstChild.append(mk('b'))", 1),
        ("n.querySelector('slot').append(mk('b'))", 1),
        ("const z = mk('span', 's'); z.slot = 'n'; z.append(mk('b')); h.append(z)", 1),
        ("h.lastChild.append(mk('b'))", 0),
    ];
    check_fresh(SHADOWS, SHADOWS_SETUP, &steps);
}

/// Дети прямо в теневом корне (Blink `ShadowRoot::ChildrenChanged`): текст, соседи внутри корня,
/// `:has()` у хозяина и у соседа, таблицы с `:host` и `::slotted`, вложенная тень. Смена слота и
/// Назначение слотам в том же окне — полная пересборка, смена `:target` — точечная; правка корня
/// при них не теряется.
#[test]
fn incremental_shadow_root_children_match_fresh_page() {
    let html = SHADOWS.replace("div:empty", ":target { width: 77px } #h2:empty { letter-spacing: 3px } div:empty");
    let setup = format!(
        "{SHADOWS_SETUP}; r.querySelector('style').append('i {{ display: block; height: 3px }} section:last-child {{ margin-left: 5px }} \
         .box:nth-last-child(2n) {{ letter-spacing: 1px }} .in + section {{ padding-top: 7px }} .in ~ div {{ margin-top: 8px }} \
         :host(:has(> .k)) {{ margin-top: 3px }} section:has(+ .k) {{ padding-left: 6px }}'); \
         n.querySelector('style').append('p:first-child {{ height: 15px }} p:nth-last-child(2) {{ width: 16px }}')"
    );
    let steps = [
        ("r.append(mk('i', 'in'))", 0),
        ("r.querySelector('section').before(mk('i', 'in'))", 0),
        ("r.lastChild.remove()", 0),
        ("r.querySelector('section').previousSibling.remove()", 0),
        ("r.prepend(mk('i', 'in'))", 0),
        ("r.firstChild.remove()", 0),
        ("r.append('т')", 0),
        ("r.prepend('т')", 0),
        ("r.lastChild.remove()", 0),
        ("r.append(mk('i', 'k'))", 0),
        ("r.lastChild.remove()", 0),
        // Вложенная тень.
        ("n.append(mk('u'))", 0),
        ("n.append(mk('u'), 'т')", 0),
        ("n.lastChild.remove(); n.lastChild.remove(); n.lastChild.remove()", 0),
        // `:host` и `::slotted` новой таблицы.
        ("{ const t = mk('style'); t.append(':host { width: 120px } ::slotted(span) { width: 45px }'); r.append(t) }", 0),
        ("r.lastChild.remove()", 0),
        // Правки внутри только что вставленного, ещё без индекса.
        ("{ const e = mk('div'); r.append(e); e.append(mk('i', 'in')); e.firstChild.append('т'); e.className = 'box' }", 0),
        ("r.lastChild.remove()", 0),
        // Таблица с неявной областью `@scope`, `media` и новым текстом — только в своей тени.
        ("{ const t = mk('style'); t.append('@scope { i { padding-top: 2px } } b { height: 19px }'); r.prepend(t) }", 0),
        ("r.firstChild.append('.box { width: 66px }')", 0),
        ("r.firstChild.media = 'print'", 0),
        ("r.firstChild.remove()", 0),
        // Всё содержимое корня: текст, элемент, снова текст.
        ("r2.replaceChildren('т')", 0),
        ("{ const e = mk('b'); e.append('x'); r2.replaceChildren(e) }", 0),
        ("r2.firstChild.append(mk('i'))", 0),
        ("r2.replaceChildren('т')", 0),
        // Вместе с полной пересборкой (назначение слотам) и с точечной сменой `:target`.
        ("s1.slot = 'n'; r.prepend(mk('i', 'in'))", 1),
        ("r.firstChild.remove(); s1.slot = ''", 1),
        ("r.append(mk('i', 'in')); location.hash = '#w2'", 0),
        ("r.lastChild.remove()", 0),
    ];
    check_fresh(&html, &setup, &steps);
}

/// Текст и комментарий прямо в корне: стилей не сбрасывают и при `:empty` в таблицах, раскладку —
/// да; элемент сбрасывает только соседей, к которым применялись структурные селекторы.
#[test]
fn text_in_shadow_root_does_not_restyle() {
    use untra_dom::style_invalidation_count_for_testing as invalidations;
    let html = "<!DOCTYPE html><style>body { margin: 0; line-height: 20px } p { margin: 0 } #o:empty { padding-top: 1px } #o:empty + p { padding-left: 2px }</style>        <div id=o></div><p id=end>e</p>";
    let steps = [
        ("q.append('т')", 0),
        ("q.append(document.createComment('к'))", 0),
        ("q.lastChild.remove()", 0),
        ("q.replaceChildren('т', document.createElement('br'), 'т')", 0),
        ("q.lastChild.remove()", 0),
        ("q.firstChild.remove()", 0),
    ];
    let setup = "window.q = o.attachShadow({ mode: 'open' })";
    check_fresh(html, setup, &steps);
    let mut p = load_page(html);
    ev(&mut p, &format!("{setup}; end.offsetTop"));
    let mut read = |step: &str| {
        let (b, i) = (rebuilds(), invalidations());
        let top = ev(&mut p, &format!("{step}; end.offsetTop"));
        assert_eq!((rebuilds() - b, invalidations() - i), (0, 0), "{step}");
        top.parse::<i32>().expect("offsetTop")
    };
    let tops = [read("q.append('т')"), read("q.append(document.createComment('к'))"), read("q.firstChild.remove()")];
    assert_eq!(tops, [21, 21, 1]);
    // Элемент: `:empty` хозяина и его соседей от детей корня не зависит.
    read("q.append(document.createElement('br'))");
    read("q.lastChild.remove()");
}

/// Слот вне плоского дерева (светлый ребёнок хозяина без слотов) забирает и возвращает
/// назначенных: в снятом или вставленном в корень — полная пересборка.
#[test]
fn slot_outside_flat_tree_matches_fresh_page() {
    let steps = [
        ("{ const e = mk('div'); r.prepend(e); root(e, '<u>3</u>'); e.append(mk('p')) }", 1),
        ("{ const e = mk('div'), x = mk('div'); root(x, '<u>4</u>'); x.append(mk('slot')); e.append(x); r.prepend(e) }", 1),
        ("r.firstChild.remove()", 1),
        ("s1.append(mk('b'))", 0),
    ];
    check_fresh(SHADOWS, SHADOWS_SETUP, &steps);
}

/// Вставка в корень соседей светлых детей хозяина не задевает: сброшено и пересчитано элементов — столько же при любом их
/// числе, хотя к ним применялись `:nth-child` и `+`.
#[test]
fn shadow_root_insertion_does_not_touch_light_children() {
    use untra_dom::{style_invalidation_count_for_testing as invalidations, style_recalc_count_for_testing as recalcs};
    let run = |n: usize| {
        let html = format!(
            "<!DOCTYPE html><style>b, i {{ display: block }} #o > b:nth-child(2n) {{ height: 5px }} #o > b:first-child {{ width: 6px }}              b + b {{ margin-top: 2px }}</style><div id=o>{}</div><p id=end>e</p>",
            "<b>b</b>".repeat(n)
        );
        let setup = "window.q = o.attachShadow({ mode: 'open' }); q.innerHTML = '<style>i:first-child { height: 4px } i:nth-child(2n) { width: 7px }             i + i { margin-top: 3px }</style><i></i><div><slot></slot></div>'";
        let steps = [
            ("q.prepend(document.createElement('i'))", 0),
            ("q.append(document.createElement('i'), document.createElement('i'))", 0),
            ("q.firstChild.remove()", 0),
            ("q.lastChild.remove()", 0),
        ];
        check_fresh(&html, setup, &steps);
        on_thread(|| {
            let mut p = load_page(&html);
            ev(&mut p, &format!("{setup}; end.offsetTop"));
            let count = |(step, _): &(&str, u64)| {
                let before = (invalidations(), recalcs());
                ev(&mut p, &format!("{step}; end.offsetTop"));
                (invalidations() - before.0, recalcs() - before.1)
            };
            steps.iter().map(count).collect::<Vec<(u64, u64)>>()
        })
    };
    let (few, many) = (run(3), run(40));
    assert_eq!(few, many);
}

/// `<link>` прямо в корне: загруженная таблица действует только в своей тени, в том числе на
/// вставленное после неё, и пропадает вместе с узлом; итог — как при полной пересборке.
#[test]
fn link_in_shadow_root_keeps_tree_scope() {
    on_thread(|| {
        let mut p = load_page("<!DOCTYPE html><style>i { display: block }</style><i id=out class=x>a</i><div id=o></div>");
        let setup = "window.q = o.attachShadow({ mode: 'open' }); q.innerHTML = '<style>i { display: block }</style><i class=x>b</i><i>c</i>'; 0";
        assert_eq!(ev(&mut p, setup), "0");
        geometry_snapshot(&mut p);
        let link = "{ const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'data:text/css,.x{height:41px}'; q.prepend(l) }";
        let add = "{ const e = document.createElement('i'); e.className = 'x'; q.append(e) }";
        for (step, want, full) in [(link, "41,false", 0), (add, "41,41,false", 0), ("q.querySelector('link').remove()", "", 0)] {
            let before = rebuilds();
            assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
            idle(&mut p);
            let inc = geometry_snapshot(&mut p);
            assert_eq!(rebuilds() - before, full, "{step}");
            let seen = ev(&mut p, "[...[...q.querySelectorAll('.x')].map(e => e.offsetHeight), out.offsetHeight === 41].join()");
            if want.is_empty() {
                assert!(!seen.contains("41") && seen.ends_with("false"), "{step}: {seen}");
            } else {
                assert_eq!(seen, want, "{step}");
            }
            ev(&mut p, FULL);
            let full = geometry_snapshot(&mut p);
            assert!(inc == full, "{step}: {}", first_difference(&inc, &full));
        }
    });
}

/// Кадр прямо в корне и `@container` от хозяина: точечная правка соседей меняет размер вида кадра
/// (`innerWidth`) и ответ запроса контейнера, как полная пересборка.
#[test]
fn shadow_root_children_resize_frames_and_containers() {
    let html = "<!DOCTYPE html><style>body { margin: 0 }</style><div id=o></div><p id=end></p>";
    let setup = "window.q = o.attachShadow({ mode: 'open' }); q.innerHTML = '<style>:host { display: flex; width: 400px; container-type: inline-size } \
        i { flex: 1; min-width: 0; height: 5px } iframe { border: 0; flex: 1; min-width: 0; height: 50px } \
        @container (min-width: 300px) { i { height: 9px } } @container (max-width: 299px) { iframe { height: 20px } }</style><iframe></iframe>'; \
        window.add = t => q.append(document.createElement(t))";
    let steps = [
        ("add('i')", 0),
        ("add('i'); q.append(document.createComment('к'))", 0),
        ("o.style.width = '200px'; add('i')", 0),
        ("q.lastChild.remove(); q.lastChild.remove()", 0),
        ("o.style.width = '400px'", 0),
        ("q.querySelector('i').remove()", 0),
    ];
    check_fresh(html, setup, &steps);
    on_thread(|| {
        let mut p = load_page(html);
        ev(&mut p, &format!("{setup}; end.offsetTop"));
        let read = "[...q.querySelectorAll('iframe, i')].map(e => [e.contentWindow?.innerWidth, getComputedStyle(e).height, e.offsetWidth].join(' ')).join()";
        let mut seen = Vec::new();
        for step in steps.iter().map(|s| s.0).chain(["add('iframe')", "q.lastChild.remove()"]) {
            let inc = ev(&mut p, &format!("{step}; {read}"));
            ev(&mut p, FULL);
            assert_eq!(inc, ev(&mut p, read), "{step}");
            seen.push(inc);
        }
        assert_eq!(seen[0], "200 50px 200, 9px 200");
        assert_eq!(seen[2], "50 20px 50, 5px 50, 5px 50, 5px 50");
    });
}

/// Смена назначения слотам в одной пачке с вставкой: светлые соседи, до которых достают `[slot=n] +` и
/// `.k +`, не устаревают, и когда сам элемент переехал в другой слот или выпал из плоского дерева.
#[test]
fn slot_change_with_insertion_restyles_light_siblings() {
    let html = "<!DOCTYPE html><style>span { display: block; height: 5px } [slot=n] + span { padding-right: 4px } \
        .k + span { margin-left: 3px } [slot=n] ~ b { padding-left: 2px }</style><div id=h><span id=s1></span><span id=s2></span><b id=s3></b></div>";
    let root = "window.r = h.attachShadow({ mode: 'open' }); r.innerHTML = '<slot></slot><div><slot name=n></slot></div>'";
    let changes = [
        ("", "s1.slot = 'n'"),
        ("", "s1.slot = 'n'; s1.className = 'k'"),
        ("", "s1.className = 'k'; s1.slot = 'n'"),
        ("s1.slot = 'n'", "s1.slot = ''"),
        ("s1.slot = 'n'", "s1.removeAttribute('slot')"),
        // Уход в неназначенные и возврат.
        ("s1.slot = 'n'", "s1.slot = 'нет'"),
        ("", "s1.slot = 'нет'; s1.className = 'k'"),
        ("s1.className = 'k'", "s1.className = ''; s1.slot = 'нет'"),
        ("s1.slot = 'нет'", "s1.slot = 'n'"),
        ("s1.slot = 'нет'", "s1.slot = ''; s1.className = 'k'"),
        // Имя самого слота.
        ("s1.slot = 'n'", "r.querySelector('[name]').name = 'm'; s1.className = 'k'"),
        ("s1.slot = 'm'", "r.querySelector('[name]').name = 'm'; s1.className = 'k'"),
    ];
    let mut wrong = Vec::new();
    for insertion in ["r.append(document.createElement('i'))", "document.body.append(document.createElement('i'))"] {
        for (before, change) in changes {
            for step in [format!("{change}; {insertion}"), format!("{insertion}; {change}")] {
                wrong.extend(fresh_mismatch(html, &format!("{root}; {before}"), &[(&step, 1)]).map(|w| format!("после «{before}»: {w}")));
            }
        }
    }
    assert!(wrong.is_empty(), "{}: {}", wrong.len(), wrong.join("\n"));
}

/// Элемент перенесён в одной пачке со сменой класса (собран заново, запись о классе не нужна):
/// соседей прежнего и нового места сбрасывает сама смена детей.
#[test]
fn moved_element_with_new_class_restyles_siblings() {
    let rules = "i { display: block; height: 3px } .k + i { width: 21px } .k ~ i { margin-left: 2px } i:nth-child(2 of .k) { height: 7px } \
        div:has(> .k) { padding-top: 4px } div:has(> .k + i) { padding-left: 5px } div:empty + div { margin-top: 6px }";
    let html = format!("<!DOCTYPE html><style>{rules}</style><div id=o></div><div id=l><i></i><i></i><i></i></div><div id=e></div><div></div>");
    let setup = format!(
        "window.q = o.attachShadow({{ mode: 'open' }}); q.innerHTML = '<style>{rules} :host(:has(> .k)) {{ margin-top: 1px }}</style>\
         <i></i><i></i><i></i><i></i><div></div><div></div>'; window.at = (x, n) => x.querySelectorAll('i')[n]"
    );
    let steps = [
        // На прежнее место, к другому соседу, наружу и обратно.
        ("{ const x = at(q, 1), n = x.nextSibling; x.className = 'k'; x.remove(); q.insertBefore(x, n) }", 0),
        ("{ const x = at(q, 1); x.className = ''; q.insertBefore(x, at(q, 3)) }", 0),
        ("{ const x = at(q, 0); x.className = 'k'; q.append(x) }", 0),
        ("{ const x = q.lastChild; x.className = ''; l.prepend(x); at(l, 1).className = 'k' }", 0),
        ("{ const x = at(l, 1); x.className = 'k'; q.prepend(x) }", 0),
        ("{ const x = at(l, 0); x.className = 'k'; q.querySelector('div').append(x) }", 0),
        ("{ const x = q.querySelector('div'); x.replaceChildren(); x.className = 'k'; q.insertBefore(x, at(q, 1)) }", 0),
        ("{ const x = at(q, 0); x.className = ''; x.remove() }", 0),
    ];
    check_fresh(&html, &setup, &steps);
}

/// Прочие селекторы и состояния, которые читает ребёнок корня: `i + slot::slotted()`, `::part`,
/// `:host-context`, `:target`, анимации. Счётчики — `partial_layout`: здесь у текста нет ширины.
#[test]
fn shadow_root_children_selectors_and_state_match_fresh_page() {
    let page = |css: &str, light: &str| format!("<!DOCTYPE html><style>body {{ line-height: 20px }} {css}</style><div id=o>{light}</div><p id=end>e</p>");
    let root = |s: &str| format!("window.mk = (t, c) => {{ const e = document.createElement(t); if (c) e.className = c; return e; }}; window.q = o.attachShadow({{ mode: 'open' }}); q.innerHTML = '{s}'");
    // Назначенный зависит от соседа своего слота.
    check_fresh(
        &page("", "<b>x</b><b>y</b>"),
        &root("<style>i, b { display: block } i + slot::slotted(b) { margin-left: 5px } i ~ slot::slotted(b:first-child) { width: 60px }</style><slot></slot>"),
        &[
            ("q.querySelector('slot').before(mk('i'))", 0),
            ("q.querySelector('slot').before(mk('u'))", 0),
            ("q.querySelector('u').remove()", 0),
            ("q.querySelector('i').remove()", 0),
        ],
    );
    check_fresh(
        &page("#o::part(a) { display: block; width: 44px } #o::part(a):first-of-type { height: 9px } #o.on::part(a) { margin-left: 4px }", ""),
        &root("<style>:host-context(.dark) i { padding-left: 6px } :host-context(.dark) i + i { padding-top: 2px }</style><i part=a></i>"),
        &[
            ("{ const e = mk('i'); e.setAttribute('part', 'a'); q.querySelector('i').before(e) }", 0),
            ("o.className = 'on'; q.append(mk('i'))", 0),
            ("document.body.className = 'dark'; q.append(mk('i'))", 0),
            ("q.lastChild.remove(); document.body.className = ''", 0),
            ("q.querySelector('i').remove()", 0),
        ],
    );
    // Цель уходит из документа в корень и снимается из него.
    check_fresh(
        &page(":target { width: 70px } :target + p { margin-left: 8px }", "").replace("<p id=end>", "<i id=t></i><p id=end>"),
        &(root("<style>:target { width: 80px } i { display: block; height: 3px } :target + i { height: 6px }</style><i></i>") + "; location.hash = '#t'"),
        &[("q.prepend(t)", 0), ("q.append(mk('i'))", 0), ("q.querySelector('#t').remove()", 0)],
    );
    // Кадры ключевые одинаковы: значение от времени не зависит.
    check_fresh(
        &page("", ""),
        &root("<style>@keyframes a { from, to { width: 90px } } i { display: block; height: 3px } .a { animation: a 100s infinite } .a + i { height: 8px }</style><i></i>"),
        &[
            ("q.append(mk('i', 'a'), mk('i'))", 0),
            ("window.x = q.querySelector('.a'); x.remove()", 0),
            ("q.append(x)", 0),
            ("x.remove(); q.append(mk('i', 'a'))", 0),
        ],
    );
}

/// Случайные вставки и удаления в трёх корнях (со слотами, вложенный, без слотов): после каждого
/// шага стили и геометрия — как при полной пересборке на каждом шаге; полная пересборка — только
/// на шагах, где в поддереве есть слот, у светлого ребёнка сменился `slot` или правился
/// неназначенный. Серию целиком задаёт зерно.
#[test]
fn random_shadow_root_edits_match_full_rebuild() {
    let below = |x: &mut u64, n: usize| {
        *x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((*x >> 33) as usize) % n
    };
    let setup = format!(
        "{SHADOWS_SETUP}; const css = 'i {{ display: block; height: 3px }} .in:first-child {{ width: 11px }} .in:nth-child(2n) {{ width: 12px }}          .in + * {{ padding-left: 7px }} .k ~ div {{ margin-top: 8px }} div:nth-last-child(2) {{ letter-spacing: 1px }}          :host(:has(.k)) {{ margin-top: 3px }} :host(:has(> .in + .k)) {{ padding-right: 5px }} div:has(+ .k) {{ padding-top: 6px }}';          for (const x of [r, n, r2]) x.querySelector('style').append(css);          document.querySelector('style').append('#h > span:first-child {{ margin-left: 1px }} #h > span + span {{ margin-left: 2px }} div:has(#h2) {{ padding-left: 9px }}');          window.slotted = e => e.isConnected && e.nodeType === 1 && (e.localName === 'slot' || e.querySelector('slot')) ? 1 : 0;          window.make = k => {{ if (k === 0) return document.createTextNode('т'); if (k === 1) return document.createComment('к');              if (k === 2) {{ const s = mk('style'); s.append('.in {{ margin-left: 4px }} :host {{ line-height: 23px }} ::slotted(span) {{ width: 33px }} @scope {{ i {{ padding-top: 2px }} }}'); return s; }}              if (k === 3) {{ const e = mk('div', 'box'); e.append(mk('i', 'k'), mk('i', 'in')); return e; }}              if (k === 4) {{ const e = mk('div'); e.append(mk('p')); e.firstChild.append(mk('slot')); return e; }}              if (k === 11) {{ const e = mk('meta', 'in'); e.name = 'x'; return e; }}              return mk(k % 2 ? 'i' : 'div', k < 8 ? 'in' : 'k'); }};          window.ins = (x, at, k) => {{ const e = make(k); x.insertBefore(e, x.childNodes[at % (x.childNodes.length + 1)] ?? null); return slotted(e); }};          document.querySelector('style').append('[slot=n] + span {{ padding-right: 4px }} .k + span {{ margin-top: 3px }} #h > .k ~ span {{ letter-spacing: 4px }}'); \
         window.flat = e => {{ for (;;) {{ if (e === document.documentElement) return true; const p = e.parentNode; if (!p) return false; \
             if (p.shadowRoot) {{ e = e.assignedSlot; if (!e) return false; }} else if (p instanceof ShadowRoot) e = p.host; \
             else if (p.localName === 'slot' && p.assignedNodes().length) return false; else e = p; }} }}; \
         window.put = (e, v) => {{ if (e.getAttribute('slot') === v) return 0; e.slot = v; return 1; }}; \
         window.cls = (e, v) => {{ if (e.className === v) return 0; e.className = v; return flat(e) ? 0 : 1; }}; \
         window.del = (x, at) => {{ const e = x.childNodes[at % (x.childNodes.length || 1)]; if (!e || e.localName === 'style') return 0; const s = slotted(e); e.remove(); return s; }}"
    );
    let series = |steps: &[String], full: bool| {
        on_thread(|| {
            let mut p = load_page(SHADOWS);
            assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0");
            geometry_snapshot(&mut p);
            let run = |step: &String| {
                let before = rebuilds();
                let slots = ev(&mut p, step);
                if full {
                    ev(&mut p, FULL);
                }
                let out = geometry_snapshot(&mut p);
                (out, slots, rebuilds() - before)
            };
            steps.iter().map(run).collect::<Vec<_>>()
        })
    };
    let (mut point, mut rebuilt) = (0, 0);
    for seed in 0..24u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5DEE_CE66;
        let steps: Vec<String> = (0..14)
            .map(|_| {
                let ops: Vec<String> = (0..1 + below(&mut x, 3))
                    .map(|_| {
                        let root = ["r", "r", "n", "r2"][below(&mut x, 4)];
                        let light = ["s1", "s2"][below(&mut x, 2)];
                        match below(&mut x, 6) {
                            0 | 1 => format!("del({root}, {})", below(&mut x, 12)),
                            2 if below(&mut x, 2) == 0 => format!("put({light}, '{}')", ["", "n", "zz"][below(&mut x, 3)]),
                            2 => format!("cls({light}, '{}')", ["s", "k", "k s"][below(&mut x, 3)]),
                            _ => format!("ins({root}, {}, {})", below(&mut x, 12), below(&mut x, 12)),
                        }
                    })
                    .collect();
                format!("String({})", ops.join(" + "))
            })
            .collect();
        for (k, (inc, full)) in series(&steps, false).iter().zip(&series(&steps, true)).enumerate() {
            assert!(inc.0 == full.0, "зерно {seed}, шаг {k}, {}: {}", steps[k], first_difference(&inc.0, &full.0));
            let slots: u64 = inc.1.parse().expect("число поддеревьев со слотом");
            assert_eq!(inc.2, slots.min(1), "зерно {seed}, шаг {k}, {}: полных пересборок", steps[k]);
            assert_eq!(full.2, 1, "зерно {seed}, шаг {k}: сверка без полной пересборки");
            if slots == 0 {
                point += 1;
            } else {
                rebuilt += 1;
            }
        }
    }
    assert!(point > 100 && rebuilt > 20, "точечных {point}, полных {rebuilt}");
}

// --- `<meta>`: на стили действуют только `http-equiv` и имена из Blink
// `HTMLMetaElement::ProcessContent`; прочие вставляются и снимаются как обычные элементы.

/// Дети `head` видимы: соседи `<meta>` меняют стиль и место.
const METAS: &str = "<!DOCTYPE html><html><head><title>t</title><style>body { margin: 0 } head, meta, title, link, b { display: block } \
    title { height: 3px; overflow: hidden } meta { height: 2px } b { height: 4px } div:empty { height: 6px } \
    head > :last-child { margin-left: 3px } head > :nth-child(2n) { width: 40px } head > :nth-last-child(3) { letter-spacing: 1px } \
    head:has(meta[name=x]) { padding-left: 5px } div:has(> meta) { padding-top: 1px } meta + link { margin-top: 4px } \
    meta ~ link { padding-left: 2px } meta + b { margin-top: 7px } meta ~ b { padding-left: 8px } meta:first-child { height: 9px } \
    div > :only-child { width: 12px } div > :nth-child(2n+1) { padding-right: 3px } link:has(+ meta) { line-height: 17px } \
    b:has(+ meta) { line-height: 19px }</style><link id=l></head>\
    <body><div id=e></div><div id=d><b id=b1>1</b><b id=b2>2</b></div><div id=o></div></body></html>";
const METAS_SETUP: &str = "window.mm = (a = {}) => { const e = document.createElement('meta'); for (const k in a) e.setAttribute(k, a[k]); return e; }; \
    window.box = (...c) => { const e = document.createElement('div'); e.append(...c); return e; }; window.hd = document.head";

#[test]
fn incremental_plain_meta_matches_fresh_page() {
    let steps = [
        ("hd.append(mm({ name: 'x', content: 'y' }))", 0),
        ("hd.lastChild.remove()", 0),
        ("l.before(mm({ name: 'x' }))", 0),
        ("l.before(mm({ property: 'og:title', content: 'z' }), mm())", 0),
        ("l.previousSibling.remove()", 0),
        ("hd.querySelector('meta[name=x]').remove()", 0),
        ("hd.querySelector('meta[property]').remove()", 0),
        ("l.after(mm({ name: '' }), mm({ name: 'description' }))", 0),
        ("l.nextSibling.remove()", 0),
        ("hd.append(hd.querySelector('[name=description]'), l)", 0),
        // В теле: `:empty`, `:only-child`, `:nth-child`, соседи.
        ("e.append(mm({ name: 'x' }))", 0),
        ("e.firstChild.remove()", 0),
        ("d.prepend(mm({ itemprop: 'p' }))", 0),
        ("b2.before(mm({ charset: 'utf-8' }))", 0),
        ("b1.after(d.firstChild)", 0),
        ("d.querySelector('meta').remove()", 0),
        ("d.querySelector('meta').remove()", 0),
        // Внутри вставленного и снятого поддерева.
        ("o.append(box(mm({ name: 'x' }), document.createElement('b')))", 0),
        ("o.firstChild.append(mm({ name: 'generator' }))", 0),
        ("e.append(o.firstChild)", 0),
        ("e.firstChild.remove()", 0),
        // Разбором разметки и фрагментом; обычный рядом с действующим.
        ("e.innerHTML = '<meta name=x content=1><b>1</b><meta property=p>'", 0),
        ("e.innerHTML = ''", 0),
        ("{ const f = document.createDocumentFragment(); f.append(mm({ name: 'x' }), mm({ name: 'y' })); l.before(f) }", 0),
        ("l.previousSibling.replaceWith(mm({ name: 'application-title', content: 't' }))", 0),
        ("l.previousSibling.remove(); l.previousSibling.remove()", 0),
        // Имя и содержимое вставленного в той же пачке; имя сняли до чтения стилей.
        ("{ const m = mm(); hd.append(m); m.name = 'x'; m.content = 'c'; m.content = 'c2' }", 0),
        ("hd.lastChild.remove()", 0),
        ("{ const m = mm({ name: 'viewport' }); hd.append(m); m.name = 'x' }", 0),
        ("{ const m = mm({ name: 'color-scheme', content: 'dark' }); hd.append(m); m.remove() }", 0),
    ];
    check_fresh(METAS, METAS_SETUP, &steps);
}

/// Каждое имя списка и `http-equiv`: вставка и удаление, в том числе внутри поддерева.
#[test]
fn influential_meta_rebuilds_styles() {
    let names = [
        "viewport", "color-scheme", "supports-reduced-motion", "text-scale", "handheldfriendly", "mobileoptimized", "theme-color",
        "referrer", "responsive-embedded-sizing", "Color-Scheme", "VIEWPORT",
    ];
    let mut kinds: Vec<String> = names.iter().map(|n| format!("name: '{n}'")).collect();
    kinds.extend(["'http-equiv': 'x-any'", "'http-equiv': ''", "name: 'x', 'http-equiv': 'content-language', content: 'de'"].map(String::from));
    for kind in &kinds {
        let (head, inner) = (format!("hd.append(mm({{ {kind} }}))"), format!("o.append(box(mm({{ {kind} }})))"));
        let steps = [
            (head.as_str(), 1),
            ("hd.lastChild.remove()", 1),
            (inner.as_str(), 1),
            ("b1.append(o.firstChild)", 1),
            ("b1.lastChild.remove()", 1),
            ("hd.append(mm({ name: 'x' }))", 0),
        ];
        check_fresh(METAS, METAS_SETUP, &steps);
    }
}

/// Признак берётся на момент сборки записи: действовавший до снятия `<meta>` пересобирает стили,
/// как бы его ни переименовали после; правка атрибута стоящего — всегда пересборка.
#[test]
fn meta_attribute_changes_match_fresh_page() {
    let steps = [
        ("hd.append(window.m = mm({ name: 'x', content: 'a' }))", 0),
        ("m.content = 'b'", 1),
        ("m.name = 'viewport'", 1),
        ("m.content = 'width=300'", 1),
        ("m.name = 'x'", 1),
        ("m.name = 'viewport'", 1),
        ("m.remove()", 1),
        ("m.name = 'x'; hd.append(m)", 0),
        ("m.name = 'color-scheme'; m.content = 'dark'", 1),
        ("m.name = 'x'", 1),
        ("m.remove()", 0),
        // Снят действующий, потом переименован в обычный; и наоборот.
        ("m.name = 'viewport'; hd.append(m)", 1),
        ("m.remove(); m.setAttribute('name', 'x')", 1),
        ("hd.append(m)", 0),
        ("m.remove(); m.setAttribute('name', 'viewport')", 0),
        ("hd.append(m)", 1),
        // Перенос с переименованием вне дерева.
        ("m.remove(); m.name = 'x'; d.prepend(m)", 1),
        ("m.remove(); m.name = 'theme-color'; e.append(m)", 1),
        ("m.remove(); m.name = 'x'; e.append(m)", 1),
        // Правка стоящего и снятие в одной пачке.
        ("m.name = 'viewport'; m.remove()", 1),
        ("m.name = 'x'; hd.append(m)", 0),
        ("m.httpEquiv = 'x-any'", 1),
        ("m.removeAttribute('http-equiv')", 1),
        ("m.httpEquiv = 'x-any'; m.remove(); m.removeAttribute('http-equiv')", 1),
        ("hd.append(m)", 0),
        // Правка стоящего при вставке рядом.
        ("m.name = 'y'; hd.append(mm({ name: 'x' }))", 1),
        ("hd.lastChild.remove()", 0),
    ];
    check_fresh(METAS, METAS_SETUP, &steps);
}

/// Случайные вставки, снятия, переносы и правки атрибутов `<meta>` в `head` и в теле: стили — как
/// при полной пересборке каждого шага; пересборка — ровно когда менялся атрибут стоящего с начала
/// шага, снят или перенесён действовавший, вставлен действующий.
#[test]
fn random_meta_edits_match_full_rebuild() {
    let below = |x: &mut u64, n: usize| {
        *x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((*x >> 33) as usize) % n
    };
    let setup = format!(
        "{METAS_SETUP}; window.still = document.querySelector('meta'); window.acts = m => m.hasAttribute('http-equiv') || m.name === 'viewport' || m.name === 'color-scheme'; \
         window.metas = e => e.localName === 'meta' ? [e] : e.querySelectorAll ? [...e.querySelectorAll('meta')] : []; \
         window.begin = () => {{ window.was = new Map(metas(document).map(m => [m, acts(m)])); window.moved = new Set(); window.full = 0; }}; \
         window.places = () => [hd, d, e, o, ...o.querySelectorAll('div')]; window.pool = [mm({{ name: 'x' }}), mm({{ name: 'viewport' }})]; \
         window.kinds = [{{ name: 'x' }}, {{ name: 'y', content: '1' }}, {{}}, {{ property: 'p' }}, {{ name: 'viewport' }}, {{ name: 'color-scheme' }}, {{ 'http-equiv': 'q' }}]; \
         window.put = (x, p, at) => {{ if (x.contains(p)) return; metas(x).forEach(m => moved.add(m)); p.insertBefore(x, p.childNodes[at % (p.childNodes.length + 1)] ?? null); }}; \
         window.pick = (l, n) => l[n % l.length]; \
         window.ins = (k, p, at) => put(k < 7 ? mm(kinds[k]) : k < 9 ? box(mm(kinds[at % 7]), 'т') : k < 11 ? pick(pool, at) : document.createElement('b'), pick(places(), p), at); \
         window.del = (p, at) => {{ const e = pick(places(), p).childNodes, x = e[at % (e.length || 1)]; \
             if (!x || x.id || x === still || ['style', 'title'].includes(x.localName)) return; metas(x).forEach(m => {{ moved.add(m); if (m === x) pool.push(m); }}); x.remove(); }}; \
         window.mov = (n, p, at) => {{ const l = metas(document).filter(m => m !== still); if (l.length) put(pick(l, n), pick(places(), p), at); }}; \
         window.ren = (n, k) => {{ const l = [...metas(document).filter(m => m !== still), ...pool], m = pick(l, n), v = ['x', 'y', 'viewport', 'color-scheme'][k]; \
             if (m.getAttribute('name') === v) return; if (m.isConnected && was.has(m)) full = 1; m.name = v; }}; \
         window.end = () => {{ for (const m of moved) if (was.get(m) || (m.isConnected && acts(m))) full = 1; return full; }}"
    );
    // Сверка правит `<meta>`, который шаги не трогают: правка вставленного в той же пачке стили не сбрасывает.
    let reset = FULL.replace("document.querySelector('meta')", "still");
    assert_ne!(reset, FULL);
    let series = |steps: &[String], full: bool| {
        on_thread(|| {
            let mut p = load_page(METAS);
            assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0");
            geometry_snapshot(&mut p);
            let run = |step: &String| {
                let before = rebuilds();
                let want = ev(&mut p, step);
                if full {
                    ev(&mut p, &reset);
                }
                let out = geometry_snapshot(&mut p);
                (out, want, rebuilds() - before)
            };
            steps.iter().map(run).collect::<Vec<_>>()
        })
    };
    let (mut point, mut rebuilt) = (0, 0);
    for seed in 0..24u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x3C6E_F372;
        let steps: Vec<String> = (0..14)
            .map(|_| {
                let ops: Vec<String> = (0..1 + below(&mut x, 3))
                    .map(|_| match below(&mut x, 8) {
                        0..=2 => format!("ins({}, {}, {})", below(&mut x, 13), below(&mut x, 6), below(&mut x, 12)),
                        3 | 4 => format!("del({}, {})", below(&mut x, 6), below(&mut x, 12)),
                        5 | 6 => format!("mov({}, {}, {})", below(&mut x, 12), below(&mut x, 6), below(&mut x, 12)),
                        _ => format!("ren({}, {})", below(&mut x, 12), below(&mut x, 4)),
                    })
                    .collect();
                format!("begin(); {}; String(end())", ops.join("; "))
            })
            .collect();
        for (k, (inc, full)) in series(&steps, false).iter().zip(&series(&steps, true)).enumerate() {
            assert!(inc.0 == full.0, "зерно {seed}, шаг {k}, {}: {}", steps[k], first_difference(&inc.0, &full.0));
            assert_eq!(inc.2.to_string(), inc.1, "зерно {seed}, шаг {k}, {}: полных пересборок", steps[k]);
            assert_eq!(full.2, 1, "зерно {seed}, шаг {k}: сверка без полной пересборки");
            if inc.2 == 0 {
                point += 1;
            } else {
                rebuilt += 1;
            }
        }
    }
    assert!(point > 100 && rebuilt > 60, "точечных {point}, полных {rebuilt}");
}

/// Снимок документа, теней и кадров: к [`geometry_snapshot`] — `::before` и элементы кадров.
fn wide_snapshot(p: &mut Page) -> String {
    let out = ev(p, "(() => { const all = r => [...r.querySelectorAll('*')].flatMap(e => e.shadowRoot ? [e, ...all(e.shadowRoot)] : [e]); \
        const docs = [document, ...[...document.querySelectorAll('iframe')].map(f => f.contentDocument)]; \
        const names = ['display', 'width', 'height', 'margin-top', 'margin-left', 'padding-top', 'padding-left', 'padding-right', 'line-height', 'letter-spacing']; \
        return docs.flatMap((d, i) => all(d).map(e => { const r = e.getBoundingClientRect(), w = d.defaultView, cs = w.getComputedStyle(e), b = w.getComputedStyle(e, '::before'); \
            return [i + e.tagName + '#' + e.id, 'box:' + [r.x, r.y, r.width, r.height], ...names.map(n => n + ':' + cs.getPropertyValue(n).replaceAll(' ', '')), \
                'before:' + [b.content, b.display, b.width, b.height, b.marginTop].join().replaceAll(' ', '')].join(' '); })).join('\\n'); })()");
    format!("{}\n{out}", geometry_snapshot(p))
}

/// [`check_fresh`] по [`wide_snapshot`]; `FULL` свежей страницы — до первого чтения стилей.
fn check_fresh_wide(html: &str, setup: &str, steps: &[(&str, u64)]) {
    let mut p = load_page(html);
    assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0");
    wide_snapshot(&mut p);
    for (k, (step, full)) in steps.iter().enumerate() {
        let before = rebuilds();
        assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
        let inc = wide_snapshot(&mut p);
        let seen = rebuilds() - before;
        let done: Vec<&str> = steps[..=k].iter().map(|(s, _)| *s).collect();
        let src = format!("{setup}; {}; {FULL}; 0", done.join("; "));
        let all = on_thread(|| {
            let mut p = load_page(html);
            assert_eq!(ev(&mut p, &src), "0");
            wide_snapshot(&mut p)
        });
        assert!(inc == all, "{step}: {}", first_difference(&inc, &all));
        assert_eq!(seen, *full, "{step}: полных пересборок");
    }
}

/// Перенос между документом и кадром того же источника: снятие в одном, вставка в другом. Каждый
/// документ пересобирается, только если `<meta>` действовал в нём до снятия или действует теперь.
#[test]
fn meta_moved_between_documents_matches_fresh_page() {
    let setup = format!(
        "{METAS_SETUP}; window.f = document.createElement('iframe'); f.style.cssText = 'width: 200px; height: 90px; border: 0'; document.body.append(f); \
         {{ const w = f.contentDocument; w.open(); w.write('<!DOCTYPE html><html><head><style>' + document.querySelector('style').textContent + \
             '</style><link id=l></head><body><div id=e></div><div id=d><b>1</b><b>2</b></div></body></html>'); w.close(); }} \
         window.fd = f.contentDocument; window.fe = fd.getElementById('e'); window.fb = fd.getElementById('d'); \
         window.m = mm({{ name: 'x' }}); window.v = mm({{ name: 'viewport', content: 'width=300' }})"
    );
    let steps = [
        // Обычный: туда, внутри кадра и обратно; с явным `adoptNode` и без.
        ("hd.append(m)", 0),
        ("fd.head.append(m)", 0),
        ("fe.append(m)", 0),
        ("d.prepend(document.adoptNode(m))", 0),
        ("fb.firstChild.after(m)", 0),
        ("e.append(box(m, document.createElement('b')))", 0),
        ("fe.append(e.firstChild)", 0),
        ("hd.append(m)", 0),
        // Действующий: по пересборке на документ.
        ("hd.append(v)", 1),
        ("fd.head.append(v)", 2),
        ("d.prepend(v)", 2),
        ("fe.append(v)", 2),
        ("v.remove()", 1),
        // Переименован между снятием и вставкой: решает имя в каждом из документов.
        ("hd.append(v)", 1),
        ("v.remove(); v.name = 'x'; fd.head.append(v)", 1),
        ("v.remove(); v.name = 'color-scheme'; hd.append(v)", 1),
        ("v.remove(); v.name = 'y'; fe.append(v)", 1),
        // Оба в одной пачке навстречу.
        ("v.remove(); v.name = 'viewport'; hd.append(v); fd.head.append(m)", 1),
        ("fd.head.append(v); hd.append(m)", 2),
    ];
    check_fresh_wide(METAS, &setup, &steps);
}

/// Показанный `<meta>` с `::before`: его содержимое, коробка и `::before` соседей.
#[test]
fn shown_meta_with_before_matches_fresh_page() {
    let html = METAS.replace(
        "meta { height: 2px }",
        "meta { padding-right: 1px } meta::before { content: 'm'; display: block; width: 14px; height: 5px } \
         meta[content]::before { content: attr(content); height: 8px } meta:first-child::before { margin-top: 2px } \
         meta + b::before { content: 'b'; display: block; height: 3px } b:has(+ meta)::before { content: 'h'; display: block; height: 6px } \
         meta + meta::before { width: 21px }",
    );
    assert_ne!(html, METAS);
    let steps = [
        ("d.prepend(mm({ name: 'x' }))", 0),
        ("b1.after(mm({ name: 'x', content: 'ab' }))", 0),
        ("b1.after(mm())", 0),
        ("b1.nextSibling.remove()", 0),
        ("d.append(d.firstChild)", 0),
        ("b2.before(mm({ property: 'p' }), mm({ content: 'c' }))", 0),
        ("b2.previousSibling.remove()", 0),
        ("e.append(mm({ name: 'x', content: 'в' }))", 0),
        ("e.firstChild.remove()", 0),
        ("hd.append(mm({ name: 'x', content: 'y' }))", 0),
        ("hd.lastChild.remove()", 0),
        ("o.append(box(mm({ name: 'x' }), document.createElement('b')))", 0),
        ("o.firstChild.remove()", 0),
        // Действующий и правка содержимого стоящего.
        ("b2.after(mm({ name: 'color-scheme', content: 'dark' }))", 1),
        ("b2.nextSibling.content = 'light'", 1),
        ("b2.nextSibling.remove()", 1),
    ];
    check_fresh_wide(&html, METAS_SETUP, &steps);
}

/// `<meta>` в тени. Blink действующим его там не считает (`IsInDocumentTree`), у нас признак от
/// области не зависит: пересборка лишняя, но стили те же.
#[test]
fn meta_in_shadow_matches_fresh_page() {
    let setup = format!(
        "{METAS_SETUP}; window.r = o.attachShadow({{ mode: 'open' }}); r.innerHTML = '<style>b, meta {{ display: block }} meta {{ height: 2px }} b {{ height: 4px }} \
             meta + b {{ margin-top: 7px }} meta ~ b {{ padding-left: 8px }} b:has(+ meta) {{ line-height: 19px }} div:empty {{ height: 6px }} \
             :nth-child(2n) {{ width: 40px }} :last-child {{ margin-left: 3px }} :host(:has(meta[name=x])) {{ padding-left: 5px }} \
             meta::before {{ content: \"m\"; display: block; height: 1px }}</style><b>1</b><div></div><b>2</b>'; \
         window.q = r.querySelector('div'); window.v = mm({{ name: 'viewport' }}); window.m = mm({{ name: 'x' }})"
    );
    let steps = [
        ("r.append(m)", 0),
        ("q.before(m)", 0),
        ("q.append(m)", 0),
        ("m.remove()", 0),
        ("r.append(v)", 1),
        ("q.before(v)", 1),
        ("q.append(v, m)", 1),
        ("v.remove()", 1),
        ("q.append(box(v))", 1),
        ("q.lastChild.remove()", 1),
        ("r.append(mm({ 'http-equiv': 'x-any' }))", 1),
        ("r.lastChild.remove()", 1),
        // Между тенью и документом, с переименованием вне дерева.
        ("hd.append(v)", 1),
        ("q.after(v)", 1),
        ("v.remove(); v.name = 'y'; d.prepend(v)", 1),
        ("q.after(v)", 0),
        ("v.name = 'viewport'", 1),
        ("v.remove(); v.name = 'x'", 1),
        ("r.append(v)", 0),
    ];
    check_fresh_wide(METAS, &setup, &steps);
}

/// `:has()` в документе и в тени.
#[test]
fn incremental_has_with_shadow_matches_fresh_page() {
    let html = SHADOWS.replace("div:empty", "#a:has(.k) { width: 70px } div:has(> #a .k) { height: 80px } div:empty");
    let setup = format!(
        "{SHADOWS_SETUP}; r.querySelector('style').append('.box:has(.k) {{ width: 60px }} :host(:has(.k)) {{ margin-top: 3px }}')"
    );
    let steps = [
        ("a.append(mk('b', 'k'))", 0),
        ("a.lastChild.remove()", 0),
        ("r.querySelector('.box').append(mk('i', 'k'))", 0),
        ("s1.append(mk('b', 'k'))", 0),
        ("r.querySelector('.k').remove()", 0),
        ("s1.lastChild.remove()", 0),
    ];
    check_fresh(&html, &setup, &steps);
}

/// Вставки вне `n` хозяев со своими таблицами: без полной пересборки, число пересчитанных стилей
/// от числа хозяев не зависит, итог — как у заново загруженной страницы.
#[test]
fn insertion_outside_hosts_does_not_depend_on_their_number() {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    const PAGE: &str = "<!DOCTYPE html><style>body { margin: 0 } #o > b:nth-child(2n) { height: 5px } b { display: block }</style>\
        <div id=o></div><div id=hs></div><div id=end>e</div>";
    let steps = [
        ("o.append('т')", 0),
        ("o.append(document.createElement('b'))", 0),
        ("o.lastChild.append('т')", 0),
        ("o.prepend(document.createElement('b'))", 0),
        ("o.append(document.createElement('b'), 'т')", 0),
        ("o.firstChild.remove()", 0),
    ];
    let run = |n: usize| {
        let setup = format!(
            "for (let i = 0; i < {n}; i++) {{ const e = document.createElement('div'); hs.append(e); \
             e.attachShadow({{ mode: 'open' }}).innerHTML = `<style>:host {{ height: ${{i + 1}}px }} p {{ margin: 0; width: ${{i + 9}}px }}</style><p>x</p>`; }}"
        );
        let mut p = load_page(PAGE);
        assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0");
        ev(&mut p, "document.body.innerText + end.offsetTop");
        geometry_snapshot(&mut p);
        let counts: Vec<(u64, u64)> = steps
            .iter()
            .map(|(step, _)| {
                let (b, r) = (rebuilds(), recalcs());
                ev(&mut p, &format!("{step}; document.body.innerText + end.offsetTop"));
                (rebuilds() - b, recalcs() - r)
            })
            .collect();
        let inc = geometry_snapshot(&mut p);
        let all = fresh_snapshot(PAGE, &setup, &steps);
        assert!(inc == all, "{n}: {}", first_difference(&inc, &all));
        counts
    };
    let (few, many) = (on_thread(|| run(3)), on_thread(|| run(24)));
    assert!(few.iter().chain(&many).all(|(b, _)| *b == 0), "{few:?} {many:?}");
    assert_eq!(few, many);
}

/// Отсоединённый элемент: апгрейд, `attachShadow`, наполнение тени и `adoptedStyleSheets` стилей
/// документа не трогают (Blink `InActiveDocument`); вставка видит их без полной пересборки.
/// Апгрейд подключённого — точечный `:defined` (Blink `PseudoStateChanged(kPseudoDefined)`).
#[test]
fn detached_upgrade_and_shadow_do_not_restyle() {
    let mut p = load();
    ev(&mut p, "const st = document.createElement('style'); st.textContent = 'x-c { display: block; height: 3px } x-c:defined { height: 8px }'; \
        document.head.append(st); window.c0 = document.createElement('x-c'); document.body.prepend(c0); \
        window.d0 = document.createElement('x-d'); document.body.prepend(document.createElement('p')); b.offsetTop");
    let (r, l, s) = counted2(&mut p, "customElements.define('x-d', class extends HTMLElement { constructor() { super(); \
        const t = this.attachShadow({ mode: 'open' }); t.innerHTML = '<p>x</p>'; const c = new CSSStyleSheet(); \
        c.replaceSync(':host { display: block; height: 23px } p { margin: 0 }'); t.adoptedStyleSheets = [c]; } }); \
        customElements.upgrade(d0); b.offsetWidth; (d0.shadowRoot !== null) + ',' + d0.matches(':defined')");
    assert_eq!((r.as_str(), l, s), ("true,true", 0, 0));
    let (r, _, s) = counted2(&mut p, "document.body.prepend(d0); d0.offsetHeight");
    assert_eq!((r.as_str(), s), ("23", 0));
    let (r, _, s) = counted2(&mut p, "const h0 = c0.offsetHeight; customElements.define('x-c', class extends HTMLElement {}); [h0, c0.offsetHeight].join()");
    assert_eq!((r.as_str(), s), ("3,8", 0));
}

// --- Охват вставки, удаления и смены признаков под `:has()` и структурными селекторами: по
// элементам, к которым такие селекторы применялись (Blink `CheckForSiblingStyleChanges`,
// `InvalidateAncestorsOrSiblingsAffectedByHas`), а не по всему документу или всем детям.

/// Пересчёты стилей на каждом шаге `steps` (после шага — `offsetTop`) на странице с `n`
/// одинаковыми блоками — детьми `body` — и таблицей `css`; полных пересборок нет, итог — как у
/// заново загруженной страницы.
fn step_recalcs(css: &str, n: usize, steps: &[&str]) -> Vec<u64> {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} {css}</style><section id=s><p id=t>t</p><p>u</p></section>{}<p id=end>e</p>",
        "<div class=u><p>x</p><p>y</p></div>".repeat(n)
    );
    on_thread(move || {
        let mut p = load_page(&html);
        geometry_snapshot(&mut p);
        let counts = steps
            .iter()
            .map(|step| {
                let (b, r) = (rebuilds(), recalcs());
                ev(&mut p, &format!("{step}; end.offsetTop"));
                let r = recalcs() - r;
                assert_eq!(rebuilds() - b, 0, "{css}: {step}");
                r
            })
            .collect();
        let all: Vec<(&str, u64)> = steps.iter().map(|s| (*s, 0)).collect();
        let (inc, all) = (geometry_snapshot(&mut p), fresh_snapshot(&html, "0", &all));
        assert!(inc == all, "{css}: {}", first_difference(&inc, &all));
        counts
    })
}

fn assert_recalcs_do_not_grow(css: &str, steps: &[&str]) {
    let (few, many) = (step_recalcs(css, 8, steps), step_recalcs(css, 64, steps));
    assert_eq!(few, many, "{css}");
}

/// Смена класса сразу у всех соседей (Blink `ScheduleSiblingInvalidationsForElement` — один раз на
/// родителя): сбросов — по числу соседей, а не их пар; итог — как у заново загруженной страницы.
#[test]
fn class_on_all_siblings_invalidates_each_once() {
    use untra_dom::style_invalidation_count_for_testing as invalidations;
    let steps = [
        ("for (const b of l.children) b.className = 'x'", 0),
        ("for (const b of [...l.children].reverse()) b.className = 'y'", 0),
        ("for (const b of l.children) b.className = b.previousElementSibling ? 'x y' : ''", 0),
        ("for (const b of l.children) b.className = ''", 0),
    ];
    for css in [".x ~ b { height: 5px }", ".x + b { height: 5px } .y ~ b u { width: 6px }", "b:nth-child(2 of .x) { height: 7px } .y ~ b { width: 8px }"] {
        let counts = |n: usize| -> Vec<u64> {
            let html = format!(
                "<!DOCTYPE html><style>b, u {{ display: block }} {css}</style><div id=l>{}</div><p id=end>e</p>",
                "<b><u>u</u></b>".repeat(n)
            );
            check_fresh(&html, "0", &steps);
            on_thread(|| {
                let mut p = load_page(&html);
                ev(&mut p, "end.offsetTop");
                let count = |(step, _): &(&str, u64)| {
                    let before = invalidations();
                    ev(&mut p, &format!("{step}; end.offsetTop"));
                    invalidations() - before
                };
                steps.iter().map(count).collect()
            })
        };
        let (few, many) = (counts(8), counts(64));
        for (k, (a, b)) in few.iter().zip(&many).enumerate() {
            assert!(*a > 0 && *b <= 4 * 64, "{css}: {}: {a} при 8, {b} при 64", steps[k].0);
        }
    }
}

const APPEND_AND_REMOVE: [&str; 6] = [
    "document.body.append(document.createElement('i'))",
    "document.body.append(document.createElement('div'))",
    "document.body.lastChild.remove()",
    "document.body.lastChild.remove()",
    "s.append(document.createElement('i'))",
    "s.lastChild.remove()",
];

#[test]
fn insertion_under_has_does_not_restyle_document() {
    for css in [
        ".u:has(.zz) { height: 5px }",
        ".u:has(> .zz) p { height: 5px }",
        ".zz:has(p) { height: 5px }",
        "section:has(i) { height: 50px }",
        ".u:not(:has(.zz)) { height: 5px }",
    ] {
        assert_recalcs_do_not_grow(css, &APPEND_AND_REMOVE);
    }
}

#[test]
fn insertion_under_structural_selectors_does_not_restyle_siblings() {
    for css in [
        ".zz:nth-child(2n) { height: 5px }",
        "div:nth-child(2n) { height: 5px }",
        "div:first-child { height: 5px }",
        "p:last-child { height: 5px }",
        ".zz + div { height: 5px }",
        "div + div { height: 5px }",
        "div ~ div p { height: 5px }",
        "i:nth-last-child(1) { height: 5px }",
        "div:nth-child(2n) { height: 5px } .u:has(.zz) { width: 5px }",
        "section:first-child + div { height: 5px }",
        "div:first-child ~ div { height: 5px }",
        "section:not(:last-child) ~ div p { height: 5px }",
        "div + div { height: 5px } section:first-child + div { width: 5px }",
    ] {
        assert_recalcs_do_not_grow(css, &APPEND_AND_REMOVE);
    }
}

#[test]
fn features_inside_has_do_not_restyle_document() {
    let steps = ["t.className = 'zz'", "t.className = ''", "t.setAttribute('k', '1')", "t.removeAttribute('k')", "t.id = 'zi'"];
    for css in [
        ".u:has(.zz) { height: 5px }",
        "section:has(.zz) { height: 50px }",
        "section:has([k]) { height: 50px }",
        "section:has(#zi) p { height: 5px }",
    ] {
        assert_recalcs_do_not_grow(css, &steps);
    }
}

/// Смена класса под `:nth-*(of S)` и в логических сочетаниях внутри `:has()` — элемент, его
/// соседи и якоря (Blink `MarkInvalidationSetsWithinNthChild`,
/// `AddFeaturesToInvalidationSetsForLogicalCombinationInHas`), а не весь документ.
#[test]
fn class_under_nth_of_and_logical_has_does_not_restyle_document() {
    let steps = ["t.className = 'zz'", "t.nextElementSibling.className = 'zz'", "t.className = ''", "t.nextElementSibling.className = ''"];
    for css in [
        "p:nth-child(1 of .zz) { height: 5px }",
        "#s > :nth-last-child(1 of .zz) { height: 5px } .u { height: 3px }",
        "#s > :nth-child(2 of [class^=z], .zy) { height: 5px }",
        "#s > :nth-child(1 of .zz) + p { height: 5px } :nth-child(1 of .zz) i { height: 4px }",
        "section:has(> :nth-child(2 of .zz)) { height: 50px }",
        "section:has(:is(.zz + p)) { height: 50px }",
        "section:has(:not(.zz ~ p)) { height: 50px }",
        ".u:has(:is(.zz p)) { height: 5px } section:has(:where(.zz > *)) p { height: 7px }",
    ] {
        assert_recalcs_do_not_grow(css, &steps);
    }
    let steps = [
        "t.innerHTML = '<i><b></b></i><i><b></b></i>'",
        "t.firstChild.firstChild.className = 'zz'",
        "t.lastChild.firstChild.className = 'zz'",
        "t.firstChild.firstChild.className = ''",
    ];
    assert_recalcs_do_not_grow("i:nth-child(2 of :has(.zz)) { color: rgb(1, 2, 3) }", &steps);
    check_class_reach(&CLASS_REACH, "");
    // Второе и следующие `:has()` одного якоря — через фильтр поддерева (`fast_reject`): отвергнутый
    // якорь `:nth-*(of S)` не сопоставлял и флагов не оставил.
    check_class_reach(&NTH_IN_HAS, ":has(q), :has(s), :has(q s) { order: 2 }");
}

/// Селекторы, где смена класса задевает не сам элемент: `S` из `:nth-*(of S)` и логические
/// сочетания внутри `:has()` — у субъекта, его предка и соседа.
const CLASS_REACH: [&str; 32] = [
    ":nth-child(2 of .x)",
    ":nth-last-child(1 of .x)",
    ":nth-child(1 of [class^=x]) u",
    ":nth-child(2 of .x) + *",
    ":nth-last-child(2 of .x) ~ *",
    ":nth-child(1 of .x .y)",
    ":nth-child(1 of .x + .y)",
    ":nth-last-child(1 of .x ~ * .y)",
    ":nth-child(2 of :has(.x))",
    ":nth-last-child(1 of :has(+ .x)) u",
    ":nth-child(1 of :has(.x) + *)",
    ":nth-last-child(2 of :not(.x, .y))",
    ":nth-child(2 of :nth-child(odd of .x), .y)",
    ":nth-child(1 of .x:has(:is(.y *)))",
    ":nth-child(1 of .y:has(:is(.x ~ * u))) + *",
    ":is(:nth-child(1 of .x) > .y) u",
    ":not(:nth-child(2 of .x)) > i",
    ":nth-child(1 of .x)::before",
    ":has(:is(.x u))",
    ".y:has(:is(.x ~ * u))",
    ".y:has(:is(.x + * u)) + *",
    ":has(:is(:first-child + .x u)) + * + *",
    ":has(:not(.x > *))",
    ":has(:where(.x .y > u)) ~ *",
    ":has(> :nth-child(2 of .x))",
    ":has(+ :nth-last-child(1 of .x)) u",
    ":has(~ :nth-child(2 of .x + *))",
    ":has(+ :is(:nth-child(2 of .x) i))",
    ":has(:is(:nth-last-child(2 of .x) u)) + *",
    ":has(:-webkit-any(.x):nth-child(1 of .y))",
    // Якорь — сам элемент цепочки `+` из `:is()`.
    ":has(:is(:first-child + b u)) + *",
    ":has(:is(.y + * u)) + *",
];

/// `:nth-*(of S)` внутри `:has()` выше якоря или на нём самом.
const NTH_IN_HAS: [&str; 6] = [
    ":has(:is(:nth-child(1 of .x) u))",
    ":has(:is(:nth-last-child(1 of .x) u)) + *",
    ":has(:is(:nth-child(1 of .x) .y))",
    ":has(:is(:nth-child(2 of .x) > i u))",
    ":has(:is(b:nth-last-child(1 of .x) + b u))",
    ":has(:not(:nth-child(1 of .x) u))",
];

/// Смена классов, вставка и удаление в одинаковых деревьях: совпадения после каждой правки — как у
/// заново загруженной страницы. У каждого из `selectors` своя страница: охват признака — наибольший
/// по всем правилам, и рядом с другими селекторами недостаточный охват не был бы виден. Заново
/// загружается одна страница со всеми: сбросов на ней нет.
fn check_class_reach(selectors: &[&str], before: &str) {
    let item = "<b><i><u></u></i><i><u></u></i></b>".repeat(4);
    let html = |ids: std::ops::Range<usize>| {
        let rules: String = ids.clone().map(|i| format!("#l{i} {} {{ content: ''; order: 1 }} ", selectors[i])).collect();
        let lists: String = ids.map(|i| format!("<div class=l id=l{i}>{item}</div>")).collect();
        format!("<!DOCTYPE html><style>{before} {rules}</style>{lists}")
    };
    let setup = "window.ls = [...document.querySelectorAll('.l')]; window.mk = c => { const b = document.createElement('b'); \
        b.className = c; b.innerHTML = '<i><u></u></i>'; return b; }; 0";
    let probe = "ls.map(l => [...l.querySelectorAll('*')].map(e => +(getComputedStyle(e).order == 1 || \
        getComputedStyle(e, '::before').order == 1)).join('')).join(' ')";
    // Обход элементов дерева (их около 20) с шагом, взаимно простым с их числом.
    let mut steps: Vec<String> = (0..30)
        .map(|k| format!("const a = l.querySelectorAll('*'); a[{} % a.length].className = '{}'", (k * 7 + k / 20) % 20, ["x", "y", "x y", "x", ""][k % 5]))
        .collect();
    for (at, step) in [
        (6, "l.prepend(mk('x'))"),
        (11, "l.children[1].remove()"),
        (16, "l.insertBefore(mk('y'), l.children[2])"),
        (21, "l.firstChild.remove()"),
        (26, "l.append(mk('x y'))"),
    ] {
        steps.insert(at, step.to_owned());
    }
    let load = |ids| {
        let mut p = load_page(&html(ids));
        assert_eq!(ev(&mut p, setup), "0");
        p
    };
    let run = |p: &mut Page, step: &str| assert_eq!(ev(p, &format!("for (const l of ls) {{ {step} }} 0")), "0", "{step}");
    // Ожидаемое: по шагам, у каждого шага — по селекторам.
    let want: Vec<Vec<String>> = (0..steps.len())
        .map(|k| {
            on_thread(|| {
                let mut p = load(0..selectors.len());
                for s in &steps[..=k] {
                    run(&mut p, s);
                }
                ev(&mut p, probe).split(' ').map(str::to_owned).collect()
            })
        })
        .collect();
    let mut wrong = Vec::new();
    for (i, sel) in selectors.iter().enumerate() {
        let got: Vec<String> = on_thread(|| {
            let mut p = load(i..i + 1);
            ev(&mut p, probe);
            let step = |step: &String| {
                let before = rebuilds();
                run(&mut p, step);
                let got = ev(&mut p, probe);
                assert_eq!(rebuilds(), before, "{sel}: {step}: полная пересборка");
                got
            };
            steps.iter().map(step).collect()
        });
        for (k, step) in steps.iter().enumerate() {
            if got[k] != want[k][i] {
                wrong.push(format!("{sel}: {k} {step}: {}, заново {}", got[k], want[k][i]));
            }
        }
        // Селектор, чьи совпадения не менялись, ничего не проверил.
        let seen: std::collections::HashSet<&String> = want.iter().map(|w| &w[i]).collect();
        assert!(seen.len() > 2, "{sel}: {seen:?}");
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Каждое правило меняет своё свойство: `:has()` с потомком, ребёнком и соседом (у субъекта, у его
/// предка и у соседа), вложенный в `:is()`/`:not()`, структурные псевдоклассы, `+` и `~`.
const REACH: &str = "<!DOCTYPE html><style>body { margin: 0 } b, i, u { display: block } div:empty { height: 6px } \
    #a:has(.k) { width: 70px } #a:has(> .k) { padding-left: 2px } #a > b:has(+ .k) { width: 21px } #a > b:has(~ .m) { height: 22px } \
    #a:has(.k) u { width: 23px } #a:has(.m) + div { padding-top: 3px } #a:has(.k) ~ div b { margin-left: 4px } \
    div:is(:has(.n), .zz) { padding-right: 5px } #c:not(:has(b)) { height: 24px } #c:has([t]) { color: rgb(1, 2, 3) } \
    #c:has(b:nth-child(2)) { letter-spacing: 1px } #c:has(:is(.o b)) { line-height: 25px } #c:has(b:empty) { font-size: 9px } \
    #l > b:nth-child(3n + 1) { width: 31px } #l > b:nth-last-child(2n) { height: 11px } #l > b:nth-child(2 of .k) { margin-top: 3px } \
    #l > b:nth-last-child(1 of .k) { margin-left: 5px } #l > b:only-child { letter-spacing: 2px } #l > b:first-child { padding-left: 6px } \
    #l > b:last-child { padding-top: 7px } #l > b:first-of-type { color: rgb(4, 5, 6) } #l > i:only-of-type { width: 33px } \
    #l > .q + b { padding-right: 8px } #l > .q + b + b { line-height: 27px } #l > .r ~ b { font-size: 12px } #l > .r ~ i u { width: 35px }\
    </style><div id=o><div id=a><b id=a1>1</b><b id=a2>2</b><u>3</u></div><div id=c><b>4</b></div><div><b>5</b></div></div>\
    <div id=l><b id=l1>1</b><b id=l2>2</b><i id=l3><u>3</u></i><b id=l4>4</b><b id=l5>5</b></div><div id=e></div>";
const REACH_SETUP: &str = "window.mk = (t, c) => { const e = document.createElement(t); if (c) e.className = c; return e; }; \
    for (const n of ['o', 'a', 'a1', 'a2', 'c', 'l', 'l1', 'l2', 'l3', 'l4', 'l5', 'e']) window[n] = document.getElementById(n)";

const REACH_STEPS: [(&str, u64); 45] = [
    // `:has()`: вставка, удаление, перенос, глубина, сосед.
    ("a.append(mk('b', 'k'))", 0),
    ("a.lastChild.remove()", 0),
    ("a2.append(mk('i', 'k'))", 0),
    ("a2.lastChild.className = 'm'", 0),
    ("a2.lastChild.remove()", 0),
    ("a.insertBefore(mk('b', 'k'), a2)", 0),
    ("a2.after(mk('b', 'm'))", 0),
    ("c.append(a1.nextSibling)", 0),
    ("a.lastElementChild.remove(); a.append(mk('b', 'm'))", 0),
    ("a.querySelector('.m').remove()", 0),
    ("a1.className = 'n'", 0),
    ("a1.className = ''", 0),
    // Признаки внутри `:has()`.
    ("a2.className = 'k'", 0),
    ("a2.className = 'm'", 0),
    ("a2.className = ''", 0),
    ("c.firstChild.setAttribute('t', '')", 0),
    ("c.firstChild.removeAttribute('t')", 0),
    ("o.className = 'o'", 0),
    ("o.className = ''", 0),
    ("c.prepend(mk('b'))", 0),
    ("c.firstChild.append('т')", 0),
    ("while (c.firstChild) c.firstChild.remove()", 0),
    ("c.append('т')", 0),
    ("c.append(mk('b'))", 0),
    // Положение среди соседей.
    ("l.prepend(mk('b', 'q'))", 0),
    ("l.firstChild.className = 'r'", 0),
    ("l.firstChild.remove()", 0),
    ("l.append(mk('b', 'k'))", 0),
    ("l.insertBefore(mk('b', 'k'), l2)", 0),
    ("l1.className = 'k'", 0),
    ("l.insertBefore(mk('i', 'r'), l3)", 0),
    ("l2.className = 'q'", 0),
    ("l.insertBefore(l5, l1)", 0),
    ("l3.remove()", 0),
    ("l.lastChild.remove(); l.lastChild.remove()", 0),
    ("l2.remove(); l.append(l2)", 0),
    ("l.querySelector('.r').remove()", 0),
    ("l1.remove(); l.firstChild.remove(); l.append(mk('b'), mk('i'))", 0),
    ("e.append(l.firstChild)", 0),
    ("while (l.children.length > 1) l.lastChild.remove()", 0),
    ("l.append(mk('b')); l.firstChild.remove()", 0),
    ("l.firstChild.remove()", 0),
    ("l.append(mk('b')); l.append(mk('b', 'k'))", 0),
    // Таблица, чьи правила ещё ни с чем не совпали, и вставка под неё.
    ("document.body.append(Object.assign(mk('style'), { textContent: '#l:has(.w) { margin-top: 9px } #l > b:nth-child(4) { margin-top: 10px } .v + b { height: 41px }' }))", 0),
    ("l.append(mk('b', 'w'), mk('b', 'v'), mk('b'))", 0),
];

#[test]
fn incremental_reach_matches_fresh_page() {
    check_fresh(REACH, REACH_SETUP, &REACH_STEPS);
}

/// То же дерево и те же правки внутри тени; `:host(:has())` — по детям хозяина.
#[test]
fn incremental_reach_in_shadow_matches_fresh_page() {
    let (head, body) = REACH.split_once("</style>").expect("таблица");
    let css = head.rsplit_once("<style>").expect("таблица").1;
    let html = "<!DOCTYPE html><style>body { margin: 0 } #h:has(.k) { padding-top: 1px } #p:has(> #h) + p { width: 60px }</style>\
        <div id=p><div id=h><b>l</b></div></div><p>1</p><p>2</p><p>3</p>";
    let names = ["o", "a", "a1", "a2", "c", "l", "l1", "l2", "l3", "l4", "l5", "e"];
    let setup = format!(
        "{REACH_SETUP}; window.r = h.attachShadow({{ mode: 'open' }}); r.innerHTML = `<style>{css} :host(:has(.k)) {{ margin-top: 3px }}</style><slot></slot>{body}`; \
         for (const n of {names:?}) window[n] = r.getElementById(n)"
    );
    let mut steps: Vec<(&str, u64)> = REACH_STEPS.to_vec();
    // Таблица шага — в той же тени.
    for s in &mut steps {
        if s.0.starts_with("document.body.append(Object.assign") {
            s.0 = "a.append(Object.assign(mk('style'), { textContent: '#l:has(.w) { margin-top: 9px } #l > b:nth-child(4) { margin-top: 10px } .v + b { height: 41px }' }))";
        }
    }
    steps.push(("h.firstChild.append(mk('i', 'k'))", 0));
    steps.push(("h.firstChild.firstElementChild.remove()", 0));
    check_fresh(html, &setup, &steps);
}

/// Положение среди соседей у элемента левее `+`: правила списков `#l0`, `#l1`, … (последний — в
/// тени). С `~` вместо `+` — второй набор: в первом `~` нет, и сброс по `+` — ближний.
const POSITIONS: [&str; 15] = [
    "li:nth-last-child(2) + li",
    "li:first-child + li",
    "li:nth-child(odd) + li",
    "li:first-child + li + li",
    ":is(li:first-child, .z) + li",
    ":not(:nth-last-child(2)) + li",
    "li:first-child + li p",
    "li:nth-last-child(1 of li:nth-child(odd) + li)",
    "li:first-of-type + li",
    "li:nth-last-of-type(2) + li",
    ":-webkit-any(li:first-child) + li",
    "li:empty + li",
    "li:has(+ li:nth-last-child(2)) + li",
    "li:first-child:nth-last-child(4) + li",
    "li:first-child + li",
];

/// Правки каждого списка `l`: в начале, середине и конце; вставка, удаление, перенос, замена.
const POSITION_STEPS: [&str; 13] = [
    "l.append(mk('d'))",
    "l.firstChild.remove()",
    "l.prepend(mk('e'))",
    "l.insertBefore(mk('f'), l.children[2])",
    "l.children[1].remove()",
    "l.prepend(l.lastChild)",
    "l.children[1].replaceWith(mk('g'))",
    "l.append(mk('h'), mk('i'))",
    "l.lastChild.remove(); l.lastChild.remove(); l.prepend(mk('j'))",
    "l.firstChild.replaceChildren()",
    "while (l.children[1]) l.lastChild.remove()",
    "l.append(mk('k'), mk('m'), mk('n'))",
    "l.insertBefore(l.firstChild, l.lastChild)",
];

/// Списки из `a`, `b`, `c` после каждой правки: заглавная буква — правило списка совпало. Ожидания —
/// те же страница и правки в Chrome for Testing 157.0.8103.78, стили читаются после каждой.
fn check_positions(combinator: &str, want: [&str; POSITION_STEPS.len() + 1]) {
    let rules: String = POSITIONS
        .iter()
        .enumerate()
        .map(|(i, s)| format!("#l{i} > {} {{ color: red }} ", s.replace('+', combinator)))
        .collect();
    let items: String = ["a", "b", "c"].iter().map(|t| format!("<li title={t}><p>x</p></li>")).collect();
    let lists: String = (0..POSITIONS.len() - 1).map(|i| format!("<div class=l id=l{i}>{items}</div>")).collect();
    let mut p = load_page(&format!("<!DOCTYPE html><style>{rules}</style>{lists}<div id=h></div>"));
    let setup = "window.mk = t => { const e = document.createElement('li'); e.title = t; e.innerHTML = '<p>x</p>'; return e; }; \
        const r = h.attachShadow({ mode: 'open' }); \
        r.innerHTML = '<style>' + document.querySelector('style').textContent + '</style>' + l0.outerHTML.replace('l0', 'l14'); \
        window.ls = [...document.querySelectorAll('.l'), r.lastChild]; 0";
    assert_eq!(ev(&mut p, setup), "0");
    let probe = "ls.map(l => [...l.children].map(e => getComputedStyle(e.firstChild ?? e).color == 'rgb(255, 0, 0)' \
        ? e.title.toUpperCase() : e.title).join('')).join(' ')";
    check_lists(&mut p, probe, &POSITIONS, &POSITION_STEPS, &want);
}

/// Правки `steps` в каждом списке `ls`: `probe` — ответы списков через пробел, `want` — они же в Chrome до
/// правок и после каждой, `selectors` — правило каждого списка.
fn check_lists(p: &mut Page, probe: &str, selectors: &[&str], steps: &[&str], want: &[&str]) {
    assert_eq!(want.len(), steps.len() + 1);
    assert_eq!(ev(p, probe), want[0], "до правок");
    let mut wrong = Vec::new();
    for (step, want) in steps.iter().zip(&want[1..]) {
        let before = rebuilds();
        assert_eq!(ev(p, &format!("for (const l of ls) {{ {step} }} 0")), "0", "{step}");
        let got = ev(p, probe);
        // Полная пересборка скрыла бы неверный охват.
        if rebuilds() != before {
            wrong.push(format!("{step}: полная пересборка"));
        }
        for (s, (got, want)) in selectors.iter().zip(got.split(' ').zip(want.split(' '))) {
            if got != want {
                wrong.push(format!("{s}: {step}: {got}, в Chrome {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn position_left_of_next_sibling_matches_chrome() {
    check_positions("+", [
        "abC aBc aBc abC aBc aBc aBc aBc aBc abC aBc abc aBc abc aBc",
        "abcD aBcd aBcD abCd aBcd aBCd aBcd abcD aBcd abcD aBcd abcd abCd aBcd aBcd",
        "bcD bCd bCd bcD bCd bCd bCd bCd bCd bcD bCd bcd bCd bcd bCd",
        "ebcD eBcd eBcD ebCd eBcd eBCd eBcd ebcD eBcd ebcD eBcd ebcd ebCd eBcd eBcd",
        "ebfcD eBfcd eBfCd ebFcd eBfcd eBFCd eBfcd ebfCd eBfcd ebfcD eBfcd ebfcd ebfCd ebfcd eBfcd",
        "efcD eFcd eFcD efCd eFcd eFCd eFcd efcD eFcd efcD eFcd efcd efCd eFcd eFcd",
        "defC dEfc dEfC deFc dEfc dEFc dEfc defC dEfc defC dEfc defc deFc dEfc dEfc",
        "dgfC dGfc dGfC dgFc dGfc dGFc dGfc dgfC dGfc dgfC dGfc dgfc dgFc dGfc dGfc",
        "dgfchI dGfchi dGfChI dgFchi dGfchi dGFCHi dGfchi dgfchI dGfchi dgfchI dGfchi dgfchi dgfcHi dgfchi dGfchi",
        "jdgfC jDgfc jDgFc jdGfc jDgfc jDGFc jDgfc jdgFc jDgfc jdgfC jDgfc jdgfc jdgFc jdgfc jDgfc",
        "jdgfC jDgfc jDgFc jdGfc jDgfc jDGFc jDgfc jdgFc jDgfc jdgfC jDgfc jDgfc jdgFc jdgfc jDgfc",
        "j j j j j j j j j j j j j j j",
        "jkmN jKmn jKmN jkMn jKmn jKMn jKmn jkmN jKmn jkmN jKmn jKmn jkMn jKmn jKmn",
        "kmjN kMjn kMjN kmJn kMjn kMJn kMjn kmjN kMjn kmjN kMjn kmjN kmJn kMjn kMjn",
    ]);
}

#[test]
fn position_left_of_later_sibling_matches_chrome() {
    check_positions("~", [
        "abC aBC aBC abC aBC aBC aBC abC aBC abC aBC abc aBC abc aBC",
        "abcD aBCD aBCD abCD aBCD aBCD aBCD abcD aBCD abcD aBCD abcd aBCD aBCD aBCD",
        "bcD bCD bCD bcD bCD bCD bCD bcD bCD bcD bCD bcd bCD bcd bCD",
        "ebcD eBCD eBCD ebCD eBCD eBCD eBCD ebcD eBCD ebcD eBCD ebcd eBCD eBCD eBCD",
        "ebfcD eBFCD eBFCD ebFCD eBFCD eBFCD eBFCD ebfcD eBFCD ebfcD eBFCD ebfcd eBFCD ebfcd eBFCD",
        "efcD eFCD eFCD efCD eFCD eFCD eFCD efcD eFCD efcD eFCD efcd eFCD eFCD eFCD",
        "defC dEFC dEFC deFC dEFC dEFC dEFC defC dEFC defC dEFC defc dEFC dEFC dEFC",
        "dgfC dGFC dGFC dgFC dGFC dGFC dGFC dgfC dGFC dgfC dGFC dgfc dGFC dGFC dGFC",
        "dgfchI dGFCHI dGFCHI dgFCHI dGFCHI dGFCHI dGFCHI dgfchI dGFCHI dgfchI dGFCHI dgfchi dGFCHI dgfchi dGFCHI",
        "jdgfC jDGFC jDGFC jdGFC jDGFC jDGFC jDGFC jdgfC jDGFC jdgfC jDGFC jdgfc jDGFC jdgfc jDGFC",
        "jdgfC jDGFC jDGFC jdGFC jDGFC jDGFC jDGFC jdgfC jDGFC jdgfC jDGFC jDGFC jDGFC jdgfc jDGFC",
        "j j j j j j j j j j j j j j j",
        "jkmN jKMN jKMN jkMN jKMN jKMN jKMN jkmN jKMN jkmN jKMN jKMN jKMN jKMN jKMN",
        "kmjN kMJN kMJN kmJN kMJN kMJN kMjN kmjN kMJN kmjN kMJN kmjN kMJN kMJN kMJN",
    ]);
}

/// `S` в `:nth-*(of S)` сам зависит от соседей: правка меняет счёт по обе стороны от себя. Правило
/// каждого списка `#l0`, `#l1`, … из `y`, `m`, `z` (буква — и класс); последний — в тени.
const NTH_OF: [&str; 19] = [
    "li:nth-last-child(2 of :not(.k ~ .m))",
    "li:nth-last-child(2 of :not(.k + .m))",
    "li:nth-last-child(2 of .y, .z, :nth-child(odd))",
    "li:nth-last-child(2 of .y, :first-child, .m)",
    "li:nth-child(1 of .m, :nth-last-child(2))",
    "li:nth-child(2 of .y, .z, :nth-last-of-type(odd))",
    "li:nth-last-child(2 of .y, :has(+ .m), .k)",
    "li:nth-last-child(2 of :not(:has(~ .k)))",
    "li:nth-last-child(2 of .y, :has(q), .k)",
    ":is(li:nth-last-child(2 of :is(.k ~ .m, .y, .z)), .none)",
    "li:not(:nth-last-child(2 of :not(.k ~ .m)))",
    "li:has(~ li:nth-last-child(2 of :not(.k ~ .m)))",
    "li:nth-last-child(2 of :not(.k ~ .m)) + li",
    "li:nth-last-child(2 of :not(.k ~ .m)) ~ li p",
    "li:nth-child(2 of .y, .z, :nth-last-child(1 of :not(.k ~ .m)))",
    "li:nth-last-of-type(2)",
    "li:has(> p:nth-child(1 of .k ~ li > p))",
    "li:has(:is(.m ~ li > p))",
    "li:nth-last-child(2 of :not(.k ~ .m))",
];

const NTH_OF_STEPS: [&str; 14] = [
    "l.prepend(mk('k', 'k'))",
    "l.firstChild.remove()",
    "l.append(mk('n', 'k'))",
    "l.prepend(l.lastChild)",
    "l.append(l.firstChild)",
    "l.insertBefore(mk('s', 'm'), l.children[1])",
    "l.prepend(mk('t', 'z', 'b'))",
    "l.insertBefore(l.lastChild, l.children[2])",
    "l.children[1].remove()",
    "l.lastChild.append(document.createElement('q'))",
    "l.prepend(mk('u', ''), mk('v', 'm'))",
    "l.children[3].replaceWith(mk('w', 'k'))",
    "l.querySelector('q').remove()",
    "l.append(...[...l.children].reverse())",
];

/// Ожидания — те же страница и правки в Chrome for Testing 157.0.8103.78.
#[test]
fn nth_of_siblings_matches_chrome() {
    let rules: String = NTH_OF.iter().enumerate().map(|(i, s)| format!("#l{i} > {s} {{ color: red }} ")).collect();
    let items: String = ["y", "m", "z"].iter().map(|t| format!("<li title={t} class={t}><p>x</p></li>")).collect();
    let lists: String = (0..NTH_OF.len() - 1).map(|i| format!("<div class=l id=l{i}>{items}</div>")).collect();
    // Правок за шаг больше, чем элементов страницы, — полная пересборка (`dom`, `pending`): посторонние
    // элементы держат перестановку всех детей ниже этого порога.
    let rest = "<i></i>".repeat(1000);
    let mut p = load_page(&format!("<!DOCTYPE html><style>{rules}</style>{lists}<div id=h></div>{rest}"));
    let setup = "window.mk = (t, c, n = 'li') => { const e = document.createElement(n); e.title = t; e.className = c; e.innerHTML = '<p>x</p>'; return e; }; \
        const r = h.attachShadow({ mode: 'open' }); \
        r.innerHTML = '<style>' + document.querySelector('style').textContent + '</style>' + l0.outerHTML.replace('l0', 'l18'); \
        window.ls = [...document.querySelectorAll('.l'), r.lastChild]; 0";
    assert_eq!(ev(&mut p, setup), "0");
    let probe = "ls.map(l => [...l.children].map(e => getComputedStyle(e.firstChild).color == 'rgb(255, 0, 0)' \
        ? e.title.toUpperCase() : e.title).join('')).join(' ')";
    check_lists(
        &mut p,
        probe,
        &NTH_OF,
        &NTH_OF_STEPS,
        &[
            "yMz yMz Ymz Ymz yMz ymZ ymz yMz ymz Ymz YmZ Ymz ymZ ymZ ymZ yMz ymz ymZ yMz",
            "kYmz kyMz kyMz kYmz kyMz kymZ Kymz kyMz Kymz kyMz KyMZ Kymz kyMz kyMZ kymZ kyMz kYMZ kymZ kYmz",
            "yMz yMz Ymz Ymz yMz ymZ ymz yMz ymz Ymz YmZ Ymz ymZ ymZ ymZ yMz ymz ymZ yMz",
            "ymZn ymZn Ymzn Ymzn yMzn yMzn Ymzn ymzn Ymzn Ymzn YMzN YMzn ymzN ymzN ymZn ymZn ymzn ymZN ymZn",
            "nYmz nyMz nyMz nYmz nyMz nymZ Nymz nyMz Nymz nyMz NyMZ Nymz nyMz nyMZ nymZ nyMz nYMZ nymZ nYmz",
            "ymZn ymZn Ymzn Ymzn yMzn yMzn Ymzn ymzn Ymzn Ymzn YMzN YMzn ymzN ymzN ymZn ymZn ymzn ymZN ymZn",
            "ysmZn ysmZn ysmZn ySmzn ySmzn ysMzn ySmzn ysmzn Ysmzn Ysmzn YSMzN YSMzn ysmzN ysmzN ysmZn ysmZn ysmzn ysMZN ysmZn",
            "tysmZn tysmZn tySmzn tySmzn tySmzn tYsmzn tySmzn tysmzn tYsmzn tYsmzn tYSMzN tYSMzn tysmzN tysmzN tYsmzn tysmZn tysmzn tysMZN tysmZn",
            "tyNsmz tynsMz tynsMz tynSmz tynSmz tYnsmz tyNsmz tynsMz tYnsmz tynsMz tYnSMZ tYnsmz tynSmz tynSMZ tYnsmz tynsMz tynSMZ tynsMZ tyNsmz",
            "tNsmz tnsMz tnSmz tnSmz tnSmz tnSmz tNsmz tnsMz tnsmz tnsMz tnSMZ tnsmz tnSmz tnSMZ tnsmZ tnsMz tnSMZ tnsMZ tNsmz",
            "tNsmz tnsMz tnSmz tnSmz tnSmz tnSmz tNsmz tnsMz tNsmz tnsMz tnSMZ tnsmz tnSmz tnSMZ tnsmZ tnsMz tnSMZ tnsMZ tNsmz",
            "uvtNsmz uvtnsMz uvtnSmz uvtnSmz uVtnsmz uvtnsmz uvtNsmz uvtnsMz uvtNsmz uvtnsMz UVtnSMZ UVtnsmz uvtnSmz uvtnSMZ uvtnsmZ uvtnsMz uvtnSMZ uvtNSMZ uvtNsmz",
            "uvtWsmz uvtwsMz uvtwSmz uvtwSmz uVtwsmz uvtwsmz uvtWsmz uvtwsMz uvtWsmz uvtwsMz UVtwSMZ UVtwsmz uvtwSmz uvtwSMZ uvtwsmZ uvtwsMz uvtwSMZ uvtWSMZ uvtWsmz",
            "uvtWsmz uvtwsMz uvtwSmz uvtwSmz uVtwsmz uvtwsmz uvtWsmz uvtwsMz uvtwsmz uvtwsMz UVtwSMZ UVtwsmz uvtwSmz uvtwSMZ uvtwsmZ uvtwsMz uvtwSMZ uvtWSMZ uvtWsmz",
            "zmswtvu zmswtVu zmswtvu zmSwtvu zMswtvu zMswtvu zmsWtvu zmswtVu zmswtvu zmswtvu ZMSWtVU zmswtvu zmswtvu zmswtvu zmswtvu zmswtVu zmswtVU zmSWtVU zmswtvu",
        ],
    );
}

/// Единственное правило набора: длиннее `+` в нём цепочки нет, и ближний сброс соседа за новым первым
/// не захватывает. Ожидания — Chrome for Testing 157.0.8103.78.
#[test]
fn single_adjacent_rule_matches_chrome() {
    let items: String = ["a", "b", "c"].iter().map(|t| format!("<li title={t}><p>x</p></li>")).collect();
    let mut p =
        load_page(&format!("<!DOCTYPE html><style>li:first-child + li {{ color: red }}</style><div class=l>{items}</div>"));
    let setup = "window.mk = t => { const e = document.createElement('li'); e.title = t; e.innerHTML = '<p>x</p>'; return e; }; \
        window.ls = [...document.querySelectorAll('.l')]; 0";
    assert_eq!(ev(&mut p, setup), "0");
    let probe = "ls.map(l => [...l.children].map(e => getComputedStyle(e).color == 'rgb(255, 0, 0)' \
        ? e.title.toUpperCase() : e.title).join('')).join(' ')";
    check_lists(
        &mut p,
        probe,
        &["li:first-child + li"],
        &POSITION_STEPS,
        &["aBc", "aBcd", "bCd", "eBcd", "eBfcd", "eFcd", "dEfc", "dGfc", "dGfchi", "jDgfc", "jDgfc", "j", "jKmn", "kMjn"],
    );
}

/// Без `~` в наборе сброс по `+` ограничен ближними соседями: те же правки, что в
/// `incremental_reach_matches_fresh_page`, и правки в начале, середине и конце длинного списка.
#[test]
fn incremental_reach_without_later_siblings_matches_fresh_page() {
    let html = REACH.replace(" ~ ", " + ").replace("(~ ", "(+ ").replace(
        "</style>",
        "#l > b:first-child + b { height: 13px } #l > b:nth-child(odd) + b { margin-top: 4px } #l > b:nth-last-child(3) + b + b { padding-left: 9px } \
         #l > :not(:last-child) + i u { height: 14px } </style>",
    );
    assert!(!html.contains('~'));
    let mut steps: Vec<(&str, u64)> = REACH_STEPS.to_vec();
    steps.extend([
        ("l.replaceChildren(...'qbkbrbbk'.split('').map(c => mk('b', c)))", 0),
        ("l.append(mk('b', 'k'))", 0),
        ("l.prepend(mk('b', 'q'))", 0),
        ("l.insertBefore(mk('i', 'q'), l.children[4]).append(mk('u'))", 0),
        ("l.children[4].after(mk('b'), mk('b', 'r'))", 0),
        ("l.firstChild.remove()", 0),
        ("l.children[5].remove()", 0),
        ("l.lastChild.remove()", 0),
        ("l.insertBefore(l.lastChild, l.children[3])", 0),
        ("l.append(l.firstChild)", 0),
        ("l.children[3].replaceWith(mk('b', 'q'))", 0),
        ("l.firstChild.remove(); l.children[2].remove(); l.lastChild.remove(); l.children[1].after(mk('b'))", 0),
    ]);
    check_fresh(&html, REACH_SETUP, &steps);
}

/// Состояния пользователя внутри `:has()` (Blink `PseudoStateChanged` →
/// `NeedsHasInvalidationForPseudoClass`): пересчёты на каждом шаге — переходе указателя в точку
/// по вертикали; итог — как у заново загруженной страницы с тем же указателем и пересборкой всех
/// стилей.
fn hover_recalcs(css: &str, n: usize, ys: &[f64]) -> Vec<u64> {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let html = format!(
        "<!DOCTYPE html><style>body, p {{ margin: 0 }} p {{ height: 20px }} {css}</style><section><p id=t>t</p><p>u</p></section>{}<p id=end>e</p>",
        "<div class=u><p>x</p><p>y</p></div>".repeat(n)
    );
    let mv = |y: f64| MouseInput { action: MouseAction::Move, x: 5.0, y, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None };
    on_thread(|| {
        let mut p = load_page(&html);
        geometry_snapshot(&mut p);
        ys.iter()
            .map(|&y| {
                let r = recalcs();
                p.dispatch_mouse(&mv(y));
                ev(&mut p, "end.offsetTop");
                let r = recalcs() - r;
                let inc = geometry_snapshot(&mut p);
                let all = on_thread(|| {
                    let mut p = load_page(&html);
                    p.dispatch_mouse(&mv(y));
                    ev(&mut p, &format!("{FULL}; 0"));
                    geometry_snapshot(&mut p)
                });
                assert!(inc == all, "{css}, y = {y}: {}", first_difference(&inc, &all));
                r
            })
            .collect()
    })
}

/// Указатель: `#t`, второй абзац `section`, первый и второй абзацы первого `div`, снова `#t`.
#[test]
fn hover_inside_has_does_not_restyle_document() {
    let ys = [5.0, 25.0, 45.0, 65.0, 5.0];
    // Последнее — меняет ли наведение стиль: тогда пересчёты есть.
    for (css, hit) in [
        // Якорь — предок.
        ("section:has(#t:hover) { width: 90px }", true),
        ("section:has(> p:hover) p { width: 80px }", true),
        ("section:not(:has(:hover)) { width: 70px }", true),
        // Якорь — сосед элемента и сосед его предка.
        ("#t:has(+ p:hover) { width: 60px }", true),
        ("section:has(~ div p:hover) { width: 50px }", true),
        ("section:has(+ div:hover) > p { width: 40px }", true),
        // Элементы под указателем составному не подходят.
        (".u:has(.zz:hover) { width: 30px }", false),
    ] {
        let (few, many) = (hover_recalcs(css, 8, &ys), hover_recalcs(css, 64, &ys));
        assert_eq!(few, many, "{css}");
        assert_eq!(few.iter().any(|&r| r > 0), hit, "{css}: {few:?}");
    }
}

#[test]
fn focus_inside_has_does_not_restyle_document() {
    let steps = ["t.tabIndex = 0", "t.focus()", "t.blur()", "t.nextSibling.tabIndex = 0", "t.nextSibling.focus()", "t.focus()"];
    for css in [
        "section:has(#t:focus) { height: 50px }",
        "section:has(:focus-within) p { height: 5px }",
        "#t:has(+ p:focus) { height: 60px }",
        ".u:has(p:focus) { height: 5px }",
    ] {
        assert_recalcs_do_not_grow(css, &steps);
    }
    // Соседи якоря сбрасываются все (`Reach::Siblings`), поэтому число растёт; стили — как у свежей страницы.
    step_recalcs("section:has(p:focus-visible) ~ #end { height: 70px }", 8, &steps);
}

// --- `@container`: точечный сброс по контейнерам вместо пересчёта всего поддерева или документа
// (Blink `StyleRecalcChange::RecalcContainerQueryDependent`).

/// `#o` — внешний контейнер, `#i` — вложенный, `#o2` — чужой, `#h` — контейнер-хозяин тени с
/// контейнером внутри; шрифт `#m` и `#n` отделяет `em` внешнего контейнера от наследования.
const CONTAINERS: &str = "<!DOCTYPE html><style>body { margin: 0 } p { margin: 0; height: 10px } #m, #n { font-size: 16px }\
    #o { container: outer / inline-size; width: 400px; --t: a } #i { container: inner / size; width: 200px; height: 100px }\
    #o2 { container: outer / inline-size; width: 250px; --t: b }\
    @container (min-width: 300px) { .x { margin-left: 3px } }\
    @container outer (min-width: 300px) { .x { padding-top: 4px } #i { padding-right: 8px } .x::before { content: ''; display: block; width: 7px } }\
    @container inner (max-width: 150px) { .x { padding-left: 5px } }\
    @container (height > 50px) { .x { margin-top: 6px } }\
    @container outer style(--t: a) { .x { color: rgb(1, 2, 3) } }\
    @container outer (min-width: 20em) { .x { letter-spacing: 2px } }\
    @container (orientation: landscape) { .x { line-height: 31px } }</style>\
    <div id=o><div id=m><div id=i><p id=x class=x></p></div><p id=y class=x></p></div></div><div id=o2><div id=n><p id=z class=x></p></div></div><div id=h></div>";
const CONTAINERS_SETUP: &str = "h.attachShadow({ mode: 'open' }).innerHTML = '<style>:host { display: block; width: 320px; container-type: inline-size } b, i { display: block; height: 3px } i { container-type: inline-size; width: 50% } @container (min-width: 300px) { b { width: 11px } } @container (max-width: 155px) { b { margin-left: 12px } }</style><b id=b1></b><i><b id=b2></b></i><slot></slot>'; \
    window.b1 = h.shadowRoot.getElementById('b1'); window.b2 = h.shadowRoot.getElementById('b2'); \
    for (const k of ['o', 'm', 'i', 'x', 'y', 'o2', 'n', 'z', 'h']) window[k] = document.getElementById(k)";
/// `x`, `y`, `z` — отступы, цвет, `letter-spacing`, `line-height` и ширина `::before`; затем
/// `padding-right` у `#i` и `b` тени.
const CONTAINERS_READ: &str = "(() => { const f = (e, n, p) => getComputedStyle(e, p).getPropertyValue(n).replace(/ |px|rgb/g, ''); \
    return [...[x, y, z].map(e => ['margin-left', 'padding-top', 'padding-left', 'margin-top', 'color', 'letter-spacing', 'line-height'].map(n => f(e, n)).join() + ',' + f(e, 'width', '::before')), f(i, 'padding-right'), ...[b1, b2].map(e => f(e, 'width') + ',' + f(e, 'margin-left'))].join(' ') })()";
/// Правки и ответы Chrome 157 (Linux, headless).
const CONTAINER_STEPS: [(&str, &str); 33] = [
    ("0", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.width = '280px'", "0,0,0,6,(1,2,3),normal,31,auto 0,0,0,0,(1,2,3),normal,normal,auto 0,0,0,0,(0,0,0),normal,normal,auto 0 11,0 160,0"),
    ("o.style.width = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.height = '300px'", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.height = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.containerName = 'other'", "0,0,0,6,(0,0,0),normal,31,auto 3,0,0,0,(0,0,0),normal,normal,auto 0,0,0,0,(0,0,0),normal,normal,auto 0 11,0 160,0"),
    ("o.style.containerName = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.containerType = 'normal'", "0,0,0,6,(1,2,3),normal,31,auto 0,0,0,0,(1,2,3),normal,normal,auto 0,0,0,0,(0,0,0),normal,normal,auto 0 11,0 160,0"),
    ("o.style.containerType = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.fontSize = '22px'", "0,4,0,6,(1,2,3),normal,31,7 3,4,0,0,(1,2,3),normal,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.fontSize = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.setProperty('--t', 'b')", "0,4,0,6,(0,0,0),2,31,7 3,4,0,0,(0,0,0),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o.style.setProperty('--t', 'a')", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("i.style.width = '140px'", "0,4,5,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("i.style.width = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("i.style.height = '40px'", "0,4,0,0,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("i.style.height = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o2.append(m)", "0,0,0,6,(0,0,0),normal,31,auto 0,0,0,0,(0,0,0),normal,normal,auto 0,0,0,0,(0,0,0),normal,normal,auto 0 11,0 160,0"),
    ("o.append(m)", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("i.append(z)", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,4,0,6,(1,2,3),2,31,7 8 11,0 160,0"),
    ("n.append(z)", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 0,0,0,0,(0,0,0),normal,normal,auto 8 11,0 160,0"),
    ("o2.style.width = '310px'", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 11,0 160,0"),
    ("m.insertBefore(document.createElement('p'), y).className = 'x'", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 11,0 160,0"),
    ("y.previousSibling.remove()", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 11,0 160,0"),
    ("o.style.display = 'none'", "0,0,0,0,(1,2,3),normal,normal,auto 0,0,0,0,(1,2,3),normal,normal,auto 3,4,0,0,(0,0,0),normal,normal,7 0 11,0 160,0"),
    ("o.style.width = '290px'", "0,0,0,0,(1,2,3),normal,normal,auto 0,0,0,0,(1,2,3),normal,normal,auto 3,4,0,0,(0,0,0),normal,normal,7 0 11,0 160,0"),
    ("o.style.display = ''", "0,0,0,6,(1,2,3),normal,31,auto 0,0,0,0,(1,2,3),normal,normal,auto 3,4,0,0,(0,0,0),normal,normal,7 0 11,0 160,0"),
    ("o.style.width = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 11,0 160,0"),
    ("h.style.width = '290px'", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 290,0 133,12"),
    ("h.style.width = '312px'", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 11,0 156,0"),
    ("h.style.containerType = 'normal'", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 312,0 156,0"),
    ("h.style.containerType = ''", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,4,0,0,(0,0,0),normal,normal,7 8 11,0 156,0"),
    ("h.append(z)", "0,4,0,6,(1,2,3),2,31,7 3,4,0,0,(1,2,3),2,normal,7 3,0,0,0,(0,0,0),normal,normal,auto 8 11,0 156,0"),
];

/// Смена детей хозяина тени пересобирает всё и без `@container` (`note_structure`).
fn container_step_rebuilds(step: &str) -> u64 {
    u64::from(step == "h.append(z)")
}

#[test]
fn container_changes_match_chrome() {
    let mut p = load_page(CONTAINERS);
    assert_eq!(ev(&mut p, &format!("{CONTAINERS_SETUP}; 0")), "0");
    ev(&mut p, CONTAINERS_READ);
    for (k, (step, want)) in CONTAINER_STEPS.iter().enumerate() {
        let b = rebuilds();
        ev(&mut p, &format!("{step}; 0"));
        assert_eq!(ev(&mut p, CONTAINERS_READ), *want, "{k}: {step}");
        assert_eq!(rebuilds() - b, container_step_rebuilds(step), "{k}: {step}");
    }
}

#[test]
fn container_changes_match_fresh_page() {
    let steps = CONTAINER_STEPS.map(|(s, _)| (s, container_step_rebuilds(s)));
    check_fresh(CONTAINERS, CONTAINERS_SETUP, &steps);
}

const QUERIED: &str = "section, .u { container-type: inline-size } section { width: 200px } .k.nope { height: 1px } \
    @container (min-width: 100px) { p { height: 5px } }";

/// Вставка, удаление и сброс элемента без смены его стиля потомков не пересчитывают.
#[test]
fn container_rules_do_not_widen_invalidation() {
    assert_recalcs_do_not_grow(QUERIED, &APPEND_AND_REMOVE);
    assert_recalcs_do_not_grow(QUERIED, &["document.body.className = 'k'", "document.body.className = ''"]);
}

/// Смена размера контейнера пересчитывает только его потомков; недоступная запросам ось — никого.
#[test]
fn container_resize_restyles_only_its_descendants() {
    assert_recalcs_do_not_grow(QUERIED, &["s.style.width = '90px'", "s.style.width = '200px'"]);
    // Сам `#t` с псевдоэлементами — столько же, сколько без `@container`.
    let step = ["t.style.height = '50px'"];
    assert_eq!(step_recalcs(QUERIED, 8, &step), step_recalcs("section { width: 200px }", 8, &step));
}

/// Потомки контейнера, чьи правила условий `@container` не содержат, от его размера не зависят.
/// Обёртка `div` отделяет их от смены стиля самого контейнера: его дети пересчитываются и без запросов.
#[test]
fn container_resize_skips_independent_descendants() {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let count = |n: usize| {
        let html = format!(
            "<!DOCTYPE html><style>body, p {{ margin: 0 }} #s {{ container-type: inline-size; width: 200px }} b {{ display: block }} \
             @container (min-width: 100px) {{ p {{ height: 5px }} }}</style><section id=s><p id=t>t</p><div>{}</div></section>",
            "<b>x</b>".repeat(n)
        );
        on_thread(move || {
            let mut p = load_page(&html);
            assert_eq!(ev(&mut p, "t.offsetHeight"), "5");
            let r = recalcs();
            assert_ne!(ev(&mut p, "s.style.width = '90px'; t.offsetHeight"), "5");
            recalcs() - r
        })
    };
    assert_eq!(count(8), count(64));
}

const FIRST_QUERY: &str = "<!DOCTYPE html><style>#c { container-type: inline-size; width: 400px } p { margin: 0; height: 10px }\
    </style><div id=c><p id=x></p></div>";
const FIRST_QUERY_SETUP: &str = "window.s = document.styleSheets[0]; window.a = new CSSStyleSheet(); \
    a.replaceSync('@container (max-width: 330px) { p { width: 20px } }')";

/// Первое условие `@container` приходит правкой таблицы при готовой раскладке: размеров
/// контейнеров ещё нет или они сняты до прошлого удаления условий.
const FIRST_QUERY_STEPS: [(&str, &str); 9] = [
    ("s.insertRule('@container (min-width: 300px) { p { width: 10px } }', 0)", "10"),
    ("s.deleteRule(0)", "400"),
    ("c.style.width = '280px'", "280"),
    ("s.insertRule('@container (min-width: 300px) { p { width: 10px } }', 0)", "280"),
    ("c.style.width = '320px'", "10"),
    ("s.deleteRule(0)", "320"),
    ("document.adoptedStyleSheets = [a]", "20"),
    ("document.adoptedStyleSheets = []", "320"),
    ("c.style.width = '350px'; document.adoptedStyleSheets = [a]", "350"),
];

/// Ожидания — Chrome for Testing 157.0.8103.78: вычисленный стиль, затем геометрия.
#[test]
fn first_container_rule_lays_out() {
    for read in ["parseFloat(getComputedStyle(x).width)", "x.offsetWidth"] {
        let mut p = load_page(FIRST_QUERY);
        assert_eq!(ev(&mut p, &format!("{FIRST_QUERY_SETUP}; 0")), "0");
        assert_eq!(ev(&mut p, read), "400");
        for (k, (step, want)) in FIRST_QUERY_STEPS.iter().enumerate() {
            assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
            assert_eq!(ev(&mut p, read), *want, "{k}: {step}: {read}");
        }
    }
}

// --- Ожидания сняты с Chrome for Testing 157.0.8103.78: вычисленный стиль задетых узлов и незадетого.

/// `setup`, затем по шагу: `color`, `margin-left`, `letter-spacing` каждого из `nodes` до правок и
/// после каждой — как в Chrome. Стили читаются на каждом шаге: правка действует на собранные.
fn check_chrome(html: &str, setup: &str, nodes: &str, before: &str, steps: &[(&str, &str)]) {
    let probe = format!(
        "Object.entries({nodes}).map(([k, e]) => {{ const s = getComputedStyle(e); \
         return k + ' ' + [s.color, s.marginLeft, s.letterSpacing].join(' '); }}).join('; ')"
    );
    let mut p = load_page(html);
    assert_eq!(ev(&mut p, &format!("{setup}; 0")), "0");
    assert_eq!(ev(&mut p, &probe), before, "до правок");
    for (step, want) in steps {
        assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
        assert_eq!(ev(&mut p, &probe), *want, "{step}");
    }
}

/// `:not(:defined)` у соседа, предка и хозяина тени (`:host()`): `customElements.define` снимает
/// все три правила; у неопределённого `x-b` и дальнего соседа стили прежние.
#[test]
fn undefined_host_rules_after_define() {
    let html = "<!DOCTYPE html><style>p { margin: 0; color: rgb(0, 0, 1) } x-a:not(:defined) + p { color: rgb(10, 0, 0) } \
        x-a:not(:defined) p { margin-left: 11px } x-b:not(:defined) p { margin-left: 12px }</style> <x-a id=x1><p \
        id=p1>1</p><div><p id=p2>2</p></div></x-a><p id=n1>3</p><p id=far>4</p> <x-a id=x2><p id=p3>5</p></x-a><p \
        id=n2>6</p><x-b id=x3><p id=other>7</p></x-b>";
    let setup = "window.root = (e, s) => { e.attachShadow({ mode: 'open' }).innerHTML = s; return e.shadowRoot; }; window.mk = t => \
        document.createElement(t); window.r = root(x2, '<style>p { color: rgb(0, 0, 2) } :host(:not(:defined)) p { \
        letter-spacing: 3px }</style><p>8</p><div><p>9</p></div><slot></slot>'); window.q1 = r.querySelector('p'); window.q2 \
        = r.querySelector('div p')";
    let steps = [
        (
            "customElements.define('x-a', class extends HTMLElement {})",
            "p1 rgb(0, 0, 1) 0px normal; p2 rgb(0, 0, 1) 0px normal; n1 rgb(0, 0, 1) 0px normal; p3 rgb(0, 0, 1) 0px normal; n2 \
             rgb(0, 0, 1) 0px normal; q1 rgb(0, 0, 2) 0px normal; q2 rgb(0, 0, 2) 0px normal; far rgb(0, 0, 1) 0px normal; other \
             rgb(0, 0, 1) 12px normal",
        ),
        (
            "document.body.prepend(mk('p')); x1.after(mk('x-a'))",
            "p1 rgb(0, 0, 1) 0px normal; p2 rgb(0, 0, 1) 0px normal; n1 rgb(0, 0, 1) 0px normal; p3 rgb(0, 0, 1) 0px normal; n2 \
             rgb(0, 0, 1) 0px normal; q1 rgb(0, 0, 2) 0px normal; q2 rgb(0, 0, 2) 0px normal; far rgb(0, 0, 1) 0px normal; other \
             rgb(0, 0, 1) 12px normal",
        ),
    ];
    let before = "p1 rgb(0, 0, 1) 11px normal; p2 rgb(0, 0, 1) 11px normal; n1 rgb(10, 0, 0) 0px normal; p3 rgb(0, 0, 1) 11px normal; \
        n2 rgb(10, 0, 0) 0px normal; q1 rgb(0, 0, 2) 0px 3px; q2 rgb(0, 0, 2) 0px 3px; far rgb(0, 0, 1) 0px normal; other \
        rgb(0, 0, 1) 12px normal";
    check_chrome(html, setup, "{ p1, p2, n1, p3, n2, q1, q2, far, other }", before, &steps);
}

/// Одна таблица в `adoptedStyleSheets` двух корней: `replaceSync` и `insertRule` меняют обе тени,
/// в том числе снятую и вставленную снова; документ и тень без таблицы — нет.
#[test]
fn sheet_adopted_by_two_roots_updates_both() {
    let html = "<!DOCTYPE html><style>p { margin: 0; color: rgb(0, 0, 1) }</style><p id=out>1</p><div id=h3></div>";
    let setup = "window.root = (e, s) => { e.attachShadow({ mode: 'open' }).innerHTML = s; return e.shadowRoot; }; window.mk = t => \
        document.createElement(t); window.c = new CSSStyleSheet(); c.replaceSync('p { color: rgb(20, 0, 0) } :host { \
        margin-left: 1px }'); window.h1 = mk('div'); window.h2 = mk('div'); window.a1 = root(h1, '<p>2</p>').firstChild; \
        window.a2 = root(h2, '<p>3</p>').firstChild; window.a3 = root(h3, '<p>4</p>').firstChild; \
        h1.shadowRoot.adoptedStyleSheets = [c]; h2.shadowRoot.adoptedStyleSheets = [c]";
    let steps = [
        (
            "document.body.append(h1); document.body.append(h2)",
            "h1 rgb(0, 0, 0) 1px normal; a1 rgb(20, 0, 0) 0px normal; h2 rgb(0, 0, 0) 1px normal; a2 rgb(20, 0, 0) 0px normal; out \
             rgb(0, 0, 1) 0px normal; a3 rgb(0, 0, 0) 0px normal",
        ),
        (
            "c.replaceSync('p { color: rgb(21, 0, 0); letter-spacing: 2px } :host { margin-left: 5px }')",
            "h1 rgb(0, 0, 0) 5px normal; a1 rgb(21, 0, 0) 0px 2px; h2 rgb(0, 0, 0) 5px normal; a2 rgb(21, 0, 0) 0px 2px; out \
             rgb(0, 0, 1) 0px normal; a3 rgb(0, 0, 0) 0px normal",
        ),
        (
            "c.insertRule('p { margin-left: 6px }', 1)",
            "h1 rgb(0, 0, 0) 5px normal; a1 rgb(21, 0, 0) 6px 2px; h2 rgb(0, 0, 0) 5px normal; a2 rgb(21, 0, 0) 6px 2px; out \
             rgb(0, 0, 1) 0px normal; a3 rgb(0, 0, 0) 0px normal",
        ),
        (
            "h1.remove(); c.replaceSync('p { color: rgb(22, 0, 0) } :host { margin-left: 7px }')",
            "h1   ; a1   ; h2 rgb(0, 0, 0) 7px normal; a2 rgb(22, 0, 0) 0px normal; out rgb(0, 0, 1) 0px normal; a3 rgb(0, 0, 0) \
             0px normal",
        ),
        (
            "document.body.prepend(h1)",
            "h1 rgb(0, 0, 0) 7px normal; a1 rgb(22, 0, 0) 0px normal; h2 rgb(0, 0, 0) 7px normal; a2 rgb(22, 0, 0) 0px normal; out \
             rgb(0, 0, 1) 0px normal; a3 rgb(0, 0, 0) 0px normal",
        ),
    ];
    let before = "h1   ; a1   ; h2   ; a2   ; out rgb(0, 0, 1) 0px normal; a3 rgb(0, 0, 0) 0px normal";
    check_chrome(html, setup, "{ h1, a1, h2, a2, out, a3 }", before, &steps);
}

/// `<style>` внутри `div` тени: область таблицы — весь корень (`p`, `:host`, `::slotted`), неявный
/// корень `@scope` — этот `div`; документ не задет.
#[test]
fn style_nested_in_shadow_element() {
    let html = "<!DOCTYPE html><style>p, b { margin: 0; color: rgb(0, 0, 1) }</style><p id=out>1</p><div id=h><span \
        id=l>2</span></div>";
    let setup = "window.root = (e, s) => { e.attachShadow({ mode: 'open' }).innerHTML = s; return e.shadowRoot; }; window.mk = t => \
        document.createElement(t); window.r = root(h, '<div><b>3</b></div><p>4</p><b>5</b><slot></slot>'); window.box = \
        r.querySelector('div'); window.b1 = r.querySelector('div b'); window.p1 = r.querySelector('p'); window.b2 = \
        r.querySelector('p + b'); window.st = mk('style'); st.textContent = 'p { color: rgb(30, 0, 0) } :host { \
        letter-spacing: 1px } ::slotted(span) { margin-left: 4px } @scope { b { color: rgb(31, 0, 0) } }'";
    let steps = [
        (
            "box.append(st)",
            "h rgb(0, 0, 0) 0px 1px; l rgb(0, 0, 0) 4px 1px; box rgb(0, 0, 0) 0px 1px; b1 rgb(31, 0, 0) 0px 1px; p1 rgb(30, 0, 0) \
             0px 1px; b2 rgb(0, 0, 0) 0px 1px; out rgb(0, 0, 1) 0px normal",
        ),
        (
            "out.before(mk('p')); box.prepend(mk('i'))",
            "h rgb(0, 0, 0) 0px 1px; l rgb(0, 0, 0) 4px 1px; box rgb(0, 0, 0) 0px 1px; b1 rgb(31, 0, 0) 0px 1px; p1 rgb(30, 0, 0) \
             0px 1px; b2 rgb(0, 0, 0) 0px 1px; out rgb(0, 0, 1) 0px normal",
        ),
        (
            "st.textContent = 'p { margin-left: 8px } @scope { b { margin-left: 9px } }'",
            "h rgb(0, 0, 0) 0px normal; l rgb(0, 0, 0) 0px normal; box rgb(0, 0, 0) 0px normal; b1 rgb(0, 0, 0) 9px normal; p1 \
             rgb(0, 0, 0) 8px normal; b2 rgb(0, 0, 0) 0px normal; out rgb(0, 0, 1) 0px normal",
        ),
        (
            "st.remove()",
            "h rgb(0, 0, 0) 0px normal; l rgb(0, 0, 0) 0px normal; box rgb(0, 0, 0) 0px normal; b1 rgb(0, 0, 0) 0px normal; p1 \
             rgb(0, 0, 0) 0px normal; b2 rgb(0, 0, 0) 0px normal; out rgb(0, 0, 1) 0px normal",
        ),
    ];
    let before = "h rgb(0, 0, 0) 0px normal; l rgb(0, 0, 0) 0px normal; box rgb(0, 0, 0) 0px normal; b1 rgb(0, 0, 0) 0px normal; p1 \
        rgb(0, 0, 0) 0px normal; b2 rgb(0, 0, 0) 0px normal; out rgb(0, 0, 1) 0px normal";
    check_chrome(html, setup, "{ h, l, box, b1, p1, b2, out }", before, &steps);
}

/// `@layer` с одинаковыми именами и разным порядком в двух тенях и в документе: вставка узла в одну
/// из них порядок слоёв не меняет ни в ней, ни в другой.
#[test]
fn layers_of_two_shadows_are_independent() {
    let html = "<!DOCTYPE html><style>@layer x, y; @layer y { p { margin: 0; color: rgb(0, 0, 1) } } @layer x { p { color: rgb(0, 0, \
        2) } }</style><p id=out>1</p><div id=h1></div><div id=h2></div>";
    let setup = "window.root = (e, s) => { e.attachShadow({ mode: 'open' }).innerHTML = s; return e.shadowRoot; }; window.mk = t => \
        document.createElement(t); window.r1 = root(h1, '<style>@layer x, y; @layer x { p { color: rgb(40, 0, 0); \
        margin-left: 1px } } @layer y { p { color: rgb(41, 0, 0) } }</style><div><p>2</p></div>'); window.r2 = root(h2, \
        '<style>@layer y, x; @layer x { p { color: rgb(42, 0, 0); margin-left: 2px } } @layer y { p { color: rgb(43, 0, 0); \
        letter-spacing: 3px } }</style><div><p>3</p></div>'); window.d1 = r1.querySelector('div'); window.d2 = \
        r2.querySelector('div'); window.a1 = d1.firstChild; window.a2 = d2.firstChild; window.m1 = mk('p'); window.m2 = \
        mk('p')";
    let steps = [
        (
            "d1.append(m1)",
            "a1 rgb(41, 0, 0) 1px normal; m1 rgb(41, 0, 0) 1px normal; a2 rgb(42, 0, 0) 2px 3px; m2   ; out rgb(0, 0, 1) 0px normal",
        ),
        (
            "d2.prepend(m2)",
            "a1 rgb(41, 0, 0) 1px normal; m1 rgb(41, 0, 0) 1px normal; a2 rgb(42, 0, 0) 2px 3px; m2 rgb(42, 0, 0) 2px 3px; out \
             rgb(0, 0, 1) 0px normal",
        ),
        (
            "m1.remove()",
            "a1 rgb(41, 0, 0) 1px normal; m1   ; a2 rgb(42, 0, 0) 2px 3px; m2 rgb(42, 0, 0) 2px 3px; out rgb(0, 0, 1) 0px normal",
        ),
        (
            "document.body.prepend(mk('p')); d1.prepend(m1)",
            "a1 rgb(41, 0, 0) 1px normal; m1 rgb(41, 0, 0) 1px normal; a2 rgb(42, 0, 0) 2px 3px; m2 rgb(42, 0, 0) 2px 3px; out \
             rgb(0, 0, 1) 0px normal",
        ),
    ];
    let before = "a1 rgb(41, 0, 0) 1px normal; m1   ; a2 rgb(42, 0, 0) 2px 3px; m2   ; out rgb(0, 0, 1) 0px normal";
    check_chrome(html, setup, "{ a1, m1, a2, m2, out }", before, &steps);
}

/// Чтение стиля при `@container`: `out` — вне контейнеров, `c` — контейнер (`::before` зависит от его
/// размера, сам стиль — нет), `d` — вложенный; в тени `#h` контейнер `#k` стоит над слотом `b`, слот
/// `a` и `f` — вне его, `s3` никуда не назначен.
const STYLE_READ: &str = "<!DOCTYPE html><style>body { margin: 0 } p, span { display: block; margin: 0 } #c { container: outer / inline-size; width: \
    400px } #d { container-type: size; width: 200px; height: 100px } .t { color: rgb(1, 1, 1); --x: base } .none { display: none \
    } .wide { width: 500px } @container (min-width: 300px) { .t { color: rgb(2, 2, 2); --x: wide } #c { letter-spacing: 9px } #d \
    { letter-spacing: 1px } #c::before, #d::before, .t::before { content: 'w'; color: rgb(3, 3, 3) } } @container (max-width: \
    250px) { .t { letter-spacing: 4px } #d::before, .t::before { word-spacing: 5px } }</style> <p id=out class=t></p><div \
    id=c><p id=in class=t></p><div id=d><p id=deep class=t></p></div></div> <div id=h><span id=s1 class=t slot=a></span><span \
    id=s2 class=t slot=b></span><span id=s3 class=t slot=zz></span></div>";
const STYLE_READ_SETUP: &str = "h.attachShadow({ mode: 'open' }).innerHTML = '<style>section { container-type: inline-size; width: 350px } b { display: \
    block; color: rgb(1, 1, 1) } @container (min-width: 300px) { b { color: rgb(4, 4, 4) } }</style><slot name=a></slot><section \
    id=k><slot name=b></slot><b id=e></b></section><b id=f></b>'; for (const n of ['k', 'e', 'f']) window[n] = \
    h.shadowRoot.getElementById(n); for (const n of ['out', 'c', 'in', 'd', 'deep', 'h', 's1', 's2', 's3']) window['_' + n] = \
    document.getElementById(n)";
/// `цвет,--x,letter-spacing`, у `::before` (`имя^`) ещё `,content,word-spacing`; `only` — читать одного.
const STYLE_READ_JS: &str = "(only => { const v = (n, e, p) => { const s = getComputedStyle(e, p); return n + ' ' + [s.color.replace(/rgb\\((\\d+),.*/, \
    '$1'), s.getPropertyValue('--x'), s.letterSpacing, ...(p ? [s.content, s.wordSpacing] : [])].join().replace(/px|normal|\"/g, \
    ''); }; const n = { out: _out, c: _c, in: _in, d: _d, deep: _deep, s1: _s1, s2: _s2, s3: _s3, e, f }; return \
    [...Object.keys(n), 'out^', 'c^', 'in^', 'd^', 's2^'].filter(k => !only || k === only).map(k => v(k, n[k.replace('^', '')], \
    k.endsWith('^') ? '::before' : undefined)).join('; '); })";
const STYLE_READ_BASE: &str = "out 1,base,; c 0,,; in 2,wide,; d 0,,1; deep 1,base,4; s1 1,base,; s2 2,wide,; s3 ,,; e 4,,; f 1,,; out^ 1,base,,none,0; c^ \
    3,,,w,0; in^ 3,wide,,w,0; d^ 0,,1,none,5; s2^ 3,wide,,w,0";
/// Правка и отличия от [`STYLE_READ_BASE`] после неё; снято с CfT 157 (там же правки подряд и свежая
/// страница дают одно и то же).
const STYLE_READ_STEPS: [(&str, &str); 29] = [
    ("_out.className = 't k'", ""),
    ("_c.style.width = '280px'", "in 1,base,; d 0,,; c^ 0,,,none,0; in^ 1,base,,none,0; d^ 0,,,none,5"),
    ("_c.style.width = ''", ""),
    ("_c.append(_out)", "out 2,wide,; out^ 3,wide,,w,0"),
    ("_d.append(_out)", "out 1,base,4; out^ 1,base,4,none,5"),
    ("document.body.prepend(_out)", ""),
    ("document.body.append(_in)", "in 1,base,; in^ 1,base,,none,0"),
    ("_c.prepend(_in)", ""),
    ("_c.style.containerType = 'normal'", "in 1,base,; d 0,,; c^ 0,,,none,0; in^ 1,base,,none,0; d^ 0,,,none,5"),
    ("_d.style.width = '320px'", "in 1,base,; d 0,,; deep 2,wide,; c^ 0,,,none,0; in^ 1,base,,none,0; d^ 3,,,w,0"),
    ("_d.style.width = ''", "in 1,base,; d 0,,; c^ 0,,,none,0; in^ 1,base,,none,0; d^ 0,,,none,5"),
    ("_c.style.containerType = ''", ""),
    ("_d.style.containerType = 'normal'", "deep 2,wide,1; d^ 3,,1,w,0"),
    ("_d.style.containerType = ''", ""),
    ("_deep.className = 't none'", ""),
    ("_deep.className = 't'", ""),
    ("_c.style.display = 'none'", "in 1,base,; d 0,,; deep 1,base,; c^ 0,,,none,0; in^ 1,base,,none,0; d^ 0,,,none,0"),
    ("_c.style.width = '200px'", "in 1,base,; d 0,,; deep 1,base,; c^ 0,,,none,0; in^ 1,base,,none,0; d^ 0,,,none,0"),
    ("_c.style.width = ''; _c.style.display = ''", ""),
    ("_s1.slot = 'b'", "s1 2,wide,"),
    ("_s1.slot = 'a'", ""),
    ("_s2.slot = 'zz'", "s2 ,,; s2^ ,,,,"),
    ("_s2.slot = 'b'", ""),
    ("k.style.width = '240px'", "s2 1,base,4; e 1,,; s2^ 1,base,4,none,5"),
    ("k.style.containerType = 'normal'", "s2 1,base,; e 1,,; s2^ 1,base,,none,0"),
    ("k.style.containerType = ''; k.style.width = ''", ""),
    ("document.body.style.containerType = 'inline-size'", "out 2,wide,; c 0,,9; in 2,wide,9; s1 2,wide,; f 4,,; out^ 3,wide,,w,0; c^ 3,,9,w,0; in^ 3,wide,9,w,0"),
    ("document.body.style.width = '260px'", ""),
    ("document.body.style.cssText = ''", ""),
];

fn style_read_want(changes: &str, only: &str) -> String {
    let name = |e: &str| e.split(' ').next().unwrap_or_default().to_owned();
    let changed: Vec<&str> = changes.split("; ").collect();
    let all = STYLE_READ_BASE.split("; ").filter(|e| only.is_empty() || name(e) == only);
    all.map(|e| changed.iter().find(|c| name(c) == name(e)).copied().unwrap_or(e)).collect::<Vec<_>>().join("; ")
}

/// Значения после каждой правки — как у Chrome: и когда читают всех подряд, и когда страница читает
/// только одного (раскладку за него никто не сделал).
#[test]
fn style_reads_match_chrome() {
    for only in ["", "out", "c", "in", "d", "deep", "s1", "s2", "s3", "e", "f", "out^", "c^", "in^", "d^", "s2^"] {
        let mut p = load_page(STYLE_READ);
        assert_eq!(ev(&mut p, &format!("{STYLE_READ_SETUP}; 0")), "0");
        let read = format!("{STYLE_READ_JS}('{only}')");
        assert_eq!(ev(&mut p, &read), style_read_want("", only));
        for (k, (step, changes)) in STYLE_READ_STEPS.iter().enumerate() {
            assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
            assert_eq!(ev(&mut p, &read), style_read_want(changes, only), "[{only}] {k}: {step}");
        }
    }
}

/// Стили и геометрия после тех же правок — как у заново загруженной страницы.
#[test]
fn style_reads_match_fresh_page() {
    let mut p = load_page(STYLE_READ);
    assert_eq!(ev(&mut p, &format!("{STYLE_READ_SETUP}; 0")), "0");
    let steps = STYLE_READ_STEPS.map(|(s, _)| (s, 0));
    for (k, (step, _)) in steps.iter().enumerate() {
        assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
        // Чтения без раскладки — до снимка с раскладкой.
        ev(&mut p, &format!("{STYLE_READ_JS}('out') + {STYLE_READ_JS}('f')"));
        let inc = geometry_snapshot(&mut p);
        let all = fresh_snapshot(STYLE_READ, STYLE_READ_SETUP, &steps[..=k]);
        assert!(inc == all, "{step}: {}", first_difference(&inc, &all));
    }
}

/// Blink `ElementLayoutUpgrade::ShouldUpgrade`: правка и чтение стиля раскладывают документ, только
/// когда над элементом (у псевдоэлемента — и он сам) есть контейнер размера.
#[test]
fn style_reads_outside_containers_do_not_lay_out() {
    let mut p = load_page(STYLE_READ);
    assert_eq!(ev(&mut p, &format!("{STYLE_READ_SETUP}; document.body.offsetWidth; 0")), "0");
    let mut series = |expr: &str| {
        let (r, n) = counted(&mut p, &format!("{{ let r = new Set; for (let i = 0; i < 10; i++) {{ _out.style.height = _in.style.height = \
            e.style.height = `${{i + 1}}px`; const s = getComputedStyle({expr}); r.add(s.color + s.getPropertyValue('--x')); }} [...r].join() }}"));
        (r, n)
    };
    let (outside, inside) = ("rgb(1, 1, 1)base", "rgb(2, 2, 2)wide");
    assert_eq!(series("_out"), (outside.into(), 0));
    assert_eq!(series("_out, '::before'"), (outside.into(), 0));
    assert_eq!(series("_s1"), (outside.into(), 0));
    assert_eq!(series("f"), ("rgb(1, 1, 1)".into(), 0));
    // Собственный стиль контейнера от его размера не зависит.
    assert_eq!(series("_c"), ("rgb(0, 0, 0)".into(), 0));
    assert_eq!(series("_in"), (inside.into(), 10));
    assert_eq!(series("_s2"), (inside.into(), 10));
    assert_eq!(series("e"), ("rgb(4, 4, 4)".into(), 10));
    assert_eq!(series("_c, '::before'"), ("rgb(3, 3, 3)".into(), 10));
    // Перенос внутрь и наружу, контейнер из предка: ответ на новое место.
    assert_eq!(counted(&mut p, "_c.append(_out); getComputedStyle(_out).color"), ("rgb(2, 2, 2)".into(), 1));
    assert_eq!(counted(&mut p, "document.body.prepend(_out); getComputedStyle(_out).color"), ("rgb(1, 1, 1)".into(), 0));
    assert_eq!(counted(&mut p, "document.body.style.containerType = 'inline-size'; getComputedStyle(_out).color"), ("rgb(2, 2, 2)".into(), 1));
    assert_eq!(counted(&mut p, "document.body.style.containerType = ''; getComputedStyle(_out).color"), ("rgb(1, 1, 1)".into(), 0));
    // Значение из раскладки её по-прежнему требует.
    assert_eq!(counted(&mut p, "_out.style.height = '33px'; getComputedStyle(_out).height"), ("33px".into(), 1));
}

/// Шрифты профиля — вход раскладки по значению: тот же профиль и другой с равными шрифтами её не
/// повторяют, с другими — повторяют, дальше — снова без повторов.
#[test]
fn equal_profile_fonts_reuse_layout() {
    let mut p = load();
    let with = |p: &mut Page, profile: &Arc<untra_profile::Profile>| {
        untra_dom::layout_profile_for_testing(Some(profile.clone()));
        let r = counted(p, "b.offsetWidth + c.offsetHeight * 0");
        untra_dom::layout_profile_for_testing(None);
        r
    };
    let same = Arc::new(profile(None));
    assert_eq!(with(&mut p, &same), ("100".into(), 0));
    assert_eq!(with(&mut p, &same), ("100".into(), 0));
    let mut other = profile(None);
    other.fonts.families.clear();
    let other = Arc::new(other);
    assert_eq!(with(&mut p, &other), ("100".into(), 1));
    assert_eq!(with(&mut p, &other), ("100".into(), 0));
    assert_eq!(with(&mut p, &same), ("100".into(), 1));
}
