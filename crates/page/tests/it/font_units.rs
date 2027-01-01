//! Единицы шрифта `ex`/`ch`/`cap`/`ic`/`lh` и корневые вне каскада: медиа-среда (`matchMedia`)
//! и контейнерные запросы. Ожидания — свойства Blink 157, не снятые числа: `MediaValues`
//! считает единицы по шрифту начального стиля документа (media_values.cc:236-281), корневые —
//! те же (media_values_dynamic.cc:56-113), то есть ровно как у элемента со шрифтом и
//! `line-height` по умолчанию; контейнерные запросы — по шрифту и высоте строки контейнера
//! и корня (css_container_values.cc:44-106).
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{Destination, DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::Profile;

/// Профиль Linux: шрифты профиля есть на хосте ворот (DejaVu Sans; `1ch` = 1303/2048 em, как в
/// снятом в Chrome `style_wire::font_units`).
fn load(html: &str) -> Page {
    load_with(html, None)
}

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load_with(html: &str, loader: Option<Arc<dyn ResourceLoader>>) -> Page {
    load_profile(html, loader, profile())
}

fn load_profile(html: &str, loader: Option<Arc<dyn ResourceLoader>>, profile: Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader,
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

/// Для каждой единицы: размер `100<ед>` у элемента со стилем по умолчанию и граница
/// `matchMedia('(min-width: N<ед>)')` по обе стороны ширины окна.
const MEDIA_JS: &str = r#"(() => {
  const out = [];
  for (const u of ['ex', 'ch', 'cap', 'ic', 'lh', 'rex', 'rch', 'rcap', 'ric', 'rlh']) {
    const d = document.createElement('div');
    d.style.width = '100' + u;
    document.documentElement.appendChild(d);
    const size = parseFloat(getComputedStyle(d).width) / 100;
    d.remove();
    const n = innerWidth / size;
    const below = matchMedia(`(min-width: ${n * 0.999}${u})`).matches;
    const above = matchMedia(`(min-width: ${n * 1.001}${u})`).matches;
    out.push(`${u}:${below}:${above}`);
  }
  return out.join(' ');
})()"#;

#[test]
fn media_units_use_initial_font_metrics() {
    let mut p = load("<!DOCTYPE html><html style='margin:0'><body></body></html>");
    let got = p.evaluate(MEDIA_JS).expect("сценарий");
    assert_eq!(
        got,
        "ex:true:false ch:true:false cap:true:false ic:true:false lh:true:false \
         rex:true:false rch:true:false rcap:true:false ric:true:false rlh:true:false"
    );
}

/// Граница `matchMedia('(min-width: N<ед>)')` для каждой единицы — двоичным поиском.
const BOUNDS_JS: &str = r#"['ex', 'ch', 'cap', 'ic', 'lh', 'rex', 'rch', 'rcap', 'ric', 'rlh'].map(u => {
  let lo = 0, hi = 10000;
  for (let i = 0; i < 40; i++) {
    const m = (lo + hi) / 2;
    if (matchMedia(`(min-width: ${m}${u})`).matches) lo = m; else hi = m;
  }
  return lo.toFixed(3);
}).join(' ')"#;

/// Медиа-среда не зависит от стилей документа: `font-size`, `line-height` и `font-family`
/// корня меняют единицы элементов, но не медиазапросов (`StyleForViewport` — начальный стиль).
#[test]
fn media_units_ignore_document_root_style() {
    let mut p = load("<!DOCTYPE html><html><body></body></html>");
    let before = p.evaluate(BOUNDS_JS).expect("сценарий");
    p.evaluate("document.documentElement.style.cssText = 'font-size: 40px; line-height: 90px; font-family: monospace'")
        .expect("сценарий");
    let after = p.evaluate(BOUNDS_JS).expect("сценарий");
    assert_eq!(before, after);
}

/// `lh` в `@container` — высота строки контейнера, `rlh` — корня.
#[test]
fn container_lh_and_rlh_follow_container_and_root() {
    let mut p = load(
        "<!DOCTYPE html><html style='line-height: 10px'><style>
           #c { container-type: inline-size; width: 300px; line-height: 20px }
           #c2 { container-type: inline-size; width: 300px; font-size: 10px; line-height: 3 }
           @container (width > 14lh) { #a { order: 1 } }
           @container (width > 16lh) { #b { order: 1 } }
           @container (width > 29rlh) { #r1 { order: 1 } }
           @container (width > 31rlh) { #r2 { order: 1 } }
           @container (width > 9lh) { #n1 { order: 1 } }
           @container (width > 11lh) { #n2 { order: 1 } }
         </style><body>
         <div id=c><p id=a></p><p id=b></p><p id=r1></p><p id=r2></p></div>
         <div id=c2><p id=n1></p><p id=n2></p></div></body></html>",
    );
    let got = p
        .evaluate("['a','b','r1','r2','n1','n2'].map(i => getComputedStyle(document.getElementById(i)).order).join()")
        .expect("сценарий");
    assert_eq!(got, "1,0,1,0,1,0");
}

/// Пути запросов; ответ — пустой 200.
#[derive(Default)]
struct Log(Mutex<Vec<String>>);

impl ResourceLoader for Log {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.url.path().to_string());
        let ty = if request.destination == Destination::Script { "text/javascript" } else { "text/plain" };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), ty.into())],
            body: vec![],
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

/// Предзагрузка не берёт метрики шрифта (Blink `MediaValuesCached`, media_values_cached.cc:55-68;
/// html_preload_scanner.cc:1291, preload_helper.cc:147, 712): `1lh` = 1em, `1cap` = 16px, тогда как
/// `matchMedia` и `sizes` элемента считают по шрифту. Границы выбраны между двумя счётами.
#[test]
fn preload_uses_cached_font_units() {
    let log = Arc::new(Log::default());
    let mut p = load_with(
        "<!DOCTYPE html><html><head>\
         <link rel=preload as=fetch href=/p-lh media='(min-width: 57lh)'>\
         <link rel=preload as=fetch href=/p-cap media='(min-width: 60cap)'>\
         <link rel=preload as=image href=/p-x imagesizes='(min-width: 57lh) 100px, 2000px' \
               imagesrcset='/p-small 100w, /p-large 2000w'>\
         <link rel=modulepreload href=/m-lh media='(min-width: 57lh)'>\
         <link rel=modulepreload href=/m-cap media='(min-width: 60cap)'>\
         </head><body><img sizes='(min-width: 57lh) 100px, 2000px' srcset='/i-small 100w, /i-large 2000w'></body></html>",
        Some(log.clone()),
    );
    // Счёт по шрифту даёт обратное.
    let live = p
        .evaluate("[innerWidth, matchMedia('(min-width: 57lh)').matches, matchMedia('(min-width: 60cap)').matches].join()")
        .expect("сценарий");
    assert_eq!(live, "945,false,true");
    let mut got = log.0.lock().unwrap().clone();
    got.retain(|u| u != "/favicon.ico");
    got.sort();
    // `/i-small` — сканер, `/i-large` — сам элемент.
    assert_eq!(got, ["/i-large", "/i-small", "/m-lh", "/p-lh", "/p-small"]);
}

/// Документ для проверок среды: правила `@media` и единицы шрифта элемента.
const ENV_HTML: &str = "<!DOCTYPE html><style>
    @media (max-width: 800px) { #w { order: 1 } }
    @media (min-width: 60em) { #e { order: 1 } }
    @media (min-width: 100) { #q { order: 1 } }
    @media (min-width: 0) { #z { order: 1 } }
    #u { width: 10ch; height: 10ex }
  </style><body><div id=w></div><div id=e></div><div id=q></div><div id=z></div><div id=u></div></body>";

/// `order` четырёх правил, затем ширина `10ch`.
const ENV_JS: &str = "['w','e','q','z'].map(i => getComputedStyle(document.getElementById(i)).order).join() + '|' \
    + getComputedStyle(document.getElementById('u')).width";

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).expect("сценарий")
}

/// Чтения стиля, медиазапросов и геометрии при том же профиле настройки шрифтов и языка не копируют
/// (`untra_dom::font_key_count_for_testing` — число построенных ключей на потоке).
#[test]
fn style_reads_do_not_copy_font_profile() {
    use untra_dom::font_key_count_for_testing as keys;
    let mut p = load(ENV_HTML);
    eval(&mut p, ENV_JS);
    eval(&mut p, "document.body.offsetWidth");
    let before = keys();
    let widths = eval(
        &mut p,
        "(() => { const u = document.getElementById('u'), s = new Set(); \
          for (let i = 0; i < 50; i++) { u.style.height = i % 2 + 'ex'; u.className = 'c' + i; \
            s.add(getComputedStyle(u).width); u.offsetHeight; matchMedia('(min-width: ' + i + 'ch)').matches; } \
          const t = document.createElement('style'); t.textContent = '#u { width: 20ch }'; document.head.append(t); \
          getComputedStyle(u).width; return s.size; })()",
    );
    assert_eq!((widths.as_str(), keys() - before), ("1", 0));
}

/// Смена окна просмотра (DevTools, ADR 059) действует на следующем же чтении, в том числе после
/// смены режима причуд. Ненулевое число без единицы — не длина в обоих режимах (Blink
/// `FeatureWithValidLength`); сам признак режима проверяет `media_env_follows_quirks` крейта dom.
#[test]
fn media_env_follows_viewport_and_quirks() {
    let mut p = load(ENV_HTML);
    let first = eval(&mut p, ENV_JS);
    let ch = first.split('|').nth(1).expect("ширина").to_owned();
    // Окно 945px: 60em = 960px.
    assert_eq!(first, format!("0,0,0,1|{ch}"));
    let size = |width| DeviceMetrics { width, height: 600, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(size(700)).expect("параметры");
    assert_eq!(eval(&mut p, ENV_JS), format!("1,0,0,1|{ch}"));
    p.set_device_metrics_override(size(1000)).expect("параметры");
    assert_eq!(eval(&mut p, ENV_JS), format!("0,1,0,1|{ch}"));
    p.clear_device_metrics_override();
    assert_eq!(eval(&mut p, ENV_JS), first);
    let html = ENV_HTML.trim_start_matches("<!DOCTYPE html>").replace('\n', " ");
    eval(&mut p, &format!("document.open(); document.write(`{html}`); document.close(); document.compatMode"));
    assert_eq!(eval(&mut p, "document.compatMode"), "BackCompat");
    assert_eq!(eval(&mut p, ENV_JS), first);
    p.set_device_metrics_override(size(700)).expect("параметры");
    assert_eq!(eval(&mut p, ENV_JS), format!("1,0,0,1|{ch}"));
}

/// Страницы потока с разными профилями: каждая — со своими единицами шрифта, в том числе после
/// возврата к прежним настройкам.
#[test]
fn font_units_follow_profile() {
    let run = |size: u32| {
        let mut profile = profile();
        profile.fonts.default_sizes.standard = size;
        let mut p = load_profile(ENV_HTML, None, profile);
        (eval(&mut p, ENV_JS), eval(&mut p, "matchMedia('(min-width: 30em)').matches + ',' + matchMedia('(min-width: 40em)').matches"))
    };
    let normal = run(16);
    let large = run(32);
    // 945px: 30em/40em — 480/640 при 16px и 960/1280 при 32px.
    assert_eq!(normal.1, "true,true");
    assert_eq!(large.1, "false,false");
    assert_ne!(normal.0, large.0);
    assert_eq!(run(16), normal);
}

/// `width`/`height` внешнего `svg` — презентационные (svg_svg_element.cc:184): `em` — по шрифту
/// элемента, смена шрифта предка и атрибута меняет бокс; у внутреннего `svg` стиля нет.
/// 1.33 × 17 = 22.61 → 1447/64 (`LayoutUnit`).
#[test]
fn svg_root_size_in_font_units() {
    let mut p = load(
        "<!DOCTYPE html><div id=d style='font-size:17px'>\
         <svg id=s width='1.33em' height='2em' style='display:block'><svg id=i width='1em' height='1em'></svg></svg></div>",
    );
    let size = "(() => { const r = document.getElementById('s').getBoundingClientRect(); return r.width + ' ' + r.height; })()";
    assert_eq!(p.evaluate(size).expect("сценарий"), "22.609375 34");
    assert_eq!(p.evaluate("getComputedStyle(document.getElementById('i')).width").expect("сценарий"), "auto");
    p.evaluate("document.getElementById('d').style.fontSize = '10px'; ''").expect("сценарий");
    assert_eq!(p.evaluate(size).expect("сценарий"), "13.296875 20");
    p.evaluate("document.getElementById('s').setAttribute('width', '3em'); ''").expect("сценарий");
    assert_eq!(p.evaluate(size).expect("сценарий"), "30 20");
    p.evaluate("document.getElementById('s').setAttribute('width', '40'); ''").expect("сценарий");
    assert_eq!(p.evaluate(size).expect("сценарий"), "40 20");
}
