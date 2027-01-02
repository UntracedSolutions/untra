//! Биты NaN по архитектуре профиля (ADR 143): `untra run` с профилем windows-x64 даёт NaN x86
//! (`0xfff8…`, `0xffc00000`) в JS всех уровней, в воркере и в wasm — на хосте x86 сами по себе, на
//! aarch64 — FPCR.AH=1 (FEAT_AFP и V8 с `packaging/v8/arm64-ah-safe-fp.patch`); с профилем
//! aarch64 ([`linux_aarch64_profile`]) на aarch64 — NaN ARM (`0x7ff8…`). `Math.max(NaN, 1)` — NaN, `Math.min(-0, 0)` — -0
//! при любом профиле. Каждый запуск — свой процесс: один процесс — один профиль.
//!
//! Нет режима NaN x86 на aarch64 (нет FEAT_AFP или V8 без патча) — процесс обязан сказать об этом
//! строкой предупреждения, а без `UNTRA_ALLOW_ARCH_MISMATCH=1` — отказать (ADR 146); тогда биты x86 не проверяются (ПРОПУСК в stderr теста), а проверяется,
//! что AH не включён: биты ARM и прежняя семантика.

use std::collections::BTreeMap;
use std::process::Command;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Вычисления страницы и воркера: значения — из массива (не константы), горячий цикл проходит
/// Ignition, Sparkplug, Maglev и TurboFan; по каждой операции — все различные биты за цикл через `|`.
/// Биты сверяются на каждом круге числами, строка строится только для сменившегося значения: срок сторожа
/// (10 с реального времени) должен уходить на операции, а не на строки.
const PROBE: &str = r#"
function probe() {
  const f64 = new Float64Array(1), u32 = new Uint32Array(f64.buffer);
  const f32 = new Float32Array(1), u32s = new Uint32Array(f32.buffer);
  const dv = new DataView(new ArrayBuffer(8));
  const h = (x) => (x >>> 0).toString(16).padStart(8, '0');
  const seen = {}, last = {};
  const put = (k, s) => { (seen[k] ||= new Set()).add(s); };
  const flag = (k, b) => { if (last[k] !== b) { last[k] = b; put(k, String(b)); } };
  const pair = (k, hi, lo) => {
    const p = last[k] ||= [-1, -1];
    if (p[0] !== hi || p[1] !== lo) { p[0] = hi; p[1] = lo; put(k, h(hi) + h(lo)); }
  };
  const single = (k, w) => { if (last[k] !== w) { last[k] = w; put(k, h(w)); } };
  const bits = (k, x) => { f64[0] = x; pair(k, u32[1], u32[0]); };
  const bits32 = (k, x) => { f32[0] = x; single(k, u32s[0]); };
  const bitsDv = (k, x) => { dv.setFloat64(0, x, true); pair(k, dv.getUint32(4, true), dv.getUint32(0, true)); };
  const div = (a, b) => a / b;
  const sub = (a, b) => a - b;
  const sqrt = (a) => Math.sqrt(a);
  const max = (a, b) => Math.max(a, b);
  const min = (a, b) => Math.min(a, b);
  const v = [0, -1, 1].map(Number);
  // wasm: f64.store(0, f64.div(a, b)); f32.store(8, f32.sqrt(c))
  const wasm = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0, 1, 7, 1, 96, 3, 124, 124, 125, 0, 3, 2, 1, 0,
    5, 3, 1, 0, 1, 7, 9, 2, 1, 102, 0, 0, 1, 109, 2, 0, 10, 22, 1, 20, 0, 65, 0, 32, 0, 32, 1, 163, 57, 3, 0,
    65, 8, 32, 2, 145, 56, 2, 0, 11]);
  const ex = new WebAssembly.Instance(new WebAssembly.Module(wasm)).exports;
  const mem = new DataView(ex.m.buffer);
  for (let i = 0; i < 200000; i++) {
    const z = v[0] * (i & 1), m1 = v[1], one = v[2], inf = one / z;
    const n = div(z, z);
    bits('js_div', n);
    bitsDv('js_div_dv', n);
    bits32('js_div_f32', n);
    bits('js_inf_sub', sub(inf, inf));
    bits('js_sqrt', sqrt(m1));
    flag('max_nan', Number.isNaN(max(n, one)) && Number.isNaN(max(one, n)));
    flag('min_zero', Object.is(min(-z, z), -0) && Object.is(min(z, -z), -0));
    bits('max_negnan', max(-n, one));
    ex.f(z, z, m1);
    pair('wasm_f64_div', mem.getUint32(4, true), mem.getUint32(0, true));
    single('wasm_f32_sqrt', mem.getUint32(8, true));
  }
  return Object.keys(seen).map((k) => k + '=' + [...seen[k]].join('|')).join(';');
}
"#;

/// Файл профиля aarch64 (родной путь NEON): эталон Linux x64 с другой архитектурой и производной от неё
/// подсказкой `Sec-CH-UA-Arch` (`untra_profile::derive::client_hint_architecture`).
#[cfg(target_arch = "aarch64")]
pub(super) fn linux_aarch64_profile(test: &str) -> String {
    let text = std::fs::read_to_string(format!("{ROOT}/crates/profile/examples/linux-x64-cft157-ref.json")).unwrap();
    let mut p: serde_json::Value = serde_json::from_str(&text).unwrap();
    p["meta"]["os"]["arch"] = "aarch64".into();
    p["net"]["client_hints"]["architecture"] = "arm".into();
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("linux-aarch64-{test}-{}.json", std::process::id()));
    std::fs::write(&path, p.to_string()).unwrap();
    path.to_str().unwrap().to_owned()
}

/// Запуск под профилем `profile`; `allow` — `UNTRA_ALLOW_ARCH_MISMATCH=1`, иначе переменной нет.
fn spawn(profile: &str, allow: bool) -> std::process::Output {
    let page = format!(
        "<!DOCTYPE html><script>{PROBE}
function both() {{
  const src = {PROBE:?} + 'postMessage(probe());';
  const w = new Worker(URL.createObjectURL(new Blob([src], {{ type: 'text/javascript' }})));
  return new Promise((ok, fail) => {{
    w.onmessage = (e) => ok('page.' + probe().replaceAll(';', ';page.') + ';worker.' + e.data.replaceAll(';', ';worker.'));
    w.onerror = (e) => fail(new Error('воркер: ' + e.message));
  }});
}}
</script>"
    );
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let name = std::path::Path::new(profile).file_name().unwrap().to_str().unwrap();
    let path = dir.join(format!("fpu-arch-{}-{allow}-{name}.html", std::process::id()));
    std::fs::write(&path, page).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_untra"));
    cmd.env_remove("UNTRA_ALLOW_ARCH_MISMATCH");
    if allow {
        cmd.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    }
    let out = cmd
        .arg("run")
        .arg(&path)
        .arg("--profile")
        .arg(std::path::Path::new(ROOT).join("crates/profile/examples").join(profile))
        // Воркер из blob: нужно происхождение документа, не `null`.
        .args(["--url", "https://fpu.test/", "--eval", "both()"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    out
}

/// Результат страницы и воркера (`page.` и `worker.`) и stderr процесса под профилем `profile`.
fn run(profile: &str, allow: bool) -> (BTreeMap<String, String>, String) {
    let out = spawn(profile, allow);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{profile}: {stderr}");
    let map: BTreeMap<String, String> = stdout
        .trim()
        .split(';')
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or_else(|| panic!("{profile}: {stdout}"));
            (k.to_owned(), v.to_owned())
        })
        .collect();
    assert_eq!(map.len(), 20, "{profile}: {stdout}");
    (map, stderr)
}

/// Все операции страницы и воркера дали ровно одно значение — ожидаемое. `max_negnan` —
/// `Math.max(-(0/0), 1)`: `Some` — точные биты (arm64: FMAX возвращает NaN входа), `None` —
/// любые NaN (x64: 0/0 у встроенной функции и TurboFan, все единицы у Maglev — уровни цикла
/// дают разные биты).
fn check(profile: &str, got: &BTreeMap<String, String>, nan64: &str, nan32: &str, max_negnan: Option<&str>) {
    let mut bad = Vec::new();
    for (k, v) in got {
        let op = k.split_once('.').map_or(k.as_str(), |(_, op)| op);
        if op == "max_negnan" && max_negnan.is_none() {
            let all_nan = v.split('|').all(|h| u64::from_str_radix(h, 16).is_ok_and(|b| f64::from_bits(b).is_nan()));
            if !all_nan {
                bad.push(format!("{k}: {v} (ждали NaN)"));
            }
            continue;
        }
        let want = match op {
            "max_nan" | "min_zero" => "true",
            "js_div_f32" | "wasm_f32_sqrt" => nan32,
            "max_negnan" => max_negnan.unwrap_or_default(),
            _ => nan64,
        };
        if v != want {
            bad.push(format!("{k}: {v} (ждали {want})"));
        }
    }
    assert!(bad.is_empty(), "{profile}:\n{}", bad.join("\n"));
}

/// Строка предупреждения процесса: профиль x86-64 на aarch64 без NaN x86.
fn leak_warning(stderr: &str) -> Option<&str> {
    stderr.lines().find(|l| l.starts_with("untra: warning:") && l.contains("x86-64 profile on an aarch64 host"))
}

#[test]
fn windows_x64_profile_gives_x86_nan() {
    let profile = "windows-x64-chrome157.json";
    let (got, stderr) = run(profile, true);
    if let Some(w) = leak_warning(&stderr) {
        assert_eq!(std::env::consts::ARCH, "aarch64", "предупреждение об ARM на хосте не aarch64: {w}");
        eprintln!("ПРОПУСК битов NaN x86 ({profile}): {w}");
        // AH не включён: NaN ARM, семантика прежняя.
        check(profile, &got, "7ff8000000000000", "7fc00000", Some("fff8000000000000"));
        return;
    }
    check(profile, &got, "fff8000000000000", "ffc00000", None);
}

/// Без переменной (ADR 146): есть режим NaN x86 — запуск с битами x86 и без предупреждения; нет —
/// отказ `[arch-host]` с той же причиной, что в предупреждении разрешённого запуска, и пустой stdout.
/// `untra profile check --host` судит так же.
#[test]
fn windows_x64_profile_without_variable_runs_only_with_x86_nan() {
    let profile = "windows-x64-chrome157.json";
    let allowed = spawn(profile, true);
    let allowed_err = String::from_utf8_lossy(&allowed.stderr);
    let host_check = Command::new(env!("CARGO_BIN_EXE_untra"))
        .args(["profile", "check", &format!("{ROOT}/crates/profile/examples/{profile}"), "--host"])
        .output()
        .unwrap();
    assert_eq!(host_check.status.success(), leak_warning(&allowed_err).is_none(), "{host_check:?}");
    if let Some(w) = leak_warning(&allowed_err) {
        let out = spawn(profile, false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && out.stdout.is_empty(), "NaN ARM без переменной: {err}");
        let why = ["the CPU has no FEAT_AFP", "V8 is built without packaging/v8/arm64-ah-safe-fp.patch"];
        let why = why.into_iter().find(|r| w.contains(r)).unwrap_or_else(|| panic!("причина: {w}"));
        assert!(err.contains("[arch-host]") && err.contains(why), "{err}");
        return;
    }
    let (got, stderr) = run(profile, false);
    assert!(leak_warning(&stderr).is_none(), "{stderr}");
    check(profile, &got, "fff8000000000000", "ffc00000", None);
}

#[test]
#[cfg(target_arch = "aarch64")]
fn aarch64_profile_keeps_arm_nan() {
    let profile = &linux_aarch64_profile("nan");
    let (got, stderr) = run(profile, false);
    assert!(leak_warning(&stderr).is_none(), "{stderr}");
    check(profile, &got, "7ff8000000000000", "7fc00000", Some("fff8000000000000"));
}
