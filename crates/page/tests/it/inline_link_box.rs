#![forbid(unsafe_code)]
//! Рамки строчной ссылки (Blink `LayoutInline::AbsoluteQuads` → `CollectLineBoxRects`,
//! `Element::getClientRects`): по рамке на строку, объединение — `getBoundingClientRect`;
//! цель доверенного клика по ссылке без заданных размеров. Профиль linux-x64: его шрифты есть на
//! хосте ворот (у профиля без своих шрифтов на хосте текст пуст и строчный бокс нулевой).

use std::sync::Arc;
use std::time::Duration;
use untra_input::{Button, ClickKind, Mode};
use untra_page::{LoadOptions, Page, RefNode, Remote, RemoteOptions, RunLimits, RunOutcome};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Рамки `getClientRects` элемента `#id` и его `getBoundingClientRect`: `[x, y, w, h]`.
fn rects(p: &mut Page, id: &str) -> (Vec<[f64; 4]>, [f64; 4]) {
    let src = format!(
        "(() => {{ const e = document.getElementById('{id}'); const f = r => [r.x, r.y, r.width, r.height].join(' ');\
         return [...e.getClientRects()].map(f).join(';') + '|' + f(e.getBoundingClientRect()); }})()"
    );
    let s = ev(p, &src);
    let parse = |r: &str| -> [f64; 4] {
        let v: Vec<f64> = r.split(' ').map(|x| x.parse().unwrap_or_else(|_| panic!("{s}"))).collect();
        [v[0], v[1], v[2], v[3]]
    };
    let (list, bound) = s.split_once('|').unwrap_or_else(|| panic!("{s}"));
    let list = if list.is_empty() { Vec::new() } else { list.split(';').map(parse).collect() };
    (list, parse(bound))
}

/// Объединение непустых рамок (`gfx::RectF::Union`).
fn union(rs: &[[f64; 4]]) -> [f64; 4] {
    let ne: Vec<_> = rs.iter().filter(|r| r[2] > 0.0 && r[3] > 0.0).collect();
    let l = ne.iter().map(|r| r[0]).fold(f64::INFINITY, f64::min);
    let t = ne.iter().map(|r| r[1]).fold(f64::INFINITY, f64::min);
    let r = ne.iter().map(|r| r[0] + r[2]).fold(f64::NEG_INFINITY, f64::max);
    let b = ne.iter().map(|r| r[1] + r[3]).fold(f64::NEG_INFINITY, f64::max);
    [l, t, r - l, b - t]
}

fn backend(p: &mut Page, expr: &str) -> u32 {
    let ctx = p.main_context();
    let opts = RemoteOptions { await_promise: false, return_by_value: false, group: None };
    match p.evaluate_remote(ctx, expr, &opts).expect("вычисление") {
        Remote::Object(o) => p.remote_backend_node_id(o.handle).expect("узел"),
        _ => panic!("не объект: {expr}"),
    }
}

/// Рамки текста узла по строкам (`DOM.getContentQuads` текстового узла): `[x, y, w, h]`.
fn text_rects(p: &mut Page, expr: &str) -> Vec<[f64; 4]> {
    let t = backend(p, expr);
    let q = p.node_quads(t).expect("рамки текста");
    q.iter().map(|q| [q[0], q[1], q[2] - q[0], q[7] - q[1]]).collect()
}

fn ref_of(p: &mut Page, id: &str) -> u32 {
    fn walk(nodes: &[RefNode], id: &str) -> Option<u32> {
        nodes.iter().find_map(|n| match n {
            RefNode::Element { ref_id, attrs, children, .. } => {
                if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some(*ref_id) } else { walk(children, id) }
            }
            _ => None,
        })
    }
    walk(&p.snapshot_refs().nodes, id).expect("ссылка")
}

/// Журнал цели щелчка: `id` ближайшей ссылки над целью.
const HIT: &str = "<script>var hit = ''; addEventListener('click', e => { const a = e.target.closest('a'); hit = a ? a.id : e.target.nodeName; \
    e.preventDefault(); }, true);</script>";

const CASES: &[(&str, &str)] = &[
    ("в абзаце", "<!DOCTYPE html><body><p>Go <a id=a href=#x>to second</a> now</p>"),
    ("один текст в body", "<!DOCTYPE html><body><a id=a href=#x>To second</a>"),
    (
        "в анонимном блоке",
        "<!DOCTYPE html><title>Input</title><body><a id=a href=#x>To second</a><form><input name=q><button>Go</button></form>\
         <div style=height:40px>end</div>",
    ),
    ("рядом с float", "<!DOCTYPE html><body><div><div style='float:left;width:100px;height:50px'></div>Go <a id=a href=#x>to second</a></div>"),
    ("в span", "<!DOCTYPE html><body><div><span>Go <a id=a href=#x>to <b>second</b></a></span></div>"),
    ("пробелы вокруг", "<!DOCTYPE html><body>\n  <a id=a href=#x>\n    To second\n  </a>\n  <div>x</div>"),
];

/// Ссылка в одну строку: одна непустая рамка, `getBoundingClientRect` — она же; клик доходит.
#[test]
fn single_line_link() {
    for (name, html) in CASES {
        let mut p = load(&format!("{html}{HIT}"));
        let (list, bound) = rects(&mut p, "a");
        assert_eq!(list.len(), 1, "{name}: {list:?}");
        assert!(list[0][2] > 10.0 && list[0][3] > 10.0, "{name}: {list:?}");
        assert_eq!(bound, union(&list), "{name}");
        // Ссылка без полей с одним текстом: её рамка в строке — рамка текста (шрифт тот же).
        let text = text_rects(&mut p, "document.getElementById('a').firstChild");
        if !name.contains("span") {
            assert_eq!(list, text, "{name}");
        }
        let id = backend(&mut p, "document.getElementById('a')");
        let quads = p.node_quads(id).expect("рамки ссылки");
        assert_eq!(quads.len(), 1, "{name}");
        let r = ref_of(&mut p, "a");
        let mut a = p.actor(7).expect("сессия");
        a.mode = Mode::Fast;
        let out = p.click(&mut a, r, Button::Left, ClickKind::Single);
        assert!(out.is_ok(), "{name}: {out:?}");
        assert_eq!(ev(&mut p, "hit"), "a", "{name}");
    }
}

/// Ссылка, перенесённая на две строки: две рамки одна под другой, объединение — их оболочка.
#[test]
fn wrapped_link() {
    let html = "<!DOCTYPE html><body><div style='width:100px;font:16px/20px monospace'>abc <a id=a href=#x>klmno pqrst</a></div>";
    let mut p = load(html);
    let (list, bound) = rects(&mut p, "a");
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(list[1][1] >= list[0][1] + list[0][3] - 1.0, "{list:?}");
    assert!(list.iter().all(|r| r[2] > 10.0 && r[3] > 10.0), "{list:?}");
    assert_eq!(bound, union(&list));
    let text = text_rects(&mut p, "a.firstChild");
    assert_eq!(text.len(), 2, "{text:?}");
    for (r, t) in list.iter().zip(&text) {
        assert_eq!((r[0], r[1], r[3]), (t[0], t[1], t[3]), "{list:?} {text:?}");
    }
    // `DOM.getContentQuads` — те же две рамки (цель клика — видимая из них).
    let id = backend(&mut p, "a");
    assert_eq!(p.node_quads(id).expect("рамки").len(), 2);
}
