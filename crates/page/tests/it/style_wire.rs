#![forbid(unsafe_code)]
//! Подключение `style` и `layout` к странице: спаны ячеек и `nowrap`, состояния пользователя,
//! `@container`, `@scope` без корня, метрики шрифтов профиля, незакрытый `<style>`.
//!
//! Все ожидания, кроме отмеченных у теста, сняты в Chrome for Testing 157.0.8103.78 linux64
//! (`--headless --no-sandbox --disable-gpu --remote-debugging-pipe --window-size=945,1004`) на тех
//! же страницах: `Page.navigate` на `file://`, значения — `Runtime.evaluate` теми же выражениями,
//! мышь и клавиши — `Input.dispatchMouseEvent` и `dispatchKeyEvent`, «кадр» — два
//! `requestAnimationFrame` и 50 мс, запросы картинок — порядок `Network.requestWillBeSent`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    KeyAction, KeyInput, LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits,
};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn get(p: &mut Page, id: &str, prop: &str) -> String {
    let all = p.computed_style(id).expect("стиль");
    all.into_iter().find(|(n, _)| n == prop).and_then(|(_, v)| v).unwrap_or_else(|| "<нет>".into())
}

fn mouse(p: &mut Page, action: MouseAction, x: f64, y: f64) {
    let (button, buttons) = match action {
        MouseAction::Move => (MouseButton::None, 0),
        MouseAction::Down => (MouseButton::Left, 1),
        MouseAction::Up => (MouseButton::Left, 0),
    };
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count: 1, modifiers: 0, force: None });
}

#[test]
fn cell_spans() {
    let mut p = load(
        "<!DOCTYPE html><style>body{margin:0}td{padding:0;width:40px;height:20px}table{border-spacing:0}</style>\
         <table><tr><td id=a colspan=2>x<td id=r rowspan=2>y<tr><td>1<td>2</table>",
    );
    assert_eq!(ev(&mut p, "[a.offsetWidth,a.offsetHeight,r.offsetWidth,r.offsetHeight].join()"), "80,20,40,40");
}

#[test]
fn nowrap_quirk() {
    const BODY: &str = "<style>body{margin:0}td{padding:0;white-space:normal;font:16px DejaVu Sans}table{border-spacing:0;width:10px}</style>\
        <table><tr><td nowrap width=90 id=n>aaaa bbbb cccc</table>";
    let mut p = load(BODY);
    assert_eq!(ev(&mut p, "n.offsetWidth+','+n.offsetHeight"), "90,38");
    drop(p);
    let mut p = load(&format!("<!DOCTYPE html>{BODY}"));
    assert_eq!(ev(&mut p, "n.offsetWidth+','+n.offsetHeight"), "41,57");
}

#[test]
fn hover_and_active() {
    let mut p = load(
        "<!DOCTYPE html><style>body{margin:0}#d,#e{height:50px}#d:hover{width:200px}#d:active{height:70px}\
         #d:hover + #e{width:90px}</style><div id=d><button id=bt>b</button></div><div id=e></div><script>log='';\
         for (const t of ['mousedown','mouseup']) d.addEventListener(t, () => log += d.offsetHeight + ',');</script>",
    );
    assert_eq!(ev(&mut p, "d.matches(':hover')"), "false");
    mouse(&mut p, MouseAction::Move, 10.0, 10.0);
    assert_eq!(ev(&mut p, "d.offsetWidth+','+e.offsetWidth+','+d.matches(':hover')+','+bt.matches(':hover')"), "200,90,true,true");
    mouse(&mut p, MouseAction::Down, 10.0, 10.0);
    assert_eq!(ev(&mut p, "d.offsetHeight+','+document.querySelectorAll(':active').length"), "70,4");
    mouse(&mut p, MouseAction::Up, 10.0, 10.0);
    assert_eq!(ev(&mut p, "log+d.offsetHeight"), "70,50,50");
    mouse(&mut p, MouseAction::Move, 10.0, 80.0);
    assert_eq!(ev(&mut p, "d.matches(':hover')+','+(d.offsetWidth===e.offsetWidth)"), "false,true");
}

#[test]
fn focus_states() {
    let mut p = load(
        "<!DOCTYPE html><style>body{margin:0}:focus{order:5}#bt:focus-visible{flex-grow:2}#d:focus-within{order:9}</style>\
         <button id=bt style='display:block;width:50px;height:20px'>b</button><div id=d><input id=f></div>",
    );
    ev(&mut p, "bt.focus()");
    assert_eq!((get(&mut p, "bt", "order"), get(&mut p, "bt", "flex-grow")), ("5".into(), "2".into()));
    assert_eq!(ev(&mut p, "bt.matches(':focus-visible')+','+document.querySelector(':focus').id"), "true,bt");
    ev(&mut p, "f.focus()");
    assert_eq!((get(&mut p, "d", "order"), get(&mut p, "bt", "order")), ("9".into(), "0".into()));
    // Фокус мышью: `:focus` есть, `:focus-visible` нет (`last_focus_from_mouse`).
    for a in [MouseAction::Move, MouseAction::Down, MouseAction::Up] {
        mouse(&mut p, a, 10.0, 10.0);
    }
    assert_eq!((get(&mut p, "bt", "order"), get(&mut p, "bt", "flex-grow")), ("5".into(), "0".into()));
    // Клавиша после фокуса мышью (`Document::HadKeyboardEvent`).
    p.dispatch_key(&KeyInput {
        action: KeyAction::RawKeyDown,
        key: "a".into(),
        code: "KeyA".into(),
        key_code: 65,
        text: String::new(),
        location: 0,
        repeat: false,
        modifiers: 0,
        commands: Vec::new(),
    });
    assert_eq!(get(&mut p, "bt", "flex-grow"), "2");
}

#[test]
fn container_size_queries() {
    let mut p = load(
        "<!DOCTYPE html><style>#c{container-type:inline-size;width:300px}.i{width:10px}\
         @container (min-width:200px){.i{width:77px}}@container (min-width:400px){.i{width:88px}}</style>\
         <div id=c><div class=i id=i></div></div>",
    );
    assert_eq!(get(&mut p, "i", "width"), "77px");
    ev(&mut p, "c.style.width='500px'");
    assert_eq!(ev(&mut p, "i.offsetWidth"), "88");
    ev(&mut p, "c.style.width='100px'");
    assert_eq!(ev(&mut p, "i.offsetWidth"), "10");
}

#[test]
fn scope_without_root() {
    let mut p = load(
        "<!DOCTYPE html><div id=sc><style>@scope { :scope{order:7} p{order:3} }</style><p id=p></p></div><p id=q></p>",
    );
    assert_eq!([get(&mut p, "sc", "order"), get(&mut p, "p", "order"), get(&mut p, "q", "order")], ["7", "3", "0"]);
}

/// Снято в Chrome for Testing 157.0.8103.78 linux64: страница с этими же `div` и шрифтом, вывод
/// `getBoundingClientRect().width` в `<pre>`, `chrome --headless --no-sandbox --disable-gpu --dump-dom file://…`.
/// `1ch` = 1303/2048 · 20 = 12.724609375; `10ch` = 8143.75/64, `LayoutUnit(float)` отбрасывает дробь (layout_unit.h:127).
#[test]
fn font_units() {
    let mut p = load(
        "<!DOCTYPE html><div style='font:20px DejaVu Sans'><div id=ex style='width:10ex'></div><div id=ch style='width:10ch'></div><div id=chk style='width:1000ch'></div>\
         <div id=cap style='width:10cap'></div><div id=ic style='width:10ic'></div></div>",
    );
    assert_eq!(ev(&mut p, "[ex,ch,chk,cap,ic].map(e=>e.getBoundingClientRect().width).join()"), "110,127.234375,12724.609375,140,200");
    // Начальное семейство — стандартное из профиля.
    assert_eq!(get(&mut p, "ex", "font-family"), "\"DejaVu Sans\"");
}

#[test]
fn open_style_has_no_sheet() {
    let mut p = load(
        "<!DOCTYPE html><body id=b><script>document.write('<style>#b{width:40px}');r=[b.offsetWidth===40];\
         document.write('</sty'+'le>');r.push(b.offsetWidth===40)</script>",
    );
    assert_eq!(ev(&mut p, "r.join()"), "false,true");
}

#[test]
fn rowspan_zero() {
    let mut p = load(
        "<!DOCTYPE html><style>body{margin:0}td{padding:0;width:40px;height:20px}table{border-spacing:0}</style>\
         <table><tbody><tr><td id=r rowspan=0>x<td>1<tr><td>2<tr><td>3<tbody><tr><td id=n>4<td>5</table>",
    );
    assert_eq!(ev(&mut p, "[r.offsetWidth,r.offsetHeight,n.offsetLeft,n.offsetTop].join()"), "40,60,0,60");
}

const UNDER: &str = "<!DOCTYPE html><style>body{margin:0}div{height:50px}#o{height:100px}</style>\
    <div id=o><div id=d></div><div id=e></div></div><div id=q></div>\
    <script>hov=()=>S(':hover');act=()=>S(':active');S=s=>[...document.querySelectorAll(s)].map(e=>e.id||e.localName).join()</script>";

/// Снятие, перестановка и скрытие узла под мышью: отметки — сразу, новый `:hover` — с кадром без
/// движения мыши; `display: none` до кадра отметок не снимает.
#[test]
fn hover_follows_removal() {
    for (act, sync, frame) in [
        ("d.remove()", "html,body,o", "html,body,o,e"),
        ("o.innerHTML=''", "html,body,o", "html,body,o"),
        ("q.append(d)", "html,body,o", "html,body,o,e"),
        ("d.style.display='none'", "html,body,o,d", "html,body,o,e"),
        ("o.style.display='none'", "html,body,o,d", "html,body,q"),
        ("o.remove()", "html,body", "html,body,q"),
    ] {
        let mut p = load(UNDER);
        mouse(&mut p, MouseAction::Move, 10.0, 10.0);
        idle(&mut p);
        ev(&mut p, "old=d");
        assert_eq!(ev(&mut p, &format!("{act};hov()")), sync, "{act}");
        assert_eq!(ev(&mut p, "old.matches(':hover')"), sync.ends_with('d').to_string(), "{act}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "hov()"), frame, "{act}: кадр");
    }
}

/// То же у `:active`: до отпускания цепочка не меняется, снятые узлы из неё уходят.
#[test]
fn active_follows_removal() {
    for (act, sync) in [
        ("d.remove()", "html,body,o"),
        ("o.innerHTML=''", "html,body,o"),
        ("q.append(d)", "html,body,o"),
        ("d.style.display='none'", "html,body,o,d"),
        ("o.remove()", "html,body"),
    ] {
        let mut p = load(UNDER);
        mouse(&mut p, MouseAction::Move, 10.0, 10.0);
        mouse(&mut p, MouseAction::Down, 10.0, 10.0);
        assert_eq!(ev(&mut p, "act()"), "html,body,o,d");
        assert_eq!(ev(&mut p, &format!("{act};act()")), sync, "{act}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "act()"), sync, "{act}: кадр");
        mouse(&mut p, MouseAction::Up, 10.0, 20.0);
        assert_eq!(ev(&mut p, "act()"), "", "{act}: отпускание");
    }
}

/// `:active` стоит уже в `pointerdown`; нажатие второй кнопки цепочку не меняет, отпускание
/// любой — снимает.
#[test]
fn active_chord() {
    let mut p = load(&format!("{UNDER}<script>document.addEventListener('pointerdown',()=>pd=act())</script>"));
    mouse(&mut p, MouseAction::Move, 10.0, 10.0);
    mouse(&mut p, MouseAction::Down, 10.0, 10.0);
    assert_eq!(ev(&mut p, "pd"), "html,body,o,d");
    let right = |action, buttons| MouseInput {
        action,
        x: 10.0,
        y: 120.0,
        button: MouseButton::Right,
        buttons,
        click_count: 1,
        modifiers: 0,
        force: None,
    };
    p.dispatch_mouse(&right(MouseAction::Down, 3));
    assert_eq!(ev(&mut p, "act()"), "html,body,o,d");
    p.dispatch_mouse(&right(MouseAction::Up, 1));
    assert_eq!(ev(&mut p, "act()"), "");
}

const LABELS: &str = "<!DOCTYPE html><style>body{margin:0}label{display:block;height:50px}\
    #x{display:block;margin:0;width:20px;height:20px}</style><label id=l for=x>text</label><input id=x type=checkbox>\
    <label id=m><input id=y type=checkbox><b id=z>zzz</b></label><input id=w>\
    <script>hov=()=>S(':hover');act=()=>S(':active');S=s=>[...document.querySelectorAll(s)].map(e=>e.id||e.localName).join()</script>";

#[test]
fn label_passes_hover_and_active() {
    let mut p = load(LABELS);
    mouse(&mut p, MouseAction::Move, 100.0, 10.0);
    assert_eq!(ev(&mut p, "hov()"), "html,body,l,x");
    mouse(&mut p, MouseAction::Down, 100.0, 10.0);
    assert_eq!(ev(&mut p, "act()"), "html,body,l,x");
    let drag = MouseInput {
        action: MouseAction::Move,
        x: 5.0,
        y: 60.0,
        button: MouseButton::Left,
        buttons: 1,
        click_count: 0,
        modifiers: 0,
        force: None,
    };
    p.dispatch_mouse(&drag);
    assert_eq!(ev(&mut p, "hov()+'/'+act()"), "html,body,x/html,body,l,x");
    mouse(&mut p, MouseAction::Up, 5.0, 60.0);
    assert_eq!(ev(&mut p, "hov()+'/'+act()"), "html,body,x/");
    // Смена `for` под мышью: прежний элемент управления остаётся с отметкой.
    mouse(&mut p, MouseAction::Move, 100.0, 10.0);
    assert_eq!(ev(&mut p, "l.htmlFor='y';hov()"), "html,body,l,x");
    mouse(&mut p, MouseAction::Move, 100.0, 300.0);
    assert_eq!(ev(&mut p, "x.matches(':hover')+','+y.matches(':hover')"), "true,false");
}

/// Снятие `label`, передавшего отметку: Chrome оставляет её элементу управления (`:hover` — пока
/// мышь не пройдёт по нему, `:active` — и после отпускания); снятый элемент управления — без неё.
#[test]
fn label_removal_keeps_control_marks() {
    const S: &str = "hov()+'/'+act()";
    // Наведение: сразу, после кадра, мышь на `html`, на прежнем месте, снова на `html`.
    for (act, want) in [
        ("l.remove()", ["html,body,x/", "html,body,x/", "html,x/", "html,body,x/", "html/"]),
        ("x.remove()", ["html,body,l/", "html,body,l/", "html/", "html,body,l/", "html/"]),
        ("l.style.display='none'", ["html,body,l,x/", "html,body/", "html/", "html,body,x/", "html/"]),
    ] {
        let mut p = load(LABELS);
        mouse(&mut p, MouseAction::Move, 100.0, 10.0);
        let mut got = vec![ev(&mut p, &format!("{act};{S}"))];
        idle(&mut p);
        got.push(ev(&mut p, S));
        for (x, y) in [(300.0, 300.0), (5.0, 10.0), (300.0, 300.0)] {
            mouse(&mut p, MouseAction::Move, x, y);
            got.push(ev(&mut p, S));
        }
        assert_eq!(got, want, "{act}");
    }
    // Нажатие: сразу, после кадра, после отпускания на `html`.
    for (act, want) in [
        ("l.remove()", ["html,body,x/html,body,x", "html,body,x/html,body,x", "html,x/x"]),
        ("x.remove()", ["html,body,l/html,body,l", "html,body,l/html,body,l", "html/"]),
        ("l.style.display='none'", ["html,body,l,x/html,body,l,x", "html,body/html,body,l,x", "html/"]),
    ] {
        let mut p = load(LABELS);
        mouse(&mut p, MouseAction::Move, 100.0, 10.0);
        mouse(&mut p, MouseAction::Down, 100.0, 10.0);
        let mut got = vec![ev(&mut p, &format!("{act};{S}"))];
        idle(&mut p);
        got.push(ev(&mut p, S));
        mouse(&mut p, MouseAction::Up, 300.0, 300.0);
        got.push(ev(&mut p, S));
        assert_eq!(got, want, "{act}");
    }
}

#[test]
fn label_click_focus_type() {
    const F: &str = "document.activeElement.id+x.matches(':focus-visible')";
    let mut p = load(LABELS);
    assert_eq!(ev(&mut p, &format!("l.click();{F}")), "xtrue");
    drop(p);
    let mut p = load(LABELS);
    for a in [MouseAction::Move, MouseAction::Down, MouseAction::Up] {
        mouse(&mut p, a, 100.0, 10.0);
    }
    assert_eq!(ev(&mut p, F), "xfalse");
    assert_eq!(ev(&mut p, &format!("w.focus();l.click();{F}")), "xfalse");
}

/// Вложенные контейнеры: каждый уровень зависит от размера внешнего (уровней больше прежнего
/// предела повторов, 8).
#[test]
fn nested_containers() {
    for (n, want) in [
        (2, "500,490,480/9"),
        (12, "500,490,480,470,460,450,440,430,420,410,400,390,380/7"),
    ] {
        let mut p = load(&format!(
            "<!DOCTYPE html><style>body{{margin:0}}.k{{container-type:inline-size}}#r{{width:500px}}\
             @container (min-width:100px){{.k{{margin-right:10px}}#x{{width:7px}}}}#x{{height:5px}}\
             @container (min-width:401px){{#x{{width:9px}}}}</style><div class=k id=r>{}<div id=x></div>{}</div>",
            "<div class=k>".repeat(n),
            "</div>".repeat(n)
        ));
        let got = ev(&mut p, "[...document.querySelectorAll('.k')].map(e=>e.offsetWidth).join()+'/'+x.offsetWidth");
        assert_eq!(got, want, "{n}");
    }
}

/// Размер контейнера зависит от содержимого, а содержимое — от размера: повторы раскладки
/// конечны. Значения не проверяются: в Chrome — `0,50` (`container-type` ограничивает размер
/// от содержимого), у `layout` ограничения нет.
#[test]
fn container_cycle_ends() {
    let mut p = load(
        "<!DOCTYPE html><style>body{margin:0}#s{container-type:inline-size;float:left;height:9px}\
         #x{width:50px;height:5px}@container (min-width:40px){#x{width:10px}}</style><div id=s><div id=x></div></div>",
    );
    assert_eq!(ev(&mut p, "typeof s.offsetWidth"), "number");
}
