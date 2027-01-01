#![forbid(unsafe_code)]
//! `color-scheme`: свойство, `<meta name=color-scheme>`, `light-dark()`, схема кадров, холст, полосы
//! окна и `prefers-color-scheme`. Страницы — `color_scheme.html`, эталон — `color_scheme.tsv`:
//! Chrome for Testing 157 (Windows 11, 800×600, DSF 1), среды: `native` — тёмная система без
//! переопределения, `light` и `dark` — `Emulation.setEmulatedMedia`. Строка `v` — ответ страницы,
//! `p` — точка снимка; `@` — страница и шаг. Страницы `ctl-*` (рисунок контролов) и `svgimg`
//! (svg-картинки) сняты, но не сверяются: отдельная задача. `n-site` пишет в `localStorage`: снята с
//! `https://example.test/`, у каждой среды чистый профиль. Сверка смены схемы со свежей загрузкой — без эталона
//! Chrome: оба ответа наши.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, Emulation, LoadOptions, Page, RunLimits, ScreenshotImage, ScreenshotParams, Url};

const LIMITS: RunLimits = RunLimits { max_tasks: 20_000, max_time: Duration::from_secs(20) };

fn features(mode: &str) -> Vec<(String, String)> {
    match mode {
        "native" => vec![],
        v => vec![("prefers-color-scheme".to_owned(), v.to_owned())],
    }
}

fn load(html: &str, mode: &str) -> Page {
    // Не `about:blank`: у него свой холст.
    load_at("https://example.test/", html, mode)
}

fn load_at(url: &str, html: &str, mode: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let metrics = DeviceMetrics { width: 800, height: 600, device_scale_factor: 1.0, ..Default::default() };
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: Some(Arc::new(profile)),
        emulation: Some(Emulation { device_metrics: Some(metrics), media_features: features(mode), ..Emulation::NONE }),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(LIMITS);
    settle(&mut p, 0);
    p
}

#[track_caller]
fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate_with(src, LIMITS).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn settle(p: &mut Page, wait: u32) {
    ev(p, &format!("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>setTimeout(r,{wait}))))"));
}

fn shot(p: &mut Page) -> ScreenshotImage {
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок")
}

fn px(s: &ScreenshotImage, x: f64, y: f64) -> String {
    if x < 0.0 || y < 0.0 || x >= f64::from(s.width) || y >= f64::from(s.height) {
        return "вне".into();
    }
    let i = ((y as u32 * s.width + x as u32) * 4) as usize;
    format!("{:02x}{:02x}{:02x}", s.rgba[i], s.rgba[i + 1], s.rgba[i + 2])
}

/// Страницы `color_scheme.html` по именам.
fn pages() -> BTreeMap<&'static str, String> {
    let mut parts = include_str!("color_scheme.html").split("=== ").skip(1).map(|s| s.split_once('\n').expect("имя страницы"));
    let (_, prelude) = parts.next().expect("общий блок");
    parts.map(|(name, body)| (name, body.replace("{{prelude}}", prelude))).collect()
}

/// `(шаг, вид, ключ)` → значение.
type Answers = BTreeMap<(u32, char, String), String>;

/// Эталон страницы в среде `mode`.
fn chrome(page: &str, mode: &str) -> Answers {
    let (mut on, mut step, mut out) = (false, 0, Answers::new());
    for l in include_str!("color_scheme.tsv").lines() {
        let c: Vec<&str> = l.splitn(4, '\t').collect();
        match c[..] {
            ["@", name, n] => (on, step) = (name == page, n.parse().expect("шаг")),
            [kind, modes, key, value] if on && modes.split(',').any(|m| m == mode) => {
                out.insert((step, kind.chars().next().expect("вид"), key.to_owned()), value.to_owned());
            }
            _ => {}
        }
    }
    out
}

/// Ответы `Q()` и точки `P()` текущего состояния страницы.
fn take(p: &mut Page, step: u32, out: &mut Answers) {
    let read = r"(()=>{const s=v=>String(v).replaceAll('\\','\\\\').replaceAll('\t','\\t').replaceAll('\n','\\n');
        const q=Q(),p=typeof P=='function'?P():[['canvas',500,500]];
        return [...Object.entries(q).map(([k,v])=>['v',s(k),s(v)]),...p.map(([k,x,y])=>['p',k,Math.floor(x)+','+Math.floor(y)])].map(l=>l.join('\t')).join('\n')})()";
    let rows = ev(p, read);
    let s = rows.contains("\np\t").then(|| shot(p));
    for l in rows.lines() {
        let c: Vec<&str> = l.splitn(3, '\t').collect();
        match c[..] {
            ["p", key, at] => {
                let (x, y) = at.split_once(',').expect("точка");
                let s = s.as_ref().expect("снимок");
                out.insert((step, 'p', format!("{key} {at}")), px(s, x.parse().expect("x"), y.parse().expect("y")));
            }
            [_, key, value] => drop(out.insert((step, 'v', key.to_owned()), value.to_owned())),
            _ => panic!("строка ответа {l:?}"),
        }
    }
}

fn ours(html: &str, mode: &str) -> Answers {
    let mut p = load(html, mode);
    let mut out = Answers::new();
    if ev(&mut p, "typeof PARTS") != "undefined" {
        let n: usize = ev(&mut p, "PARTS.length").parse().expect("число частей");
        for i in 0..n {
            let row = ev(&mut p, &format!(r"[PARTS[{i}],PART({i})].map(v=>String(v).replaceAll('\\','\\\\').replaceAll('\t','\\t').replaceAll('\n','\\n')).join('\t')"));
            let (key, value) = row.split_once('\t').expect("ответ части");
            out.insert((0, 'v', key.to_owned()), value.to_owned());
        }
        return out;
    }
    take(&mut p, 0, &mut out);
    let steps: u32 = ev(&mut p, "typeof STEPS=='undefined'?0:STEPS.length").parse().expect("число шагов");
    for i in 1..=steps {
        let step = |p: &mut Page, name: &str| ev(p, &format!("String(STEPS[{}].{name}??'')", i - 1));
        for name in ["pre", "media", "eval"] {
            let has = ev(&mut p, &format!("'{name}' in STEPS[{}]", i - 1)) == "true";
            let value = step(&mut p, name);
            match name {
                _ if !has => {}
                "media" => p.set_emulated_media("", features(&value)),
                _ => drop(ev(&mut p, &format!("{value};0"))),
            }
        }
        let wait = step(&mut p, "wait").parse().unwrap_or(0);
        settle(&mut p, wait);
        take(&mut p, i, &mut out);
    }
    out
}

/// Известные расхождения страницы: `(шаг, среда, вид, ключ)` из `color_scheme.debts.tsv`.
fn debts(page: &str) -> BTreeSet<(u32, String, char, String)> {
    include_str!("color_scheme.debts.tsv")
        .lines()
        .skip(1)
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|c| c[0] == page)
        .map(|c| (c[1].parse().expect("шаг"), c[2].to_owned(), c[3].chars().next().expect("вид"), c[4].to_owned()))
        .collect()
}

/// Все страницы с именем на `prefix` во всех средах эталона — как у Chrome; строка долга, которая
/// больше не расходится, — тоже ошибка.
#[track_caller]
fn check(prefixes: &[&str]) {
    let mut bad = vec![];
    let mut compared = 0;
    for (name, html) in pages().iter().filter(|(n, _)| prefixes.iter().any(|p| n.starts_with(p))) {
        let mut debts = debts(name);
        for mode in ["native", "light", "dark"] {
            let want = chrome(name, mode);
            if want.is_empty() {
                continue;
            }
            let got = ours(html, mode);
            compared += want.len();
            for ((step, kind, key), v) in &want {
                // Точка на другом месте — ответ с её именем и нашим местом.
                let moved = || {
                    let name = key.rsplit_once(' ').map_or("", |(n, _)| n);
                    let at = |k: &str| *kind == 'p' && k.rsplit_once(' ').is_some_and(|(n, _)| n == name);
                    let near: Vec<&str> = got.keys().filter(|(s, _, k)| s == step && at(k)).map(|(.., k)| k.as_str()).collect();
                    format!("нет ответа {near:?}")
                };
                let g = &got.get(&(*step, *kind, key.clone())).cloned().unwrap_or_else(moved);
                if g != v && !debts.remove(&(*step, mode.to_owned(), *kind, key.clone())) {
                    bad.push(format!("{name}\t{step}\t{mode}\t{kind}\t{key}\n    Chrome {v}\n    наше   {g}"));
                }
            }
        }
        bad.extend(debts.iter().map(|d| format!("{name}: лишняя строка долга {d:?}")));
    }
    assert!(compared > 0, "нет страниц {prefixes:?}");
    assert!(bad.is_empty(), "разошлось {} из {compared}:\n{}", bad.len(), bad[..bad.len().min(30)].join("\n"));
}

/// Разбор и сериализация свойства, наследование и `light-dark()`, в том числе в картинках.
#[test]
fn property_and_light_dark() {
    check(&["parse", "inherit", "ld"]);
}

/// `<meta name=color-scheme>`: какой берётся, что допускает `content`, вставка, удаление и правка.
#[test]
fn meta() {
    check(&["meta-", "n-"]);
}

/// Схема корня: цвет текста, холст, фон `<body>`, точечная смена.
#[test]
fn root_and_canvas() {
    check(&["root-"]);
}

/// `about:blank` верхнего уровня в тёмном окне тёмный и при светлом корне (`AdjustAboutBlankColorScheme`,
/// style_engine.cc:4785); снято у пустой страницы, точка 500,500.
#[test]
fn about_blank() {
    for (mode, want) in [("native", "121212"), ("light", "ffffff"), ("dark", "121212")] {
        let mut p = load_at("about:blank", "", mode);
        assert_eq!(px(&shot(&mut p), 500.0, 500.0), want, "{mode}");
    }
}

/// Какой адрес — `about:blank`, решает путь (`KURL::IsAboutBlankUrl`, kurl.cc:193): фрагмент и запрос не
/// мешают, в том числе фрагмент, поставленный страницей.
#[test]
fn about_blank_with_a_fragment_or_a_query() {
    for (url, want) in [
        ("about:blank", "121212"),
        ("about:blank#k", "121212"),
        ("about:blank?q", "121212"),
        ("about:blank?q#k", "121212"),
        ("about:srcdoc", "ffffff"),
        ("https://example.test/", "ffffff"),
        ("https://example.test/blank#k", "ffffff"),
    ] {
        for script in ["0", "location.hash = 'n'; 0"] {
            let mut p = load_at(url, "", "dark");
            assert_eq!(ev(&mut p, script), "0", "{url}");
            settle(&mut p, 0);
            assert_eq!(px(&shot(&mut p), 500.0, 500.0), want, "{url}: {script}");
        }
    }
}

/// Кадры: `prefers-color-scheme` по схеме владельца, холст, вложенные кадры, смена схемы владельца.
#[test]
fn frames() {
    check(&["frames", "nested"]);
}

/// Полосы окна и вложенных областей по схеме корня, `<meta>` и предпочтению.
#[test]
fn scrollbars() {
    check(&["scroll-"]);
}

/// Системные слова: стиль в каждой схеме, `<canvas>` и `OffscreenCanvas`.
#[test]
fn system_words() {
    check(&["sysc"]);
}

/// Стили браузера: цвета полей ввода, ссылок, `dialog`, `mark` и прочих в каждой схеме.
#[test]
fn user_agent_styles() {
    check(&["ua-"]);
}

/// Выделение без своих цветов.
#[test]
fn selection() {
    check(&["selection"]);
}

/// Порядок событий `change` в окне и кадрах при смене предпочтения.
#[test]
fn media_query_events() {
    check(&["mq"]);
}

const DYNAMIC: &str = r#"<!DOCTYPE html><html><head><meta charset=utf-8><meta name=color-scheme content="light">
<style id=st>
@property --reg{syntax:"<color>";inherits:true;initial-value:red}
body{margin:8px;font:16px/20px Ahem,monospace}
.p{background:Canvas;color:CanvasText;border:2px solid ButtonBorder;--c:light-dark(#010101,#020202);--reg:light-dark(#030303,#040404);width:120px;height:20px}
.p>b{color:var(--c);background-color:var(--reg)}
.g{width:120px;height:20px;background-image:linear-gradient(light-dark(red,lime),Canvas);box-shadow:0 0 0 2px light-dark(blue,yellow);outline:1px solid Field}
.i{width:120px;height:20px;background-image:light-dark(linear-gradient(red,red),linear-gradient(blue,blue))}
.b::before{content:"x";color:light-dark(#050505,#060606);background:color-mix(in srgb,Canvas,red)}
.s{overflow:scroll;width:80px;height:50px}.s>i{display:block;width:200px;height:200px}
.d{color-scheme:dark}.l{color-scheme:light}.x{color-scheme:light dark}
::selection{background:light-dark(#070707,#080808)}
@media(prefers-color-scheme:dark){.q{color:#0a0a0a}}
iframe{border:0;width:100px;height:40px}
</style></head><body>
<div id=o><div id=a><div class=p id=t1><b>x</b></div><div class=g></div><div class=i></div><div class=b><span class=q>x</span></div>
<div class=s><i></i></div><input value=x><select><option>x</select><textarea>x</textarea><button>x</button><a href=#q>x</a><mark>x</mark>
<iframe srcdoc="<!DOCTYPE html><style>body{color:light-dark(#0b0b0b,#0c0c0c)}@media(prefers-color-scheme:dark){html{background:#00f}}</style>x"></iframe>
<svg width=20 height=20><rect width=20 height=20 fill="light-dark(red,blue)" /></svg><div id=h></div></div>
<div class=d><div class=p><b>x</b></div></div></div>
<script>document.querySelector('#h').attachShadow({mode:'open'}).innerHTML='<style>:host{display:block;height:20px;background:Canvas}p{margin:0;color:light-dark(#0d0d0d,#0e0e0e)}</style><p>x</p>'</script>
</body></html>"#;

/// Цвета и картинки всех элементов, их псевдоэлементов, дерева тени и документа кадра.
const DUMP: &str = r"(()=>{const P=['color-scheme','color','background-color','background-image','border-top-color','outline-color','box-shadow','fill','caret-color','--c','--reg','width'],o=[];
const walk=(r,n)=>{const w=(r.ownerDocument||r).defaultView;for(const e of r.querySelectorAll('*')){for(const s of [null,'::before','::selection']){const c=w.getComputedStyle(e,s);o.push(n+e.tagName+(e.id&&'#'+e.id)+(s||'')+' '+P.map(p=>c.getPropertyValue(p)).join(' | '))}
if(e.shadowRoot)walk(e.shadowRoot,n+'shadow ');if(e.tagName=='IFRAME')walk(e.contentDocument,n+'frame ')}};walk(document,'');
o.push('mq '+matchMedia('(prefers-color-scheme:dark)').matches);return o.join('\n')})()";

fn state(p: &mut Page) -> (String, ScreenshotImage) {
    settle(p, 0);
    (ev(p, DUMP), shot(p))
}

/// Состояние после каждого шага — как у документа, загруженного сразу таким (`outerHTML` после шага).
#[track_caller]
fn dynamic(html: &str, steps: &[(Option<&str>, &str)]) {
    let mut p = load(html, "light");
    let mut mode = "light";
    let mut last = state(&mut p).0;
    for (media, js) in steps {
        if let Some(m) = media {
            mode = m;
            p.set_emulated_media("", features(m));
        }
        ev(&mut p, &format!("{js};0"));
        // Первым — снимок: чтение стилей не должно помогать рисованию.
        settle(&mut p, 0);
        let first = shot(&mut p);
        let (dump, image) = state(&mut p);
        let html = ev(&mut p, "'<!DOCTYPE html>'+document.documentElement.outerHTML");
        let (fresh, clean) = std::thread::scope(|s| s.spawn(|| state(&mut load(&html, mode))).join().expect("поток страницы"));
        let step = format!("{mode} {js}");
        assert_ne!(dump, last, "{step}: шаг ничего не меняет");
        let diff: Vec<String> = dump.lines().zip(fresh.lines()).filter(|(a, b)| a != b).take(8).map(|(a, b)| format!("{a}\n    свежая {b}")).collect();
        assert!(diff.is_empty(), "{step}:\n{}", diff.join("\n"));
        assert_eq!(dump.lines().count(), fresh.lines().count(), "{step}");
        for (name, s) in [("сразу", &first), ("после чтения", &image)] {
            assert_eq!((s.width, s.height), (clean.width, clean.height), "{step}");
            let at = s.rgba.chunks(4).zip(clean.rgba.chunks(4)).position(|(a, b)| a != b);
            let at = at.map(|i| (i as u32 % s.width, i as u32 / s.width));
            assert_eq!(at, None, "{step}: снимок {name} отличается от свежего");
        }
        last = dump;
    }
}

const META: &str = "document.querySelector('meta[name=color-scheme]')";

/// Правка `<meta>`: содержимое, имя, место, удаление с родителем.
#[test]
fn meta_change_is_a_fresh_load() {
    let meta = |rest: &str| format!("{META}{rest}");
    dynamic(
        DYNAMIC,
        &[
            (None, &meta(".content='dark'")),
            (None, &meta(".remove()")),
            (None, "document.head.insertAdjacentHTML('beforeend','<meta name=color-scheme content=dark>')"),
            (None, "document.head.insertAdjacentHTML('afterbegin','<meta name=color-scheme content=light>')"),
            (None, &meta(".name='x'")),
            (None, &meta(".removeAttribute('content')")),
            (None, &meta(".setAttribute('content','only dark')")),
            (None, "const h=document.createElement('head');h.append(document.querySelector('style'));document.head.replaceWith(h)"),
        ],
    );
}

/// Удаление поддерева с `<meta>` глубоко внутри и возврат его.
#[test]
fn meta_inside_a_removed_subtree() {
    dynamic(
        &DYNAMIC.replace("content=\"light\"", "content=\"\"").replace("<div id=o>", "<div id=k><p style=margin:0><i><meta name=color-scheme content=dark></i></p></div><div id=o>"),
        &[
            (None, "window.k=document.querySelector('#k');k.remove()"),
            (None, "document.body.append(k)"),
            (None, "k.firstChild.innerHTML=''"),
        ],
    );
}

/// Схема у предка: `style`, класс, таблица; корень.
#[test]
fn ancestor_change_is_a_fresh_load() {
    dynamic(
        DYNAMIC,
        &[
            (None, "document.querySelector('#o').style.colorScheme='dark'"),
            (None, "document.querySelector('#a').className='l'"),
            (None, "document.querySelector('#a').className=''"),
            (None, "document.querySelector('#o').style.colorScheme=''"),
            (None, "document.querySelector('#st').textContent+='#a{color-scheme:dark}'"),
            (None, "document.querySelector('#a').style.colorScheme='normal'"),
            (None, "document.documentElement.style.colorScheme='dark'"),
            (None, "document.body.style.colorScheme='light'"),
            (None, "document.documentElement.style.colorScheme=''"),
        ],
    );
}

/// Предпочтение: меняет `light dark` у страницы и у предка, но не одну схему.
#[test]
fn preference_change_is_a_fresh_load() {
    dynamic(
        DYNAMIC,
        &[
            (Some("dark"), ""),
            (None, &format!("{META}.content='light dark'")),
            (Some("light"), ""),
            (None, "document.querySelector('#a').className='x'"),
            (Some("dark"), ""),
            (None, "document.documentElement.style.colorScheme='only light'"),
            (Some("light"), ""),
            (Some("native"), ""),
        ],
    );
}

/// Печать прокрученного документа раскладывает окно с её средой раньше листов: схема владельца
/// оттуда в кадр не попадает — после печати он тот же, что у непрокрученного. Без эталона Chrome:
/// оба ответа наши.
#[test]
fn printing_scrolled_page_keeps_frame_scheme() {
    const HTML: &str = "<!DOCTYPE html><style>:root{color-scheme:light dark}#a{height:60px;overflow:auto}#a div,#z{height:2000px}</style><div id=a><div>one</div></div><iframe id=f srcdoc=\"<!DOCTYPE html><style>p{color:light-dark(red,lime)}:root{color-scheme:light dark}</style><p>in\"></iframe><div id=z>after</div>";
    let run = |scroll: &str| {
        let mut p = load(HTML, "native");
        let state = "[q.matches,f.contentWindow.getComputedStyle(f.contentDocument.querySelector('p')).color].join()";
        let before = ev(&mut p, &format!("var f=document.getElementById('f'),log=[],q=f.contentWindow.matchMedia('(prefers-color-scheme: dark)');q.onchange=e=>log.push(e.matches);f.contentWindow.addEventListener('afterprint',()=>log.push('>'+{state}));{scroll};{state}"));
        assert_eq!(before, "true,rgb(0, 255, 0)");
        settle(&mut p, 0);
        p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
        let now = ev(&mut p, state);
        settle(&mut p, 0);
        (now, ev(&mut p, state), ev(&mut p, "log.join(' ')"))
    };
    let still = run("0");
    assert_eq!((still.0.as_str(), still.1.as_str()), ("true,rgb(0, 255, 0)", "true,rgb(0, 255, 0)"));
    assert_eq!(run("document.getElementById('a').scrollTop=100"), still);
    assert_eq!(run("scrollTo(0,300)"), still);
}
