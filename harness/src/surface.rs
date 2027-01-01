//! `./x surface`: полнота и вид интерфейсов Untra против Chrome (ADR 111). Тот же обход, что у
//! `./x shape` (`harness/collect/shape.js`), но расхождения сгруппированы по поверхности
//! (нет интерфейса, лишний, нет свойства, порядок, typeof, дескриптор, текст функции, length и name),
//! а отсутствующие интерфейсы упорядочены по частоте в скриптах архивов `./x sites`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Out;
use crate::collect::{self, cfg};
use crate::shape::{self, Diff, Key, Shape};

const BASE: &str = "/Volumes/Untra/tmp/sites";

/// Группы поверхности; номер — индекс в `GROUPS`.
const GROUPS: [&str; 12] = [
    "нет интерфейса",
    "лишний интерфейс",
    "нет свойства",
    "лишнее свойство",
    "порядок ключей",
    "typeof/вид",
    "дескриптор",
    "toString",
    "length+name",
    "нет вложенного объекта",
    "прототип",
    "значение",
];
const G_MISSING: usize = 0;
const G_EXTRA: usize = 1;
const G_NOPROP: usize = 2;
const G_EXTRAPROP: usize = 3;
const G_ORDER: usize = 4;
const G_TYPEOF: usize = 5;
const G_DESC: usize = 6;
const G_TOSTRING: usize = 7;
const G_LENNAME: usize = 8;
const G_NESTED: usize = 9;
const G_PROTO: usize = 10;
const G_VALUE: usize = 11;

/// Владельцы «поверхности страницы»: `window`, `navigator`, `document`, `screen`.
const OWNERS: [&str; 4] = ["globalThis", "Navigator.prototype", "Document.prototype", "Screen.prototype"];

/// Верхний уровень: глобал без `.`, `<`, `%` внутри (интерфейс, пространство имён, глобальный объект).
fn is_top(path: &str) -> bool {
    shape::root_of(path) == path
}

fn parent(path: &str) -> Option<&str> {
    path.rfind('.').map(|i| &path[..i])
}

fn tag(v: &str) -> &str {
    v.split_once(':').map_or(v, |(t, _)| t)
}

/// Группа расхождения; `None` — не поверхность (вызовы, async) или уже учтено в группе владельца.
fn classify(d: &Diff, r: &Shape, g: &Shape) -> Option<usize> {
    let last = d.path.rsplit('.').next().unwrap_or(&d.path);
    Some(match d.kind {
        0 if is_top(&d.path) => G_MISSING,
        0 => match parent(&d.path) {
            // вложенный объект отсутствующего объекта входит в вес владельца; свойство глобала — в «нет свойства»
            Some(p) if g.objects.contains_key(p) => G_NESTED,
            _ => return None,
        },
        1 => G_EXTRA,
        2 => G_TYPEOF,
        3 => G_PROTO,
        4 => G_TOSTRING,
        5 if !d.path.contains('.') && r.objects.contains_key(&d.path) && !g.objects.contains_key(&d.path) => {
            return None;
        }
        5 => G_NOPROP,
        6 if !d.path.contains('.') && g.objects.contains_key(&d.path) && !r.objects.contains_key(&d.path) => {
            return None;
        }
        6 => G_EXTRAPROP,
        7 => G_DESC,
        8 if last == "length" || last == "name" => G_LENNAME,
        8 => {
            let (a, b) = d.detail.split_once(" → ").unwrap_or((&d.detail, ""));
            if tag(a) != tag(b) { G_TYPEOF } else { G_VALUE }
        }
        9 => G_ORDER,
        _ => return None,
    })
}

struct Surface {
    counts: [usize; GROUPS.len()],
    /// (группа, расхождение)
    items: Vec<(usize, usize)>,
    /// вне поверхности: исход вызовов, async
    calls: usize,
    asyncs: usize,
}

fn measure(r: &Shape, g: &Shape) -> (Surface, shape::Report) {
    let rep = shape::compare(r, g, None);
    let mut s = Surface { counts: [0; GROUPS.len()], items: Vec::new(), calls: 0, asyncs: 0 };
    for (i, d) in rep.diffs.iter().enumerate() {
        match classify(d, r, g) {
            Some(k) => {
                s.counts[k] += 1;
                s.items.push((k, i));
            }
            None if d.kind == 10 => s.calls += 1,
            None if d.kind == 11 => s.asyncs += 1,
            None => {}
        }
    }
    (s, rep)
}

fn total(s: &Surface) -> usize {
    s.counts.iter().sum()
}

// ---------- частота на сайтах ----------

struct Corpus {
    sites: usize,
    /// текст скриптов и страниц каждого сайта
    texts: Vec<String>,
}

fn load_corpus(base: &Path) -> Corpus {
    let mut texts = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("archive.json").is_file())
        .collect();
    dirs.sort();
    for dir in &dirs {
        let Ok(text) = std::fs::read_to_string(dir.join("archive.json")) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let mut all = String::new();
        for e in v["entries"].as_array().into_iter().flatten() {
            let is_text = e["headers"].as_array().into_iter().flatten().any(|h| {
                h[0].as_str().is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
                    && h[1].as_str().is_some_and(|t| {
                        let t = t.to_ascii_lowercase();
                        t.contains("javascript") || t.contains("ecmascript") || t.contains("html")
                    })
            });
            let Some(i) = e["body"].as_u64().filter(|_| is_text) else { continue };
            if let Ok(b) = std::fs::read(dir.join("b").join(i.to_string())) {
                all.push_str(&String::from_utf8_lossy(&b));
                all.push('\n');
            }
        }
        texts.push(all);
    }
    Corpus { sites: dirs.len(), texts }
}

/// Сайтов и упоминаний имени как целого идентификатора.
fn freq(c: &Corpus, name: &str) -> (usize, usize) {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let (mut sites, mut all) = (0, 0);
    for t in &c.texts {
        let bytes = t.as_bytes();
        let n = t
            .match_indices(name)
            .filter(|(i, _)| {
                let before = *i == 0 || !ident(bytes[i - 1]);
                let after = bytes.get(i + name.len()).is_none_or(|b| !ident(*b));
                before && after
            })
            .count();
        if n > 0 {
            sites += 1;
            all += n;
        }
    }
    (sites, all)
}

// ---------- вывод ----------

fn clip(t: &str, n: usize) -> String {
    if t.chars().count() <= n { t.to_string() } else { format!("{}…", t.chars().take(n).collect::<String>()) }
}

fn summary(platform: &str, s: &Surface) -> String {
    let parts: Vec<String> = GROUPS.iter().zip(s.counts).map(|(n, c)| format!("{n} {c}")).collect();
    format!("surface {platform}: отличий {}: {}", total(s), parts.join(", "))
}

fn report(out: &mut Out, platform: &str, r: &Shape, s: &Surface, rep: &shape::Report, corpus: &Corpus, page: (Option<&str>, usize)) {
    let (grep, skip) = page;
    out.line(summary(platform, s));
    if let Some(gr) = grep {
        let mut lines: Vec<String> = s
            .items
            .iter()
            .map(|&(k, i)| {
                let d = &rep.diffs[i];
                let w = if d.kind == 0 && is_top(&d.path) { format!(" (вес {})", d.weight) } else { String::new() };
                if d.detail.is_empty() {
                    format!("{}: {}{w}", GROUPS[k], d.path)
                } else {
                    format!("{}: {}: {}", GROUPS[k], d.path, clip(&d.detail, 160))
                }
            })
            .filter(|l| l.contains(gr))
            .collect();
        lines.sort();
        out.line(format!("по «{gr}»: {}", lines.len()));
        for l in lines.iter().skip(skip).take(40) {
            out.line(l.clone());
        }
        if lines.len() > skip + 40 {
            out.line(format!("… ещё {} (--skip {})", lines.len() - skip - 40, skip + 40));
        }
        return;
    }
    out.line(format!("вне счёта (исход вызовов, async): {}, {}", s.calls, s.asyncs));
    // отсутствующие интерфейсы по частоте
    let mut miss: Vec<(&str, usize, usize, usize)> = s
        .items
        .iter()
        .map(|&(k, i)| (k, &rep.diffs[i]))
        .filter(|(k, _)| *k == G_MISSING)
        .map(|(_, d)| {
            let (st, all) = freq(corpus, &d.path);
            (d.path.as_str(), d.weight, st, all)
        })
        .collect();
    miss.sort_by(|a, b| b.2.cmp(&a.2).then(b.3.cmp(&a.3)).then(b.1.cmp(&a.1)).then(a.0.cmp(b.0)));
    let wsum: usize = miss.iter().map(|m| m.1).sum();
    let seen = miss.iter().filter(|m| m.2 > 0).count();
    out.line(format!(
        "нет интерфейсов {} (вес {wsum}); встречаются в скриптах {seen} из них; архивов сайтов {}; по убыванию (сайтов/упоминаний/вес):",
        miss.len(),
        corpus.sites
    ));
    let top: Vec<String> = miss.iter().filter(|m| m.2 > 0).take(24).map(|m| format!("{} {}/{}/{}", m.0, m.2, m.3, m.1)).collect();
    for chunk in top.chunks(4) {
        out.line(format!("  {}", chunk.join("; ")));
    }
    // отсутствующие свойства window/navigator/document/screen по частоте
    let mut props: Vec<(String, usize, usize)> = s
        .items
        .iter()
        .map(|&(k, i)| (k, &rep.diffs[i]))
        .filter(|(k, _)| *k == G_NOPROP)
        .filter_map(|(_, d)| {
            let owner = if d.path.contains('.') { parent(&d.path)? } else { "globalThis" };
            let name = d.path.rsplit('.').next()?;
            (OWNERS.contains(&owner) && r.objects.contains_key(owner)).then(|| {
                let (st, all) = freq(corpus, name);
                (format!("{owner}.{name}").replace("globalThis.", "window."), st, all)
            })
        })
        .collect();
    props.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    let seen = props.iter().filter(|p| p.1 > 0).count();
    out.line(format!("нет свойств у window/Navigator/Document/Screen {}, встречаются в скриптах {seen}; по убыванию:", props.len()));
    let top: Vec<String> = props.iter().filter(|p| p.1 > 0).take(16).map(|p| format!("{} {}/{}", p.0, p.1, p.2)).collect();
    for chunk in top.chunks(2) {
        out.line(format!("  {}", chunk.join("; ")));
    }
    // крупнейшие интерфейсы по числу отличий
    let mut by: BTreeMap<&str, usize> = BTreeMap::new();
    for &(k, i) in &s.items {
        if k != G_MISSING {
            *by.entry(shape::root_of(&rep.diffs[i].path)).or_default() += 1;
        }
    }
    let mut by: Vec<(&str, usize)> = by.into_iter().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    out.line(format!("крупнейшие интерфейсы по отличиям (всего {}):", by.len()));
    let top: Vec<String> = by.iter().take(16).map(|(n, c)| format!("{n} {c}")).collect();
    for chunk in top.chunks(4) {
        out.line(format!("  {}", chunk.join("; ")));
    }
}

// ---------- самопроверка ----------

type Spoil = fn(&mut Shape);

fn first_key(s: &Shape, pick: impl Fn(&str, &Key) -> bool) -> Option<(String, usize)> {
    s.objects.iter().find_map(|(p, o)| o.keys.iter().position(|k| pick(p, k)).map(|i| (p.clone(), i)))
}

fn self_check(out: &mut Out, reference: &Value) -> bool {
    let r = shape::shape(reference);
    let (same, _) = measure(&r, &shape::shape(reference));
    let mut ok = total(&same) == 0;
    out.line(format!("эталон против себя: отличий {}", total(&same)));
    let plain = |p: &str, k: &Key| !k.accessor && p != "globalThis" && k.name != "length" && k.name != "name";
    let cases: [(usize, &str, Spoil); 12] = [
        (G_MISSING, "убран интерфейс", |b| {
            let p = b.objects.iter().find(|(p, o)| is_top(p) && !o.func && !p.starts_with('%') && p.as_str() != "globalThis").map(|(p, _)| p.clone());
            b.objects.remove(&p.expect("интерфейс"));
        }),
        (G_NESTED, "убран вложенный объект", |b| {
            let p = b.objects.keys().find(|p| p.ends_with("<get>") && parent(p).is_some_and(|q| b.objects.contains_key(q))).cloned();
            b.objects.remove(&p.expect("геттер"));
        }),
        (G_EXTRA, "лишний интерфейс", |b| {
            let c = b.objects.values().find(|o| !o.func).cloned().expect("объект");
            b.objects.insert("ЛишнийИнтерфейс".into(), c);
        }),
        (G_NOPROP, "убрано свойство", |b| {
            let o = b.objects.values_mut().find(|o| o.keys.len() >= 3).expect("объект");
            o.keys.remove(0);
        }),
        (G_EXTRAPROP, "лишнее свойство", |b| {
            let o = b.objects.values_mut().find(|o| o.keys.len() >= 3).expect("объект");
            o.keys.push(Key { name: "лишнее".into(), flags: "w".into(), accessor: false, val: "u".into() });
        }),
        (G_ORDER, "перестановка ключей", |b| {
            let o = b.objects.values_mut().find(|o| o.keys.len() >= 3).expect("объект");
            o.keys.swap(0, 2);
        }),
        (G_TYPEOF, "вид объекта", |b| {
            let o = b.objects.values_mut().find(|o| o.keys.len() >= 3).expect("объект");
            o.class.push('X');
        }),
        (G_DESC, "флаги свойства", |b| {
            let o = b.objects.values_mut().find(|o| o.keys.len() >= 3).expect("объект");
            o.keys[0].flags.push('?');
        }),
        (G_TOSTRING, "текст функции", |b| {
            let o = b.objects.values_mut().find(|o| o.func && o.src.is_none() && o.ctor).expect("функция");
            o.src = Some("function f() {}".into());
        }),
        (G_LENNAME, "length функции", |b| {
            let o = b.objects.values_mut().find(|o| o.func && o.keys.iter().any(|k| k.name == "length")).expect("функция");
            o.keys.iter_mut().find(|k| k.name == "length").expect("length").val = "d:9999".into();
        }),
        (G_PROTO, "прототип", |b| {
            let o = b.objects.values_mut().find(|o| o.proto.is_some()).expect("объект");
            o.proto = Some("нет такого".into());
        }),
        (G_VALUE, "значение свойства", |b| {
            let (p, i) = first_key(b, |p, k| k.val.starts_with("s:") && !k.accessor && k.name != "name" && p != "globalThis").expect("строка");
            b.objects.get_mut(&p).expect("объект").keys[i].val.push('?');
        }),
    ];
    for (group, what, spoil) in cases {
        let mut bad = shape::shape(reference);
        spoil(&mut bad);
        let (s, _) = measure(&r, &bad);
        let found = s.counts[group] > 0;
        ok &= found;
        out.line(format!("  порча «{what}» → {}: {}", GROUPS[group], if found { format!("найдена ({})", s.counts[group]) } else { "НЕ НАЙДЕНА".into() }));
    }
    // порча typeof значения: тег значения данных меняется
    let mut bad = shape::shape(reference);
    let hit = first_key(&bad, plain).map(|(p, i)| {
        let k = &mut bad.objects.get_mut(&p).expect("объект").keys[i];
        k.val = if k.val.starts_with("s:") { "d:1".into() } else { "s:x".into() };
    });
    let (s, _) = measure(&r, &bad);
    let found = hit.is_some() && s.counts[G_TYPEOF] > 0;
    ok &= found;
    out.line(format!("  порча «тип значения» → typeof/вид: {}", if found { "найдена" } else { "НЕ НАЙДЕНА" }));
    ok
}

// ---------- ворота ----------

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let flag = |f: &str| args.iter().any(|a| a == f);
    let opt = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1));
    let platform = opt("--platform").cloned().unwrap_or_else(collect::gate_platform);
    let version = match cfg() {
        Ok(c) => c.version,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let dir = crate::root().join("reference").join(&platform).join(format!("chrome-{version}"));
    let reference = match shape::load_reference_in(&dir) {
        Ok(v) => v,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    if flag("--self-check") {
        return self_check(out, &reference);
    }
    let profile = crate::root().join("crates/profile/examples").join(format!("{platform}-cft157-ref.json"));
    let got = match shape::run_untra_shape_with(&profile, platform != collect::gate_platform()) {
        Ok(v) => v,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let skip = opt("--skip").and_then(|x| x.parse().ok()).unwrap_or(0);
    let r = shape::shape(&reference);
    let g = shape::shape(&got);
    let (s, rep) = measure(&r, &g);
    let corpus = if opt("--grep").is_some() { Corpus { sites: 0, texts: Vec::new() } } else { load_corpus(Path::new(BASE)) };
    report(out, &platform, &r, &s, &rep, &corpus, (opt("--grep").map(String::as_str), skip));
    total(&s) == 0
}
