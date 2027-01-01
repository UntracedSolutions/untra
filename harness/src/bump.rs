//! `./x bump <версия Chrome>` и `./x bump --check` (ADR 009 пп. 3–4).
//!
//! Команда работает по дереву Chromium на томе. В сеть ходит только с явным `--fetch`.
//! Сначала собирается и проверяется весь план, файлы меняются после этого.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{Out, collect};

const USAGE: &str = "использование: ./x bump --check | ./x bump <версия Chrome> [--from <дерево Chromium> | --fetch] [--v8 <версия>] [--skia <версия>] [--no-gates]";
const REFS: &str = "/Volumes/Untra/refs";
const DATA: &str = "third_party/chromium-data";
/// Метка версии данных (ADR 009 п. 4).
const DATA_LABEL: &str = "VERSION";
/// Файлы Untra в каталоге данных: в дереве Chromium по этому пути их нет или они не данные.
const OWN: &[&str] = &["LICENSE", "LICENSE-MPL-2.0", "LICENSE-LGPL-2", "NOTICE", DATA_LABEL];
const PSL_NOTICE: &str = "net/base/registry_controlled_domains/NOTICE";
const CSS_PROPERTIES: &str = "third_party/blink/renderer/core/css/css_properties.json5";
const PDL: &str = "third_party/blink/public/devtools_protocol";
const CDP_GEN: &str = "crates/cdp/examples/gen_protocol.rs";
const CDP_OUT: &str = "crates/cdp/src/protocol.rs";
const LOCK: &str = "Cargo.lock";
const V8_MANIFEST: &str = "Cargo.toml";
const SKIA_MANIFEST: &str = "crates/gfx/Cargo.toml";
const CHROMIUM_GIT: &str = "https://chromium.googlesource.com/chromium/src";
/// Ворота вне `ratchet`, которым не нужна сеть; `ratchet` — последним.
const GATES: &[&[&str]] = &[
    &["shape"],
    &["surface"],
    &["geom", "text"],
    &["geom", "box"],
    &["fp"],
    &["input", "chain"],
    &["wpt"],
    &["ratchet"],
];

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let root = crate::root();
    if args.len() == 1 && args[0] == "--check" {
        return check_gate(out, &root);
    }
    let opts = match Opts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            out.line(e);
            out.line(USAGE);
            return false;
        }
    };
    match bump(out, &root, &opts) {
        Ok(ok) => ok,
        Err(e) => {
            out.line(format!("bump: {e}"));
            false
        }
    }
}

// ---------- аргументы ----------

#[derive(Debug, Default, PartialEq)]
struct Opts {
    version: String,
    from: Option<PathBuf>,
    fetch: bool,
    v8_version: Option<String>,
    skia: Option<String>,
    no_gates: bool,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Opts, String> {
        let mut o = Opts::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = || it.next().cloned().ok_or(format!("{a}: нет значения"));
            match a.as_str() {
                "--from" => o.from = Some(PathBuf::from(value()?)),
                "--v8" => o.v8_version = Some(numeric(&value()?, 3)?),
                "--skia" => o.skia = Some(numeric(&value()?, 3)?),
                "--fetch" => o.fetch = true,
                "--no-gates" => o.no_gates = true,
                v if o.version.is_empty() && !v.starts_with('-') => o.version = numeric(v, 4)?,
                v => return Err(format!("неизвестный аргумент {v}")),
            }
        }
        if o.version.is_empty() {
            return Err("не задана версия Chrome".into());
        }
        if o.fetch && o.from.is_some() {
            return Err("--from и --fetch вместе не задаются".into());
        }
        Ok(o)
    }
}

/// Версия ровно из `parts` чисел через точку.
fn numeric(v: &str, parts: usize) -> Result<String, String> {
    let p: Vec<&str> = v.split('.').collect();
    if p.len() == parts && p.iter().all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit())) {
        Ok(v.to_string())
    } else {
        Err(format!("«{v}» — не версия из {parts} чисел"))
    }
}

fn major(version: &str) -> &str {
    version.split('.').next().unwrap_or_default()
}

// ---------- файлы и versions.toml ----------

fn read(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Хвост имени недописанного файла; повторный запуск пишет тот же файл заново.
const PART: &str = ".bump-part";

fn write(p: &Path, b: &[u8]) -> Result<(), String> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    // через соседний файл: прерванная запись не оставит половину
    let mut part = p.as_os_str().to_owned();
    part.push(PART);
    std::fs::write(&part, b).and_then(|()| std::fs::rename(&part, p)).map_err(|e| format!("{}: {e}", p.display()))
}

/// Пути файлов каталога относительно него, через `/`; символьные ссылки не обходятся.
fn files(dir: &Path) -> Result<BTreeSet<String>, String> {
    fn walk(base: &Path, dir: &Path, acc: &mut BTreeSet<String>) -> Result<(), String> {
        for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
            let t = e.file_type().map_err(|e| e.to_string())?;
            let p = e.path();
            if t.is_dir() {
                walk(base, &p, acc)?;
            } else if t.is_file() {
                let rel = p.strip_prefix(base).map_err(|e| e.to_string())?;
                if rel.to_string_lossy().ends_with(PART) {
                    continue;
                }
                acc.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        Ok(())
    }
    let mut acc = BTreeSet::new();
    walk(dir, dir, &mut acc)?;
    Ok(acc)
}

fn versions(root: &Path) -> Result<toml::Table, String> {
    read(&root.join("versions.toml"))?
        .parse()
        .map_err(|e| format!("versions.toml: {e}"))
}

fn key<'a>(t: &'a toml::Table, path: &str) -> Result<&'a str, String> {
    let mut parts = path.split('.');
    let mut v = parts.next().and_then(|p| t.get(p));
    for p in parts {
        v = v.and_then(|x| x.get(p));
    }
    v.and_then(toml::Value::as_str)
        .ok_or(format!("versions.toml: нет {path}"))
}

/// Меняет строковое значение ключа раздела; комментарии и порядок строк остаются.
fn set_key(text: &str, section: &str, name: &str, value: &str) -> Result<String, String> {
    let head = format!("[{section}]");
    let mut inside = false;
    let mut done = false;
    let mut o = String::with_capacity(text.len());
    for l in text.split_inclusive('\n') {
        let t = l.trim();
        if t.starts_with('[') && !done {
            inside = t.split('#').next().unwrap_or_default().trim() == head;
        }
        let quoted = l
            .split_once('=')
            .filter(|(k, _)| inside && !done && k.trim() == name)
            .and_then(|(k, v)| {
                let a = v.find('"')?;
                let b = a + 1 + v[a + 1..].find('"')?;
                Some(format!("{k}={}\"{value}\"{}", &v[..a], &v[b + 1..]))
            });
        match quoted {
            Some(s) => {
                o.push_str(&s);
                done = true;
            }
            None => o.push_str(l),
        }
    }
    if done { Ok(o) } else { Err(format!("versions.toml: нет строки {section}.{name}")) }
}

/// Меняет точную версию зависимости (`имя = … "=старая"`) в манифесте.
fn set_dep(text: &str, name: &str, old: &str, new: &str) -> Result<String, String> {
    let (from, to) = (format!("\"={old}\""), format!("\"={new}\""));
    let mut n = 0;
    let o: String = text
        .split_inclusive('\n')
        .map(|l| {
            if l.split_once('=').is_some_and(|(k, _)| k.trim() == name) && l.contains(&from) {
                n += 1;
                l.replacen(&from, &to, 1)
            } else {
                l.to_string()
            }
        })
        .collect();
    if n == 1 { Ok(o) } else { Err(format!("{name} = {from}: строк {n}, нужна одна")) }
}

// ---------- ./x bump --check ----------

fn check_gate(out: &mut Out, root: &Path) -> bool {
    match check(root) {
        Ok(bad) if bad.is_empty() => {
            out.line("bump: версии сходятся");
            true
        }
        Ok(bad) => {
            out.line(format!("bump: расхождений {}", bad.len()));
            for b in bad {
                out.line(format!("  {b}"));
            }
            false
        }
        Err(e) => {
            out.line(format!("bump: {e}"));
            false
        }
    }
}

/// Расхождения `versions.toml` с остальными местами; `Err` — сверить не удалось.
fn check(root: &Path) -> Result<Vec<String>, String> {
    let t = versions(root)?;
    let chrome = key(&t, "chrome.version")?;
    numeric(chrome, 4).map_err(|e| format!("versions.toml chrome.version: {e}"))?;
    let mut bad = Vec::new();
    let mut same = |what: String, got: &str, want: &str| {
        if got != want {
            bad.push(format!("{what}: {got}, нужно {want}"));
        }
    };

    same("versions.toml chrome.tag".into(), key(&t, "chrome.tag")?, chrome);
    let cft = "tools.chrome_for_testing";
    same(format!("versions.toml {cft}.version"), key(&t, &format!("{cft}.version"))?, chrome);
    let dir = Path::new(key(&t, &format!("{cft}.dir"))?);
    same(format!("versions.toml {cft}.dir"), &dir.file_name().unwrap_or_default().to_string_lossy(), chrome);
    let profile = key(&t, "net.target_profile")?;
    same("versions.toml net.target_profile".into(), profile, &format!("chrome{}", major(chrome)));

    // Cargo.lock: у каждого пакета ровно одна версия, и она — из versions.toml
    let locked = locked(root)?;
    for (package, k) in [
        ("v8", "v8.crate"),
        ("skia-safe", "skia.crate"),
        ("skia-bindings", "skia.crate"),
        ("wreq", "net.wreq"),
        ("btls", "net.btls"),
        ("btls-sys", "net.btls"),
    ] {
        let got = locked.get(package).map_or("нет пакета".to_string(), |v| v.join(", "));
        same(format!("Cargo.lock {package}"), &got, key(&t, k)?);
    }
    // ADR 009 п. 6: все части одного milestone; исключение — V8 (ADR 012)
    let skia = key(&t, "skia.crate")?;
    same("milestone skia-safe".into(), skia.split('.').nth(1).unwrap_or_default(), major(chrome));

    // клон WPT, который берут harness/wpt/runner.py и diff.py
    let wpt = Path::new(key(&t, "wpt.dir")?).join(".git");
    let mut head = Command::new("git");
    head.arg("--git-dir").arg(&wpt).args(["rev-parse", "HEAD"]);
    let got = match head.stdin(Stdio::null()).output() {
        Ok(r) if r.status.success() => String::from_utf8_lossy(&r.stdout).trim().to_string(),
        _ => format!("нет клона {}", wpt.display()),
    };
    same("коммит WPT".into(), &got, key(&t, "wpt.commit")?);

    // данные Chromium
    let data = root.join(DATA);
    let label = std::fs::read_to_string(data.join(DATA_LABEL)).unwrap_or_else(|_| "нет метки".into());
    let (version, sum) = label.trim().split_once('\n').unwrap_or((label.trim(), "нет суммы данных"));
    same(format!("{DATA}/{DATA_LABEL}"), version, chrome);
    let mut now = Sum::default();
    for f in files(&data)?.iter().filter(|f| !is_own(f)) {
        now.add(f, &std::fs::read(data.join(f)).map_err(|e| format!("{f}: {e}"))?);
    }
    same(format!("{DATA}: файлы изменены, лишние или пропали"), &now.line(), sum);

    for k in ["sha256_mac_arm64", "sha256_linux64"] {
        let v = key(&t, &format!("{cft}.{k}"))?;
        if v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()) {
            bad.push(format!("versions.toml {cft}.{k}: не заполнен"));
        }
    }
    // версия, записанная внутри файла
    let cdp = format!("Chromium {chrome} (js_protocol — V8 {})", key(&t, "v8.crate")?);
    for (file, want) in [
        (format!("{DATA}/{PSL_NOTICE}"), format!("Chromium {chrome},")),
        (CDP_OUT.to_string(), cdp.clone()),
        (CDP_GEN.to_string(), cdp),
        ("third_party/btls-sys/UNTRA-CHANGES".into(), key(&t, "boringssl.revision")?.to_string()),
        ("crates/net/src/chrome.rs".into(), format!("name: \"{profile}\"")),
    ] {
        match std::fs::read_to_string(root.join(&file)) {
            Ok(text) if text.contains(&want) => {}
            Ok(_) => bad.push(format!("{file}: нет «{want}»")),
            Err(e) => bad.push(format!("{file}: {e}")),
        }
    }
    check_reference(&root.join("reference"), chrome, &mut bad)?;
    Ok(bad)
}

/// Версии пакетов в `Cargo.lock`.
fn locked(root: &Path) -> Result<BTreeMap<String, Vec<String>>, String> {
    let lock: toml::Table = read(&root.join(LOCK))?.parse().map_err(|e| format!("{LOCK}: {e}"))?;
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in lock.get("package").and_then(toml::Value::as_array).into_iter().flatten() {
        if let (Some(n), Some(v)) = (p.get("name").and_then(|v| v.as_str()), p.get("version").and_then(|v| v.as_str())) {
            m.entry(n.into()).or_default().push(v.into());
        }
    }
    Ok(m)
}

/// Сумма файлов данных: пути по порядку и содержимое. Вторая строка метки данных — по ней видны лишние, пропавшие
/// и изменённые файлы (`.idl` генератор привязок берёт все, какие лежат в каталоге).
#[derive(Default)]
struct Sum {
    files: usize,
    list: String,
}

impl Sum {
    fn add(&mut self, f: &str, b: &[u8]) {
        self.files += 1;
        let _ = writeln!(self.list, "{}  {f}", collect::sha_hex(b));
    }
    fn line(&self) -> String {
        format!("файлов {}, sha256 {}", self.files, collect::sha_hex(self.list.as_bytes()))
    }
}

/// Эталон каждой платформы и итоги WPT — той же версии Chrome (ADR 009 п. 5).
fn check_reference(dir: &Path, chrome: &str, bad: &mut Vec<String>) -> Result<(), String> {
    let mut platforms = Vec::new();
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        if e.path().is_dir() {
            platforms.push(e.file_name().to_string_lossy().to_string());
        }
    }
    platforms.sort();
    if platforms.is_empty() {
        bad.push("reference: нет ни одной платформы".into());
    }
    for p in platforms {
        let name = format!("reference/{p}/chrome-{chrome}");
        let snap = dir.join(&p).join(format!("chrome-{chrome}"));
        if !snap.is_dir() {
            bad.push(format!("{name}: нет эталона"));
            continue;
        }
        let wpt = p == "wpt";
        let mut labelled = 0;
        for f in files(&snap)? {
            let field = if wpt && f.ends_with(".json") {
                "chrome"
            } else if !wpt && (f == "meta.json" || f.ends_with("/meta.json")) {
                "chrome_version"
            } else {
                continue;
            };
            labelled += 1;
            let v: serde_json::Value =
                serde_json::from_str(&read(&snap.join(&f))?).map_err(|e| format!("{name}/{f}: {e}"))?;
            if v[field].as_str() != Some(chrome) {
                bad.push(format!("{name}/{f}: {field} = {}, нужно {chrome}", v[field]));
            }
        }
        if labelled == 0 || (!wpt && !snap.join("meta.json").is_file()) {
            bad.push(format!("{name}: нет метки версии"));
        }
    }
    Ok(())
}

// ---------- ./x bump <версия> ----------

/// Всё, что изменится: готовится и проверяется до первой записи.
struct Plan {
    writes: BTreeMap<String, Vec<u8>>,
    removes: Vec<String>,
}

fn bump(out: &mut Out, root: &Path, o: &Opts) -> Result<bool, String> {
    let t = versions(root)?;
    let old = key(&t, "chrome.version")?.to_string();
    let refs = Path::new(REFS);
    let src = if o.fetch {
        fetch(root, refs, &o.version)?
    } else {
        o.from.clone().unwrap_or_else(|| {
            let fetched = fetched_dir(refs, &o.version);
            if fetched.is_dir() { fetched } else { refs.join(format!("chromium-{}", o.version)) }
        })
    };
    check_source(&src, &o.version)?;
    let v8_version = o.v8_version.clone().unwrap_or(key(&t, "v8.crate")?.to_string());
    let js_pdl = js_protocol(&cargo_home(root), &v8_version)?;
    let mut plan = plan(root, &src, o)?;
    let old_src = [fetched_dir(refs, &old), refs.join(format!("chromium-{old}"))]
        .into_iter()
        .find(|d| d.join(PDL).is_dir());
    let report = report(&root.join(DATA), &src, &plan, old_src.as_deref())?;

    // CDP: генератор — отдельная программа на std; собирается с уже новой меткой версии
    let tmp = Path::new(collect::TMP_BASE).join(format!("bump-{}-{}", o.version, std::process::id()));
    let generator = plan.writes.get(CDP_GEN).ok_or("нет генератора CDP в плане")?;
    let protocol = generate_cdp(&tmp, generator, &src, &js_pdl)?;

    plan.writes.insert(CDP_OUT.into(), protocol);
    let locks: Vec<(&str, &str)> = [
        ("v8", o.v8_version.as_deref(), key(&t, "v8.crate")?),
        ("skia-safe", o.skia.as_deref(), key(&t, "skia.crate")?),
    ]
    .into_iter()
    .filter_map(|(name, new, was)| new.filter(|n| *n != was).map(|n| (name, n)))
    .collect();
    refuse_dirty(root, &plan, &locks)?;
    apply(root, &plan, &locks, o.fetch)?;
    out.line(format!(
        "bump {old} → {}: файлов записано {}, удалено {}",
        o.version,
        plan.writes.len(),
        plan.removes.len()
    ));
    let full = tmp.join("diff.txt");
    write(&full, report.text().as_bytes())?;
    report.brief(out);
    out.line(format!("разница целиком: {}", full.display()));

    let mut ok = check_gate(out, root);
    if o.no_gates {
        out.line("ворота не запускались (--no-gates)");
        return Ok(ok);
    }
    // привязки и свойства CSS перегенерируют build.rs при этой же сборке
    for g in GATES {
        ok &= run_gate(out, root, g, o.fetch);
    }
    Ok(ok)
}

/// Дерево Chromium той версии: `chrome/VERSION`, а без него — имя каталога `…-<версия>`.
fn check_source(src: &Path, version: &str) -> Result<(), String> {
    if !src.is_dir() {
        return Err(format!("нет дерева Chromium {} (--from <каталог> или --fetch)", src.display()));
    }
    let got = match std::fs::read_to_string(src.join("chrome/VERSION")) {
        Ok(t) => {
            let part = |k: &str| t.lines().find_map(|l| l.trim().strip_prefix(k)).unwrap_or("?").to_string();
            [part("MAJOR="), part("MINOR="), part("BUILD="), part("PATCH=")].join(".")
        }
        Err(_) => {
            let name = src.file_name().unwrap_or_default().to_string_lossy();
            name.rsplit('-').next().unwrap_or_default().to_string()
        }
    };
    if got == version {
        Ok(())
    } else {
        Err(format!("{}: версия дерева {got}, нужна {version}", src.display()))
    }
}

/// Каталоги, где берутся все `.idl`: четыре первых звена путей нынешних `.idl`.
fn idl_roots(have: &BTreeSet<String>) -> BTreeSet<String> {
    have.iter()
        .filter(|f| f.ends_with(".idl"))
        .map(|f| {
            let dirs: Vec<&str> = f.rsplit_once('/').map_or("", |(d, _)| d).split('/').collect();
            dirs[..dirs.len().min(4)].join("/")
        })
        .collect()
}

fn is_own(f: &str) -> bool {
    OWN.contains(&f.rsplit('/').next().unwrap_or(f))
}

fn plan(root: &Path, src: &Path, o: &Opts) -> Result<Plan, String> {
    let t = versions(root)?;
    let (old, new) = (key(&t, "chrome.version")?, o.version.as_str());
    let mut writes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut removes = Vec::new();

    // данные: прежний список файлов, а .idl — все из тех же каталогов
    let data = root.join(DATA);
    let have = files(&data)?;
    let mut want: BTreeSet<String> = have.iter().filter(|f| !f.ends_with(".idl") && !is_own(f)).cloned().collect();
    let missing: Vec<&str> = want.iter().filter(|f| !src.join(f).is_file()).map(String::as_str).collect();
    if !missing.is_empty() {
        return Err(format!("в дереве {} нет файлов данных: {}", src.display(), missing.join(", ")));
    }
    for r in idl_roots(&have) {
        let found = files(&src.join(&r))?;
        let n = want.len();
        want.extend(found.into_iter().filter(|f| f.ends_with(".idl")).map(|f| format!("{r}/{f}")));
        if want.len() == n {
            return Err(format!("в дереве {} нет .idl в {r}", src.display()));
        }
    }
    let mut sum = Sum::default();
    for f in &want {
        let b = std::fs::read(src.join(f)).map_err(|e| format!("{f}: {e}"))?;
        sum.add(f, &b);
        if std::fs::read(data.join(f)).ok().as_ref() != Some(&b) {
            writes.insert(format!("{DATA}/{f}"), b);
        }
    }
    removes.extend(have.iter().filter(|f| f.ends_with(".idl") && !want.contains(*f)).map(|f| format!("{DATA}/{f}")));
    writes.insert(format!("{DATA}/{DATA_LABEL}"), format!("{new}\n{}\n", sum.line()).into_bytes());
    // новая метка вместо прежней — след прерванного запуска, повтор её принимает (здесь и ниже)
    let notice = read(&data.join(PSL_NOTICE))?;
    if !notice.contains(old) && !notice.contains(new) {
        return Err(format!("{PSL_NOTICE}: нет версии {old}"));
    }
    writes.insert(format!("{DATA}/{PSL_NOTICE}"), notice.replace(old, new).into_bytes());

    // versions.toml
    let mut v = read(&root.join("versions.toml"))?;
    let cft = "tools.chrome_for_testing";
    let dir = Path::new(key(&t, &format!("{cft}.dir"))?).with_file_name(new);
    // архив лежит рядом с каталогами Chrome или в общем `tools/dl/`; там имя без версии, поэтому прежний архив
    // узнаётся по прежней сумме
    let dl = dir.ancestors().nth(2).unwrap_or(&dir).join("dl");
    let archive_sha = |name: &str, k: &str| -> Result<String, String> {
        let was = key(&t, &format!("{cft}.{k}"))?;
        let mut found = [&dir, &dl].into_iter().filter_map(|d| std::fs::read(d.join(name)).ok()).map(|b| collect::sha_hex(&b));
        Ok(found.find(|s| s != was).unwrap_or_default())
    };
    for (section, name, value) in [
        ("chrome", "version", new.to_string()),
        ("chrome", "tag", new.to_string()),
        ("net", "target_profile", format!("chrome{}", major(new))),
        ("boringssl", "revision", deps_revision(&read(&src.join("DEPS"))?, "boringssl")?),
        (cft, "version", new.to_string()),
        (cft, "dir", dir.display().to_string()),
    ] {
        v = set_key(&v, section, name, &value)?;
    }
    if new != old {
        // сумма прежнего архива к новой версии не относится: нет архива — пусто, и --check красный
        v = set_key(&v, cft, "sha256_mac_arm64", &archive_sha("chrome-mac-arm64.zip", "sha256_mac_arm64")?)?;
        v = set_key(&v, cft, "sha256_linux64", &archive_sha("chrome-linux64.zip", "sha256_linux64")?)?;
    }

    // точные версии крейтов: versions.toml и манифест вместе
    let v8_old = key(&t, "v8.crate")?;
    let v8_new = o.v8_version.as_deref().unwrap_or(v8_old);
    for (section, dep, manifest, was, now) in [
        ("v8", "v8", V8_MANIFEST, v8_old, v8_new),
        ("skia", "skia-safe", SKIA_MANIFEST, key(&t, "skia.crate")?, o.skia.as_deref().unwrap_or(key(&t, "skia.crate")?)),
    ] {
        let text = read(&root.join(manifest))?;
        let text = set_dep(&text, dep, was, now).or_else(|e| set_dep(&text, dep, now, now).map_err(|_| format!("{manifest}: {e}")))?;
        if was != now {
            v = set_key(&v, section, "crate", now)?;
            writes.insert(manifest.into(), text.into_bytes());
        }
    }
    writes.insert("versions.toml".into(), v.into_bytes());

    // метка версии в генераторе CDP
    let generator = read(&root.join(CDP_GEN))?;
    let was = format!("Chromium {old} (js_protocol — V8 {v8_old})");
    let now = format!("Chromium {new} (js_protocol — V8 {v8_new})");
    if !generator.contains(&was) && !generator.contains(&now) {
        return Err(format!("{CDP_GEN}: нет метки «{was}»"));
    }
    writes.insert(CDP_GEN.into(), generator.replace(&was, &now).into_bytes());
    Ok(Plan { writes, removes })
}

/// Незакоммиченные правки в файлах плана: запись их затёрла бы. Файл, где уже лежит плановое содержимое, — не правка,
/// а след прерванного запуска.
fn refuse_dirty(root: &Path, p: &Plan, locks: &[(&str, &str)]) -> Result<(), String> {
    let mut c = Command::new("git");
    c.current_dir(root).args(["status", "--porcelain", "-z", "--no-renames", "--untracked-files=all", "--"]);
    c.args([DATA, "versions.toml", LOCK, V8_MANIFEST, SKIA_MANIFEST, CDP_GEN, CDP_OUT]);
    let r = c.stdin(Stdio::null()).output().map_err(|e| format!("git status: {e}"))?;
    if !r.status.success() {
        return Err(format!("git status: {}", String::from_utf8_lossy(&r.stderr).trim()));
    }
    let mut dirty = Vec::new();
    for f in String::from_utf8_lossy(&r.stdout).split('\0').filter_map(|l| l.get(3..)) {
        let ours = match p.writes.get(f) {
            Some(b) => std::fs::read(root.join(f)).ok().as_ref() == Some(b),
            None if f == LOCK && !locks.is_empty() => {
                let l = locked(root)?;
                locks.iter().all(|(n, v)| l.get(*n).is_some_and(|x| x.len() == 1 && x[0] == *v))
            }
            None => !p.removes.iter().any(|x| x == f),
        };
        if !ours {
            dirty.push(f.to_string());
        }
    }
    if dirty.is_empty() {
        return Ok(());
    }
    let tail = if dirty.len() > 5 { ", …" } else { "" };
    Err(format!("незакоммиченные правки ({}), команда их затрёт: {}{tail}", dirty.len(), dirty[..dirty.len().min(5)].join(", ")))
}

/// Записывает план и обновляет `Cargo.lock`; при любой ошибке возвращает прежнее содержимое.
fn apply(root: &Path, p: &Plan, locks: &[(&str, &str)], online: bool) -> Result<(), String> {
    let mut touched: Vec<&str> = p.writes.keys().chain(&p.removes).map(String::as_str).collect();
    if !locks.is_empty() {
        touched.push(LOCK);
    }
    let mut before = Vec::new();
    for f in touched {
        let path = root.join(f);
        let b = if path.exists() { Some(std::fs::read(&path).map_err(|e| format!("{f}: {e}"))?) } else { None };
        before.push((path, b));
    }
    let Err(e) = install(root, p, locks, online) else { return Ok(()) };
    let mut failed = Vec::new();
    for (path, b) in before {
        let r = match b {
            Some(b) if std::fs::read(&path).ok().as_ref() != Some(&b) => write(&path, &b),
            None if path.exists() => std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display())),
            _ => Ok(()),
        };
        failed.extend(r.err());
    }
    if failed.is_empty() { Err(format!("{e}; файлы возвращены")) } else { Err(format!("{e}; не возвращено: {}", failed.join(", "))) }
}

/// `versions.toml` — последним: пока в нём прежняя версия, прерванный запуск можно повторить.
fn install(root: &Path, p: &Plan, locks: &[(&str, &str)], online: bool) -> Result<(), String> {
    const LAST: &str = "versions.toml";
    for (f, b) in p.writes.iter().filter(|(f, _)| *f != LAST) {
        write(&root.join(f), b)?;
    }
    for f in &p.removes {
        std::fs::remove_file(root.join(f)).map_err(|e| format!("{f}: {e}"))?;
    }
    for (name, version) in locks {
        cargo_lock(root, name, version, online)?;
    }
    p.writes.get(LAST).map_or(Ok(()), |b| write(&root.join(LAST), b))
}

/// `'<имя>_revision': '<ревизия>'` из DEPS.
fn deps_revision(deps: &str, name: &str) -> Result<String, String> {
    let k = format!("'{name}_revision':");
    deps.lines()
        .find_map(|l| l.trim().strip_prefix(&k))
        .and_then(|v| v.split('\'').nth(1))
        .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_string)
        .ok_or(format!("DEPS: нет {name}_revision"))
}

fn cargo_home(root: &Path) -> PathBuf {
    // путь реестра cargo; относительный — от корня, как и CARGO_TARGET_DIR
    root.join(std::env::var_os("CARGO_HOME").unwrap_or_else(|| "/Volumes/Untra/cargo".into()))
}

/// `js_protocol.pdl` берётся из исходников крейта `v8` (движок — его версии, ADR 012).
fn js_protocol(cargo_home: &Path, v8_version: &str) -> Result<PathBuf, String> {
    let src = cargo_home.join("registry/src");
    std::fs::read_dir(&src)
        .map_err(|e| format!("{}: {e}", src.display()))?
        .flatten()
        .map(|e| e.path().join(format!("v8-{v8_version}/v8/include/js_protocol.pdl")))
        .find(|p| p.is_file())
        .ok_or(format!("в {} нет исходников крейта v8 {v8_version}: сначала cargo fetch", src.display()))
}

fn run(cmd: &mut Command, what: &str) -> Result<(), String> {
    let r = cmd.stdin(Stdio::null()).output().map_err(|e| format!("{what}: {e}"))?;
    if r.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&r.stderr).to_string();
    let last: Vec<&str> = err.lines().rev().take(5).collect();
    Err(format!("{what}: {}: {}", r.status, last.into_iter().rev().collect::<Vec<_>>().join(" | ")))
}

fn generate_cdp(tmp: &Path, generator: &[u8], src: &Path, js_pdl: &Path) -> Result<Vec<u8>, String> {
    let pdl = tmp.join("pdl");
    for f in files(&src.join(PDL))?.iter().filter(|f| f.ends_with(".pdl")) {
        write(&pdl.join(f), read(&src.join(PDL).join(f))?.as_bytes())?;
    }
    write(&pdl.join("js_protocol.pdl"), read(js_pdl)?.as_bytes())?;
    let (source, exe, result) = (tmp.join("gen_protocol.rs"), tmp.join("gen_protocol"), tmp.join("protocol.rs"));
    write(&source, generator)?;
    run(Command::new("rustc").args(["--edition", "2024", "-O"]).arg(&source).arg("-o").arg(&exe), "сборка генератора CDP")?;
    run(Command::new(&exe).arg(&pdl).arg(&result), "генератор CDP")?;
    std::fs::read(&result).map_err(|e| format!("{}: {e}", result.display()))
}

fn cargo_lock(root: &Path, name: &str, version: &str, online: bool) -> Result<(), String> {
    let mut c = Command::new("cargo");
    c.current_dir(root).args(["update", "-p", name, "--precise", version]);
    if !online {
        c.arg("--offline");
    }
    run(&mut c, &format!("Cargo.lock {name} {version}"))
}

fn run_gate(out: &mut Out, root: &Path, args: &[&str], online: bool) -> bool {
    let name = args.join(" ");
    let mut c = Command::new("bash");
    c.current_dir(root).arg("./x").args(args);
    if !online {
        // `./x` сам зовёт cargo build: без этого он пошёл бы в реестр
        c.env("CARGO_NET_OFFLINE", "true");
    }
    match c.stdin(Stdio::null()).output() {
        Ok(r) => {
            let ok = r.status.success();
            out.line(format!("{name}: {}", if ok { "зелёные" } else { "КРАСНЫЕ" }));
            if !ok {
                let text = String::from_utf8_lossy(&r.stdout);
                let last: Vec<&str> = text.lines().rev().take(3).collect();
                for l in last.into_iter().rev() {
                    out.line(format!("  {l}"));
                }
            }
            ok
        }
        Err(e) => {
            out.line(format!("{name}: {e}"));
            false
        }
    }
}

// ---------- загрузка (только --fetch) ----------

fn fetched_dir(refs: &Path, version: &str) -> PathBuf {
    refs.join(format!("chromium-data-{version}"))
}

/// Шаблоны разреженной выборки: ровно то, что читает команда.
fn sparse_patterns(have: &BTreeSet<String>) -> Vec<String> {
    let mut p = vec!["/DEPS".to_string(), "/chrome/VERSION".to_string(), format!("/{PDL}/**/*.pdl")];
    p.extend(have.iter().filter(|f| !f.ends_with(".idl") && !is_own(f)).map(|f| format!("/{f}")));
    p.extend(idl_roots(have).into_iter().map(|r| format!("/{r}/**/*.idl")));
    p
}

fn fetch(root: &Path, refs: &Path, version: &str) -> Result<PathBuf, String> {
    let dir = fetched_dir(refs, version);
    if dir.exists() {
        return Err(format!("{} уже есть: запуск без --fetch возьмёт его", dir.display()));
    }
    let patterns = sparse_patterns(&files(&root.join(DATA))?);
    // недокачанное не должно сойти за готовое: имя меняется в самом конце
    let part = refs.join(format!("chromium-data-{version}.part-{}", std::process::id()));
    run(
        Command::new("git")
            .args(["clone", "--quiet", "--depth", "1", "--filter=blob:none", "--no-checkout", "--branch", version, CHROMIUM_GIT])
            .arg(&part),
        "загрузка дерева Chromium",
    )?;
    run(Command::new("git").arg("-C").arg(&part).args(["sparse-checkout", "set", "--no-cone"]).args(&patterns), "sparse-checkout")?;
    run(Command::new("git").arg("-C").arg(&part).args(["checkout", "--quiet"]), "выборка файлов Chromium")?;
    std::fs::rename(&part, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

// ---------- разница данных ----------

/// Имена по видам: вид → множество.
type Names = BTreeMap<&'static str, BTreeSet<String>>;

struct Report {
    old: Names,
    new: Names,
    notes: Vec<String>,
}

impl Report {
    fn rows(&self) -> Vec<(&'static str, Vec<String>, Vec<String>)> {
        let empty = BTreeSet::new();
        let kinds: BTreeSet<&'static str> = self.old.keys().chain(self.new.keys()).copied().collect();
        kinds
            .into_iter()
            .map(|k| {
                let (a, b) = (self.old.get(k).unwrap_or(&empty), self.new.get(k).unwrap_or(&empty));
                (k, b.difference(a).cloned().collect(), a.difference(b).cloned().collect())
            })
            .collect()
    }

    fn text(&self) -> String {
        let mut s = String::new();
        for n in &self.notes {
            let _ = writeln!(s, "{n}");
        }
        for (k, added, gone) in self.rows() {
            let _ = writeln!(s, "## {k}: новых {}, исчезло {}", added.len(), gone.len());
            for n in added {
                let _ = writeln!(s, "+ {n}");
            }
            for n in gone {
                let _ = writeln!(s, "- {n}");
            }
        }
        s
    }

    fn brief(&self, out: &mut Out) {
        let list = |v: &[String]| {
            let tail = if v.len() > 5 { ", …" } else { "" };
            format!("{}{tail}", v.iter().take(5).cloned().collect::<Vec<_>>().join(", "))
        };
        for (k, added, gone) in self.rows() {
            out.line(format!("{k}: новых {}, исчезло {}", added.len(), gone.len()));
            for (sign, v) in [("+", added), ("-", gone)] {
                if !v.is_empty() {
                    out.line(format!("  {sign} {}", list(&v)));
                }
            }
        }
        for n in &self.notes {
            out.line(n.clone());
        }
    }
}

/// Прежние данные против плана; CDP — по дереву прежней версии, если оно есть на томе.
fn report(data: &Path, src: &Path, plan: &Plan, old_src: Option<&Path>) -> Result<Report, String> {
    let (mut old, mut new) = (Names::new(), Names::new());
    let have = files(data)?;
    let prefix = format!("{DATA}/");
    let mut after: BTreeSet<String> = have.clone();
    after.extend(plan.writes.keys().filter_map(|f| f.strip_prefix(&prefix)).map(str::to_string));
    for f in &plan.removes {
        after.remove(f.strip_prefix(&prefix).unwrap_or(f));
    }
    for f in have.iter().filter(|f| f.ends_with(".idl")) {
        idl_names(&read(&data.join(f))?, &mut old);
    }
    for f in after.iter().filter(|f| f.ends_with(".idl")) {
        idl_names(&read(&src.join(f))?, &mut new);
    }
    old.insert("свойства CSS", css_names(&read(&data.join(CSS_PROPERTIES))?)?);
    new.insert("свойства CSS", css_names(&read(&src.join(CSS_PROPERTIES))?)?);

    let mut notes = Vec::new();
    match old_src {
        Some(o) => {
            old.insert("CDP", pdl_names(&o.join(PDL))?);
            new.insert("CDP", pdl_names(&src.join(PDL))?);
        }
        None => notes.push("CDP: разница не посчитана — нет .pdl прежней версии".into()),
    }
    let deps = read(&src.join("DEPS"))?;
    let old_deps = old_src.and_then(|o| std::fs::read_to_string(o.join("DEPS")).ok());
    for name in ["boringssl", "skia", "angle", "swiftshader", "v8"] {
        let now = deps_revision(&deps, name)?;
        let was = old_deps.as_deref().and_then(|d| deps_revision(d, name).ok());
        if was.as_ref() != Some(&now) {
            notes.push(format!("DEPS {name}: {} → {now}", was.as_deref().unwrap_or("неизвестно")));
        }
    }
    Ok(Report { old, new, notes })
}

/// Текст IDL без комментариев и расширенных атрибутов; строки остаются.
fn strip_idl(src: &str) -> String {
    let mut o = String::with_capacity(src.len());
    let mut depth = 0usize;
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        let skip = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |i| i + 2)
        } else if c == '"' {
            let end = rest[1..].find('"').map_or(rest.len(), |i| i + 2);
            if depth == 0 {
                o.push_str(&rest[..end]);
            }
            end
        } else {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    o.push(' ');
                }
                _ if depth == 0 => o.push(c),
                _ => {}
            }
            c.len_utf8()
        };
        rest = &rest[skip..];
    }
    o
}

/// Делит по `sep` вне скобок и строк.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let (mut depth, mut quoted, mut from) = (0i32, false, 0);
    let mut v = Vec::new();
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' | '{' | '<' => depth += 1,
            ')' | '}' | '>' => depth -= 1,
            c if c == sep && depth == 0 => {
                v.push(s[from..i].trim());
                from = i + c.len_utf8();
            }
            _ => {}
        }
    }
    v.push(s[from..].trim());
    v.retain(|x| !x.is_empty());
    v
}

fn last_ident(s: &str) -> &str {
    s.trim_end()
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .next()
        .unwrap_or_default()
}

/// Имя члена: у операции — перед последней верхней скобкой, у прочих — последнее слово до `=`.
fn member_name(m: &str) -> String {
    let first = m.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or_default();
    if matches!(first, "constructor" | "iterable" | "async_iterable" | "maplike" | "setlike" | "stringifier") {
        return if first == "stringifier" && m.contains("attribute") { last_ident(m).into() } else { first.into() };
    }
    let words: Vec<&str> = m.split_whitespace().collect();
    if m.ends_with(')') && !words.contains(&"attribute") {
        let (mut depth, mut open) = (0, 0);
        for (i, c) in m.char_indices() {
            match c {
                '(' => {
                    if depth == 0 {
                        open = i;
                    }
                    depth += 1;
                }
                ')' => depth -= 1,
                _ => {}
            }
        }
        let name = last_ident(&m[..open]);
        return if matches!(first, "getter" | "setter" | "deleter") { format!("{first} {name}") } else { name.into() };
    }
    last_ident(split_top(m, '=').first().unwrap_or(&m)).into()
}

fn idl_names(src: &str, acc: &mut Names) {
    let text = strip_idl(src);
    let mut add = |k: &'static str, n: String| {
        acc.entry(k).or_default().insert(n);
    };
    // `enum E {…}` без точки с запятой в конце сливался бы со следующим объявлением: делим и по телу
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = rest.find([';', '{']).unwrap_or(rest.len());
        let head = rest[..end].trim();
        let mut body = "";
        let mut next = end + 1;
        if rest[end..].starts_with('{') {
            let mut depth = 0;
            let close = rest[end..].char_indices().find_map(|(i, c)| {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(end + i)
            });
            let close = close.unwrap_or(rest.len());
            body = &rest[end + 1..close];
            next = close + 1;
        }
        let decl = head.split(':').next().unwrap_or_default();
        let words: Vec<&str> = decl.split_whitespace().filter(|w| *w != "partial").collect();
        let (kind, member, name) = match words.as_slice() {
            ["interface", "mixin", n] => ("интерфейсы", "члены", *n),
            ["interface" | "namespace", n] | ["callback", "interface", n] => ("интерфейсы", "члены", *n),
            ["dictionary", n] => ("словари", "поля словарей", *n),
            ["enum", n] => ("перечисления", "значения перечислений", *n),
            [target, "includes", mixin] => {
                add("includes", format!("{target} includes {mixin}"));
                ("", "", "")
            }
            _ => ("", "", ""),
        };
        if !name.is_empty() {
            add(kind, name.to_string());
            let sep = if kind == "перечисления" { ',' } else { ';' };
            for m in split_top(body, sep) {
                let m = if sep == ',' { m.trim_matches('"').to_string() } else { member_name(m) };
                add(member, format!("{name}.{m}"));
            }
        }
        rest = rest.get(next..).unwrap_or_default().trim_start();
    }
}

fn css_names(json5: &str) -> Result<BTreeSet<String>, String> {
    let v: BTreeSet<String> = json5
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("name: \"")?.split('"').next())
        .map(str::to_string)
        .collect();
    if v.is_empty() { Err("css_properties.json5: не найдено ни одного свойства".into()) } else { Ok(v) }
}

fn pdl_names(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut v = BTreeSet::new();
    for f in files(dir)?.iter().filter(|f| f.ends_with(".pdl")) {
        let mut domain = String::new();
        for l in read(&dir.join(f))?.lines() {
            let w: Vec<&str> = l.split_whitespace().filter(|w| !matches!(*w, "experimental" | "deprecated")).collect();
            match (l.len() - l.trim_start().len(), w.as_slice()) {
                (0, ["domain", n]) => {
                    domain = (*n).to_string();
                    v.insert(domain.clone());
                }
                (2, [k @ ("command" | "event" | "type"), n, ..]) => {
                    v.insert(format!("{k} {domain}.{n}"));
                }
                _ => {}
            }
        }
    }
    if v.is_empty() { Err(format!("{}: нет доменов CDP", dir.display())) } else { Ok(v) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "157.0.8103.78";
    const NEW: &str = "158.0.8200.10";
    const REV_OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const REV_NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const CORE: &str = "third_party/blink/renderer/core";

    fn put(dir: &Path, f: &str, text: &str) {
        write(&dir.join(f), text.as_bytes()).unwrap();
    }

    fn deps(rev: &str) -> String {
        ["boringssl", "skia", "angle", "swiftshader", "v8"].map(|n| format!("  '{n}_revision': '{rev}',\n")).concat()
    }

    /// Дерево Chromium из подставных файлов.
    fn source(dir: &Path, version: &str, rev: &str) {
        let p: Vec<&str> = version.split('.').collect();
        put(dir, "chrome/VERSION", &format!("MAJOR={}\nMINOR={}\nBUILD={}\nPATCH={}\n", p[0], p[1], p[2], p[3]));
        put(dir, "DEPS", &deps(rev));
        put(dir, "net/base/registry_controlled_domains/effective_tld_names.dat", version);
        put(dir, CSS_PROPERTIES, "{\n  data: [\n    {\n      name: \"color\",\n    },\n  ],\n}\n");
        put(dir, &format!("{CORE}/dom/a.idl"), "interface A { undefined f(); };");
        put(dir, &format!("{PDL}/domains/Page.pdl"), "domain Page\n  command enable\n");
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let r = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(r.status.success(), "{args:?}: {}", String::from_utf8_lossy(&r.stderr));
        String::from_utf8_lossy(&r.stdout).trim().to_string()
    }

    fn commit(dir: &Path) -> String {
        git(dir, &["init", "-q"]);
        git(dir, &["add", "-A", "-f"]);
        let id = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"];
        git(dir, &[&id[..], &["commit", "-q", "-m", "t"]].concat());
        git(dir, &["rev-parse", "HEAD"])
    }

    /// `repo` для полного запуска `bump`: генератор CDP собирается, `./x` пишет свои аргументы и режим сети в `gates.log`
    /// рядом с репозиторием, всё закоммичено. Версия у каждого теста своя: по ней назван временный каталог команды.
    fn runnable(name: &str, new: &str) -> (PathBuf, PathBuf) {
        let root = repo(name);
        let src = root.with_file_name("src");
        source(&src, new, REV_NEW);
        put(
            &root,
            CDP_GEN,
            &format!("fn main() {{ std::fs::write(std::env::args().nth(2).unwrap(), \"// Chromium {OLD} (js_protocol — V8 152.2.0).\\n\").unwrap() }}\n"),
        );
        put(&root, "x", "echo \"$* сеть=${CARGO_NET_OFFLINE:-да}\" >> ../gates.log\n");
        commit(&root);
        (root, src)
    }

    fn run_bump(root: &Path, src: &Path, new: &str, more: &[&str]) -> Result<bool, String> {
        let o = opts(&[&[new, "--from", src.to_str().unwrap()][..], more].concat()).unwrap();
        bump(&mut Out { lines: Vec::new() }, root, &o)
    }

    #[test]
    fn lock_failure_stops_before_gates_and_restores() {
        let new = "158.0.8200.11";
        let (root, src) = runnable("lock", new);
        // версии нет в реестре на диске, сеть запрещена
        let r = run_bump(&root, &src, new, &["--skia", "0.999.0"]);
        assert!(!root.with_file_name("gates.log").exists(), "ворота запущены после сбоя Cargo.lock");
        assert!(r.unwrap_err().contains("Cargo.lock skia-safe"));
        assert_eq!(git(&root, &["status", "--porcelain"]), "", "файлы не возвращены");
    }

    #[test]
    fn gates_stay_offline_without_fetch() {
        let new = "158.0.8200.12";
        let (root, src) = runnable("offline", new);
        run_bump(&root, &src, new, &[]).unwrap();
        let log = read(&root.with_file_name("gates.log")).unwrap();
        assert_eq!(log.lines().count(), GATES.len());
        assert!(log.lines().all(|l| l.ends_with("сеть=true")), "{log}");
    }

    #[test]
    fn uncommitted_edits_are_refused_before_any_write() {
        let new = "158.0.8200.13";
        let (root, src) = runnable("dirty", new);
        let css = format!("{DATA}/net/base/registry_controlled_domains/effective_tld_names.dat");
        for (f, text) in [(css.as_str(), "своё"), (CDP_OUT, "своё"), (&format!("{DATA}/{CORE}/dom/mine.idl"), "interface Mine {};")] {
            let was = std::fs::read(root.join(f)).ok();
            put(&root, f, text);
            let status = git(&root, &["status", "--porcelain"]);
            let r = run_bump(&root, &src, new, &["--no-gates"]);
            assert_eq!(read(&root.join(f)).unwrap_or_default(), text, "правка затёрта");
            assert!(r.unwrap_err().contains(f), "{f}");
            assert_eq!(git(&root, &["status", "--porcelain"]), status);
            match was {
                Some(b) => write(&root.join(f), &b).unwrap(),
                None => std::fs::remove_file(root.join(f)).unwrap(),
            }
        }
        // правка вне путей плана не мешает
        put(&root, "README", "своё");
        run_bump(&root, &src, new, &["--no-gates"]).unwrap();
    }

    #[test]
    fn interrupted_run_can_be_repeated() {
        let new = "158.0.8200.14";
        let (root, src) = runnable("repeat", new);
        // процесс убит перед записью versions.toml: всё остальное из плана уже на месте
        let p = plan(&root, &src, &opts(&[new]).unwrap()).unwrap();
        for (f, b) in p.writes.iter().filter(|(f, _)| *f != "versions.toml") {
            write(&root.join(f), b).unwrap();
        }
        run_bump(&root, &src, new, &["--no-gates"]).unwrap();
        assert_eq!(key(&versions(&root).unwrap(), "chrome.version").unwrap(), new);
        assert!(!check(&root).unwrap().join("\n").contains(DATA));
    }

    /// Репозиторий, где все версии сходятся на `OLD`.
    fn repo(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("untra-bump-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("repo");
        let tools = base.join("tools/chrome").join(OLD);
        let sha = "0".repeat(64);
        let wpt = base.join("wpt");
        put(&wpt, "a.html", "a");
        let head = commit(&wpt);
        put(
            &root,
            "versions.toml",
            &format!(
                "# источник\n[chrome]\nversion = \"{OLD}\"\ntag = \"{OLD}\"\n\n[v8]\ncrate = \"152.2.0\"\n\n[skia]\ncrate = \"0.157.0\"\n\n\
                 [net]\nwreq = \"6.0.0\"\nbtls = \"0.5.6\"\ntarget_profile = \"chrome157\"\n\n\
                 [boringssl]\nrevision = \"{REV_OLD}\"\n\n[tools.chrome_for_testing]\nversion = \"{OLD}\"\ndir = \"{}\"   # каталоги\n\
                 sha256_mac_arm64 = \"{sha}\"\nsha256_linux64 = \"{sha}\"\n\n[tools.lima]\nversion = \"2.3.0\"\n\n\
                 [wpt]\ncommit = \"{head}\"\ndir = \"{}\"\n",
                tools.display(),
                wpt.display()
            ),
        );
        let lock: String = [("v8", "152.2.0"), ("skia-safe", "0.157.0"), ("skia-bindings", "0.157.0"), ("wreq", "6.0.0"), ("btls", "0.5.6"), ("btls-sys", "0.5.6")]
            .map(|(n, v)| format!("[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n\n"))
            .concat();
        put(&root, "Cargo.lock", &lock);
        put(&root, V8_MANIFEST, "[workspace.dependencies]\nv8 = { version = \"=152.2.0\", features = [\"x\"] }\n");
        put(&root, SKIA_MANIFEST, "[dependencies]\nskia-safe = { version = \"=0.157.0\" }\n");
        let label = format!("// Chromium {OLD} (js_protocol — V8 152.2.0).\n");
        put(&root, CDP_GEN, &label);
        put(&root, CDP_OUT, &label);
        put(&root, "third_party/btls-sys/UNTRA-CHANGES", REV_OLD);
        put(&root, "crates/net/src/chrome.rs", "    name: \"chrome157\",\n");
        put(&root, "reference/linux-x64/chrome-157.0.8103.78/meta.json", &format!("{{\"chrome_version\":\"{OLD}\"}}"));
        put(&root, "reference/wpt/chrome-157.0.8103.78/dom.json", &format!("{{\"chrome\":\"{OLD}\"}}"));
        let data = root.join(DATA);
        source(&data, OLD, REV_OLD);
        for extra in ["chrome", "third_party/blink/public"] {
            std::fs::remove_dir_all(data.join(extra)).unwrap();
        }
        std::fs::remove_file(data.join("DEPS")).unwrap();
        put(&data, "LICENSE", "BSD");
        put(&data, PSL_NOTICE, &format!("Источник: Chromium {OLD},\nrefs/tags/{OLD}/x"));
        let mut sum = Sum::default();
        for f in files(&data).unwrap().iter().filter(|f| !is_own(f)) {
            sum.add(f, &std::fs::read(data.join(f)).unwrap());
        }
        put(&data, DATA_LABEL, &format!("{OLD}\n{}\n", sum.line()));
        root
    }

    fn opts(v: &[&str]) -> Result<Opts, String> {
        Opts::parse(&v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn args_reject_garbage() {
        let o = opts(&[NEW, "--from", "/d", "--skia", "0.158.0", "--no-gates"]).unwrap();
        assert_eq!((o.version.as_str(), o.fetch, o.no_gates, o.skia.as_deref()), (NEW, false, true, Some("0.158.0")));
        for bad in [&[] as &[&str], &["158"], &["158.0.x.1"], &[NEW, "--from"], &[NEW, "--zzz"], &[NEW, NEW], &["--check", NEW], &[NEW, "--fetch", "--from", "/d"]] {
            assert!(opts(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn check_is_green_and_names_every_mismatch() {
        let root = repo("check");
        assert_eq!(check(&root).unwrap(), Vec::<String>::new());
        let cases = [
            ("Cargo.lock", "152.2.0", "152.3.0", "Cargo.lock v8"),
            ("third_party/chromium-data/VERSION", OLD, NEW, "chromium-data/VERSION"),
            ("reference/linux-x64/chrome-157.0.8103.78/meta.json", OLD, NEW, "linux-x64"),
            ("reference/wpt/chrome-157.0.8103.78/dom.json", OLD, NEW, "reference/wpt"),
            ("crates/net/src/chrome.rs", "chrome157", "chrome156", "chrome.rs"),
            (CDP_OUT, OLD, NEW, CDP_OUT),
            ("versions.toml", "[wpt]\ncommit = \"", "[wpt]\ncommit = \"0", "коммит WPT"),
            ("third_party/chromium-data/third_party/blink/renderer/core/dom/a.idl", "f()", "g()", "файлы изменены, лишние"),
        ];
        for (file, from, to, want) in cases {
            let text = read(&root.join(file)).unwrap();
            put(&root, file, &text.replacen(from, to, 1));
            let bad = check(&root).unwrap();
            assert!(bad.len() == 1 && bad[0].contains(want), "{file}: {bad:?}");
            put(&root, file, &text);
        }
        let extra = root.join(DATA).join(CORE).join("dom/left.idl");
        write(&extra, b"interface Left {};").unwrap();
        let bad = check(&root).unwrap();
        assert!(bad.len() == 1 && bad[0].contains("файлы изменены, лишние"), "{bad:?}");
        std::fs::remove_file(&extra).unwrap();

        put(&root, "reference/windows-x64/chrome-156.0.1.1/meta.json", "{}");
        let bad = check(&root).unwrap();
        assert!(bad.len() == 1 && bad[0].contains("windows-x64"), "{bad:?}");
        std::fs::remove_file(root.join(DATA).join(DATA_LABEL)).unwrap();
        assert_eq!(check(&root).unwrap().len(), 3, "нет метки и нет суммы данных");
    }

    #[test]
    fn plan_updates_versions_data_and_labels() {
        let root = repo("plan");
        let src = root.with_file_name("src");
        source(&src, NEW, REV_NEW);
        put(&src, &format!("{CORE}/dom/b.idl"), "interface B {};");
        put(&src, "third_party/blink/web_tests/external/wpt/interfaces/z.idl", "interface Z {};");
        put(&root, &format!("{DATA}/{CORE}/dom/gone.idl"), "interface Gone {};");
        // как на томе: tools/chrome/<версия>/ и tools/dl/
        let tools = root.with_file_name("tools");
        put(&tools, &format!("chrome/{NEW}/chrome-linux64.zip"), "zip");
        put(&tools, "dl/chrome-mac-arm64.zip", "mac");
        let o = opts(&[NEW, "--skia", "0.158.0"]).unwrap();
        let p = plan(&root, &src, &o).unwrap();
        assert_eq!(p.removes, [format!("{DATA}/{CORE}/dom/gone.idl")]);
        let r = report(&root.join(DATA), &src, &p, None).unwrap();
        let interfaces = r.rows().into_iter().find(|x| x.0 == "интерфейсы").unwrap();
        assert_eq!((interfaces.1, interfaces.2), (vec!["B".to_string()], vec!["Gone".to_string()]));
        assert!(r.notes.iter().any(|n| n.starts_with("CDP: разница не посчитана")));

        apply(&root, &p, &[], false).unwrap();
        let data = root.join(DATA);
        assert!(data.join(CORE).join("dom/b.idl").is_file() && !data.join(CORE).join("dom/gone.idl").exists());
        assert!(!data.join("third_party/blink/web_tests").exists() && !data.join("DEPS").exists());
        assert_eq!(read(&data.join("LICENSE")).unwrap(), "BSD");
        assert!(!read(&data.join(PSL_NOTICE)).unwrap().contains(OLD));

        let text = read(&root.join("versions.toml")).unwrap();
        assert!(text.starts_with("# источник\n") && text.contains("   # каталоги") && text.contains("version = \"2.3.0\""));
        let t = versions(&root).unwrap();
        let (zip, mac) = (collect::sha_hex(b"zip"), collect::sha_hex(b"mac"));
        for (k, want) in [
            ("chrome.version", NEW),
            ("chrome.tag", NEW),
            ("net.target_profile", "chrome158"),
            ("boringssl.revision", REV_NEW),
            ("skia.crate", "0.158.0"),
            ("v8.crate", "152.2.0"),
            ("tools.chrome_for_testing.version", NEW),
            ("tools.chrome_for_testing.sha256_linux64", zip.as_str()),
            ("tools.chrome_for_testing.sha256_mac_arm64", mac.as_str()),
        ] {
            assert_eq!(key(&t, k).unwrap(), want, "{k}");
        }
        assert!(key(&t, "tools.chrome_for_testing.dir").unwrap().ends_with(NEW));
        // в tools/dl/ остался архив прежней версии: его сумма новой версии не приписывается
        let next = "159.0.1.1";
        source(&src, next, REV_NEW);
        let p2 = plan(&root, &src, &opts(&[next]).unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&p2.writes["versions.toml"]).contains("sha256_mac_arm64 = \"\""));
        assert!(read(&root.join(SKIA_MANIFEST)).unwrap().contains("\"=0.158.0\""));
        assert!(read(&root.join(CDP_GEN)).unwrap().contains(&format!("Chromium {NEW} (js_protocol — V8 152.2.0)")));

        // не переснятое и не перенесённое остаётся красным
        let bad = check(&root).unwrap().join("\n");
        for want in ["Cargo.lock skia-safe", "UNTRA-CHANGES", "chrome.rs", "linux-x64", "reference/wpt", CDP_OUT] {
            assert!(bad.contains(want), "нет {want}: {bad}");
        }
    }

    #[test]
    fn incomplete_or_foreign_source_is_refused() {
        let root = repo("source");
        let src = root.with_file_name("src");
        source(&src, NEW, REV_NEW);
        check_source(&src, NEW).unwrap();
        assert!(check_source(&src, "158.0.8200.11").is_err());
        assert!(check_source(&root.with_file_name("none"), NEW).is_err());
        std::fs::remove_dir_all(src.join("chrome")).unwrap();
        assert!(check_source(&src, NEW).is_err());

        let o = opts(&[NEW]).unwrap();
        std::fs::remove_file(src.join(CSS_PROPERTIES)).unwrap();
        assert!(plan(&root, &src, &o).err().unwrap().contains("css_properties.json5"));
        source(&src, NEW, REV_NEW);
        std::fs::remove_file(src.join(CORE).join("dom/a.idl")).unwrap();
        assert!(plan(&root, &src, &o).err().unwrap().contains("нет .idl"));
    }

    #[test]
    fn idl_names_cover_blink_dialect() {
        let mut n = Names::new();
        idl_names(
            "// interface No {};\n[Exposed=(Window,Worker), Doc=\"a;{\"] interface A : B {\n  /* x; */ const short C = 1;\n\
             [CallWith=S] constructor(optional D d = {});\n  readonly attribute (X or Y)? both;\n  attribute sequence<(X or Y)> list;\n\
             (X or Y) op([Z] (X or Y) a);\n  Promise<undefined> go();\n  getter T (unsigned long i);\n  iterable<K, V>;\n  stringifier;\n};\n\
             partial interface mixin M { undefined m(); };\nenum E { \"\", \"a-b\" };\ndictionary D { required T r; sequence<T> s = []; };\n\
             typedef (X or Y) U;\ncallback F = undefined (T a);\nA includes M;",
            &mut n,
        );
        let get = |k: &str| n[k].iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(get("интерфейсы"), ["A", "M"]);
        assert_eq!(get("члены"), ["A.C", "A.both", "A.constructor", "A.getter T", "A.go", "A.iterable", "A.list", "A.op", "A.stringifier", "M.m"]);
        assert_eq!(get("значения перечислений"), ["E.", "E.a-b"]);
        assert_eq!(get("поля словарей"), ["D.r", "D.s"]);
        assert_eq!(get("includes"), ["A includes M"]);
    }

    #[test]
    fn cdp_names_and_fetch_patterns() {
        let dir = std::env::temp_dir().join(format!("untra-bump-pdl-{}", std::process::id()));
        put(&dir, "domains/P.pdl", "experimental domain P\n  deprecated command c\n    parameters\n      string type\n  event e\n  type T extends string\n");
        let v = pdl_names(&dir).unwrap();
        assert_eq!(v.iter().map(String::as_str).collect::<Vec<_>>(), ["P", "command P.c", "event P.e", "type P.T"]);

        let have: BTreeSet<String> =
            ["LICENSE", "VERSION", "net/http/x.json", "third_party/blink/renderer/core/dom/a.idl"].map(String::from).into();
        let p = sparse_patterns(&have);
        assert!(p.contains(&"/net/http/x.json".into()) && p.contains(&"/third_party/blink/renderer/core/**/*.idl".into()));
        assert!(!p.iter().any(|x| x.contains("LICENSE") || x == "/VERSION"));
    }
}
