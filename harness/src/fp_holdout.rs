//! `./x fp holdout`: отложенные сцены canvas 2D для приёмки правил класса GPU (решение №50 п.4).
//! Сцены строит `harness/collect/fp_holdout.js` из зерна (не из fp.js); `collect` снимает их пиксели в
//! Chrome Windows нужного класса карты в `reference/windows-x64/holdout/<класс>-seed<N>.json`, прогон
//! сравнивает те же сцены в untra попиксельно. Зерно — только здесь, продукт случайности не получает.

use crate::collect::{self, cfg, pretty};
use crate::{root, untra_bin, Out};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

const JS: &str = include_str!("../collect/fp_holdout.js");
const PLATFORM: &str = "windows-x64";
const DEFAULT_SEED: u64 = 1;
const DEFAULT_COUNT: u64 = 60;

/// Класс карты и ключи Chrome, которыми он выбирается (fp-gpu-probe2-0812).
const CLASSES: [(&str, &[&str]); 3] = [
    ("nvidia-graphite", &[]),
    ("amd-graphite", &["--force_low_power_gpu"]),
    ("nogpu", &["--disable-gpu"]),
];

fn flags_of(class: &str) -> Option<&'static [&'static str]> {
    CLASSES.iter().find(|(n, _)| *n == class).map(|(_, f)| *f)
}

/// Соответствует ли строка UNMASKED_RENDERER классу (защита от снимка не той картой).
fn renderer_fits(class: &str, gpu: Option<&str>) -> bool {
    let g = gpu.unwrap_or("");
    let nv = g.contains("NVIDIA");
    let amd = g.contains("AMD") || g.contains("Radeon");
    match class {
        "nvidia-graphite" => nv,
        "amd-graphite" => amd,
        _ => !nv && !amd,
    }
}

fn dir() -> PathBuf {
    root().join("reference").join(PLATFORM).join("holdout")
}

fn file(class: &str, seed: u64) -> PathBuf {
    dir().join(format!("{class}-seed{seed}.json"))
}

// ---------- base64 и сжатие ----------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                s.push(B64[((n >> (18 - 6 * k)) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for ch in s.bytes().filter(|c| *c != b'=') {
        let v = B64.iter().position(|c| *c == ch).ok_or("base64: недопустимый символ")?;
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Сжатие: серии одинаковых пикселей RGBA — байт длины серии (1..=255) и сам пиксель.
fn pack(px: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut it = px.as_chunks::<4>().0.iter().peekable();
    while let Some(p) = it.next() {
        let mut n = 1u8;
        while n < 255 && it.peek() == Some(&p) {
            it.next();
            n += 1;
        }
        out.push(n);
        out.extend_from_slice(p);
    }
    out
}

fn unpack(z: &[u8]) -> Result<Vec<u8>, String> {
    if !z.len().is_multiple_of(5) {
        return Err("сжатые пиксели: длина не кратна 5".into());
    }
    let mut out = Vec::new();
    for c in z.as_chunks::<5>().0.iter() {
        for _ in 0..c[0] {
            out.extend_from_slice(&c[1..]);
        }
    }
    Ok(out)
}

// ---------- сцены ----------

struct Scene {
    cls: String,
    w: usize,
    h: usize,
    px: Vec<u8>,
}

/// Подставляет зерно и число сцен перед скриптом.
fn script(seed: u64, count: u64) -> String {
    format!("var __HOLDOUT_SEED={seed};var __HOLDOUT_COUNT={count};\n{JS}")
}

fn parse_scenes(text: &str, who: &str) -> Result<(Value, Vec<Scene>), String> {
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("{who}: вывод не JSON: {e}"))?;
    let arr = v["scenes"].as_array().ok_or(format!("{who}: нет scenes"))?;
    let mut scenes = Vec::new();
    for s in arr {
        if let Some(e) = s.get("error") {
            return Err(format!("{who}: сцена {} — ошибка {e}", s["i"]));
        }
        let px = b64_decode(s["px"].as_str().ok_or(format!("{who}: сцена без px"))?)?;
        let (w, h) = (s["w"].as_u64().unwrap_or(0) as usize, s["h"].as_u64().unwrap_or(0) as usize);
        if px.len() != w * h * 4 {
            return Err(format!("{who}: сцена {}: {} байт вместо {}", s["i"], px.len(), w * h * 4));
        }
        scenes.push(Scene { cls: s["cls"].as_str().unwrap_or("?").to_string(), w, h, px });
    }
    Ok((v, scenes))
}

// ---------- сравнение ----------

#[derive(Debug, PartialEq)]
struct Diff {
    pixels: usize,
    max_dev: u8,
}

fn compare(want: &[u8], got: &[u8]) -> Diff {
    let mut d = Diff { pixels: 0, max_dev: 0 };
    for (a, b) in want.as_chunks::<4>().0.iter().zip(got.as_chunks::<4>().0) {
        let m = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        if m > 0 {
            d.pixels += 1;
            d.max_dev = d.max_dev.max(m);
        }
    }
    d
}

// ---------- команды ----------

struct Args {
    class: String,
    seed: u64,
    count: u64,
    report: Option<PathBuf>,
}

fn parse_args(a: &[String]) -> Result<Args, String> {
    let (mut class, mut seed, mut count, mut report) = (None, DEFAULT_SEED, DEFAULT_COUNT, None);
    let mut it = a.iter();
    while let Some(k) = it.next() {
        let v = it.next().ok_or(format!("у {k} нет значения"))?;
        let num = |v: &str| v.parse::<u64>().map_err(|_| format!("{k}: не число «{v}»"));
        match k.as_str() {
            "--class" => class = Some(v.clone()),
            "--seed" => seed = num(v)?,
            "--count" => count = num(v)?,
            "--report" => report = Some(PathBuf::from(v)),
            _ => return Err(format!("неизвестный ключ {k}")),
        }
    }
    let class = class.ok_or("нужен --class <nvidia-graphite|amd-graphite|nogpu>")?;
    if flags_of(&class).is_none() {
        return Err(format!("класс «{class}» неизвестен; есть: nvidia-graphite amd-graphite nogpu"));
    }
    if count == 0 {
        return Err("--count должен быть больше нуля".into());
    }
    Ok(Args { class, seed, count, report })
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let r = match args.first().map(String::as_str) {
        Some("collect") => parse_args(&args[1..]).and_then(|a| collect_cmd(out, &a)),
        _ => parse_args(args).and_then(|a| run_cmd(out, &a)),
    };
    match r {
        Ok(ok) => ok,
        Err(e) => {
            out.line(format!("fp holdout: {e}"));
            out.line("fp holdout collect --class X --seed N --count K | fp holdout --class X [--seed N] [--report файл]");
            false
        }
    }
}

fn collect_cmd(out: &mut Out, a: &Args) -> Result<bool, String> {
    if !collect::collect_windows() {
        return Err("снимать только Chrome Windows: UNTRA_COLLECT_PLATFORM=windows-x64 ./x fp holdout collect …".into());
    }
    let c = cfg()?;
    let flags = flags_of(&a.class).unwrap_or(&[]);
    let (s, product) = collect::eval_in_chrome_args(&c, &script(a.seed, a.count), 300, flags)?;
    let (v, scenes) = parse_scenes(&s, "Chrome")?;
    let gpu = v["gpu"].as_str();
    if !renderer_fits(&a.class, gpu) {
        return Err(format!("Chrome дал GPU {gpu:?}, а класс {}: флаги не выбрали нужную карту", a.class));
    }
    let list: Vec<Value> = scenes
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"i": i, "cls": s.cls, "w": s.w, "h": s.h, "z": b64_encode(&pack(&s.px))}))
        .collect();
    let mut meta = Map::new();
    meta.insert("class".into(), json!(a.class));
    meta.insert("seed".into(), json!(a.seed));
    meta.insert("count".into(), json!(a.count));
    meta.insert("chrome".into(), json!(product));
    meta.insert("flags".into(), json!(flags));
    meta.insert("gpu".into(), json!(gpu));
    meta.insert("script_sha256".into(), json!(collect::sha_hex(JS.as_bytes())));
    meta.insert("format".into(), json!("z = base64 серий [n(1..255), r, g, b, a] по пикселям getImageData"));
    meta.insert("scenes".into(), Value::Array(list));
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let path = file(&a.class, a.seed);
    std::fs::write(&path, pretty(&Value::Object(meta))).map_err(|e| format!("{}: {e}", path.display()))?;
    out.line(format!("holdout {}: {} сцен, GPU {}, записано {}", a.class, scenes.len(), gpu.unwrap_or("-"), path.display()));
    Ok(true)
}

fn load(a: &Args) -> Result<(Value, Vec<Scene>), String> {
    let path = file(&a.class, a.seed);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("нет каталога эталонов {}: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut scenes = Vec::new();
    for s in v["scenes"].as_array().ok_or("в каталоге нет scenes")? {
        let px = unpack(&b64_decode(s["z"].as_str().ok_or("сцена без z")?)?)?;
        let (w, h) = (s["w"].as_u64().unwrap_or(0) as usize, s["h"].as_u64().unwrap_or(0) as usize);
        if px.len() != w * h * 4 {
            return Err(format!("сцена {}: размер пикселей не сходится", s["i"]));
        }
        scenes.push(Scene { cls: s["cls"].as_str().unwrap_or("?").to_string(), w, h, px });
    }
    Ok((v, scenes))
}

/// Профиль untra для класса: свой `windows-x64-cft157-<класс>.json`, если лежит рядом, иначе
/// эталонный с подменённым только `gpu_class` (замер; во временном файле `tmp`).
fn profile_for(class: &str, examples: &std::path::Path, tmp: &std::path::Path) -> Result<(PathBuf, &'static str), String> {
    let own = examples.join(format!("{PLATFORM}-cft157-{class}.json"));
    if own.exists() {
        return Ok((own, "профиль класса"));
    }
    let base = examples.join(format!("{PLATFORM}-cft157-ref.json"));
    let text = std::fs::read_to_string(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    let mut v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", base.display()))?;
    if v.get("gpu_class").is_none() {
        // схема этой ветки gpu_class не знает (он приходит с s/fp-gpu-math): замер идёт нынешним профилем
        return Ok((base, "gpu_class в схеме нет, эталонный профиль без подмены"));
    }
    let backend = if class == "nogpu" { "cpu" } else { "graphite" };
    let obj = v.as_object_mut().ok_or("профиль не объект")?;
    let g = obj.get_mut("gpu_class").ok_or("gpu_class")?;
    if !g.is_object() {
        *g = json!({});
    }
    g["name"] = json!(class);
    g["backend"] = json!(backend);
    std::fs::write(tmp, pretty(&v)).map_err(|e| format!("{}: {e}", tmp.display()))?;
    Ok((tmp.to_path_buf(), "gpu_class из --class"))
}

fn run_untra_scenes(class: &str, seed: u64, count: u64) -> Result<(Vec<Scene>, &'static str), String> {
    let tmp = std::env::temp_dir().join(format!("untra-holdout-{}-{class}.json", std::process::id()));
    let (profile, how) = profile_for(class, &root().join("crates/profile/examples"), &tmp)?;
    let o = Command::new(untra_bin())
        .arg("run")
        .arg(root().join("harness/pages/fp.html"))
        .args(["--url", "http://127.0.0.1/fp.html", "--profile"])
        .arg(&profile)
        .arg("--eval")
        .arg(script(seed, count))
        .env("UNTRA_GATE_PLATFORM", PLATFORM)
        .output()
        .map_err(|e| format!("запуск untra: {e}"))?;
    let _ = std::fs::remove_file(&tmp);
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        let tail: Vec<&str> = err.lines().rev().take(5).collect();
        return Err(format!("untra run: ошибка: {}", tail.join(" | ")));
    }
    parse_scenes(&String::from_utf8_lossy(&o.stdout), "untra").map(|(_, s)| (s, how))
}

#[derive(Default)]
struct ClassTotal {
    scenes: usize,
    exact: usize,
    pixels: usize,
    all: usize,
    max_dev: u8,
}

/// Эталон снят другой версией страницы сцен: сравнение было бы бессмысленным.
fn check_script(meta: &Value, current: &str) -> Result<(), String> {
    match meta["script_sha256"].as_str() {
        Some(h) if h == current => Ok(()),
        _ => Err("эталон устарел, переснять (script_sha256 в meta не совпадает с harness/collect/fp_holdout.js)".into()),
    }
}

/// Эталон без сцен дал бы 0/0 и «выполнено».
fn has_scenes(want: &[Scene]) -> Result<(), String> {
    if want.is_empty() { Err("эталон без сцен: сравнивать не с чем".into()) } else { Ok(()) }
}

fn run_cmd(out: &mut Out, a: &Args) -> Result<bool, String> {
    let (meta, want) = load(a)?;
    check_script(&meta, &collect::sha_hex(JS.as_bytes()))?;
    has_scenes(&want)?;
    let count = want.len() as u64;
    let (got, how) = run_untra_scenes(&a.class, meta["seed"].as_u64().unwrap_or(a.seed), count)?;
    if got.len() != want.len() {
        return Err(format!("сцен у untra {}, в эталоне {}", got.len(), want.len()));
    }
    let mut table = Vec::new();
    let mut by_class: BTreeMap<String, ClassTotal> = BTreeMap::new();
    let mut total = ClassTotal::default();
    for (i, (w, g)) in want.iter().zip(&got).enumerate() {
        if (w.w, w.h, &w.cls) != (g.w, g.h, &g.cls) {
            return Err(format!("сцена {i}: размер или класс не совпали (эталон {} {}x{}, untra {} {}x{})", w.cls, w.w, w.h, g.cls, g.w, g.h));
        }
        let d = compare(&w.px, &g.px);
        table.push(format!("сцена {i:>3} {:<16} отличных пикселей {:>5}/{}, макс. отклонение {:>3}", w.cls, d.pixels, w.w * w.h, d.max_dev));
        for t in [by_class.entry(w.cls.clone()).or_default(), &mut total] {
            t.scenes += 1;
            t.exact += usize::from(d.pixels == 0);
            t.pixels += d.pixels;
            t.all += w.w * w.h;
            t.max_dev = t.max_dev.max(d.max_dev);
        }
    }
    if let Some(p) = &a.report {
        std::fs::write(p, table.join("\n") + "\n").map_err(|e| format!("{}: {e}", p.display()))?;
    }
    out.line(format!("holdout {} seed {}: {} сцен, untra против Chrome ({}); профиль untra: {how}, класс {}", a.class, a.seed, want.len(), meta["gpu"].as_str().unwrap_or("-"), a.class));
    for (c, t) in &by_class {
        out.line(format!("  {c:<16} точных сцен {}/{}, отличных пикселей {} из {}, макс. {}", t.exact, t.scenes, t.pixels, t.all, t.max_dev));
    }
    out.line(format!(
        "итого: точных сцен {}/{}, отличных пикселей {} из {} ({:.3}%), макс. отклонение {}",
        total.exact, total.scenes, total.pixels, total.all, 100.0 * total.pixels as f64 / total.all.max(1) as f64, total.max_dev
    ));
    // порогов нет: прогон — измеритель, зелёный, когда выполнен
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_reference_is_an_error() {
        assert!(has_scenes(&[]).is_err());
    }

    #[test]
    fn base64_roundtrip() {
        for n in 0..9u8 {
            let b: Vec<u8> = (0..n).map(|k| k.wrapping_mul(97)).collect();
            assert_eq!(b64_decode(&b64_encode(&b)).unwrap(), b);
        }
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_encode(b"Ma"), "TWE=");
    }

    #[test]
    fn pack_roundtrip_and_long_runs() {
        let mut px = vec![0u8; 4 * 700];
        px.extend_from_slice(&[1, 2, 3, 4, 1, 2, 3, 5]);
        let z = pack(&px);
        assert_eq!(z.len(), 5 * 5);
        assert_eq!(unpack(&z).unwrap(), px);
        assert!(unpack(&[1, 2]).is_err());
    }

    #[test]
    fn compare_counts_pixels_and_max_channel() {
        let a = [1, 2, 3, 4, 9, 9, 9, 9];
        let b = [1, 2, 3, 4, 9, 12, 9, 8];
        assert_eq!(compare(&a, &a), Diff { pixels: 0, max_dev: 0 });
        assert_eq!(compare(&a, &b), Diff { pixels: 1, max_dev: 3 });
    }

    #[test]
    fn class_must_match_renderer() {
        assert!(renderer_fits("nvidia-graphite", Some("ANGLE (NVIDIA, GeForce)")));
        assert!(!renderer_fits("amd-graphite", Some("ANGLE (NVIDIA, GeForce)")));
        assert!(renderer_fits("amd-graphite", Some("ANGLE (AMD, Radeon(TM) Graphics)")));
        assert!(renderer_fits("nogpu", Some("ANGLE (Google, SwiftShader)")));
        assert!(renderer_fits("nogpu", None));
        assert!(!renderer_fits("nogpu", Some("NVIDIA")));
    }

    #[test]
    fn stale_reference_is_an_explicit_error() {
        let m = json!({"script_sha256": "aa"});
        assert!(check_script(&m, "aa").is_ok());
        let e = check_script(&m, "bb").unwrap_err();
        assert!(e.contains("эталон устарел, переснять"));
        assert!(check_script(&json!({}), "bb").is_err());
    }

    #[test]
    fn profile_follows_class() {
        let d = std::env::temp_dir().join(format!("untra-holdout-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("windows-x64-cft157-ref.json"), r#"{"a":1,"gpu_class":{"name":"nvidia-graphite","backend":"graphite"}}"#).unwrap();
        let tmp = d.join("t.json");
        let none = d.join("none");
        std::fs::create_dir_all(&none).unwrap();
        std::fs::write(none.join("windows-x64-cft157-ref.json"), r#"{"a":1}"#).unwrap();
        let (p, how) = profile_for("nogpu", &none, &tmp).unwrap();
        assert_eq!(p, none.join("windows-x64-cft157-ref.json"));
        assert!(how.contains("без подмены"));
        let (p, how) = profile_for("nogpu", &d, &tmp).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!((p.as_path(), how), (tmp.as_path(), "gpu_class из --class"));
        assert_eq!((v["gpu_class"]["name"].as_str(), v["gpu_class"]["backend"].as_str(), v["a"].as_i64()), (Some("nogpu"), Some("cpu"), Some(1)));
        let (p, _) = profile_for("amd-graphite", &d, &tmp).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["gpu_class"]["name"], "amd-graphite");
        std::fs::write(d.join("windows-x64-cft157-nogpu.json"), "{}").unwrap();
        let (p, how) = profile_for("nogpu", &d, &tmp).unwrap();
        assert_eq!((p, how), (d.join("windows-x64-cft157-nogpu.json"), "профиль класса"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn args_are_checked() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let a = parse_args(&s(&["--class", "nogpu", "--seed", "7"])).unwrap();
        assert_eq!((a.seed, a.count), (7, DEFAULT_COUNT));
        assert!(parse_args(&s(&["--class", "intel"])).is_err());
        assert!(parse_args(&s(&["--seed", "1"])).is_err());
        assert!(parse_args(&s(&["--class", "nogpu", "--count", "0"])).is_err());
    }
}
