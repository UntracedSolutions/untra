//! Ворота `./x fp` (ADR 066): вычисляемый отпечаток — canvas 2D, WebGL, офлайн-аудио, замеры текста,
//! шрифты — побайтно как у Chrome на той же платформе. Эталон `reference/linux-x64/chrome-<версия>/fp.json`
//! снимает `./x collect fp`: три прогона свежего Chrome, расходящиеся компоненты — в `unstable`.
//! Компонент без эталона, с ошибкой, нестабильный или несовпавший — красный; допуск только по ADR.

use crate::brands;
use crate::fpcol;
use crate::winexe::{foreign_exe, native_path};
use crate::collect::{self, cfg, diff, pretty, sha_hex};
use crate::{root, untra_bin, Out};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const FP_JS: &str = include_str!("../collect/fp.js");
const PLATFORM: &str = "linux-x64"; // единственная платформа, где `collect fp` снимает эталон
/// Ошибка fp.js, когда эталонный Chrome не дал контекст: значения в эталоне нет.
const NO_CONTEXT: &str = "getContext вернул null";
const RUNS: usize = 3;

/// Закрытый список платформ эталона.
const PLATFORMS: [&str; 2] = ["linux-x64", "windows-x64"];

/// Платформа ворот: `UNTRA_GATE_PLATFORM` (пустая строка — как отсутствие), по умолчанию — платформа
/// ворот хоста (на Mac — `windows-x64`, ADR 148), как у `./x net` (`collect::gate_platform`); значение вне закрытого списка — ошибка.
fn platform_from(env: Option<&str>, default: &str) -> Result<String, String> {
    let p = env.filter(|v| !v.is_empty()).unwrap_or(default);
    if PLATFORMS.contains(&p) {
        Ok(p.to_string())
    } else {
        Err(format!("неизвестная платформа «{p}»; допустимы: {}", PLATFORMS.join(", ")))
    }
}

fn gate_platform() -> Result<String, String> {
    // collect::gate_platform уже учитывает UNTRA_GATE_PLATFORM и платформу хоста
    platform_from(None, &collect::gate_platform())
}

fn ref_dir(platform: &str, version: &str) -> PathBuf {
    root().join("reference").join(platform).join(format!("chrome-{version}"))
}

fn meta_script_sha(dir: &Path) -> Option<String> {
    let m: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).ok()?).ok()?;
    m["fp_script_sha256"].as_str().map(str::to_string)
}

/// Компоненты untra, которых нет в эталоне.
fn unknown_components(want: &Map<String, Value>, got: &Map<String, Value>) -> Vec<String> {
    got.keys().filter(|k| !want.contains_key(*k)).cloned().collect()
}

fn components(text: &str, who: &str) -> Result<Map<String, Value>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{who}: не JSON: {e}"))?;
    v["components"].as_object().cloned().ok_or(format!("{who}: нет components"))
}

/// Сводит прогоны: компоненты первого прогона и имена тех, что разошлись хотя бы в одном.
fn merge(runs: &[Map<String, Value>]) -> (Map<String, Value>, Vec<String>) {
    let first = runs[0].clone();
    let mut unstable: Vec<String> = first
        .iter()
        .filter(|(k, v)| runs[1..].iter().any(|r| r.get(*k) != Some(*v)))
        .map(|(k, _)| k.clone())
        .collect();
    unstable.sort();
    (first, unstable)
}

/// Ключи Chrome класса GPU (для nvidia-graphite — без ключей, как нынешний эталон).
pub(crate) fn class_flags(class: &str) -> Vec<&'static str> {
    fpcol::CLASSES.iter().find(|c| c.0 == class).map_or_else(Vec::new, |c| c.1.split_whitespace().collect())
}

/// Проба WebGL: реальные (UNMASKED_*) GL_VENDOR/GL_RENDERER; `null`, если контекста нет.
const GL_PROBE: &str = "(() => { const gl = document.createElement('canvas').getContext('webgl'); if (!gl) return JSON.stringify(null); const d = gl.getExtension('WEBGL_debug_renderer_info'); return JSON.stringify(d ? { vendor: gl.getParameter(d.UNMASKED_VENDOR_WEBGL), renderer: gl.getParameter(d.UNMASKED_RENDERER_WEBGL) } : null); })()";

/// `collect fp pixels [класс]`: пиксели сцен canvas одним прогоном Chrome в `fp-pixels.json` каталога
/// класса; в meta.json — sha256 файла и класс. Ключи Chrome — по классу.
fn collect_pixels(out: &mut Out, c: &collect::Cfg, dir: &std::path::Path, class: &str) -> bool {
    let script = format!("globalThis.__FP_PIXELS = true;\n{FP_JS}");
    let flags = class_flags(class);
    let (text, product) = match collect::eval_in_chrome_args(c, &script, 120, &flags) {
        Ok(r) => r,
        Err(e) => {
            out.line(format!("пиксели: {e}"));
            return false;
        }
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        out.line("пиксели: вывод Chrome не JSON");
        return false;
    };
    if !v["pixels"].as_object().is_some_and(|m| m.len() == fpcol::scene_names().len()) {
        out.line("пиксели: в выводе нет всех сцен");
        return false;
    }
    let doc = json!({ "chrome": product, "class": class, "flags": flags, "pixels": v["pixels"] });
    let text = pretty(&doc);
    let meta_path = dir.join("meta.json");
    let Ok(mut meta) = std::fs::read_to_string(&meta_path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
    else {
        out.line(format!("нет {}: сначала ./x collect fp {class}", meta_path.display()));
        return false;
    };
    meta["files"]["fp-pixels.json"] = json!(sha_hex(text.as_bytes()));
    meta["gpu_class"] = json!(class);
    if let Err(e) = std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(dir.join("fp-pixels.json"), &text))
        .and_then(|_| std::fs::write(&meta_path, pretty(&meta)))
    {
        out.line(format!("запись fp-pixels.json/meta.json: {e}"));
        return false;
    }
    out.line(format!("записано: {} ({} сцен)", dir.join("fp-pixels.json").display(), fpcol::scene_names().len()));
    true
}

/// `collect fp [класс]` — полный эталон fp класса GPU (три прогона); `collect fp pixels [класс]` — пиксели.
/// Класс по умолчанию — нынешний (nvidia-graphite, каталог эталона). Остальные классы пишутся в
/// `gpu/<класс>/` с собственным meta.json: класс, ключи Chrome, GL_VENDOR/GL_RENDERER, бэкенд Skia.
pub fn collect_fp(out: &mut Out, args: &[String]) -> bool {
    // эталон Windows (ADR 076) снимается в свой каталог; иначе — только linux-x64
    let win = collect::collect_windows();
    if !win && collect::gate_platform() != PLATFORM {
        out.line(format!("collect fp: только {PLATFORM} (UNTRA_GATE_PLATFORM={PLATFORM})"));
        return false;
    }
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let pixels = args.first().map(String::as_str) == Some("pixels");
    let class = args.get(usize::from(pixels)).map_or(fpcol::CLASSES[0].0, String::as_str);
    if !fpcol::is_class(class) {
        out.line(format!("collect fp: нет класса GPU «{class}»"));
        return false;
    }
    if class != fpcol::CLASSES[0].0 && !win {
        out.line("collect fp: классы GPU, кроме нынешнего, снимаются только для windows-x64");
        return false;
    }
    let base = if win { collect::ref_dir(&c.version) } else { ref_dir(PLATFORM, &c.version) };
    let dir = fpcol::class_dir(&base, class);
    if pixels {
        return collect_pixels(out, &c, &dir, class);
    }
    let flags = class_flags(class);
    let mut runs = Vec::new();
    let mut product = String::new();
    for i in 1..=RUNS {
        match collect::eval_in_chrome_args(&c, FP_JS, 120, &flags).and_then(|(t, p)| Ok((components(&t, "Chrome")?, p))) {
            Ok((m, p)) => {
                runs.push(m);
                product = p;
            }
            Err(e) => {
                out.line(format!("прогон {i}: {e}"));
                return false;
            }
        }
    }
    let Ok(mut meta) = std::fs::read_to_string(base.join("meta.json"))
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
    else {
        out.line("нет meta.json: сначала ./x collect values");
        return false;
    };
    if meta["chrome_product"] != json!(product) {
        out.line(format!("Chrome {product}, а эталон снят с {}", meta["chrome_product"]));
        return false;
    }
    let (comps, unstable) = merge(&runs);
    let text = pretty(&json!({ "runs": RUNS, "components": comps, "unstable": unstable }));
    if class == fpcol::CLASSES[0].0 {
        meta["files"]["fp.json"] = json!(sha_hex(text.as_bytes()));
        meta["fp_script_sha256"] = json!(sha_hex(FP_JS.as_bytes()));
    } else {
        // что отдавал стек: реальные GL_VENDOR/GL_RENDERER и бэкенд ANGLE; для AMD — убеждаемся, что карта та
        let gl = match collect::eval_in_chrome_args(&c, GL_PROBE, 60, &flags) {
            Ok((t, _)) => serde_json::from_str::<Value>(&t).unwrap_or(Value::Null),
            Err(e) => {
                out.line(format!("проба WebGL: {e}"));
                return false;
            }
        };
        let renderer = gl["renderer"].as_str().unwrap_or("");
        if class == "amd-graphite" && !renderer.contains("AMD") {
            out.line(format!("amd-graphite: GL_RENDERER «{renderer}» — не AMD, эталон не записан"));
            return false;
        }
        let skia = fpcol::CLASSES.iter().find(|x| x.0 == class).map_or("", |x| x.2);
        meta = json!({
            "chrome_product": product,
            "chrome_version": c.version,
            "gpu_class": class,
            "chrome_flags": flags,
            "gl": {
                "GL_VENDOR": gl["vendor"],
                "GL_RENDERER": gl["renderer"],
                "angle_backend": collect::angle_backend(renderer),
            },
            "skia_backend": skia,
            "skia_backend_source": "chrome://gpu, logs/fp-gpu-probe2-0812.md",
            "fp_script_sha256": sha_hex(FP_JS.as_bytes()),
            "files": { "fp.json": sha_hex(text.as_bytes()) },
            "os": meta["os"],
            "os_version": meta["os_version"],
            "arch": meta["arch"],
        });
    }
    if let Err(e) = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(dir.join("fp.json"), &text))
        .and_then(|_| std::fs::write(dir.join("meta.json"), pretty(&meta)))
    {
        out.line(format!("запись эталона: {e}"));
        return false;
    }
    out.line(format!(
        "записано: {} ({} компонентов, нестабильных {})",
        dir.join("fp.json").display(),
        comps.len(),
        unstable.len()
    ));
    for k in &unstable {
        out.line(format!("  нестабилен в Chrome: {k}"));
    }
    true
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        None | Some("linux") => run(out, None),
        Some("holdout") => crate::fp_holdout::gate(out, &args[1..]),
        Some(c) if fpcol::is_class(c) => run(out, Some(c)),
        Some(o) => {
            let names: Vec<&str> = fpcol::CLASSES.iter().map(|c| c.0).collect();
            out.line(format!("fp {o}: нет такого класса GPU; есть: {} (платформа — UNTRA_GATE_PLATFORM)", names.join(", ")));
            false
        }
    }
}

/// Ворота зелёные, только когда совпали все компоненты: «не сравнено» и красные зелёными не делают.
fn all_green(ok: usize, total: usize) -> bool {
    total > 0 && ok == total
}

/// Итог сравнения одного компонента.
#[derive(Debug, PartialEq)]
enum Verdict {
    Match,
    /// В эталоне значения нет (null / контекст не создан): не совпадение и не расхождение.
    NotCompared(Vec<String>),
    Red(String),
}

/// Пути листьев эталона, снятых пустыми (`null`).
fn null_paths(v: &Value, path: &str, acc: &mut Vec<String>) {
    match v {
        Value::Null => acc.push(path.to_string()),
        Value::Object(m) => m.iter().for_each(|(k, x)| null_paths(x, &format!("{path}/{k}"), acc)),
        Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| null_paths(x, &format!("{path}/{i}"), acc)),
        _ => {}
    }
}

fn verdict(name: &str, want: &Value, got: Option<&Value>, unstable: &[Value]) -> Verdict {
    let no_context = want.get("error").and_then(Value::as_str) == Some(NO_CONTEXT);
    if let Some(e) = want.get("error")
        && !no_context
    {
        return Verdict::Red(format!("ошибка в эталоне Chrome: {e}"));
    }
    if unstable.iter().any(|u| u == name) {
        return Verdict::Red("нестабилен в Chrome (нужен ADR допуска)".into());
    }
    let Some(got) = got else {
        return Verdict::Red("нет в выводе untra".into());
    };
    if no_context {
        // нечего сравнивать только если и у untra контекста нет; иначе значение есть, эталона нет — расхождение
        return if got.get("error").and_then(Value::as_str) == Some(NO_CONTEXT) {
            Verdict::NotCompared(vec![name.to_string()])
        } else {
            Verdict::Red("в эталоне нет значения (getContext вернул null), у untra оно есть".into())
        };
    }
    if let Some(e) = got.get("error") {
        return Verdict::Red(format!("ошибка: {e}"));
    }
    let mut acc = Vec::new();
    diff(want, got, "", &mut acc);
    if !acc.is_empty() {
        let shown: Vec<&str> = acc.iter().take(3).map(String::as_str).collect();
        return Verdict::Red(format!("расходится {} ({})", acc.len(), shown.join(" ")));
    }
    // расхождений нет: пустые (null) листья эталона совпали с пустыми у untra — сравнивать было нечего
    let mut blank = Vec::new();
    null_paths(want, "", &mut blank);
    if blank.is_empty() {
        Verdict::Match
    } else {
        Verdict::NotCompared(blank.iter().map(|p| format!("{name}{p}")).collect())
    }
}

/// Профиль прогона для класса GPU: у класса не nogpu — пример `<platform>-cft157-ref-<класс>.json`
/// (основной профиль плюс блок `gpu_class`); у nogpu и у класса без примера — основной профиль.
fn class_profile(platform: &str, class: &str, base: &std::path::Path) -> std::path::PathBuf {
    if class == "nogpu" {
        return base.to_path_buf();
    }
    let p = root().join("crates/profile/examples").join(format!("{platform}-cft157-ref-{class}.json"));
    if p.exists() { p } else { base.to_path_buf() }
}

/// Прогон fp.html в untra с профилем: компоненты и пиксели; `Err` — строки для вывода.
fn run_untra(platform: &str, profile: &std::path::Path) -> Result<(Map<String, Value>, Value), Vec<String>> {
    run_untra_show(platform, profile, None)
}

/// Имена компонентов, которые с окном `--show` отличаются от запуска без него (`./x sites show`).
pub(crate) fn show_diff(dump: &std::path::Path) -> Result<Vec<String>, String> {
    let platform = gate_platform()?;
    let profile = root().join("crates/profile/examples").join(format!("{platform}-cft157-ref.json"));
    let run = |d| run_untra_show(&platform, &profile, d).map_err(|e| e.join(" "));
    let (plain, plain_px) = run(None)?;
    let (shown, shown_px) = run(Some(dump))?;
    let mut diff: Vec<String> = plain.iter().filter(|(k, v)| shown.get(*k) != Some(v)).map(|(k, _)| k.clone()).collect();
    diff.extend(shown.keys().filter(|k| !plain.contains_key(*k)).cloned());
    if plain_px != shown_px {
        diff.push("пиксели".into());
    }
    Ok(diff)
}

fn run_untra_show(platform: &str, profile: &std::path::Path, dump: Option<&std::path::Path>) -> Result<(Map<String, Value>, Value), Vec<String>> {
    let bin = untra_bin();
    let foreign = foreign_exe(&bin);
    let path = |p: &std::path::Path| native_path(p, foreign).map_err(|e| vec![e]);
    let mut cmd = Command::new(&bin);
    cmd.arg("run").arg(path(&root().join("harness/pages/fp.html"))?);
    if let Some(d) = dump {
        crate::sites::show::with_show(&mut cmd, d);
    }
    let o = cmd
        .args(["--url", "http://127.0.0.1/fp.html", "--profile"])
        .arg(path(profile)?)
        .arg("--eval")
        .arg(format!("globalThis.__FP_PIXELS = true;\n{FP_JS}"))
        .env("UNTRA_GATE_PLATFORM", platform)
        .output();
    match o {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let px = serde_json::from_str::<Value>(text.trim_end()).map(|v| v["pixels"].clone()).unwrap_or(Value::Null);
            components(text.trim_end(), "untra").map(|c| (c, px)).map_err(|e| vec![e])
        }
        Ok(o) => {
            let mut v = vec![format!("untra run ({}): ошибка", profile.display())];
            v.extend(crate::tail(&String::from_utf8_lossy(&o.stderr), 5).into_iter().map(|l| format!("  {l}")));
            Err(v)
        }
        Err(e) => Err(vec![format!("запуск untra: {e}")]),
    }
}

/// `class` — класс GPU эталона, по которому считается код возврата (без аргумента — основной класс платформы:
/// nogpu для windows-x64, решение №54 п.6); без аргумента остальные классы печатаются после него.
fn run(out: &mut Out, class: Option<&str>) -> bool {
    let platform = match gate_platform() {
        Ok(p) => p,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let platform = platform.as_str();
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let primary = class.unwrap_or_else(|| fpcol::default_class(platform));
    let primary_dir = fpcol::class_dir(&ref_dir(platform, &c.version), primary);
    let Ok(want) = std::fs::read_to_string(primary_dir.join("fp.json")) else {
        out.line(format!("нет эталона {platform}/{primary}/fp.json: ./x collect fp на этой платформе"));
        return false;
    };
    let Ok(want) = serde_json::from_str::<Value>(&want) else {
        out.line("эталон fp.json: не JSON");
        return false;
    };
    let (Some(comps), Some(unstable)) = (want["components"].as_object(), want["unstable"].as_array()) else {
        out.line("эталон fp.json: нет components или unstable");
        return false;
    };
    // бренды: ожидание из профиля прогона (решение №34); остальное — побайтно
    let profile = root().join("crates/profile/examples").join(format!("{platform}-cft157-ref.json"));
    let want_brands = match brands::Expect::from_profile(&profile) {
        Ok(e) => e,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    out.line(want_brands.line());
    let mut comps = comps.clone();
    comps.values_mut().for_each(|v| want_brands.expect_ua_data(v));
    let comps = &comps;
    let primary_profile = class_profile(platform, primary, &profile);
    if primary != "nogpu" && primary_profile == profile {
        out.line(format!("класс {primary}: профиля класса для {platform} нет — нарисован основным профилем (nogpu)"));
    }
    let (got, got_px) = match run_untra(platform, &primary_profile) {
        Ok(r) => r,
        Err(e) => {
            for l in e {
                out.line(l);
            }
            return false;
        }
    };
    if meta_script_sha(&ref_dir(platform, &c.version)).is_some_and(|h| h != sha_hex(FP_JS.as_bytes())) {
        out.line("предупреждение: fp_script_sha256 эталона не равен harness/collect/fp.js — сверяются только компоненты эталона, новые — красные");
    }
    // компонент, который fp.js отдаёт, а эталон не знает, сравнить не с чем — не зелёный
    let unknown = unknown_components(comps, &got);
    for k in &unknown {
        out.line(format!("  {k}: КРАСНЫЙ — нет в эталоне (переснять ./x collect fp)"));
    }
    let (mut ok, mut skipped) = (0, 0);
    for (k, w) in comps {
        match verdict(k, w, got.get(k), unstable) {
            Verdict::Match => {
                ok += 1;
                out.line(format!("  {k}: совпадает"));
            }
            Verdict::NotCompared(fields) => {
                for f in fields {
                    skipped += 1;
                    out.line(format!("не сравнено: {f} — в эталоне нет значения"));
                }
            }
            Verdict::Red(r) => {
                out.line(format!("  {k}: КРАСНЫЙ — {r}"));
            }
        }
    }
    out.line(format!(
        "fp {platform}: совпало {ok}/{}, не сравнено {skipped}",
        comps.len()
    ));
    let green = all_green(ok, comps.len()) && unknown.is_empty();
    // вторая колонка и пиксели — только печать, на код возврата не влияют; после старых строк
    // (их разбирает ratchet_win по первому вхождению)
    print_classes(out, platform, &ref_dir(platform, &c.version), (primary, class.is_some()), comps, (&got, &got_px), &profile);
    // зелёный только когда совпали все компоненты; «не сравнено» зелёным не делает
    green
}

/// Пиксели эталона из `<файл>` рядом с fp.json (`./x collect fp pixels`); `Null`, если файла нет.
fn ref_pixels(dir: &std::path::Path, file: &str) -> Value {
    std::fs::read_to_string(dir.join(file))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map_or(Value::Null, |v| v["pixels"].clone())
}

/// Класс эталона: компоненты, нестабильные имена, пиксели; `None`, если fp.json класса нет.
fn load_class(base: &std::path::Path, class: &str) -> Option<(Map<String, Value>, Vec<Value>, Value)> {
    let dir = fpcol::class_dir(base, class);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("fp.json")).ok()?).ok()?;
    let unstable = v["unstable"].as_array().cloned().unwrap_or_default();
    Some((v["components"].as_object()?.clone(), unstable, ref_pixels(&dir, "fp-pixels.json")))
}

/// Счёт по классам GPU (только печать, на код возврата не влияют) и таблица сцен с пикселями.
/// `main` — основной класс (его счёт выше и идёт в ratchet); `only` — класс задан аргументом: тогда печатается только основной.
fn print_classes(
    out: &mut Out,
    platform: &str,
    base: &std::path::Path,
    (main, only): (&str, bool),
    primary: &Map<String, Value>,
    (got, got_px): (&Map<String, Value>, &Value),
    profile: &std::path::Path,
) {
    // столбец: класс, компоненты и пиксели эталона, компоненты и пиксели прогона untra с профилем этого класса
    struct Loaded<'a> {
        name: &'a str,
        comps: Map<String, Value>,
        unstable: Vec<Value>,
        px: Value,
        got: Map<String, Value>,
        got_px: Value,
    }
    let mut loaded: Vec<Loaded> = Vec::new();
    for (name, _, _) in fpcol::CLASSES {
        if only && main != name {
            continue;
        }
        if name == main {
            let px = ref_pixels(&fpcol::class_dir(base, name), "fp-pixels.json");
            loaded.push(Loaded { name, comps: primary.clone(), unstable: Vec::new(), px, got: got.clone(), got_px: got_px.clone() });
            continue;
        }
        let Some((comps, unstable, px)) = load_class(base, name) else {
            out.line(format!("класс {name}: эталона нет ({}/fp.json)", fpcol::class_dir(base, name).display()));
            continue;
        };
        // класс рисуется профилем этого класса (gpu_class), а не профилем основного
        let cp = class_profile(platform, name, profile);
        if name != "nogpu" && cp.as_path() == profile {
            out.line(format!("класс {name}: профиля класса для {platform} нет — нарисован основным профилем (nogpu)"));
        }
        let (g, gp) = match run_untra(platform, &cp) {
            Ok(r) => r,
            Err(e) => {
                for l in e {
                    out.line(format!("класс {name}: {l}"));
                }
                (Map::new(), Value::Null)
            }
        };
        loaded.push(Loaded { name, comps, unstable, px, got: g, got_px: gp });
    }
    for l in loaded.iter().filter(|l| l.name != main && !only) {
        let name = l.name;
        out.line(format!("класс {name} (только печать, порога нет):"));
        let (mut ok, mut total) = (0, 0);
        for (k, w) in &l.comps {
            total += 1;
            match verdict(k, w, l.got.get(k), &l.unstable) {
                Verdict::Match => {
                    ok += 1;
                    out.line(format!("{name} {k}: совпадает"));
                }
                Verdict::NotCompared(_) => out.line(format!("{name} {k}: не сравнено")),
                Verdict::Red(r) => out.line(format!("{name} {k}: КРАСНЫЙ — {r}")),
            }
        }
        out.line(format!("fp {platform} класс {name}: одинаковых {ok}/{total} компонентов"));
    }
    if loaded.iter().any(|l| l.px.is_null()) {
        out.line("пиксели эталона: у части классов нет (fp-pixels.json) — только хеши; снять: ./x collect fp pixels");
    }
    let cols: Vec<fpcol::Col> = loaded
        .iter()
        .map(|l| fpcol::Col { name: l.name, comps: &l.comps, px: &l.px, got: &l.got, got_px: &l.got_px })
        .collect();
    for l in fpcol::scene_lines(&cols) {
        out.line(l);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn component_unknown_to_reference_is_reported() {
        let want: Map<String, Value> = serde_json::from_str(r#"{"a":1}"#).unwrap();
        let got: Map<String, Value> = serde_json::from_str(r#"{"a":1,"b":2}"#).unwrap();
        assert_eq!(unknown_components(&want, &got), vec!["b".to_string()]);
        assert!(unknown_components(&got, &want).is_empty());
    }

    use super::*;

    fn m(v: Value) -> Map<String, Value> {
        v.as_object().cloned().expect("объект")
    }

    #[test]
    fn merge_marks_components_differing_between_runs() {
        let runs = [
            m(json!({"a": 1, "b": {"x": 1}, "c": [1]})),
            m(json!({"a": 1, "b": {"x": 2}, "c": [1]})),
            m(json!({"a": 1, "b": {"x": 1}, "c": [2]})),
        ];
        let (comps, unstable) = merge(&runs);
        assert_eq!(comps.len(), 3);
        assert_eq!(unstable, ["b", "c"]);
    }

    #[test]
    fn verdict_is_red_unless_exact() {
        let w = json!({"sha": "aa", "n": 1});
        let red = |v: Verdict| matches!(v, Verdict::Red(_));
        assert_eq!(verdict("a", &w, Some(&json!({"sha": "aa", "n": 1})), &[]), Verdict::Match);
        assert!(red(verdict("a", &w, Some(&json!({"sha": "ab", "n": 1})), &[])));
        assert!(red(verdict("a", &w, None, &[])));
        assert!(red(verdict("a", &w, Some(&json!({"error": "x"})), &[])));
        assert!(red(verdict("a", &w, Some(&w), &[json!("a")])));
        assert!(red(verdict("a", &json!({"error": "x"}), Some(&w), &[])));
    }

    #[test]
    fn empty_reference_with_value_in_untra_is_red() {
        let none = json!({"error": NO_CONTEXT});
        // эталон пуст, у untra значение — красное
        assert!(matches!(verdict("webgl", &none, Some(&json!({"x": 1})), &[]), Verdict::Red(_)));
        // пусто с обеих сторон — не сравнено
        assert_eq!(verdict("webgl", &none, Some(&none), &[]), Verdict::NotCompared(vec!["webgl".into()]));
        // пустой лист эталона, у untra реальное значение — красное, не вырезается
        let w = json!({"image": null, "sha": "aa"});
        assert!(matches!(verdict("c", &w, Some(&json!({"image": {"len": 1}, "sha": "aa"})), &[]), Verdict::Red(_)));
        assert!(matches!(verdict("c", &json!(null), Some(&json!({"x": 1})), &[]), Verdict::Red(_)));
        // оба пусты, остальное совпало — не сравнено
        assert_eq!(
            verdict("c", &w, Some(&json!({"image": null, "sha": "aa"})), &[]),
            Verdict::NotCompared(vec!["c/image".into()])
        );
        assert!(matches!(verdict("c", &w, Some(&json!({"image": null, "sha": "bb"})), &[]), Verdict::Red(_)));
    }

    #[test]
    fn not_compared_is_not_green() {
        assert!(all_green(8, 8));
        assert!(!all_green(6, 8), "два «не сравнено» зелёными не считаются");
        assert!(!all_green(0, 0));
    }

    #[test]
    fn platform_is_closed_list() {
        assert_eq!(platform_from(None, "linux-x64").unwrap(), "linux-x64");
        assert_eq!(platform_from(Some(""), "windows-x64").unwrap(), "windows-x64");
        // эталона macOS нет (ADR 148)
        assert!(platform_from(Some("macos-arm64"), "linux-x64").is_err());
        assert_eq!(platform_from(Some("windows-x64"), "linux-x64").unwrap(), "windows-x64");
        assert!(platform_from(Some("windows"), "linux-x64").is_err());
        assert!(platform_from(None, "freebsd-x64").is_err());
    }
}
