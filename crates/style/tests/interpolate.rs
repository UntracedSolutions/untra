//! `animate`: дискретное переключение `FlipPrimitiveInterpolation` (Chromium
//! primitive_interpolation.h:129-147), тип по умолчанию (css_default_interpolation_type.{h:69,cc:65}),
//! типы свойств и композиция над нижележащим (`InvalidatableInterpolation::ApplyStack`).

use untra_css::{Context, PropertyId, Sep, Unit, Value, ValueId, parse_value};
use untra_style::{AnimatedDecl, AnimationOrigin, Composite, animate, interpolable};

const ADD: Composite = Composite::Add;
const REPLACE: Composite = Composite::Replace;

fn decl(
    prop: PropertyId,
    from: Option<&Value>,
    to: Option<&Value>,
    (from_composite, to_composite): (Composite, Composite),
    fraction: f64,
) -> AnimatedDecl {
    AnimatedDecl {
        prop: prop.into(),
        from: from.cloned(),
        to: to.cloned(),
        from_composite,
        to_composite,
        fraction,
        origin: AnimationOrigin::Animation,
    }
}

/// Пара с заменой: нижележащее не участвует.
fn replace(prop: PropertyId, from: &Value, to: &Value, at: f64) -> Value {
    animate(
        prop,
        from,
        &decl(prop, Some(from), Some(to), (REPLACE, REPLACE), at),
    )
}

/// Свойство без своего типа интерполяции (CSSDefaultInterpolationType,
/// interpolation_types_map.cc): `font-kerning`.
#[test]
fn discrete_flips_at_half() {
    let from = Value::Ident(ValueId::Normal);
    let to = Value::Ident(ValueId::None);
    let p = PropertyId::FontKerning;
    assert_eq!(replace(p, &from, &to, 0.0), from);
    assert_eq!(replace(p, &from, &to, 0.3), from);
    // `fraction < 0.5` — начало, ровно 0.5 — уже конец.
    assert_eq!(replace(p, &from, &to, 0.5 - f64::EPSILON), from);
    assert_eq!(replace(p, &from, &to, 0.5), to);
    assert_eq!(replace(p, &from, &to, 0.6), to);
    assert_eq!(replace(p, &from, &to, 1.0), to);
}

/// Доля вне [0, 1] не ограничивается: сторона — по тому же сравнению с 0.5.
#[test]
fn discrete_fraction_outside_unit_interval() {
    let from = Value::Ident(ValueId::Normal);
    let to = Value::Ident(ValueId::None);
    let p = PropertyId::FontKerning;
    assert_eq!(replace(p, &from, &to, -0.3), from);
    assert_eq!(replace(p, &from, &to, -1e9), from);
    assert_eq!(replace(p, &from, &to, 1.5), to);
    assert_eq!(replace(p, &from, &to, 1e9), to);
    // NaN: сравнение `< 0.5` ложно — конец.
    assert_eq!(replace(p, &from, &to, f64::NAN), to);
}

/// Тип по умолчанию не сливает ни одну пару, и равную тоже.
#[test]
fn default_type_is_not_interpolable() {
    let p = PropertyId::FontKerning;
    let a = Value::Ident(ValueId::Normal);
    let b = Value::Ident(ValueId::None);
    assert!(!interpolable(p, &a, &b));
    assert!(!interpolable(p, &a, &a));
}

/// Композиция типа по умолчанию — значение кадра заменяет нижележащее при любой операции;
/// нейтральный кадр без нижележащего типа — объявление не применяется (нижележащее).
#[test]
fn default_type_composite_replaces() {
    let p = PropertyId::FontKerning;
    let under = Value::Ident(ValueId::Normal);
    let from = Value::Ident(ValueId::None);
    let to = Value::Ident(ValueId::Auto);
    for op in [REPLACE, ADD, Composite::Accumulate] {
        let d = decl(p, Some(&from), Some(&to), (op, op), 0.3);
        assert_eq!(animate(p, &under, &d), from);
    }
    assert_eq!(
        animate(p, &under, &decl(p, None, Some(&to), (ADD, REPLACE), 0.3)),
        under
    );
    assert_eq!(
        animate(p, &under, &decl(p, None, Some(&to), (ADD, REPLACE), 0.6)),
        to
    );
}

// --- Типы свойств (этап 2). Вход — вычисленная форма значения. Ожидания — точки WPT эталонного Chrome
// (файл назван у теста; `at` — доля, `expect` — значение, которое, как и харнесс WPT, сравнивается
// после разбора в `css`); тесты без ссылки на WPT — по формулам Blink (файл:строка у теста).
// Ожидания WPT с долями из функции времени (`cubic-bezier`) несут погрешность её решения (`889.75`
// вместо 890 у `font-weight` при −0.3) — такие точки не берутся.

fn value(prop: &str, text: &str) -> Value {
    let id = PropertyId::from_name(prop).expect(prop);
    let ctx = Context {
        enabled: &|_| true,
        ua_sheet: false,
        quirks: false,
    };
    parse_value(id, text, &ctx)
        .and_then(|v| v.into_iter().find(|(l, _)| l.resolve() == id))
        .map(|(_, v)| v)
        .or_else(|| computed_font(id, text))
        .unwrap_or_else(|| panic!("{prop}: {text}"))
}

/// Разбора longhands `font-size-adjust` и `font-variation-settings` в `untra-css` пока нет
/// (`parse.rs` `longhand`): вычисленная форма из SPEC (`interpolate.rs`) строится здесь —
/// `<число>` | `<метрика> <число>` | `none`; `'тег' <число>, …` | `normal`.
fn computed_font(id: PropertyId, text: &str) -> Option<Value> {
    let ident = |s: &str| ValueId::all().find(|k| k.name() == s).map(Value::Ident);
    let num = |s: &str| s.parse().ok().map(|n| Value::Numeric(n, Unit::Number));
    match id {
        PropertyId::FontSizeAdjust => match text.split_whitespace().collect::<Vec<_>>()[..] {
            ["none"] => ident("none"),
            [n] => num(n),
            [m, n] => Some(Value::List(Sep::Space, vec![ident(m)?, num(n)?])),
            _ => None,
        },
        PropertyId::FontVariationSettings if text == "normal" => ident("normal"),
        PropertyId::FontVariationSettings => text
            .split(',')
            .map(
                |axis| match axis.split_whitespace().collect::<Vec<_>>()[..] {
                    [tag, n] => {
                        let tag = tag.trim_matches(|c| c == '\'' || c == '"');
                        Some(Value::List(
                            Sep::Space,
                            vec![Value::String(tag.into()), num(n)?],
                        ))
                    }
                    _ => None,
                },
            )
            .collect::<Option<Vec<_>>>()
            .map(|axes| Value::List(Sep::Comma, axes)),
        _ => None,
    }
}

/// Ожидание в той же вычисленной форме (харнесс WPT разбирает его на эталонном элементе).
fn expected(prop: &str, text: &str) -> String {
    value(prop, text).css_text()
}

/// `test_interpolation`: `(доля, ожидание)` между `from` и `to`.
fn check(prop: &str, from: &str, to: &str, points: &[(f64, &str)]) {
    let id = PropertyId::from_name(prop).unwrap();
    let (a, b) = (value(prop, from), value(prop, to));
    assert!(interpolable(id, &a, &b), "{prop}: {from} → {to}");
    for &(at, expect) in points {
        let got = replace(id, &a, &b, at).css_text();
        assert_eq!(got, expected(prop, expect), "{prop}: {from} → {to} at {at}");
    }
}

/// `test_no_interpolation`: переключение на 0.5 (сравнение — вычисленного текста, как в WPT).
fn check_flip(prop: &str, from: &str, to: &str) {
    let id = PropertyId::from_name(prop).unwrap();
    let (a, b) = (value(prop, from), value(prop, to));
    assert!(!interpolable(id, &a, &b), "{prop}: {from} → {to}");
    for at in [-0.3, 0.0, 0.3] {
        assert_eq!(
            replace(id, &a, &b, at).css_text(),
            a.css_text(),
            "{prop}: {from} → {to} at {at}"
        );
    }
    for at in [0.5, 0.6, 1.0, 1.5] {
        assert_eq!(
            replace(id, &a, &b, at).css_text(),
            b.css_text(),
            "{prop}: {from} → {to} at {at}"
        );
    }
}

/// `test_composition` (и `neutralKeyframe` — `None`): кадры поверх `underlying`.
fn check_composition(
    prop: &str,
    underlying: &str,
    (from, from_op): (Option<&str>, Composite),
    (to, to_op): (Option<&str>, Composite),
    points: &[(f64, &str)],
) {
    let id = PropertyId::from_name(prop).unwrap();
    let u = value(prop, underlying);
    let (a, b) = (from.map(|t| value(prop, t)), to.map(|t| value(prop, t)));
    for &(at, expect) in points {
        let d = decl(id, a.as_ref(), b.as_ref(), (from_op, to_op), at);
        let got = animate(id, &u, &d).css_text();
        assert_eq!(
            got,
            expected(prop, expect),
            "{prop}: {underlying} + {from:?} → {to:?} at {at}"
        );
    }
}

/// css/css-fonts/animations/font-weight-composition.html (зажим [1, 1000] — :101-108).
#[test]
fn font_weight() {
    check(
        "font-weight",
        "100",
        "900",
        &[(-2.0, "1"), (0.0, "100"), (0.5, "500"), (1.5, "1000")],
    );
    check_composition(
        "font-weight",
        "500",
        (Some("100"), ADD),
        (Some("500"), ADD),
        &[
            (-0.3, "480"),
            (0.0, "600"),
            (0.5, "800"),
            (1.0, "1000"),
            (1.5, "1000"),
        ],
    );
    check_composition(
        "font-weight",
        "200",
        (Some("600"), ADD),
        (Some("500"), REPLACE),
        &[(0.0, "800"), (0.5, "650"), (1.0, "500"), (1.5, "350")],
    );
}

/// css/css-fonts/animations/font-stretch-interpolation.html (вычисленная форма — процент).
#[test]
fn font_stretch() {
    check(
        "font-stretch",
        "100%",
        "200%",
        &[
            (-2.0, "0%"),
            (-0.25, "75%"),
            (0.0, "100%"),
            (0.3, "130%"),
            (0.6, "160%"),
            (1.0, "200%"),
            (1.5, "250%"),
        ],
    );
    check(
        "font-stretch",
        "50%",
        "75%",
        &[(0.0, "50%"), (0.5, "62.5%"), (1.0, "75%")],
    );
    check(
        "font-stretch",
        "75%",
        "125%",
        &[(0.25, "87.5%"), (0.5, "100%")],
    );
}

/// css/css-fonts/animations/font-style-interpolation.html.
#[test]
fn font_style() {
    check(
        "font-style",
        "normal",
        "oblique 10deg",
        &[
            (-2.0, "oblique -20deg"),
            (-0.25, "oblique -2.5deg"),
            (0.0, "normal"),
            (0.3, "oblique 3deg"),
            (0.6, "oblique 6deg"),
            (1.0, "oblique 10deg"),
            (1.5, "oblique 15deg"),
        ],
    );
    check(
        "font-style",
        "oblique 5deg",
        "oblique 15deg",
        &[
            (-2.0, "oblique -15deg"),
            (-0.25, "oblique 2.5deg"),
            (0.3, "oblique 8deg"),
            (1.5, "oblique 20deg"),
        ],
    );
    check(
        "font-style",
        "oblique 20deg",
        "normal",
        &[
            (-1.0, "oblique 40deg"),
            (0.5, "oblique 10deg"),
            (1.0, "normal"),
            (1.5, "oblique -10deg"),
        ],
    );
    check(
        "font-style",
        "oblique -90deg",
        "oblique 90deg",
        &[
            (-2.0, "oblique -90deg"),
            (0.0, "oblique -90deg"),
            (0.5, "normal"),
            (1.5, "oblique 90deg"),
        ],
    );
    // Курсив сливается только с курсивом (`MaybeMergeSingles`, :218-238).
    check_flip("font-style", "italic", "oblique 10deg");
    check_flip("font-style", "normal", "italic");
}

/// css/css-fonts/animations/font-size-adjust-interpolation.html.
#[test]
fn font_size_adjust() {
    check(
        "font-size-adjust",
        "3",
        "2",
        &[
            (-2.0, "5"),
            (-0.3, "3.3"),
            (0.0, "3"),
            (0.3, "2.7"),
            (0.6, "2.4"),
            (1.0, "2"),
            (1.5, "1.5"),
        ],
    );
    check(
        "font-size-adjust",
        "0",
        "1.2",
        &[
            (-2.0, "0"),
            (-0.3, "0"),
            (0.3, "0.36"),
            (0.6, "0.72"),
            (1.0, "1.2"),
            (1.5, "1.8"),
        ],
    );
    check(
        "font-size-adjust",
        "cap-height 0",
        "cap-height 1.2",
        &[
            (-2.0, "cap-height 0"),
            (0.3, "cap-height 0.36"),
            (1.5, "cap-height 1.8"),
        ],
    );
    check_flip("font-size-adjust", "none", "2");
    check_flip("font-size-adjust", "none", "cap-height 2");
    check_flip("font-size-adjust", "none", "1.2");
    check_flip("font-size-adjust", "cap-height 1", "ch-width 2");
}

/// css/css-fonts/animations/font-variation-settings-{interpolation,composition}.html.
#[test]
fn font_variation_settings() {
    check(
        "font-variation-settings",
        "'test' 20",
        "'test' 30",
        &[
            (-0.5, "\"test\" 15"),
            (0.0, "\"test\" 20"),
            (0.3, "\"test\" 23"),
            (1.5, "\"test\" 35"),
        ],
    );
    check_flip("font-variation-settings", "'test' 20", "normal");
    check_flip("font-variation-settings", "'aaaa' 1", "'bbbb' 2");
    check_composition(
        "font-variation-settings",
        "'test' 50",
        (Some("'test' 100"), ADD),
        (Some("'test' 200"), ADD),
        &[
            (-0.3, "\"test\" 120"),
            (0.0, "\"test\" 150"),
            (0.5, "\"test\" 200"),
            (1.5, "\"test\" 300"),
        ],
    );
    check_composition(
        "font-variation-settings",
        "'test' 50",
        (Some("'test' 100"), ADD),
        (Some("'test' 200"), REPLACE),
        &[
            (-0.3, "\"test\" 135"),
            (0.0, "\"test\" 150"),
            (0.5, "\"test\" 175"),
            (1.5, "\"test\" 225"),
        ],
    );
    check_composition(
        "font-variation-settings",
        "'test' 100",
        (Some("normal"), ADD),
        (Some("'test' 200"), REPLACE),
        &[(-0.3, "normal"), (0.0, "normal"), (0.5, "\"test\" 200")],
    );
}

/// css/css-fonts/animations/font-size-interpolation-001.html (вычисленная форма — px):
/// неотрицательность (`kNonNegative`, css_font_size_interpolation_type.cc:142).
#[test]
fn font_size() {
    check(
        "font-size",
        "10px",
        "20px",
        &[
            (-2.0, "0px"),
            (-0.3, "7px"),
            (0.0, "10px"),
            (0.3, "13px"),
            (0.6, "16px"),
            (1.5, "25px"),
        ],
    );
}

/// css/css-color/animation/opacity-interpolation.html (зажим [0, 1] — `ClampNumber`,
/// number_property_functions.cc:108-147). `z-index` — по формуле Blink:
/// `RoundHalfTowardsPositiveInfinity` (:131-137).
#[test]
fn numbers() {
    check(
        "opacity",
        "0",
        "1",
        &[
            (0.0, "0"),
            (0.3, "0.3"),
            (0.6, "0.6"),
            (1.0, "1"),
            (1.5, "1"),
        ],
    );
    check_composition(
        "opacity",
        "0.1",
        (None, ADD),
        (Some("0.2"), REPLACE),
        &[
            (-0.3, "0.07"),
            (0.0, "0.1"),
            (0.3, "0.13"),
            (0.6, "0.16"),
            (1.0, "0.2"),
            (1.5, "0.25"),
        ],
    );
    check(
        "z-index",
        "1",
        "4",
        &[(0.5, "3"), (-1.0, "-2"), (1.0 / 6.0, "2")],
    );
}

/// css/css-position/animations/left-{interpolation,composition}.html: длины `px` и `%`, смешанная
/// пара — `calc()` (`InterpolableLength::CreateLength`), сложение до интерполяции
/// (`PreInterpolationCompositeIfNeeded`).
#[test]
fn lengths() {
    check(
        "left",
        "-10px",
        "10px",
        &[
            (-0.3, "-16px"),
            (0.0, "-10px"),
            (0.5, "0px"),
            (1.0, "10px"),
            (1.5, "20px"),
        ],
    );
    check_composition(
        "left",
        "10px",
        (None, ADD),
        (Some("20px"), REPLACE),
        &[
            (-0.3, "7px"),
            (0.0, "10px"),
            (0.5, "15px"),
            (1.0, "20px"),
            (1.5, "25px"),
        ],
    );
    check_composition(
        "left",
        "50px",
        (Some("100px"), ADD),
        (Some("200px"), ADD),
        &[
            (-0.3, "120px"),
            (0.0, "150px"),
            (0.5, "200px"),
            (1.0, "250px"),
            (1.5, "300px"),
        ],
    );
    check_composition(
        "left",
        "100px",
        (Some("10px"), ADD),
        (Some("2px"), ADD),
        &[
            (-0.5, "114px"),
            (0.0, "110px"),
            (0.5, "106px"),
            (1.0, "102px"),
            (1.5, "98px"),
        ],
    );
    check_composition(
        "left",
        "10%",
        (Some("100px"), ADD),
        (Some("20%"), ADD),
        &[
            (-0.3, "calc(130px + 4%)"),
            (0.0, "calc(100px + 10%)"),
            (0.5, "calc(50px + 20%)"),
            (1.0, "30%"),
            (1.5, "calc(-50px + 40%)"),
        ],
    );
    check_composition(
        "left",
        "10%",
        (Some("100px"), ADD),
        (Some("-10%"), ADD),
        &[
            (-0.3, "calc(130px + 13%)"),
            (0.0, "calc(100px + 10%)"),
            (0.5, "calc(50px + 5%)"),
            (1.0, "0%"),
            (1.5, "calc(-50px - 5%)"),
        ],
    );
    check_composition(
        "left",
        "50px",
        (Some("100px"), ADD),
        (Some("200px"), REPLACE),
        &[
            (-0.3, "135px"),
            (0.0, "150px"),
            (0.5, "175px"),
            (1.0, "200px"),
            (1.5, "225px"),
        ],
    );
    check_composition(
        "left",
        "100px",
        (Some("100px"), ADD),
        (Some("auto"), ADD),
        &[
            (-0.3, "200px"),
            (0.0, "200px"),
            (0.5, "auto"),
            (1.0, "auto"),
            (1.5, "auto"),
        ],
    );
    check_flip("width", "auto", "10px");
}

/// Зажим — один раз, после композиции над типизированным значением (`ApplyStack`,
/// invalidatable_interpolation.cc:334-401): `kNonNegative` у `width`, [1, 1000] у `font-weight`.
#[test]
fn clamp_after_composite() {
    check_composition(
        "width",
        "10px",
        (Some("0px"), ADD),
        (Some("10px"), ADD),
        &[(-1.0, "0px"), (-2.0, "0px"), (0.5, "15px")],
    );
    // 600 + 600 не зажимается до 1000 до смешивания: на 0.5 — 600 + 350 = 950.
    check_composition(
        "font-weight",
        "600",
        (Some("600"), ADD),
        (Some("100"), ADD),
        &[(0.0, "1000"), (0.5, "950"), (1.0, "700")],
    );
    // add → replace: доля нижележащего смешивается (1 → 0).
    check_composition(
        "font-weight",
        "100",
        (Some("100"), ADD),
        (Some("300"), REPLACE),
        &[(0.0, "200"), (0.5, "250"), (1.0, "300")],
    );
    // `calc()` смешанной пары несёт диапазон `kNonNegative` (interpolable_length.cc:487-491).
    let width = PropertyId::Width;
    let (a, b) = (value("width", "10px"), value("width", "100%"));
    let v = animate(
        width,
        &a,
        &decl(width, Some(&a), Some(&b), (REPLACE, REPLACE), 0.5),
    );
    let Value::Math(m) = v else { panic!("{v:?}") };
    assert_eq!(m.range(), untra_css::ValueRange::NonNegative);
}

/// Ключевые слова длин в px (`GetPixelsForKeyword`, length_property_functions.cc:93-129).
#[test]
fn length_keywords() {
    let p = PropertyId::LetterSpacing;
    let (a, b) = (
        Value::Ident(ValueId::Normal),
        value("letter-spacing", "10px"),
    );
    assert!(interpolable(p, &a, &b));
    assert_eq!(replace(p, &a, &b, 0.5).css_text(), "5px");
    let p = PropertyId::BorderTopWidth;
    let (a, b) = (Value::Ident(ValueId::Thin), Value::Ident(ValueId::Thick));
    assert_eq!(replace(p, &a, &b, 0.5).css_text(), "3px");
}

/// css/css-color/animation/color-{interpolation,composition}.html: sRGB с умножением на альфу
/// (`InterpolableColor`). Именованные цвета — в вычисленной форме `rgb()`.
#[test]
fn colors() {
    check(
        "color",
        "rgb(0, 0, 0)",
        "rgb(255, 165, 0)",
        &[
            (-0.3, "rgb(0, 0, 0)"),
            (0.0, "rgb(0, 0, 0)"),
            (0.3, "rgb(77, 50, 0)"),
            (0.6, "rgb(153, 99, 0)"),
            (1.0, "rgb(255, 165, 0)"),
            (1.5, "rgb(255, 248, 0)"),
        ],
    );
    check_composition(
        "color",
        "rgb(255, 255, 0)",
        (None, ADD),
        (Some("rgb(0, 128, 0)"), REPLACE),
        &[
            (-0.3, "rgb(255, 255, 0)"),
            (0.0, "rgb(255, 255, 0)"),
            (0.3, "rgb(179, 217, 0)"),
            (0.6, "rgb(102, 179, 0)"),
            (1.0, "rgb(0, 128, 0)"),
            (1.5, "rgb(0, 65, 0)"),
        ],
    );
    check_composition(
        "color",
        "rgb(50, 50, 50)",
        (Some("rgb(10, 10, 10)"), ADD),
        (Some("rgb(30, 30, 30)"), REPLACE),
        &[
            (0.0, "rgb(60, 60, 60)"),
            (0.2, "rgb(54, 54, 54)"),
            (1.0, "rgb(30, 30, 30)"),
            (1.2, "rgb(24, 24, 24)"),
            (1.5, "rgb(15, 15, 15)"),
        ],
    );
    check_composition(
        "color",
        "rgb(60, 60, 60)",
        (Some("rgb(0, 0, 0)"), ADD),
        (Some("rgb(50, 50, 50)"), REPLACE),
        &[
            (0.0, "rgb(60, 60, 60)"),
            (0.5, "rgb(55, 55, 55)"),
            (1.0, "rgb(50, 50, 50)"),
            (1.2, "rgb(48, 48, 48)"),
            (1.5, "rgb(45, 45, 45)"),
        ],
    );
}

/// Доли вне [0, 1]: зажим чисел — при применении (`ClampNumber`), у пары «0px → %» процент есть и
/// при нулевом вкладе (`HasPercentage`, interpolable_length.cc:267-289), канал при нулевой альфе
/// начала приходит от конца (умножение на альфу, interpolable_color.cc).
#[test]
fn clamps_and_premultiplied_pairs() {
    check("flex-grow", "1", "2", &[(-2.0, "0"), (1.5, "2.5")]);
    check("left", "0px", "100%", &[(0.0, "0%"), (0.5, "50%")]);
    check(
        "background-color",
        "rgba(0, 0, 255, 0)",
        "rgb(255, 0, 0)",
        &[(0.5, "rgba(255, 0, 0, 0.5)")],
    );
}

/// Альфа 0.5 при разборе — байт 128 (`kTenthAlphaValues`, css_parser_fast_paths.cc:820): на доле
/// −1 остаётся 1/255, на доле −2 зажимается в 0, и каналы на неё не делятся
/// (interpolable_color.cc:292-295). Равная альфа при композиции не складывается (:351-353).
/// Значения сняты с Chrome 157.0.8103.78 (Linux), `animate()` с `linear(p, p)`.
#[test]
fn color_zero_and_equal_alpha() {
    check(
        "background-color",
        "rgba(255, 0, 0, 0.5)",
        "rgb(0, 0, 255)",
        &[
            (-1.0, "rgba(255, 0, 0, 0.004)"),
            (-2.0, "rgba(255, 0, 0, 0)"),
        ],
    );
    check_composition(
        "background-color",
        "rgba(100, 0, 0, 0.5)",
        (Some("rgba(0, 100, 0, 0.5)"), ADD),
        (Some("rgba(0, 100, 0, 0.5)"), ADD),
        &[(0.5, "rgba(100, 100, 0, 0.5)")],
    );
}

/// `InterpolableLength::CreateLength` (interpolable_length.cc:440-497): пиксели — в границах
/// `kMinValueForCssLength`/`kMaxValueForCssLength` (css_primitive_value.cc:51-54) с точностью
/// `float`, NaN — 0.
#[test]
fn length_css_range() {
    let px = |n: f64| Value::Numeric(n, Unit::Length("px"));
    let max = f64::from(33_554_429.0_f64 as f32);
    let id = PropertyId::Left;
    let at = |to: f64, f: f64| replace(id, &px(0.0), &px(to), f);
    assert_eq!(at(3e7, 2.0), px(max));
    assert_eq!(at(3e7, -2.0), px(-33_554_430.0));
    assert_eq!(at(f64::INFINITY, 0.0), px(0.0));
}

/// Бесконечная доля и NaN у длин: `Blend` = `from + (to - from) * p` (platform/geometry/blend.h:30,
/// interpolable_length.cc:649-658), затем `CreateLength`: NaN — 0 (`ClampLength`), ±∞ — граница
/// длины CSS. Равные концы — `0 * ∞`, то есть NaN, а не само значение.
#[test]
fn non_finite_fraction_lengths() {
    let px = |n: f64| Value::Numeric(n, Unit::Length("px"));
    let max = f64::from(33_554_429.0_f64 as f32);
    let left = |a: f64, b: f64, f: f64| replace(PropertyId::Left, &px(a), &px(b), f);
    let (inf, nan) = (f64::INFINITY, f64::NAN);
    assert_eq!(left(-10.0, 10.0, inf), px(max));
    assert_eq!(left(-10.0, 10.0, -inf), px(-33_554_430.0));
    assert_eq!(left(10.0, 20.0, inf), px(max));
    assert_eq!(left(10.0, 20.0, -inf), px(-33_554_430.0));
    assert_eq!(left(10.0, 20.0, nan), px(0.0));
    assert_eq!(left(10.0, 10.0, inf), px(0.0));
    assert_eq!(left(10.0, 10.0, nan), px(0.0));
    // `font-size` — `InterpolableLength`, ширины линий — список из них.
    for p in ["font-size", "column-rule-width"] {
        check(p, "10px", "10px", &[(inf, "0px"), (nan, "0px")]);
    }
}

/// То же у чисел и цветов: `InterpolableNumber::Interpolate` (interpolable_value.cc:105-115) —
/// равные концы дают само значение, иначе `from * (1 - p) + to * p`.
#[test]
fn non_finite_fraction_numbers() {
    let (inf, nan) = (f64::INFINITY, f64::NAN);
    check("opacity", "0.5", "0.5", &[(inf, "0.5"), (nan, "0.5")]);
    let color = "rgb(10, 20, 30)";
    check("color", color, color, &[(inf, color), (nan, color)]);
    // −10·(−∞) + 10·∞ = ∞ — граница `int` (`ClampNumber`).
    let int = |n: i32| Value::Numeric(f64::from(n), Unit::Integer);
    let z = |f: f64| replace(PropertyId::ZIndex, &int(-10), &int(10), f);
    assert_eq!(z(inf), int(i32::MAX));
    assert_eq!(z(-inf), int(i32::MIN));
    // 0.5·(−∞) + 1·∞ — NaN. У Blink `ClampTo` от NaN не определён (`DCHECK`, math_extras.h:299);
    // нижняя граница — выбор `clamp`, не перенос.
    check(
        "opacity",
        "0.5",
        "1",
        &[(nan, "0"), (inf, "0"), (-inf, "0")],
    );
}

/// Переключение: −∞ — начало, ∞ и NaN — конец (primitive_interpolation.h:113-147).
#[test]
fn non_finite_fraction_flip() {
    let (a, b) = (value("position", "static"), value("position", "fixed"));
    for (f, v) in [(f64::NAN, &b), (f64::INFINITY, &b), (f64::NEG_INFINITY, &a)] {
        assert_eq!(&replace(PropertyId::Position, &a, &b, f), v, "{f}");
    }
}

/// css/css-gaps/animation/rule-width-interpolation-repeaters.html.
#[test]
fn rule_width_repeaters() {
    let p = "column-rule-width";
    check(
        p,
        "repeat(auto, 20px)",
        "repeat(auto, 30px, 30px)",
        &[
            (-0.3, "repeat(auto, 17px, 17px)"),
            (0.0, "repeat(auto, 20px, 20px)"),
            (0.3, "repeat(auto, 23px, 23px)"),
            (1.5, "repeat(auto, 35px, 35px)"),
        ],
    );
    check(
        p,
        "repeat(1, 20px)",
        "repeat(2, 30px, 30px)",
        &[
            (0.3, "23px, 23px, 23px, 23px"),
            (1.0, "30px, 30px, 30px, 30px"),
        ],
    );
    check(
        p,
        "repeat(2, 20px)",
        "30px",
        &[(0.3, "23px, 23px"), (1.5, "35px, 35px")],
    );
    check(
        p,
        "repeat(2, 20px), repeat(auto, 20px), 20px",
        "30px, 30px, repeat(auto, 30px), 30px",
        &[
            (-0.3, "17px, 17px, repeat(auto, 17px), 17px"),
            (0.6, "26px, 26px, repeat(auto, 26px), 26px"),
        ],
    );
    check_flip(
        p,
        "20px, repeat(auto, 20px)",
        "30px, 30px, repeat(auto, 30px)",
    );
    check_flip(
        p,
        "20px, repeat(auto, 20px)",
        "30px, repeat(auto, 30px), 30px",
    );
}

/// Число повторов не ограничено грамматикой; длина слитой пары — `kRepeatableListMaxLength`
/// (1000). Список, который не сливается, переключается целым, без развёртки.
#[test]
fn rule_width_huge_repeat() {
    let p = "column-rule-width";
    let huge = "repeat(2000000000, 1px)";
    let id = PropertyId::ColumnRuleWidth;
    let got = replace(id, &value(p, huge), &value(p, "3px"), 0.5).css_text();
    assert_eq!(got, ["2px"; 1000].join(", "));
    check_flip(p, huge, "repeat(auto, 1px)");
    check_flip(
        p,
        "repeat(2000000000, 1px), repeat(auto, 1px)",
        "2px, repeat(auto, 2px)",
    );
}

/// css/css-gaps/animation/{row-rule-width-interpolation,rule-width-interpolation-multiple-values-001}
/// .html. Значения разбираются как `column-rule-width` и проверяются под обоими свойствами.
#[test]
fn rule_width_lists() {
    let parse = |t: &str| value("column-rule-width", t);
    for id in [PropertyId::ColumnRuleWidth, PropertyId::RowRuleWidth] {
        let neutral = |under: &str, to: &str, at: f64| {
            let d = decl(id, None, Some(&parse(to)), (ADD, REPLACE), at);
            animate(id, &parse(under), &d).css_text()
        };
        for (under, to, at, expect) in [
            ("10px", "40px", -0.3, "1px"),
            ("10px", "40px", 0.3, "19px"),
            ("10px", "40px", 1.5, "55px"),
            (
                "10px, 10px, 10px",
                "40px, 40px, 40px",
                0.6,
                "28px, 28px, 28px",
            ),
            (
                "10px, 15px, 20px",
                "40px, 40px, 40px",
                -0.3,
                "1px, 7px, 14px",
            ),
            (
                "10px, 15px, 20px",
                "40px, 40px, 40px",
                1.5,
                "55px, 52px, 50px",
            ),
        ] {
            assert_eq!(
                neutral(under, to, at),
                parse(expect).css_text(),
                "{under} at {at}"
            );
        }
        for (from, to, at, expect) in [
            ("medium", "40px", -0.3, "0px"),
            ("medium", "40px", 0.3, "14px"),
            ("medium", "40px", 0.6, "25px"),
            ("90px", "40px", 0.3, "75px"),
            ("thin", "11px", 0.3, "4px"),
            ("thick", "15px", -0.3, "2px"),
        ] {
            let got = replace(id, &parse(from), &parse(to), at).css_text();
            assert_eq!(got, parse(expect).css_text(), "{from} → {to} at {at}");
        }
    }
}
