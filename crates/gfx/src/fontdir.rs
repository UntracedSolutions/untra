//! Шрифты из каталога пользователя (ADR 010 п.8): менеджер видит только их, шрифты хоста не
//! подмешиваются. Skia 0.157 не даёт менеджера по каталогу, поэтому каталог обходится здесь,
//! а гарнитуры создаются из отображённых в память файлов (`FontMgr::new_from_data`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use skia_safe::font_style::Slant;
use crate::font_selection::{
    FontSelectionCapabilities, FontSelectionRange, FontSelectionRequest, ITALIC_SLOPE, select_face,
};
use skia_safe::{Data, FontMgr, Typeface};
use crate::winfamily;

/// Предел номеров гарнитур в одной коллекции TTC/OTC.
const MAX_TTC: u32 = 64;
/// Предел глубины вложенных папок.
const MAX_DEPTH: usize = 8;
/// Предел именованных экземпляров одного переменного шрифта.
const MAX_INSTANCES: u32 = 64;

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    path: PathBuf,
    index: u32,
    /// Имена семейства: типографское (nameID 16) и устаревшее (nameID 1), как у DirectWrite.
    names: Vec<String>,
    weight: i32,
    /// Ширина по шкале `SkFontStyle::Width` (1..=9, обычная — 5).
    width: i32,
    slant: Slant,
}

/// Гарнитуры каталога (метаданные; сами гарнитуры создаются при подборе).
#[derive(Debug)]
pub(crate) struct DirFaces {
    dir: PathBuf,
    entries: Vec<Entry>,
    /// Файлов шрифтов после обхода каталога (для предупреждения).
    files: usize,
    /// Почему индекс пуст (ошибка `scan`), для предупреждения.
    error: Option<String>,
}

static SCANNED: Mutex<Vec<(PathBuf, Arc<DirFaces>)>> = Mutex::new(Vec::new());
static CONFIGURED: OnceLock<PathBuf> = OnceLock::new();

/// Менеджер для создания гарнитур из данных, без обхода шрифтов хоста. Без FreeType в сборке
/// Skia (`SK_FONTMGR_FREETYPE_EMPTY_AVAILABLE`; skia-bindings на Windows его не включает) —
/// пустой менеджер, который гарнитур не создаёт; `scan` такой сборкой каталог не читает.
pub(crate) fn data_mgr() -> FontMgr {
    FontMgr::custom_empty().unwrap_or_else(FontMgr::empty)
}

/// Каталог шрифтов запуска (`--fonts-dir` / `UNTRA_FONTS_DIR`); задаётся один раз на процесс.
/// Ошибка — каталога нет, нет прав или в нём нет ни одного шрифта.
pub fn set_fonts_dir(dir: &Path) -> Result<(), String> {
    // Индекс строится лениво, при первом подборе; здесь только дешёвая проверка каталога.
    let meta = std::fs::metadata(dir).map_err(|e| format!("font directory {}: {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("font directory {}: not a directory", dir.display()));
    }
    match CONFIGURED.set(dir.to_path_buf()) {
        Ok(()) => Ok(()),
        Err(_) if CONFIGURED.get().map(PathBuf::as_path) == Some(dir) => Ok(()),
        Err(_) => Err("font directory is already set to a different path".into()),
    }
}

/// Заданный каталог шрифтов запуска.
pub fn fonts_dir() -> Option<&'static Path> {
    CONFIGURED.get().map(PathBuf::as_path)
}

pub(crate) fn configured() -> Option<Arc<DirFaces>> {
    let dir = CONFIGURED.get()?;
    // Каталог без шрифтов или исчезнувший — пустой индекс, а не откат к шрифтам хоста.
    Some(scan(dir).unwrap_or_else(|e| Arc::new(DirFaces { dir: dir.clone(), entries: Vec::new(), files: 0, error: Some(e) })))
}

/// Семейства `families`, которых нет в `names` (имена в нижнем регистре). «Segoe UI Light» есть, если есть «Segoe UI»:
/// подбор снимает суффикс веса и ширины (`winfamily`).
fn absent<'a>(families: &'a [String], names: &HashSet<String>) -> Vec<&'a str> {
    let known = |f: &str| names.contains(&f.to_lowercase());
    let variant = |f: &str| {
        let base = winfamily::weight_suffix(f).or_else(|| winfamily::stretch_suffix(f));
        base.is_some_and(|(name, _)| known(name))
    };
    families.iter().map(String::as_str).filter(|f| !known(f) && !variant(f)).collect()
}

/// Чего из `fonts.families` профиля нет в шрифтах запуска: в каталоге (`set_fonts_dir`), без него — на хосте. Текст
/// такого семейства рисуется следующим шрифтом списка, и его размеры расходятся с профилем. `None` — есть всё.
pub fn missing_families(families: &[String]) -> Option<String> {
    missing_in(families, configured().as_deref())
}

fn missing_in(families: &[String], dir: Option<&DirFaces>) -> Option<String> {
    const SHOWN: usize = 5;
    let (names, place) = match dir {
        Some(d) => (d.family_names(), format!("the font directory {}", d.dir.display())),
        None => (FontMgr::new().family_names().map(|n| n.to_lowercase()).collect(), "this host".to_owned()),
    };
    let absent = absent(families, &names);
    if absent.is_empty() {
        return None;
    }
    let more = if absent.len() > SHOWN { ", ..." } else { "" };
    let hint = if dir.is_none() { "; --fonts-dir <dir> takes the fonts from a directory" } else { "" };
    Some(format!(
        "{} of {} fonts.families of the profile are not in {place}: {}{more}; their text is drawn with other fonts{hint}",
        absent.len(),
        families.len(),
        absent[..absent.len().min(SHOWN)].join(", ")
    ))
}

/// То же строкой в stderr, один раз за процесс.
pub(crate) fn warn_missing_families(families: &[String], dir: Option<&DirFaces>) {
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        if let Some(m) = missing_in(families, dir) {
            eprintln!("untra: warning: {m}");
        }
    });
}

/// Каталог постоянного кэша метаданных. `UNTRA_FONTS_CACHE_DIR` главнее (пустая — кэш выключен);
/// иначе стандартный каталог кэша ОС (состояние инструмента, не отпечаток): unix —
/// `$XDG_CACHE_HOME/untra/fonts` или `$HOME/.cache/untra/fonts`, macOS —
/// `~/Library/Caches/untra/fonts`, Windows — `%LOCALAPPDATA%\untra\fonts`. Нет переменных — кэша нет.
fn cache_dir() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("UNTRA_FONTS_CACHE_DIR") {
        return Some(PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty());
    }
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Caches")
    } else {
        match var("XDG_CACHE_HOME").filter(|p| p.is_absolute()) {
            Some(x) => x,
            None => var("HOME")?.join(".cache"),
        }
    };
    Some(base.join("untra").join("fonts"))
}

/// Размер и mtime файла (нс): ключ устаревания записи кэша.
fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    let ns = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some((m.len(), ns))
}

fn stamps(files: &[PathBuf]) -> Vec<Option<Stamp>> {
    const THREADS: usize = 16;
    let mut out = vec![None; files.len()];
    let chunk = files.len().div_ceil(THREADS).max(1);
    std::thread::scope(|sc| {
        for (fs, os) in files.chunks(chunk).zip(out.chunks_mut(chunk)) {
            sc.spawn(move || {
                for (f, o) in fs.iter().zip(os) {
                    *o = stamp(f);
                }
            });
        }
    });
    out
}

/// Версия 3: грани именованных экземпляров переменных шрифтов; v2: записи v1 могла оставить сборка Skia без FreeType (пустые грани при верных штампах).
const CACHE_MAGIC: &str = "untra-fonts-index\t3";
const NAME_SEP: char = '\u{1f}';

fn cache_file(cache: &Path, dir: &Path) -> PathBuf {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in dir.as_os_str().as_encoded_bytes() {
        h = (h ^ u64::from(*b)).wrapping_mul(0x100000001b3);
    }
    cache.join(format!("fonts-index-v1-{h:016x}.txt"))
}

fn slant_code(s: Slant) -> u8 {
    match s {
        Slant::Upright => 0,
        Slant::Italic => 1,
        Slant::Oblique => 2,
    }
}

type Stamp = (u64, u128);
type Cur = Option<(PathBuf, Stamp, usize, Vec<Entry>)>;
type CacheMap = std::collections::HashMap<PathBuf, ((u64, u128), Vec<Entry>)>;

/// Читает кэш; любое расхождение формата — `None` (кэш игнорируется, не ошибка).
fn load_cache(file: &Path, dir: &Path) -> Option<CacheMap> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut lines = text.lines();
    if lines.next()? != CACHE_MAGIC || lines.next()?.strip_prefix("dir\t")? != dir.to_str()? {
        return None;
    }
    let mut map = CacheMap::new();
    let mut cur: Cur = None;
    let finish = |cur: &mut Cur, map: &mut CacheMap| {
        match cur.take() {
            Some((p, st, n, v)) if v.len() == n => {
                map.insert(p, (st, v));
                true
            }
            Some(_) => false,
            None => true,
        }
    };
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["F", path, size, mtime, n] => {
                if !finish(&mut cur, &mut map) {
                    return None;
                }
                cur = Some((PathBuf::from(path), (size.parse().ok()?, mtime.parse().ok()?), n.parse().ok()?, Vec::new()));
            }
            ["E", index, weight, width, slant, names] => {
                let (p, _, _, v) = cur.as_mut()?;
                v.push(Entry {
                    path: p.clone(),
                    index: index.parse().ok()?,
                    names: if names.is_empty() { Vec::new() } else { names.split(NAME_SEP).map(String::from).collect() },
                    weight: weight.parse().ok()?,
                    width: width.parse().ok()?,
                    slant: match *slant {
                        "0" => Slant::Upright,
                        "1" => Slant::Italic,
                        "2" => Slant::Oblique,
                        _ => return None,
                    },
                });
            }
            _ => return None,
        }
    }
    finish(&mut cur, &mut map).then_some(map)
}

/// Пишет кэш атомарно (временный файл и переименование); ошибки записи не важны.
fn store_cache(file: &Path, dir: &Path, records: &[(PathBuf, (u64, u128), Vec<Entry>)]) {
    let bad = |s: &str| s.contains(['\t', '\n', '\r', NAME_SEP]);
    let Some(dirs) = dir.to_str().filter(|d| !bad(d)) else { return };
    let mut out = format!("{CACHE_MAGIC}\ndir\t{dirs}\n");
    for (path, (size, mtime), entries) in records {
        let Some(ps) = path.to_str().filter(|p| !bad(p)) else { continue };
        if entries.iter().any(|e| e.names.iter().any(|n| bad(n))) {
            continue;
        }
        out.push_str(&format!("F\t{ps}\t{size}\t{mtime}\t{}\n", entries.len()));
        for e in entries {
            let names = e.names.join(&NAME_SEP.to_string());
            out.push_str(&format!("E\t{}\t{}\t{}\t{}\t{names}\n", e.index, e.weight, e.width, slant_code(e.slant)));
        }
    }
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&tmp, out).is_ok() && std::fs::rename(&tmp, file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub(crate) fn scan(dir: &Path) -> Result<Arc<DirFaces>, String> {
    let mut cache = SCANNED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, f)) = cache.iter().find(|(p, _)| p == dir) {
        return Ok(f.clone());
    }
    let _t = crate::stages::span(crate::stages::Stage::FontIndex);
    let t0 = std::time::Instant::now();
    let mut parsed = 0usize;
    let meta = std::fs::metadata(dir).map_err(|e| format!("font directory {}: {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("font directory {}: not a directory", dir.display()));
    }
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    seen.extend(dir.canonicalize());
    walk(dir, 0, &mut seen, &mut files);
    files.sort();
    let count = files.len();
    // Пустой менеджер (`FontMgr::empty`) не разбирает ни одного файла: индекс и кэш были бы пустыми.
    let Some(mgr) = FontMgr::custom_empty() else {
        return Err(format!(
            "font directory {}: Skia is built without FreeType (no SkFontMgr_New_Custom_Empty), typefaces from {count} files are not created",
            dir.display()
        ));
    };
    let cfile = cache_dir().map(|c| cache_file(&c, dir));
    let mut old = cfile.as_deref().and_then(|f| load_cache(f, dir)).unwrap_or_default();
    let mut entries = Vec::new();
    let mut records = Vec::new();
    let mut dirty = cfile.is_some() && old.is_empty();
    // На 9p каждый stat — отдельный круг к хосту: штампы берутся параллельно.
    let stamps = if cfile.is_some() { stamps(&files) } else { vec![None; files.len()] };
    for (path, st) in files.into_iter().zip(stamps) {
        if let (Some(st), Some((ost, v))) = (st, old.remove(&path))
            && ost == st
        {
            entries.extend(v.iter().cloned());
            records.push((path, st, v));
            continue;
        }
        dirty = true;
        parsed += 1;
        let mut found = Vec::new();
        if let Some(data) = Data::from_filename(&path) {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            for face in 0..MAX_TTC {
                let Some(tf) = mgr.new_from_data(data.clone(), face) else { break };
                found.push(entry_of(&path, face, &tf));
                // Именованные экземпляры переменного шрифта (`fvar`) — отдельные грани, как у
                // fontconfig (Chrome на Linux) и DirectWrite: индекс = `(экземпляр + 1) << 16 | грань`
                // (FreeType). Без них «Ubuntu 700» из `Ubuntu[wdth,wght].ttf` (в Ubuntu 24.04 на него
                // указывают ссылки Ubuntu-B.ttf и пр.) брался бы с осью wght по умолчанию.
                if tf.get_table_size(u32::from_be_bytes(*b"fvar")).is_some_and(|n| n > 0) {
                    for inst in 1..=MAX_INSTANCES {
                        let index = (inst << 16) | face;
                        let Some(itf) = mgr.new_from_data(data.clone(), index) else { break };
                        found.push(entry_of(&path, index, &itf));
                    }
                }
                if ext != "ttc" && ext != "otc" {
                    break;
                }
            }
        }
        entries.extend(found.iter().cloned());
        if let Some(st) = st {
            records.push((path, st, found));
        }
    }
    // Файлы, исчезшие из каталога, остались в `old`: кэш меняется и их записи уходят.
    dirty |= !old.is_empty();
    if let (Some(f), true) = (&cfile, dirty) {
        store_cache(f, dir, &records);
    }
    if entries.is_empty() {
        return Err(format!("font directory {} is empty: no .ttf/.otf/.ttc (font files: {count})", dir.display()));
    }
    if crate::stages::enabled() {
        crate::stages::report(
            &format!("font-index {}: files {count}, parsed {parsed}, faces {}, cache {}", dir.display(), entries.len(), cfile.as_deref().map_or("none".into(), |f| f.display().to_string())),
            t0.elapsed(),
        );
    }
    let faces = Arc::new(DirFaces { dir: dir.to_path_buf(), entries, files: count, error: None });
    cache.push((dir.to_path_buf(), faces.clone()));
    Ok(faces)
}

fn entry_of(path: &Path, index: u32, tf: &Typeface) -> Entry {
    let style = tf.font_style();
    Entry { path: path.to_path_buf(), index, names: names(tf), weight: *style.weight(), width: *style.width(), slant: style.slant() }
}

fn names(tf: &Typeface) -> Vec<String> {
    let mut v: Vec<String> = tf.new_family_name_iterator().map(|l| l.string).collect();
    let main = tf.family_name();
    if !v.contains(&main) {
        v.push(main);
    }
    // Грань без nameID 16: DirectWrite выдаёт семейство без суффикса веса из nameID 1
    // («X Medium» -> «X», вес берётся из OS/2); имя GDI остаётся.
    if !has_typographic_family(tf) {
        let base: Vec<String> = v
            .iter()
            .filter_map(|n| crate::winfamily::weight_suffix(n).map(|(b, _)| b.to_string()))
            .collect();
        for b in base {
            if !v.iter().any(|n| n.eq_ignore_ascii_case(&b)) {
                v.push(b);
            }
        }
    }
    v
}

/// В таблице `name` есть запись nameID 16 (типографское семейство).
fn has_typographic_family(tf: &Typeface) -> bool {
    const NAME: u32 = u32::from_be_bytes(*b"name");
    let Some(data) = tf.copy_table_data(NAME) else { return false };
    let t = data.as_bytes();
    let be = |o: usize| t.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let Some(count) = be(2) else { return false };
    (0..count as usize).any(|i| be(6 + i * 12 + 6) == Some(16))
}

fn walk(dir: &Path, depth: usize, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        // Ссылка на каталог ведёт в каталог один раз: по каноническому пути.
        let is_dir = ft.is_dir() || (ft.is_symlink() && std::fs::metadata(&p).is_ok_and(|m| m.is_dir()));
        if is_dir {
            if depth < MAX_DEPTH
                && let Ok(canon) = p.canonicalize()
                && seen.insert(canon)
            {
                walk(&p, depth + 1, seen, out);
            }
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str())
            && matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc")
        {
            out.push(p);
        }
    }
}

impl DirFaces {
    fn family_names(&self) -> HashSet<String> {
        self.entries.iter().flat_map(|e| e.names.iter().map(|n| n.to_lowercase())).collect()
    }

    pub(crate) fn has_any(&self, families: &[String]) -> bool {
        families.iter().any(|f| self.entries.iter().any(|e| e.names.iter().any(|n| n.eq_ignore_ascii_case(f))))
    }

    /// Один раз за процесс: ни одного семейства профиля в каталоге — страница останется без текста.
    pub(crate) fn warn_if_no_profile_family(&self, families: &[String]) {
        static WARNED: std::sync::Once = std::sync::Once::new();
        if !families.is_empty() && !self.has_any(families) {
            WARNED.call_once(|| {
                // Что нашлось в каталоге — чтобы причина была видна без отладчика.
                let names = self.family_names();
                let reason = self.error.as_deref().map(|e| format!("; {e}")).unwrap_or_default();
                eprintln!(
                    "untra: предупреждение: ни одно семейство из fonts.families профиля не найдено в {} — текст страницы не будет отрисован (файлов шрифтов: {}, граней: {}, имён семейств: {}{reason})",
                    self.dir.display(),
                    self.files,
                    self.entries.len(),
                    names.len()
                );
            });
        }
    }

    /// Грань семейства (имя без учёта регистра) по `FontSelectionAlgorithm`; семейство допустимо,
    /// если любое из имён грани есть в профиле ("Segoe UI Light" -> "Segoe UI"). Windows-менеджер
    /// Skia берёт грань у DirectWrite (`SkFontStyleSet_DirectWrite::matchStyle`,
    /// SkFontMgr_win_dw.cpp:1144 -> `GetFirstMatchingFont`, закрытый код), порядок — CSS Fonts 4.
    pub(crate) fn matched(
        &self,
        mgr: &FontMgr,
        family: &str,
        weight: i32,
        italic: bool,
        width: i32,
        allowed: &dyn Fn(&str) -> bool,
    ) -> Option<Typeface> {
        let faces: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.names.iter().any(|n| n.eq_ignore_ascii_case(family)) && e.names.iter().any(|n| allowed(n)))
            .collect();
        let caps: Vec<FontSelectionCapabilities> = faces.iter().map(|e| e.capabilities()).collect();
        let request = FontSelectionRequest::new(
            weight as f32,
            stretch_percent(width),
            if italic { ITALIC_SLOPE } else { 0.0 },
        );
        let best = faces[select_face(&request, &caps)?];
        let data = Data::from_filename(&best.path)?;
        mgr.new_from_data(data, best.index)
    }
}

/// `SkFontStyle::Width` (1..=9) в проценты CSS `font-stretch`.
fn stretch_percent(width: i32) -> f32 {
    const PERCENT: [f32; 9] = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
    PERCENT[(width.clamp(1, 9) - 1) as usize]
}

impl Entry {
    /// Возможности грани как у системного шрифта: одно значение веса, ширины и наклона.
    fn capabilities(&self) -> FontSelectionCapabilities {
        let slope = if self.slant == Slant::Upright { 0.0 } else { ITALIC_SLOPE };
        FontSelectionCapabilities {
            width: FontSelectionRange::single(stretch_percent(self.width)),
            slope: FontSelectionRange::single(slope),
            weight: FontSelectionRange::single(self.weight as f32),
        }
    }
}

/// Грань веса `weight` каталога из одного файла `sfnt` — путём подбора (`scan`, `matched`), для
/// тестов: у переменного шрифта это именованный экземпляр `fvar`.
#[cfg(test)]
pub(crate) fn single_file_face(sfnt: &[u8], tag: &str, weight: i32) -> Typeface {
    let dir = std::env::temp_dir().join(format!("untra-single-face-{tag}-{weight}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Font.ttf"), sfnt).unwrap();
    let faces = scan(&dir).unwrap();
    let family = faces.entries[0].names[0].clone();
    let tf = faces.matched(&data_mgr(), &family, weight, false, 5, &|_| true).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    tf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(weight: i32, width: i32, slant: Slant) -> Entry {
        Entry { path: PathBuf::new(), index: 0, names: vec!["F".into()], weight, width, slant }
    }

    fn pick(faces: &[Entry], weight: f32, width: i32, italic: bool) -> usize {
        let caps: Vec<_> = faces.iter().map(Entry::capabilities).collect();
        let request =
            FontSelectionRequest::new(weight, stretch_percent(width), if italic { ITALIC_SLOPE } else { 0.0 });
        select_face(&request, &caps).unwrap()
    }

    /// Нет в шрифтах — названо: сколько, какие (не больше пяти) и где искали; «Segoe UI Light» — грань «Segoe UI»,
    /// регистр не важен, всё на месте — `None`.
    #[test]
    fn missing_profile_families_are_named() {
        let face = |name: &str| Entry { names: vec![name.into()], ..entry(400, 5, Slant::Upright) };
        let dir =
            DirFaces { dir: PathBuf::from("/fonts"), entries: vec![face("Arial"), face("Segoe UI")], files: 2, error: None };
        let families = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(missing_in(&families(&["arial", "Segoe UI", "Segoe UI Light"]), Some(&dir)), None);
        assert_eq!(missing_in(&[], Some(&dir)), None);
        assert_eq!(
            missing_in(&families(&["Arial", "Calibri"]), Some(&dir)).unwrap(),
            "1 of 2 fonts.families of the profile are not in the font directory /fonts: Calibri; their text is drawn with other fonts"
        );
        let many = missing_in(&families(&["A1", "A2", "A3", "A4", "A5", "A6"]), Some(&dir)).unwrap();
        assert!(many.starts_with("6 of 6 ") && many.contains(": A1, A2, A3, A4, A5, ...; "), "{many}");
    }

    /// Вес 400 при гранях 300 и 500: сначала 400..500 вверх до 500 (CSS Fonts 4 §5.2,
    /// `font_selection_algorithm.cc`: ветка `desired == 400`), а не ближайшая по модулю.
    #[test]
    fn weight_400_prefers_500_over_300() {
        let faces = [entry(300, 5, Slant::Upright), entry(500, 5, Slant::Upright)];
        assert_eq!(pick(&faces, 400.0, 5, false), 1);
    }

    /// Курсив: наклонная грань лучше прямой, прямой запрос — прямая грань.
    #[test]
    fn slant_follows_request() {
        let faces = [entry(400, 5, Slant::Upright), entry(400, 5, Slant::Oblique), entry(400, 5, Slant::Italic)];
        assert_eq!(pick(&faces, 400.0, 5, false), 0);
        assert_ne!(pick(&faces, 400.0, 5, true), 0);
    }

    /// Запрос уже normal: сначала уже, потом шире (CSS Fonts 4 §5.2).
    #[test]
    fn narrower_than_normal_first() {
        let faces = [entry(400, 7, Slant::Upright), entry(400, 3, Slant::Upright)];
        assert_eq!(pick(&faces, 400.0, 4, false), 1);
        assert_eq!(pick(&faces, 400.0, 6, false), 0);
    }
}
