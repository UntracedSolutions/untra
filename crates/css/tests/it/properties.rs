//! Таблица свойств против выхода генератора Blink (`tests/fixtures/blink_*.txt`, см. SPEC.md)
//! и правил видимости `css_properties.cc.tmpl`.

use untra_css::{
    Exposure, Initial, NameMatch, PropertyId, computable, computable_candidates, named_properties,
};

fn fixture(name: &str) -> Vec<Vec<String>> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| l.split(' ').map(str::to_owned).collect())
        .collect()
}

fn flag(s: &str) -> Option<&str> {
    (s != "-").then_some(s)
}

fn id(name: &str) -> PropertyId {
    PropertyId::from_name(name).unwrap_or_else(|| panic!("нет свойства {name}"))
}

const NONE: &dyn Fn(&str) -> bool = &|_| false;
const ALL: &dyn Fn(&str) -> bool = &|_| true;

#[test]
fn order_kinds_js_names_and_flags_match_blink() {
    let rows = fixture("blink_properties.txt");
    assert_eq!(rows.len(), PropertyId::COUNT);
    assert_eq!(PropertyId::all().len(), PropertyId::COUNT);
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r[0].parse::<usize>().unwrap(), i);
        let p = PropertyId::from_index(i).unwrap();
        assert_eq!(p.index(), i);
        assert_eq!(p.source_name(), r[2], "индекс {i}");
        assert_eq!(p.js_name(), r[3], "{}", r[2]);
        assert_eq!(p.runtime_flag(), flag(&r[4]), "{}", r[2]);
        match r[1].as_str() {
            "A" => assert!(p.is_alias() && i >= PropertyId::FIRST_ALIAS, "{}", r[2]),
            "S" => assert!(
                !p.is_alias() && p.is_shorthand() && !p.longhands().is_empty(),
                "{}",
                r[2]
            ),
            "L" => assert!(
                !p.is_alias() && !p.is_shorthand() && p.longhands().is_empty(),
                "{}",
                r[2]
            ),
            k => panic!("вид {k}"),
        }
    }
    let count = |k: &str| rows.iter().filter(|r| r[1] == k).count();
    let ours = |f: fn(&PropertyId) -> bool| PropertyId::all().filter(f).count();
    assert_eq!(ours(|p| !p.is_alias() && !p.is_shorthand()), count("L"));
    assert_eq!(ours(|p| !p.is_alias() && p.is_shorthand()), count("S"));
    assert_eq!(ours(|p| p.is_alias()), count("A"));
    assert_eq!(PropertyId::FIRST_ALIAS, count("L") + count("S"));
}

#[test]
fn computable_list_matches_blink() {
    let rows = fixture("blink_computable.txt");
    let ours = computable_candidates();
    assert_eq!(ours.len(), rows.len());
    for (p, r) in ours.iter().zip(&rows) {
        assert_eq!(p.source_name(), r[0]);
        assert_eq!(p.name(), r[1]);
        assert_eq!(p.runtime_flag(), flag(&r[2]), "{}", r[0]);
    }
    // Без признаков — подсписок без `runtime_flag` в том же порядке.
    let plain: Vec<&str> = rows
        .iter()
        .filter(|r| r[2] == "-")
        .map(|r| r[1].as_str())
        .collect();
    let got: Vec<&str> = computable(NONE).into_iter().map(PropertyId::name).collect();
    assert_eq!(got, plain);
}

#[test]
fn computable_order_head_and_tail_as_in_chrome() {
    let names: Vec<&str> = computable(NONE).into_iter().map(PropertyId::name).collect();
    assert_eq!(
        names[..5],
        [
            "accent-color",
            "align-content",
            "align-items",
            "align-self",
            "alignment-baseline"
        ]
    );
    assert_eq!(
        names[names.len() - 3..],
        [
            "-webkit-user-drag",
            "-webkit-user-modify",
            "-webkit-writing-mode"
        ]
    );
    // Сначала без префикса, затем с `-`, внутри — по имени.
    let split = names.iter().position(|n| n.starts_with('-')).unwrap();
    assert!(names[..split].iter().all(|n| !n.starts_with('-')));
    assert!(names[split..].iter().all(|n| n.starts_with('-')));
    assert!(names[..split].is_sorted() && names[split..].is_sorted());
    for p in computable(ALL) {
        assert!(!p.is_internal() && !p.is_alias(), "{}", p.source_name());
    }
}

#[test]
fn aliases_resolve_to_targets() {
    let a = id("-webkit-align-content");
    assert!(a.is_alias());
    assert_eq!(a.resolve(), id("align-content"));
    assert_eq!(
        (a.name(), a.js_name()),
        ("-webkit-align-content", "webkitAlignContent")
    );
    let w = id("word-wrap");
    assert_eq!(w.resolve(), id("overflow-wrap"));
    assert_eq!(w.js_name(), "wordWrap");
    // Алиас shorthand — копия цели.
    let f = id("-webkit-flex");
    assert!(f.is_shorthand() && f.resolve() == id("flex"));
    assert_eq!(f.longhands(), id("flex").longhands());
    // Алиасы не входят в `getComputedStyle`, но перечисляются в CSSStyleDeclaration.
    assert!(!computable(ALL).contains(&a));
    assert!(named_properties(NONE).contains(&"webkitAlignContent"));
    for p in PropertyId::all().filter(|p| p.is_alias()) {
        let t = p.resolve();
        assert!(!t.is_alias());
        assert_eq!(p.runtime_flag(), t.runtime_flag(), "{}", p.source_name());
        assert_eq!(p.inherited(), t.inherited(), "{}", p.source_name());
    }
}

#[test]
fn shorthand_longhands_in_json5_order() {
    let m: Vec<&str> = id("margin").longhands().iter().map(|p| p.name()).collect();
    assert_eq!(
        m,
        ["margin-top", "margin-right", "margin-bottom", "margin-left"]
    );
    assert!(id("margin-top").longhands().is_empty() && id("margin-top").is_longhand());
}

#[test]
fn name_lookup_case_and_custom_properties() {
    let c = id("color");
    assert_eq!(
        PropertyId::parse_name("CoLoR", NONE, false),
        Some(NameMatch::Property(c))
    );
    assert_eq!(
        PropertyId::parse_name("--x", NONE, false),
        Some(NameMatch::Variable)
    );
    assert_eq!(PropertyId::parse_name("--", NONE, false), None);
    assert_eq!(PropertyId::parse_name("", NONE, false), None);
    assert_eq!(PropertyId::parse_name("colo\u{0280}", NONE, false), None);
    assert_eq!(
        PropertyId::parse_name("-WEBKIT-FLEX", NONE, false),
        Some(NameMatch::Property(id("-webkit-flex")))
    );
}

#[test]
fn internal_properties_only_for_ua_sheets() {
    let v = id("-internal-visited-color");
    assert_eq!(v.exposure(ALL), Exposure::Ua);
    assert_eq!(
        PropertyId::parse_name("-internal-visited-color", ALL, false),
        None
    );
    assert_eq!(
        PropertyId::parse_name("-internal-visited-color", ALL, true),
        Some(NameMatch::Property(v))
    );
    assert!(!computable(ALL).contains(&v));
    assert!(!named_properties(ALL).contains(&"internalVisitedColor"));
    // `-internal-visited-*` — в начале порядка своего приоритета.
    assert!(v < id("align-content"));
}

#[test]
fn runtime_flag_and_alternatives() {
    let only = |f: &'static str| move |n: &str| n == f;
    let lc = id("line-clamp");
    let wlc = id("-webkit-line-clamp");
    let flag = lc.runtime_flag().expect("line-clamp за признаком");
    assert_eq!(lc.exposure(NONE), Exposure::None);
    assert_eq!(lc.exposure(&only(flag)), Exposure::Web);
    assert_eq!(PropertyId::parse_name("line-clamp", NONE, false), None);
    assert_eq!(
        PropertyId::parse_name("-webkit-line-clamp", NONE, false),
        Some(NameMatch::Property(wlc))
    );
    // Альтернатива вытесняет основное свойство под тем же именем.
    let alt = wlc.alternative().expect("альтернатива -webkit-line-clamp");
    assert_eq!(alt.alternative_of(), Some(wlc));
    assert_eq!(
        (alt.name(), alt.js_name()),
        ("-webkit-line-clamp", "webkitLineClamp")
    );
    let alt_flag = alt.runtime_flag().unwrap();
    assert_eq!(wlc.exposure(&only(alt_flag)), Exposure::None);
    assert_eq!(
        PropertyId::parse_name("-webkit-line-clamp", &only(alt_flag), false),
        Some(NameMatch::Property(alt))
    );
    assert_eq!(PropertyId::from_name(alt.source_name()), None);
    for enabled in [NONE, ALL] {
        let names = named_properties(enabled);
        assert!(names.is_sorted());
        assert_eq!(names.iter().filter(|n| **n == "webkitLineClamp").count(), 1);
        let comp: Vec<&str> = computable(enabled)
            .into_iter()
            .map(PropertyId::name)
            .collect();
        let mut dedup = comp.clone();
        dedup.dedup();
        assert_eq!(dedup.len(), comp.len());
    }
}

#[test]
fn initial_value_stubs() {
    assert_eq!(id("direction").initial(), Some(Initial::Keyword("ltr")));
    assert_eq!(
        id("color").initial(),
        Some(Initial::Expr("StyleColor(Color::kBlack)"))
    );
    assert!(id("color").inherited() && !id("margin-top").inherited());
}
