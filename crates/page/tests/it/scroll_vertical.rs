//! Область прокрутки при начале содержимого справа или снизу: `scrollWidth`/`scrollHeight`, пределы
//! `scrollLeft`/`scrollTop`, место первого ребёнка и `client*` во всех режимах письма и
//! направлениях. Ожидания сняты Chrome 157.0.8103.78 linux64 (`tools/chrome`, `--headless
//! --window-size=1200,800`, полосы 15 px) тем же сценарием [`PROBE`]; числа не вычислены нами.

use std::sync::Arc;
use untra_page::{LoadOptions, Page};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    // Окно и полосы — как у Chrome, с которого сняты ожидания.
    (profile.screen.window.inner_width, profile.screen.window.inner_height) = (1200, 657);
    profile.screen.scrollbar_thickness = 15;
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Расхождения строк `имя: значения` с ожиданием.
fn compare(got: &str, want: &str) {
    let (got, want): (Vec<_>, Vec<_>) = (got.trim().lines().collect(), want.trim().lines().collect());
    assert_eq!(got.len(), want.len(), "число строк: {got:?}");
    let bad: Vec<String> = got
        .iter()
        .zip(&want)
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("есть  {g}\nнужно {w}"))
        .collect();
    assert!(bad.is_empty(), "не совпало {} из {}:\n{}", bad.len(), want.len(), bad.join("\n"));
}

/// Между случаями — раскладка без контейнера: смещение прокрутки в `dom` хранится по номеру узла, и
/// без неё новый контейнер на том же номере начинал бы со смещения удалённого (у Chrome — с нуля).
#[test]
fn containers() {
    let mut p = load(
        "<!DOCTYPE html><style>body{margin:8px}\
         #c{position:relative;width:100px;height:100px;overflow:hidden}\
         .s{width:120px;height:120px;flex:none}\
         .a{position:absolute;width:50px;height:50px}</style><body><div id=h></div>",
    );
    let got = ev(&mut p, &format!("{PROBE}\nrun()"));
    compare(&got, CONTAINERS);
}

/// Документ: режим у `html` или у `body` (окно берёт его у `body`), flex у `html` и у `body`.
/// Пределы прокрутки — от размера окна, поэтому сверяются сторона начала и длина прокрутки.
#[test]
fn documents() {
    let mut got = Vec::new();
    for line in DOCUMENTS.trim().lines() {
        let (name, _) = line.split_once(": ").expect("имя");
        let parts: Vec<&str> = name.split(' ').collect();
        let css = match parts[..] {
            ["flex", "colrev", _] => "display:flex;flex-direction:column-reverse".to_owned(),
            ["flex", "rowrev", _] => "display:flex;flex-direction:row-reverse".to_owned(),
            [mode, dir, _] => format!("writing-mode:{mode};direction:{dir}"),
            _ => unreachable!("{name}"),
        };
        let (html, body) = if name.ends_with("html") { (css.as_str(), "") } else { ("", css.as_str()) };
        let mut p = load(&format!(
            "<!DOCTYPE html><html style='{html}'><body style='margin:8px;{body}'>\
             <div id=k style='width:3000px;height:2000px;flex:none'></div>"
        ));
        got.push(format!("{name}: {}", ev(&mut p, DOCUMENT)));
    }
    compare(&got.join("\n"), DOCUMENTS);
}

const DOCUMENT: &str = r#"{
  let e = document.scrollingElement, w = e.scrollWidth, h = e.scrollHeight;
  let side = (lo, hi, len) => lo == 0 && hi == len ? 'start' : lo == -len && hi == 0 ? 'end' : lo + '..' + hi;
  scrollTo(-1e6, -1e6); let lo = [scrollX, scrollY];
  scrollTo(1e6, 1e6); let hi = [scrollX, scrollY];
  w + 'x' + h + ' ' + side(lo[0], hi[0], w - e.clientWidth) + ' ' + side(lo[1], hi[1], h - e.clientHeight)
}"#;

const DOCUMENTS: &str = "\
horizontal-tb ltr html: 3008x2016 start start
horizontal-tb ltr body: 3008x2016 start start
horizontal-tb rtl html: 3008x2016 end start
horizontal-tb rtl body: 3008x2016 end start
vertical-rl ltr html: 3016x2008 end start
vertical-rl ltr body: 3016x2008 end start
vertical-rl rtl html: 3016x2008 end end
vertical-rl rtl body: 3016x2008 end end
vertical-lr ltr html: 3016x2008 start start
vertical-lr ltr body: 3016x2008 start start
vertical-lr rtl html: 3016x2008 start end
vertical-lr rtl body: 3016x2008 start end
sideways-rl ltr html: 3016x2008 end start
sideways-rl ltr body: 3016x2008 end start
sideways-rl rtl html: 3016x2008 end end
sideways-rl rtl body: 3016x2008 end end
sideways-lr ltr html: 3016x2008 start end
sideways-lr ltr body: 3016x2008 start end
sideways-lr rtl html: 3016x2008 start start
sideways-lr rtl body: 3016x2008 start start
flex colrev html: 3008x2016 start start
flex rowrev body: 1185x2016 start start";

const PROBE: &str = r#"
function measure(c, first) {
  var r = [c.scrollWidth, c.scrollHeight];
  var a = c.getBoundingClientRect(), b = first.getBoundingClientRect();
  var at = [b.left - a.left, b.top - a.top];
  c.scrollLeft = -1e6; c.scrollTop = -1e6; var lo = [c.scrollLeft, c.scrollTop];
  c.scrollLeft = 1e6; c.scrollTop = 1e6; var hi = [c.scrollLeft, c.scrollTop];
  return r.join('x') + ' ' + lo[0] + '..' + hi[0] + ' ' + lo[1] + '..' + hi[1] + ' @' + at.join(',') + ' c' + c.clientLeft + ',' + c.clientTop + ',' + c.clientWidth + ',' + c.clientHeight;
}
var one = '<div class="k" style="width:300px;height:400px"></div>';
var three = '<div class="k s"></div><div class="k s"></div><div class="k s"></div>';
var cases = {
  block: ['', one],
  padding: ['padding:1px 2px 4px 8px;border:solid;border-width:3px 5px 7px 9px', one],
  margins: ['padding:1px 2px 4px 8px', '<div class="k" style="width:300px;height:400px;margin:10px 20px 30px 40px"></div>'],
  blocks: ['', three],
  inline: ['line-height:0;font-size:0', '<span class="k" style="display:inline-block;width:300px;height:400px"></span>'],
  absneg: ['', '<div class="k a" style="left:-70px;top:-60px"></div>'],
  abspos: ['', '<div class="k a" style="left:150px;top:170px"></div>'],
  absnegx: ['', '<div class="k a" style="left:-30px;top:20px"></div>'],
  absnegy: ['', '<div class="k a" style="left:20px;top:-30px"></div>'],
  absfar: ['', '<div class="k a" style="left:-70px;top:20px"></div>'],
  relneg: ['', '<div class="k" style="width:50px;height:50px;position:relative;left:-30px;top:-20px"></div>'],
  nested: ['', '<div style="width:50px;height:50px"><div class="k" style="width:300px;height:400px"></div></div>'],
  bars: ['overflow:auto', one],
  barsx: ['overflow:auto', '<div class="k" style="width:300px;height:50px"></div>'],
  barsy: ['overflow:auto', '<div class="k" style="width:50px;height:400px"></div>'],
  row: ['display:flex', three],
  rowrev: ['display:flex;flex-direction:row-reverse', three],
  col: ['display:flex;flex-direction:column', three],
  colrev: ['display:flex;flex-direction:column-reverse;padding:1px 2px 4px 8px', three],
  rowwrap: ['display:flex;flex-wrap:wrap', three],
  rowwraprev: ['display:flex;flex-wrap:wrap-reverse;align-content:flex-start', three],
  rowrevwraprev: ['display:flex;flex-flow:row-reverse wrap-reverse;align-content:flex-start', three],
  colwraprev: ['display:flex;flex-flow:column wrap-reverse;align-content:flex-start', three],
  colrevwraprev: ['display:flex;flex-flow:column-reverse wrap-reverse;align-content:flex-start;padding:1px 2px 4px 8px', three],
  colrevabs: ['display:flex;flex-direction:column-reverse', '<div class="k a" style="left:20px;top:-30px"></div>'],
  grid: ['display:grid;grid-template:120px 120px/130px 130px;padding:1px 2px 4px 8px', '<div class="k"></div><div></div><div></div><div></div>'],
  gridend: ['display:grid;grid-template:120px/130px;place-content:end', '<div class="k"></div>'],
  negmargin: ['padding:1px 2px 4px 8px', '<div class="k" style="width:300px;height:400px;margin:-70px -60px -50px -40px"></div>'],
  negmarginflex: ['display:flex;padding:1px 2px 4px 8px', '<div class="k" style="width:300px;height:400px;flex:none;margin:-70px -60px -50px -40px"></div>'],
  negmargingrid: ['display:grid;padding:1px 2px 4px 8px', '<div class="k" style="width:300px;height:400px;margin:-70px -60px -50px -40px"></div>'],
  visible: ['overflow:visible;padding:1px 2px 4px 8px;border:solid;border-width:3px 5px 7px 9px', one],
  visibleneg: ['overflow:visible', '<div class="k a" style="left:-70px;top:-60px"></div>'],
  visiblerev: ['overflow:visible;display:flex;flex-direction:row-reverse', three]
};
var modes = ['horizontal-tb', 'vertical-rl', 'vertical-lr', 'sideways-rl', 'sideways-lr'];
function run() {
  var out = [], host = document.getElementById('h');
  for (var n in cases) for (var m of modes) for (var d of ['ltr', 'rtl']) {
    host.textContent = ''; host.offsetTop;
    host.innerHTML = '<div id="c" style="writing-mode:' + m + ';direction:' + d + ';' + cases[n][0] + '">' + cases[n][1] + '</div>';
    out.push(n + ' ' + m + ' ' + d + ': ' + measure(host.firstChild, host.querySelector('.k')));
  }
  return out.join('\n');
}
"#;

const CONTAINERS: &str = "\
block horizontal-tb ltr: 300x400 0..200 0..300 @0,0 c0,0,100,100
block horizontal-tb rtl: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
block vertical-rl ltr: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
block vertical-rl rtl: 300x400 -200..0 -300..0 @-200,-300 c0,0,100,100
block vertical-lr ltr: 300x400 0..200 0..300 @0,0 c0,0,100,100
block vertical-lr rtl: 300x400 0..200 -300..0 @0,-300 c0,0,100,100
block sideways-rl ltr: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
block sideways-rl rtl: 300x400 -200..0 -300..0 @-200,-300 c0,0,100,100
block sideways-lr ltr: 300x400 0..200 -300..0 @0,-300 c0,0,100,100
block sideways-lr rtl: 300x400 0..200 0..300 @0,0 c0,0,100,100
padding horizontal-tb ltr: 310x405 0..200 0..300 @17,4 c9,3,110,105
padding horizontal-tb rtl: 310x405 -200..0 0..300 @-183,4 c9,3,110,105
padding vertical-rl ltr: 310x405 -200..0 0..300 @-183,4 c9,3,110,105
padding vertical-rl rtl: 310x405 -200..0 -300..0 @-183,-296 c9,3,110,105
padding vertical-lr ltr: 310x405 0..200 0..300 @17,4 c9,3,110,105
padding vertical-lr rtl: 310x405 0..200 -300..0 @17,-296 c9,3,110,105
padding sideways-rl ltr: 310x405 -200..0 0..300 @-183,4 c9,3,110,105
padding sideways-rl rtl: 310x405 -200..0 -300..0 @-183,-296 c9,3,110,105
padding sideways-lr ltr: 310x405 0..200 -300..0 @17,-296 c9,3,110,105
padding sideways-lr rtl: 310x405 0..200 0..300 @17,4 c9,3,110,105
margins horizontal-tb ltr: 370x445 0..260 0..340 @48,11 c0,0,110,105
margins horizontal-tb rtl: 370x445 -260..0 0..340 @-212,11 c0,0,110,105
margins vertical-rl ltr: 370x445 -260..0 0..340 @-212,11 c0,0,110,105
margins vertical-rl rtl: 370x445 -260..0 -340..0 @-212,-329 c0,0,110,105
margins vertical-lr ltr: 370x445 0..260 0..340 @48,11 c0,0,110,105
margins vertical-lr rtl: 370x445 0..260 -340..0 @48,-329 c0,0,110,105
margins sideways-rl ltr: 370x445 -260..0 0..340 @-212,11 c0,0,110,105
margins sideways-rl rtl: 370x445 -260..0 -340..0 @-212,-329 c0,0,110,105
margins sideways-lr ltr: 370x445 0..260 -340..0 @48,-329 c0,0,110,105
margins sideways-lr rtl: 370x445 0..260 0..340 @48,11 c0,0,110,105
blocks horizontal-tb ltr: 120x360 0..20 0..260 @0,0 c0,0,100,100
blocks horizontal-tb rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
blocks vertical-rl ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
blocks vertical-rl rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
blocks vertical-lr ltr: 360x120 0..260 0..20 @0,0 c0,0,100,100
blocks vertical-lr rtl: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
blocks sideways-rl ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
blocks sideways-rl rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
blocks sideways-lr ltr: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
blocks sideways-lr rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
inline horizontal-tb ltr: 300x400 0..200 0..300 @0,0 c0,0,100,100
inline horizontal-tb rtl: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
inline vertical-rl ltr: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
inline vertical-rl rtl: 300x400 -200..0 -300..0 @-200,-300 c0,0,100,100
inline vertical-lr ltr: 300x400 0..200 0..300 @0,0 c0,0,100,100
inline vertical-lr rtl: 300x400 0..200 -300..0 @0,-300 c0,0,100,100
inline sideways-rl ltr: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
inline sideways-rl rtl: 300x400 -200..0 -300..0 @-200,-300 c0,0,100,100
inline sideways-lr ltr: 300x400 0..200 -300..0 @0,-300 c0,0,100,100
inline sideways-lr rtl: 300x400 0..200 0..300 @0,0 c0,0,100,100
absneg horizontal-tb ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg horizontal-tb rtl: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg vertical-rl ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg vertical-rl rtl: 170x160 -70..0 -60..0 @-70,-60 c0,0,100,100
absneg vertical-lr ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg vertical-lr rtl: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg sideways-rl ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg sideways-rl rtl: 170x160 -70..0 -60..0 @-70,-60 c0,0,100,100
absneg sideways-lr ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
absneg sideways-lr rtl: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
abspos horizontal-tb ltr: 200x220 0..100 0..120 @150,170 c0,0,100,100
abspos horizontal-tb rtl: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos vertical-rl ltr: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos vertical-rl rtl: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos vertical-lr ltr: 200x220 0..100 0..120 @150,170 c0,0,100,100
abspos vertical-lr rtl: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos sideways-rl ltr: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos sideways-rl rtl: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos sideways-lr ltr: 100x100 0..0 0..0 @150,170 c0,0,100,100
abspos sideways-lr rtl: 200x220 0..100 0..120 @150,170 c0,0,100,100
absnegx horizontal-tb ltr: 100x100 0..0 0..0 @-30,20 c0,0,100,100
absnegx horizontal-tb rtl: 130x100 -30..0 0..0 @-30,20 c0,0,100,100
absnegx vertical-rl ltr: 130x100 -30..0 0..0 @-30,20 c0,0,100,100
absnegx vertical-rl rtl: 130x100 -30..0 0..0 @-30,20 c0,0,100,100
absnegx vertical-lr ltr: 100x100 0..0 0..0 @-30,20 c0,0,100,100
absnegx vertical-lr rtl: 100x100 0..0 0..0 @-30,20 c0,0,100,100
absnegx sideways-rl ltr: 130x100 -30..0 0..0 @-30,20 c0,0,100,100
absnegx sideways-rl rtl: 130x100 -30..0 0..0 @-30,20 c0,0,100,100
absnegx sideways-lr ltr: 100x100 0..0 0..0 @-30,20 c0,0,100,100
absnegx sideways-lr rtl: 100x100 0..0 0..0 @-30,20 c0,0,100,100
absnegy horizontal-tb ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
absnegy horizontal-tb rtl: 100x100 0..0 0..0 @20,-30 c0,0,100,100
absnegy vertical-rl ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
absnegy vertical-rl rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
absnegy vertical-lr ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
absnegy vertical-lr rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
absnegy sideways-rl ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
absnegy sideways-rl rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
absnegy sideways-lr ltr: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
absnegy sideways-lr rtl: 100x100 0..0 0..0 @20,-30 c0,0,100,100
absfar horizontal-tb ltr: 100x100 0..0 0..0 @-70,20 c0,0,100,100
absfar horizontal-tb rtl: 170x100 -70..0 0..0 @-70,20 c0,0,100,100
absfar vertical-rl ltr: 170x100 -70..0 0..0 @-70,20 c0,0,100,100
absfar vertical-rl rtl: 170x100 -70..0 0..0 @-70,20 c0,0,100,100
absfar vertical-lr ltr: 100x100 0..0 0..0 @-70,20 c0,0,100,100
absfar vertical-lr rtl: 100x100 0..0 0..0 @-70,20 c0,0,100,100
absfar sideways-rl ltr: 170x100 -70..0 0..0 @-70,20 c0,0,100,100
absfar sideways-rl rtl: 170x100 -70..0 0..0 @-70,20 c0,0,100,100
absfar sideways-lr ltr: 100x100 0..0 0..0 @-70,20 c0,0,100,100
absfar sideways-lr rtl: 100x100 0..0 0..0 @-70,20 c0,0,100,100
relneg horizontal-tb ltr: 100x100 0..0 0..0 @-30,-20 c0,0,100,100
relneg horizontal-tb rtl: 100x100 0..0 0..0 @20,-20 c0,0,100,100
relneg vertical-rl ltr: 100x100 0..0 0..0 @20,-20 c0,0,100,100
relneg vertical-rl rtl: 100x100 0..0 0..0 @20,30 c0,0,100,100
relneg vertical-lr ltr: 100x100 0..0 0..0 @-30,-20 c0,0,100,100
relneg vertical-lr rtl: 100x100 0..0 0..0 @-30,30 c0,0,100,100
relneg sideways-rl ltr: 100x100 0..0 0..0 @20,-20 c0,0,100,100
relneg sideways-rl rtl: 100x100 0..0 0..0 @20,30 c0,0,100,100
relneg sideways-lr ltr: 100x100 0..0 0..0 @-30,30 c0,0,100,100
relneg sideways-lr rtl: 100x100 0..0 0..0 @-30,-20 c0,0,100,100
nested horizontal-tb ltr: 300x400 0..200 0..300 @0,0 c0,0,100,100
nested horizontal-tb rtl: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
nested vertical-rl ltr: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
nested vertical-rl rtl: 300x400 -200..0 -300..0 @-200,-300 c0,0,100,100
nested vertical-lr ltr: 300x400 0..200 0..300 @0,0 c0,0,100,100
nested vertical-lr rtl: 300x400 0..200 -300..0 @0,-300 c0,0,100,100
nested sideways-rl ltr: 300x400 -200..0 0..300 @-200,0 c0,0,100,100
nested sideways-rl rtl: 300x400 -200..0 -300..0 @-200,-300 c0,0,100,100
nested sideways-lr ltr: 300x400 0..200 -300..0 @0,-300 c0,0,100,100
nested sideways-lr rtl: 300x400 0..200 0..300 @0,0 c0,0,100,100
bars horizontal-tb ltr: 300x400 0..215 0..315 @0,0 c0,0,85,85
bars horizontal-tb rtl: 300x400 -215..0 0..315 @-200,0 c15,0,85,85
bars vertical-rl ltr: 300x400 -215..0 0..315 @-215,0 c0,0,85,85
bars vertical-rl rtl: 300x400 -215..0 -315..0 @-215,-315 c0,0,85,85
bars vertical-lr ltr: 300x400 0..215 0..315 @0,0 c0,0,85,85
bars vertical-lr rtl: 300x400 0..215 -315..0 @0,-315 c0,0,85,85
bars sideways-rl ltr: 300x400 -215..0 0..315 @-215,0 c0,0,85,85
bars sideways-rl rtl: 300x400 -215..0 -315..0 @-215,-315 c0,0,85,85
bars sideways-lr ltr: 300x400 0..215 -315..0 @0,-315 c0,0,85,85
bars sideways-lr rtl: 300x400 0..215 0..315 @0,0 c0,0,85,85
barsx horizontal-tb ltr: 300x85 0..200 0..0 @0,0 c0,0,100,85
barsx horizontal-tb rtl: 300x85 -200..0 0..0 @-200,0 c0,0,100,85
barsx vertical-rl ltr: 300x85 -200..0 0..0 @-200,0 c0,0,100,85
barsx vertical-rl rtl: 300x85 -200..0 0..0 @-200,35 c0,0,100,85
barsx vertical-lr ltr: 300x85 0..200 0..0 @0,0 c0,0,100,85
barsx vertical-lr rtl: 300x85 0..200 0..0 @0,35 c0,0,100,85
barsx sideways-rl ltr: 300x85 -200..0 0..0 @-200,0 c0,0,100,85
barsx sideways-rl rtl: 300x85 -200..0 0..0 @-200,35 c0,0,100,85
barsx sideways-lr ltr: 300x85 0..200 0..0 @0,35 c0,0,100,85
barsx sideways-lr rtl: 300x85 0..200 0..0 @0,0 c0,0,100,85
barsy horizontal-tb ltr: 85x400 0..0 0..300 @0,0 c0,0,85,100
barsy horizontal-tb rtl: 85x400 0..0 0..300 @50,0 c15,0,85,100
barsy vertical-rl ltr: 85x400 0..0 0..300 @35,0 c0,0,85,100
barsy vertical-rl rtl: 85x400 0..0 -300..0 @35,-300 c0,0,85,100
barsy vertical-lr ltr: 85x400 0..0 0..300 @0,0 c0,0,85,100
barsy vertical-lr rtl: 85x400 0..0 -300..0 @0,-300 c0,0,85,100
barsy sideways-rl ltr: 85x400 0..0 0..300 @35,0 c0,0,85,100
barsy sideways-rl rtl: 85x400 0..0 -300..0 @35,-300 c0,0,85,100
barsy sideways-lr ltr: 85x400 0..0 -300..0 @0,-300 c0,0,85,100
barsy sideways-lr rtl: 85x400 0..0 0..300 @0,0 c0,0,85,100
row horizontal-tb ltr: 360x120 0..260 0..20 @0,0 c0,0,100,100
row horizontal-tb rtl: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
row vertical-rl ltr: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
row vertical-rl rtl: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
row vertical-lr ltr: 120x360 0..20 0..260 @0,0 c0,0,100,100
row vertical-lr rtl: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
row sideways-rl ltr: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
row sideways-rl rtl: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
row sideways-lr ltr: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
row sideways-lr rtl: 120x360 0..20 0..260 @0,0 c0,0,100,100
rowrev horizontal-tb ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowrev horizontal-tb rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowrev vertical-rl ltr: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
rowrev vertical-rl rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
rowrev vertical-lr ltr: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
rowrev vertical-lr rtl: 120x360 0..20 0..260 @0,0 c0,0,100,100
rowrev sideways-rl ltr: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
rowrev sideways-rl rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
rowrev sideways-lr ltr: 120x360 0..20 0..260 @0,0 c0,0,100,100
rowrev sideways-lr rtl: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
col horizontal-tb ltr: 120x360 0..20 0..260 @0,0 c0,0,100,100
col horizontal-tb rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
col vertical-rl ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
col vertical-rl rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
col vertical-lr ltr: 360x120 0..260 0..20 @0,0 c0,0,100,100
col vertical-lr rtl: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
col sideways-rl ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
col sideways-rl rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
col sideways-lr ltr: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
col sideways-lr rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
colrev horizontal-tb ltr: 130x365 0..20 -260..0 @8,-19 c0,0,110,105
colrev horizontal-tb rtl: 130x365 -20..0 -260..0 @-12,-19 c0,0,110,105
colrev vertical-rl ltr: 370x125 0..260 0..20 @8,1 c0,0,110,105
colrev vertical-rl rtl: 370x125 0..260 -20..0 @8,-19 c0,0,110,105
colrev vertical-lr ltr: 370x125 -260..0 0..20 @-12,1 c0,0,110,105
colrev vertical-lr rtl: 370x125 -260..0 -20..0 @-12,-19 c0,0,110,105
colrev sideways-rl ltr: 370x125 0..260 0..20 @8,1 c0,0,110,105
colrev sideways-rl rtl: 370x125 0..260 -20..0 @8,-19 c0,0,110,105
colrev sideways-lr ltr: 370x125 -260..0 -20..0 @-12,-19 c0,0,110,105
colrev sideways-lr rtl: 370x125 -260..0 0..20 @-12,1 c0,0,110,105
rowwrap horizontal-tb ltr: 120x360 0..20 0..260 @0,0 c0,0,100,100
rowwrap horizontal-tb rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
rowwrap vertical-rl ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowwrap vertical-rl rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
rowwrap vertical-lr ltr: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowwrap vertical-lr rtl: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
rowwrap sideways-rl ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowwrap sideways-rl rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
rowwrap sideways-lr ltr: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
rowwrap sideways-lr rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowwraprev horizontal-tb ltr: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
rowwraprev horizontal-tb rtl: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
rowwraprev vertical-rl ltr: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowwraprev vertical-rl rtl: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
rowwraprev vertical-lr ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowwraprev vertical-lr rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
rowwraprev sideways-rl ltr: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowwraprev sideways-rl rtl: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
rowwraprev sideways-lr ltr: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
rowwraprev sideways-lr rtl: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowrevwraprev horizontal-tb ltr: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
rowrevwraprev horizontal-tb rtl: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
rowrevwraprev vertical-rl ltr: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
rowrevwraprev vertical-rl rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowrevwraprev vertical-lr ltr: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
rowrevwraprev vertical-lr rtl: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowrevwraprev sideways-rl ltr: 360x120 0..260 -20..0 @0,-20 c0,0,100,100
rowrevwraprev sideways-rl rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
rowrevwraprev sideways-lr ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
rowrevwraprev sideways-lr rtl: 360x120 -260..0 -20..0 @-20,-20 c0,0,100,100
colwraprev horizontal-tb ltr: 360x120 -260..0 0..20 @-20,0 c0,0,100,100
colwraprev horizontal-tb rtl: 360x120 0..260 0..20 @0,0 c0,0,100,100
colwraprev vertical-rl ltr: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
colwraprev vertical-rl rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
colwraprev vertical-lr ltr: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
colwraprev vertical-lr rtl: 120x360 0..20 0..260 @0,0 c0,0,100,100
colwraprev sideways-rl ltr: 120x360 -20..0 -260..0 @-20,-20 c0,0,100,100
colwraprev sideways-rl rtl: 120x360 -20..0 0..260 @-20,0 c0,0,100,100
colwraprev sideways-lr ltr: 120x360 0..20 0..260 @0,0 c0,0,100,100
colwraprev sideways-lr rtl: 120x360 0..20 -260..0 @0,-20 c0,0,100,100
colrevwraprev horizontal-tb ltr: 370x125 -260..0 -20..0 @-12,-19 c0,0,110,105
colrevwraprev horizontal-tb rtl: 370x125 0..260 -20..0 @8,-19 c0,0,110,105
colrevwraprev vertical-rl ltr: 130x365 0..20 -260..0 @8,-19 c0,0,110,105
colrevwraprev vertical-rl rtl: 130x365 0..20 0..260 @8,1 c0,0,110,105
colrevwraprev vertical-lr ltr: 130x365 -20..0 -260..0 @-12,-19 c0,0,110,105
colrevwraprev vertical-lr rtl: 130x365 -20..0 0..260 @-12,1 c0,0,110,105
colrevwraprev sideways-rl ltr: 130x365 0..20 -260..0 @8,-19 c0,0,110,105
colrevwraprev sideways-rl rtl: 130x365 0..20 0..260 @8,1 c0,0,110,105
colrevwraprev sideways-lr ltr: 130x365 -20..0 0..260 @-12,1 c0,0,110,105
colrevwraprev sideways-lr rtl: 130x365 -20..0 -260..0 @-12,-19 c0,0,110,105
colrevabs horizontal-tb ltr: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
colrevabs horizontal-tb rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
colrevabs vertical-rl ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
colrevabs vertical-rl rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
colrevabs vertical-lr ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
colrevabs vertical-lr rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
colrevabs sideways-rl ltr: 100x100 0..0 0..0 @20,-30 c0,0,100,100
colrevabs sideways-rl rtl: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
colrevabs sideways-lr ltr: 100x130 0..0 -30..0 @20,-30 c0,0,100,100
colrevabs sideways-lr rtl: 100x100 0..0 0..0 @20,-30 c0,0,100,100
grid horizontal-tb ltr: 270x245 0..160 0..140 @8,1 c0,0,110,105
grid horizontal-tb rtl: 270x245 -160..0 0..140 @-22,1 c0,0,110,105
grid vertical-rl ltr: 250x265 -140..0 0..160 @-12,1 c0,0,110,105
grid vertical-rl rtl: 250x265 -140..0 -160..0 @-12,-29 c0,0,110,105
grid vertical-lr ltr: 250x265 0..140 0..160 @8,1 c0,0,110,105
grid vertical-lr rtl: 250x265 0..140 -160..0 @8,-29 c0,0,110,105
grid sideways-rl ltr: 250x265 -140..0 0..160 @-12,1 c0,0,110,105
grid sideways-rl rtl: 250x265 -140..0 -160..0 @-12,-29 c0,0,110,105
grid sideways-lr ltr: 250x265 0..140 -160..0 @8,-29 c0,0,110,105
grid sideways-lr rtl: 250x265 0..140 0..160 @8,1 c0,0,110,105
gridend horizontal-tb ltr: 100x100 0..0 0..0 @-30,-20 c0,0,100,100
gridend horizontal-tb rtl: 100x100 0..0 0..0 @0,-20 c0,0,100,100
gridend vertical-rl ltr: 100x100 0..0 0..0 @0,-30 c0,0,100,100
gridend vertical-rl rtl: 100x100 0..0 0..0 @0,0 c0,0,100,100
gridend vertical-lr ltr: 100x100 0..0 0..0 @-20,-30 c0,0,100,100
gridend vertical-lr rtl: 100x100 0..0 0..0 @-20,0 c0,0,100,100
gridend sideways-rl ltr: 100x100 0..0 0..0 @0,-30 c0,0,100,100
gridend sideways-rl rtl: 100x100 0..0 0..0 @0,0 c0,0,100,100
gridend sideways-lr ltr: 100x100 0..0 0..0 @-20,0 c0,0,100,100
gridend sideways-lr rtl: 100x100 0..0 0..0 @-20,-30 c0,0,100,100
negmargin horizontal-tb ltr: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmargin horizontal-tb rtl: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmargin vertical-rl ltr: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmargin vertical-rl rtl: 242x354 -132..0 -249..0 @-132,-249 c0,0,110,105
negmargin vertical-lr ltr: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmargin vertical-lr rtl: 268x354 0..158 -249..0 @-32,-249 c0,0,110,105
negmargin sideways-rl ltr: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmargin sideways-rl rtl: 242x354 -132..0 -249..0 @-132,-249 c0,0,110,105
negmargin sideways-lr ltr: 268x354 0..158 -249..0 @-32,-249 c0,0,110,105
negmargin sideways-lr rtl: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmarginflex horizontal-tb ltr: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmarginflex horizontal-tb rtl: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmarginflex vertical-rl ltr: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmarginflex vertical-rl rtl: 242x354 -132..0 -249..0 @-132,-249 c0,0,110,105
negmarginflex vertical-lr ltr: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmarginflex vertical-lr rtl: 268x354 0..158 -249..0 @-32,-249 c0,0,110,105
negmarginflex sideways-rl ltr: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmarginflex sideways-rl rtl: 242x354 -132..0 -249..0 @-132,-249 c0,0,110,105
negmarginflex sideways-lr ltr: 268x354 0..158 -249..0 @-32,-249 c0,0,110,105
negmarginflex sideways-lr rtl: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmargingrid horizontal-tb ltr: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmargingrid horizontal-tb rtl: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmargingrid vertical-rl ltr: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmargingrid vertical-rl rtl: 242x354 -132..0 -249..0 @-132,-249 c0,0,110,105
negmargingrid vertical-lr ltr: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
negmargingrid vertical-lr rtl: 268x354 0..158 -249..0 @-32,-249 c0,0,110,105
negmargingrid sideways-rl ltr: 242x331 -132..0 0..226 @-132,-69 c0,0,110,105
negmargingrid sideways-rl rtl: 242x354 -132..0 -249..0 @-132,-249 c0,0,110,105
negmargingrid sideways-lr ltr: 268x354 0..158 -249..0 @-32,-249 c0,0,110,105
negmargingrid sideways-lr rtl: 268x331 0..158 0..226 @-32,-69 c0,0,110,105
visible horizontal-tb ltr: 308x401 0..0 0..0 @17,4 c9,3,110,105
visible horizontal-tb rtl: 302x401 0..0 0..0 @-183,4 c9,3,110,105
visible vertical-rl ltr: 302x401 0..0 0..0 @-183,4 c9,3,110,105
visible vertical-rl rtl: 302x105 0..0 0..0 @-183,-296 c9,3,110,105
visible vertical-lr ltr: 308x401 0..0 0..0 @17,4 c9,3,110,105
visible vertical-lr rtl: 308x105 0..0 0..0 @17,-296 c9,3,110,105
visible sideways-rl ltr: 302x401 0..0 0..0 @-183,4 c9,3,110,105
visible sideways-rl rtl: 302x105 0..0 0..0 @-183,-296 c9,3,110,105
visible sideways-lr ltr: 308x105 0..0 0..0 @17,-296 c9,3,110,105
visible sideways-lr rtl: 308x401 0..0 0..0 @17,4 c9,3,110,105
visibleneg horizontal-tb ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg horizontal-tb rtl: 170x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg vertical-rl ltr: 170x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg vertical-rl rtl: 170x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg vertical-lr ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg vertical-lr rtl: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg sideways-rl ltr: 170x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg sideways-rl rtl: 170x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg sideways-lr ltr: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
visibleneg sideways-lr rtl: 100x100 0..0 0..0 @-70,-60 c0,0,100,100
visiblerev horizontal-tb ltr: 100x120 0..0 0..0 @-20,0 c0,0,100,100
visiblerev horizontal-tb rtl: 100x120 0..0 0..0 @0,0 c0,0,100,100
visiblerev vertical-rl ltr: 120x100 0..0 0..0 @-20,-20 c0,0,100,100
visiblerev vertical-rl rtl: 120x360 0..0 0..0 @-20,0 c0,0,100,100
visiblerev vertical-lr ltr: 120x100 0..0 0..0 @0,-20 c0,0,100,100
visiblerev vertical-lr rtl: 120x360 0..0 0..0 @0,0 c0,0,100,100
visiblerev sideways-rl ltr: 120x100 0..0 0..0 @-20,-20 c0,0,100,100
visiblerev sideways-rl rtl: 120x360 0..0 0..0 @-20,0 c0,0,100,100
visiblerev sideways-lr ltr: 120x360 0..0 0..0 @0,0 c0,0,100,100
visiblerev sideways-lr rtl: 120x100 0..0 0..0 @0,-20 c0,0,100,100";
