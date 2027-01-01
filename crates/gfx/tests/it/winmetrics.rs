//! Вертикальные метрики шрифтов Windows (правило DirectWrite) против эталона Chrome 157 Windows.
//! Шрифты в репозитории не лежат: берутся из каталога `UNTRA_FONTS_DIR` (как `text.rs` без
//! эталона); такие тесты помечены `#[ignore]` и гоняются с `--ignored` под переменной
//! (замер Windows), без каталога падают с сообщением.

use untra_gfx::{FontQuery, Fonts};

fn dir() -> std::path::PathBuf {
    std::env::var_os("UNTRA_FONTS_DIR")
        .unwrap_or_else(|| panic!("нет шрифтов Windows: задайте UNTRA_FONTS_DIR (каталог с Arial, Consolas, ...)"))
        .into()
}

fn reference(name: &str) -> serde_json::Value {
    let base = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/windows-x64/chrome-157.0.8103.78/");
    let path = format!("{base}{name}");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("нет эталона Chrome {path}: {e}"));
    serde_json::from_str(&text).unwrap()
}

fn fonts(dir: &std::path::Path) -> Fonts {
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/windows-x64-cft157-ref.json"
    ))
    .unwrap();
    Fonts::with_dir(&untra_profile::load(&profile).unwrap().fonts, dir).unwrap().windows_rules(true)
}

/// Высота span в `geom.json` — `ascent + descent` (`inline_box_state.cc:130-136`, lineGap в неё
/// не входит): сравнивается она, а не `line_spacing`.
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn span_height_matches_windows_reference() {
    let dir = dir();
    let fonts = fonts(&dir);
    let v = reference("geom.json");
    let wanted = ["Consolas", "Calibri", "Arial", "Times New Roman", "Segoe UI"];
    let (mut n, mut bad) = (0, Vec::new());
    for (k, val) in v["items"].as_object().unwrap() {
        let p: Vec<&str> = k.splitn(5, '|').collect();
        if !wanted.contains(&p[0]) || p[4] != "Hello, world" {
            continue;
        }
        let size: f32 = p[1].trim_end_matches("px").parse().unwrap();
        let query =
            FontQuery { families: &[p[0]], size_px: size, weight: p[2].parse().unwrap(), italic: p[3] == "italic" };
        let Some(f) = fonts.font(&query) else {
            bad.push(format!("нет шрифта {k}"));
            continue;
        };
        n += 1;
        let h = val[1].as_i64().unwrap() as i32;
        let m = f.metrics();
        let got = m.ascent.round() as i32 + m.descent.round() as i32;
        if got != h {
            bad.push(format!("{k}: {got} против {h}"));
        }
    }
    assert!(n >= 15, "в эталоне мало замеров: {n}");
    assert!(bad.is_empty(), "{} из {n}: {bad:#?}", bad.len());
}

/// `fontBoundingBoxAscent/Descent` из `fp.json` (последние два поля замера canvas, 16px).
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn canvas_font_bounding_box_matches_reference() {
    let dir = dir();
    let fonts = fonts(&dir);
    let v = reference("fp.json");
    let metrics = v["components"]["canvas_text"]["metrics"].as_object().unwrap();
    let mut n = 0;
    for (k, val) in metrics {
        let Some((font, _)) = k.split_once('|') else { continue };
        let Some(family) = font.strip_prefix("16px ") else { continue };
        let family = family.trim_matches('"');
        if family == "DejaVu Sans" {
            continue;
        }
        let f = fonts.font(&FontQuery { families: &[family], size_px: 16.0, weight: 400, italic: false }).unwrap();
        let m = f.metrics();
        let (a, d) = (val[5].as_f64().unwrap() as f32, val[6].as_f64().unwrap() as f32);
        assert_eq!((m.ascent, m.descent), (a, d), "{k}");
        n += 1;
    }
    assert!(n >= 3, "мало замеров: {n}");
}

fn be16(t: &[u8], at: usize) -> i32 {
    i32::from(i16::from_be_bytes([t[at], t[at + 1]]))
}

fn table<'a>(font: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
    let n = u16::from_be_bytes([font[4], font[5]]) as usize;
    for i in 0..n {
        let e = &font[12 + 16 * i..28 + 16 * i];
        if &e[..4] == tag {
            let o = u32::from_be_bytes(e[8..12].try_into().unwrap()) as usize;
            let l = u32::from_be_bytes(e[12..16].try_into().unwrap()) as usize;
            return &font[o..o + l];
        }
    }
    panic!("нет таблицы {}", String::from_utf8_lossy(tag));
}

/// lineGap — формула против прямого чтения `hhea`/`OS/2` файла (не константы): сверх суммы
/// `usWin*` остаётся сумма `hhea`. Эталоном формула не проверена (в нём нет высоты блока).
#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn line_gap_follows_tables() {
    let dir = dir();
    let fonts = fonts(&dir);
    for (family, file) in [("Arial", "arial.ttf"), ("Times New Roman", "times.ttf")] {
        let bytes = std::fs::read(dir.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        let (hhea, os2, head) = (table(&bytes, b"hhea"), table(&bytes, b"OS/2"), table(&bytes, b"head"));
        let upem = u16::from_be_bytes([head[18], head[19]]) as f32;
        let win = i32::from(u16::from_be_bytes([os2[74], os2[75]])) + i32::from(u16::from_be_bytes([os2[76], os2[77]]));
        let want = (be16(hhea, 4) - be16(hhea, 6) + be16(hhea, 8) - win).max(0);
        assert!(want > 0, "{family}: у шрифта должен быть lineGap по таблицам");
        let f = fonts.font(&FontQuery { families: &[family], size_px: 32.0, weight: 400, italic: false }).unwrap();
        assert_eq!(f.metrics().line_gap, want as f32 * 32.0 / upem, "{family}");
    }
}

/// Проба `fonts/lineGap/<семейство>/<N>px = {block, span}` из `values.json` (`harness/collect/fonts.js`):
/// `block` — высота div с `line-height: normal` = `LineSpacing` =
/// `lroundf(ascent) + lroundf(descent) + lroundf(lineGap)` (`simple_font_data.cc:177`), `span` — высота
/// span внутри = `ascent + descent` (`inline_box_state.cc:130-136`). Возвращает (проверено, пропущенные
/// семейства, несошедшиеся).
fn line_gap_probe(platform: &str, fonts: &Fonts) -> (usize, Vec<String>, Vec<String>) {
    let base = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/");
    let path = format!("{base}{platform}/chrome-157.0.8103.78/values.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("нет эталона Chrome {path}: {e}"));
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let (mut n, mut skipped, mut bad) = (0, Vec::new(), Vec::new());
    for (family, sizes) in v["fonts"]["lineGap"].as_object().unwrap() {
        let mut found = true;
        for (size, hs) in sizes.as_object().unwrap() {
            let px: f32 = size.trim_end_matches("px").parse().unwrap();
            let Some(f) = fonts.font(&FontQuery { families: &[family], size_px: px, weight: 400, italic: false })
            else {
                found = false;
                break;
            };
            let m = f.metrics();
            let (block, span) = (hs["block"].as_i64().unwrap() as i32, hs["span"].as_i64().unwrap() as i32);
            let (a, d) = (m.ascent as i32, m.descent as i32);
            n += 1;
            if m.line_spacing != block || a + d != span {
                bad.push(format!(
                    "{family} {size}: эталон {block}/{span}, наше {}/{} (asc {} desc {} gap {})",
                    m.line_spacing,
                    a + d,
                    m.ascent,
                    m.descent,
                    m.line_gap
                ));
            }
        }
        if !found {
            skipped.push(family.clone());
        }
    }
    (n, skipped, bad)
}

#[test]
#[ignore = "нужен UNTRA_FONTS_DIR"]
fn line_gap_probe_windows() {
    let dir = dir();
    let (n, skipped, bad) = line_gap_probe("windows-x64", &fonts(&dir));
    eprintln!("windows: проверено {n}, нет в каталоге: {skipped:?}");
    assert!(n >= 120, "проверено мало значений: {n}, пропущены {skipped:?}");
    assert!(bad.is_empty(), "{} из {n}: {bad:#?}", bad.len());
}

/// Linux: шрифты хоста по профилю, FreeType (hhea): `block == span` на всех найденных семействах.
#[test]
fn line_gap_probe_linux() {
    crate::testfonts::setup();
    let profile = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    ))
    .unwrap();
    let fonts = Fonts::new(&untra_profile::load(&profile).unwrap().fonts).unwrap();
    let (n, skipped, bad) = line_gap_probe("linux-x64", &fonts);
    eprintln!("linux: проверено {n}, нет в профиле/хосте: {skipped:?}");
    assert!(n >= 40, "проверено мало значений: {n}, пропущены {skipped:?}");
    assert!(bad.is_empty(), "{} из {n}: {bad:#?}", bad.len());
}
