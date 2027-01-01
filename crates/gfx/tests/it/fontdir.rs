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

fn q<'a>(f: &'a [&'a str]) -> FontQuery<'a> {
    FontQuery { families: f, size_px: 16.0, weight: 400, italic: false }
}

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("untra-fontdir-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn only_directory_fonts_are_visible() {
    let dir = temp("one");
    let sub = dir.join("nested");
    std::fs::create_dir_all(&sub).unwrap();
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf");
    std::fs::copy(src, sub.join("Main.TTF")).unwrap();
    let mut settings = profile_fonts();
    settings.families.push("KaTeX_Main".into());
    assert!(settings.families.iter().any(|f| f == "DejaVu Sans"));

    // Без каталога хост-шрифт есть, шрифта каталога нет.
    let host = Fonts::new(&settings).unwrap();
    assert!(host.font(&q(&["DejaVu Sans"])).is_some());
    assert!(host.font(&q(&["KaTeX_Main"])).is_none());

    let fonts = Fonts::with_dir(&settings, &dir).unwrap();
    let f = fonts.font(&q(&["KaTeX_Main"])).expect("семейство каталога");
    assert!(f.width("Hello") > 0.0);
    assert!(fonts.font(&q(&["DejaVu Sans"])).is_none(), "шрифты хоста не подмешиваются");
    // Первое семейство профиля не найдено в каталоге — берётся следующее (грань каталога).
    let next = fonts.font(&q(&["DejaVu Sans", "KaTeX_Main"])).expect("следующее семейство");
    assert_eq!(next.width("Hello"), f.width("Hello"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_or_empty_directory_is_an_error() {
    let settings = profile_fonts();
    let empty = temp("empty");
    std::fs::write(empty.join("readme.txt"), "x").unwrap();
    let e = Fonts::with_dir(&settings, &empty).err().expect("пустой каталог");
    assert!(e.contains("is empty"), "{e}");
    let e = Fonts::with_dir(&settings, &empty.join("нет")).err().expect("нет каталога");
    assert!(e.contains("font directory"), "{e}");
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn windows_rules_match_suffix_names_like_blink() {
    let dir = temp("win");
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf");
    std::fs::copy(src, dir.join("Main.ttf")).unwrap();
    let mut settings = profile_fonts();
    settings.families.push("KaTeX_Main".into());
    // font_cache_skia_win.cc: «Семейство Regular» -> семейство с весом 400.
    let plain = Fonts::with_dir(&settings, &dir).unwrap();
    assert!(plain.font(&q(&["KaTeX_Main Regular"])).is_none());
    let win = Fonts::with_dir(&settings, &dir).unwrap().windows_rules(true);
    // Суффикс снят: найдена та же грань, что и по имени семейства.
    let by_suffix = win.font(&q(&["KaTeX_Main Regular"])).expect("имя с суффиксом");
    let by_family = win.font(&q(&["KaTeX_Main"])).expect("имя семейства");
    assert!(by_family.width("Hello") > 0.0);
    assert_eq!(by_suffix.width("Hello"), by_family.width("Hello"));
    assert!(win.font(&q(&["Nope Regular"])).is_none());
}

/// Грань семейства каталога выбирается по весу (`FontSelectionAlgorithm`): фактическая грань
/// видна по ширине текста (у DejaVu Sans обычная и жирная начертания шире друг друга).
#[test]
fn face_is_chosen_by_weight() {
    let host = crate::testfonts::host_path("/usr/share/fonts/truetype/dejavu");
    let both = temp("weights");
    let regular = temp("regular");
    let bold = temp("bold");
    for (name, dirs) in [("DejaVuSans.ttf", [&both, &regular]), ("DejaVuSans-Bold.ttf", [&both, &bold])] {
        for d in dirs {
            std::fs::copy(host.join(name), d.join(name))
                .unwrap_or_else(|e| panic!("нужен шрифт хоста {}: {e}", host.join(name).display()));
        }
    }
    let settings = {
        let mut s = profile_fonts();
        s.families.push("DejaVu Sans".into());
        s
    };
    let width = |dir: &std::path::Path, weight: u16| {
        let f = Fonts::with_dir(&settings, dir).unwrap();
        let q = FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight, italic: false };
        f.font(&q).expect("грань").width("Hamburgefonstiv")
    };
    let (w_reg, w_bold) = (width(&regular, 400), width(&bold, 400));
    assert_ne!(w_reg, w_bold);
    assert_eq!(width(&both, 400), w_reg);
    assert_eq!(width(&both, 500), w_reg, "500: сначала 400..500 вниз");
    assert_eq!(width(&both, 600), w_bold, "выше 500: сначала тяжелее");
    assert_eq!(width(&both, 700), w_bold);
    assert_eq!(width(&both, 100), w_reg, "легче нет: ближайшая тяжелее");
    for d in [both, regular, bold] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Копия шрифта с заменённой таблицей `name` (платформа 3, en-US): nameID 1, 2, 4, 6 и,
/// если задан, nameID 16. Контрольные суммы не пересчитываются (FreeType их не проверяет).
fn with_names(src: &[u8], family: &str, typographic: Option<&str>) -> Vec<u8> {
    let u16be = |o: usize| u16::from_be_bytes([src[o], src[o + 1]]) as usize;
    let mut records: Vec<(u16, String)> =
        vec![(1, family.into()), (2, "Regular".into()), (4, family.into()), (6, family.replace(' ', "-"))];
    if let Some(t) = typographic {
        records.push((16, t.into()));
    }
    let mut strings = Vec::new();
    let mut table = vec![0, 0, 0, records.len() as u8, 0, 6 + 12 * records.len() as u8];
    for (id, text) in &records {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for v in [3u16, 1, 0x409, *id, utf16.len() as u16, strings.len() as u16] {
            table.extend(v.to_be_bytes());
        }
        strings.extend(utf16);
    }
    table.extend(strings);
    let mut out = src.to_vec();
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    let (offset, length) = (out.len() as u32, table.len() as u32);
    out.extend(table);
    for i in 0..u16be(4) {
        let rec = 12 + i * 16;
        if &src[rec..rec + 4] == b"name" {
            out[rec + 8..rec + 12].copy_from_slice(&offset.to_be_bytes());
            out[rec + 12..rec + 16].copy_from_slice(&length.to_be_bytes());
        }
    }
    out
}

/// Грань без nameID 16 с суффиксом веса в nameID 1 («X Medium») доступна и как «X», и как
/// «X Medium»; грань с nameID 16 лишних имён не получает.
#[test]
fn face_without_typographic_family_gets_name_without_weight_suffix() {
    let src = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf")).unwrap();
    let plain = temp("nosuffix16");
    let typo = temp("suffix16");
    std::fs::write(plain.join("a.ttf"), with_names(&src, "Zq Medium", None)).unwrap();
    std::fs::write(typo.join("a.ttf"), with_names(&src, "Zq Medium", Some("Other"))).unwrap();
    let mut settings = profile_fonts();
    settings.families.extend(["Zq".into(), "Zq Medium".into(), "Other".into()]);

    let fonts = Fonts::with_dir(&settings, &plain).unwrap();
    let base = fonts.font(&q(&["Zq"])).expect("семейство без суффикса");
    let gdi = fonts.font(&q(&["Zq Medium"])).expect("имя GDI");
    assert!(base.width("Hello") > 0.0);
    assert_eq!(base.width("Hello"), gdi.width("Hello"));

    let fonts = Fonts::with_dir(&settings, &typo).unwrap();
    assert!(fonts.font(&q(&["Zq"])).is_none(), "есть nameID 16: имя без суффикса не добавляется");
    assert!(fonts.font(&q(&["Other"])).is_some());
    for d in [plain, typo] {
        let _ = std::fs::remove_dir_all(d);
    }
}
