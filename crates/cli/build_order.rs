//! Порядок функций старта при линковке (ADR 156). Сборочный скрипт кладёт свою копию в `OUT_DIR/ld/order-ld` и передаёт
//! её gcc ключом `-wrapper`: gcc зовёт копию с командой линковки. Копия сопоставляет `order-linux-x64.txt` с именами
//! функций в объектных файлах (хеши крейтов в именах Rust меняются между сборками) и выполняет ту же команду с
//! `--symbol-ordering-file`. При любой ошибке — предупреждение и обычная линковка.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "func_names.rs"]
mod func_names;

pub use func_names::normalize;

/// Имя копии сборочного скрипта в роли обёртки.
pub const TOOL: &str = "order-ld";
const LIST: &str = "list.txt";

/// Готовит каталог обёртки: копия этого исполняемого файла и список. Возвращает путь обёртки.
pub fn install(dir: &Path, list: &Path) -> Result<String, String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let tool = dir.join(TOOL);
    // gcc делит значение `-wrapper` по запятым.
    let arg = tool.to_str().filter(|t| !t.contains(','));
    let arg = arg.ok_or_else(|| format!("{}: запятая или не UTF-8 в пути", tool.display()))?.to_string();
    std::fs::create_dir_all(dir).map_err(|e| err(dir, e))?;
    std::fs::copy(list, dir.join(LIST)).map_err(|e| err(list, e))?;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    std::fs::copy(exe, &tool).map_err(|e| err(&tool, e))?;
    Ok(arg)
}

/// Выполняет команду линковки `args` (программа первой) с файлом порядка; возвращает её код.
pub fn link(dir: &Path, args: &[OsString]) -> i32 {
    let Some((program, rest)) = args.split_first() else {
        eprintln!("порядок функций: нет команды линковки");
        return 1;
    };
    let mut cmd = Command::new(program);
    cmd.args(rest);
    // Свой файл на каждую линковку: cargo линкует бинарник и тесты одновременно.
    let order = dir.join(format!("order-{}.txt", std::process::id()));
    match prepare(dir, rest, &order) {
        Ok((found, all)) => {
            let mut flag = OsString::from("--symbol-ordering-file=");
            flag.push(&order);
            // Имён C++, которых в сборке уже нет, LLD иначе назовёт по одному.
            cmd.arg(flag).arg("--no-warn-symbol-ordering");
            if found * 2 < all {
                eprintln!("порядок функций: найдено {found} из {all} функций Rust, список устарел (harness/funcorder)");
            }
        }
        Err(e) => eprintln!("порядок функций: {e}; линковка без порядка"),
    }
    let status = cmd.status();
    let _ = std::fs::remove_file(&order);
    match status {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("{}: {e}", program.display());
            1
        }
    }
}

/// Пишет файл порядка этой линковки `order`; возвращает, сколько имён Rust из списка нашлось и сколько их всего.
fn prepare(dir: &Path, args: &[OsString], order: &Path) -> Result<(usize, usize), String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let list = String::from_utf8(read(&dir.join(LIST))?).map_err(|e| format!("{LIST}: {e}"))?;
    let want: HashSet<&str> = list.lines().filter(|l| l.starts_with("_R")).collect();
    let mut found = BTreeMap::new();
    for p in inputs(args)? {
        functions(&read(&p)?, &want, &mut found).ok_or_else(|| format!("{}: не разобран", p.display()))?;
    }
    let part = order.with_extension("part");
    std::fs::write(&part, resolve(&list, &found))
        .and_then(|()| std::fs::rename(&part, order))
        .map_err(|e| format!("{}: {e}", order.display()))?;
    Ok((found.len(), want.len()))
}

/// Список с именами этой сборки: Rust — все имена с той же нормальной формой, остальные — как есть.
pub fn resolve(list: &str, found: &BTreeMap<String, BTreeSet<String>>) -> String {
    let mut out = String::new();
    for l in list.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let real = found.get(l).into_iter().flatten().map(String::as_str);
        for n in real.chain((!l.starts_with("_R")).then_some(l)) {
            out.push_str(n);
            out.push('\n');
        }
    }
    out
}

/// Объектные файлы и библиотеки Rust из аргументов линковщика, включая файлы аргументов `@…`.
fn inputs(args: &[OsString]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for a in args {
        let nested = match a.to_str().and_then(|s| s.strip_prefix('@')) {
            Some(f) => split_args(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?),
            None => vec![a.clone()],
        };
        out.extend(nested.into_iter().map(PathBuf::from).filter(|p| {
            [Some(OsStr::new("o")), Some(OsStr::new("rlib"))].contains(&p.extension()) && p.is_file()
        }));
    }
    Ok(out)
}

/// Файл аргументов GNU: разделитель — пробельный знак, `\` экранирует следующий, кавычки берут как есть.
pub fn split_args(s: &str) -> Vec<OsString> {
    let (mut out, mut cur, mut quote, mut open) = (Vec::new(), String::new(), None, false);
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                cur.extend(it.next());
                open = true;
            }
            _ if quote == Some(c) => quote = None,
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                open = true;
            }
            _ if c.is_whitespace() && quote.is_none() => {
                if open {
                    out.push(OsString::from(std::mem::take(&mut cur)));
                }
                open = false;
            }
            _ => {
                cur.push(c);
                open = true;
            }
        }
    }
    if open {
        out.push(OsString::from(cur));
    }
    out
}

/// Имена функций Rust из объектного файла ELF или архива `ar`: нормальная форма из `want` → имена как есть.
/// `None` — файл повреждён.
pub fn functions(file: &[u8], want: &HashSet<&str>, found: &mut BTreeMap<String, BTreeSet<String>>) -> Option<()> {
    let Some(mut rest) = file.strip_prefix(b"!<arch>\n") else {
        return elf(file, want, found);
    };
    while rest.len() >= 60 {
        let size: usize = std::str::from_utf8(&rest[48..58]).ok()?.trim().parse().ok()?;
        let member = rest[60..].get(..size)?;
        if member.starts_with(b"\x7fELF") {
            elf(member, want, found)?;
        }
        rest = rest.get(60 + size + size % 2..).unwrap_or_default();
    }
    Some(())
}

fn le(b: &[u8], at: usize, n: usize) -> Option<usize> {
    let v = b.get(at..at.checked_add(n)?)?.iter().rev().fold(0u64, |v, x| v << 8 | u64::from(*x));
    usize::try_from(v).ok()
}

/// Разбирает только таблицы строк: в них и символы (`_R…`), и секции (`.text._R…`). LLVM хранит общий хвост строк один
/// раз, поэтому имя функции часто есть только внутри `.rela.text._R…`: берётся всё после точки перед `_R`.
fn elf(b: &[u8], want: &HashSet<&str>, found: &mut BTreeMap<String, BTreeSet<String>>) -> Option<()> {
    const SHT_STRTAB: usize = 3;
    let (off, entry, count) = (le(b, 40, 8)?, le(b, 58, 2)?, le(b, 60, 2)?);
    // Секций больше 65279 — их число в размере нулевой секции.
    let count = if count == 0 && off != 0 { le(b, off.checked_add(32)?, 8)? } else { count };
    for i in 0..count {
        let at = off.checked_add(i.checked_mul(entry)?)?;
        if le(b, at.checked_add(4)?, 4)? != SHT_STRTAB {
            continue;
        }
        let (start, len) = (le(b, at.checked_add(24)?, 8)?, le(b, at.checked_add(32)?, 8)?);
        let mut table = b.get(start..start.checked_add(len)?)?;
        let mut s = Vec::new();
        // `read_until` — готовый быстрый поиск std: сборочный скрипт собирается без оптимизации.
        while table.read_until(0, &mut s).ok()? > 0 {
            let name = std::str::from_utf8(&s).unwrap_or_default().trim_end_matches('\0');
            let name = if name.starts_with('.') { name.find("._R").map_or(name, |i| &name[i + 1..]) } else { name };
            if name.starts_with("_R") {
                let key = normalize(name);
                if want.contains(key.as_str()) {
                    found.entry(key).or_default().insert(name.to_string());
                }
            }
            s.clear();
        }
    }
    Some(())
}
