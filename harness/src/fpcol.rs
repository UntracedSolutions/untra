//! Классы GPU эталона `./x fp` (решение №50, п. 3) и счётчик пикселей по сценам (вариант D).
//! Класс — настоящая конфигурация Chrome 157 Windows: `nvidia-graphite` (нынешний эталон, каталог
//! `chrome-<версия>`), `amd-graphite` (`--force_low_power_gpu`), `nogpu` (`--disable-gpu`). Остальные
//! классы лежат в `chrome-<версия>/gpu/<класс>/` (fp.json и meta.json с классом, ключами Chrome,
//! GL_VENDOR/GL_RENDERER и бэкендом Skia). Пороги ratchet есть только у нынешнего эталона.

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Классы: имя, ключи Chrome при съёмке, бэкенд Skia по chrome://gpu (logs/fp-gpu-probe2-0812.md).
pub const CLASSES: [(&str, &str, &str); 3] = [
    ("nvidia-graphite", "", "GraphiteDawnD3D11"),
    ("amd-graphite", "--force_low_power_gpu", "GraphiteDawnD3D11"),
    ("nogpu", "--disable-gpu", "None (canvas программный)"),
];

/// Основной класс платформы: его счёт идёт в ratchet и в код возврата; остальные — справочные столбцы.
/// windows-x64 — nogpu (решение №54 п.6), прочие платформы — нынешний эталон.
pub fn default_class(platform: &str) -> &'static str {
    if platform == "windows-x64" { "nogpu" } else { CLASSES[0].0 }
}

pub fn is_class(name: &str) -> bool {
    CLASSES.iter().any(|c| c.0 == name)
}

/// Каталог эталона класса: нынешний — сам `base`, остальные — `base/gpu/<класс>`.
pub fn class_dir(base: &Path, class: &str) -> PathBuf {
    if class == CLASSES[0].0 { base.to_path_buf() } else { base.join("gpu").join(class) }
}

/// Сцены canvas, у которых есть хеш и (с `__FP_PIXELS`) пиксели.
pub fn scene_names() -> Vec<String> {
    let mut v: Vec<String> = (0..12).map(|i| format!("canvas_blind/{i}")).collect();
    v.extend(["canvas_fpjs/geometry", "canvas_fpjs/text", "canvas_text/image"].map(String::from));
    v
}

/// Хеш сцены в наборе компонентов.
pub fn scene_hash(comps: &Map<String, Value>, scene: &str) -> Option<String> {
    let (c, k) = scene.split_once('/')?;
    let v = comps.get(c)?;
    let h = match c {
        "canvas_blind" => v.get(k.parse::<usize>().ok()?)?,
        _ => v.get(k)?.get("sha256")?,
    };
    h.as_str().map(String::from)
}

/// Base64 (RFC 4648) → байты; `None` на любом постороннем символе.
pub fn b64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for ch in s.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Разница двух RGBA-картинок.
#[derive(Debug, PartialEq)]
pub enum PixDiff {
    Size,
    Px { differ: usize, max: u8 },
}

pub fn pix_diff(a: &Value, b: &Value) -> Option<PixDiff> {
    let dims = |v: &Value| Some((v["w"].as_u64()?, v["h"].as_u64()?));
    if dims(a)? != dims(b)? {
        return Some(PixDiff::Size);
    }
    let (x, y) = (b64(a["rgba"].as_str()?)?, b64(b["rgba"].as_str()?)?);
    if x.len() != y.len() {
        return Some(PixDiff::Size);
    }
    let (mut differ, mut max) = (0, 0u8);
    for (p, q) in x.chunks(4).zip(y.chunks(4)) {
        let d = p.iter().zip(q).map(|(u, v)| u.abs_diff(*v)).max().unwrap_or(0);
        if d > 0 {
            differ += 1;
            max = max.max(d);
        }
    }
    Some(PixDiff::Px { differ, max })
}

/// Подпись одной колонки сцены: «совпал», «не совпал (N px, макс M)» или «не совпал» без пикселей.
pub fn cell(hash_ok: Option<bool>, px: Option<PixDiff>) -> String {
    match (hash_ok, px) {
        (None, _) => "нет хеша".into(),
        (Some(true), _) => "совпал".into(),
        (Some(false), Some(PixDiff::Px { differ, max })) => format!("не совпал ({differ} px, макс {max})"),
        (Some(false), Some(PixDiff::Size)) => "не совпал (размер картинки другой)".into(),
        (Some(false), None) => "не совпал (пикселей эталона нет)".into(),
    }
}

/// Один класс в таблице сцен: имя, компоненты и пиксели эталона (`Null`, если не сняты) и компоненты
/// и пиксели прогона untra с профилем этого класса.
pub struct Col<'a> {
    pub name: &'a str,
    pub comps: &'a Map<String, Value>,
    pub px: &'a Value,
    pub got: &'a Map<String, Value>,
    pub got_px: &'a Value,
}

/// Строки по сценам: хеш untra против каждого класса, с числом пикселей и максимумом, если они есть;
/// в конце — счёт совпавших сцен по классам.
pub fn scene_lines(cols: &[Col]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut ok = vec![0usize; cols.len()];
    let scenes = scene_names();
    for s in &scenes {
        let mut cells = Vec::new();
        for (i, c) in cols.iter().enumerate() {
            let hash_ok = match (&scene_hash(c.got, s), scene_hash(c.comps, s)) {
                (Some(a), Some(b)) => Some(*a == b),
                _ => None,
            };
            let d = match (c.got_px.get(s), c.px.get(s)) {
                (Some(a), Some(b)) => pix_diff(a, b),
                _ => None,
            };
            ok[i] += usize::from(hash_ok == Some(true));
            cells.push(format!("{} {}", c.name, cell(hash_ok, d)));
        }
        lines.push(format!("  сцена {s}: {}", cells.join("; ")));
    }
    let tot = scenes.len();
    let sum: Vec<String> = cols.iter().zip(&ok).map(|(c, n)| format!("{} {n}/{tot}", c.name)).collect();
    lines.push(format!("сцены canvas: совпало {}", sum.join(", ")));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base64_decodes() {
        assert_eq!(b64("AAECA/8=").unwrap(), [0, 1, 2, 3, 255]);
        assert_eq!(b64("").unwrap(), Vec::<u8>::new());
        assert!(b64("A*").is_none());
    }

    #[test]
    fn pixels_count_and_max() {
        // два пикселя; второй отличается на 3 по синему
        let a = json!({"w": 2, "h": 1, "rgba": "AAAA/wECAwQ="}); // 00 00 00 ff | 01 02 03 04
        let b = json!({"w": 2, "h": 1, "rgba": "AAAA/wECBgQ="}); // ... | 01 02 06 04
        assert_eq!(pix_diff(&a, &b), Some(PixDiff::Px { differ: 1, max: 3 }));
        assert_eq!(pix_diff(&a, &a), Some(PixDiff::Px { differ: 0, max: 0 }));
        assert_eq!(pix_diff(&a, &json!({"w": 1, "h": 2, "rgba": ""})), Some(PixDiff::Size));
    }

    #[test]
    fn scene_hashes_follow_layout() {
        let c = json!({
            "canvas_blind": ["a", "b"],
            "canvas_fpjs": {"geometry": {"sha256": "g"}},
            "canvas_text": {"image": {"sha256": "i"}}
        });
        let c = c.as_object().unwrap();
        assert_eq!(scene_hash(c, "canvas_blind/1").as_deref(), Some("b"));
        assert_eq!(scene_hash(c, "canvas_fpjs/geometry").as_deref(), Some("g"));
        assert_eq!(scene_hash(c, "canvas_text/image").as_deref(), Some("i"));
        assert_eq!(scene_hash(c, "canvas_blind/5"), None);
    }

    #[test]
    fn cell_texts() {
        assert_eq!(cell(Some(true), None), "совпал");
        assert_eq!(cell(Some(false), Some(PixDiff::Px { differ: 7, max: 2 })), "не совпал (7 px, макс 2)");
        assert_eq!(cell(Some(false), None), "не совпал (пикселей эталона нет)");
    }
}
