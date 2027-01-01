//! Генератор привязок: IDL Chromium (`third_party/chromium-data`),
//! `runtime_enabled_features.json5`, `content/child/runtime_features.cc` с
//! объявлениями `base::Feature` и манифест `implemented.toml` → трейты
//! реализованных членов, таблицы формы всех интерфейсов и клей V8 в OUT_DIR.
#![forbid(unsafe_code)]

#[path = "gen/cpp.rs"]
mod cpp;
#[path = "gen/emit.rs"]
mod emit;
#[path = "gen/features.rs"]
mod features;
#[path = "gen/gates.rs"]
mod gates;
#[path = "gen/idl.rs"]
mod idl;
#[path = "gen/json5.rs"]
mod json5;
#[path = "gen/model.rs"]
mod model;
#[path = "gen/permissions_policy.rs"]
mod permissions_policy;
#[path = "gen/runtime.rs"]
mod runtime;
#[path = "gen/tags.rs"]
mod tags;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("генератор привязок: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let data = manifest_dir.join("../../third_party/chromium-data");
    let manifest = manifest_dir.join("implemented.toml");
    let features_file =
        data.join("third_party/blink/renderer/platform/runtime_enabled_features.json5");
    println!("cargo:rerun-if-changed={}", data.display());
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", features_file.display());
    println!("cargo:rerun-if-changed={}", manifest_dir.join("gen").display());

    let ftext = std::fs::read_to_string(&features_file)
        .map_err(|e| format!("{}: {e}", features_file.display()))?;
    let fval = json5::parse(&ftext).map_err(|e| format!("{}:{e}", features_file.display()))?;
    let feats =
        features::Features::parse(&fval).map_err(|e| format!("{}: {e}", features_file.display()))?;

    // `base::Feature`: объявления во всех `.cc` выборки вне `blink/renderer`.
    let mut ccs = Vec::new();
    model::collect(&data, "cc", &mut ccs);
    let renderer = data.join("third_party/blink/renderer");
    let mut decls = std::collections::BTreeMap::new();
    for p in ccs.iter().filter(|p| !p.starts_with(&renderer)) {
        let rel = p.strip_prefix(&data).unwrap_or(p).to_string_lossy().into_owned();
        let src = std::fs::read_to_string(p).map_err(|e| format!("{rel}: {e}"))?;
        if !src.contains("BASE_FEATURE") {
            continue;
        }
        let l = cpp::lex(&src).map_err(|e| format!("{rel}:{e}"))?;
        for (k, mut d) in cpp::base_features(&l).map_err(|e| format!("{rel}:{e}"))? {
            if let Some(prev) = decls.get(&k) {
                let prev: &cpp::Decl = prev;
                return Err(format!("{rel}:{}: {k} уже объявлен в {}:{}", d.line, prev.file, prev.line));
            }
            d.file.clone_from(&rel);
            decls.insert(k, d);
        }
    }
    let json5_rel = "third_party/blink/renderer/platform/runtime_enabled_features.json5";
    for (k, on) in feats.base_decls() {
        if let Some(prev) = decls.get(&k) {
            let prev: &cpp::Decl = prev;
            return Err(format!("{json5_rel}: {k} уже объявлен в {}:{}", prev.file, prev.line));
        }
        let all = features::ALL;
        decls.insert(
            k,
            cpp::Decl {
                known: if on.is_some() { all } else { 0 },
                enabled: if on == Some(true) { all } else { 0 },
                file: format!("{json5_rel} (features_generated.cc)"),
                note: on.is_none().then(|| "статус по платформам без base_feature_status".into()),
                ..cpp::Decl::default()
            },
        );
    }
    let rt_rel = "content/child/runtime_features.cc";
    let rt_file = data.join(rt_rel);
    println!("cargo:rerun-if-changed={}", rt_file.display());
    let rt_src = std::fs::read_to_string(&rt_file).map_err(|e| format!("{rt_rel}: {e}"))?;
    let rt_lex = cpp::lex(&rt_src).map_err(|e| format!("{rt_rel}:{e}"))?;
    let prog = runtime::parse(&rt_lex, &feats).map_err(|e| format!("{rt_rel}:{e}"))?;
    let ev = runtime::Eval {
        f: &feats,
        decls: &decls,
    };
    let mut seen = BTreeSet::new();
    // Состояние по исходникам (json5, `runtime_features.cc`, `base::Feature`).
    let source = prog.run(&ev, &[], &mut seen).map_err(|e| format!("{rt_rel}: {e}"))?;
    let diffs = runtime::unknown_diffs(&prog, &ev, &source, &seen).map_err(|e| format!("{rt_rel}: {e}"))?;
    // Признак → платформы, где его состояние зависит от неизвестного.
    let unknown = diffs.iter().fold(BTreeMap::<&str, u8>::new(), |mut acc, (_, d)| {
        for (k, b) in d {
            *acc.entry(k.as_str()).or_default() |= b;
        }
        acc
    });
    // Состояние признака на платформе по исходникам; `None` — неизвестно.
    let source_on = |f: &str, pbit: u8| {
        (unknown.get(f).copied().unwrap_or(0) & pbit == 0).then(|| source.get(f).copied().unwrap_or(0) & pbit != 0)
    };
    // Последний слой — полевое состояние из эталона (ADR 023);
    // `UNTRA_FIELD_FEATURES=off` — форма по одним исходникам (отладка).
    println!("cargo:rerun-if-env-changed=UNTRA_FIELD_FEATURES");
    let (field, field_platforms) = match std::env::var("UNTRA_FIELD_FEATURES").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("on") => read_field(&manifest_dir.join("../.."), &feats, &source_on)?,
        Ok("off") => (Vec::new(), Vec::new()),
        _ => return Err("UNTRA_FIELD_FEATURES: ожидалось on или off".into()),
    };
    let mut masks = source.clone();
    gates::apply(&mut masks, &field)?;
    // Состояние признаков для `runtime_enabled`: те же маски, что решают `[RuntimeEnabled]`.
    {
        // Без указателей: один пул имён, конец имени в пуле и маска — массивами чисел
        // (в `.rodata`, без перемещений при запуске). Пары «имя, маска» — для сверки в тесте.
        let mut source_pairs = String::from("&[");
        let (mut pool, mut ends, mut bits) = (String::new(), String::new(), String::new());
        for (k, m) in &masks {
            source_pairs.push_str(&format!("({k:?}, {m}), "));
            pool.push_str(k);
            ends.push_str(&format!("{}, ", pool.len()));
            bits.push_str(&format!("{m}, "));
        }
        source_pairs.push(']');
        let n = masks.len();
        let t = format!(
            "const FEATURE_POOL: &str = {pool:?};\nstatic FEATURE_ENDS: [u32; {n}] = [{ends}];\nstatic FEATURE_BITS: [u8; {n}] = [{bits}];\n"
        );
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
        std::fs::write(out_dir.join("feature_masks_source.rs"), source_pairs)
            .map_err(|e| format!("запись feature_masks_source.rs: {e}"))?;
        std::fs::write(out_dir.join("feature_masks.rs"), t).map_err(|e| format!("запись feature_masks.rs: {e}"))?;
    }
    // Возможности Permissions Policy (`permissions_policy.rs`).
    {
        let rel = "services/network/public/cpp/permissions_policy/permissions_policy_features.json5";
        let text = std::fs::read_to_string(data.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        let v = json5::parse(&text).map_err(|e| format!("{rel}:{e}"))?;
        let t = permissions_policy::emit(&v, &fval).map_err(|e| format!("{rel}: {e}"))?;
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
        std::fs::write(out_dir.join("permissions_policy.rs"), t).map_err(|e| format!("запись permissions_policy.rs: {e}"))?;
    }

    let mut paths = Vec::new();
    model::collect(&data, "idl", &mut paths);
    if paths.is_empty() {
        return Err(format!("{}: нет файлов .idl", data.display()));
    }
    let mut files = Vec::new();
    for p in &paths {
        println!("cargo:rerun-if-changed={}", p.display());
        let rel = p
            .strip_prefix(&data)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned();
        let src = std::fs::read_to_string(p).map_err(|e| format!("{rel}: {e}"))?;
        let defs = idl::parse(&src).map_err(|e| format!("{rel}:{e}"))?;
        files.push((rel, defs));
    }
    // Атрибуты `PerformanceTiming` в порядке IDL (`PERFORMANCE_TIMING_ATTRIBUTES`): User Timing
    // запрещает их как имена отметок и читает по ним время навигации.
    let timing = files
        .iter()
        .flat_map(|(_, defs)| defs.iter())
        .find(|d| d.kind == idl::DefKind::Interface && d.name == "PerformanceTiming")
        .ok_or("нет interface PerformanceTiming")?;
    let names: Vec<String> = timing
        .members
        .iter()
        .filter(|m| matches!(m.kind, idl::MemberKind::Attr { is_static: false, .. }))
        .map(|m| format!("{:?}", m.name))
        .collect();
    std::fs::write(
        PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?).join("performance_timing_attributes.rs"),
        format!("&[{}]", names.join(", ")),
    )
    .map_err(|e| format!("запись performance_timing_attributes.rs: {e}"))?;
    let ot = features::origin_trials(&fval);
    let snap_rel = "third_party/blink/renderer/bindings/modules/v8/v8_context_snapshot_impl.cc";
    let snap_src = std::fs::read_to_string(data.join(snap_rel)).map_err(|e| format!("{snap_rel}: {e}"))?;
    let snapshot = cpp::snapshot_interfaces(&snap_src).map_err(|e| format!("{snap_rel}: {e}"))?;
    let cx = model::Ctx {
        features: &masks,
        used: Default::default(),
        origin_trials: &ot,
        snapshot: &snapshot,
    };
    let m = model::build(&files, &cx)?;
    if let Some(n) = snapshot.iter().find(|n| !m.ifaces.contains_key(*n)) {
        return Err(format!("{snap_rel}: интерфейс снимка {n} не найден в IDL"));
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
    // Платформы, для которых есть полевой слой (`FIELD_PLATFORMS`).
    let fp: Vec<String> = field_platforms.iter().map(|p| format!("crate::shape::Platform::{p}")).collect();
    std::fs::write(out_dir.join("field_platforms.rs"), format!("&[{}]", fp.join(", ")))
        .map_err(|e| format!("запись field_platforms.rs: {e}"))?;
    let report = runtime::report(&prog, &ev, &source, &diffs, &cx.used.borrow(), &field, rt_rel)
        .map_err(|e| format!("{rt_rel}: {e}"))?;
    std::fs::write(out_dir.join("feature_report.txt"), report)
        .map_err(|e| format!("запись feature_report.txt: {e}"))?;

    // Ворота признаков для платформы установки (`target_os`, macOS — как Windows, ADR 148; как `src/shape.rs`);
    // `UNTRA_GATE_PLATFORM=<каталог эталона>` — для платформы эталона (ADR 044).
    println!("cargo:rerun-if-env-changed=UNTRA_GATE_PLATFORM");
    let platform = match std::env::var("UNTRA_GATE_PLATFORM") {
        Ok(dir) => {
            // Только для ворот: сборка для пользователя с переменной дала бы форму чужой платформы.
            println!("cargo:warning=UNTRA_GATE_PLATFORM={dir}: форма и ворота признаков — для эталона {dir}, не для хоста; не для поставки (ADR 044)");
            gates::platform_of_dir(&dir)
                .ok_or_else(|| format!("UNTRA_GATE_PLATFORM={dir}: не каталог эталона (macos-…, linux-…, windows-…)"))?
        }
        Err(std::env::VarError::NotPresent) => {
            features::platform_of_os(&std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default())
        }
        Err(e) => return Err(format!("UNTRA_GATE_PLATFORM: {e}")),
    };
    let pbit = features::bit_of(platform).ok_or_else(|| format!("неизвестная платформа {platform}"))?;
    let gates_json = gates::json(platform, &gates::items(&m), |f| source_on(f, pbit));
    std::fs::write(out_dir.join("feature_gates.json"), gates_json)
        .map_err(|e| format!("запись feature_gates.json: {e}"))?;
    // Те же ворота для каждой платформы эталона (`macos-…`, `linux-…`, `windows-…`): сверка
    // полевого слоя всех каталогов `reference/` в `./x ratchet` одной сборкой (ADR 023 п. 5).
    let mut all = String::from("{");
    for (k, p) in ["Mac", "Linux", "Win"].iter().enumerate() {
        let bit = features::bit_of(p).ok_or_else(|| format!("неизвестная платформа {p}"))?;
        if k > 0 {
            all.push(',');
        }
        all.push_str(&format!("\"{p}\":{}", gates::json(p, &gates::items(&m), |f| source_on(f, bit))));
    }
    all.push('}');
    std::fs::write(out_dir.join("feature_gates_all.json"), all)
        .map_err(|e| format!("запись feature_gates_all.json: {e}"))?;

    // Теги HTML, SVG, MathML → интерфейс (ADR 028).
    let mut tag_tables = Vec::new();
    for rel in [
        "third_party/blink/renderer/core/html/html_tag_names.json5",
        "third_party/blink/renderer/core/svg/svg_tag_names.json5",
        "third_party/blink/renderer/core/mathml/mathml_tag_names.json5",
    ] {
        let file = data.join(rel);
        println!("cargo:rerun-if-changed={}", file.display());
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{rel}: {e}"))?;
        let val = json5::parse(&text).map_err(|e| format!("{rel}:{e}"))?;
        tag_tables.push((rel, tags::parse(&val).map_err(|e| format!("{rel}: {e}"))?));
    }
    let tag_refs: Vec<(&str, &tags::Tags)> = tag_tables.iter().map(|(r, t)| (*r, t)).collect();
    let tags_in = Some((tag_refs.as_slice(), &masks));

    let pm = read_manifest(&manifest)?;
    if !pm.idl.is_empty() {
        return Err("implemented.toml: `idl` — только у манифеста теста преобразований".into());
    }
    let (out, order) = emit_slice(&m, &pm, tags_in)?;
    // `This::Lenient` (shape.rs) собирается, только если срез страницы выдаёт заглушку
    // `[LegacyLenientThis]`; тесты (`cfg(test)`) берут его по своим срезам.
    println!("cargo:rustc-check-cfg=cfg(lenient_this)");
    if out.contains("This::Lenient") {
        println!("cargo:rustc-cfg=lenient_this");
    }
    std::fs::write(out_dir.join("shape-order.txt"), order)
        .map_err(|e| format!("запись shape-order.txt: {e}"))?;
    std::fs::write(out_dir.join("bindings.rs"), out).map_err(|e| format!("запись bindings.rs: {e}"))?;

    // Привязки теста формы (`tests/shape.rs`): та же модель, свой срез — тест не
    // зависит от роста манифеста страницы.
    let shape_manifest = manifest_dir.join("tests/shape.toml");
    println!("cargo:rerun-if-changed={}", shape_manifest.display());
    let sm = read_manifest(&shape_manifest)?;
    if !sm.idl.is_empty() {
        return Err("shape.toml: `idl` — только у манифеста теста преобразований".into());
    }
    let (out, _) = emit_slice(&m, &sm, tags_in)?;
    std::fs::write(out_dir.join("shape_test.rs"), out).map_err(|e| format!("запись shape_test.rs: {e}"))?;

    // Привязки теста преобразований (`tests/conv.rs`): своя модель только из
    // файлов `idl` тестового манифеста (пути от каталога крейта) и свой срез.
    let test_manifest = manifest_dir.join("tests/implemented.toml");
    println!("cargo:rerun-if-changed={}", test_manifest.display());
    let tm = read_manifest(&test_manifest)?;
    let mut tfiles = Vec::new();
    for rel in &tm.idl {
        let p = manifest_dir.join(rel);
        println!("cargo:rerun-if-changed={}", p.display());
        let src = std::fs::read_to_string(&p).map_err(|e| format!("{rel}: {e}"))?;
        let defs = idl::parse(&src).map_err(|e| format!("{rel}:{e}"))?;
        tfiles.push((rel.clone(), defs));
    }
    let model = model::build(&tfiles, &cx)?;
    let (out, _) = emit_slice(&model, &tm, None)?;
    std::fs::write(out_dir.join("conv_test.rs"), out).map_err(|e| format!("запись conv_test.rs: {e}"))
}

/// Таблицы тегов по пространствам и номера запасных интерфейсов.
type TagInput<'a> = (&'a [(&'a str, &'a tags::Tags)], &'a BTreeMap<String, u8>);

/// Привязки среза манифеста `mf` над моделью `m`: код и порядок членов.
fn emit_slice(
    m: &model::Model,
    mf: &Manifest,
    tags: Option<TagInput<'_>>,
) -> Result<(String, String), String> {
    let mut g = emit::Gen::new(m, &mf.slice, &mf.eager, &mf.handlers, &mf.poly)?;
    if let Some((t, f)) = tags {
        g = g.tag_tables(t, f)?;
    }
    g
        .instance_values(&mf.values)?
        .optional(&mf.optional)?
        .pending(&mf.pending)?
        .frozen_same(&mf.frozen_same)?
        .iterables(&mf.iters)?
        .raises(&mf.raises)?
        .null_ret(&mf.null_ret)?
        .overloads(&mf.overloads)?
        .reflect(&mf.reflect)?
        .reflect_as(&mf.reflect_as)?
        .collections(&mf.colls)?
        .emit()
}

/// Полевое состояние признаков (ADR 023): файлы
/// `reference/<каталог платформы>/chrome-<версия [chrome]>/features.json` →
/// `(признак, платформа, состояние)` и платформы с файлом слоя. Нет файлов — слой
/// пуст. `source(признак, бит платформы)` — состояние по исходникам для сверки записей.
fn read_field(
    root: &std::path::Path,
    feats: &features::Features,
    source: &dyn Fn(&str, u8) -> Option<bool>,
) -> Result<FieldLayer, String> {
    let versions = root.join("versions.toml");
    println!("cargo:rerun-if-changed={}", versions.display());
    let vt: toml::Table = std::fs::read_to_string(&versions)
        .map_err(|e| format!("versions.toml: {e}"))?
        .parse()
        .map_err(|e| format!("разбор versions.toml: {e}"))?;
    let ver = vt
        .get("chrome")
        .and_then(|c| c.get("version"))
        .and_then(toml::Value::as_str)
        .ok_or("versions.toml: нет [chrome] version")?;
    let refdir = root.join("reference");
    let Ok(rd) = std::fs::read_dir(&refdir) else {
        return Ok((Vec::new(), Vec::new()));
    };
    println!("cargo:rerun-if-changed={}", refdir.display());
    let mut dirs: Vec<String> = rd
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort();
    let mut out = Vec::new();
    let mut platforms = Vec::new();
    let file_of = |d: &str| format!("reference/{d}/chrome-{ver}/features.json");
    for (d, p) in gates::field_dirs(&dirs, |d| root.join(file_of(d)).is_file())? {
        let rel = file_of(&d);
        let file = root.join(&rel);
        println!("cargo:rerun-if-changed={}", file.display());
        let pbit = features::bit_of(p).ok_or_else(|| format!("неизвестная платформа {p}"))?;
        platforms.push(p);
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{rel}: {e}"))?;
        for (name, on) in gates::field_layer(&text, p, feats, |f| source(f, pbit)).map_err(|e| format!("{rel}: {e}"))? {
            out.push((name, p, on));
        }
    }
    Ok((out, platforms))
}

/// Полевой слой: `(признак, платформа, состояние)` и платформы с файлом слоя.
type FieldLayer = (Vec<(String, &'static str, bool)>, Vec<&'static str>);

/// Манифест среза.
struct Manifest {
    /// Интерфейс → реализованные члены.
    slice: BTreeMap<String, BTreeSet<String>>,
    /// `eager = true`.
    eager: BTreeSet<String>,
    /// `event_handlers = true`.
    handlers: BTreeSet<String>,
    /// `polymorphic = true`: интерфейс реализуют несколько типов Rust.
    poly: BTreeSet<String>,
    /// `iterable = true`: итерация (`iterable<K, V>`/`iterable<V>` без индексного
    /// геттера) реализована методом трейта.
    iters: BTreeSet<String>,
    /// `instance_values = [[ключ, значение], …]`: собственные свойства экземпляра вне IDL.
    values: BTreeMap<String, Vec<(String, String)>>,
    /// `optional = [член, …]`: значения может не быть (нет источника) — `Option<T>`,
    /// `None` — поведение заглушки.
    optional: BTreeMap<String, BTreeSet<String>>,
    /// `pending = [операция, …]`: `Promise<T>` исполняет реализация позже —
    /// метод трейта возвращает `untra_js::JsPromise`.
    pending: BTreeMap<String, BTreeSet<String>>,
    /// `frozen_same = [атрибут, …]`: массив `FrozenArray<T>` — один объект на получателя
    /// (Blink `Member<FrozenArray<T>>`), запоминается на обёртке.
    frozen_same: BTreeMap<String, BTreeSet<String>>,
    /// `raises = [операция, …]`: бросает, хотя в IDL Blink нет `[RaisesException]`.
    raises: BTreeMap<String, BTreeSet<String>>,
    /// `null_ret = [операция, …]`: исход необнуляемого типа, который Blink отдаёт `nullptr`
    /// (`null` странице) — `Option<T>`.
    null_ret: BTreeMap<String, BTreeSet<String>>,
    /// `overloads = [операция, …]`: все перегрузки операции (WebIDL §3.6).
    overloads: BTreeMap<String, BTreeSet<String>>,
    /// `reflect = true`: отражённые атрибуты (`[Reflect]`) реализует генератор
    /// через хук `ContentAttributes` (ADR 026).
    reflect: BTreeSet<String>,
    /// `[<интерфейс>.reflect_as]`: атрибуты без `[Reflect]`, которые отражает генератор.
    reflect_as: BTreeMap<String, BTreeMap<String, emit::ReflectRule>>,
    /// `collection = true` — специальные операции (коллекция WebIDL §3.9) реализованы.
    colls: BTreeSet<String>,
    /// `idl` — файлы модели тестового манифеста.
    idl: Vec<String>,
}

fn read_manifest(path: &std::path::Path) -> Result<Manifest, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mtext = std::fs::read_to_string(path).map_err(|e| format!("{name}: {e}"))?;
    let mtable: toml::Table = mtext
        .parse()
        .map_err(|e| format!("разбор {name}: {e}"))?;
    let mut slice: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut eager: BTreeSet<String> = BTreeSet::new();
    let mut handlers: BTreeSet<String> = BTreeSet::new();
    let mut poly: BTreeSet<String> = BTreeSet::new();
    let mut iters: BTreeSet<String> = BTreeSet::new();
    let mut reflect: BTreeSet<String> = BTreeSet::new();
    let mut colls: BTreeSet<String> = BTreeSet::new();
    let mut idl_files = Vec::new();
    let mut values: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut optional: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut pending: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut frozen_same: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut raises: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut null_ret: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut overloads: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut reflect_as: BTreeMap<String, BTreeMap<String, emit::ReflectRule>> = BTreeMap::new();
    for (k, v) in &mtable {
        if k == "idl" {
            let list = v.as_array().ok_or(format!("{name}: idl — список путей"))?;
            for x in list {
                idl_files.push(x.as_str().ok_or(format!("{name}: idl — список путей"))?.to_string());
            }
            continue;
        }
        for (flag, set) in [
            ("eager", &mut eager),
            ("event_handlers", &mut handlers),
            ("polymorphic", &mut poly),
            ("iterable", &mut iters),
            ("reflect", &mut reflect),
            ("collection", &mut colls),
        ] {
            match v.get(flag) {
                None | Some(toml::Value::Boolean(false)) => {}
                Some(toml::Value::Boolean(true)) => {
                    set.insert(k.clone());
                }
                Some(x) => {
                    return Err(format!("{name}: {k}.{flag} = {x}: ожидалось true или false"));
                }
            }
        }
        if let Some(list) = v.get("instance_values") {
            let bad = || format!("{name}: {k}.instance_values — список пар [ключ, значение]");
            let mut out = Vec::new();
            for pair in list.as_array().ok_or_else(bad)? {
                match pair.as_array().map(Vec::as_slice) {
                    Some([toml::Value::String(a), toml::Value::String(b)]) => out.push((a.clone(), b.clone())),
                    _ => return Err(bad()),
                }
            }
            values.insert(k.clone(), out);
        }
        for (key, map) in [("optional", &mut optional), ("pending", &mut pending), ("frozen_same", &mut frozen_same), ("raises", &mut raises), ("null_ret", &mut null_ret), ("overloads", &mut overloads)] {
            if let Some(list) = v.get(key) {
                let bad = || format!("{name}: {k}.{key} — список имён членов");
                let mut out = BTreeSet::new();
                for x in list.as_array().ok_or_else(bad)? {
                    out.insert(x.as_str().ok_or_else(bad)?.to_string());
                }
                map.insert(k.clone(), out);
            }
        }
        if let Some(t) = v.get("reflect_as") {
            let t = t.as_table().ok_or_else(|| format!("{name}: {k}.reflect_as — таблица атрибутов"))?;
            let mut out = BTreeMap::new();
            for (a, r) in t {
                out.insert(a.clone(), reflect_rule(r).map_err(|e| format!("{name}: {k}.reflect_as.{a}: {e}"))?);
            }
            reflect_as.insert(k.clone(), out);
        }
        let members = v
            .get("members")
            .and_then(|m| m.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        slice.insert(k.clone(), members);
    }
    Ok(Manifest {
        slice,
        eager,
        handlers,
        poly,
        iters,
        values,
        optional,
        pending,
        frozen_same,
        raises,
        null_ret,
        overloads,
        reflect,
        reflect_as,
        colls,
        idl: idl_files,
    })
}

/// Правило `reflect_as`: таблица `keywords`, `missing`, `invalid`, `empty`, `default`,
/// `limit`, `clamp = [min, max]`, `not_below`, `not_above`, `content` (имя атрибута
/// содержимого); иной ключ — ошибка.
fn reflect_rule(v: &toml::Value) -> Result<emit::ReflectRule, String> {
    let t = v.as_table().ok_or("ожидалась таблица правила")?;
    let mut r = emit::ReflectRule::default();
    let text = |x: &toml::Value| x.as_str().map(String::from).ok_or_else(|| format!("{x}: ожидалась строка"));
    let int = |x: &toml::Value| {
        x.as_integer()
            .and_then(|i| u32::try_from(i).ok())
            .ok_or_else(|| format!("{x}: ожидалось целое 0..2^32"))
    };
    for (k, x) in t {
        match k.as_str() {
            "keywords" => {
                let list = x.as_array().ok_or("keywords — список строк")?;
                r.keywords = Some(list.iter().map(text).collect::<Result<_, _>>()?);
            }
            "missing" => r.missing = Some(text(x)?),
            "invalid" => r.invalid = Some(text(x)?),
            "empty" => r.empty = Some(text(x)?),
            "limit" => r.limit = Some(text(x)?),
            "not_below" => r.not_below = Some(text(x)?),
            "not_above" => r.not_above = Some(text(x)?),
            "content" => r.content = Some(text(x)?),
            "default" => {
                r.default = Some(match x {
                    #[allow(clippy::cast_precision_loss)]
                    toml::Value::Integer(i) => *i as f64,
                    toml::Value::Float(f) => *f,
                    _ => return Err(format!("default = {x}: ожидалось число")),
                });
            }
            "clamp" => match x.as_array().map(Vec::as_slice) {
                Some([a, b]) => r.clamp = Some((int(a)?, int(b)?)),
                _ => return Err("clamp — [min, max]".into()),
            },
            _ => return Err(format!("неизвестный ключ {k}")),
        }
    }
    Ok(r)
}
