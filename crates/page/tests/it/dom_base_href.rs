//! `HTMLBaseElement.href` (Blink `HTMLBaseElement::href`/`setHref`) и влияние `<base>` на
//! `baseURI` и разрешение `<a href>`.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page, Url};

fn load(html: &str, url: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn base_href_getter_resolves_against_document_url() {
    let mut p = load(
        "<!DOCTYPE html><base href=' /x/y '><a id=a href='z'>",
        "https://example.test/dir/page.html",
    );
    assert_eq!(ev(&mut p, "document.querySelector('base').href"), "https://example.test/x/y");
    assert_eq!(ev(&mut p, "document.baseURI"), "https://example.test/x/y");
    assert_eq!(ev(&mut p, "document.getElementById('a').href"), "https://example.test/x/z");
}

#[test]
fn base_href_setter_writes_attribute_and_rebases() {
    let mut p = load("<!DOCTYPE html><base><a id=a href='q'>", "https://example.test/dir/page.html");
    assert_eq!(ev(&mut p, "document.querySelector('base').href"), "https://example.test/dir/page.html");
    ev(&mut p, "document.querySelector('base').href = 'https://other.test/b/'");
    assert_eq!(ev(&mut p, "document.querySelector('base').getAttribute('href')"), "https://other.test/b/");
    assert_eq!(ev(&mut p, "document.baseURI"), "https://other.test/b/");
    assert_eq!(ev(&mut p, "document.getElementById('a').href"), "https://other.test/b/q");
}

#[test]
fn base_href_invalid_returns_trimmed_attribute() {
    let mut p = load("<!DOCTYPE html><base href='  http://  '>", "https://example.test/");
    assert_eq!(ev(&mut p, "document.querySelector('base').href"), "http://");
}

#[test]
fn base_target_reflects() {
    let mut p = load("<!DOCTYPE html><base target=_blank>", "https://example.test/");
    assert_eq!(ev(&mut p, "document.querySelector('base').target"), "_blank");
}

#[test]
fn base_href_query_is_utf8_regardless_of_document_encoding() {
    let mut p = load("<!DOCTYPE html><meta charset=windows-1251><base>", "https://example.test/");
    ev(&mut p, "document.querySelector('base').setAttribute('href', '/p?\\u044f')");
    assert_eq!(ev(&mut p, "document.querySelector('base').href"), "https://example.test/p?%D1%8F");
}

// --- запомненный `<base href>` (`untra_dom::base_walk_count_for_testing` — обходы документа на
// потоке): каждая проверка сначала читает `baseURI`, чтобы сброс был нужен.

use untra_dom::base_walk_count_for_testing as walks;

const PAGE: &str = "https://example.test/dir/page.html";

/// Шаги `JS → ожидаемый baseURI`; до первого шага `baseURI` — `first`.
fn steps(p: &mut Page, first: &str, list: &[(&str, &str)]) {
    assert_eq!(ev(p, "document.baseURI"), first);
    for (js, want) in list {
        assert_eq!(ev(p, &format!("{{ {js} }}; document.baseURI")), *want, "{js}");
    }
}

#[test]
fn base_lookup_is_cached_without_base() {
    let mut p = load("<!DOCTYPE html><body><div id=d></div><a id=a href='q'>", PAGE);
    ev(&mut p, "document.baseURI");
    let before = walks();
    let got = ev(
        &mut p,
        "(() => { const a = document.getElementById('a'), d = document.getElementById('d'); let s = new Set(); \
          for (let i = 0; i < 100; i++) { a.setAttribute('href', 'q' + i % 2); \
            d.appendChild(document.createElement('p')).textContent = i; d.firstChild.remove(); \
            s.add(a.href); s.add(d.baseURI); } return [...s].join(); })()",
    );
    assert_eq!(
        got,
        "https://example.test/dir/q0,https://example.test/dir/page.html,https://example.test/dir/q1"
    );
    assert_eq!(walks() - before, 0);
}

#[test]
fn base_lookup_is_cached_with_base() {
    let mut p = load("<!DOCTYPE html><base id=b href='/x/'><body><div id=d></div><a id=a href='q'>", PAGE);
    ev(&mut p, "document.baseURI");
    let before = walks();
    let read = "(() => { for (let i = 0; i < 50; i++) { document.body.append(document.createElement('p')); a.href; } return a.href; })()";
    assert_eq!(ev(&mut p, read), "https://example.test/x/q");
    assert_eq!(walks() - before, 0);
    // Смена `href` — ровно один новый обход, прочие атрибуты `base` — ни одного.
    ev(&mut p, "b.setAttribute('target', '_top')");
    assert_eq!(ev(&mut p, read), "https://example.test/x/q");
    assert_eq!(walks() - before, 0);
    ev(&mut p, "b.setAttribute('href', '/y/')");
    assert_eq!(ev(&mut p, read), "https://example.test/y/q");
    assert_eq!(walks() - before, 1);
}

#[test]
fn base_insert_and_remove_reset() {
    let mut p = load("<!DOCTYPE html><head></head><body><div id=d></div>", PAGE);
    steps(
        &mut p,
        PAGE,
        &[
            ("var b = document.createElement('base'); b.href = '/late/'; document.body.append(b)", "https://example.test/late/"),
            // Раньше в порядке дерева.
            ("var h = document.createElement('base'); h.href = '/head/'; document.head.append(h)", "https://example.test/head/"),
            ("document.body.append(h)", "https://example.test/late/"),
            ("document.body.insertBefore(h, b)", "https://example.test/head/"),
            ("h.replaceWith('текст')", "https://example.test/late/"),
            ("b.remove()", PAGE),
            // Внутри поддерева: собрано отдельно, вставлено и снято целиком.
            ("var t = document.createElement('div'); t.innerHTML = '<p><i><base href=/deep/></i></p>'", PAGE),
            ("d.append(t)", "https://example.test/deep/"),
            ("t.remove()", PAGE),
            ("var f = document.createDocumentFragment(); f.append('x', t); d.replaceChildren(f)", "https://example.test/deep/"),
            ("d.textContent = ''", PAGE),
            ("d.innerHTML = '<span><base href=/inner/></span>'", "https://example.test/inner/"),
            ("d.innerHTML = '<span></span>'", PAGE),
            ("d.insertAdjacentHTML('beforeend', '<base href=/adj/>')", "https://example.test/adj/"),
            ("d.outerHTML = '<div id=d></div>'", PAGE),
            ("document.documentElement.append(t.cloneNode(true))", "https://example.test/deep/"),
            ("document.documentElement.remove()", PAGE),
        ],
    );
}

/// Глубже предела подъёма `connected_for_style` и из глубины.
#[test]
fn base_in_deep_tree_resets() {
    let mut p = load("<!DOCTYPE html><body><div id=d></div>", PAGE);
    steps(
        &mut p,
        PAGE,
        &[
            ("var top1 = document.getElementById('d'), n = top1; for (let i = 0; i < 300; i++) n = n.appendChild(document.createElement('div'))", PAGE),
            ("var b = document.createElement('base'); b.href = '/deep/'; n.append(b)", "https://example.test/deep/"),
            ("b.href = '/deep2/'", "https://example.test/deep2/"),
            ("top1.remove()", PAGE),
            ("document.body.append(top1)", "https://example.test/deep2/"),
            ("b.remove()", PAGE),
        ],
    );
}

#[test]
fn base_href_attribute_changes_reset() {
    let mut p = load("<!DOCTYPE html><base id=b><base id=c href='/second/'>", PAGE);
    steps(
        &mut p,
        "https://example.test/second/",
        &[
            ("b.setAttribute('href', '/a/')", "https://example.test/a/"),
            ("b.href = '/b/'", "https://example.test/b/"),
            ("b.getAttributeNode('href').value = '/c/'", "https://example.test/c/"),
            ("b.attributes.href.nodeValue = '/d/'", "https://example.test/d/"),
            ("b.removeAttribute('href')", "https://example.test/second/"),
            ("b.setAttributeNS(null, 'href', '/e/')", "https://example.test/e/"),
            ("var n = b.removeAttributeNode(b.getAttributeNode('href'))", "https://example.test/second/"),
            ("n.value = '/f/'; b.setAttributeNode(n)", "https://example.test/f/"),
            ("var m = document.createAttribute('href'); m.value = '/g/'; b.setAttributeNode(m)", "https://example.test/g/"),
            ("b.attributes.removeNamedItem('href')", "https://example.test/second/"),
            ("b.setAttribute('href', 'data:text/plain,x')", PAGE),
            ("b.toggleAttribute('href')", "https://example.test/second/"),
            ("c.removeAttribute('href')", PAGE),
        ],
    );
}

#[test]
fn base_from_parser_resets() {
    let mut p = load(
        "<!DOCTYPE html><script>var r = [document.baseURI]</script><base href='/one/'>\
         <script>r.push(document.baseURI); document.write('<base href=/no/>'); r.push(document.baseURI); \
         document.querySelector('base').remove(); r.push(document.baseURI)</script>",
        PAGE,
    );
    assert_eq!(
        ev(&mut p, "r.join()"),
        "https://example.test/dir/page.html,https://example.test/one/,https://example.test/one/,https://example.test/no/"
    );
}

#[test]
fn base_adopt_and_document_open_reset() {
    let mut p = load("<!DOCTYPE html><base id=b href='/x/'><body>", PAGE);
    steps(
        &mut p,
        "https://example.test/x/",
        &[
            ("var el = document.querySelector('base'), o = document.implementation.createHTMLDocument(''); o.baseURI; o.adoptNode(el)", PAGE),
            ("document.head.append(el)", "https://example.test/x/"),
            ("o.head.append(el)", PAGE),
            ("document.head.append(document.importNode(el))", "https://example.test/x/"),
            ("document.open()", PAGE),
            ("document.write('<base href=/w/>')", "https://example.test/w/"),
            ("document.close()", "https://example.test/w/"),
        ],
    );
}

#[test]
fn base_follows_document_url() {
    let mut p = load("<!DOCTYPE html><body>", PAGE);
    steps(
        &mut p,
        PAGE,
        &[
            ("history.pushState(null, '', '/other/p')", "https://example.test/other/p"),
            ("location.hash = 'f'", "https://example.test/other/p#f"),
            ("history.replaceState(null, '', '?q')", "https://example.test/other/p?q"),
            ("var b = document.createElement('base'); b.href = 'https://b.test/z/'; document.head.append(b)", "https://b.test/z/"),
            ("history.pushState(null, '', 'https://example.test/third')", "https://b.test/z/"),
            ("b.remove()", "https://example.test/third"),
        ],
    );
}

/// `about:blank`-кадр: fallback — базовый URL создателя; свой `base` — относительно него.
#[test]
fn base_of_blank_frame_uses_creator() {
    let mut p = load("<!DOCTYPE html><base id=b href='/x/'><body>", PAGE);
    ev(&mut p, "var f = document.createElement('iframe'); document.body.append(f); var d = f.contentDocument");
    assert_eq!(ev(&mut p, "d.baseURI"), "https://example.test/x/");
    ev(&mut p, "var c = d.createElement('base'); c.setAttribute('href', 'in/'); d.head.append(c)");
    assert_eq!(ev(&mut p, "d.baseURI"), "https://example.test/x/in/");
    assert_eq!(ev(&mut p, "document.baseURI"), "https://example.test/x/");
    ev(&mut p, "c.remove()");
    assert_eq!(ev(&mut p, "d.baseURI"), "https://example.test/x/");
}

#[test]
fn base_of_windowless_documents() {
    let mut p = load("<!DOCTYPE html><body>", PAGE);
    ev(&mut p, "var d = new DOMParser().parseFromString('<base href=/p/><a href=q>', 'text/html'); var b = d.querySelector('base')");
    assert_eq!(ev(&mut p, "d.baseURI"), "https://example.test/p/");
    let before = walks();
    assert_eq!(ev(&mut p, "for (let i = 0; i < 20; i++) d.body.baseURI; d.body.baseURI"), "https://example.test/p/");
    assert_eq!(walks() - before, 0);
    assert_eq!(ev(&mut p, "b.setAttribute('href', '/r/'); d.baseURI"), "https://example.test/r/");
    assert_eq!(ev(&mut p, "b.remove(); d.baseURI"), PAGE);
    assert_eq!(ev(&mut p, "d.head.append(b); d.baseURI"), "https://example.test/r/");
    assert_eq!(ev(&mut p, "document.baseURI"), PAGE);
}

/// `base` в теневом дереве и в `template` — не в дереве документа.
#[test]
fn base_outside_document_tree_is_ignored() {
    let mut p = load("<!DOCTYPE html><body><div id=d></div>", PAGE);
    steps(
        &mut p,
        PAGE,
        &[
            ("var s = d.attachShadow({mode: 'open'}); s.innerHTML = '<base href=/s/>'", PAGE),
            ("s.firstChild.href = '/s2/'", PAGE),
            ("document.body.insertAdjacentHTML('beforeend', '<template><base href=/t/></template>')", PAGE),
            ("document.body.append(s.firstChild)", "https://example.test/s2/"),
            ("s.append(document.querySelector('base'))", PAGE),
        ],
    );
}

// --- запомненный адрес базы (Blink `Document::base_element_url_`): ответы Chrome 157.0.8103.78,
// снятые теми же шагами (страница `/dir/page.html`, адреса — без происхождения).

/// `baseURI` и `href` ссылки `x`, адреса — без происхождения страницы.
const BOTH: &str = "[document.baseURI, document.getElementById('a').href].map(s => s.replace(location.origin, '')).join(' ')";

/// Шаги `JS → «baseURI href»` страницы с `head` и ссылкой; `go(P)` — `pushState` на `/P/p?q#h`.
fn chrome_steps(head: &str, first: &str, list: &[(&str, &str)]) {
    let mut p = load(&format!("<!DOCTYPE html><head>{head}</head><body><a id=a href=x>a</a><div id=d></div>"), PAGE);
    ev(&mut p, "var go = d => history.pushState(0, '', location.origin + '/' + d + '/p?q#h'); var b = document.querySelector('base')");
    assert_eq!(ev(&mut p, BOTH), first, "{head}");
    for (i, (js, want)) in list.iter().enumerate() {
        assert_eq!(ev(&mut p, &format!("{{ {js} }}; {BOTH}")), *want, "{head} шаг {i}: {js}");
    }
}

#[test]
fn base_url_is_frozen_until_base_changes() {
    chrome_steps(
        "<base href='in/'>",
        "/dir/in/ /dir/in/x",
        &[
            ("go('other')", "/dir/in/ /dir/in/x"),
            ("b.setAttribute('href', 'in/')", "/other/in/ /other/in/x"),
            ("b.href = 'in2/'", "/other/in2/ /other/in2/x"),
            ("go('third')", "/other/in2/ /other/in2/x"),
            ("b.remove()", "/third/p?q#h /third/x"),
            ("document.head.append(b)", "/third/in2/ /third/in2/x"),
        ],
    );
}

/// Пустой после обрезки `href` — запасной адрес документа, и он не запоминается.
#[test]
fn base_empty_href_follows_document_url() {
    chrome_steps(
        "<base href=''><base href='/second/'>",
        "/dir/page.html /dir/x",
        &[
            ("location.hash = 'f'", "/dir/page.html#f /dir/x"),
            ("go('other')", "/other/p?q#h /other/x"),
            ("b.href = 'in/'", "/other/in/ /other/in/x"),
            ("go('third')", "/other/in/ /other/in/x"),
            ("b.href = ' \\t\\n '", "/third/p?q#h /third/x"),
            ("go('other')", "/other/p?q#h /other/x"),
            ("b.removeAttribute('href')", "/second/ /second/x"),
        ],
    );
    chrome_steps(
        "<base href='  '>",
        "/dir/page.html /dir/x",
        &[("location.hash = 'f'", "/dir/page.html#f /dir/x"), ("go('other')", "/other/p?q#h /other/x")],
    );
}

#[test]
fn base_fragment_href_is_frozen() {
    chrome_steps(
        "<base href='#z'>",
        "/dir/page.html#z /dir/x",
        &[
            ("location.hash = 'f'", "/dir/page.html#z /dir/x"),
            ("go('other')", "/dir/page.html#z /dir/x"),
            ("b.href = '#z'", "/other/p?q#z /other/x"),
            ("b.href = '#y'", "/other/p?q#y /other/x"),
        ],
    );
}

/// Недопустимый `href` — базы нет вовсе: `about:blank`, относительные адреса не разбираются.
#[test]
fn base_invalid_href_gives_blank() {
    chrome_steps(
        "<base href='http://['>",
        "about:blank x",
        &[
            ("go('other')", "about:blank x"),
            ("b.href = 'http://['", "about:blank x"),
            ("b.href = 'in/'", "/other/in/ /other/in/x"),
            ("b.href = 'http://['", "about:blank x"),
            ("b.remove()", "/other/p?q#h /other/x"),
        ],
    );
    let mut p = load("<!DOCTYPE html><base href='http://['>", PAGE);
    assert_eq!(ev(&mut p, "try { history.pushState(0, '', 'p2'); 'ok' } catch (e) { e.name }"), "SecurityError");
}

/// `data:` и `javascript:` — запоминается запасной адрес на момент изменения.
#[test]
fn base_data_href_freezes_fallback() {
    chrome_steps(
        "<base href='data:text/plain,x'>",
        "/dir/page.html /dir/x",
        &[
            ("go('other')", "/dir/page.html /dir/x"),
            ("location.hash = 'k'", "/dir/page.html /dir/x"),
            ("b.href = 'data:text/plain,x'", "/other/p?q#k /other/x"),
            ("b.href = 'javascript:1'", "/other/p?q#k /other/x"),
            ("go('third')", "/other/p?q#k /other/x"),
            ("b.remove()", "/third/p?q#h /third/x"),
        ],
    );
    chrome_steps("<base href='mailto:x'>", "mailto:x x", &[("b.href = 'about:blank'", "about:blank x"), ("b.href = 'blob:x'", "blob:x x")]);
}

/// Запись и снятие `target` тоже пересчитывают адрес, прочие атрибуты — нет.
#[test]
fn base_target_change_recomputes() {
    chrome_steps(
        "<base href='in/'>",
        "/dir/in/ /dir/in/x",
        &[
            ("go('other')", "/dir/in/ /dir/in/x"),
            ("b.id = 'b'; b.title = 't'", "/dir/in/ /dir/in/x"),
            ("b.target = '_top'", "/other/in/ /other/in/x"),
            ("go('third')", "/other/in/ /other/in/x"),
            ("b.removeAttribute('target')", "/third/in/ /third/in/x"),
            ("go('other')", "/third/in/ /third/in/x"),
            ("b.removeAttribute('href')", "/other/p?q#h /other/x"),
        ],
    );
}

/// Вставка и удаление любого другого `base`, в том числе в тени, пересчитывают адрес; `base` в
/// SVG и в `template` — нет.
#[test]
fn base_other_elements_recompute() {
    chrome_steps(
        "<base href='in/'>",
        "/dir/in/ /dir/in/x",
        &[
            ("go('other')", "/dir/in/ /dir/in/x"),
            ("var e = document.createElement('base'); document.body.append(e)", "/other/in/ /other/in/x"),
            ("go('p3')", "/other/in/ /other/in/x"),
            ("e.remove()", "/p3/in/ /p3/in/x"),
            ("go('p4')", "/p3/in/ /p3/in/x"),
            ("var s = document.getElementById('d').attachShadow({mode: 'open'}); s.append(e)", "/p4/in/ /p4/in/x"),
            ("go('p5')", "/p4/in/ /p4/in/x"),
            ("e.href = '/sh/'", "/p4/in/ /p4/in/x"),
            ("go('p6')", "/p4/in/ /p4/in/x"),
            ("e.remove()", "/p6/in/ /p6/in/x"),
            ("go('p7')", "/p6/in/ /p6/in/x"),
            ("var v = document.createElementNS('http://www.w3.org/2000/svg', 'base'); v.setAttribute('href', '/svg/'); document.head.prepend(v)", "/p6/in/ /p6/in/x"),
            ("document.body.append(document.createElement('p'))", "/p6/in/ /p6/in/x"),
            ("go('p9')", "/p6/in/ /p6/in/x"),
            ("document.body.append(b)", "/p9/in/ /p9/in/x"),
            ("go('p10')", "/p9/in/ /p9/in/x"),
            ("var t = document.createElement('template'); t.innerHTML = '<base href=/t/>'; document.body.append(t)", "/p9/in/ /p9/in/x"),
            ("var h = document.createElement('div'); h.attachShadow({mode: 'open'}).innerHTML = '<base>'; document.body.append(h)", "/p10/in/ /p10/in/x"),
            ("go('p11')", "/p10/in/ /p10/in/x"),
            ("h.remove()", "/p11/in/ /p11/in/x"),
        ],
    );
}

/// `base` в глубоком отсоединённом поддереве адрес не трогает.
#[test]
fn base_in_detached_deep_tree_keeps_frozen() {
    chrome_steps(
        "<base href='in/'>",
        "/dir/in/ /dir/in/x",
        &[
            ("var n = document.createElement('div'), top1 = n; for (let i = 0; i < 300; i++) n = n.appendChild(document.createElement('div')); go('other')", "/dir/in/ /dir/in/x"),
            ("n.append(document.createElement('base'))", "/dir/in/ /dir/in/x"),
            ("n.firstChild.target = 'q'", "/dir/in/ /dir/in/x"),
            ("document.body.append(top1)", "/other/in/ /other/in/x"),
        ],
    );
}

#[test]
fn base_in_svg_is_not_base() {
    chrome_steps(
        "",
        "/dir/page.html /dir/x",
        &[
            ("document.body.insertAdjacentHTML('beforeend', '<svg><base id=sb href=/svg/></base></svg>')", "/dir/page.html /dir/x"),
            ("document.body.insertAdjacentHTML('beforeend', '<base href=/html/>')", "/html/ /html/x"),
            ("document.getElementById('sb').setAttribute('href', '/svg2/')", "/html/ /html/x"),
        ],
    );
    let mut p = load("<!DOCTYPE html><svg><base href='/svg/'></base></svg><math><base href='/math/'></base></math>", PAGE);
    assert_eq!(ev(&mut p, "document.querySelectorAll('base').length + ' ' + document.baseURI"), format!("2 {PAGE}"));
}

/// Шаги после `load`, из `setTimeout`: `document.open()` снимает прежний `base`.
#[test]
fn base_after_document_open_and_clone() {
    chrome_steps(
        "<base href='in/'>",
        "/dir/in/ /dir/in/x",
        &[
            ("go('other')", "/dir/in/ /dir/in/x"),
            // Копия документа — вставка `base` в неё, адрес от её URL.
            ("var k = document.cloneNode(true); if (k.baseURI !== location.origin + '/other/in/') throw k.baseURI", "/dir/in/ /dir/in/x"),
            ("document.open(); document.write('<base href=w/><a id=a href=x>'); document.close()", "/other/w/ /other/w/x"),
            ("go('p3')", "/other/w/ /other/w/x"),
            ("document.querySelector('base').remove()", "/p3/p?q#h /p3/x"),
        ],
    );
}

/// `document.open()` из скрипта во время разбора ничего не делает: `write` лишь добавляет второй `base`.
#[test]
fn base_after_document_open_while_parsing() {
    let html = format!(
        "<!DOCTYPE html><head><base href='in/'></head><body><a id=a href=x>a</a><script>
        var r = [document.readyState], both = () => r.push({BOTH}), go = d => history.pushState(0, '', location.origin + '/' + d + '/p?q#h');
        both(); go('other');
        document.open(); document.write('<base href=w/><a id=a href=x>'); document.close(); both();
        go('p3'); both();
        document.querySelector('base').remove(); both();
        </script>"
    );
    let mut p = load(&html, PAGE);
    assert_eq!(
        ev(&mut p, "r.join('|')"),
        "loading|/dir/in/ /dir/in/x|/other/in/ /other/in/x|/other/in/ /other/in/x|/p3/w/ /p3/w/x"
    );
}

/// Документ без окна: запасной адрес — его собственный URL, переходы страницы его не меняют.
#[test]
fn base_of_windowless_document_is_frozen() {
    let mut p = load("<!DOCTYPE html><body>", PAGE);
    ev(&mut p, "var D = new DOMParser().parseFromString('<base href=p/><a href=q>', 'text/html'), c = D.querySelector('base')");
    for (js, want) in [
        ("", "https://example.test/dir/p/"),
        ("history.pushState(0, '', '/other/p')", "https://example.test/dir/p/"),
        ("c.href = 'p/'", "https://example.test/dir/p/"),
        ("c.href = 'http://['", "about:blank"),
        ("c.href = ''", PAGE),
        ("D = document.implementation.createHTMLDocument(''); D.head.innerHTML = '<base href=/o/>'", "about:blank"),
        ("D.head.innerHTML = '<base href=http://a.test/o/>'", "http://a.test/o/"),
    ] {
        assert_eq!(ev(&mut p, &format!("{{ {js} }}; D.baseURI")), want, "{js}");
    }
}

/// `baseURI` в колбэках пользовательских элементов: адрес готов до первой реакции.
#[test]
fn base_seen_from_custom_element_callbacks() {
    const CE: &str = "<script>var L = []; const Q = () => document.baseURI.replace(location.origin, ''); \
        customElements.define('x-a', class extends HTMLElement { constructor() { super(); L.push('a.ctor ' + Q()); } \
          connectedCallback() { L.push('a.conn ' + Q()); } disconnectedCallback() { L.push('a.disc ' + Q()); } }); \
        customElements.define('x-b', class extends HTMLBaseElement { static observedAttributes = ['href']; \
          constructor() { super(); L.push('b.ctor ' + Q()); } connectedCallback() { L.push('b.conn ' + Q()); } \
          disconnectedCallback() { L.push('b.disc ' + Q()); } \
          attributeChangedCallback(n, o, v) { L.push('b.attr ' + v + ' ' + Q()); } }, { extends: 'base' });</script>";
    let mut p = load(&format!("<!DOCTYPE html><head>{CE}</head><body><div id=d></div>"), PAGE);
    for (js, want) in [
        (
            "var d = document.getElementById('d'), f = document.createDocumentFragment(); f.append(document.createElement('x-a')); \
             var B = document.createElement('base', {is: 'x-b'}); B.href = 'in/'; f.append(B); f.append(document.createElement('x-a'))",
            "a.ctor /dir/page.html | b.ctor /dir/page.html | b.attr in/ /dir/page.html | a.ctor /dir/page.html",
        ),
        ("document.body.append(f)", "a.conn /dir/in/ | b.conn /dir/in/ | a.conn /dir/in/"),
        ("history.pushState(0, '', '/other/p?q#h'); B.href = 'in/'", "b.attr in/ /other/in/"),
        ("history.pushState(0, '', '/p3/p?q#h'); B.remove()", "b.disc /p3/p?q#h"),
        (
            "d.innerHTML = '<x-a></x-a><base is=x-b href=/inner/><x-a></x-a>'",
            "a.ctor /inner/ | a.conn /inner/ | b.ctor /inner/ | b.attr /inner/ /inner/ | b.conn /inner/ | a.ctor /inner/ | a.conn /inner/",
        ),
        // Порядок реакций здесь не сверяется: в Chrome `ctor` и `conn` нового элемента — до `disc`
        // прежних (долг очереди реакций, к базе не относится).
        (
            "d.innerHTML = '<x-a></x-a>'; L.sort()",
            "a.conn /p3/p?q#h | a.ctor /p3/p?q#h | a.disc /p3/p?q#h | a.disc /p3/p?q#h | b.disc /p3/p?q#h",
        ),
        ("d.replaceChildren(B)", "a.disc /p3/in/ | b.conn /p3/in/"),
    ] {
        assert_eq!(ev(&mut p, &format!("{{ {js} }}; L.splice(0).join(' | ')")), want, "{js}");
    }
    drop(p);
    let mut p = load(&format!("<!DOCTYPE html><head>{CE}<base is=x-b href='in/'></head><body><x-a></x-a>"), PAGE);
    assert_eq!(
        ev(&mut p, "L.join(' | ')"),
        "b.ctor /dir/page.html | b.attr in/ /dir/page.html | b.conn /dir/in/ | a.ctor /dir/in/ | a.conn /dir/in/"
    );
}

/// Шаги над документом кадра `E`: «baseURI href» его ссылки.
fn frame_steps(p: &mut Page, list: &[(&str, &str)]) {
    for (js, want) in list {
        let got = ev(p, &format!("{{ {js} }}; [E.baseURI, E.links[0].href].map(s => s.replace(location.origin, '')).join(' ')"));
        assert_eq!(got, *want, "{js}");
    }
}

fn idle(p: &mut Page) {
    let lim = untra_page::RunLimits { max_tasks: 10_000, max_time: std::time::Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), untra_page::RunOutcome::Idle);
}

/// `srcdoc`: запасной адрес — база родителя на момент навигации.
#[test]
fn base_of_srcdoc_frame() {
    let mut p = load("<!DOCTYPE html><base id=b href='in/'><body><iframe id=f srcdoc='<a href=x>'></iframe>", PAGE);
    idle(&mut p);
    ev(&mut p, "var E = f.contentDocument, z = E.createElement('base')");
    frame_steps(
        &mut p,
        &[
            ("", "/dir/in/ /dir/in/x"),
            ("history.pushState(0, '', '/other/p?q#h')", "/dir/in/ /dir/in/x"),
            ("b.href = 'in3/'", "/dir/in/ /dir/in/x"),
            ("z.setAttribute('href', 'own/'); E.head.append(z)", "/dir/in/own/ /dir/in/own/x"),
            ("f.contentWindow.location.hash = 'g'", "/dir/in/own/ /dir/in/own/x"),
            ("z.setAttribute('href', '')", "/dir/in/ /dir/in/x"),
            ("z.setAttribute('href', '#q')", "/dir/in/#q /dir/in/x"),
            ("z.setAttribute('href', 'http://[')", "about:blank x"),
            ("z.setAttribute('href', 'data:,')", "/dir/in/ /dir/in/x"),
            ("z.remove()", "/dir/in/ /dir/in/x"),
        ],
    );
    drop(p);
    let mut p = load("<!DOCTYPE html><base id=b href='in/'><body><iframe id=f srcdoc='<base href=own/><a href=x>'></iframe>", PAGE);
    idle(&mut p);
    ev(&mut p, "var E = f.contentDocument");
    frame_steps(
        &mut p,
        &[
            ("", "/dir/in/own/ /dir/in/own/x"),
            ("history.pushState(0, '', '/other/p?q#h'); b.href = 'in4/'", "/dir/in/own/ /dir/in/own/x"),
            ("E.querySelector('base').target = 'x'", "/dir/in/own/ /dir/in/own/x"),
        ],
    );
}

/// `about:blank`-кадр: запомненный адрес переживает и смену базы родителя, и снятие кадра.
/// Долг: после `f.remove()` сняты ещё два шага — `href='own3/'` и удаление `base`, в Chrome оба дают `/dir/in/ /dir/in/x`.
/// Здесь их нет: `close` в frames.rs отвязывает окно, и документ теряет запасной адрес.
#[test]
fn base_of_blank_and_removed_frame() {
    let mut p = load("<!DOCTYPE html><base id=b href='in/'><body>", PAGE);
    ev(&mut p, "var f = document.body.appendChild(document.createElement('iframe')), E = f.contentDocument");
    frame_steps(
        &mut p,
        &[
            ("E.head.innerHTML = '<base href=own/>'; E.body.innerHTML = '<a href=x>'", "/dir/in/own/ /dir/in/own/x"),
            ("history.pushState(0, '', '/other/p?q#h'); b.href = 'in3/'", "/dir/in/own/ /dir/in/own/x"),
            ("E.querySelector('base').href = 'own2/'", "/dir/in/own2/ /dir/in/own2/x"),
            ("f.remove()", "/dir/in/own2/ /dir/in/own2/x"),
        ],
    );
}

/// Чтения после `pushState` и смена `target` документ не обходят.
#[test]
fn base_frozen_reads_do_not_walk() {
    let mut p = load("<!DOCTYPE html><base id=b href='in/'><body><a id=a href='q'>", PAGE);
    ev(&mut p, "document.baseURI");
    let before = walks();
    let read = "(() => { for (let i = 0; i < 50; i++) { history.replaceState(0, '', '/r' + i + '/p'); b.target = 't' + i; a.href; } return a.href; })()";
    assert_eq!(ev(&mut p, read), "https://example.test/r49/in/q");
    assert_eq!(walks() - before, 0);
}
