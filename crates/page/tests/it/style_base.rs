#![forbid(unsafe_code)]
//! База таблицы `<style>` — базовый адрес документа при создании таблицы (Blink
//! `StyleEngine::CreateSheet`): `pushState` и `<base>` её не меняют, запросы не повторяются.
//! Ожидания — съёмка Chrome 157, верхний уровень и кадр `http` совпали во всех случаях.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const ORIGIN: &str = "http://127.0.0.1:8123";
const PUSH: &str = "history.pushState(1, '', '/p/q/')";
const LOADED: &str = "a=/dir/a.png c=/dir/i.png b=5px d=none/9px | /dir/imp.css /dir/a.png /dir/i.png";
const KEPT: &str = "a=/dir/a.png c=/dir/i.png b=5px d=none/9px |";
/// Новая таблица с новой базой: импорт ещё грузится.
const FRESH: &str = "a=/p/q/a.png c=none b=5px d=none/9px | /p/q/imp.css /p/q/a.png /p/q/i.png";

/// Страница `/dir/page.html`; `H` — разметка перед `<style id=s>`.
const PAGE: &str = r#"<!DOCTYPE html><meta charset=utf-8>H<style id=s>@import "imp.css";#a{background-image:url(a.png)}#b{width:5px}</style>
<style>div{height:9px;width:9px}</style><body><div id=a></div><div id=b></div><div id=c></div><div id=d></div><script>
const $ = i => document.getElementById(i), S = $('s');
const short = u => u.replaceAll(location.origin, '').replace(/url\("([^"]*)"\)/g, '$1');
const bg = e => short(getComputedStyle(e).backgroundImage);
const q = () => `a=${bg($('a'))} c=${bg($('c'))} b=${getComputedStyle($('b')).width} d=${bg($('d'))}/${getComputedStyle($('d')).width}`;
const add = (t, at = document.head) => { const s = document.createElement('style'); s.textContent = t; at.append(s); return s; };
</script>"#;

/// Отдаёт страницу, таблицы и изображения; журнал — пути запросов.
struct Net {
    page: String,
    log: Mutex<Vec<String>>,
}

impl ResourceLoader for Net {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        let (kind, body) = match path.rsplit('.').next() {
            Some("css") if path.ends_with("/kf.css") => ("text/css", "@keyframes k{to{opacity:0}}"),
            Some("css") => ("text/css", "#c{background-image:url(i.png)}"),
            Some("html") => ("text/html", &*self.page),
            _ => ("image/png", ""),
        };
        if matches!(path.rsplit('.').next(), Some("css" | "png")) {
            self.log.lock().unwrap().push(path);
        }
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), kind.into()), ("cache-control".into(), "max-age=1000".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Tainting::Basic,
        }));
    }
}

struct Doc {
    page: Page,
    net: Arc<Net>,
    place: &'static str,
}

impl Doc {
    fn new(frame: bool, head: &str) -> Doc {
        let html = PAGE.replacen("H<style", &format!("{head}<style"), 1);
        let net = Arc::new(Net { page: html.clone(), log: Mutex::default() });
        let (place, path, html) = match frame {
            true => ("кадр", "/host", "<!DOCTYPE html><iframe width=500 height=400 src=/dir/page.html></iframe>".to_owned()),
            false => ("верх", "/dir/page.html", html),
        };
        let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
        let mut profile = untra_profile::load(text).expect("пример профиля");
        profile.screen.refresh_rate = Some(60.0);
        let opts = LoadOptions {
            virtual_time: true,
            url: Some(Url::parse(&format!("{ORIGIN}{path}")).unwrap()),
            loader: Some(net.clone()),
            profile: Some(Arc::new(profile)),
            ..LoadOptions::DEFAULT
        };
        let page = Page::load_with(html.as_bytes(), opts).expect("загрузка");
        let mut doc = Doc { page, net, place };
        doc.idle();
        doc
    }

    fn idle(&mut self) {
        let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
        assert_eq!(self.page.run_until_idle(lim), RunOutcome::Idle);
    }

    /// Выполняет `act` в документе; итог — `show` сразу после него и запросы до
    /// простоя с двумя кадрами: изображения новых правил запрашивает обновление стиля в кадре.
    fn see(&mut self, act: &str, show: &str) -> String {
        let src = format!("(self.frames[0] ?? self).eval({:?})", format!("{act}; {show}"));
        let shown = self.page.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"));
        self.idle();
        self.page.evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(0))))").expect("кадры");
        self.idle();
        let log = std::mem::take(&mut *self.net.log.lock().unwrap());
        format!("{shown} | {}", log.join(" ")).trim_end().to_owned()
    }

    fn step(&mut self, act: &str, want: &str) {
        assert_eq!(self.see(act, "q()"), want, "{}: {act}", self.place);
    }
}

/// `steps` на верхнем уровне и в кадре.
fn both(head: &str, steps: &[(&str, &str)]) {
    for frame in [false, true] {
        let mut doc = Doc::new(frame, head);
        for (act, want) in steps {
            doc.step(act, want);
        }
    }
}

/// Набор таблиц пересобирается из-за соседней: вставка, `media`, `disabled`, правило, удаление.
#[test]
fn push_state_keeps_base_when_neighbour_changes() {
    let wide = "a=/dir/a.png c=/dir/i.png b=5px d=none/33px |";
    both("", &[
        ("", LOADED),
        (PUSH, KEPT),
        ("globalThis.n = add('#d{width:33px}')", wide),
        ("n.media = 'print'", KEPT),
        ("n.media = 'all'", wide),
        ("n.sheet.disabled = true", KEPT),
        ("n.sheet.disabled = false", wide),
        ("n.sheet.insertRule('#d{width:44px}', 1)", "a=/dir/a.png c=/dir/i.png b=5px d=none/44px |"),
        ("n.remove()", KEPT),
    ]);
}

/// Вставка и смена `<base>` таблиц не пересоздаёт.
#[test]
fn base_element_keeps_base() {
    both("", &[
        ("", LOADED),
        ("const b = document.createElement('base'); b.href = '/b1/'; document.head.prepend(b)", KEPT),
        ("add('#z{}')", KEPT),
    ]);
    let kept = "a=/b0/a.png c=/b0/i.png b=5px d=none/9px |";
    both("<base id=bb href=/b0/>", &[
        ("", &format!("{kept} /b0/imp.css /b0/a.png /b0/i.png")),
        ("$('bb').href = '/b2/'", kept),
        ("add('#z{}')", kept),
    ]);
}

/// Объект `sheet`, созданный до или после `pushState`, — та же таблица: правила, добавленные через
/// CSSOM, и выключение не теряются, база прежняя.
#[test]
fn cssom_keeps_base() {
    both("", &[
        ("", LOADED),
        ("globalThis.s0 = S.sheet; s0.insertRule('#d{width:77px}', 2)", "a=/dir/a.png c=/dir/i.png b=5px d=none/77px |"),
        (PUSH, "a=/dir/a.png c=/dir/i.png b=5px d=none/77px |"),
        ("add('#z{}'); if (S.sheet !== s0 || s0.cssRules.length !== 4) throw 1", "a=/dir/a.png c=/dir/i.png b=5px d=none/77px |"),
    ]);
    both("", &[
        ("", LOADED),
        (PUSH, KEPT),
        ("S.sheet.disabled = true", "a=none c=none b=9px d=none/9px |"),
        ("S.sheet.disabled = false", KEPT),
    ]);
    for frame in [false, true] {
        let mut doc = Doc::new(frame, "");
        doc.step("", LOADED);
        doc.step(PUSH, KEPT);
        doc.step("S.sheet.insertRule('#d{width:77px;background-image:url(d.png)}', 2)", "a=/dir/a.png c=/dir/i.png b=5px d=/dir/d.png/77px | /dir/d.png");
    }
}

/// Новая таблица — новая база: другой текст, повторная вставка, запись `type` прежним значением;
/// после записи `type` базу не меняет и следующий `pushState`.
#[test]
fn new_sheet_takes_current_base() {
    let acts = [
        "S.append(' ')",
        "S.firstChild.data += ' '",
        "const n = S.nextSibling; S.remove(); document.head.insertBefore(S, n)",
        "S.setAttribute('type', 'text/css')",
    ];
    for act in acts {
        both("", &[
            ("", LOADED),
            (PUSH, KEPT),
            ("S.media = 'all'", KEPT),
            (act, FRESH),
            ("history.pushState(1, '', '/z/')", "a=/p/q/a.png c=/p/q/i.png b=5px d=none/9px |"),
            ("add('#z{}')", "a=/p/q/a.png c=/p/q/i.png b=5px d=none/9px |"),
        ]);
        // Адрес сменился раньше, чем новую таблицу прочитали стили.
        both("", &[
            ("", LOADED),
            (&format!("{PUSH}; {act}; history.pushState(1, '', '/z/')"), FRESH),
        ]);
    }
}

/// Два `<style>` с одним текстом до и после `pushState`: у каждого своя база, удаление одного не
/// меняет другой.
#[test]
fn same_text_has_own_base() {
    for frame in [false, true] {
        let mut doc = Doc::new(frame, "");
        doc.step("", LOADED);
        let both = "a=/p/q/a.png c=/dir/i.png b=5px d=none/9px | /p/q/imp.css /p/q/a.png /p/q/i.png";
        doc.step(&format!("{PUSH}; globalThis.t = add(S.textContent)"), both);
        doc.step("t.remove()", KEPT);
        doc.step("document.head.append(t)", "a=/p/q/a.png c=/p/q/i.png b=5px d=none/9px |");
        doc.step("S.remove()", "a=/p/q/a.png c=/p/q/i.png b=5px d=none/9px |");
    }
}

/// `<style>` теневого корня: соседняя таблица корня базу не меняет, повторная вставка — меняет.
#[test]
fn shadow_style_keeps_base() {
    for frame in [false, true] {
        let mut doc = Doc::new(frame, "");
        doc.step("", LOADED);
        let mut step = |act: &str, want: &str| assert_eq!(doc.see(act, "bg(R.querySelector('p'))"), want, "{}: {act}", doc.place);
        let make = "globalThis.R = $('d').attachShadow({ mode: 'open' });
            R.innerHTML = '<style>p{background-image:url(s.png)}</style><p>x</p>'; globalThis.o = R.querySelector('style')";
        step(make, "/dir/s.png | /dir/s.png");
        step(PUSH, "/dir/s.png |");
        step("globalThis.n = add('p{width:5px}', R)", "/dir/s.png |");
        step("n.remove()", "/dir/s.png |");
        step("o.remove(); R.prepend(o)", "/p/q/s.png | /p/q/s.png");
    }
}

/// Атрибут вводит в набор таблицу с прежней базой: `@keyframes` из её импорта начинают анимацию в кадре,
/// импорт от новой базы не запрашивается, разборов после атрибута — `spent`: таблицу вне набора (`title`)
/// окно не хранит. Запись `type` создаёт таблицу с новой базой.
#[test]
fn attribute_enters_sheet_with_kept_base() {
    use untra_dom::sheet_parse_count_for_testing as parses;
    const BASE: &str = "$('bb').href = '/b2/'";
    let style = |attrs: &str| format!("<style id=k {attrs}>@import 'kf.css';#a{{animation:k 20ms}}</style>");
    let media = style("media=print");
    let title = format!("<style title=x>i{{color:red}}</style>{}", style("title=y"));
    let other = style("type=text/plain");
    let cases = [
        ("<base id=bb href=/b0/>", &media, BASE, "$('k').media = 'all'", "0 /b0/kf.css"),
        ("<base id=bb href=/b0/>", &title, BASE, "$('k').title = 'x'", "1 /b0/kf.css"),
        ("", &media, PUSH, "$('k').media = 'all'", "0 /dir/kf.css"),
        ("<base id=bb href=/b0/>", &other, BASE, "$('k').type = 'text/css'", "2 /b2/kf.css"),
    ];
    let mut got = Vec::new();
    let mut want = Vec::new();
    for frame in [false, true] {
        for (base, sheet, moved, enter, spent) in &cases {
            let mut doc = Doc::new(frame, &format!("{base}{sheet}"));
            let mut run = |js: &str| {
                let r = doc.page.evaluate(&format!("(self.frames[0] ?? self).eval({js:?})")).expect("шаг");
                doc.idle();
                r
            };
            run("globalThis.log = []; document.addEventListener('animationstart', e => log.push(e.target.id)); 0");
            run(&format!("{moved}; 0"));
            let before = parses();
            run(&format!("{enter}; 0"));
            let n = parses() - before;
            let log = run("log.join()");
            let imports: Vec<_> = doc.net.log.lock().unwrap().iter().filter(|u| u.ends_with("/kf.css")).cloned().collect();
            got.push(format!("{} {moved} {enter}: {log} {n} {}", doc.place, imports.join(" ")));
            want.push(format!("{} {moved} {enter}: a {spent}", doc.place));
        }
    }
    assert_eq!(got, want);
}
