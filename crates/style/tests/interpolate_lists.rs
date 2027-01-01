//! `transform`, `translate`, `rotate`, `scale`, `filter`, `visibility`: ожидания сняты с Chrome for
//! Testing 157.0.8103.78 (linux64) — `element.animate` с паузой и функцией времени
//! `linear(f, f)`, у `transform` — `computedStyleMap().get('transform')` (список функций), у
//! прочих — `getComputedStyle`. Строка: `свойство|нижележащее|от|до|операции|доля|значение`;
//! `_` — нейтральный кадр, операции — `r`eplace, `a`dd, a`c`cumulate.

use untra_css::{Context, PropertyId, Unit, Value, ValueId as K, parse_value};
use untra_style::{AnimatedDecl, AnimationOrigin, Composite, animate, interpolable};

fn value(prop: PropertyId, text: &str) -> Value {
    let ctx = Context {
        enabled: &|_| true,
        ua_sheet: false,
        quirks: false,
    };
    parse_value(prop, text, &ctx)
        .and_then(|v| v.into_iter().find(|(l, _)| l.resolve() == prop))
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("{}: {text}", prop.name()))
}

fn composite(op: u8) -> Composite {
    match op {
        b'a' => Composite::Add,
        b'c' => Composite::Accumulate,
        _ => Composite::Replace,
    }
}

/// Прогон таблицы; `same` сравнивает наше значение с записью Chrome.
fn check(table: &str, same: &dyn Fn(PropertyId, &Value, &str) -> bool) {
    let mut failed = Vec::new();
    for row in table.lines().filter(|l| !l.is_empty()) {
        let [prop, under, from, to, ops, fraction, expected] =
            row.split('|').collect::<Vec<_>>()[..]
        else {
            panic!("{row}");
        };
        let p = PropertyId::from_name(prop).expect(prop);
        let frame = |text: &str| (text != "_").then(|| value(p, text));
        let ops = ops.as_bytes();
        let d = AnimatedDecl {
            prop: p.into(),
            from: frame(from),
            to: frame(to),
            from_composite: composite(ops[0]),
            to_composite: composite(ops[1]),
            fraction: fraction.parse().expect(row),
            origin: AnimationOrigin::Animation,
        };
        let got = animate(p, &value(p, under), &d);
        if !same(p, &got, expected) {
            failed.push(format!("{row}\n    наше: {}", got.css_text()));
        }
    }
    assert!(failed.is_empty(), "{} строк:\n{}", failed.len(), failed.join("\n"));
}

fn same_text(_: PropertyId, got: &Value, expected: &str) -> bool {
    got.css_text() == expected
}

/// Функция списка в виде Typed OM Chrome: имя без оси (`translateX(a)` — `translate(a, 0)`) и
/// числа; длина — «px, %, выражение ли».
fn canonical(f: &Value) -> (K, Vec<f64>) {
    let Value::Function(name, args) = f else {
        panic!("{f:?}");
    };
    let mut nums = Vec::new();
    for v in args {
        match v {
            Value::Numeric(n, Unit::Length("px")) => nums.extend([*n, 0.0, 0.0]),
            Value::Numeric(n, Unit::Percent) => nums.extend([0.0, *n, 0.0]),
            Value::Numeric(n, _) => nums.push(*n),
            Value::Math(m) => {
                let p = m.to_pixels_and_percent(&|_, _| None, 1.0).expect("px + %");
                nums.extend([f64::from(p.pixels), f64::from(p.percent), 1.0]);
            }
            Value::Ident(K::None) => nums.push(-1.0),
            v => panic!("{v:?}"),
        }
    }
    let n = |i: usize| nums[i];
    match name {
        K::TranslateX => (K::Translate, vec![n(0), n(1), n(2), 0.0, 0.0, 0.0]),
        K::TranslateY => (K::Translate, vec![0.0, 0.0, 0.0, n(0), n(1), n(2)]),
        K::TranslateZ => (K::Translate3d, vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, n(0), n(1), n(2)]),
        K::ScaleX => (K::Scale, vec![n(0), 1.0]),
        K::ScaleY => (K::Scale, vec![1.0, n(0)]),
        K::ScaleZ => (K::Scale3d, vec![1.0, 1.0, n(0)]),
        K::Rotate | K::RotateZ => (K::Rotate3d, vec![0.0, 0.0, 1.0, n(0)]),
        K::RotateX => (K::Rotate3d, vec![1.0, 0.0, 0.0, n(0)]),
        K::RotateY => (K::Rotate3d, vec![0.0, 1.0, 0.0, n(0)]),
        _ => (*name, nums),
    }
}

/// Шесть значащих цифр сериализации Chrome.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-5 * b.abs().max(1e-20)
}

fn same_list(p: PropertyId, got: &Value, expected: &str) -> bool {
    match (got, &value(p, expected)) {
        (Value::List(_, a), Value::List(_, b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| {
                    let ((a, na), (b, nb)) = (canonical(a), canonical(b));
                    a == b && na.len() == nb.len() && na.iter().zip(&nb).all(|(a, b)| close(*a, *b))
                })
        }
        (a, b) => a == b,
    }
}

#[test]
fn visibility() {
    check(VISIBILITY, &same_text);
}

#[test]
fn translate() {
    check(TRANSLATE, &same_text);
}

#[test]
fn scale() {
    check(SCALE, &same_text);
}

#[test]
fn rotate() {
    check(ROTATE, &same_text);
}

#[test]
fn transform_lists() {
    check(TRANSFORM, &same_list);
}

#[test]
fn transform_matrices() {
    check(TRANSFORM_MATRIX, &same_list);
}

#[test]
fn filter() {
    check(FILTER, &same_text);
}

/// Начинается ли переход (`transition-behavior: normal`).
#[test]
fn starts_transition() {
    let pair = |prop: &str, from: &str, to: &str| {
        let p = PropertyId::from_name(prop).expect(prop);
        interpolable(p, &value(p, from), &value(p, to))
    };
    for (prop, from, to) in [
        ("visibility", "hidden", "visible"),
        ("visibility", "visible", "collapse"),
        ("translate", "none", "10px"),
        ("scale", "none", "2"),
        ("rotate", "x 10deg", "none"),
        ("transform", "none", "translateX(10px)"),
        ("transform", "scaleX(2)", "scale3d(1, 2, 3) rotate(10deg)"),
        ("transform", "skewX(10deg)", "translateX(5px) scale(2)"),
        ("transform", "translateX(50%) scale(2)", "rotate(10deg)"),
        ("transform", "scale(0)", "scale(2)"),
        ("transform", "none", "matrix(1, 2, 3, 4, 5, 6)"),
        ("filter", "none", "blur(3px)"),
        ("filter", "blur(3px) opacity(0)", "blur(5px)"),
        ("backdrop-filter", "blur(1px)", "none"),
    ] {
        assert!(pair(prop, from, to), "{prop}: {from} -> {to}");
    }
    for (prop, from, to) in [
        ("visibility", "hidden", "collapse"),
        ("transform", "scale(0)", "rotate(10deg)"),
        ("transform", "matrix(1, 1, 1, 1, 0, 0)", "none"),
        ("filter", "blur(3px)", "opacity(0)"),
        ("filter", "url(#a)", "blur(3px)"),
        ("filter", "url(#a)", "none"),
    ] {
        assert!(!pair(prop, from, to), "{prop}: {from} -> {to}");
    }
}

const VISIBILITY: &str = r##"
visibility|visible|hidden|visible|rr|-0.5|hidden
visibility|visible|hidden|visible|rr|0|hidden
visibility|visible|hidden|visible|rr|0.3|visible
visibility|visible|hidden|visible|rr|0.7|visible
visibility|visible|hidden|visible|rr|1|visible
visibility|visible|hidden|visible|rr|1.5|visible
visibility|visible|visible|collapse|rr|-0.5|visible
visibility|visible|visible|collapse|rr|0|visible
visibility|visible|visible|collapse|rr|0.3|visible
visibility|visible|visible|collapse|rr|0.99|visible
visibility|visible|visible|collapse|rr|1|collapse
visibility|visible|visible|collapse|rr|1.5|collapse
visibility|visible|hidden|collapse|rr|0|hidden
visibility|visible|hidden|collapse|rr|0.3|hidden
visibility|visible|hidden|collapse|rr|0.5|collapse
visibility|visible|hidden|collapse|rr|0.7|collapse
visibility|visible|hidden|collapse|rr|1|collapse
visibility|visible|hidden|hidden|rr|0|hidden
visibility|visible|hidden|hidden|rr|0.5|hidden
visibility|visible|hidden|hidden|rr|1|hidden
visibility|hidden|_|visible|rr|0|hidden
visibility|hidden|_|visible|rr|0.3|visible
visibility|hidden|_|visible|rr|1|visible
visibility|collapse|_|hidden|rr|0.3|collapse
visibility|collapse|_|hidden|rr|0.6|hidden
visibility|hidden|visible|visible|aa|0.5|visible
"##;

const TRANSLATE: &str = r##"
translate|none|none|10px 20px 30px|rr|-0.5|-5px -10px -15px
translate|none|none|10px 20px 30px|rr|0|0px
translate|none|none|10px 20px 30px|rr|0.25|2.5px 5px 7.5px
translate|none|none|10px 20px 30px|rr|1|10px 20px 30px
translate|none|none|10px 20px 30px|rr|1.5|15px 30px 45px
translate|none|10px|20px 30px|rr|0|10px
translate|none|10px|20px 30px|rr|0.5|15px 15px
translate|none|10px|20px 30px|rr|1|20px 30px
translate|none|10px 20%|50% 40px|rr|0|calc(0% + 10px) 20%
translate|none|10px 20%|50% 40px|rr|0.25|calc(12.5% + 7.5px) calc(15% + 10px)
translate|none|10px 20%|50% 40px|rr|1|50% calc(0% + 40px)
translate|none|none|none|rr|0.5|none
translate|none|20%|40%|rr|0.25|25%
translate|none|10px 10px|20px -10px|rr|0.5|15px
translate|10px 20px|1px 2px 3px|3px 4px 5px|aa|0|11px 22px 3px
translate|10px 20px|1px 2px 3px|3px 4px 5px|aa|0.5|12px 23px 4px
translate|10px 20px|1px 2px 3px|3px 4px 5px|aa|1|13px 24px 5px
translate|10px 20px|1px 2px 3px|3px 4px 5px|ra|0.25|4px 7.5px 3.5px
translate|10px 20px|_|30px|rr|0.25|15px 15px
translate|10px 20px|_|30px|rr|0.75|25px 5px
translate|none|_|30px|rr|0.25|7.5px
translate|none|_|none|rr|0.25|0px
translate|10px 20px|none|none|aa|0.5|10px 20px
translate|10px 20px|none|30px|aa|0.5|25px 20px
translate|10%|10px|20px|cc|0.5|calc(10% + 15px)
"##;

const SCALE: &str = r##"
scale|none|none|2 3 4|rr|-0.5|0.5 0 -0.5
scale|none|none|2 3 4|rr|0|1
scale|none|none|2 3 4|rr|0.25|1.25 1.5 1.75
scale|none|none|2 3 4|rr|1|2 3 4
scale|none|none|2 3 4|rr|1.5|2.5 4 5.5
scale|none|2|3 5|rr|0.5|2.5 3.5
scale|none|1 2 3|3 4|rr|0|1 2 3
scale|none|1 2 3|3 4|rr|0.5|2 3 2
scale|none|1 2 3|3 4|rr|1|3 4
scale|none|none|none|rr|0.5|none
scale|none|50%|150% 200%|rr|0.5|1 1.25
scale|2 3|2|4 5 6|aa|0|4 6
scale|2 3|2|4 5 6|aa|0.5|6 10.5 3.5
scale|2 3|2|4 5 6|aa|1|8 15 6
scale|2 3|2|4 5 6|cc|0.5|6 10.5 3.5
scale|2 3|2|4|ra|0.25|3.5 4.5
scale|2 3|_|4|rr|0.25|2.5 3.25
scale|none|_|3|rr|0.5|2
scale|none|_|none|rr|0.5|1
scale|2 3|none|3|aa|0.5|4 6
scale|2 3|none|none|aa|0.5|2 3
"##;

const ROTATE: &str = r##"
rotate|none|none|90deg|rr|-0.5|-45deg
rotate|none|none|90deg|rr|0|0deg
rotate|none|none|90deg|rr|0.25|22.5deg
rotate|none|none|90deg|rr|1|90deg
rotate|none|none|90deg|rr|1.5|135deg
rotate|none|45deg|1turn|rr|0.5|202.5deg
rotate|none|none|none|rr|0.5|none
rotate|none|x 0deg|y 90deg|rr|0|y 0deg
rotate|none|x 0deg|y 90deg|rr|0.25|y 22.5deg
rotate|none|x 0deg|y 90deg|rr|1|y 90deg
rotate|none|x 90deg|y 90deg|rr|-0.5|0.894427 -0.447214 0 131.81deg
rotate|none|x 90deg|y 90deg|rr|0|x 90deg
rotate|none|x 90deg|y 90deg|rr|0.25|0.939071 0.343724 0 75.8763deg
rotate|none|x 90deg|y 90deg|rr|0.5|0.707107 0.707107 0 70.5288deg
rotate|none|x 90deg|y 90deg|rr|1|y 90deg
rotate|none|x 90deg|y 90deg|rr|1.5|-0.447214 0.894427 0 131.81deg
rotate|none|1 1 0 60deg|2 2 0 120deg|rr|0.5|0.707107 0.707107 0 90deg
rotate|none|x 45deg|-1 0 0 45deg|rr|0.5|x 0deg
rotate|none|z 30deg|0 0 -1 60deg|rr|0|30deg
rotate|none|z 30deg|0 0 -1 60deg|rr|0.5|-15deg
rotate|none|z 30deg|0 0 -1 60deg|rr|1|-60deg
rotate|none|1 2 3 100deg|-3 1 0 200deg|rr|0.25|-0.645983 -0.322722 -0.691778 257.402deg
rotate|none|1 2 3 100deg|-3 1 0 200deg|rr|0.6|-0.926621 0.0167207 -0.375625 236.921deg
rotate|none|0 0 0 90deg|y 40deg|rr|0.5|y 20deg
rotate|none|y 20deg|y 20deg|rr|0.5|y 20deg
rotate|none|100grad|1rad|rr|0.5|73.6479deg
rotate|x 30deg|x 10deg|x 50deg|aa|0.5|x 60deg
rotate|x 30deg|y 10deg|z 50deg|aa|0|0.94734 0.309318 0.0828815 31.5864deg
rotate|x 30deg|y 10deg|z 50deg|aa|0.5|0.752078 -0.0384829 0.657949 39.2198deg
rotate|x 30deg|y 10deg|z 50deg|aa|1|0.485298 -0.226298 0.844556 57.8091deg
rotate|x 30deg|y 10deg|z 50deg|cc|0.5|0.752078 -0.0384829 0.657949 39.2198deg
rotate|45deg|_|90deg|rr|0|45deg
rotate|45deg|_|90deg|rr|0.5|67.5deg
rotate|none|_|90deg|rr|0|0deg
rotate|none|_|90deg|rr|0.5|45deg
rotate|none|_|none|rr|0.5|0deg
rotate|30deg|none|90deg|aa|0.5|75deg
rotate|x 30deg|none|none|aa|0.5|x 30deg
rotate|x 200deg|y 200deg|y 300deg|aa|0.5|-0.567685 -0.142955 0.810739 168.568deg
rotate|x 200deg|y 100deg|y 100deg|aa|0.5|-0.637003 0.133859 -0.75915 167.183deg
"##;

const TRANSFORM: &str = r##"
transform|none|none|translate(100px, 20%)|rr|-0.5|translate(-50px, -10%)
transform|none|none|translate(100px, 20%)|rr|0|translate(0px, 0px)
transform|none|none|translate(100px, 20%)|rr|0.25|translate(25px, 5%)
transform|none|none|translate(100px, 20%)|rr|1|translate(100px, 20%)
transform|none|none|translate(100px, 20%)|rr|1.5|translate(150px, 30%)
transform|none|translateX(100px)|translateX(200px)|rr|0.25|translate(125px, 0px)
transform|none|translateX(100px)|translateY(200px)|rr|0.25|translate(75px, 50px)
transform|none|translateX(100px)|translateZ(200px)|rr|0.25|translate3d(75px, 0px, 50px)
transform|none|translate3d(1px, 2px, 3px)|translate(5px, 50%)|rr|0.25|translate3d(2px, calc(12.5% + 1.5px), 2.25px)
transform|none|translateX(0%)|translateX(100px)|rr|0.25|translate(25px, 0px)
transform|none|translateX(calc(10px + 10%))|translateX(100px)|rr|0|translate(calc(10% + 10px), 0px)
transform|none|translateX(calc(10px + 10%))|translateX(100px)|rr|0.25|translate(calc(7.5% + 32.5px), 0px)
transform|none|translateX(calc(10px + 10%))|translateX(100px)|rr|1|translate(100px, 0px)
transform|none|scaleX(2)|scaleY(3)|rr|0.5|scale(1.5, 2)
transform|none|scale(2)|scale(3, 5)|rr|0.5|scale(2.5, 3.5)
transform|none|scale(2)|scaleZ(3)|rr|0.5|scale3d(1.5, 1.5, 2)
transform|none|scale(50%)|scale3d(1, 2, 3)|rr|0.5|scale3d(0.75, 1.25, 2)
transform|none|none|scaleY(3)|rr|0.5|scale(1, 2)
transform|none|none|scaleY(3)|rr|-1|scale(1, -1)
transform|none|rotate(0deg)|rotate(720deg)|rr|0.25|rotate(180deg)
transform|none|rotate(90deg)|none|rr|0.25|rotate(67.5deg)
transform|none|rotateX(90deg)|rotateY(90deg)|rr|0.5|rotate3d(0.707107, 0.707107, 0, 70.5288deg)
transform|none|rotate(30deg)|rotateZ(60deg)|rr|0.5|rotate3d(0, 0, 1, 45deg)
transform|none|none|rotate3d(1, 1, 0, 90deg)|rr|0.5|rotate3d(1, 1, 0, 45deg)
transform|none|rotateX(20deg)|rotate3d(2, 0, 0, 40deg)|rr|0.5|rotate3d(1, 0, 0, 30deg)
transform|none|skewX(10deg)|skewX(50deg)|rr|0.25|skewX(20deg)
transform|none|skew(10deg, 20deg)|skew(50deg)|rr|0.25|skew(20deg, 15deg)
transform|none|skewY(10deg)|none|rr|0.25|skewY(7.5deg)
transform|none|perspective(100px)|perspective(400px)|rr|-1|perspective(57.1429px)
transform|none|perspective(100px)|perspective(400px)|rr|0.5|perspective(160px)
transform|none|perspective(none)|perspective(400px)|rr|0|perspective(none)
transform|none|perspective(none)|perspective(400px)|rr|0.5|perspective(800px)
transform|none|perspective(none)|perspective(400px)|rr|1|perspective(400px)
transform|none|perspective(0px)|perspective(10px)|rr|0|perspective(1px)
transform|none|perspective(0px)|perspective(10px)|rr|0.5|perspective(1.81818px)
transform|none|perspective(0px)|perspective(10px)|rr|1|perspective(10px)
transform|none|none|perspective(400px)|rr|0.5|perspective(800px)
transform|none|translateX(10px) rotate(10deg)|translateX(20px)|rr|0.5|translate(15px, 0px) rotate(5deg)
transform|none|translateX(10px)|translateX(20px) scale(3) skewX(20deg) perspective(100px) rotateX(40deg)|rr|0.5|translate(15px, 0px) scale(2, 2) skewX(10deg) perspective(200px) rotate3d(1, 0, 0, 20deg)
transform|none|matrix(1, 0, 0, 1, 5, 6)|matrix(1, 0, 0, 1, 5, 6)|rr|0.5|matrix(1, 0, 0, 1, 5, 6)
transform|none|scale(0)|scale(1)|rr|0.5|scale(0.5, 0.5)
transform|translateX(10px)|rotate(10deg)|rotate(50deg)|aa|0.5|translate(10px, 0px) rotate(30deg)
transform|translateX(10px)|translateX(20px)|translateX(50px)|aa|0.5|translate(10px, 0px) translate(35px, 0px)
transform|translateX(10px)|translateX(20px)|translateX(50px)|cc|0.5|translate(45px, 0px)
transform|translateX(10px)|translateY(20px)|translate(50%, 10px)|cc|0|translate(10px, 20px)
transform|translateX(10px)|translateY(20px)|translate(50%, 10px)|cc|0.5|translate(calc(25% + 10px), 15px)
transform|translateX(10px)|translateY(20px)|translate(50%, 10px)|cc|1|translate(calc(50% + 10px), 10px)
transform|scaleX(2)|scaleX(3)|scaleY(4)|cc|0|scale(4, 1)
transform|scaleX(2)|scaleX(3)|scaleY(4)|cc|0.5|scale(3, 2.5)
transform|scaleX(2)|scaleX(3)|scaleY(4)|cc|1|scale(2, 4)
transform|scale(2)|scale3d(3, 1, 2)|scaleZ(4)|cc|0|scale3d(4, 2, 2)
transform|scale(2)|scale3d(3, 1, 2)|scaleZ(4)|cc|1|scale3d(2, 2, 4)
transform|rotate(20deg)|rotate(30deg)|rotateX(40deg)|cc|0|rotate3d(0, 0, 1, 50deg)
transform|rotate(20deg)|rotate(30deg)|rotateX(40deg)|cc|0.5|rotate3d(0.496548, 0.0875549, 0.863582, 40.6416deg)
transform|rotate(20deg)|rotate(30deg)|rotateX(40deg)|cc|1|rotate3d(0.888832, 0.156725, 0.430599, 44.5375deg)
transform|skewX(20deg)|skewX(30deg)|skewX(40deg)|cc|0.5|skewX(55deg)
transform|perspective(100px)|perspective(300px)|perspective(none)|cc|0|perspective(75px)
transform|perspective(100px)|perspective(300px)|perspective(none)|cc|0.5|perspective(85.7143px)
transform|perspective(100px)|perspective(300px)|perspective(none)|cc|1|perspective(100px)
transform|translateX(10px) rotate(20deg)|translateX(20px)|translateX(30px)|cc|0.5|translate(35px, 0px) rotate(20deg)
transform|none|translateX(20px)|translateX(30px)|cc|0.5|translate(25px, 0px)
transform|translateX(10px)|none|translateX(30px)|cc|0|translate(10px, 0px)
transform|translateX(10px)|none|translateX(30px)|cc|0.5|translate(25px, 0px)
transform|translateX(10px)|_|translateX(30px)|rr|0|translate(10px, 0px)
transform|translateX(10px)|_|translateX(30px)|rr|0.5|translate(20px, 0px)
transform|translateX(10px)|_|none|rr|0.5|translate(5px, 0px)
transform|translateX(10px)|translateX(30px)|translateX(50px)|ra|0.5|translate(20px, 0px) translate(25px, 0px)
transform|translateX(10px)|none|none|aa|0.5|translate(10px, 0px)
transform|scale(2)|scaleX(1)|scaleY(1)|cc|0|scale(2, 2)
transform|scaleY(2)|scaleY(3)|scaleY(5)|cc|0.5|scale(1, 5)
transform|translateX(10px) translateY(5px)|translateX(20px) translateY(6px)|none|cc|0|translate(30px, 0px) translate(0px, 11px)
transform|translateX(10px) translateY(5px)|translateX(20px) translateY(6px)|none|cc|0.5|translate(20px, 0px) translate(0px, 8px)
transform|translate(10px, 10%)|translate(-10px, 10%)|translate(10px, -10%)|cc|0|translate(0px, 20%)
transform|translate(10px, 10%)|translate(-10px, 10%)|translate(10px, -10%)|cc|0.5|translate(10px, 10%)
transform|translate(10px, 10%)|translate(-10px, 10%)|translate(10px, -10%)|cc|1|translate(20px, 0px)
transform|translateZ(10px)|translateZ(20px)|translateX(5px)|cc|0|translate3d(0px, 0px, 30px)
transform|translateZ(10px)|translateZ(20px)|translateX(5px)|cc|0.5|translate3d(2.5px, 0px, 20px)
transform|translateZ(10px)|translateZ(20px)|translateX(5px)|cc|1|translate3d(5px, 0px, 10px)
transform|rotateY(20deg)|rotateY(30deg)|rotateX(0deg)|cc|0|rotate3d(0, 1, 0, 50deg)
transform|rotateY(20deg)|rotateY(30deg)|rotateX(0deg)|cc|1|rotate3d(0, 1, 0, 20deg)
transform|none|rotate3d(0, 0, 0, 90deg)|rotateY(40deg)|rr|0.5|rotate3d(0, 1, 0, 20deg)
transform|none|translate(0%, 0px)|translate(0px, 0%)|rr|0.5|translate(0px, 0px)
transform|none|translateX(10%)|translateX(0px)|rr|0.5|translate(5%, 0px)
transform|none|translateX(10px)|translateX(0%)|rr|0.5|translate(5px, 0px)
transform|none|translateX(0px)|translateX(10%)|rr|0.5|translate(5%, 0px)
transform|none|translateX(10%)|translateX(30%)|rr|0.5|translate(20%, 0px)
transform|rotateX(200deg)|rotateY(100deg)|rotateY(100deg)|cc|0.5|rotate3d(-0.637003, 0.133859, -0.75915, 167.183deg)
transform|translateX(1px)|translateX(2px) scale(2)|translateX(4px) scale(3)|cc|0.5|translate(4px, 0px) scale(2.5, 2.5)
"##;

const TRANSFORM_MATRIX: &str = r##"
transform|none|skewX(10deg)|skewY(50deg)|rr|0.25|matrix3d(1.11193, 0.24651, 0, 0, 0.18537, 0.973904, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|skew(10deg)|skewX(50deg)|rr|0.25|matrix3d(1, 0, 0, 0, 0.430184, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|translateX(10px)|skewX(10deg)|translateX(50px)|aa|0.5|translate(10px, 0px) matrix3d(1, 0, 0, 0, 0.0881635, 1, 0, 0, 0, 0, 1, 0, 25, 0, 0, 1)
transform|none|translateZ(-100px)|rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|rr|0|matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, -100, 1)
transform|none|translateZ(-100px)|rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|rr|0.2|matrix3d(0.8687, -0.358754, 0.341548, 0, 0.26663, 0.919776, 0.28796, 0, -0.417455, -0.159084, 0.894664, 0, 0, 0, -80, 1)
transform|none|translateZ(-100px)|rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|rr|0.5|matrix3d(0.29039, -0.821831, 0.49017, 0, 0.323943, 0.566427, 0.757774, 0, -0.900408, -0.0612624, 0.430711, 0, 0, 0, -50, 1)
transform|none|translateZ(-100px)|rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|rr|0.8|matrix3d(-0.370006, -0.919014, 0.136045, 0, -0.0422321, 0.162925, 0.985734, 0, -0.928069, 0.358982, -0.0990951, 0, 0, 0, -20, 1)
transform|none|translateZ(-100px)|rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|rr|1|matrix3d(-0.623254, -0.734188, -0.2693, 0, -0.404746, 0.00819043, 0.914393, 0, -0.669131, 0.678897, -0.302264, 0, 0, 0, 0, 1)
transform|none|rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|translateZ(-100px) rotateX(66deg) rotateY(222deg) rotateZ(-33deg)|rr|0.3|matrix3d(-0.623254, -0.734188, -0.2693, 0, -0.404746, 0.00819043, 0.914393, 0, -0.669131, 0.678897, -0.302264, 0, 0, 0, -30, 1)
transform|none|translateX(10px) scale(2)|translateX(50px) rotate(90deg)|rr|0.25|translate(20px, 0px) matrix3d(1.61679, 0.669696, 0, 0, -0.669696, 1.61679, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|translateX(10px) scale(2)|translateX(50px) rotate(90deg)|rr|0.5|translate(30px, 0px) matrix3d(1.06066, 1.06066, 0, 0, -1.06066, 1.06066, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|translateX(10px) scale(2)|translateX(50px) rotate(90deg)|rr|-0.5|translate(-10px, 0px) matrix3d(1.76777, -1.76777, 0, 0, 1.76777, 1.76777, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|translateX(10px) scale(2)|translateX(50px) rotate(90deg)|rr|1.5|translate(70px, 0px) matrix3d(-0.353553, 0.353553, 0, 0, -0.353553, -0.353553, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|scale(2, 3)|translate(5px, 7px)|rr|0.4|matrix3d(1.6, 0, 0, 0, 0, 2.2, 0, 0, 0, 0, 1, 0, 2, 2.8, 0, 1)
transform|none|scale(-1, -2)|translate(5px, 7px)|rr|0.4|matrix3d(-0.309017, 0.951057, 0, 0, -1.52169, -0.494427, 0, 0, 0, 0, 1, 0, 2, 2.8, 0, 1)
transform|none|scale(-1, 2)|translate(5px, 7px)|rr|0.4|matrix3d(-0.2, 0, 0, 0, 0, 1.6, 0, 0, 0, 0, 1, 0, 2, 2.8, 0, 1)
transform|none|matrix(1, 2, -3, 4, 50, 60)|none|rr|0.25|matrix(1.30001, 1.4225, -1.7487, 3.42903, 37.5, 45)
transform|none|matrix(1, 2, -3, 4, 50, 60)|none|rr|0.75|matrix(1.25919, 0.357711, -0.285854, 1.86074, 12.5, 15)
transform|none|matrix(1, 0, 0, 1, 0, 0)|matrix(-2, 1, 1, 3, 5, 6)|rr|0.3|matrix(0.0288978, -0.00404564, 0.157691, 1.63306, 1.5, 1.8)
transform|none|matrix(3, 1, 1, -2, 5, 6)|matrix(1, 0, 0, 1, 0, 0)|rr|0.3|matrix(2.45011, 0.561351, 0.400845, -1.19005, 3.5, 4.2)
transform|none|none|matrix3d(1, 0.5, 0, 0.001, 0, 2, 0.3, 0, 0.2, 0, 3, 0.002, 10, 20, 30, 1.5)|rr|0.25|matrix3d(0.930043, 0.108192, -0.00678824, 0.000239486, 0.00767532, 1.05939, 0.0424624, -1.53753e-05, 0.0285862, -0.00542056, 1.24611, 0.000193575, 1.66667, 3.33333, 5, 0.996679)
transform|none|none|matrix3d(1, 0.5, 0, 0.001, 0, 2, 0.3, 0, 0.2, 0, 3, 0.002, 10, 20, 30, 1.5)|rr|0.5|matrix3d(0.849293, 0.200491, -0.0084463, 0.000432162, 0.0130026, 1.13413, 0.0890247, -1.74149e-05, 0.0627383, -0.00758654, 1.494, 0.000479084, 3.33333, 6.66667, 10, 0.995572)
transform|none|none|matrix3d(1, 0.5, 0, 0.001, 0, 2, 0.3, 0, 0.2, 0, 3, 0.002, 10, 20, 30, 1.5)|rr|1|matrix3d(0.666667, 0.333333, 0, 0.000666667, 1.34251e-16, 1.33333, 0.2, 1.96656e-19, 0.133333, 5.50203e-17, 2, 0.00133333, 6.66667, 13.3333, 20, 1)
transform|none|matrix3d(0.5, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, -0.5, 0, 1, 2, 3, 1)|matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 9, 8, 7, 1)|rr|0.5|matrix3d(5.55112e-17, 0.25, 0, 0, -0.25, 5.55112e-17, 0, 0, 0, 0, 0.25, 0, 5, 5, 5, 1)
transform|none|matrix(1, 2, 3, 4, 5, 6)|matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 9, 8, 7, 1)|rr|0.5|matrix3d(-0.32492, 0.525731, 0, 0, -0.563696, 2.71379, 0, 0, 0, 0, 1, 0, 7, 7, 3.5, 1)
transform|none|matrix(1, 1, 1, 1, 0, 0)|matrix(2, 0, 0, 2, 0, 0)|rr|0.4|matrix(1, 1, 1, 1, 0, 0)
transform|none|matrix(1, 1, 1, 1, 0, 0)|matrix(2, 0, 0, 2, 0, 0)|rr|0.6|matrix(2, 0, 0, 2, 0, 0)
transform|none|scale(0)|rotate(90deg)|rr|0.4|scale(0, 0)
transform|none|scale(0)|rotate(90deg)|rr|0.6|rotate(90deg)
transform|none|perspective(500px) rotateY(40deg)|rotateX(100deg) translateZ(20px)|rr|0.3|matrix3d(0.866661, 0.135589, -0.480119, 0.000672167, 0.135589, 0.862122, 0.488222, -0.00068351, 0.480119, -0.488222, 0.728783, -0.0010203, 0, -5.90885, -1.04189, 1.00146)
transform|none|perspective(500px) rotateY(40deg)|rotateX(100deg) translateZ(20px)|rr|0.6|matrix3d(0.952106, 0.156344, -0.262777, 0.000210222, 0.156344, 0.489642, 0.857792, -0.000686234, 0.262777, -0.857792, 0.441747, -0.000353398, 0, -11.8177, -2.08378, 1.00167)
transform|none|rotateX(180deg) scale(2)|rotateY(180deg) skewX(20deg)|rr|0.3|rotate3d(0.891007, 0.45399, 0, 180deg) matrix3d(1.7, 0, 0, 0, 0.185625, 1.7, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|rotateY(180deg) scale(2)|scale(1) rotateZ(10deg)|rr|0.3|matrix3d(-1.00456, 0.0608433, -1.3701, 0, -0.0608433, 1.69468, 0.119868, 0, 0.805938, 0.0705105, -0.587785, 0, 0, 0, 0, 1)
transform|none|rotateZ(180deg) scale(2)|scale(1) rotateX(180deg)|rr|0.3|matrix3d(-0.999235, 1.6528e-16, 1.37533, 0, -1.6528e-16, -1.7, 8.42146e-17, 0, 0.809017, -4.9538e-17, 0.587785, 0, 0, 0, 0, 1)
transform|none|rotate3d(1, 2, 3, 170deg) translateX(3px)|scale3d(1, 2, 3)|rr|0.3|matrix3d(-0.378752, 0.913372, -0.14933, 0, -0.635882, -0.0787518, 1.13113, 0, 1.25708, 0.644152, 0.751537, 0, -1.77038, 0.887822, 0.698244, 1)
transform|scale(2)|rotate(90deg)|rotate(30deg) scale(3)|cc|0.5|matrix3d(1.5, 2.59808, 0, 0, -2.59808, 1.5, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|matrix(2, 0, 0, 2, 10, 20)|matrix(1, 0, 0, 1, 5, 5)|matrix(3, 1, 0, 2, 0, 0)|cc|0|matrix(2, 0, 0, 2, 15, 25)
transform|matrix(2, 0, 0, 2, 10, 20)|matrix(1, 0, 0, 1, 5, 5)|matrix(3, 1, 0, 2, 0, 0)|cc|0.5|matrix(3.04135, 0.493544, 0.0106085, 2.48244, 12.5, 22.5)
transform|matrix3d(1, 0.5, 0, 0.001, 0, 2, 0.3, 0, 0.2, 0, 3, 0.002, 10, 20, 30, 1.5)|translateX(5px)|translateX(9px) scale(2)|cc|0.5|matrix3d(1.10488, 0.552438, 1.71431e-17, 0.00110488, -1.88271e-16, 1.86984, 0.280476, 9.19291e-20, 0.132366, 0, 1.98549, 0.00132366, 13.5634, 13.2366, 19.8549, 1)
transform|scale(0)|rotate(90deg)|rotate(30deg)|cc|0.5|rotate(60deg)
transform|translateX(50%) scale(2)|rotate(90deg)|rotate(30deg) scale(3)|cc|0.5|matrix3d(1.5, 2.59808, 0, 0, -2.59808, 1.5, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|translate(-50%, -50%) rotate(20deg)|translate(-50%, -50%) scale(2)|rr|0.5|translate(-50%, -50%) matrix3d(1.47721, 0.260472, 0, 0, -0.260472, 1.47721, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
transform|none|rotateX(0deg) rotateY(0deg) rotateZ(0deg)|rotateX(90deg) rotateY(90deg) rotateZ(90deg)|rr|0.5|rotate3d(1, 0, 0, 45deg) rotate3d(0, 1, 0, 45deg) rotate3d(0, 0, 1, 45deg)
transform|none|translateX(10px)|scale(2)|rr|0|matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 10, 0, 0, 1)
transform|none|translateX(10px)|scale(2)|rr|1|matrix3d(2, 0, 0, 0, 0, 2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
"##;

const FILTER: &str = r##"
filter|none|none|blur(10px)|rr|-0.5|blur(0px)
filter|none|none|blur(10px)|rr|0|blur(0px)
filter|none|none|blur(10px)|rr|0.25|blur(2.5px)
filter|none|none|blur(10px)|rr|1|blur(10px)
filter|none|none|blur(10px)|rr|1.5|blur(15px)
filter|none|blur(5px)|blur(10px)|rr|0.5|blur(7.5px)
filter|none|blur(5px)|blur(10px)|rr|-2|blur(0px)
filter|none|none|none|rr|0.5|none
filter|none|brightness(0)|none|rr|-0.5|brightness(0)
filter|none|brightness(0)|none|rr|0.25|brightness(0.25)
filter|none|brightness(0)|none|rr|1.5|brightness(1.5)
filter|none|contrast(3)|none|rr|0.25|contrast(2.5)
filter|none|contrast(3)|none|rr|1.8|contrast(0)
filter|none|grayscale(1)|none|rr|-0.5|grayscale(1)
filter|none|grayscale(1)|none|rr|0.25|grayscale(0.75)
filter|none|grayscale(1)|none|rr|1.5|grayscale(0)
filter|none|hue-rotate(90deg)|hue-rotate(1turn)|rr|-0.5|hue-rotate(-45deg)
filter|none|hue-rotate(90deg)|hue-rotate(1turn)|rr|0.5|hue-rotate(225deg)
filter|none|hue-rotate(90deg)|hue-rotate(1turn)|rr|1.5|hue-rotate(495deg)
filter|none|none|hue-rotate(100grad)|rr|0.5|hue-rotate(45deg)
filter|none|invert(50%)|invert(100%)|rr|0.5|invert(0.75)
filter|none|invert(50%)|invert(100%)|rr|2|invert(1)
filter|none|opacity(0.5)|none|rr|0.5|opacity(0.75)
filter|none|opacity(0.5)|none|rr|1.5|opacity(1)
filter|none|opacity(0.5)|none|rr|-2|opacity(0)
filter|none|saturate(3)|saturate(0)|rr|0.5|saturate(1.5)
filter|none|saturate(3)|saturate(0)|rr|1.5|saturate(0)
filter|none|sepia(1)|sepia(0)|rr|0.25|sepia(0.75)
filter|none|sepia(1)|sepia(0)|rr|1.5|sepia(0)
filter|none|grayscale()|none|rr|0.25|grayscale(0.75)
filter|none|blur(5px)|brightness(0)|rr|0.3|blur(5px)
filter|none|blur(5px)|brightness(0)|rr|0.7|brightness(0)
filter|none|blur(5px) opacity(0.5)|blur(10px)|rr|0.5|blur(7.5px) opacity(0.75)
filter|none|blur(5px) opacity(0.5)|blur(10px) invert(1)|rr|0.3|blur(5px) opacity(0.5)
filter|none|blur(5px) opacity(0.5)|blur(10px) invert(1)|rr|0.7|blur(10px) invert(1)
filter|none|none|drop-shadow(10px 20px 30px red)|rr|-0.5|drop-shadow(rgba(0, 0, 0, 0) -5px -10px 0px)
filter|none|none|drop-shadow(10px 20px 30px red)|rr|0|drop-shadow(rgba(0, 0, 0, 0) 0px 0px 0px)
filter|none|none|drop-shadow(10px 20px 30px red)|rr|0.25|drop-shadow(rgba(255, 0, 0, 0.25) 2.5px 5px 7.5px)
filter|none|none|drop-shadow(10px 20px 30px red)|rr|1|drop-shadow(rgb(255, 0, 0) 10px 20px 30px)
filter|none|none|drop-shadow(10px 20px 30px red)|rr|1.5|drop-shadow(rgb(255, 0, 0) 15px 30px 45px)
filter|none|drop-shadow(rgb(0, 128, 0) 10px 20px)|drop-shadow(rgba(255, 0, 0, 0.5) 0px 0px 10px)|rr|0.25|drop-shadow(rgba(37, 110, 0, 0.875) 7.5px 15px 2.5px)
filter|none|drop-shadow(10px 20px)|drop-shadow(20px 40px blue)|rr|0|drop-shadow(rgb(0, 0, 0) 10px 20px 0px)
filter|none|drop-shadow(10px 20px)|drop-shadow(20px 40px blue)|rr|0.5|drop-shadow(rgb(0, 0, 128) 15px 30px 0px)
filter|none|drop-shadow(10px 20px)|drop-shadow(20px 40px blue)|rr|1|drop-shadow(rgb(0, 0, 255) 20px 40px 0px)
filter|none|drop-shadow(10px 20px oklch(0.6 0.2 30))|drop-shadow(20px 40px blue)|rr|0.5|drop-shadow(oklab(0.3 0.0866025 127.55) 15px 30px 0px)
filter|none|drop-shadow(10px 20px blue)|drop-shadow(20px 40px oklch(0.6 0.2 30))|rr|0.5|drop-shadow(rgb(0, 0, 128) 15px 30px 0px)
filter|none|url(#a)|blur(10px)|rr|0.3|url("#a")
filter|none|url(#a)|blur(10px)|rr|0.7|blur(10px)
filter|none|url(#a)|url(#a)|rr|0.5|url("#a")
filter|blur(3px)|blur(5px)|blur(10px)|aa|0.5|blur(3px) blur(7.5px)
filter|blur(3px)|blur(5px)|blur(10px)|cc|0.5|blur(10.5px)
filter|blur(3px)|blur(5px)|blur(10px)|ca|0.3|blur(6.5px) blur(3px)
filter|blur(3px)|blur(5px)|blur(10px)|ca|0.7|blur(4.5px) blur(7px)
filter|blur(3px)|opacity(0.5)|opacity(0.7)|cc|0.5|opacity(0.6)
filter|brightness(2)|brightness(3)|brightness(5)|cc|0.5|brightness(5)
filter|brightness(2) blur(4px)|brightness(3)|brightness(5)|cc|0.5|brightness(5) blur(4px)
filter|grayscale(0.2)|grayscale(0.3)|grayscale(0.5)|cc|0.5|grayscale(0.6)
filter|opacity(0.8)|opacity(0.7)|opacity(0.5)|cc|0|opacity(0.5)
filter|opacity(0.8)|opacity(0.7)|opacity(0.5)|cc|0.5|opacity(0.4)
filter|url(#a)|blur(5px)|blur(10px)|aa|0.3|blur(5px)
filter|url(#a)|blur(5px)|blur(10px)|aa|0.7|blur(10px)
filter|blur(3px)|_|blur(9px)|rr|0|blur(3px)
filter|blur(3px)|_|blur(9px)|rr|0.5|blur(6px)
filter|blur(3px)|_|opacity(0)|rr|0.3|blur(3px)
filter|blur(3px)|_|opacity(0)|rr|0.7|opacity(0)
filter|none|_|blur(9px)|rr|0.5|blur(4.5px)
filter|drop-shadow(1px 2px 3px red)|drop-shadow(10px 20px 30px red)|drop-shadow(20px 30px 40px blue)|cc|0.5|drop-shadow(rgb(255, 0, 128) 16px 27px 38px)
filter|blur(3px)|opacity(0.5)|opacity(0.5)|ra|0.5|blur(3px) opacity(0.5)
backdrop-filter|none|none|blur(10px)|rr|0.25|blur(2.5px)
filter|none|drop-shadow(currentcolor 10px 20px)|drop-shadow(20px 40px red)|rr|0|drop-shadow(rgb(0, 0, 0) 10px 20px 0px)
filter|none|drop-shadow(currentcolor 10px 20px)|drop-shadow(20px 40px red)|rr|0.5|drop-shadow(rgb(128, 0, 0) 15px 30px 0px)
filter|none|drop-shadow(currentcolor 10px 20px)|drop-shadow(20px 40px red)|rr|1|drop-shadow(rgb(255, 0, 0) 20px 40px 0px)
filter|none|hue-rotate(0.25turn)|hue-rotate(3.14159265358979rad)|rr|0.5|hue-rotate(135deg)
filter|invert(0.2)|none|invert(0.5)|cc|0|invert(0.2)
filter|invert(0.2)|none|invert(0.5)|cc|0.5|invert(0.45)
filter|hue-rotate(10deg)|hue-rotate(20deg)|hue-rotate(40deg)|cc|0.5|hue-rotate(40deg)
filter|none|none|contrast(3)|rr|0.5|contrast(2)
filter|none|none|saturate(3)|rr|0.5|saturate(2)
filter|none|none|sepia(1)|rr|0.5|sepia(0.5)
filter|none|none|invert(1)|rr|0.5|invert(0.5)
filter|none|none|opacity(0)|rr|0.25|opacity(0.75)
filter|saturate(2) invert(0.1)|saturate(3) invert(0.2)|contrast(3)|ca|0.3|saturate(3.4) invert(0.24) contrast(1.6)
filter|saturate(2) invert(0.1)|saturate(3) invert(0.2)|contrast(3)|ca|0.7|saturate(2.6) invert(0.16) contrast(2.4)
filter|blur(1px)|blur(2px) opacity(0.5)|blur(4px) opacity(1)|cc|0.5|blur(4px) opacity(0.75)
"##;
