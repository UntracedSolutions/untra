#![forbid(unsafe_code)]
//! Стили и раскладка по плоскому дереву (Blink `FlatTreeTraversal` / `LayoutTreeBuilderTraversal`):
//! содержимое теневого корня раскладывается внутри хозяина, светлые дети — в месте слота
//! (`slot { display: contents }` UA-листа), неназначенные светлые дети и запасное содержимое
//! занятого слота бокса не имеют (`LayoutTreeBuilderTraversal::Parent` — `FlatTreeTraversal::Parent`
//! → `null`), `getComputedStyle` вне плоского дерева — пустой (`Element::EnsureComputedStyle`:
//! «Ensuring ComputedStyle outside the flat tree is not allowed», element.cc:10591), наследование —
//! от родителя в плоском дереве (назначенный узел — от слота). Все блоки — `display:block` с
//! заданной высотой и без полей (`body { margin: 0 }`): ожидание — сумма высот и сдвиги `top`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

fn run(body: &str, script: &str) -> String {
    let html = format!("<!DOCTYPE html><style>body {{ margin: 0 }} .b {{ display: block; margin: 0 }}</style><body>{body}");
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.evaluate(script).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const PRE: &str = "const $ = id => document.getElementById(id); \
    const top = id => $(id).getBoundingClientRect().top; const H = id => $(id).offsetHeight; ";

fn script(s: &str) -> String {
    format!("(() => {{ {PRE}{s} }})()")
}

#[test]
fn shadow_content_gives_host_height() {
    // Блок 30px в корне — хозяин (блок) высотой 30; у closed — так же (режим на раскладку не влияет).
    let r = run(
        "<div id=o></div><div id=c></div>",
        &script(
            "$('o').attachShadow({mode:'open'}).innerHTML = '<div style=\"height:30px\" class=b>x</div>'; \
             $('c').attachShadow({mode:'closed'}).innerHTML = '<div style=\"height:12px\" class=b>x</div>'; \
             return [H('o'), H('c'), top('c')].join()",
        ),
    );
    assert_eq!(r, "30,12,30");
}

#[test]
fn shadow_text_has_line_height() {
    // Текст в корне без блока: одна строка — `line-height` хозяина (10px), как у такого же текста
    // вне тени; следующий блок стоит под ней.
    let r = run(
        "<div id=ref style='line-height:10px'>abc</div><div id=h style='line-height:10px'></div>",
        &script("$('h').attachShadow({mode:'open'}).innerHTML = 'abc'; return [H('ref'), H('h'), top('h')].join()"),
    );
    assert_eq!(r, "10,10,10");
}

#[test]
fn default_slot_places_light_children() {
    // Блок 20, слот (contents) со светлым 7, блок 5: светлый ребёнок стоит на top=20, хозяин — 32.
    let r = run(
        "<div id=h><i id=a class=b style='height:7px'></i></div><div id=after class=b style='height:1px'></div>",
        &script(
            "$('h').attachShadow({mode:'open'}).innerHTML = '<div class=b style=\"height:20px\"></div><slot></slot><div class=b style=\"height:5px\"></div>'; \
             return [top('a'), H('a'), H('h'), top('after'), $('a').getClientRects().length].join()",
        ),
    );
    assert_eq!(r, "20,7,32,32,1");
}

#[test]
fn named_slots_follow_slot_order() {
    // Порядок — по слотам корня (a, затем b), не по светлому порядку (b, затем a).
    let r = run(
        "<div id=h><i id=b slot=b class=b style='height:10px'></i><i id=a slot=a class=b style='height:7px'></i></div>",
        &script(
            "$('h').attachShadow({mode:'open'}).innerHTML = '<slot name=a></slot><slot name=b></slot>'; \
             return [top('a'), top('b'), H('h')].join()",
        ),
    );
    assert_eq!(r, "0,7,17");
}

#[test]
fn slot_fallback_only_when_empty() {
    // Пустой слот — запасное содержимое (12); назначенный — светлый узел (4), запасное без бокса.
    let r = run(
        "<div id=e></div><div id=f><i id=l class=b style='height:4px'></i></div>",
        &script(
            "const t = '<slot><div id=fb class=b style=\"height:12px\">fb</div></slot>'; \
             $('e').attachShadow({mode:'open'}).innerHTML = t; \
             const r = $('f').attachShadow({mode:'open'}); r.innerHTML = t; \
             return [H('e'), H('f'), top('l'), r.getElementById('fb').getClientRects().length, \
                     $('e').shadowRoot.getElementById('fb').getClientRects().length].join()",
        ),
    );
    assert_eq!(r, "12,4,12,0,1");
}

#[test]
fn unassigned_light_child_has_no_box_and_no_style() {
    // Ни слота `no`, ни слота по умолчанию: светлый ребёнок вне плоского дерева — нет боксов,
    // `getComputedStyle` — пустые значения (нет `ComputedStyle`: `GetPropertyCSSValue` — `nullptr`; `length`
    // от этого не зависит — `ComputableProperties().size()`).
    let r = run(
        "<div id=h><div id=x slot=no class=b style='height:40px'><b id=y>t</b></div></div>",
        &script(
            "$('h').attachShadow({mode:'open'}).innerHTML = '<div class=b style=\"height:3px\"></div><slot name=other></slot>'; \
             const cs = getComputedStyle($('x')), cy = getComputedStyle($('y')); \
             return [H('h'), $('x').getClientRects().length, $('y').getClientRects().length, \
                     JSON.stringify(cs.display), JSON.stringify(cy.display), JSON.stringify(cs.getPropertyValue('height'))].join()",
        ),
    );
    assert_eq!(r, "3,0,0,\"\",\"\",\"\"");
}

#[test]
fn style_inherits_along_flat_tree() {
    // Назначенный узел наследует от слота, а слот — от своего родителя в тени (красный div),
    // не от хозяина (синий); узел тени без своего цвета — от хозяина.
    let r = run(
        "<div id=h style='color: rgb(0, 0, 255); font-size: 20px'><i id=a class=b></i></div>",
        &script(
            "const r = $('h').attachShadow({mode:'open'}); \
             r.innerHTML = '<p id=p class=b style=\"color: rgb(255, 0, 0)\"><slot></slot></p><u id=u class=b></u>'; \
             return [getComputedStyle($('a')).color, getComputedStyle(r.getElementById('u')).color, \
                     getComputedStyle(r.getElementById('u')).fontSize, getComputedStyle($('a')).fontSize].join('|')",
        ),
    );
    assert_eq!(r, "rgb(255, 0, 0)|rgb(0, 0, 255)|20px|20px");
}

#[test]
fn nested_hosts_flatten_slots() {
    // Слот внешнего корня стоит в светлых детях внутреннего хозяина и назначен его слоту:
    // внутри внутреннего корня — блок 2, затем слот, затем светлый узел внешнего хозяина (9).
    let r = run(
        "<div id=o><i id=c class=b style='height:9px'></i></div>",
        &script(
            "const ro = $('o').attachShadow({mode:'open'}); ro.innerHTML = '<div id=ih><slot id=os></slot></div>'; \
             ro.getElementById('ih').attachShadow({mode:'open'}).innerHTML = '<div class=b style=\"height:2px\"></div><slot></slot>'; \
             return [top('c'), H('c'), H('o'), ro.getElementById('ih').offsetHeight].join()",
        ),
    );
    assert_eq!(r, "2,9,11,11");
}

#[test]
fn manual_assignment_is_laid_out() {
    let r = run(
        "<div id=h><i id=a class=b style='height:6px'></i><i id=b class=b style='height:8px'></i></div>",
        &script(
            "const r = $('h').attachShadow({mode:'open', slotAssignment:'manual'}); r.innerHTML = '<slot id=s></slot>'; \
             const before = [H('h'), $('a').getClientRects().length]; \
             r.getElementById('s').assign($('b')); \
             return [...before, H('h'), top('b'), $('a').getClientRects().length].join()",
        ),
    );
    assert_eq!(r, "0,0,8,0,0");
}

#[test]
fn flat_tree_mutations_invalidate_layout() {
    // Каждое чтение после мутации видит новую раскладку: attachShadow над уже разложенным
    // хозяином; смена `slot`; вставка и удаление в корне; смена `name` и удаление слота.
    let r = run(
        "<div id=h><i id=a class=b style='height:6px'></i></div>",
        &script(
            "const out = [H('h'), $('a').getClientRects().length]; \
             const r = $('h').attachShadow({mode:'open'}); const td = () => r.getElementById('d').getBoundingClientRect().top; \
             out.push(H('h'), $('a').getClientRects().length); \
             r.innerHTML = '<slot name=n id=s></slot><div id=d class=b style=\"height:3px\"></div>'; out.push(H('h')); \
             $('a').setAttribute('slot', 'n'); out.push(H('h'), td()); \
             r.getElementById('s').setAttribute('name', 'm'); out.push(H('h'), td()); \
             r.getElementById('s').name = 'n'; out.push(H('h'), td()); \
             r.getElementById('d').remove(); out.push(H('h')); \
             r.appendChild(document.createElement('div')).className = 'b'; r.lastChild.style.height = '11px'; out.push(H('h')); \
             r.getElementById('s').remove(); out.push(H('h'), $('a').getClientRects().length); \
             $('a').removeAttribute('slot'); r.innerHTML = '<slot></slot>'; out.push(H('h')); \
             return out.join()",
        ),
    );
    // 6,1 | 0,0 | 3 (слот `n` пуст, светлый без слота) | 9,6 | 3,0 | 9,6 | 6 | 17 | 11,0 | 6
    assert_eq!(r, "6,1,0,0,3,9,6,3,0,9,6,6,17,11,0,6");
}

#[test]
fn shadow_style_element_does_not_reach_document() {
    // `<style>` в тени не становится таблицей документа: блок документа остаётся высотой потомка (10px), не 99px.
    let r = run(
        "<div id=d><i class=b style='height:10px'></i></div><div id=h></div>",
        &script(
            "$('h').attachShadow({mode:'open'}).innerHTML = '<style>div { height: 99px }</style><i class=b></i>'; \
             return H('d')",
        ),
    );
    assert_eq!(r, "10");
}

#[test]
fn document_sheets_include_unassigned_host_children() {
    // Таблицы документа — по DOM-дереву (Blink `TreeOrderedList`): `<style>` среди неназначенных
    // светлых детей хозяина (вне плоского дерева) действует на документ.
    let r = run(
        "<div id=h><style slot=none>#d { height: 77px }</style></div><div id=d></div>",
        &script("$('h').attachShadow({mode:'open'}).innerHTML = '<slot name=other></slot>'; return H('d')"),
    );
    assert_eq!(r, "77");
}

#[test]
fn document_sheets_keep_document_order() {
    // Две таблицы — дети хозяина, назначены слотам в обратном порядке: в плоском дереве `B`, `A`;
    // в документе `A`, `B`. Каскад — по порядку документа: побеждает позднее `B` (22).
    let r = run(
        "<div id=h><style slot=y>#d { height: 11px }</style><style slot=x>#d { height: 22px }</style></div><div id=d></div>",
        &script("$('h').attachShadow({mode:'open'}).innerHTML = '<slot name=x></slot><slot name=y></slot>'; return H('d')"),
    );
    assert_eq!(r, "22");
}

#[test]
fn offset_parent_skips_closed_shadow_ancestors() {
    // Назначенный светлый элемент: предки в плоском дереве — слот, `position: relative` блок закрытого
    // корня (область не входит в области-предки элемента — `LayoutObject::OffsetParent(base)`
    // пропускает), хозяин (static), `body` — им подъём и кончается. Хозяин `relative` — он.
    let r = run(
        "<div id=sp class=b style='height:10px'></div><div id=h><i id=a class=b style='height:4px'></i></div>\
         <div id=h2 style='position:relative'><i id=a2 class=b style='height:4px'></i></div>",
        &script(
            "const mk = h => h.attachShadow({mode:'closed'}).innerHTML = '<div style=\"position:relative;margin-top:5px\"><slot></slot></div>'; \
             mk($('h')); mk($('h2')); \
             return [$('a').offsetParent === document.body, $('a2').offsetParent === $('h2'), $('h').offsetParent === document.body].join()",
        ),
    );
    assert_eq!(r, "true,true,true");
}

#[test]
fn inner_text_of_assigned_text_uses_slot_style() {
    // Текст назначен слоту в `white-space: pre` блоке корня: объект раскладки текста — ребёнок слота,
    // пробелы сохраняются (стиль по плоскому дереву; обход `innerText` — по DOM).
    let r = run(
        "<div id=h>a   b</div><div id=g>a   b</div>",
        &script(
            "$('h').attachShadow({mode:'open'}).innerHTML = '<div style=\"white-space:pre\"><slot></slot></div>'; \
             $('g').attachShadow({mode:'open'}).innerHTML = '<div><slot></slot></div>'; \
             return JSON.stringify([$('h').innerText, $('g').innerText])",
        ),
    );
    assert_eq!(r, "[\"a   b\",\"a b\"]");
}

#[test]
fn offset_top_left_sum_through_hidden_offset_parents() {
    // Закрытый корень: блок `position: relative` (left 7, top 3, padding 5 сверху и 9 слева) со
    // слотом, под блоком 10px. Светлый `a` назначен слоту. `offsetParent` — `body` (блок корня скрыт
    // от `a`, хозяин static). Blink `OffsetTopOrLeft` суммирует смещения `a` в блоке корня
    // (top 5, left 9: сдвиг `relative` блока сидит и на нём, и на содержимом — относительно
    // блока он сокращается) и блока корня в `body` (top 10 + 3, left 0 + 7): 18 и 16 — это же
    // положение `a` в окне (`body` без полей). Округление — по сумме (`AdjustedOffsetForZoom`).
    let r = run(
        "<div id=sp class=b style='height:10px'></div><div id=h><i id=a class=b style='height:4px'></i></div>",
        &script(
            "$('h').attachShadow({mode:'closed'}).innerHTML = \
               '<div style=\"position:relative;left:7px;top:3px;padding:5px 0 0 9px\"><slot></slot></div>'; \
             const b = $('a').getBoundingClientRect(); \
             return [$('a').offsetParent === document.body, $('a').offsetTop, $('a').offsetLeft, b.top, b.left].join()",
        ),
    );
    assert_eq!(r, "true,18,16,18,16");
}
