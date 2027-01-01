//! Разбор `animation-*`/`transition-*`/функций времени, ключей и объявлений кадра против WPT 157
//! (`css/css-animations/parsing`, `css/css-transitions/parsing`, `css/css-easing`). Из файлов
//! `refs/wpt-157` читаются вызовы `test_valid_value`, `test_invalid_value`, `test_shorthand_value`
//! (в том числе многострочные), `test_valid/invalid_keyframe_selector`, а также
//! `keyframes-allowed-properties.html` и `animation-name-edge-cases.html` (по их `<style>`).
//! Без `refs/wpt-157` тест падает, как `properties.rs` без фикстур.
//!
//! Не проверяется на уровне крейта `css` (нужен DOM или стиль): все `test_computed_value` и
//! `*-computed*.html` (вычисленное значение — крейт `style`), `*-output.html`, `step-jump-*.html`
//! и `*-crash.html` (рендер и таймлайн анимации), `starting-style-parsing.html`
//! (`@starting-style` при вычислении), `animation-name-edge-cases-ref.html` (эталон реftest).
//!
//! Часть подтестов Chrome 157 сам не проходит: для них ожидается точный результат Chrome
//! ([`CHROME`]), для остальных — WPT. Расхождений не допускается.

use untra_css::{Context, DeclarationBlock, PropertyId, Rule, parse_stylesheet};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context { enabled: &off, ua_sheet: false, quirks: false };

/// Литерал JS: строка в кавычках или массив строк.
fn literal(s: &str) -> Option<(Vec<String>, &str)> {
    let s = s.trim_start();
    let b = s.as_bytes();
    match *b.first()? {
        q @ (b'"' | b'\'') => {
            let mut out = String::new();
            let mut i = 1;
            while i < b.len() && b[i] != q {
                if b[i] == b'\\' {
                    i += 1;
                    out.push(match b[i] { b'n' => '\n', c => c as char });
                } else {
                    let ch = s[i..].chars().next()?;
                    out.push(ch);
                    i += ch.len_utf8() - 1;
                }
                i += 1;
            }
            Some((vec![out], &s[i + 1..]))
        }
        b'[' => {
            let mut rest = &s[1..];
            let mut v = Vec::new();
            loop {
                rest = rest.trim_start().trim_start_matches(',').trim_start();
                if let Some(r) = rest.strip_prefix(']') {
                    return Some((v, r));
                }
                let (x, r) = literal(rest)?;
                v.extend(x);
                rest = r;
            }
        }
        _ => None,
    }
}

/// `(строки аргументов, остаток после последнего аргумента)`; `None` — аргумент не литерал.
fn parse_args(s: &str) -> Option<(Vec<Vec<String>>, &str)> {
    let mut rest = s;
    let mut v = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.starts_with(')') || (rest.starts_with('{') && !v.is_empty()) {
            return Some((v, rest));
        }
        let (x, r) = literal(rest)?;
        v.push(x);
        rest = r.trim_start();
        if let Some(r) = rest.strip_prefix(',') {
            rest = r;
        } else if !rest.starts_with(')') {
            return None;
        }
    }
}

/// `{ 'ключ': 'значение', ... }`.
fn object(s: &str) -> Option<Vec<(String, String)>> {
    let mut rest = s.trim_start().strip_prefix('{')?;
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.starts_with('}') {
            return Some(out);
        }
        let (k, r) = literal(rest)?;
        let r = r.trim_start().strip_prefix(':')?;
        let (v, r) = literal(r)?;
        out.push((k.into_iter().next()?, v.into_iter().next()?));
        rest = r.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest);
    }
}

/// Тексты после `name(` у вызовов в начале строки; второе число — вызовы не в начале строки.
fn calls<'a>(text: &'a str, name: &str) -> (Vec<&'a str>, usize) {
    let pat = format!("{name}(");
    let (mut out, mut odd, mut from) = (Vec::new(), 0, 0);
    while let Some(i) = text[from..].find(&pat) {
        let at = from + i;
        from = at + pat.len();
        if text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let line = &text[text[..at].rfind('\n').map_or(0, |n| n + 1)..at];
        if line.trim().starts_with("//") || line.trim_end().ends_with("function") {
            continue;
        }
        if line.trim().is_empty() {
            out.push(&text[from..]);
        } else {
            odd += 1;
        }
    }
    (out, odd)
}

#[derive(Default)]
struct Stats {
    checked: usize,
    skipped: usize,
    bad: Vec<String>,
    /// Использованные записи [`CHROME`].
    chrome: Vec<usize>,
}

/// Не-литеральный вызов или вызов не с начала строки: не проверен.
fn args_or_skip(rest: &str, st: &mut Stats) -> Option<(Vec<Vec<String>>, String)> {
    match parse_args(rest) {
        Some((a, r)) if a.len() >= 2 && !a[0].is_empty() && !a[1].is_empty() => Some((a, r.to_string())),
        _ => {
            st.skipped += 1;
            None
        }
    }
}

fn check_values(f: &str, text: &str, st: &mut Stats) {
    for (name, valid) in [("test_valid_value", true), ("test_invalid_value", false)] {
        let (cs, odd) = calls(text, name);
        st.skipped += odd;
        for c in cs {
            let Some((a, _)) = args_or_skip(c, st) else { continue };
            let (prop, value) = (&a[0][0], &a[1][0]);
            st.checked += 1;
            let Some(id) = PropertyId::from_name(prop) else {
                st.bad.push(format!("{f}: нет свойства {prop}"));
                continue;
            };
            let chrome = if valid { chrome(f, value, st) } else { None };
            let valid = valid && chrome != Some(None);
            let mut block = DeclarationBlock::new();
            let ok = block.set(id, value, false, &CTX);
            if ok != valid {
                st.bad.push(format!("{f}: {prop}: {value}: разбор {ok}, ждали {valid}"));
                continue;
            }
            if valid {
                let want = match chrome {
                    Some(Some(got)) => vec![got.to_string()],
                    _ => a.get(2).cloned().unwrap_or_else(|| vec![value.clone()]),
                };
                let got = block.value(id, &off);
                if !want.contains(&got) {
                    st.bad.push(format!("{f}: {prop}: {value}: получили {got:?}, ждали {want:?}"));
                    continue;
                }
                // `serialization should round-trip`.
                let mut again = DeclarationBlock::new();
                if !again.set(id, &got, false, &CTX) || again.value(id, &off) != got {
                    st.bad.push(format!("{f}: {prop}: {value}: {got:?} не читается обратно"));
                }
            }
        }
    }
}

/// `shorthand-testcommon.js`: каждый longhand читается как ожидается и круговой проход.
fn check_shorthands(f: &str, text: &str, st: &mut Stats) {
    let (cs, odd) = calls(text, "test_shorthand_value");
    st.skipped += odd;
    for c in cs {
        let Some((a, rest)) = args_or_skip(c, st) else { continue };
        let Some(longhands) = object(&rest) else {
            st.skipped += 1;
            continue;
        };
        let (prop, value) = (&a[0][0], &a[1][0]);
        st.checked += 1;
        let Some(id) = PropertyId::from_name(prop) else {
            st.bad.push(format!("{f}: нет свойства {prop}"));
            continue;
        };
        let mut block = DeclarationBlock::new();
        if !block.set(id, value, false, &CTX) {
            st.bad.push(format!("{f}: {prop}: {value}: не разобрано"));
            continue;
        }
        let mut listed = Vec::new();
        for (lh, want) in longhands {
            let Some(lid) = PropertyId::from_name(&lh) else {
                st.bad.push(format!("{f}: {prop}: {value}: нет свойства {lh}"));
                continue;
            };
            listed.push(lid);
            let got = block.value(lid, &off);
            if got != want {
                st.bad.push(format!("{f}: {prop}: {value}: {lh}: получили {got:?}, ждали {want:?}"));
                continue;
            }
            let mut again = DeclarationBlock::new();
            if !again.set(lid, &got, false, &CTX) || again.value(lid, &off) != got {
                st.bad.push(format!("{f}: {prop}: {value}: {lh}: {got:?} не читается обратно"));
            }
        }
        // `should not set unrelated longhands`: после снятия перечисленных longhands пусто.
        for lid in listed {
            block.remove(lid);
        }
        if block.declarations().count() != 0 {
            st.bad.push(format!("{f}: {prop}: {value}: остались посторонние longhands"));
        }
    }
}

/// `keyframe-selectors.html`: `@keyframes --foo { SEL {} }` даёт кадр или нет.
fn check_keyframe_selectors(f: &str, text: &str, st: &mut Stats) {
    for (name, valid) in [("test_valid_keyframe_selector", true), ("test_invalid_keyframe_selector", false)] {
        let (cs, odd) = calls(text, name);
        st.skipped += odd;
        for c in cs {
            let Some((a, _)) = parse_args(c).filter(|(a, _)| !a.is_empty() && !a[0].is_empty()) else {
                st.skipped += 1;
                continue;
            };
            let sel = &a[0][0];
            st.checked += 1;
            let valid = valid && chrome(f, sel, st).is_none();
            let sheet = parse_stylesheet(&format!("@keyframes --foo {{ {sel} {{}} }}"), &CTX);
            let got = match sheet.rules.first() {
                Some(Rule::Unparsed(u)) => u.keyframes().is_some_and(|k| !k.keyframes().is_empty()),
                _ => false,
            };
            if got != valid {
                st.bad.push(format!("{f}: {sel}: кадр {got}, ждали {valid}"));
            }
        }
    }
}

fn style_of(text: &str, open: &str) -> String {
    let from = text.find(open).map_or(0, |i| i + open.len());
    let from = text[from..].find('>').map_or(from, |i| from + i + 1);
    let to = text[from..].find("</style>").map_or(text.len(), |i| from + i);
    text[from..to].to_string()
}

/// `keyframes-allowed-properties.html`: в кадре остаются `margin-top` и `animation-timing-function`
/// (`style.length == 2`, значения `10px` и `ease`), прочие `animation-*` отбрасываются.
fn check_allowed_properties(f: &str, text: &str, st: &mut Stats) {
    st.checked += 1;
    let sheet = parse_stylesheet(&style_of(text, "<style id=sheet"), &CTX);
    let Some(Rule::Unparsed(u)) = sheet.rules.first() else {
        st.bad.push(format!("{f}: правило не разобрано"));
        return;
    };
    let Some(frame) = u.keyframes().and_then(|k| k.keyframes().first()) else {
        st.bad.push(format!("{f}: нет кадра"));
        return;
    };
    let d = frame.declarations();
    let id = |n| PropertyId::from_name(n).unwrap();
    let (n, mt, tf) = (
        d.declarations().count(),
        d.value(id("margin-top"), &off),
        d.value(id("animation-timing-function"), &off),
    );
    if (n, mt.as_str(), tf.as_str()) != (2, "10px", "ease") {
        st.bad.push(format!("{f}: объявлений {n}, margin-top {mt:?}, animation-timing-function {tf:?}"));
    }
}

/// `animation-name-edge-cases.html`: правило с зелёным кадром принимается (строка, в том числе
/// CSS-wide слово), с красным (`""`, идентификатор `default`) отбрасывается.
fn check_name_edge_cases(f: &str, text: &str, st: &mut Stats) {
    let css = style_of(text, "<style");
    let css = css.split(".test").next().unwrap_or("");
    let green = css.matches("background: green").count();
    let sheet = parse_stylesheet(css, &CTX);
    let kept: Vec<_> = sheet
        .rules
        .iter()
        .filter_map(|r| match r {
            Rule::Unparsed(u) => u.keyframes(),
            _ => None,
        })
        .collect();
    st.checked += 1;
    let all_green = kept.iter().all(|k| k.css_text(&off).contains("green"));
    if kept.len() != green || !all_green {
        st.bad.push(format!("{f}: принято правил {}, ждали {green} (зелёных), все зелёные: {all_green}", kept.len()));
    }
}

const ROOT: &str = "/Volumes/Untra/refs/wpt-157/css";

/// Подтесты, которые Chrome 157 сам не проходит: (файл, значение, что он вернул; `None` — не
/// разобрал). Эталон — Chrome, а не WPT: наш результат обязан совпасть с его результатом. Выписано
/// из `refs/wpt-results/chrome-157/report.json.gz` (сообщения подтестов).
#[rustfmt::skip]
const CHROME: &[(&str, &str, Option<&str>)] = &[
    ("linear-timing-functions-syntax.html", "linear(0, 1)", Some("linear(0 0%, 1 100%)")),
    ("linear-timing-functions-syntax.html", "linear(-10, -5, 0, 5, 10)", Some("linear(-10 0%, -5 25%, 0 50%, 5 75%, 10 100%)")),
    ("linear-timing-functions-syntax.html", "linear(-10 -10%, -5 -5%, 0, 5, 10)", Some("linear(-10 -10%, -5 -5%, 0 30%, 5 65%, 10 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0 calc(0%), 0 calc(100%))", Some("linear(0 0%, 0 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0 calc(50% - 50%), 0 calc(50% + 50%))", Some("linear(0 0%, 0 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0 calc(50%), 0 100%)", Some("linear(0 50%, 0 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0 0% 50%, 1 50% 100%)", Some("linear(0 0%, 0 50%, 1 50%, 1 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0, 0.5 25% 75%, 1 100% 100%)", Some("linear(0 0%, 0.5 25%, 0.5 75%, 1 100%, 1 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0, 1.3, 1, 0.92, 1, 0.99, 1, 0.998, 1 100% 100%)", Some("linear(0 0%, 1.3 12.5%, 1 25%, 0.92 37.5%, 1 50%, 0.99 62.5%, 1 75%, 0.998 87.5%, 1 100%, 1 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0, 0 40%, 1, 0.5, 1)", Some("linear(0 0%, 0 40%, 1 60%, 0.5 80%, 1 100%)")),
    ("linear-timing-functions-syntax.html", "linear(0, 1.3, 1, 0.92, 1, 0.99, 1, 1.004, 0.998, 1 100% 100%)", Some("linear(0 0%, 1.3 11.1111%, 1 22.2222%, 0.92 33.3333%, 1 44.4444%, 0.99 55.5556%, 1 66.6667%, 1.004 77.7778%, 0.998 88.8889%, 1 100%, 1 100%)")),
    ("step-timing-functions-syntax.html", "step-start", Some("step-start")),
    ("step-timing-functions-syntax.html", "step-end", Some("step-end")),
    ("timing-functions-syntax-valid.html", "cubic-bezier(calc(-2), calc(0.7 / 2), calc(1.5), calc(0))", None),
    ("timing-functions-syntax-valid.html", "cubic-bezier(0, sibling-index(), 1, sign(2em - 20px))", None),
    ("timing-functions-syntax-valid.html", "steps(calc(1), jump-none)", None),
    ("transition-timing-function-valid.html", "step-start", Some("step-start")),
    ("transition-timing-function-valid.html", "step-end", Some("step-end")),
    ("animation-range-shorthand.html", "entry calc(10% - 10%) entry calc(50% + 50%)", Some("entry")),
    ("keyframe-selectors.html", "calc(10%)", None),
    ("keyframe-selectors.html", "calc(10% * sibling-index())", None),
    ("keyframe-selectors.html", "calc(10% * sign(1em - 1px))", None),
    ("keyframe-selectors.html", "entry calc(10%)", None),
    ("keyframe-selectors.html", "exit calc(60%)", None),
];

/// Результат Chrome для подтеста, который он не проходит.
fn chrome(f: &str, value: &str, st: &mut Stats) -> Option<Option<&'static str>> {
    let i = CHROME.iter().position(|(cf, cv, _)| *cf == f && *cv == value)?;
    st.chrome.push(i);
    Some(CHROME[i].2)
}

#[test]
fn wpt_animation_transition_easing_parsing() {
    let mut used = std::collections::BTreeSet::new();
    let (mut checked, mut skipped, mut over) = (0, 0, Vec::new());
    for dir in ["css-animations/parsing", "css-transitions/parsing", "css-easing"] {
        let path = format!("{ROOT}/{dir}");
        let rd = std::fs::read_dir(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut names: Vec<String> =
            rd.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.ends_with(".html")).collect();
        names.sort();
        let dir_before = checked;
        for f in names {
            let text = std::fs::read_to_string(format!("{path}/{f}")).unwrap_or_else(|e| panic!("{path}/{f}: {e}"));
            let mut st = Stats::default();
            check_values(&f, &text, &mut st);
            check_shorthands(&f, &text, &mut st);
            match f.as_str() {
                "keyframe-selectors.html" => check_keyframe_selectors(&f, &text, &mut st),
                "keyframes-allowed-properties.html" => check_allowed_properties(&f, &text, &mut st),
                "animation-name-edge-cases.html" => check_name_edge_cases(&f, &text, &mut st),
                _ => {}
            }
            checked += st.checked;
            skipped += st.skipped;
            if !st.bad.is_empty() {
                eprintln!("{dir}/{f}: {} расхождений", st.bad.len());
                for b in &st.bad {
                    eprintln!("  {b}");
                }
                over.push(format!("{dir}/{f}: {} расхождений", st.bad.len()));
            }
            used.extend(st.chrome);
        }
        assert!(checked > dir_before, "{dir}: ни одной проверки");
    }
    eprintln!("WPT: проверок {checked}, пропущено вызовов с нелитеральными аргументами {skipped}");
    assert_eq!((checked, skipped), (476, 3));
    let unused: Vec<_> = (0..CHROME.len()).filter(|i| !used.contains(i)).map(|i| &CHROME[i]).collect();
    assert!(unused.is_empty(), "записи Chrome без подтеста: {unused:#?}");
    assert!(over.is_empty(), "{over:#?}");
}

/// Значение `animation-timing-function` после разбора; `None` — отвергнуто.
fn timing(value: &str) -> Option<String> {
    let mut b = DeclarationBlock::new();
    let id = PropertyId::from_name("animation-timing-function").unwrap();
    b.set(id, value, false, &CTX).then(|| b.value(id, &off))
}

#[test]
fn steps_count_expression_is_kept() {
    assert_eq!(timing("steps(calc(-10), start)").as_deref(), Some("steps(calc(-10), start)"));
    assert_eq!(timing("steps(calc(5 / 2), start)").as_deref(), Some("steps(calc(2.5), start)"));
    assert_eq!(timing("steps(calc(0), end)").as_deref(), Some("steps(calc(0))"));
    assert!(timing("steps(calc(2 + sign(100em - 1px)))").is_some());
    assert_eq!(timing("steps(sibling-index(), jump-none)").as_deref(), Some("steps(sibling-index(), jump-none)"));
    assert_eq!(timing("steps(3, jump-none)").as_deref(), Some("steps(3, jump-none)"));
}

#[test]
fn steps_count_bounds() {
    for bad in ["steps(0)", "steps(-1)", "steps(1, jump-none)", "steps(calc(1), jump-none)", "steps(calc(-3), jump-none)"] {
        assert!(timing(bad).is_none(), "{bad}");
    }
}

#[test]
fn range_percent_math_equal_to_default_is_dropped() {
    let mut b = DeclarationBlock::new();
    assert!(b.set(PropertyId::from_name("animation-range").unwrap(), "entry calc(10% - 10%) entry calc(50% + 50%)", false, &CTX));
    assert_eq!(b.value(PropertyId::from_name("animation-range").unwrap(), &off), "entry");
    assert!(b.set(PropertyId::from_name("animation-range").unwrap(), "entry calc(10% + 5%) entry calc(50% + 40%)", false, &CTX));
    assert_eq!(
        b.value(PropertyId::from_name("animation-range").unwrap(), &off),
        "entry calc(15%) entry calc(90%)"
    );
}

#[test]
fn tree_counting_only_in_steps() {
    let set = |prop: &str, v: &str| {
        let mut b = DeclarationBlock::new();
        b.set(PropertyId::from_name(prop).unwrap(), v, false, &CTX)
    };
    for (prop, v) in [
        ("width", "calc(sibling-index() * 10px)"),
        ("z-index", "calc(sibling-index())"),
        ("opacity", "calc(sibling-count() / 10)"),
        ("transition-delay", "calc(sibling-index() * 1s)"),
    ] {
        assert!(!set(prop, v), "{prop}: {v}");
    }
    let mut b = DeclarationBlock::new();
    let w = PropertyId::from_name("width").unwrap();
    assert!(b.set(w, "100px", false, &CTX));
    assert!(!b.set(w, "calc(sibling-index() * 10px)", false, &CTX));
    assert_eq!(b.value(w, &off), "100px");
    let sheet = parse_stylesheet("@supports (width: calc(sibling-index() * 1px)) { a { color: red } }", &CTX);
    let Rule::Supports(r) = &sheet.rules[0] else { panic!() };
    assert!(!r.supported);
    assert_eq!(
        timing("steps(calc(sibling-index() + 1), jump-none)").as_deref(),
        Some("steps(calc(1 + sibling-index()), jump-none)")
    );
}
