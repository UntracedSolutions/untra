//! Разбор расхождений `geom box`: `./x geom why` — первопричина каждого промаха (первый в порядке
//! дерева элемент с отличным боксом при совпавших родителе и предыдущих соседях), «style» или
//! «layout» по вычисленным стилям, группы по (тег, display, свойство или сторона бокса);
//! `./x geom min <страница> <селектор|путь>` — урезание страницы до малого примера с тем же
//! расхождением; `./x collect geom style` — эталон вычисленных стилей Chrome `geom-style.json`.

use crate::collect::{self, cfg, pretty, sha_hex};
use crate::geom::{
    box_pages, box_view, compare, fmt_rect, parse_elems, pct, ref_file, short, untra_eval, within, ChromeTab, Elem,
    Miss, BOX_FILE, BOX_JS, BOX_TOL_PX, PLATFORM,
};
use crate::Out;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

const STYLE_JS: &str = include_str!("../collect/geom_style.js");
const MIN_JS: &str = include_str!("../collect/geom_min.js");
const STYLE_FILE: &str = "geom-style.json";
/// Строк таблицы причин в выводе ворот (весь вывод — не больше 50 строк).
const WHY_ROWS: usize = 36;

/// Свойства, разница которых у родителя меняет место детей при том же боксе родителя.
const CONTAINER_PROPS: &[&str] = &[
    "display",
    "position",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "box-sizing",
    "writing-mode",
    "overflow-x",
    "overflow-y",
    "transform",
];

/// Вычисленные стили страницы: путь → значения в порядке `props`.
type Styles = HashMap<String, Vec<String>>;

fn parse_styles(v: &Value, who: &str) -> Result<(Vec<String>, Styles), String> {
    let props: Vec<String> = v["props"]
        .as_array()
        .ok_or(format!("{who}: нет props"))?
        .iter()
        .map(|p| p.as_str().map(str::to_string).ok_or(format!("{who}: плохое props")))
        .collect::<Result<_, _>>()?;
    let mut m = Styles::new();
    for e in v["elements"].as_array().ok_or(format!("{who}: нет elements"))? {
        let path = e[0].as_str().ok_or(format!("{who}: плохой элемент {e}"))?;
        let vals: Vec<String> = e[2]
            .as_array()
            .filter(|a| a.len() == props.len())
            .ok_or(format!("{who}: плохой элемент {e}"))?
            .iter()
            .map(|x| x.as_str().unwrap_or("").to_string())
            .collect();
        m.insert(path.to_string(), vals);
    }
    Ok((props, m))
}

/// Пустое значение в отчёте — явно, а не пустой хвост строки.
fn shown_val(v: &str) -> &str {
    if v.is_empty() { "(пусто)" } else { v }
}

fn load_json(file: &PathBuf, hint: &str) -> Result<Value, String> {
    let t = std::fs::read_to_string(file).map_err(|_| format!("нет эталона {}: {hint}", file.display()))?;
    serde_json::from_str(&t).map_err(|e| format!("{}: {e}", file.display()))
}

/// Эталон снят с того же корпуса, скрипта и окна; иначе — список устаревшего.
fn stale(want: &Value, script: &str, pages: &[(String, Vec<u8>)], view: (u32, u32, f64)) -> Vec<String> {
    let mut v = Vec::new();
    if want["script_sha256"] != json!(sha_hex(script.as_bytes())) {
        v.push("скрипт".to_string());
    }
    if want["view"] != json!([view.0, view.1, view.2]) {
        v.push(format!("окно {} ≠ профиль", want["view"]));
    }
    let wp = want["pages"].as_object().cloned().unwrap_or_default();
    for (name, html) in pages {
        if wp.get(name).map(|p| &p["html_sha256"]) != Some(&json!(sha_hex(html))) {
            v.push(name.clone());
        }
    }
    for name in wp.keys() {
        if !pages.iter().any(|(n, _)| n == name) {
            v.push(format!("{name} (нет в корпусе)"));
        }
    }
    v
}

// ---------- эталон стилей ----------

/// `./x collect geom style [--out <файл>]`: вычисленные стили элементов корпуса в эталонном Chrome
/// → `reference/<платформа>/chrome-<версия>/geom-style.json` (и sha в `meta.json`) или в `--out`.
pub fn collect_style(out: &mut Out, args: &[String]) -> bool {
    let to = match args {
        [] => None,
        [f, p] if f == "--out" => Some(PathBuf::from(p)),
        _ => {
            out.line("collect geom style [--out <файл>]");
            return false;
        }
    };
    // эталон Windows (ADR 076) — в свой каталог, как у `geom box`
    if !collect::collect_windows() && collect::gate_platform() != PLATFORM {
        out.line(format!("collect geom style: только {PLATFORM} или windows-x64 (UNTRA_COLLECT_PLATFORM)"));
        return false;
    }
    let r = (|| -> Result<String, String> {
        let c = cfg()?;
        let pages = box_pages()?;
        let view = box_view()?;
        let dir = ref_file(crate::geom::ref_platform(), &c.version);
        let mut meta: Value = std::fs::read_to_string(dir.join("meta.json"))
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
            .map_err(|_| "нет meta.json: сначала ./x collect values".to_string())?;
        let mut tab = ChromeTab::open(&c, view)?;
        let res = (|| {
            let mut res = Vec::new();
            for (name, html) in &pages {
                tab.put(name, html);
                tab.load(name)?;
                res.push(tab.eval(STYLE_JS, name)?);
            }
            Ok::<_, String>(res)
        })();
        let product = tab.product.clone();
        tab.close();
        let res = res?;
        if meta["chrome_product"] != json!(product) {
            return Err(format!("Chrome {product}, а эталон снят с {}", meta["chrome_product"]));
        }
        let mut pm = Map::new();
        let mut props = Value::Null;
        let mut n = 0;
        for ((name, html), text) in pages.iter().zip(&res) {
            let v: Value = serde_json::from_str(text).map_err(|e| format!("Chrome {name}: не JSON: {e}"))?;
            n += parse_styles(&v, &format!("Chrome {name}"))?.1.len();
            props = v["props"].clone();
            pm.insert(name.clone(), json!({"html_sha256": sha_hex(html), "elements": v["elements"]}));
        }
        let v = json!({
            "chrome_product": product,
            "script_sha256": sha_hex(STYLE_JS.as_bytes()),
            "view": [view.0, view.1, view.2],
            "props": props,
            "pages": pm,
        });
        let text = pretty(&v);
        let file = to.clone().unwrap_or_else(|| dir.join(STYLE_FILE));
        std::fs::write(&file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
        if to.is_none() {
            meta["files"][STYLE_FILE] = json!(sha_hex(text.as_bytes()));
            std::fs::write(dir.join("meta.json"), pretty(&meta)).map_err(|e| format!("meta.json: {e}"))?;
        }
        Ok(format!("записано: {} ({} страниц, {n} элементов)", file.display(), pages.len()))
    })();
    match r {
        Ok(s) => {
            out.line(s);
            true
        }
        Err(e) => {
            out.line(e);
            false
        }
    }
}

// ---------- первопричины ----------

/// Причина одного промаха: ключ группы, корень (путь) и подробность для полного отчёта.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cause {
    pub(crate) key: String,
    pub(crate) root: String,
    pub(crate) detail: String,
}

fn parent(p: &str) -> Option<&str> {
    p.rsplit_once('/').map(|(a, _)| a)
}

fn depth(p: &str) -> usize {
    p.matches('/').count()
}

/// Дерево страницы с обеих сторон: элементы эталона по пути, пары untra, дети по порядку.
struct Tree<'a> {
    want: HashMap<&'a str, &'a Elem>,
    got: HashMap<&'a str, &'a Elem>,
    kids: HashMap<&'a str, Vec<&'a str>>,
    props: &'a [String],
    ws: &'a Styles,
    gs: &'a Styles,
}

impl<'a> Tree<'a> {
    fn new(want: &'a [Elem], got: &'a [Elem], props: &'a [String], ws: &'a Styles, gs: &'a Styles) -> Tree<'a> {
        let mut kids: HashMap<&str, Vec<&str>> = HashMap::new();
        for w in want {
            if let Some(up) = parent(&w.path) {
                kids.entry(up).or_default().push(w.path.as_str());
            }
        }
        Tree {
            want: want.iter().map(|e| (e.path.as_str(), e)).collect(),
            got: got.iter().map(|e| (e.path.as_str(), e)).collect(),
            kids,
            props,
            ws,
            gs,
        }
    }

    fn pair(&self, p: &str) -> Option<(&'a Elem, &'a Elem)> {
        let w = self.want.get(p)?;
        let g = self.got.get(p).filter(|g| g.tag == w.tag)?;
        Some((w, g))
    }

    /// Координаты (x, y, w, h), что вышли за 1 px; у элемента без пары — все.
    fn off(&self, p: &str) -> [bool; 4] {
        match self.pair(p) {
            Some((w, g)) => std::array::from_fn(|i| (w.rect[i] - g.rect[i]).abs() > BOX_TOL_PX),
            None => [true; 4],
        }
    }

    fn differs(&self, p: &str) -> bool {
        self.pair(p).is_none_or(|(w, g)| !within(&w.rect, &g.rect))
    }

    /// Свойства с разными значениями, кроме самого бокса: ширина и высота — это и есть бокс;
    /// горизонтальные поля (`auto`) и `transform` (проценты) разрешаются от своего размера — при
    /// разном размере их разница — следствие.
    fn style_diff(&self, p: &str) -> Vec<(&'a str, String, String)> {
        let (Some(w), Some(g)) = (self.ws.get(p), self.gs.get(p)) else { return Vec::new() };
        let off = self.off(p);
        let sized = off[2] || off[3];
        let mut v = Vec::new();
        for (i, name) in self.props.iter().enumerate() {
            let name = name.as_str();
            if name == "width" || name == "height" {
                continue;
            }
            if sized && matches!(name, "margin-left" | "margin-right" | "transform") {
                continue;
            }
            let (a, b) = (w.get(i).map_or("", String::as_str), g.get(i).map_or("", String::as_str));
            if a != b {
                v.push((name, a.to_string(), b.to_string()));
            }
        }
        v
    }

    /// Вход элемента не совпал: первый отличающийся предыдущий сосед, иначе родитель, если у него
    /// другое место или ширина, нет пары или другой стиль контейнера.
    fn input(&self, p: &str) -> Option<&'a str> {
        let up = parent(p)?;
        let sibs = self.kids.get(up).map(Vec::as_slice).unwrap_or_default();
        for s in sibs.iter().copied().take_while(|s| *s != p) {
            if self.differs(s) {
                return Some(s);
            }
        }
        let up_el: &'a Elem = self.want.get(up).copied()?;
        let up = up_el.path.as_str();
        let o = self.off(up);
        if o[0] || o[1] || o[2] || self.style_diff(up).iter().any(|(n, _, _)| CONTAINER_PROPS.contains(n)) {
            return Some(up);
        }
        None
    }

    /// Первопричина промаха элемента эталона `p`.
    fn root(&self, p: &'a str) -> &'a str {
        let mut seen: Vec<&'a str> = Vec::new();
        let mut cur = p;
        loop {
            if self.pair(cur).is_none() {
                return cur;
            }
            let next = if let Some(n) = self.input(cur) {
                Some(n)
            } else if !self.style_diff(cur).is_empty() {
                None
            } else {
                // место то же, размер другой: если разошёлся ребёнок — размер от содержимого
                let o = self.off(cur);
                if !o[0] && !o[1] && (o[2] || o[3]) {
                    self.kids.get(cur).and_then(|k| k.iter().copied().find(|c| self.differs(c)))
                } else {
                    None
                }
            };
            let Some(n) = next else { return cur };
            if n == cur || seen.contains(&n) {
                // цикл (ширина по содержимому): причина — самый глубокий элемент цикла
                let from = seen.iter().position(|s| *s == n).unwrap_or(seen.len());
                let mut cyc: Vec<&str> = seen[from..].to_vec();
                cyc.push(cur);
                return cyc.into_iter().fold(cur, |a, b| if depth(b) > depth(a) { b } else { a });
            }
            seen.push(cur);
            cur = n;
        }
    }

    fn cause(&self, p: &'a str) -> Cause {
        let r = self.root(p);
        let Some(w) = self.want.get(r) else {
            return Cause { key: "? ? нет в эталоне".into(), root: r.into(), detail: String::new() };
        };
        let Some((_, g)) = self.pair(r) else {
            let what = if self.got.contains_key(r) { "другой тег у untra" } else { "нет у untra" };
            return Cause { key: format!("{} {} {what}", w.tag, w.display), root: r.into(), detail: String::new() };
        };
        let sd = self.style_diff(r);
        if sd.is_empty() {
            let o = self.off(r);
            let sides: Vec<&str> = ["x", "y", "w", "h"].iter().zip(o).filter(|(_, b)| *b).map(|(s, _)| *s).collect();
            let sides = if sides.is_empty() { "—".to_string() } else { sides.join(",") };
            return Cause {
                key: format!("{} {} layout {sides}", w.tag, w.display),
                root: r.into(),
                detail: format!("Chrome {} / untra {}", fmt_rect(&w.rect), fmt_rect(&g.rect)),
            };
        }
        let names: Vec<&str> = sd.iter().map(|(n, _, _)| *n).collect();
        let shown = if names.len() > 3 { format!("{}…", names[..3].join(",")) } else { names.join(",") };
        let detail = sd.iter().map(|(n, a, b)| format!("{n}: {} → {}", shown_val(a), shown_val(b))).collect::<Vec<_>>().join("; ");
        Cause {
            key: format!("{} {} style {shown}", w.tag, w.display),
            root: r.into(),
            detail: format!("{detail}; Chrome {} / untra {}", fmt_rect(&w.rect), fmt_rect(&g.rect)),
        }
    }
}

/// Причины промахов страницы — по одной на каждый промах `misses` (`compare`), в том же порядке.
pub(crate) fn page_causes(
    want: &[Elem],
    got: &[Elem],
    props: &[String],
    ws: &Styles,
    gs: &Styles,
    misses: &[Miss],
) -> Vec<Cause> {
    let t = Tree::new(want, got, props, ws, gs);
    misses
        .iter()
        .map(|m| match (&m.want, &m.got) {
            (Some(_), _) => match t.want.get_key_value(m.path.as_str()) {
                Some((p, _)) => t.cause(p),
                None => Cause { key: "? ? нет в эталоне".into(), root: m.path.clone(), detail: String::new() },
            },
            (None, _) => Cause {
                key: format!("{} {} лишний у untra", m.tag, m.display),
                root: m.path.clone(),
                detail: String::new(),
            },
        })
        .collect()
}

/// Группа причин: промахов, корни (страница, путь, подробность).
#[derive(Default)]
struct Group {
    misses: usize,
    roots: BTreeMap<(String, String), (usize, String)>,
}

/// Эталоны боксов и стилей, страницы корпуса, окно.
type Refs = (Value, Value, Vec<(String, Vec<u8>)>, (u32, u32, f64));

fn why_usage(out: &mut Out) -> bool {
    out.line("geom why [--ref <geom-box.json>] [--style <geom-style.json>] [--out <файл>] [<страница>]");
    false
}

/// `./x geom why`: таблица причин промахов `geom box` по числу затронутых элементов; полный
/// список корней — в файл (`--out`, по умолчанию `$TMPDIR/geom-why.txt`).
pub fn why(out: &mut Out, args: &[String]) -> bool {
    let (mut reff, mut sref, mut to, mut only) = (None, None, None, None);
    let mut i = 0;
    while i < args.len() {
        let next = args.get(i + 1).map(PathBuf::from);
        match args[i].as_str() {
            "--ref" if next.is_some() => reff = next,
            "--style" if next.is_some() => sref = next,
            "--out" if next.is_some() => to = next,
            p if !p.starts_with("--") && only.is_none() => {
                only = Some(p.to_string());
                i += 1;
                continue;
            }
            _ => return why_usage(out),
        }
        i += 2;
    }
    let r = (|| -> Result<Refs, String> {
        let dir = match (&reff, &sref) {
            (Some(_), Some(_)) => PathBuf::new(),
            _ => ref_file(crate::geom::ref_platform(), &cfg()?.version),
        };
        let want = load_json(&reff.unwrap_or_else(|| dir.join(BOX_FILE)), "./x collect geom box")?;
        let style = load_json(&sref.unwrap_or_else(|| dir.join(STYLE_FILE)), "./x collect geom style")?;
        let pages = box_pages()?;
        let view = box_view()?;
        let mut st = stale(&want, BOX_JS, &pages, view);
        if !st.is_empty() {
            return Err(format!("эталон geom box устарел: {}; ./x collect geom box", st.join(", ")));
        }
        st = stale(&style, STYLE_JS, &pages, view);
        if !st.is_empty() {
            return Err(format!("эталон geom style устарел: {}; ./x collect geom style", st.join(", ")));
        }
        Ok((want, style, pages, view))
    })();
    let (want, style, pages, view) = match r {
        Ok(x) => x,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let selected: Vec<&String> = pages
        .iter()
        .map(|(n, _)| n)
        .filter(|n| only.as_ref().is_none_or(|o| n.starts_with(o.as_str())))
        .collect();
    if selected.is_empty() {
        out.line(format!("нет страницы {}", only.unwrap_or_default()));
        return false;
    }
    // один запуск untra на страницу: тот же geom_box.js, что у `geom box`, затем стили
    let script = format!("JSON.stringify({{box: JSON.parse(\n{BOX_JS}\n), style: JSON.parse(\n{STYLE_JS}\n)}})");
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let (mut total, mut ok, mut nmiss) = (0, 0, 0);
    // по свойству: (элементов, у Untra пусто при непустом Chrome)
    let mut empties: Vec<(usize, usize)> = Vec::new();
    for name in &selected {
        let w = match parse_elems(&want["pages"][name.as_str()]["elements"], "эталон") {
            Ok(w) => w,
            Err(e) => {
                out.line(format!("{name}: {e}"));
                return false;
            }
        };
        let (props, ws) = match parse_styles(&json!({"props": style["props"], "elements": style["pages"][name.as_str()]["elements"]}), "эталон стилей") {
            Ok(x) => x,
            Err(e) => {
                out.line(format!("{name}: {e}"));
                return false;
            }
        };
        let got = untra_eval(&crate::geom::box_dir().join(name.as_str()), name, &script).and_then(|text| {
            let v: Value = serde_json::from_str(&text).map_err(|e| format!("untra: не JSON: {e}"))?;
            let g = crate::geom::parse_box(&v["box"].to_string(), view, "untra")?;
            let (gp, gs) = parse_styles(&v["style"], "untra")?;
            if gp != props {
                return Err("untra: другой список свойств".to_string());
            }
            Ok((g, gs))
        });
        let (cmp, causes) = match &got {
            Ok((g, gs)) => {
                empties.resize(props.len(), (0, 0));
                for (path, wv) in &ws {
                    if let Some(gv) = gs.get(path) {
                        for (i, e) in empties.iter_mut().enumerate() {
                            e.0 += 1;
                            e.1 += usize::from(gv.get(i).is_none_or(String::is_empty) && wv.get(i).is_some_and(|x| !x.is_empty()));
                        }
                    }
                }
                let cmp = compare(&w, g);
                let c = page_causes(&w, g, &props, &ws, gs, &cmp.miss);
                (cmp, c)
            }
            Err(e) => {
                let cmp = compare(&w, &[]);
                let key = format!("страница — ошибка untra: {}", short(e, 50));
                let c = cmp.miss.iter().map(|m| Cause { key: key.clone(), root: m.path.clone(), detail: e.clone() }).collect();
                (cmp, c)
            }
        };
        total += cmp.total;
        ok += cmp.ok;
        nmiss += cmp.miss.len();
        for c in causes {
            let g = groups.entry(c.key).or_default();
            g.misses += 1;
            g.roots.entry((name.to_string(), c.root)).or_insert((0, c.detail)).0 += 1;
        }
    }
    let mut rows: Vec<(&String, &Group)> = groups.iter().collect();
    rows.sort_by(|a, b| b.1.misses.cmp(&a.1.misses).then(a.0.cmp(b.0)));
    let sum: usize = rows.iter().map(|(_, g)| g.misses).sum();
    let file = to.unwrap_or_else(|| std::env::temp_dir().join("geom-why.txt"));
    let mut full = vec![format!(
        "geom why: {} страниц, промахов {nmiss} из {total} (в 1 px {ok} — {:.1}%), причин {}, групп {}",
        selected.len(),
        pct(ok, total),
        groups.values().map(|g| g.roots.len()).sum::<usize>(),
        groups.len()
    )];
    for (k, g) in &rows {
        full.push(String::new());
        full.push(format!("{k}: промахов {}, корней {}", g.misses, g.roots.len()));
        let mut rs: Vec<_> = g.roots.iter().collect();
        rs.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        for ((page, path), (n, d)) in rs {
            full.push(format!("  {page} {path}: {n}  {d}"));
        }
    }
    let wrote = std::fs::write(&file, full.join("\n") + "\n").map_err(|e| format!("{}: {e}", file.display()));
    out.line(full[0].clone());
    out.line(format!("{:>6} {:>5}  причина (тег display вид свойство|сторона) — пример", "промах", "корни"));
    for (k, g) in rows.iter().take(WHY_ROWS) {
        let ex = g.roots.iter().max_by(|a, b| a.1 .0.cmp(&b.1 .0).then(b.0.cmp(a.0))).map(|((p, r), _)| format!("{} {r}", p.trim_end_matches(".html")));
        out.line(format!("{:>6} {:>5}  {} — {}", g.misses, g.roots.len(), short(k, 70), ex.unwrap_or_default()));
    }
    if rows.len() > WHY_ROWS {
        let rest: usize = rows[WHY_ROWS..].iter().map(|(_, g)| g.misses).sum();
        out.line(format!("… ещё групп {}, промахов {rest}", rows.len() - WHY_ROWS));
    }
    let blank: Vec<String> = style["props"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .zip(&empties)
        .filter(|(_, e)| e.0 > 0 && e.1 == e.0)
        .map(|(n, e)| format!("{n} ({}/{})", e.1, e.0))
        .collect();
    if !blank.is_empty() {
        out.line(format!("пусто у Untra на всех элементах при непустом Chrome (дефект продукта, не причина раскладки): {}", blank.join(", ")));
    }
    out.line(format!("сумма по причинам {sum} = промахов geom box {nmiss}: {}", if sum == nmiss { "да" } else { "НЕТ" }));
    match wrote {
        Ok(()) => out.line(format!("полный список: {}", file.display())),
        Err(e) => {
            out.line(e);
            return false;
        }
    }
    sum == nmiss
}

// ---------- минимизатор ----------

/// Убирает из `units` как можно больше (ddmin по дополнению): `test(убранные)` — расхождение
/// осталось; `gone(убранные, u)` — `u` уже убран вместе с предком.
pub(crate) fn ddmin<T: Clone + PartialEq>(
    units: Vec<T>,
    test: &mut dyn FnMut(&[T]) -> Result<bool, String>,
    gone: &dyn Fn(&[T], &T) -> bool,
) -> Result<Vec<T>, String> {
    let mut removed: Vec<T> = Vec::new();
    let mut left = units;
    let mut n = 2usize;
    while !left.is_empty() {
        let n_eff = n.min(left.len());
        let size = left.len().div_ceil(n_eff);
        let mut hit = None;
        for chunk in left.chunks(size) {
            let mut trial = removed.clone();
            trial.extend_from_slice(chunk);
            if test(&trial)? {
                hit = Some((trial, chunk.to_vec()));
                break;
            }
        }
        match hit {
            Some((trial, chunk)) => {
                removed = trial;
                left.retain(|u| !chunk.contains(u) && !gone(&removed, u));
                n = n.saturating_sub(1).max(2);
            }
            None if n_eff >= left.len() => break,
            None => n = (n_eff * 2).min(left.len()),
        }
    }
    Ok(removed)
}

/// Скрипт прямоугольника элемента по пути (индексы детей от `<html>`).
fn rect_js(path: &str) -> String {
    format!(
        "(() => {{ let e = document.documentElement; for (const i of {}.split('/').slice(1)) e = e && e.children[Number(i)]; \
         if (!e) return 'null'; const r = e.getBoundingClientRect(); return JSON.stringify([r.x, r.y, r.width, r.height]); }})()",
        json!(path)
    )
}

fn parse_rect(text: &str) -> Option<[f64; 4]> {
    let v: Value = serde_json::from_str(text).ok()?;
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?, a.get(3)?.as_f64()?])
}

/// Расхождение осталось: хотя бы одна из исходно разошедшихся координат снова вне 1 px.
fn still(bad: &[bool; 4], c: &[f64; 4], u: &[f64; 4]) -> bool {
    (0..4).any(|i| bad[i] && (c[i] - u[i]).abs() > BOX_TOL_PX)
}

/// Убирает строки из одних пробелов.
fn squeeze(html: &str) -> String {
    html.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n") + "\n"
}

/// Прямоугольники цели: (Chrome, untra).
type RectPair = ([f64; 4], [f64; 4]);

/// Минимизатор: Chrome урезает и проверяет, untra проверяет.
struct Min {
    tab: ChromeTab,
    orig: String,
    target: Value,
    dir: PathBuf,
    runs: usize,
    cache: HashMap<String, Option<RectPair>>,
}

impl Min {
    fn call(&mut self, a: Value) -> Result<Value, String> {
        let text = self.tab.eval(&format!("({MIN_JS})({a})"), "geom_min.js")?;
        serde_json::from_str(&text).map_err(|e| format!("geom_min.js: {e}"))
    }

    fn cut(&mut self, nodes: &[usize], rules: &[(usize, usize)]) -> Result<(String, Option<String>), String> {
        let a = json!({"mode": "cut", "html": self.orig, "target": self.target, "nodes": nodes, "rules": rules});
        let v = self.call(a)?;
        Ok((v["html"].as_str().unwrap_or("").to_string(), v["path"].as_str().map(str::to_string)))
    }

    /// Прямоугольники цели (Chrome, untra) на странице `html`; `None` — цели нет или нет числа.
    fn rects(&mut self, html: &str, path: &str) -> Result<Option<RectPair>, String> {
        let key = format!("{path}\n{html}");
        if let Some(r) = self.cache.get(&key) {
            return Ok(*r);
        }
        self.runs += 1;
        let name = format!("min-{}.html", self.runs);
        self.tab.put(&name, html.as_bytes());
        self.tab.load(&name)?;
        let c = parse_rect(&self.tab.eval(&rect_js(path), &name)?);
        let file = self.dir.join("cand.html");
        std::fs::write(&file, html).map_err(|e| format!("{}: {e}", file.display()))?;
        // ошибка untra на урезанной странице — другое расхождение, не то, что ищем
        let u = untra_eval(&file, "min.html", &rect_js(path)).ok().and_then(|t| parse_rect(&t));
        let r = c.zip(u);
        self.cache.insert(key, r);
        Ok(r)
    }

    fn test(&mut self, bad: &[bool; 4], nodes: &[usize], rules: &[(usize, usize)]) -> Result<bool, String> {
        let (html, path) = self.cut(nodes, rules)?;
        let Some(path) = path else { return Ok(false) };
        Ok(self.rects(&html, &path)?.is_some_and(|(c, u)| still(bad, &c, &u)))
    }
}

/// `./x geom min <страница> <селектор|путь> [--out <файл>]`: урезает страницу корпуса (поддеревья,
/// затем правила CSS), пока у цели остаётся то же расхождение с Chrome; результат — файл.
pub fn min(out: &mut Out, args: &[String]) -> bool {
    let (page, sel, to) = match args {
        [p, s] => (p, s, None),
        [p, s, f, o] if f == "--out" => (p, s, Some(PathBuf::from(o))),
        _ => {
            out.line("geom min <страница> <селектор|путь вида 0/1/2> [--out <файл>]");
            return false;
        }
    };
    let r = (|| -> Result<Vec<String>, String> {
        let pages = box_pages()?;
        let (name, html) = pages
            .iter()
            .find(|(n, _)| n.starts_with(page.as_str()))
            .ok_or(format!("нет страницы {page}"))?;
        let is_path = sel.split('/').all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) && sel.starts_with('0');
        let target = if is_path { json!({"path": sel}) } else { json!({"sel": sel}) };
        let dir = std::env::temp_dir().join("geom-min");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let view = box_view()?;
        let tab = ChromeTab::open(&cfg()?, view)?;
        let orig = String::from_utf8_lossy(html).to_string();
        let mut m = Min { tab, orig, target, dir: dir.clone(), runs: 0, cache: HashMap::new() };
        let res = run_min(&mut m, name);
        m.tab.close();
        let (text, mut lines) = res?;
        let file = to.clone().unwrap_or_else(|| {
            let safe: String = sel.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            dir.join(format!("{}-{safe}.html", name.trim_end_matches(".html")))
        });
        std::fs::write(&file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
        lines.push(format!("записано: {} ({} строк)", file.display(), text.lines().count()));
        Ok(lines)
    })();
    match r {
        Ok(ls) => {
            for l in ls {
                out.line(l);
            }
            true
        }
        Err(e) => {
            out.line(e);
            false
        }
    }
}

fn run_min(m: &mut Min, name: &str) -> Result<(String, Vec<String>), String> {
    let list = m.call(json!({"mode": "list", "html": m.orig, "target": m.target}))?;
    if list["target"].is_null() {
        return Err(format!("{name}: цель {} не найдена", m.target));
    }
    let (html0, path0) = m.cut(&[], &[])?;
    let path0 = path0.ok_or("цель пропала при разборе")?;
    let (c0, u0) = m.rects(&html0, &path0)?.ok_or("нет прямоугольника цели у Chrome или untra")?;
    let bad: [bool; 4] = std::array::from_fn(|i| (c0[i] - u0[i]).abs() > BOX_TOL_PX);
    if !bad.iter().any(|b| *b) {
        return Err(format!("{name} {path0}: расхождения нет (Chrome {} / untra {})", fmt_rect(&c0), fmt_rect(&u0)));
    }
    let nodes = list["nodes"].as_array().cloned().unwrap_or_default();
    let parents: Vec<i64> = nodes.iter().map(|n| n[0].as_i64().unwrap_or(-1)).collect();
    let protect: HashSet<usize> = list["protect"].as_array().into_iter().flatten().filter_map(|v| v.as_u64()).map(|v| v as usize).collect();
    let units: Vec<usize> = (0..nodes.len()).filter(|i| !protect.contains(i)).collect();
    let gone = |removed: &[usize], u: &usize| {
        let mut p = parents[*u];
        while p >= 0 {
            if removed.contains(&(p as usize)) {
                return true;
            }
            p = parents[p as usize];
        }
        false
    };
    let nodes_cut = ddmin(units, &mut |r: &[usize]| m.test(&bad, r, &[]), &gone)?;
    let rules: Vec<(usize, usize)> = list["styles"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .flat_map(|(s, n)| (0..n.as_u64().unwrap_or(0) as usize).map(move |j| (s, j)))
        .collect();
    let rules_cut = ddmin(rules, &mut |r: &[(usize, usize)]| m.test(&bad, &nodes_cut, r), &|_, _| false)?;
    let (mut html, path) = m.cut(&nodes_cut, &rules_cut)?;
    let path = path.ok_or("цель пропала")?;
    let sq = squeeze(&html);
    if sq != html && m.rects(&sq, &path)?.is_some_and(|(c, u)| still(&bad, &c, &u)) {
        html = sq;
    }
    let (c, u) = m.rects(&html, &path)?.ok_or("итог не воспроизводится")?;
    if !still(&bad, &c, &u) {
        return Err("итог не воспроизводится".into());
    }
    Ok((
        html,
        vec![
            format!("geom min {name} {}: исходно Chrome {} / untra {}", m.target, fmt_rect(&c0), fmt_rect(&u0)),
            format!(
                "убрано узлов {} из {}, правил CSS {}; проверок {}; итог: путь {path}, Chrome {} / untra {}",
                nodes_cut.len(),
                nodes.len(),
                rules_cut.len(),
                m.runs,
                fmt_rect(&c),
                fmt_rect(&u)
            ),
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROPS: [&str; 4] = ["display", "width", "font-size", "padding-top"];

    fn el(path: &str, tag: &str, r: [f64; 4]) -> Elem {
        Elem { path: path.into(), tag: tag.into(), display: "block".into(), rect: r }
    }

    fn props() -> Vec<String> {
        PROPS.iter().map(|s| s.to_string()).collect()
    }

    /// Стили всех путей: block, ширина, 16px, 0px; `over` — (путь, свойство, значение).
    fn styles(paths: &[&str], over: &[(&str, &str, &str)]) -> Styles {
        let mut m = Styles::new();
        for p in paths {
            let mut v: Vec<String> = ["block", "100px", "16px", "0px"].iter().map(|s| s.to_string()).collect();
            for (op, name, val) in over {
                if op == p {
                    let i = PROPS.iter().position(|n| n == name).unwrap();
                    v[i] = val.to_string();
                }
            }
            m.insert(p.to_string(), v);
        }
        m
    }

    fn keys(want: &[Elem], got: &[Elem], ws: &Styles, gs: &Styles) -> Vec<(String, String)> {
        let c = compare(want, got);
        let cs = page_causes(want, got, &props(), ws, gs, &c.miss);
        assert_eq!(cs.len(), c.miss.len(), "по причине на промах");
        c.miss.iter().zip(cs).map(|(m, c)| (m.path.clone(), format!("{} @{}", c.key, c.root))).collect()
    }

    #[test]
    fn style_root_takes_inherited_shifts() {
        // у p другой font-size: он выше, body вырос, div и span внутри сдвинуты
        let want = [
            el("0", "body", [0.0, 0.0, 900.0, 30.0]),
            el("0/0", "p", [0.0, 0.0, 900.0, 10.0]),
            el("0/1", "div", [0.0, 10.0, 900.0, 20.0]),
            el("0/1/0", "span", [0.0, 10.0, 50.0, 20.0]),
        ];
        let got = [
            el("0", "body", [0.0, 0.0, 900.0, 35.0]),
            el("0/0", "p", [0.0, 0.0, 900.0, 15.0]),
            el("0/1", "div", [0.0, 15.0, 900.0, 20.0]),
            el("0/1/0", "span", [0.0, 15.0, 50.0, 20.0]),
        ];
        let paths = ["0", "0/0", "0/1", "0/1/0"];
        let ws = styles(&paths, &[]);
        let gs = styles(&paths, &[("0/0", "font-size", "20px")]);
        let k = keys(&want, &got, &ws, &gs);
        assert!(k.iter().all(|(_, c)| c == "p block style font-size @0/0"), "{k:?}");
        assert_eq!(k.len(), 4);
    }

    #[test]
    fn layout_root_and_width_cycle() {
        // ширина по содержимому: div уже из-за span; стили те же — layout у span (глубже в цикле)
        let want = [
            el("0", "body", [0.0, 0.0, 900.0, 20.0]),
            el("0/0", "div", [0.0, 0.0, 100.0, 20.0]),
            el("0/0/0", "span", [0.0, 0.0, 100.0, 20.0]),
        ];
        let got = [
            el("0", "body", [0.0, 0.0, 900.0, 20.0]),
            el("0/0", "div", [0.0, 0.0, 90.0, 20.0]),
            el("0/0/0", "span", [0.0, 0.0, 90.0, 20.0]),
        ];
        let paths = ["0", "0/0", "0/0/0"];
        let s = styles(&paths, &[]);
        let k = keys(&want, &got, &s, &s);
        assert_eq!(
            k,
            [
                ("0/0".to_string(), "span block layout w @0/0/0".to_string()),
                ("0/0/0".to_string(), "span block layout w @0/0/0".to_string())
            ]
        );
    }

    #[test]
    fn container_style_of_matching_parent_and_structure() {
        // у div другой padding-top, сам он совпал по боксу; ребёнок сдвинут; b нет у untra
        let want = [
            el("0", "body", [0.0, 0.0, 900.0, 40.0]),
            el("0/0", "div", [0.0, 0.0, 900.0, 40.0]),
            el("0/0/0", "p", [0.0, 5.0, 900.0, 10.0]),
            el("0/1", "b", [0.0, 40.0, 10.0, 10.0]),
        ];
        let got = [
            el("0", "body", [0.0, 0.0, 900.0, 40.0]),
            el("0/0", "div", [0.0, 0.0, 900.0, 40.0]),
            el("0/0/0", "p", [0.0, 8.0, 900.0, 10.0]),
            el("0/2", "i", [0.0, 40.0, 10.0, 10.0]),
        ];
        let paths = ["0", "0/0", "0/0/0", "0/1"];
        let ws = styles(&paths, &[]);
        let gs = styles(&["0", "0/0", "0/0/0", "0/2"], &[("0/0", "padding-top", "8px")]);
        let k = keys(&want, &got, &ws, &gs);
        assert_eq!(
            k,
            [
                ("0/0/0".to_string(), "div block style padding-top @0/0".to_string()),
                ("0/1".to_string(), "b block нет у untra @0/1".to_string()),
                ("0/2".to_string(), "i block лишний у untra @0/2".to_string()),
            ]
        );
    }

    #[test]
    fn previous_sibling_is_the_input() {
        // первый li выше (layout h), второй сдвинут им — причина та же
        let want = [
            el("0", "ul", [0.0, 0.0, 900.0, 40.0]),
            el("0/0", "li", [0.0, 0.0, 900.0, 20.0]),
            el("0/1", "li", [0.0, 20.0, 900.0, 20.0]),
        ];
        let got = [
            el("0", "ul", [0.0, 0.0, 900.0, 43.0]),
            el("0/0", "li", [0.0, 0.0, 900.0, 23.0]),
            el("0/1", "li", [0.0, 23.0, 900.0, 20.0]),
        ];
        let paths = ["0", "0/0", "0/1"];
        let s = styles(&paths, &[]);
        let k = keys(&want, &got, &s, &s);
        assert!(k.iter().all(|(_, c)| c == "li block layout h @0/0"), "{k:?}");
    }

    #[test]
    fn ddmin_keeps_only_needed_units() {
        // расхождение держат 3 и 7; 5 — потомок 4
        let parents = [-1i64, -1, -1, -1, -1, 4, -1, -1, -1, -1];
        let mut calls = 0;
        let mut test = |r: &[usize]| {
            calls += 1;
            Ok(!r.contains(&3) && !r.contains(&7))
        };
        let gone = |r: &[usize], u: &usize| parents[*u] >= 0 && r.contains(&(parents[*u] as usize));
        let mut cut = ddmin((0..10).collect(), &mut test, &gone).unwrap();
        cut.sort_unstable();
        assert!(!cut.contains(&3) && !cut.contains(&7));
        assert!([0, 1, 2, 4, 6, 8, 9].iter().all(|u| cut.contains(u)), "{cut:?}");
        assert!(calls < 40, "{calls}");
    }

    #[test]
    fn still_tracks_original_coordinates() {
        let bad = [false, true, false, false];
        assert!(still(&bad, &[0.0, 10.0, 5.0, 5.0], &[0.0, 12.0, 5.0, 5.0]));
        assert!(!still(&bad, &[0.0, 10.0, 5.0, 5.0], &[3.0, 10.5, 5.0, 5.0]));
        assert_eq!(squeeze("<a>\n   \n<b>\n\n"), "<a>\n<b>\n");
        assert_eq!(parse_rect("[1,2,3.5,4]"), Some([1.0, 2.0, 3.5, 4.0]));
        assert_eq!(parse_rect("null"), None);
    }
}
