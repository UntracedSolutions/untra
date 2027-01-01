//! CSS Typed OM: классы значений, разбор, `attributeStyleMap` и `computedStyleMap()`.
//! Ожидания — ответы Chrome for Testing 157 на те же выражения.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

const PAGE: &str = "<!DOCTYPE html><style>#c { --reg: 1px; color: red; width: 10em; background-image: url(a.png), none; \
    transform: translate(1px, 2px); transition-duration: 1s, 2s; margin: 1px 2px; line-height: 2; } \
    #n { display: none; width: 50%; }</style><div id=d></div><div id=c style='font-size: 10px'></div><div id=n></div>\
    <script>const d = document.getElementById('d'), map = d.attributeStyleMap, px = v => CSS.px(v);\
    const show = v => Array.isArray(v) ? '[' + v.map(show).join('; ') + ']' : v !== null && typeof v === 'object' ? v.constructor.name + ' ' + v : String(v);\
    const t = f => { try { return show(f()); } catch (e) { return e.name + ': ' + e.message; } };\
    const at = () => d.getAttribute('style');\
    const M = (...a) => new DOMMatrix(...a), F = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16], A = m => Array.from(m.toFloat64Array());</script>";

fn load() -> Page {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("профиль");
    let opts = LoadOptions {
        profile: Some(Arc::new(profile)),
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

/// Выражение и ответ Chrome на него; расхождения собираются все сразу.
fn check(cases: &[(&str, &str)]) {
    let mut p = load();
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(src, want)| {
            let got = p.evaluate(&format!("t(() => ({src}))")).unwrap_or_else(|e| format!("ошибка: {e}"));
            (got != *want).then(|| format!("{src}\n  надо  {want}\n  стало {got}"))
        })
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn numeric_construction_and_arithmetic() {
    check(&[
        ("new CSSUnitValue(1, 'PX')", "CSSUnitValue 1px"),
        ("new CSSUnitValue(1, '%').unit", "percent"),
        ("new CSSUnitValue(1, 'nope')", "TypeError: Failed to construct 'CSSUnitValue': Invalid unit: nope"),
        ("[CSS.Q(1.5), CSS.kHz(1.5), CSS.number(1.5)]", "[CSSUnitValue 1.5q; CSSUnitValue 1.5khz; CSSUnitValue 1.5]"),
        ("px(1).add(px(2))", "CSSUnitValue 3px"),
        ("px(1).add(CSS.in(1))", "CSSMathSum calc(1px + 1in)"),
        ("px(1).add(CSS.s(1))", "TypeError: Failed to execute 'add' on 'CSSNumericValue': Incompatible types"),
        ("px(1).sub(px(3), CSS.em(1))", "CSSMathSum calc(1px + -3px + -1em)"),
        ("px(2).mul(3)", "CSSUnitValue 6px"),
        ("px(2).div(0)", "RangeError: Failed to execute 'div' on 'CSSNumericValue': Can't divide-by-zero"),
        ("px(2).div(px(4))", "CSSMathProduct calc(2px / 4px)"),
        ("px(1).max(px(2), CSS.percent(5))", "CSSMathMax max(1px, 2px, 5%)"),
        ("[px(1).equals(px(1), px(1)), px(1).equals(1), px(1).equals(), CSS.in(1).equals(px(96))]", "[true; false; true; false]"),
        ("CSS.px(1).to('in')", "CSSUnitValue 0.0104167in"),
        ("CSS.em(1).to('px')", "TypeError: Failed to execute 'to' on 'CSSNumericValue': Cannot convert to px"),
        ("px(1).to('nope')", "SyntaxError: Failed to execute 'to' on 'CSSNumericValue': Invalid unit for conversion"),
        ("px(1).add(CSS.em(1)).toSum()", "CSSMathSum calc(1em + 1px)"),
        ("px(1).toSum('px', 'em')", "CSSMathSum calc(1px + 0em)"),
        ("px(1).toSum('em')", "TypeError: Failed to execute 'toSum' on 'CSSNumericValue': There were leftover terms that were not converted"),
        ("new CSSMathSum()", "SyntaxError: Failed to construct 'CSSMathSum': Arguments can't be empty"),
        ("new CSSMathSum(px(1), new CSSMathNegate(new CSSMathSum(px(1), px(2))))", "CSSMathSum calc(1px - (1px + 2px))"),
        ("new CSSMathInvert(new CSSMathInvert(2))", "CSSMathInvert calc(1 / (1 / 2))"),
        ("new CSSMathClamp(px(1), CSS.percent(5), px(9))", "CSSMathClamp clamp(1px, 5%, 9px)"),
        ("JSON.stringify(new CSSMathSum(px(1), CSS.percent(1)).type())", r#"{"length":1,"percentHint":"length"}"#),
        (
            "(() => { const a = px(1), s = new CSSMathSum(a, px(2)); a.value = 10; return [s, s.values[0] === a, s.values === s.values, s.values.length, s.values[9]]; })()",
            "[CSSMathSum calc(10px + 2px); true; true; 2; undefined]",
        ),
    ]);
}

#[test]
fn numeric_parse() {
    check(&[
        ("CSSNumericValue.parse(' 1px ')", "CSSUnitValue 1px"),
        ("CSSNumericValue.parse('1px 2px')", "SyntaxError: Failed to execute 'parse' on 'CSSNumericValue': Invalid math expression"),
        ("CSSNumericValue.parse('calc(1in)')", "CSSMathSum calc(96px)"),
        ("CSSNumericValue.parse('calc(1px + 2px * 3)')", "CSSMathSum calc(7px)"),
        ("CSSNumericValue.parse('max(1px)')", "CSSUnitValue 1px"),
        ("CSSNumericValue.parse('hypot(1em, 2em)')", "SyntaxError: Failed to execute 'parse' on 'CSSNumericValue': Invalid math expression"),
        ("[...CSSNumericValue.parse('calc(-1 * (1px + 2em))').values]", "[CSSUnitValue -1px; CSSMathNegate calc(-2em)]"),
    ]);
}

#[test]
fn style_value_parse() {
    check(&[
        ("CSSStyleValue.parse('WIDTH', 'auto')", "CSSKeywordValue auto"),
        ("CSSStyleValue.parse('nope', '1px')", "TypeError: Failed to execute 'parse' on 'CSSStyleValue': Invalid property name"),
        (
            "CSSStyleValue.parse('width', '1px !important')",
            "TypeError: Failed to execute 'parse' on 'CSSStyleValue': The value provided ('1px !important') could not be parsed as a 'width'.",
        ),
        ("CSSStyleValue.parse('--x', ' a var(--b, c) ')", "CSSUnparsedValue a var(--b, c)"),
        ("CSSStyleValue.parse('color', 'red')", "CSSStyleValue red"),
        ("CSSStyleValue.parse('color', 'currentcolor')", "CSSKeywordValue currentcolor"),
        ("CSSStyleValue.parse('background-image', 'url(a.png)')", "CSSImageValue url(\"a.png\")"),
        ("CSSStyleValue.parse('transform', 'translate(1px, 2px) rotate(3deg)')", "CSSTransformValue translate(1px, 2px) rotate(3deg)"),
        ("CSSStyleValue.parse('margin', '1px 2px')", "CSSStyleValue 1px 2px"),
        ("CSSStyleValue.parse('opacity', '50%')", "CSSUnitValue 0.5"),
        ("CSSStyleValue.parseAll('transition-duration', '1s, 2s')", "[CSSUnitValue 1s; CSSUnitValue 2s]"),
        ("CSSStyleValue.parse('will-change', 'opacity')", "CSSStyleValue opacity"),
    ]);
}

#[test]
fn unparsed_position_transform() {
    check(&[
        ("new CSSVariableReferenceValue('x')", "TypeError: Failed to construct 'CSSVariableReferenceValue': Invalid custom property name"),
        ("new CSSPositionValue(CSS.deg(1), px(1))", "TypeError: Failed to construct 'CSSPositionValue': Must pass length or percentage to x in CSSPositionValue"),
        ("new CSSTranslate(px(1), CSS.percent(2), px(3))", "CSSTranslate translate3d(1px, 2%, 3px)"),
        ("(() => { const v = new CSSTranslate(px(1), px(2), px(3)); v.is2D = true; return [v, v.z]; })()", "[CSSTranslate translate(1px, 2px); CSSUnitValue 3px]"),
        ("new CSSRotate(px(1))", "TypeError: Failed to construct 'CSSRotate': Must pass an angle to CSSRotate"),
        ("new CSSSkew(CSS.deg(1), CSS.deg(0))", "CSSSkew skew(1deg)"),
        ("[new CSSPerspective('none'), new CSSPerspective(px(-1))]", "[CSSPerspective perspective(none); CSSPerspective perspective(calc(-1px))]"),
        ("new CSSTransformValue([])", "TypeError: Failed to construct 'CSSTransformValue': CSSTransformValue must have at least one component"),
        (
            "(() => { const v = new CSSTransformValue([new CSSTranslate(px(1), px(2)), new CSSScale(1, 2, 3)]); return [v, v.length, v.is2D]; })()",
            "[CSSTransformValue translate(1px, 2px) scale3d(1, 2, 3); 2; false]",
        ),
    ]);
}

#[test]
fn attribute_style_map() {
    let set = |args: &str| format!("(() => {{ d.removeAttribute('style'); map.set({args}); return [at(), ...map.getAll([{args}][0])]; }})()");
    let invalid = "TypeError: Failed to execute 'set' on 'StylePropertyMap': Invalid type for property";
    let sets = [
        ("'width', px(1)", "[width: 1px;; CSSUnitValue 1px]"),
        ("'WIDTH', '3px'", "[width: 3px;; CSSUnitValue 3px]"),
        ("'width', px(-1)", "[width: calc(-1px);; CSSMathSum calc(-1px)]"),
        ("'width', CSS.deg(1)", invalid),
        ("'width', '1px', '2px'", invalid),
        ("'width', new CSSKeywordValue('nope')", invalid),
        ("'width', px(1).add(CSS.em(1))", "[width: calc(1em + 1px);; CSSMathSum calc(1px + 1em)]"),
        ("'opacity', CSS.percent(50)", "[opacity: 50%;; CSSUnitValue 50%]"),
        ("'z-index', CSS.number(1.5)", "[z-index: calc(1.5);; CSSMathSum calc(1.5)]"),
        ("'--x', 'a b'", "[--x: a b;; CSSUnparsedValue a b]"),
        ("'--x', px(1)", invalid),
        ("'object-position', new CSSPositionValue(px(1), px(2))", "[object-position: 1px 2px;; CSSPositionValue 1px 2px]"),
        ("'transition-duration', CSS.s(1), '2s'", "[transition-duration: 1s, 2s;; CSSUnitValue 1s; CSSUnitValue 2s]"),
        ("'transition-duration', 'inherit', '1s'", invalid),
        ("'margin', px(1)", invalid),
        ("'margin', CSSStyleValue.parse('margin', '1px')", "[margin: 1px;; CSSStyleValue 1px]"),
        ("'color', CSSStyleValue.parse('background-color', 'red')", invalid),
    ];
    let sets: Vec<(String, &str)> = sets.iter().map(|(a, w)| (set(a), *w)).collect();
    check(&sets.iter().map(|(a, w)| (a.as_str(), *w)).collect::<Vec<_>>());
    check(&[
        ("[map === d.attributeStyleMap, map.size, map.get('width'), map.has('width')]", "[true; 0; undefined; false]"),
        ("map.get('nope')", "TypeError: Failed to execute 'get' on 'StylePropertyMapReadOnly': Invalid propertyName: nope"),
        (
            "(() => { map.append('transition-duration', CSS.s(1)); map.append('transition-duration', '2s', CSS.ms(3)); return at(); })()",
            "transition-duration: 1s, 2s, 3ms;",
        ),
        ("map.append('width', '1px')", "TypeError: Failed to execute 'append' on 'StylePropertyMap': Property does not support multiple values"),
        ("map.append('--x', 'a')", "TypeError: Failed to execute 'append' on 'StylePropertyMap': Appending to custom properties is not supported"),
        (
            "(d.setAttribute('style', '--b: 2; width: 1px; margin: 2px'), [map.size, ...map.keys()])",
            "[6; --b; width; margin-top; margin-right; margin-bottom; margin-left]",
        ),
        ("(map.delete('margin'), map.delete('height'), at())", "--b: 2; width: 1px;"),
        ("(map.clear(), at())", ""),
        ("(d.setAttribute('style', 'width: 1px !important'), map.set('width', px(2)), at())", "width: 2px;"),
    ]);
}

#[test]
fn computed_style_map() {
    check(&[
        (
            "(() => { const m = document.getElementById('c').computedStyleMap(); return ['--reg', 'color', 'width', 'transform', 'transition-duration', 'margin', 'background-image'].map(p => [m.get(p), m.getAll(p).length]); })()",
            "[[CSSUnparsedValue 1px; 1]; [CSSStyleValue rgb(255, 0, 0); 1]; [CSSUnitValue 100px; 1]; [CSSTransformValue translate(1px, 2px); 1]; \
             [CSSUnitValue 1s; 2]; [CSSStyleValue 1px 2px; 1]; [CSSImageValue url(\"https://a.test/a.png\"); 2]]",
        ),
        ("(() => { const m = document.getElementById('n').computedStyleMap(); return [m.get('width'), m.get('display')]; })()", "[CSSUnitValue 50%; CSSKeywordValue none]"),
        ("(() => { const m = document.createElement('div').computedStyleMap(); return [m.size, m.get('width'), m.has('width')]; })()", "[0; undefined; false]"),
        ("d.computedStyleMap().get('nope')", "TypeError: Failed to execute 'get' on 'StylePropertyMapReadOnly': Invalid propertyName: nope"),
    ]);
}

/// Пары, четвёрки и списки: разобранный текст составной, записанное через карту — как есть.
#[test]
fn compound_values() {
    let forms = "[d.attributeStyleMap.getAll(p), d.computedStyleMap().getAll(p)]";
    let typed = |p: &str, v: &str| format!("(p => {{ d.removeAttribute('style'); d.attributeStyleMap.set(p, {v}); return {forms}; }})('{p}')");
    let written = |p: &str, v: &str| format!("(() => {{ d.removeAttribute('style'); d.attributeStyleMap.set('{p}', {v}); return d.attributeStyleMap.getAll('{p}'); }})()");
    let text = |p: &str, v: &str| format!("(p => {{ d.setAttribute('style', p + ':{v}'); return {forms}; }})('{p}')");
    let cases = [
        (written("border-image-slice", "CSS.percent(3)"), "[CSSUnitValue 3%]"),
        (written("text-decoration-inset", "CSS.px(2)"), "[CSSUnitValue 2px]"),
        (typed("border-image-repeat", "new CSSKeywordValue('stretch')"), "[[CSSKeywordValue stretch]; [CSSStyleValue stretch]]"),
        (typed("column-rule-style", "new CSSKeywordValue('dashed')"), "[[CSSKeywordValue dashed]; [CSSStyleValue dashed]]"),
        (typed("column-rule-width", "CSS.px(2)"), "[[CSSUnitValue 2px]; [CSSStyleValue 2px]]"),
        (written("column-rule-color", "new CSSKeywordValue('currentcolor')"), "[CSSKeywordValue currentcolor]"),
        (typed("row-rule-style", "new CSSKeywordValue('dashed')"), "[[CSSKeywordValue dashed]; [CSSStyleValue dashed]]"),
        (text("border-image-width", "1px"), "[[CSSStyleValue 1px]; [CSSStyleValue 1px]]"),
        (text("border-image-width", "1em 16px"), "[[CSSStyleValue 1em 16px]; [CSSStyleValue 16px]]"),
        (text("border-image-outset", "2"), "[[CSSStyleValue 2]; [CSSStyleValue 2]]"),
        (text("border-image-repeat", "stretch"), "[[CSSStyleValue stretch]; [CSSStyleValue stretch]]"),
        (text("row-rule-width", "thin"), "[[CSSStyleValue thin]; [CSSStyleValue 1px]]"),
        (text("text-decoration-inset", "2px 2px"), "[[CSSStyleValue 2px]; [CSSStyleValue 2px]]"),
        (text("text-decoration-inset", "auto"), "[[CSSKeywordValue auto]; [CSSKeywordValue auto]]"),
        ("(() => { d.removeAttribute('style'); d.attributeStyleMap.set('border-image-width', '2em 3em'); return [at(), d.attributeStyleMap.get('border-image-width')]; })()".to_string(), "[border-image-width: 2em 3em;; CSSStyleValue 2em 3em]"),
    ];
    let cases: Vec<(&str, &str)> = cases.iter().map(|(src, want)| (src.as_str(), *want)).collect();
    check(&cases);
}

/// `DOMMatrix`: строка, последовательность, словарь и типизированные массивы.
#[test]
fn matrix_construction() {
    check(&[
        ("M()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M('')", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M('none')", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M('initial')", "SyntaxError: Failed to construct 'DOMMatrix': Failed to parse 'initial'."),
        ("M('foo')", "SyntaxError: Failed to construct 'DOMMatrix': Failed to parse 'foo'."),
        ("M('translate(10px)')", "DOMMatrix matrix(1, 0, 0, 1, 10, 0)"),
        (
            "M('translate(10%)')",
            "SyntaxError: Failed to construct 'DOMMatrix': Values must be resolvable at parse time",
        ),
        (
            "M('translate(1em)')",
            "SyntaxError: Failed to construct 'DOMMatrix': Values must be resolvable at parse time",
        ),
        (
            "M('translate(calc(1px + 10%))')",
            "SyntaxError: Failed to construct 'DOMMatrix': Values must be resolvable at parse time",
        ),
        (
            "M('translate(calc(1em + 1px), 10%)')",
            "SyntaxError: Failed to construct 'DOMMatrix': Values must be resolvable at parse time",
        ),
        ("M('translate(1in,calc(1px + 2px))')", "DOMMatrix matrix(1, 0, 0, 1, 96, 3)"),
        ("M('translateZ(0)')", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)"),
        (
            "M('rotateZ(10deg)')",
            "DOMMatrix matrix(0.984807753012208, 0.17364817766693033, -0.17364817766693033, 0.984807753012208, 0, 0)",
        ),
        (
            "M('rotate(1rad)')",
            "DOMMatrix matrix(0.5403023058681397, 0.8414709848078965, -0.8414709848078965, 0.5403023058681397, 0, 0)",
        ),
        (
            "M('rotateX(30deg)')",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 0.8660254037844387, 0.49999999999999994, 0, 0, -0.49999999999999994, 0.8660254037844387, 0, 0, 0, 0, 1)",
        ),
        (
            "M('rotate3d(1,1,0,45deg)')",
            "DOMMatrix matrix3d(0.8535533905932737, 0.14644660940672619, -0.5, 0, 0.14644660940672619, 0.8535533905932737, 0.5, 0, 0.5, -0.5, 0.7071067811865476, 0, 0, 0, 0, 1)",
        ),
        ("M('skew(10deg,20deg)')", "DOMMatrix matrix(1, 0.36397023426620234, 0.17632698070846498, 1, 0, 0)"),
        ("M('skewY(1turn)')", "DOMMatrix matrix(1, -2.4492935982947064e-16, 0, 1, 0, 0)"),
        ("M('perspective(100px)')", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -0.01, 0, 0, 0, 1)"),
        ("M('perspective(0.5px)')", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -1, 0, 0, 0, 1)"),
        ("M('scale(0.1)')", "DOMMatrix matrix(0.10000000149011612, 0, 0, 0.10000000149011612, 0, 0)"),
        ("M('scale(50%)')", "DOMMatrix matrix(0.5, 0, 0, 0.5, 0, 0)"),
        ("M('scale(calc(1 + 1))')", "DOMMatrix matrix(2, 0, 0, 2, 0, 0)"),
        (
            "M('scale3d(1,2,3) translate(0.1px)')",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 3, 0, 0.10000000149011612, 0, 0, 1)",
        ),
        ("M('matrix(1,2,3,4,5,6) scaleY(2)')", "DOMMatrix matrix(1, 2, 6, 8, 5, 6)"),
        (
            "M('matrix3d(1,0,0,0,0,1,0,0,0,0,1,0,1,2,3,1)')",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 1, 2, 3, 1)",
        ),
        (
            "M('translate(var(--x))')",
            "SyntaxError: Failed to construct 'DOMMatrix': Failed to parse 'translate(var(--x))'.",
        ),
        (
            "M('rotate(calc(10deg + 0.1turn))')",
            "DOMMatrix matrix(0.6946583704589973, 0.7193398003386512, -0.7193398003386512, 0.6946583704589973, 0, 0)",
        ),
        (
            "M('translate(calc(1px * sign(1em - 1px)))')",
            "SyntaxError: Failed to construct 'DOMMatrix': Values must be resolvable at parse time",
        ),
        ("M(' rotate(90deg) ')", "DOMMatrix matrix(0, 1, -1, 0, 0, 0)"),
        ("M(null)", "SyntaxError: Failed to construct 'DOMMatrix': Failed to parse 'null'."),
        ("M(undefined)", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "M([])",
            "TypeError: Failed to construct 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.",
        ),
        (
            "M([1,2,3])",
            "TypeError: Failed to construct 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.",
        ),
        ("M([1,2,3,4,5,6])", "DOMMatrix matrix(1, 2, 3, 4, 5, 6)"),
        ("M(F)", "DOMMatrix matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)"),
        ("M(M())", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M(5)", "SyntaxError: Failed to construct 'DOMMatrix': Failed to parse '5'."),
        ("M({})", "SyntaxError: Failed to construct 'DOMMatrix': Failed to parse '[object Object]'."),
        ("new DOMMatrixReadOnly([1,2,3,4,5,6])", "DOMMatrixReadOnly matrix(1, 2, 3, 4, 5, 6)"),
        (
            "new DOMMatrixReadOnly([1])",
            "TypeError: Failed to construct 'DOMMatrixReadOnly': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.",
        ),
        (
            "DOMMatrix()",
            "TypeError: Failed to construct 'DOMMatrix': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        ),
        ("DOMMatrix.fromMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("DOMMatrix.fromMatrix(null)", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "DOMMatrix.fromMatrix(1)",
            "TypeError: Failed to execute 'fromMatrix' on 'DOMMatrix': The provided value is not of type 'DOMMatrixInit'.",
        ),
        (
            "DOMMatrix.fromMatrix({a:1,m11:2})",
            "TypeError: Failed to execute 'fromMatrix' on 'DOMMatrix': Property mismatch on matrix initialization.",
        ),
        (
            "DOMMatrix.fromMatrix({is2D:true,m33:2})",
            "TypeError: Failed to execute 'fromMatrix' on 'DOMMatrix': The is2D member is set to true but the input matrix is a 3d matrix.",
        ),
        (
            "DOMMatrix.fromMatrix({m13:1})",
            "DOMMatrix matrix3d(1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
        ),
        (
            "DOMMatrix.fromMatrix({is2D:false})",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
        ),
        (
            "DOMMatrix.fromMatrix({is2D:true,m13:NaN})",
            "TypeError: Failed to execute 'fromMatrix' on 'DOMMatrix': The is2D member is set to true but the input matrix is a 3d matrix.",
        ),
        ("DOMMatrixReadOnly.fromMatrix({a:2,f:3})", "DOMMatrixReadOnly matrix(2, 0, 0, 1, 0, 3)"),
        (
            "DOMMatrixReadOnly.fromMatrix({a:2,m11:3})",
            "TypeError: Failed to execute 'fromMatrix' on 'DOMMatrixReadOnly': Property mismatch on matrix initialization.",
        ),
        (
            "DOMMatrix.fromFloat32Array(new Float32Array([.1,.2,3,4,5,6]))",
            "DOMMatrix matrix(0.10000000149011612, 0.20000000298023224, 3, 4, 5, 6)",
        ),
        (
            "DOMMatrix.fromFloat32Array(new Float32Array(3))",
            "TypeError: Failed to execute 'fromFloat32Array' on 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.",
        ),
        (
            "DOMMatrix.fromFloat64Array(new Float64Array(3))",
            "TypeError: Failed to execute 'fromFloat64Array' on 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.",
        ),
        (
            "DOMMatrixReadOnly.fromFloat32Array(new Float32Array(3))",
            "TypeError: Failed to execute 'fromFloat32Array' on 'DOMMatrixReadOnly': The sequence must contain 6 elements for a 2D matrix or 16 elements a for 3D matrix.",
        ),
        (
            "DOMMatrixReadOnly.fromFloat64Array(new Float64Array(3))",
            "TypeError: Failed to execute 'fromFloat64Array' on 'DOMMatrixReadOnly': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.",
        ),
        (
            "DOMMatrixReadOnly.fromFloat64Array(new Float64Array(F))",
            "DOMMatrixReadOnly matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)",
        ),
        (
            "DOMMatrix.fromFloat32Array([1,2,3,4,5,6])",
            "TypeError: Failed to execute 'fromFloat32Array' on 'DOMMatrix': parameter 1 is not of type 'Float32Array'.",
        ),
        (
            "DOMMatrix.fromFloat32Array(new Float64Array(6))",
            "TypeError: Failed to execute 'fromFloat32Array' on 'DOMMatrix': parameter 1 is not of type 'Float32Array'.",
        ),
        (
            "DOMMatrix.fromFloat32Array()",
            "TypeError: Failed to execute 'fromFloat32Array' on 'DOMMatrix': 1 argument required, but only 0 present.",
        ),
        (
            "DOMMatrix.fromFloat32Array(new Float32Array(new SharedArrayBuffer(24)))",
            "ReferenceError: SharedArrayBuffer is not defined",
        ),
        (
            "DOMMatrix.fromFloat32Array(new Float32Array(new ArrayBuffer(24,{maxByteLength:48})))",
            "TypeError: Failed to execute 'fromFloat32Array' on 'DOMMatrix': The provided Float32Array value must not be resizable.",
        ),
    ]);
}

/// Методы и сеттеры матрицы; последние знаки различают вид `gfx::Transform` (`f32` или `f64`).
#[test]
fn matrix_operations() {
    check(&[
        ("M().translate(.1,.2)", "DOMMatrix matrix(1, 0, 0, 1, 0.10000000149011612, 0.20000000298023224)"),
        ("M().translate(.1).translate(.2)", "DOMMatrix matrix(1, 0, 0, 1, 0.30000001192092896, 0)"),
        (
            "M(F).translate(.1,.2,.3)",
            "DOMMatrix matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 16.800000123679638, 18.400000140070915, 20.000000156462193, 21.60000017285347)",
        ),
        ("M().translate(0,0,1)", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1)"),
        ("M().scale(.1)", "DOMMatrix matrix(0.10000000149011612, 0, 0, 0.10000000149011612, 0, 0)"),
        (
            "M().scale(.1).scale(.3)",
            "DOMMatrix matrix(0.030000001192092896, 0, 0, 0.030000001192092896, 0, 0)",
        ),
        ("M().scale(2,3,4,5,6,7)", "DOMMatrix matrix3d(2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 4, 0, -5, -12, -21, 1)"),
        ("M().scale(1,1,1,1,1,1)", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)"),
        ("M().scaleNonUniform(2)", "DOMMatrix matrix(2, 0, 0, 1, 0, 0)"),
        ("M().scaleNonUniform(2,3)", "DOMMatrix matrix(2, 0, 0, 3, 0, 0)"),
        ("M().scale3d(2,1,1,1)", "DOMMatrix matrix3d(2, 0, 0, 0, 0, 2, 0, 0, 0, 0, 2, 0, -1, -1, -1, 1)"),
        ("M().scale3d()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "M().rotate(10)",
            "DOMMatrix matrix(0.984807753012208, 0.17364817766693033, -0.17364817766693033, 0.984807753012208, 0, 0)",
        ),
        (
            "M().rotate(10,20)",
            "DOMMatrix matrix3d(0.9396926207859084, 0, -0.3420201433256687, 0, 0.0593911746138847, 0.984807753012208, 0.16317591116653482, 0, 0.33682408883346515, -0.17364817766693033, 0.9254165783983234, 0, 0, 0, 0, 1)",
        ),
        (
            "M().rotate(10,20,30)",
            "DOMMatrix matrix3d(0.8137976813493738, 0.46984631039295416, -0.3420201433256687, 0, -0.44096961052988237, 0.8825641192593856, 0.16317591116653482, 0, 0.37852230636979245, 0.01802831123629725, 0.9254165783983234, 0, 0, 0, 0, 1)",
        ),
        (
            "M().rotate(45)",
            "DOMMatrix matrix(0.7071067811865476, 0.7071067811865476, -0.7071067811865476, 0.7071067811865476, 0, 0)",
        ),
        (
            "M().rotate(-100.5)",
            "DOMMatrix matrix(-0.18223552549214747, -0.9832549075639546, 0.9832549075639546, -0.18223552549214747, 0, 0)",
        ),
        (
            "M().rotate(1e9+.5)",
            "DOMMatrix matrix(0.18223552549214742, -0.9832549075639546, 0.9832549075639546, 0.18223552549214742, 0, 0)",
        ),
        (
            "M().rotate(undefined,10)",
            "DOMMatrix matrix3d(0.984807753012208, 0, -0.17364817766693033, 0, 0, 1, 0, 0, 0.17364817766693033, 0, 0.984807753012208, 0, 0, 0, 0, 1)",
        ),
        (
            "M().rotateFromVector(1,2)",
            "DOMMatrix matrix(0.4472135954999579, 0.8944271909999159, -0.8944271909999159, 0.4472135954999579, 0, 0)",
        ),
        ("M().rotateFromVector()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "M().rotateAxisAngle(1,2,3,40)",
            "DOMMatrix matrix3d(0.7827555543247653, 0.5487988669638042, -0.2934510960841245, 0, -0.4819544221406551, 0.8328888879421271, 0.2720588820854669, 0, 0.3937177633188483, -0.07152554761601948, 0.9164444439710636, 0, 0, 0, 0, 1)",
        ),
        (
            "M().rotateAxisAngle(0,0,2,40)",
            "DOMMatrix matrix(0.766044443118978, 0.6427876096865393, -0.6427876096865393, 0.766044443118978, 0, 0)",
        ),
        ("M().rotateAxisAngle(0,0,0,40)", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M().rotateAxisAngle(1,0,0,0)", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)"),
        ("M().skewX(10)", "DOMMatrix matrix(1, 0, 0.17632698070846498, 1, 0, 0)"),
        ("M().skewY(10)", "DOMMatrix matrix(1, 0.17632698070846498, 0, 1, 0, 0)"),
        ("M().skewX()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M().skewX(90)", "DOMMatrix matrix(1, 0, 16331239353195370, 1, 0, 0)"),
        (
            "M(F).multiply({a:2,e:3})",
            "DOMMatrix matrix3d(2, 4, 6, 8, 5, 6, 7, 8, 9, 10, 11, 12, 16, 20, 24, 28)",
        ),
        ("M().multiply()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M([1,2,3,4,5,6]).multiply(M([6,5,4,3,2,1]))", "DOMMatrix matrix(21, 32, 13, 20, 10, 14)"),
        (
            "M().translate(1).multiply(M(F))",
            "DOMMatrix matrix3d(5, 2, 3, 4, 13, 6, 7, 8, 21, 10, 11, 12, 29, 14, 15, 16)",
        ),
        (
            "M().scale(.1).preMultiplySelf(M([1,2,3,4,5,6]))",
            "DOMMatrix matrix(0.10000000149011612, 0.20000000298023224, 0.30000000447034836, 0.4000000059604645, 5, 6)",
        ),
        (
            "M().scale(.1).multiplySelf(M().scale(.3))",
            "DOMMatrix matrix(0.03000000163912775, 0, 0, 0.03000000163912775, 0, 0)",
        ),
        (
            "M(F).preMultiplySelf(M().translate(.1,.2))",
            "DOMMatrix matrix3d(1.4000000059604645, 2.800000011920929, 3, 4, 5.800000011920929, 7.600000023841858, 7, 8, 10.200000017881393, 12.400000035762787, 11, 12, 14.600000023841858, 17.200000047683716, 15, 16)",
        ),
        (
            "M().multiply({a:1,m11:2})",
            "TypeError: Failed to execute 'multiply' on 'DOMMatrixReadOnly': Property mismatch on matrix initialization.",
        ),
        (
            "M().multiplySelf({a:1,m11:2})",
            "TypeError: Failed to execute 'multiplySelf' on 'DOMMatrix': Property mismatch on matrix initialization.",
        ),
        ("M(F).flipX()", "DOMMatrix matrix3d(-1, -2, -3, -4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)"),
        ("M(F).flipY()", "DOMMatrix matrix3d(1, 2, 3, 4, -5, -6, -7, -8, 9, 10, 11, 12, 13, 14, 15, 16)"),
        ("M().flipX()", "DOMMatrix matrix(-1, 0, 0, 1, 0, 0)"),
        ("M([1,2,3,4,5,6]).inverse()", "DOMMatrix matrix(-2, 1, 1.5, -0.5, 1, -2)"),
        (
            "M([2,0,0,0,0,3,0,1,0,0,4,0,1,2,3,1]).inverse()",
            "DOMMatrix matrix3d(0.5, 0, 0, 0, 0.5, 1, 0.75, -1, 0, 0, 0.25, 0, -1.5, -2, -2.25, 3)",
        ),
        ("M().scale(.1).inverse()", "DOMMatrix matrix(10, 0, 0, 10, 0, 0)"),
        (
            "M().scale(3,7).translate(1,2).inverse()",
            "DOMMatrix matrix(0.3333333432674408, 0, 0, 0.1428571492433548, -1, -2)",
        ),
        ("(m=>{m.m13=1;return m})(M())", "DOMMatrix matrix3d(1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)"),
        (
            "(m=>{m.m13=1;m.m13=0;return m})(M())",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
        ),
        ("(m=>{m.m33=2;return m})(M())", "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 1)"),
        ("(m=>{m.m33=1;m.a=.1;return m})(M())", "DOMMatrix matrix(0.1, 0, 0, 1, 0, 0)"),
        (
            "(m=>{'use strict';m.a=5;return m.m11})(new DOMMatrixReadOnly())",
            "TypeError: Cannot set property a of [object DOMMatrixReadOnly] which has only a getter",
        ),
        ("M().setMatrixValue('scale(2)')", "DOMMatrix matrix(2, 0, 0, 2, 0, 0)"),
        (
            "M().setMatrixValue('x')",
            "SyntaxError: Failed to execute 'setMatrixValue' on 'DOMMatrix': Failed to parse 'x'.",
        ),
        (
            "M().setMatrixValue()",
            "TypeError: Failed to execute 'setMatrixValue' on 'DOMMatrix': 1 argument required, but only 0 present.",
        ),
        ("M(F).setMatrixValue('none')", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("M(F).setMatrixValue('')", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
    ]);
}

/// Текст, массивы, структурное копирование и `DOMPoint`.
#[test]
fn matrix_text_and_points() {
    check(&[
        ("M()+''", "matrix(1, 0, 0, 1, 0, 0)"),
        ("M(F)+''", "matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)"),
        ("M([.1,1e21,1e-7,-0,5,6])+''", "matrix(0.1, 1e+21, 1e-7, 0, 5, 6)"),
        (
            "M([NaN,0,0,1,0,0])+''",
            "InvalidStateError: Failed to execute 'toString' on 'DOMMatrixReadOnly': DOMMatrix cannot be serialized with NaN or Infinity values.",
        ),
        (
            "M([1,0,0,1/0,0,0])+''",
            "InvalidStateError: Failed to execute 'toString' on 'DOMMatrixReadOnly': DOMMatrix cannot be serialized with NaN or Infinity values.",
        ),
        (
            "M(F).scale(1/0)+''",
            "InvalidStateError: Failed to execute 'toString' on 'DOMMatrixReadOnly': DOMMatrix cannot be serialized with NaN or Infinity values.",
        ),
        ("M().toFloat32Array().constructor.name", "Float32Array"),
        ("M().isIdentity", "true"),
        ("M(F).isIdentity", "false"),
        ("M([-0,0,0,1,0,0]).isIdentity", "false"),
        ("M([1,-0,0,1,0,0]).isIdentity", "true"),
        (
            "DOMPoint.fromPoint(1)",
            "TypeError: Failed to execute 'fromPoint' on 'DOMPoint': The provided value is not of type 'DOMPointInit'.",
        ),
        (
            "new DOMPoint(1,2).matrixTransform({a:1,m11:2})",
            "TypeError: Failed to execute 'matrixTransform' on 'DOMPointReadOnly': Property mismatch on matrix initialization.",
        ),
        ("structuredClone(M())", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("structuredClone(M(F))", "DOMMatrix matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)"),
        (
            "structuredClone(new DOMMatrixReadOnly([1,2,3,4,5,6]))",
            "DOMMatrixReadOnly matrix(1, 2, 3, 4, 5, 6)",
        ),
        ("structuredClone(M().translate(.1))", "DOMMatrix matrix(1, 0, 0, 1, 0.10000000149011612, 0)"),
        ("WebKitCSSMatrix===DOMMatrix", "true"),
        ("Object.prototype.toString.call(M())", "[object DOMMatrix]"),
        ("Object.getPrototypeOf(DOMMatrix)===DOMMatrixReadOnly", "true"),
        ("M().translateSelf.call({},1)", "TypeError: Illegal invocation"),
        ("(m=>m.translateSelf(1)===m)(M())", "true"),
        ("(m=>m.translateSelf(0)===m)(M())", "true"),
        ("(m=>m.setMatrixValue('none')===m)(M())", "true"),
    ]);
}

/// `CSSMatrixComponent` и `toMatrix()`.
#[test]
fn matrix_component() {
    check(&[
        (
            "new CSSMatrixComponent()",
            "TypeError: Failed to construct 'CSSMatrixComponent': 1 argument required, but only 0 present.",
        ),
        (
            "new CSSMatrixComponent({})",
            "TypeError: Failed to construct 'CSSMatrixComponent': parameter 1 is not of type 'DOMMatrixReadOnly'.",
        ),
        ("new CSSMatrixComponent(M())", "CSSMatrixComponent matrix(1, 0, 0, 1, 0, 0)"),
        (
            "new CSSMatrixComponent(M(F))",
            "CSSMatrixComponent matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)",
        ),
        ("new CSSMatrixComponent(M(F),{is2D:true})", "CSSMatrixComponent matrix(1, 2, 5, 6, 13, 14)"),
        ("new CSSMatrixComponent(M(F),{is2D:true}).toMatrix()", "DOMMatrix matrix(1, 2, 5, 6, 13, 14)"),
        (
            "new CSSMatrixComponent(M(),{is2D:false})",
            "CSSMatrixComponent matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
        ),
        ("new CSSMatrixComponent(M(),{is2D:false}).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("new CSSMatrixComponent(new DOMMatrixReadOnly()).matrix", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("(m=>new CSSMatrixComponent(m).matrix===m)(M())", "false"),
        ("(c=>c.matrix===c.matrix)(new CSSMatrixComponent(M()))", "true"),
        (
            "(m=>{let c=new CSSMatrixComponent(m);m.a=9;return c})(M())",
            "CSSMatrixComponent matrix(1, 0, 0, 1, 0, 0)",
        ),
        (
            "(c=>{c.matrix.a=7;return c})(new CSSMatrixComponent(M()))",
            "CSSMatrixComponent matrix(7, 0, 0, 1, 0, 0)",
        ),
        (
            "(c=>{c.matrix=new DOMMatrixReadOnly();})(new CSSMatrixComponent(M()))",
            "TypeError: Failed to set the 'matrix' property on 'CSSMatrixComponent': Failed to convert value to 'DOMMatrix'.",
        ),
        (
            "(c=>{c.is2D=false;return c})(new CSSMatrixComponent(M()))",
            "CSSMatrixComponent matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
        ),
        (
            "(c=>{c.matrix=M(F);c.is2D=false;return c})(new CSSMatrixComponent(M()))",
            "CSSMatrixComponent matrix3d(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)",
        ),
        (
            "new CSSMatrixComponent(M([NaN,0,0,1,0,1/0]))",
            "CSSMatrixComponent matrix(NaN, 0, 0, 1, 0, infinity)",
        ),
        ("new CSSTranslate(CSS.px(1),CSS.px(2)).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 1, 2)"),
        (
            "new CSSTranslate(CSS.em(1),CSS.px(2)).toMatrix()",
            "TypeError: Failed to execute 'toMatrix' on 'CSSTransformComponent': Cannot create matrix if units are not compatible with px",
        ),
        (
            "new CSSTranslate(CSS.percent(1),CSS.px(2)).toMatrix()",
            "TypeError: Failed to execute 'toMatrix' on 'CSSTransformComponent': Cannot create matrix if units are not compatible with px",
        ),
        (
            "new CSSTranslate(CSS.in(1),CSS.px(2),CSS.px(3)).toMatrix()",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 96, 2, 3, 1)",
        ),
        (
            "new CSSTranslate(CSS.px(.1),new CSSMathSum(CSS.px(1),CSS.cm(1))).toMatrix()",
            "DOMMatrix matrix(1, 0, 0, 1, 0.10000000149011612, 38.7952766418457)",
        ),
        (
            "new CSSTranslate(new CSSMathSum(CSS.px(1),CSS.percent(1)),CSS.px(1)).toMatrix()",
            "TypeError: Failed to execute 'toMatrix' on 'CSSTransformComponent': Cannot create matrix if units are not compatible with px",
        ),
        (
            "(c=>{c.is2D=true;return c.toMatrix()})(new CSSTranslate(CSS.px(1),CSS.px(2),CSS.px(3)))",
            "DOMMatrix matrix(1, 0, 0, 1, 1, 2)",
        ),
        ("new CSSScale(.1,2).toMatrix()", "DOMMatrix matrix(0.10000000149011612, 0, 0, 2, 0, 0)"),
        (
            "new CSSScale(1,2,3).toMatrix()",
            "DOMMatrix matrix3d(1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 1)",
        ),
        ("new CSSScale(new CSSMathSum(1,2),2).toMatrix()", "DOMMatrix matrix(3, 0, 0, 2, 0, 0)"),
        ("(c=>{c.is2D=true;return c.toMatrix()})(new CSSScale(1,2,3))", "DOMMatrix matrix(1, 0, 0, 2, 0, 0)"),
        (
            "new CSSRotate(CSS.deg(30)).toMatrix()",
            "DOMMatrix matrix(0.8660254037844387, 0.49999999999999994, -0.49999999999999994, 0.8660254037844387, 0, 0)",
        ),
        (
            "new CSSRotate(CSS.turn(.1)).toMatrix()",
            "DOMMatrix matrix(0.8090169943749475, 0.5877852522924731, -0.5877852522924731, 0.8090169943749475, 0, 0)",
        ),
        (
            "new CSSRotate(1,2,3,CSS.rad(1)).toMatrix()",
            "DOMMatrix matrix3d(0.5731378554489868, 0.740348840460782, -0.35127851212351696, 0, -0.6090066421373933, 0.6716445041915283, 0.42190587791811224, 0, 0.5482918096086, -0.027879282947946227, 0.8358222520957641, 0, 0, 0, 0, 1)",
        ),
        (
            "(c=>{c.is2D=true;return c.toMatrix()})(new CSSRotate(1,2,3,CSS.deg(30)))",
            "DOMMatrix matrix(0.8660254037844387, 0.49999999999999994, -0.49999999999999994, 0.8660254037844387, 0, 0)",
        ),
        ("new CSSRotate(0,0,0,CSS.deg(30)).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "new CSSSkew(CSS.deg(10),CSS.deg(20)).toMatrix()",
            "DOMMatrix matrix(1, 0.36397023426620234, 0.17632698070846498, 1, 0, 0)",
        ),
        (
            "new CSSSkew(CSS.rad(.1),CSS.turn(.1)).toMatrix()",
            "DOMMatrix matrix(1, 0.7265425280053609, 0.10033467208545056, 1, 0, 0)",
        ),
        ("new CSSSkewX(CSS.deg(10)).toMatrix()", "DOMMatrix matrix(1, 0, 0.17632698070846498, 1, 0, 0)"),
        ("new CSSSkewY(CSS.deg(10)).toMatrix()", "DOMMatrix matrix(1, 0.17632698070846498, 0, 1, 0, 0)"),
        (
            "new CSSSkewX(new CSSMathSum(CSS.deg(10),CSS.rad(1))).toMatrix()",
            "DOMMatrix matrix(1, 0, 2.390082410788127, 1, 0, 0)",
        ),
        ("new CSSPerspective(CSS.px(100)).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("new CSSPerspective(CSS.px(0)).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("new CSSPerspective(CSS.px(.5)).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        ("new CSSPerspective(CSS.px(-5)).toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "new CSSPerspective(CSS.em(1)).toMatrix()",
            "TypeError: Failed to execute 'toMatrix' on 'CSSTransformComponent': Cannot create matrix if units are not compatible with px",
        ),
        ("new CSSPerspective('none').toMatrix()", "DOMMatrix matrix(1, 0, 0, 1, 0, 0)"),
        (
            "new CSSTransformValue([new CSSTranslate(CSS.px(1),CSS.px(2)),new CSSScale(2,3)]).toMatrix()",
            "DOMMatrix matrix(2, 0, 0, 3, 1, 2)",
        ),
        (
            "new CSSTransformValue([new CSSTranslate(CSS.px(1),CSS.px(2)),new CSSRotate(1,0,0,CSS.deg(30)),new CSSMatrixComponent(M(F))]).toMatrix()",
            "DOMMatrix matrix3d(5, 8.232050807568879, 3.598076211353316, 4, 13, 17.696152422706632, 9.062177826491071, 8, 21, 27.16025403784439, 14.526279441628827, 12, 29, 36.624355652982146, 19.99038105676658, 16)",
        ),
        (
            "new CSSTransformValue([new CSSTranslate(CSS.em(1),CSS.px(2))]).toMatrix()",
            "TypeError: Failed to execute 'toMatrix' on 'CSSTransformValue': Cannot create matrix if units are not compatible with px",
        ),
    ]);
}

/// Ответы с NaN, массивами и точками — через `toJSON`.
#[test]
fn matrix_json() {
    check(&[
        (
            "JSON.stringify(M([NaN,1,1,1,1,1]))",
            "{\"a\":null,\"b\":1,\"c\":1,\"d\":1,\"e\":1,\"f\":1,\"m11\":null,\"m12\":1,\"m13\":0,\"m14\":0,\"m21\":1,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":1,\"m42\":1,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(DOMMatrix.fromMatrix({a:NaN,m11:NaN}))",
            "{\"a\":null,\"b\":0,\"c\":0,\"d\":1,\"e\":0,\"f\":0,\"m11\":null,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(DOMMatrix.fromMatrix({m13:NaN}))",
            "{\"a\":1,\"b\":0,\"c\":0,\"d\":1,\"e\":0,\"f\":0,\"m11\":1,\"m12\":0,\"m13\":null,\"m14\":0,\"m21\":0,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(DOMMatrix.fromMatrix({m33:NaN}))",
            "{\"a\":1,\"b\":0,\"c\":0,\"d\":1,\"e\":0,\"f\":0,\"m11\":1,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":null,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M().scale(1,undefined,1,5))",
            "{\"a\":1,\"b\":0,\"c\":0,\"d\":null,\"e\":0,\"f\":null,\"m11\":1,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":null,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":null,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M().scale(2,undefined,1,5,6))",
            "{\"a\":2,\"b\":0,\"c\":0,\"d\":null,\"e\":-5,\"f\":null,\"m11\":2,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":null,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":-5,\"m42\":null,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M().rotate(NaN))",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":0,\"f\":0,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M().rotate(Infinity))",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":0,\"f\":0,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M().rotate(10,undefined,30))",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":0,\"f\":0,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":null,\"m32\":null,\"m33\":null,\"m34\":null,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M(F).inverse())",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":null,\"f\":null,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":null,\"m32\":null,\"m33\":null,\"m34\":null,\"m41\":null,\"m42\":null,\"m43\":null,\"m44\":null,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M([0,0,0,0,0,0]).inverse())",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":null,\"f\":null,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":null,\"m32\":null,\"m33\":null,\"m34\":null,\"m41\":null,\"m42\":null,\"m43\":null,\"m44\":null,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M().translate(.1,3).scale(0).inverse())",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":null,\"f\":null,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":null,\"m32\":null,\"m33\":null,\"m34\":null,\"m41\":null,\"m42\":null,\"m43\":null,\"m44\":null,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(M([1e-30,0,0,1e-30,0,0]).inverse())",
            "{\"a\":null,\"b\":null,\"c\":null,\"d\":null,\"e\":null,\"f\":null,\"m11\":null,\"m12\":null,\"m13\":null,\"m14\":null,\"m21\":null,\"m22\":null,\"m23\":null,\"m24\":null,\"m31\":null,\"m32\":null,\"m33\":null,\"m34\":null,\"m41\":null,\"m42\":null,\"m43\":null,\"m44\":null,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify((m=>{m.m44=NaN;return m})(M()))",
            "{\"a\":1,\"b\":0,\"c\":0,\"d\":1,\"e\":0,\"f\":0,\"m11\":1,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":null,\"is2D\":false,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify((m=>{m.a='x';return m})(M()))",
            "{\"a\":null,\"b\":0,\"c\":0,\"d\":1,\"e\":0,\"f\":0,\"m11\":null,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
        (
            "JSON.stringify(Array.from(M([.1,.2,3,4,5,6]).toFloat32Array()))",
            "[0.10000000149011612,0.20000000298023224,0,0,3,4,0,0,0,0,1,0,5,6,0,1]",
        ),
        (
            "JSON.stringify(A(M([.1,.2,3,4,5,6])))",
            "[0.1,0.2,0,0,3,4,0,0,0,0,1,0,5,6,0,1]",
        ),
        (
            "JSON.stringify(M([1,2,3,4,5,6]).transformPoint())",
            "{\"x\":5,\"y\":6,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(M([1,2,3,4,5,6]).transformPoint({x:1,y:2}))",
            "{\"x\":12,\"y\":16,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(M([1,2,3,4,5,6]).transformPoint({x:1,y:2,z:3}))",
            "{\"x\":12,\"y\":16,\"z\":3,\"w\":1}",
        ),
        (
            "JSON.stringify(M(F).transformPoint({x:1,y:2,z:3,w:4}))",
            "{\"x\":90,\"y\":100,\"z\":110,\"w\":120}",
        ),
        (
            "JSON.stringify(M().transformPoint(new DOMPoint(1,2,3,4)))",
            "{\"x\":1,\"y\":2,\"z\":3,\"w\":4}",
        ),
        (
            "JSON.stringify(new DOMPoint())",
            "{\"x\":0,\"y\":0,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(new DOMPoint(1,2,3,4))",
            "{\"x\":1,\"y\":2,\"z\":3,\"w\":4}",
        ),
        (
            "JSON.stringify(new DOMPoint(1,'x'))",
            "{\"x\":1,\"y\":null,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(new DOMPointReadOnly(1))",
            "{\"x\":1,\"y\":0,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(DOMPoint.fromPoint())",
            "{\"x\":0,\"y\":0,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(DOMPoint.fromPoint({x:1,w:5}))",
            "{\"x\":1,\"y\":0,\"z\":0,\"w\":5}",
        ),
        (
            "JSON.stringify(DOMPointReadOnly.fromPoint({y:1}))",
            "{\"x\":0,\"y\":1,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(new DOMPoint(1,2,0,2).matrixTransform(M([1,2,3,4,5,6])))",
            "{\"x\":17,\"y\":22,\"z\":0,\"w\":2}",
        ),
        (
            "JSON.stringify(new DOMPoint(1,2).matrixTransform())",
            "{\"x\":1,\"y\":2,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(new DOMPoint(1,2).matrixTransform({a:2,is2D:false}))",
            "{\"x\":2,\"y\":2,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify((p=>{p.x=5;return p})(new DOMPoint()))",
            "{\"x\":5,\"y\":0,\"z\":0,\"w\":1}",
        ),
        (
            "JSON.stringify(structuredClone(new DOMPoint(1,2,3,4)))",
            "{\"x\":1,\"y\":2,\"z\":3,\"w\":4}",
        ),
        (
            "JSON.stringify(structuredClone(new DOMPointReadOnly(1,2,3,4)))",
            "{\"x\":1,\"y\":2,\"z\":3,\"w\":4}",
        ),
        (
            "JSON.stringify((c=>{c.matrix=M(F);return [String(c),c.is2D]})(new CSSMatrixComponent(M())))",
            "[\"matrix(1, 2, 5, 6, 13, 14)\",true]",
        ),
        (
            "JSON.stringify(new CSSTransformValue([new CSSMatrixComponent(M([NaN,0,0,1,0,0]))]).toMatrix())",
            "{\"a\":null,\"b\":0,\"c\":0,\"d\":1,\"e\":0,\"f\":0,\"m11\":null,\"m12\":0,\"m13\":0,\"m14\":0,\"m21\":0,\"m22\":1,\"m23\":0,\"m24\":0,\"m31\":0,\"m32\":0,\"m33\":1,\"m34\":0,\"m41\":0,\"m42\":0,\"m43\":0,\"m44\":1,\"is2D\":true,\"isIdentity\":false}",
        ),
    ]);
}
