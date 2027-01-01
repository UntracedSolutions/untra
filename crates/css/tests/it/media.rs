//! Медиа-запросы: разбор и `MediaList.mediaText` — по `media_query_parser.cc`,
//! `media_query_exp.cc` и сериализации `MediaQuery::CssText` Blink 157; вычисление — по
//! `media_query_evaluator.cc`.

use untra_css::{
    ColorGamut, ColorScheme, Condition, ContainerQuerySet, Context, Contrast, DevicePosture, DisplayMode, FontSizes, HoverType,
    Hovers, MediaEnv, MediaList, NavigationControls, PointerType, Pointers, Scripting, Size,
    Update, WindowShowState,
};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

fn text(src: &str) -> String {
    MediaList::parse(src, &CTX).media_text()
}

fn same(src: &str) {
    assert_eq!(text(src), src, "{src}");
}

fn env() -> MediaEnv {
    let vp = Size {
        width: 1280.0,
        height: 720.0,
    };
    MediaEnv {
        media_type: "screen".into(),
        strict_mode: true,
        viewport: vp,
        small_viewport: vp,
        large_viewport: vp,
        dynamic_viewport: vp,
        vertical_writing: false,
        font: FontSizes {
            em: 16.0,
            rem: 16.0,
            ex: 8.0,
            rex: 8.0,
            ch: 8.0,
            rch: 8.0,
            ic: 16.0,
            ric: 16.0,
            cap: 11.0,
            rcap: 11.0,
            lh: 18.0,
            rlh: 18.0,
        },
        device_width: 1920,
        device_height: 1080,
        device_pixel_ratio: 2.0,
        color_bits_per_component: 8,
        monochrome_bits_per_component: 0,
        color_gamut: ColorGamut::Srgb,
        device_supports_hdr: false,
        three_d_enabled: true,
        primary_pointer: PointerType::Fine,
        available_pointers: Pointers {
            none: false,
            coarse: false,
            fine: true,
        },
        primary_hover: HoverType::Hover,
        available_hovers: Hovers {
            none: false,
            hover: true,
        },
        display_mode: DisplayMode::Browser,
        window_show_state: WindowShowState::Normal,
        resizable: true,
        color_scheme: ColorScheme::Light,
        contrast: Contrast::NoPreference,
        reduced_motion: false,
        reduced_data: false,
        reduced_transparency: false,
        forced_colors: false,
        inverted_colors: false,
        navigation_controls: NavigationControls::None,
        horizontal_viewport_segments: 1,
        vertical_viewport_segments: 1,
        device_posture: DevicePosture::Continuous,
        scripting: Scripting::Enabled,
        update: Update::Fast,
    }
}

fn matches(src: &str) -> bool {
    MediaList::parse(src, &CTX).matches(&env())
}

#[test]
fn serialization() {
    same("");
    same("screen");
    same("all");
    same("print, screen");
    same("not print");
    same("only screen and (color)");
    same("(min-width: 100px)");
    same("screen and (max-width: 600px) and (orientation: landscape)");
    same("(width >= 600px)");
    same("(400px <= width <= 700px)");
    same("(hover: hover)");
    same("(prefers-color-scheme: dark)");
    same("not ((width > 10px) or (height < 5px))");
    same("(min-aspect-ratio: 16 / 9)");
    same("(min-resolution: 2dppx)");
    assert_eq!(text("SCREEN"), "screen");
    assert_eq!(text("all and (color)"), "(color)");
    assert_eq!(text("(MIN-WIDTH:100PX)"), "(min-width: 100px)");
    assert_eq!(text("(min-aspect-ratio: 16/9)"), "(min-aspect-ratio: 16 / 9)");
    assert_eq!(text("(aspect-ratio: 2)"), "(aspect-ratio: 2 / 1)");
    assert_eq!(text("( width  >=  600px )"), "(width >= 600px)");
    assert_eq!(text("screen,print"), "screen, print");
}

#[test]
fn invalid_queries_become_not_all() {
    assert_eq!(text("screen and"), "not all");
    assert_eq!(text("(width: 0)"), "(width: 0)");
    assert_eq!(text("(min-width: -1px) , screen"), "(min-width: -1px), screen");
    assert_eq!(text("(min-width: 10px) and screen"), "not all");
    assert_eq!(text("screen, , print"), "screen, not all, print");
    assert_eq!(text("screen,"), "screen, not all");
    assert_eq!(text("not"), "not all");
    assert_eq!(text("and"), "not all");
    assert_eq!(text("(color) or (hover)"), "(color) or (hover)");
    assert_eq!(text("screen and (color) or (hover)"), "not all");
}

#[test]
fn general_enclosed() {
    assert_eq!(text("(unknown)"), "(unknown)");
    assert_eq!(text("foo(bar)"), "foo(bar)");
    assert_eq!(text("(foo: bar)"), "(foo: bar)");
    // Известный признак с неверным значением — тоже <general-enclosed> (ConsumeInner).
    assert_eq!(text("(width: 10)"), "(width: 10)");
    assert_eq!(text("(width < = 10px)"), "(width < = 10px)");
    assert_eq!(text("(10px < width > 20px)"), "(10px < width > 20px)");
    assert_eq!(text("(resolution: -1dppx)"), "(resolution: -1dppx)");
    assert_eq!(text("(min-height)"), "(min-height)");
    assert_eq!(text("(color) and (unknown thing)"), "(color) and (unknown thing)");
    assert!(!matches("(unknown)"));
    assert!(!matches("not (unknown)"));
    assert!(matches("(color) or (unknown)"));
    assert_eq!(text("not (unknown) or (color)"), "not all");
}

#[test]
fn evaluation() {
    assert!(matches(""));
    assert!(matches("screen"));
    assert!(matches("all"));
    assert!(!matches("print"));
    assert!(matches("not print"));
    assert!(matches("print, screen"));
    assert!(!matches("not all"));
    assert!(matches("(min-width: 1280px)"));
    assert!(!matches("(min-width: 1281px)"));
    assert!(matches("(max-width: 80em)"));
    assert!(matches("(width > 1279.5px)"));
    assert!(matches("(700px < height <= 720px)"));
    assert!(!matches("(700px < height < 720px)"));
    assert!(matches("(orientation: landscape)"));
    assert!(!matches("(orientation: portrait)"));
    assert!(matches("(aspect-ratio: 16/9)"));
    assert!(matches("(min-resolution: 2dppx)"));
    assert!(matches("(resolution: 192dpi)"));
    assert!(matches("(-webkit-min-device-pixel-ratio: 1.5)"));
    assert!(matches("(hover: hover) and (pointer: fine)"));
    assert!(!matches("(any-pointer: coarse)"));
    assert!(matches("(any-hover)"));
    assert!(matches("(prefers-color-scheme: light)"));
    assert!(!matches("(prefers-reduced-motion: reduce)"));
    assert!(matches("(prefers-reduced-motion: no-preference)"));
    assert!(matches("(display-mode: browser)"));
    assert!(!matches("(display-mode: standalone)"));
    assert!(matches("(color)"));
    assert!(!matches("(monochrome)"));
    assert!(matches("(width: 0) or (color)"));
    assert!(!matches("(width: 10)"));
    assert!(matches("(device-width: 1920px)"));
    assert!(matches("not (max-width: 100px)"));
}

#[test]
fn math_functions_in_features() {
    assert_eq!(text("(min-width: calc(100px + 1em))"), "(min-width: calc(1em + 100px))");
    assert!(matches("(min-width: calc(100px + 1em))"));
    assert!(matches("(width > calc(1279.5px))"));
    assert!(!matches("(max-width: min(10em, 100px))"));
    assert!(matches("(max-width: max(80em, 100px))"));
    // Проценты в признаке длины недопустимы — это <general-enclosed>.
    assert_eq!(text("(min-width: calc(1% + 1px))"), "(min-width: calc(1% + 1px))");
    assert!(!matches("(min-width: calc(1% + 1px))"));
    assert_eq!(text("(min-color: calc(4 * 2))"), "(min-color: calc(8))");
    assert!(matches("(min-color: calc(4 * 2))"));
    assert!(matches("(grid: calc(0))"));
    assert_eq!(text("(resolution: calc(1x + 1dppx))"), "(resolution: calc(2dppx))");
    assert!(matches("(resolution: calc(1x + 1dppx))"));
    assert!(matches("(min-resolution: calc(96dpi * 2))"));
    assert_eq!(
        text("(aspect-ratio: calc(32) / calc(9 * 2))"),
        "(aspect-ratio: calc(32) / calc(18))"
    );
    assert!(matches("(aspect-ratio: calc(32) / calc(9 * 2))"));
    assert!(matches("(-webkit-min-device-pixel-ratio: calc(1 + 1))"));
}

#[test]
fn aspect_ratio_truncates_viewport() {
    // `CompareAspectRatioValue(value, int width, int height)`: дробная часть окна отбрасывается.
    let mut e = env();
    e.viewport.width = 1280.9;
    e.viewport.height = 720.9;
    let m = |q: &str| MediaList::parse(q, &CTX).matches(&e);
    assert!(m("(aspect-ratio: 16 / 9)"));
    assert!(!m("(aspect-ratio: 12809 / 7209)"));
    assert!(m("(max-aspect-ratio: 16 / 9)"));
    assert!(m("(min-aspect-ratio: 16 / 9)"));
    assert!(m("(device-aspect-ratio: 16 / 9)"));
}

#[test]
fn caller_environment() {
    let mut e = env();
    e.color_scheme = ColorScheme::Dark;
    e.viewport.width = 500.0;
    e.media_type = "print".into();
    let l = MediaList::parse("print and (prefers-color-scheme: dark) and (max-width: 500px)", &CTX);
    assert!(l.matches(&e));
    assert!(!l.matches(&env()));
}

/// Глубина дерева связок `and`/`or`.
fn chain_depth(c: &Condition) -> usize {
    match c {
        Condition::And(l, r) | Condition::Or(l, r) => 1 + chain_depth(l).max(chain_depth(r)),
        _ => 0,
    }
}

/// Длинная цепочка `and`/`or`: обход, вывод и освобождение не углубляются с числом звеньев, а
/// порядок листьев, короткое замыкание и текст — как у левого дерева Blink
/// (`ConditionalParser::ConsumeCondition`).
#[test]
fn long_chain_is_shallow() {
    const N: usize = 1000;
    for (word, stop) in [("and", false), ("or", true)] {
        for n in [1, 2, 3, 5, N, N + 1] {
            let terms: Vec<String> = (0..n).map(|i| format!("(min-width: {i}px)")).collect();
            let src = terms.join(&format!(" {word} "));
            let list = MediaList::parse(&src, &CTX);
            let set = ContainerQuerySet::parse(&src, &CTX).expect("запрос контейнера");
            for c in [&list.queries()[0].condition, &set.queries[0].condition] {
                let c = c.as_ref().expect("условие");
                let limit = n.next_power_of_two().ilog2() as usize;
                assert!(chain_depth(c) <= limit, "{word} {n}: глубина {}", chain_depth(c));
                assert_eq!(c.css_text(), src);
                // Лист номер `at` решает исход; `before` — значение листьев до него.
                let visit = |at: usize, before: Option<bool>| {
                    let mut seen = Vec::new();
                    let found = c.eval_with(&mut |leaf| {
                        seen.push(leaf.css_text());
                        if seen.len() == at + 1 { Some(stop) } else { before }
                    });
                    (found, seen)
                };
                for at in [0, n / 2, n - 1] {
                    for before in [Some(!stop), None] {
                        let (found, seen) = visit(at, before);
                        assert_eq!(found, Some(stop), "{word} {n} {at}");
                        assert!(seen.iter().eq(terms[..=at].iter().map(|t| t.trim_matches(['(', ')']))), "{word} {n} {at}: {seen:?}");
                    }
                }
                assert_eq!(visit(n, Some(!stop)).0, Some(!stop));
                assert_eq!(visit(n, None), (None, visit(n, Some(!stop)).1));
            }
        }
    }
    let long = |last: &str| format!("{}{last}", "(color) and ".repeat(N));
    assert_eq!(text(&long("")), "not all");
    assert_eq!(text(&long("(color) or (color)")), "not all");
}
