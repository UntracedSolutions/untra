use untra_gfx::{FontQuery, Fonts};

fn profile_fonts() -> untra_profile::types::Fonts {
    crate::testfonts::setup();
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    ))
    .unwrap();
    untra_profile::load(&text).unwrap().fonts
}

fn q<'a>(f: &'a [&'a str], size: f32, weight: u16, italic: bool) -> FontQuery<'a> {
    FontQuery { families: f, size_px: size, weight, italic }
}

#[test]
fn metrics_and_widths() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let f16 = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    let m = f16.metrics();
    assert!(m.ascent > 0.0 && m.descent > 0.0 && m.line_spacing > 0);
    assert_eq!(f16.width(""), 0.0);
    let strs = ["i", "Hi", "Hello", "Hello, world", "Hello, world and more"];
    let w: Vec<f32> = strs.iter().map(|s| f16.width(s)).collect();
    assert!(w[0] > 0.0 && w.windows(2).all(|p| p[0] < p[1]), "{w:?}");
    let f24 = fonts.font(&q(&["DejaVu Sans"], 24.0, 400, false)).unwrap();
    assert!(f24.width("Hello") > f16.width("Hello"));
    assert!(f24.metrics().line_spacing > m.line_spacing);
    let bold = fonts.font(&q(&["DejaVu Sans"], 16.0, 700, false)).unwrap();
    assert!(bold.width("Hello") > f16.width("Hello"));
}

#[test]
fn only_profile_families_and_generics() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    assert!(fonts.font(&q(&["No Such Font"], 16.0, 400, false)).is_none());
    let f = fonts.font(&q(&["No Such Font", "sans-serif"], 16.0, 400, false)).unwrap();
    assert_eq!(f.family(), fonts.resolve_generic("sans-serif"));
}

/// Ориентир: эталон Chrome (раскладка Blink) — ширины span'ов и высота строки.
#[test]
fn matches_chrome_reference() {
    let path = std::env::var("UNTRA_GEOM_REF").unwrap_or_else(|_| {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/linux-x64/chrome-157.0.8103.78/geom.json").into()
    });
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("нет эталона Chrome {path}: {e}; задайте UNTRA_GEOM_REF или снимите ./x collect geom"));
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let (mut n, mut bad) = (0, Vec::new());
    for (k, val) in v["items"].as_object().unwrap() {
        let p: Vec<&str> = k.splitn(5, '|').collect();
        let size: f32 = p[1].trim_end_matches("px").parse().unwrap();
        let Some(f) = fonts.font(&q(&[p[0]], size, p[2].parse().unwrap(), p[3] == "italic")) else {
            bad.push(format!("нет шрифта {k}"));
            continue;
        };
        n += 1;
        let (w, h) = (val[0].as_f64().unwrap() as f32, val[1].as_f64().unwrap() as i32);
        let cw = (f.width(p[4]) * 64.0).ceil() / 64.0;
        if cw != w || f.metrics().line_spacing != h {
            bad.push(format!("{k}: {} / {} против {w} / {h}", f.width(p[4]), f.metrics().line_spacing));
        }
    }
    assert!(n > 0, "эталон geom.json пуст");
    assert!(bad.is_empty(), "{} из {n}: {:#?}", bad.len(), &bad[..bad.len().min(12)]);
}

/// Кеш ширин формирования не меняет результат: повтор, другой размер и другая гарнитура той же
/// строки, переполнение кеша (очистка) и длинный некешируемый отрезок дают ширину без кеша.
#[test]
fn width_cache_keeps_widths() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let fresh = Fonts::new(&profile_fonts()).unwrap();
    let sans = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    let sans13 = fonts.font(&q(&["DejaVu Sans"], 13.0, 400, false)).unwrap();
    let serif = fonts.font(&q(&["DejaVu Serif"], 16.0, 400, false)).unwrap();
    let s = "The quick brown fox jumps over the lazy dog";
    let want = |f: &[&str], size: f32| fresh.font(&q(f, size, 400, false)).unwrap().width(s);
    for _ in 0..2 {
        assert_eq!(sans.width(s), want(&["DejaVu Sans"], 16.0));
        assert_eq!(sans13.width(s), want(&["DejaVu Sans"], 13.0));
        assert_eq!(serif.width(s), want(&["DejaVu Serif"], 16.0));
    }
    assert_ne!(sans.width(s), sans13.width(s));
    assert_ne!(sans.width(s), serif.width(s));
    for i in 0..10_050 {
        sans.width(&format!("{i}"));
    }
    assert_eq!(sans.width(s), want(&["DejaVu Sans"], 16.0));
    let long = s.repeat(10);
    assert_eq!(sans.width(&long), fresh.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap().width(&long));
}

/// `FontMetrics::XHeight`: `SkFontMetrics::fXHeight` шрифтов профиля (hinting `slight`, без
/// субпикселей: FreeType даёт x-высоту, округлённую до пикселя, от OS/2 `sxHeight` DejaVu Sans
/// 1120/2048 = 8.75 -> 9, 17.5 -> 18); нулевой размер — 0.
#[test]
fn x_height_from_profile_fonts() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let sans = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    assert_eq!(sans.x_height(), 9.0);
    let sans32 = fonts.font(&q(&["DejaVu Sans"], 32.0, 400, false)).unwrap();
    assert_eq!(sans32.x_height(), 18.0);
    let serif = fonts.font(&q(&["DejaVu Serif"], 16.0, 400, false)).unwrap();
    assert_eq!(serif.x_height(), 9.0);
    let zero = fonts.font(&q(&["DejaVu Sans"], 0.0, 400, false)).unwrap();
    assert_eq!(zero.x_height(), 0.0);
}

/// `SimpleFontData::PlatformInit` по ОС профиля (`simple_font_data.cc:180-213`), DejaVu Sans 16px
/// (`unitsPerEm` 2048, OS/2 `xAvgCharWidth` 1038, `head` xMax-xMin 5763): Linux — avg 1038/2048*16
/// = 8.11, max round(5763/2048*16) = 45; Windows — avg ширина глифа `x`, max `round(fMaxCharWidth)`;
/// нулевой размер — нули.
#[test]
fn char_widths_by_platform() {
    use untra_profile::types::OsFamily::{Linux, Windows};
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let f = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    let (avg, max) = f.char_widths(Linux);
    assert!((avg - 1038.0 / 2048.0 * 16.0).abs() < 0.01, "{avg}");
    assert_eq!(max, 45.0);
    let (wavg, wmax) = f.char_widths(Windows);
    // Windows: DirectWrite-Skia средней ширины не отдаёт — ширина глифа `x`.
    assert_eq!(wavg, f.width("x"));
    assert_ne!(wavg, avg);
    assert_eq!(wmax, 45.0);
    let zero = fonts.font(&q(&["DejaVu Sans"], 0.0, 400, false)).unwrap();
    for os in [Linux, Windows] {
        assert_eq!(zero.char_widths(os), (0.0, 0.0));
    }
}

/// `Font::has_glyph` — `unicharToGlyph != 0` (cmap): у семейства профиля есть латиница и нет
/// несимвола U+10FFFE; у шрифта с синтезом (bold) и другого размера cmap тот же.
#[test]
fn has_glyph_follows_cmap() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let f = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    assert!(f.has_glyph('a') && f.has_glyph(' '));
    assert!(!f.has_glyph('\u{10FFFE}'));
    let bold = fonts.font(&q(&["DejaVu Sans"], 31.0, 700, true)).unwrap();
    assert!(bold.has_glyph('a') && !bold.has_glyph('\u{10FFFE}'));
}

/// `GetLastResortFallbackFont` (font_cache_skia.cc:148): родовое семейство описания, затем
/// стандартный шрифт, `Sans`, `Arial`, затем любое семейство профиля. Стандартного шрифта нет —
/// всё равно есть шрифт; в профиле нет ни одного установленного семейства — `None`.
#[test]
fn last_resort_follows_blink_order() {
    let mut s = profile_fonts();
    s.defaults.standard = "No Such Standard".into();
    s.defaults.sans_serif = "DejaVu Sans Mono".into();
    let fonts = Fonts::new(&s).unwrap();
    let ask = |fam: &'static [&'static str]| fonts.last_resort(&q(fam, 16.0, 400, false)).map(|f| f.family().to_string());
    // Родовое семейство описания — первым.
    assert_eq!(ask(&["sans-serif"]).as_deref(), Some("DejaVu Sans Mono"));
    // Без родового (`GetFallbackFontFamily` пусто) и без стандартного: Sans/Arial в профиле нет,
    // берётся первое семейство профиля.
    assert_eq!(ask(&[]).as_deref(), Some(s.families[0].as_str()));
    let f = fonts.last_resort(&q(&[], 16.0, 400, false)).unwrap();
    assert!(f.width("abc") > 0.0);
    // Стандартный шрифт есть — он раньше «любого».
    s.defaults.standard = "DejaVu Serif".into();
    let fonts = Fonts::new(&s).unwrap();
    assert_eq!(fonts.last_resort(&q(&[], 16.0, 400, false)).unwrap().family(), "DejaVu Serif");
    // Ни одного семейства из профиля в системе нет.
    s.families = vec!["No Such Family".into()];
    s.defaults.standard = "No Such Family".into();
    let fonts = Fonts::new(&s).unwrap();
    assert!(fonts.last_resort(&q(&["serif"], 16.0, 400, false)).is_none());
}

/// Профиль с записью `fonts.fallback`: `(font-family, ключ, семейства)`.
fn with_fallback(rows: &[(&str, &str, &[&str])]) -> untra_profile::types::Fonts {
    let mut s = profile_fonts();
    let mut table = std::collections::BTreeMap::<String, std::collections::BTreeMap<String, Vec<String>>>::new();
    for (font, key, names) in rows {
        table.entry(font.to_string()).or_default().insert(key.to_string(), names.iter().map(|n| n.to_string()).collect());
    }
    s.fallback = Some(table);
    s
}

fn fallback_name(fonts: &Fonts, c: char, generic: &[&str]) -> Option<String> {
    fonts.fallback_for_char(c, &q(generic, 16.0, 400, false)).map(|f| f.family().to_string())
}

/// `FallbackFontForCharacter` (font_cache.cc:230): частный символ и несимвол — без запасного;
/// иначе первое семейство записи профиля `fonts.fallback[<ключ>][<письменность>]` с глифом;
/// записи нет — запасного нет (порядок `fonts.families` не подставляется).
#[test]
fn fallback_for_char_takes_profile_record() {
    let s = with_fallback(&[
        ("standard", "Cyrl", &["DejaVu Serif", "DejaVu Sans"]),
        ("serif", "Cyrl", &["DejaVu Sans"]),
    ]);
    let fonts = Fonts::new(&s).unwrap();
    for c in ['\u{E000}', '\u{F0000}', '\u{FFFF}', '\u{FDD0}', '\u{1FFFE}'] {
        assert!(fallback_name(&fonts, c, &[]).is_none(), "{c:?}");
    }
    assert_eq!(fallback_name(&fonts, 'Ж', &[]).as_deref(), Some("DejaVu Serif"));
    // Ключ учитывается, кеш не смешивает ключи (оба порядка запросов).
    assert_eq!(fallback_name(&fonts, 'Ж', &["serif"]).as_deref(), Some("DejaVu Sans"));
    assert_eq!(fallback_name(&fonts, 'Ж', &[]).as_deref(), Some("DejaVu Serif"));
    // Записи `monospace` нет: `standard` не наследуется.
    assert!(fallback_name(&fonts, 'Ж', &["monospace"]).is_none());
    // Письменности без записи — нет запасного.
    assert!(fallback_name(&fonts, 'α', &[]).is_none());
    // Символа нет ни у одного семейства.
    assert!(fallback_name(&fonts, '\u{10FFFD}', &[]).is_none());
}

/// Первое семейство записи отсутствует в системе — берётся второе; семейство без глифа пропускается.
#[test]
fn fallback_skips_missing_family_and_family_without_glyph() {
    let s = with_fallback(&[("standard", "Hani", &["No Such Family", "DejaVu Sans"]), ("standard", "Cyrl", &["No Such Family", "DejaVu Sans"])]);
    let fonts = Fonts::new(&s).unwrap();
    assert_eq!(fallback_name(&fonts, 'Ж', &[]).as_deref(), Some("DejaVu Sans"));
    // У DejaVu Sans нет Han: запись есть, глифа нет — `None`, а не семейство списка.
    assert!(!fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap().has_glyph('中'));
    assert!(fallback_name(&fonts, '中', &[]).is_none());
}

/// Записи нет (`fallback = None` или нет ключа письменности) — запасного нет на не-Windows.
#[test]
fn fallback_without_record_is_none() {
    let mut s = profile_fonts();
    s.fallback = None;
    let fonts = Fonts::new(&s).unwrap();
    assert!(fallback_name(&fonts, 'Ж', &[]).is_none() && fallback_name(&fonts, 'α', &[]).is_none());
    let s = with_fallback(&[("standard", "Hebr", &["DejaVu Sans"])]);
    let fonts = Fonts::new(&s).unwrap();
    assert!(fallback_name(&fonts, 'Ж', &[]).is_none() && fallback_name(&fonts, 'α', &[]).is_none());
}

/// Порядок ключей: `char:` -> `block:` -> письменность (с языком) -> `plane:`.
#[test]
fn fallback_key_order_char_block_script() {
    let s = with_fallback(&[(
        "standard",
        "Cyrl",
        &["DejaVu Serif"],
    ), ("standard", "Grek", &["DejaVu Serif"]), ("standard", "block:Cyrillic", &["DejaVu Sans Mono"]), ("standard", "char:U+0416", &["DejaVu Sans"])]);
    let fonts = Fonts::new(&s).unwrap();
    assert_eq!(fallback_name(&fonts, 'Ж', &[]).as_deref(), Some("DejaVu Sans"));
    assert_eq!(fallback_name(&fonts, 'Я', &[]).as_deref(), Some("DejaVu Sans Mono"));
    // Блок без записи — письменность.
    assert_eq!(fallback_name(&fonts, 'α', &[]).as_deref(), Some("DejaVu Serif"));
    // Плоскость: символ с глифом у DejaVu Sans в SMP (U+1D400) без block/script — `plane:`.
    let s = with_fallback(&[("standard", "plane:U+10330", &["DejaVu Sans"])]);
    let fonts = Fonts::new(&s).unwrap();
    let has = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap().has_glyph('\u{1D7D8}');
    assert!(has);
    assert_eq!(fallback_name(&fonts, '\u{1D7D8}', &[]).as_deref(), Some("DejaVu Sans"));
}

/// Язык: у Han/кана/хангыля сперва ключ `<ISO>:<Jpan|Kore|Hans|Hant>`, затем голый ключ; кеш учитывает язык.
#[test]
fn fallback_with_lang_prefers_lang_key() {
    let s = with_fallback(&[
        ("standard", "Hira:Jpan", &["DejaVu Sans"]),
        ("standard", "Hira", &["DejaVu Serif"]),
    ]);
    let fonts = Fonts::new(&s).unwrap();
    let c = 'あ';
    let has = |n: &str| fonts.font(&q(&[n], 16.0, 400, false)).is_some_and(|f| f.has_glyph(c));
    let ask = |lang: Option<&str>| {
        fonts.fallback_for_char_in(c, &q(&[], 16.0, 400, false), lang).map(|f| f.family().to_string())
    };
    // У DejaVu кана нет: ответ `None` при любом языке; ключи проверены юнит-тестом `fallback_keys`.
    assert!(!has("DejaVu Sans") && !has("DejaVu Serif"));
    assert!(ask(Some("ja")).is_none() && ask(None).is_none() && ask(Some("ko")).is_none());
    // Латиница с языком записи не меняет.
    let s = with_fallback(&[("standard", "Latn", &["DejaVu Serif"])]);
    let fonts = Fonts::new(&s).unwrap();
    let a = |lang: Option<&str>| {
        fonts.fallback_for_char_in('é', &q(&[], 16.0, 400, false), lang).map(|f| f.family().to_string())
    };
    assert_eq!(a(Some("fr")).as_deref(), Some("DejaVu Serif"));
    assert_eq!(a(None), a(Some("ja")));
}

/// Windows: запись профиля первична (Blink-таблица назвала бы Times New Roman); записи нет —
/// таблица Blink, а наличие Times New Roman зависит от хоста.
#[test]
fn fallback_on_windows_prefers_record_then_blink_table() {
    let s = with_fallback(&[("standard", "Cyrl", &["DejaVu Sans"])]);
    let fonts = Fonts::new(&s).unwrap().windows_rules(true);
    assert_eq!(fallback_name(&fonts, 'Ж', &[]).as_deref(), Some("DejaVu Sans"));
    // Записи для `serif` нет: таблица Blink — Times New Roman (в профиле Linux его может не быть).
    let tnr = fonts.font(&q(&["Times New Roman"], 16.0, 400, false));
    let got = fallback_name(&fonts, 'Ж', &["serif"]);
    match tnr {
        Some(f) if f.has_glyph('Ж') => assert_eq!(got.as_deref(), Some("Times New Roman")),
        _ => assert_ne!(got.as_deref(), Some("DejaVu Sans")),
    }
}

/// Дыра — кластер с глифом `.notdef` после формирования, а не «нет в cmap»: U+202F и U+2009
/// HarfBuzz рисует глифом пробела, U+2011 — как U+2010, «e + U+0301» собирается сам.
#[test]
fn notdef_ranges_follow_shaping_not_cmap() {
    let s = profile_fonts();
    let fonts = Fonts::new(&s).unwrap();
    let f = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    assert!(f.notdef_ranges("").is_empty() && f.notdef_ranges("abc").is_empty());
    // Символа нет ни в одном шрифте: дыра ровно на нём, соседние слиты.
    let t = "ab\u{10FFFE}\u{10FFFE}cd";
    assert_eq!(f.notdef_ranges(t), vec![2..10]);
    // Пробелы и дефис без своего глифа в cmap дырами не становятся.
    for c in ['\u{202F}', '\u{2009}', '\u{2011}', '\u{200A}'] {
        let t = format!("a{c}b");
        assert!(f.notdef_ranges(&t).is_empty(), "{c:?} cmap={}", f.has_glyph(c));
    }
    assert!(f.notdef_ranges("e\u{301}").is_empty());
}

/// Windows: родовое имя последнего запасного платформа не разрешает, `fonts.defaults` и
/// стандартный шрифт не участвуют (`alternate_font_family.h:107`).
#[test]
fn last_resort_on_windows_ignores_defaults() {
    let mut s = profile_fonts();
    s.defaults.monospace = "DejaVu Sans Mono".into();
    s.defaults.standard = "DejaVu Serif".into();
    s.families.retain(|n| n != "DejaVu Sans Mono" && n != "DejaVu Serif");
    s.families.push("DejaVu Sans".into());
    let fonts = Fonts::new(&s).unwrap().windows_rules(true);
    let got = |fam: &'static [&'static str]| fonts.last_resort(&q(fam, 16.0, 400, false)).map(|f| f.family().to_string());
    assert_eq!(got(&["monospace"]), got(&[]));
    assert_ne!(got(&["monospace"]).as_deref(), Some("DejaVu Sans Mono"));
    assert_ne!(got(&[]).as_deref(), Some("DejaVu Serif"));
}

/// `fallback_for_char` кеширует ответ по (символ, вес, наклон): повтор тот же шрифт.
#[test]
fn fallback_for_char_is_cached_per_style() {
    let fonts = Fonts::new(&with_fallback(&[("standard", "Cyrl", &["DejaVu Sans"])])).unwrap();
    let a = fallback_name(&fonts, 'Ж', &[]);
    let b = fonts.fallback_for_char('Ж', &q(&[], 32.0, 400, false)).map(|f| f.family().to_string());
    assert!(a.as_deref() == Some("DejaVu Sans") && a == b);
}

/// `system-ui` — первое семейство записи профиля `fonts.fallback["system-ui"]["Latn"]` (у Windows
/// `SystemFontFamily` — шрифт меню); записи нет — `standard`, как прежде.
#[test]
fn system_ui_resolves_to_profile_record() {
    let with = with_fallback(&[("system-ui", "Latn", &["Segoe UI", "Arial"])]);
    for windows in [true, false] {
        let fonts = Fonts::new(&with).unwrap().windows_rules(windows);
        assert_eq!(fonts.resolve_generic("system-ui"), "Segoe UI");
        assert_eq!(fonts.resolve_generic("SYSTEM-UI"), "Segoe UI");
        assert_eq!(fonts.resolve_generic("ui-sans-serif"), with.defaults.standard);
    }
    let without = with_fallback(&[("standard", "Cyrl", &["DejaVu Sans"])]);
    let fonts = Fonts::new(&without).unwrap();
    assert_eq!(fonts.resolve_generic("system-ui"), without.defaults.standard);
}

/// `Font::cap_height` — OS/2 `sCapHeight` / `unitsPerEm` × размер без округления. У DejaVu Sans
/// таблица OS/2 версии 1 (`sCapHeight` нет) — 0; нулевой размер — 0. Со шрифтами Windows
/// (`UNTRA_FONTS_DIR`, Arial: 1467/2048, эталон Chrome 10,744 при 15px) — точное значение;
/// без каталога эта часть пропускается.
#[test]
fn cap_height_from_os2() {
    let fonts = Fonts::new(&profile_fonts()).unwrap();
    let f = fonts.font(&q(&["DejaVu Sans"], 16.0, 400, false)).unwrap();
    assert_eq!(f.cap_height(), 0.0);
    let zero = fonts.font(&q(&["DejaVu Sans"], 0.0, 400, false)).unwrap();
    assert_eq!(zero.cap_height(), 0.0);
    let Some(dir) = std::env::var_os("UNTRA_FONTS_DIR") else { return };
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let win = Fonts::with_dir(&untra_profile::load(&profile).unwrap().fonts, std::path::Path::new(&dir))
        .unwrap()
        .windows_rules(true);
    let arial = win.font(&q(&["Arial"], 15.0, 400, false)).unwrap();
    assert!((arial.cap_height() - 1467.0 / 2048.0 * 15.0).abs() <= 1.0 / 64.0, "{}", arial.cap_height());
}

/// Han без `lang` при профиле Windows: запасной шрифт берётся по языкам профиля (`LocaleForHan`).
/// Нужны шрифты Windows (`UNTRA_FONTS_DIR`).
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR со шрифтами Windows"]
fn han_fallback_follows_profile_locale() {
    let dir = std::env::var_os("UNTRA_FONTS_DIR").expect("UNTRA_FONTS_DIR");
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    let fonts = untra_profile::load(&profile).unwrap().fonts;
    let family = |accept: &[&str], ui: &str| {
        let accept: Vec<String> = accept.iter().map(|s| s.to_string()).collect();
        let f = Fonts::with_dir(&fonts, std::path::Path::new(&dir)).unwrap().windows_rules(true).han_locales(&accept, ui);
        let font = f.fallback_for_char('日', &q(&["Arial"], 16.0, 400, false))?.family().to_string();
        Some(font)
    };
    assert_eq!(family(&["ja", "en"], "ja").as_deref(), Some("Yu Gothic"));
    assert_eq!(family(&["zh-TW", "en"], "zh-TW").as_deref(), Some("Microsoft JhengHei"));
    assert_eq!(family(&["ko", "en"], "ko").as_deref(), Some("Malgun Gothic"));
    assert_eq!(family(&["ru-RU", "ru", "en-US", "en"], "ru").as_deref(), Some("Microsoft YaHei"));
}
