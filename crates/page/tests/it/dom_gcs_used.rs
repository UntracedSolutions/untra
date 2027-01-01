//! `getComputedStyle`: используемые значения раскладки (Blink `CSSValueFromComputedStyleInternal`
//! с `LayoutObject`: `margin-*`, `padding-*`, `width`/`height`, `*-origin`, `grid-template-*`),
//! раскладка только для зависящих от неё свойств и новые виды псевдоэлементов (`::selection`,
//! `::highlight()`, `::placeholder`, `::backdrop`). Ожидания — Chrome 157 linux headless на той же
//! разметке при окне 1200×657 — его и задаёт [`page_on`] профилю windows-x64.

use std::sync::Arc;
use untra_dom::layout_count_for_testing as layouts;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

const HTML: &str = r#"<!DOCTYPE html><html><head><style>
body{margin:0}
#c{width:800px}
#a{width:200px;margin:0 auto}
#b{width:200px;margin-left:auto;margin-right:100px}
#p{width:200px;margin:10% 5%;padding-left:5%}
#r{position:relative;width:800px;height:100px}
#r>div{position:absolute;left:0;right:0;width:200px;height:20px;margin:auto}
#r>#ab1{top:0;bottom:0}
#f{display:flex;width:800px}
#f>div{width:100px;margin-left:auto}
#n{display:none;margin-left:auto}
#s{margin-left:auto}
#s7{margin-left:7px}
#w1{width:200px;height:50px;padding:10px;border:5px solid}
#w2{width:200px;height:50px;padding:10px;border:5px solid;box-sizing:border-box}
#w3{padding:10px;border:5px solid}
#fs{display:flex;width:300px}
#fs>div{width:200px;height:10px}
#ib{display:inline-block}
#ib>div{width:50px;height:30px}
#sc{width:100px;height:100px;overflow:scroll}
#o{width:200px;height:100px}
#oz{width:200px;height:100px;transform-origin:10px 20px 5px;perspective-origin:25% 75%}
#g{display:grid;width:800px;grid-template-columns:1fr 3fr}
#g>div{height:20px}
#d::selection{color:rgb(0,128,0)}
#d::highlight(x){color:rgb(0,0,255)}
#i::placeholder{color:rgb(255,0,0)}
#d::backdrop{color:rgb(1,2,3)}
#i{color:rgb(4,5,6)}
</style></head><body>
<div id=c><div id=a></div><div id=b></div><div id=p></div></div>
<div id=r><div id=ab1></div><div id=ab2></div></div>
<div id=f><div id=fi></div></div>
<div id=n></div><span id=s>x</span><span id=s7>x</span>
<div id=w1></div><div id=w2></div><div id=c2 style="width:800px"><div id=w3></div></div>
<div id=fs><div id=fs1></div><div></div></div>
<span id=ib><div></div></span>
<div id=sc></div>
<div id=o></div><div id=oz></div><span id=so>x</span>
<div id=g><div></div><div></div></div>
<div id=d>t</div><input id=i placeholder=p>
</body></html>"#;

/// Строчные `display: inline` с полями и `margin: auto`: атомарные (замещаемые, поля формы) и
/// строчные (`object` с запасным содержимым, `embed` без `src`, `radio`/`progress`/`meter` с
/// `appearance: none`).
const INLINE_HTML: &str = r#"<!DOCTYPE html><html><head><style>
body{margin:0}.x{padding:10px;margin:auto;display:inline}.n{appearance:none}
</style></head><body><p>
<object class=x id=o1>нет</object><object class=x id=o2></object><object class=x id=o3><!--c--></object><embed class=x id=e1>
<progress class=x id=pr1></progress><progress class="x n" id=pr2></progress><meter class="x n" id=m2></meter>
<input class="x n" type=radio id=r1><input class="x n" id=i1><button class="x n" id=b1>b</button>
<img class=x id=im><canvas class=x id=cv></canvas>
<select id=s1><option id=op1>a</option></select></p></body></html>"#;

/// Вставки и `transform` (вторая волна): позиционированные боксы в `#cb` (поле отступа 400×200),
/// строчные с `position: relative`, боксы с `transform`, элементы без бокса, `::before`.
const INSET_HTML: &str = r#"<!DOCTYPE html><html><head><style>
body{margin:0}
#cb{position:relative;width:400px;height:200px;padding:10px;border:3px solid}
#r1{position:relative;top:10px;left:5px;width:50px;height:20px}
#r2{position:relative;top:10%;left:10%;width:50px;height:20px}
#r3{position:relative;width:50px;height:20px}
#r4{position:relative;right:20px;bottom:7%;width:50px;height:20px}
#a1{position:absolute;left:30px;top:auto;width:50px;height:20px;margin:4px}
#a2{position:absolute;right:10%;bottom:5px;width:50px;height:20px}
#f1{position:fixed;top:12px;right:auto;bottom:auto;left:auto;width:50px;height:20px}
#s1{position:sticky;top:5px;left:10%;width:50px;height:20px}
#st{top:10px;left:10%;right:auto;width:50px;height:20px}
#n{display:none;position:relative;top:10%;left:auto;transform:translate(10px)}
#in1{position:relative;top:10%;left:5px}
#in2{position:relative;left:auto;right:10%;top:auto;bottom:4px}
#t0{width:100px;height:50px}
#t1{width:100px;height:50px;transform:translate(10px,20px) rotate(90deg)}
#t2{width:100px;height:50px;transform:translateZ(5px) rotateX(30deg)}
#t3{width:100px;height:50px;transform:translate(50%,10%)}
#t4{transform:translate(50%,10%) scale(2)}
#t5{width:100px;height:50px;transform:translate(10px) translate(-10px)}
#hid{display:none}#hid>div{transform:scale(2);position:relative;left:auto;top:10%}
#ps::before{content:'x';position:relative;top:10%;left:auto;transform:translate(50%)}
#lg{position:relative;inset-inline-start:10%;inset-block-end:auto;width:50px;height:20px}
#ins{position:relative;inset:10% auto auto 5px;width:50px;height:20px}
#ct{display:contents;position:relative;top:10%;transform:scale(2)}
</style></head><body>
<div id=cb><div id=r1></div><div id=r2></div><div id=r3></div><div id=r4></div><div id=a1></div><div id=a2></div><div id=f1></div><div id=s1></div><div id=st></div><div id=n></div><div id=lg></div><div id=ins></div>
<p><span id=in1>x</span><span id=in2>y</span><span id=t4>z</span></p></div>
<div id=t0></div><div id=t1></div><div id=t2></div><div id=t3></div><div id=t5></div><div id=hid><div id=hc></div></div><div id=ps>p</div><div id=ct>c</div>
</body></html>"#;

fn page() -> Page {
    page_on(HTML)
}

fn page_on(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile: Profile = untra_profile::load(text).expect("пример профиля");
    // Окно, при котором сняты ожидания.
    (profile.screen.window.inner_width, profile.screen.window.inner_height) = (1200, 657);
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    crate::testfonts::setup();
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

const PRELUDE: &str = "var out=[];var t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name)}};\
    var g=(id,p,ps)=>getComputedStyle(document.getElementById(id),ps)[p];";

fn check(body: &str, want: &[&str]) {
    check_on(HTML, body, want);
}

fn check_on(html: &str, body: &str, want: &[&str]) {
    check_page(page_on(html), body, want);
}

/// Как [`check_on`], но с профилем linux-x64: шрифты профиля есть на хосте ворот (у windows-x64
/// их может не быть — у текста и полей нулевая ширина), ожидания — Chrome 157 linux headless.
fn check_linux(html: &str, body: &str, want: &[&str]) {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    crate::testfonts::setup();
    check_page(Page::load_with(html.as_bytes(), opts).expect("загрузка"), body, want);
}

fn check_page(mut p: Page, body: &str, want: &[&str]) {
    let got = p.evaluate(&format!("{PRELUDE}{body};out.join('\\n')")).expect("сценарий");
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

/// `margin-*`/`padding-*`: не фиксированные (`auto`, `%`) — `MarginOutsets`/`ComputedPaddingOutsets`
/// бокса; фиксированные, строчный бокс и элемент без бокса — вычисленное.
#[test]
fn margins_and_paddings() {
    check(
        r#"t('a',()=>[g('a','marginLeft'),g('a','marginRight'),g('a','marginTop'),g('a','margin')]);
t('b',()=>g('b','marginLeft'));
t('p',()=>[g('p','marginTop'),g('p','marginBottom'),g('p','marginLeft'),g('p','marginRight'),g('p','paddingLeft'),g('p','padding')]);
t('ab',()=>[g('ab1','margin'),g('ab2','marginTop'),g('ab2','margin')]);
t('f',()=>g('fi','marginLeft'));
t('none',()=>[g('n','marginLeft'),g('s','marginLeft'),g('s7','marginLeft')])"#,
        &[
            "a: [\"300px\",\"300px\",\"0px\",\"0px 300px\"]",
            "b: \"500px\"",
            "p: [\"80px\",\"80px\",\"40px\",\"40px\",\"40px\",\"0px 0px 0px 40px\"]",
            "ab: [\"40px 300px\",\"0px\",\"0px 300px\"]",
            "f: \"700px\"",
            "none: [\"auto\",\"auto\",\"7px\"]",
        ],
    );
}

/// `width`/`height` (`UsedBoxSize`): рамка у `border-box`, поле отступа без полос прокрутки минус
/// поля у `content-box`; строчный бокс — вычисленное, `inline-block` — бокс.
#[test]
fn box_sizes() {
    check(
        r#"t('w',()=>[g('w1','width'),g('w1','height'),g('w2','width'),g('w2','height'),g('w3','width'),g('w3','height'),g('w3','inlineSize'),g('w3','blockSize')]);
t('fs',()=>g('fs1','width'));
t('span',()=>[g('s','width'),g('s','height'),g('ib','width'),g('ib','height')]);
t('sc',()=>[g('sc','width'),g('sc','height')]);
const off=document.createElement('div');off.style.marginLeft='auto';off.style.width='10px';
t('detached',()=>[getComputedStyle(off).marginLeft,getComputedStyle(off).width])"#,
        &[
            "w: [\"200px\",\"50px\",\"200px\",\"50px\",\"770px\",\"0px\",\"770px\",\"0px\"]",
            "fs: \"150px\"",
            "span: [\"auto\",\"auto\",\"50px\",\"30px\"]",
            "sc: [\"85px\",\"85px\"]",
            "detached: [\"\",\"\"]",
        ],
    );
}

/// `transform-origin`/`perspective-origin` от рамки бокса (у строчного — пустая рамка, без бокса —
/// вычисленное); `grid-template-*` у grid-контейнера — используемые дорожки.
#[test]
fn origins_and_grid() {
    check(
        r#"t('origin',()=>[g('o','transformOrigin'),g('o','perspectiveOrigin'),g('oz','transformOrigin'),g('oz','perspectiveOrigin'),g('so','transformOrigin'),g('so','perspectiveOrigin'),g('n','transformOrigin')]);
t('grid',()=>[g('g','gridTemplateColumns'),g('g','gridTemplateRows')])"#,
        &[
            "origin: [\"100px 50px\",\"100px 50px\",\"10px 20px 5px\",\"50px 75px\",\"0px 0px\",\"0px 0px\",\"50% 50%\"]",
            "grid: [\"200px 600px\",\"20px\"]",
        ],
    );
}

/// Раскладка — только для свойств, зависящих от неё (Blink `UpdateStyleAndLayoutIfNeeded`):
/// чтение `color` её не запускает, повторные чтения `width` без изменений — одна раскладка.
#[test]
fn layout_only_when_needed() {
    let mut p = page();
    p.evaluate("document.getElementById('w1').style.width='210px'").expect("сценарий");
    let before = layouts();
    let color = p.evaluate("[1,2,3].map(()=>getComputedStyle(document.getElementById('w1')).color).join()").expect("сценарий");
    assert_eq!(color, "rgb(0, 0, 0),rgb(0, 0, 0),rgb(0, 0, 0)");
    assert_eq!(layouts(), before);
    // `margin` с четырьмя фиксированными сторонами — без раскладки (`Margin::IsLayoutDependent`).
    let m = p.evaluate("getComputedStyle(document.getElementById('w1')).margin").expect("сценарий");
    assert_eq!(m, "0px");
    assert_eq!(layouts(), before);
    // Вставки: у `static` и у фиксированной длины — вычисленное (`ValueForPositionOffset`,
    // computed_style_utils.cc:802-810), `transform: none` — `none` (`ResolvedTransform`, :3417):
    // от раскладки не зависят, раскладки нет.
    let v = p
        .evaluate("var e=id=>getComputedStyle(document.getElementById(id));[e('ab1').top,e('ab1').inset,e('s').left,e('s').top,e('o').transform].join()")
        .expect("сценарий");
    assert_eq!(v, "0px,0px,auto,auto,none");
    assert_eq!(layouts(), before);
    let w = p.evaluate("var s=getComputedStyle(document.getElementById('w1'));[s.width,s.width,s.marginLeft,s.margin].join()").expect("сценарий");
    assert_eq!(w, "210px,210px,0px,0px");
    assert_eq!(layouts(), before + 1);
    // `auto` у позиционированного и `transform` бокса — используемые, раскладка уже есть.
    let v = p.evaluate("[e('ab2').top,e('ab2').bottom].join()").expect("сценарий");
    assert_eq!(v, "0px,80px");
    assert_eq!(layouts(), before + 1);
    // Изменение стиля — новая раскладка только при чтении зависящего от неё значения.
    p.evaluate("document.getElementById('o').style.transform='translate(10%)'").expect("сценарий");
    assert_eq!(p.evaluate("e('o').color").expect("сценарий"), "rgb(0, 0, 0)");
    assert_eq!(layouts(), before + 1);
    assert_eq!(p.evaluate("e('o').transform").expect("сценарий"), "matrix(1, 0, 0, 1, 20, 0)");
    assert_eq!(layouts(), before + 2);
}

/// `top`/`right`/`bottom`/`left`, `inset`, `inset-*` (`ValueForPositionOffset`,
/// computed_style_utils.cc:767): без бокса, `static` и фиксированная длина — вычисленное
/// (:802-810); `absolute`/`fixed` — `OutOfFlowInsetsForGetComputedStyle` (:815-845, `auto` —
/// от края поля отступа содержащего блока до бокса с полями); `sticky` — ограничения липкости
/// (:847-868, без ограничения — вычисленное); `relative`: проценты от содержимого контейнера
/// (:872-883), `auto` — минус противоположная, обе `auto` — `0px` (:885-…); строчный бокс —
/// проценты и `auto` при процентной противоположной остаются вычисленными (нет `LayoutBox`).
/// Ожидания — Chrome 157 linux headless (окно 1200×657) на этой разметке.
#[test]
fn used_insets() {
    check_on(
        INSET_HTML,
        r#"var sides=id=>['top','right','bottom','left'].map(p=>g(id,p)).join(' ');
for (const id of ['r1','r2','r3','r4','a1','a2','f1','s1','st','n','in1','in2','hc','lg','ins','ct']) t(id,()=>sides(id));
t('logical',()=>[g('lg','insetInlineStart'),g('lg','insetBlockEnd'),g('lg','inset'),g('ins','inset')]);
const off=document.createElement('div');off.style.cssText='position:relative;top:10%;left:auto;transform:scale(2)';
t('detached',()=>[getComputedStyle(off).top,getComputedStyle(off).left,getComputedStyle(off).transform])"#,
        &[
            "r1: \"10px -5px -10px 5px\"",
            "r2: \"20px -40px -20px 40px\"",
            "r3: \"0px 0px 0px 0px\"",
            "r4: \"-14px 20px 14px -20px\"",
            "a1: \"90px 332px 102px 30px\"",
            "a2: \"195px 42px 5px 328px\"",
            "f1: \"12px 1137px 625px 13px\"",
            "s1: \"5px auto auto 120px\"",
            "st: \"10px auto auto 10%\"",
            "n: \"10% auto auto auto\"",
            "in1: \"10% -5px auto 5px\"",
            "in2: \"-4px 10% 4px auto\"",
            "hc: \"10% auto auto auto\"",
            "lg: \"0px -40px 0px 40px\"",
            "ins: \"20px -5px -20px 5px\"",
            "ct: \"10% auto auto auto\"",
            "logical: [\"40px\",\"0px\",\"0px -40px 0px 40px\",\"20px -5px -20px 5px\"]",
            "detached: [\"\",\"\",\"\"]",
        ],
    );
}

/// `transform` (`ResolvedTransform`, computed_style_utils.cc:3414): без бокса и при
/// `transform: none` — `none` (:3417-3419); иначе матрица списка `transform` от рамки бокса без
/// `transform-origin` (`ValueForTransform`, :3138: плоская — `matrix()`, иначе `matrix3d()` по
/// столбцам, числа `CSSNumericLiteralValue`); у строчного бокса рамка пустая — проценты 0.
/// Ожидания — Chrome 157 linux headless на этой разметке.
#[test]
fn used_transform() {
    check_on(
        INSET_HTML,
        r#"for (const id of ['t0','t1','t2','t3','t4','t5','n','hc','ct']) t(id,()=>g(id,'transform'))"#,
        &[
            "t0: \"none\"",
            "t1: \"matrix(0, 1, -1, 0, 10, 20)\"",
            "t2: \"matrix3d(1, 0, 0, 0, 0, 0.866025, 0.5, 0, 0, -0.5, 0.866025, 0, 0, 0, 5, 1)\"",
            "t3: \"matrix(1, 0, 0, 1, 50, 5)\"",
            "t4: \"matrix(2, 0, 0, 2, 0, 0)\"",
            "t5: \"matrix(1, 0, 0, 1, 0, 0)\"",
            "n: \"none\"",
            "hc: \"none\"",
            "ct: \"none\"",
        ],
    );
}

/// Текстовый `input` с `appearance: none`: у Blink `LayoutTextControl` при любом `appearance`
/// (атомарный и со строчным `display`, display не меняется), собственная ширина — 20 средних
/// знаков (`LayoutTextControlSingleLine`). Ожидания — Chrome 157 linux headless. `clientWidth`
/// не проверяется: у Chrome 171 (поле содержимого), у раскладки — поле отступа (заявка G).
#[test]
fn text_input_appearance_none() {
    check_linux(
        r#"<!DOCTYPE html><html><head><style>
body{margin:0}.x{padding:10px;margin:auto;display:inline}.n{appearance:none}
</style></head><body><p>
<input class="x n" id=i1><input class="x" id=i2><input class="n" id=i3><input id=i4><input class=n id=i5 style="display:block">
</p></body></html>"#,
        r#"for(const id of ['i1','i2','i3','i4','i5']){const e=document.getElementById(id);t(id,()=>[g(id,'width'),g(id,'height'),e.offsetWidth,g(id,'display')])}"#,
        &[
            "i1: [\"171px\",\"15px\",195,\"inline\"]",
            "i2: [\"171px\",\"15px\",195,\"inline-block\"]",
            "i3: [\"171px\",\"15px\",179,\"inline-block\"]",
            "i4: [\"171px\",\"15px\",179,\"inline-block\"]",
            "i5: [\"171px\",\"15px\",179,\"block\"]",
        ],
    );
}

/// `select` с `appearance: base-select`: `display: inline` приводится к `inline-block` (атомарный,
/// `marginLeft` — используемый `0px`), обычный выпадающий — используемые размеры. Размеры
/// `base-select` не проверяются (долг SPEC, заявка G): Chrome — `80.9062px`×`29px` и
/// `display: inline-flex` из стилей агента, при `display: block` — ширина 1200px; у нас
/// раскладка ведёт его как обычный список (59px×19px). Ожидания — Chrome 157 linux headless.
#[test]
fn base_select_sizes() {
    check_linux(
        r#"<!DOCTYPE html><html><head><style>
body{margin:0}.b{appearance:base-select}.x{padding:10px;margin:auto;display:inline}
</style></head><body><p>
<select class="b x" id=s2><option>alpha</option></select>
<select id=s4><option>alpha</option></select>
</p></body></html>"#,
        r#"t('s2',()=>[g('s2','marginLeft'),g('s2','display')]);
t('s4',()=>[g('s4','width'),g('s4','height'),g('s4','marginLeft'),g('s4','display')])"#,
        &["s2: [\"0px\",\"inline-block\"]", "s4: [\"59px\",\"19px\",\"0px\",\"inline-block\"]"],
    );
}

/// `::before`: методы раскладки боксы псевдоэлементов не обслуживают — вставки и `transform`
/// вычисленные (долг SPEC dom; Chrome 157 отдаёт используемые: `10%`, `0px`, `auto`, `0px`,
/// `matrix(1, 0, 0, 1, 0, 0)`).
#[test]
fn pseudo_insets_computed() {
    check_on(
        INSET_HTML,
        r#"t('ps',()=>['top','right','bottom','left','transform'].map(p=>g('ps',p,'::before')))"#,
        &["ps: [\"10%\",\"auto\",\"auto\",\"auto\",\"translate(50%)\"]"],
    );
}

/// Новые виды псевдоэлементов: стиль подсветок, `::placeholder`, `::backdrop`; имя `::highlight()`
/// с учётом регистра и экранированием; `::-webkit-input-placeholder` — сам элемент; у
/// псевдоэлемента без своего бокса — вычисленные значения.
#[test]
fn pseudo_kinds() {
    check(
        r#"t('selection',()=>[g('d','color','::selection'),g('d','color','::highlight(x)'),g('d','color','::highlight(X)'),g('d','color','::highlight( \\78 )'),g('i','color','::placeholder'),g('d','color','::backdrop'),g('i','color','::-webkit-input-placeholder')]);
t('lens',()=>['::highlight','::highlight()','::highlight(1)','::highlight(*)','::selection','::search-text','::scroll-marker','::placeholder','::details-content','::picker(select)','::checkmark'].map(a=>getComputedStyle(document.body,a).length>0));
t('pseudo-margin',()=>[g('d','marginLeft','::selection'),g('d','width','::backdrop')])"#,
        &[
            "selection: [\"rgb(0, 128, 0)\",\"rgb(0, 0, 255)\",\"rgb(0, 0, 0)\",\"rgb(0, 0, 255)\",\"rgb(255, 0, 0)\",\"rgb(1, 2, 3)\",\"rgb(4, 5, 6)\"]",
            "lens: [false,false,false,false,true,true,true,true,true,true,true]",
            "pseudo-margin: [\"0px\",\"auto\"]",
        ],
    );
}

/// Строчный бокс — по признакам раскладки, не по имени элемента: `object` с запасным содержимым
/// (текст, комментарий) и `embed` без `src` — строчные (вычисленные, ширина не отрицательная);
/// `radio`/`progress`/`meter` с `appearance: none` — строчные (Blink `LayoutInline`); поля формы,
/// `img`, `canvas`, пустой `object` — атомарные; `option` выпадающего `select` — без бокса. Не
/// проверяется (расходится раскладка, долг SPEC) строчный `fieldset` (Chrome — атомарный).
#[test]
fn atomic_and_inline_elements() {
    check_on(
        INLINE_HTML,
        r#"t('inline',()=>['o1','o3','e1','pr2','m2','r1'].map(i=>g(i,'width')+' '+g(i,'marginLeft')));
t('atomic',()=>['o2','pr1','i1','b1','im','cv'].map(i=>g(i,'marginLeft')));
t('sizes',()=>['o2','im','cv'].map(i=>g(i,'width')));
t('option',()=>[g('op1','width'),g('op1','height')])"#,
        &[
            "inline: [\"auto auto\",\"auto auto\",\"auto auto\",\"160px auto\",\"80px auto\",\"auto auto\"]",
            "atomic: [\"0px\",\"0px\",\"0px\",\"0px\",\"0px\",\"0px\"]",
            "sizes: [\"300px\",\"0px\",\"300px\"]",
            "option: [\"auto\",\"auto\"]",
        ],
    );
}

