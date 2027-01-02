//! `./x order` — функции старта лежат в бинарнике `untra` (release) рядом (ADR 156). Линковка без порядка проходит
//! молча: `./x` не показывает предупреждений успешной сборки, а база perf её пропускает. Для имён Rust и C++ списка
//! `crates/cli/order-linux-x64.txt` порознь две проверки: порядок применён (найденные имена
//! лежат в одном окне и подряд, как в списке) и список не устарел (доля найденных).

use std::collections::HashMap;

use crate::func_names::normalize;
use crate::{root, untra_bin, Out, WARNING};

const LIST: &str = "crates/cli/order-linux-x64.txt";
/// Окно, в которое укладываются все функции списка.
const WINDOW: u64 = 4 << 20;
/// Следующая функция списка — не дальше этого после предыдущей.
const STEP: u64 = 64 << 10;
/// Меньше найденных имён в лучшем окне — порядок не применён: без него 37 % имён Rust и 82 % C++.
const DENSE_MIN: usize = 90;
/// Меньше соседей списка лежат подряд — порядок не применён: без него 25 % у Rust и 36 % у C++, с ним — от 91 %.
const NEXT_MIN: usize = 85;
/// Меньше имён найдено — список пора обновить. Только предупреждение: список стареет от обычных правок кода, а потерю
/// выигрыша сторожит пик RSS в `./x perf` (ADR 156).
const FOUND_WARN: usize = 90;
const UPDATE: &str = "python3 harness/funcorder/funcorder.py <release untra> crates/cli/order-linux-x64.txt";

fn le(b: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(b.get(at..at.checked_add(n)?)?.iter().rev().fold(0, |v, x| v << 8 | u64::from(*x)))
}

fn at(b: &[u8], off: usize, n: usize) -> Option<usize> {
    usize::try_from(le(b, off, n)?).ok()
}

/// Функции из таблицы символов ELF64: нормальная форма имени → адреса. `None` — не ELF64 или нет таблицы символов.
fn functions(b: &[u8]) -> Option<HashMap<String, Vec<u64>>> {
    const SHT_SYMTAB: u64 = 2;
    const STT_FUNC: u8 = 2;
    if !b.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let (off, entry, count) = (at(b, 40, 8)?, at(b, 58, 2)?, at(b, 60, 2)?);
    let section = |i: usize| b.get(off.checked_add(i.checked_mul(entry)?)?..);
    let data = |s: &[u8]| b.get(at(s, 24, 8)?..)?.get(..at(s, 32, 8)?);
    let table = (0..count).filter_map(section).find(|s| le(s, 4, 4) == Some(SHT_SYMTAB))?;
    let names = data(section(at(table, 40, 4)?)?)?;
    let mut out: HashMap<String, Vec<u64>> = HashMap::new();
    for s in data(table)?.as_chunks::<24>().0 {
        if s[4] & 0xf != STT_FUNC || le(s, 6, 2)? == 0 {
            continue;
        }
        let name = names.get(at(s, 0, 4)?..)?.split(|c| *c == 0).next()?;
        out.entry(normalize(&String::from_utf8_lossy(name))).or_default().push(le(s, 8, 8)?);
    }
    Some(out)
}

#[derive(Debug, PartialEq)]
struct Share {
    listed: usize,
    found: usize,
    dense: usize,
    /// Соседи по списку среди найденных: сколько пар и в скольких вторая функция лежит сразу за первой.
    pairs: usize,
    next: usize,
}

/// Сколько имён найдено, сколько из них — хотя бы одним адресом — в лучшем окне `window` и сколько соседей списка
/// лежат в его порядке не дальше `step`. Соседи с общим адресом (ICF) — одна функция, о порядке они не говорят.
fn share(names: &[&str], functions: &HashMap<String, Vec<u64>>, window: u64, step: u64) -> Share {
    let found: Vec<&Vec<u64>> = names.iter().filter_map(|n| functions.get(*n)).collect();
    let mut points: Vec<(u64, usize)> =
        found.iter().enumerate().flat_map(|(i, v)| v.iter().map(move |a| (*a, i))).collect();
    points.sort_unstable();
    let (mut inside, mut now, mut dense, mut first) = (vec![0u32; found.len()], 0, 0, 0);
    for &(addr, i) in &points {
        inside[i] += 1;
        now += usize::from(inside[i] == 1);
        while addr - points[first].0 > window {
            let out = points[first].1;
            inside[out] -= 1;
            now -= usize::from(inside[out] == 0);
            first += 1;
        }
        dense = dense.max(now);
    }
    let (mut pairs, mut next) = (0, 0);
    for w in found.windows(2).filter(|w| !w[0].iter().any(|a| w[1].contains(a))) {
        pairs += 1;
        next += usize::from(w[0].iter().any(|a| w[1].iter().any(|b| b > a && b - a <= step)));
    }
    Share { listed: names.len(), found: found.len(), dense, pairs, next }
}

fn below(part: usize, all: usize, min: usize) -> bool {
    all == 0 || part * 100 < all * min
}

/// Порядок применён: только по найденным именам, от возраста списка не зависит.
fn applied(s: &Share) -> bool {
    !below(s.dense, s.found, DENSE_MIN) && !below(s.next, s.pairs, NEXT_MIN)
}

/// Список пора обновить. Не красное.
fn old(s: &Share) -> bool {
    below(s.found, s.listed, FOUND_WARN)
}

pub fn gate(out: &mut Out) -> bool {
    if !cfg!(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64")) {
        out.line("order: ПРОПУЩЕНО — порядок функций задан только для linux-x64");
        return true;
    }
    let run = || -> Result<Vec<(&str, Share)>, String> {
        let list = std::fs::read_to_string(root().join(LIST)).map_err(|e| format!("{LIST}: {e}"))?;
        let bin = untra_bin();
        let file = std::fs::read(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
        let functions = functions(&file).ok_or_else(|| format!("{}: нет таблицы символов ELF64", bin.display()))?;
        let (rust, cpp): (Vec<&str>, Vec<&str>) =
            list.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).partition(|l| l.starts_with("_R"));
        Ok([("Rust", rust), ("C++", cpp)].map(|(lang, names)| (lang, share(&names, &functions, WINDOW, STEP))).into())
    };
    let shares = match run() {
        Ok(s) => s,
        Err(e) => {
            out.line(format!("order: {e}"));
            return false;
        }
    };
    let percent = |a: usize, b: usize| 100.0 * a as f64 / b.max(1) as f64;
    let mut ok = true;
    for (lang, s) in &shares {
        out.line(format!(
            "order: {lang} — в окне 4 МиБ {:.1} % найденных (не меньше {DENSE_MIN}), подряд {:.1} % соседей (не меньше {NEXT_MIN}); найдено {:.1} % из {} имён",
            percent(s.dense, s.found),
            percent(s.next, s.pairs),
            percent(s.found, s.listed),
            s.listed,
        ));
        if !applied(s) {
            ok = false;
            out.line(format!(
                "order: {lang} — порядок не применён: обёртка линковки не сработала, причина — в предупреждениях `cargo build --release -p untra-cli`"
            ));
        }
        if old(s) {
            out.line(format!(
                "order: {WARNING}: {lang} — список устарел (найдено меньше {FOUND_WARN} %), обновить: {UPDATE}"
            ));
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ELF64 с таблицей символов: (имя, адрес, вид, номер секции).
    fn elf(symbols: &[(&str, u64, u8, u16)]) -> Vec<u8> {
        let (mut names, mut table) = (vec![0u8], Vec::new());
        for (name, addr, kind, section) in symbols {
            table.extend((names.len() as u32).to_le_bytes());
            table.extend([*kind, 0]);
            table.extend(section.to_le_bytes());
            table.extend(addr.to_le_bytes());
            table.extend(8u64.to_le_bytes());
            names.extend(name.as_bytes());
            names.push(0);
        }
        let mut b = vec![0u8; 64];
        b[..6].copy_from_slice(b"\x7fELF\x02\x01");
        let mut headers = Vec::new();
        for (kind, data, link) in [(2u32, &table, 1u32), (3, &names, 0)] {
            let mut h = [0u8; 64];
            h[4..8].copy_from_slice(&kind.to_le_bytes());
            h[24..32].copy_from_slice(&(b.len() as u64).to_le_bytes());
            h[32..40].copy_from_slice(&(data.len() as u64).to_le_bytes());
            h[40..44].copy_from_slice(&link.to_le_bytes());
            headers.extend(h);
            b.extend(data);
        }
        let off = b.len() as u64;
        b[40..48].copy_from_slice(&off.to_le_bytes());
        b[58..60].copy_from_slice(&64u16.to_le_bytes());
        b[60..62].copy_from_slice(&2u16.to_le_bytes());
        b.extend(headers);
        b
    }

    #[test]
    fn functions_are_read_under_normal_names() {
        let b = elf(&[
            ("_RNvCsAAA_3foo3bar", 0x10, 2, 1),
            ("_RNvCsBBB_3foo3bar.llvm.7", 0x20, 0x12, 1),
            ("_RNvC3foo4data", 0x30, 1, 1),
            ("_ZN1aEv", 0, 2, 0),
        ]);
        let f = functions(&b).expect("ELF");
        assert_eq!(f, HashMap::from([("_RNvC3foo3bar".to_string(), vec![0x10, 0x20])]));
        assert!(functions(b"MZ").is_none());
        assert!(functions(&b[..b.len() - 64]).is_none(), "обрезанный файл — ошибка, не паника");
    }

    #[test]
    fn window_counts_names_not_copies() {
        let f = HashMap::from([
            ("a".to_string(), vec![100, 5000, 5001]),
            ("b".to_string(), vec![110]),
            ("c".to_string(), vec![5100]),
        ]);
        let s = share(&["a", "b", "c", "нет"], &f, 100, 100);
        assert_eq!((s.listed, s.found, s.dense), (4, 3, 2));
        assert_eq!(share(&["a", "b", "c"], &f, 5000, 100).dense, 3);
    }

    #[test]
    fn neighbours_go_forward_and_folded_do_not_count() {
        let f = |v: &[(&str, u64)]| v.iter().map(|(n, a)| (n.to_string(), vec![*a])).collect::<HashMap<_, _>>();
        let next = |v: &[(&str, u64)]| {
            let s = share(&["a", "b", "c", "d"], &f(v), 1000, 50);
            (s.pairs, s.next)
        };
        assert_eq!(next(&[("a", 10), ("b", 20), ("c", 30), ("d", 40)]), (3, 3));
        assert_eq!(next(&[("a", 40), ("b", 30), ("c", 20), ("d", 10)]), (3, 0), "назад — не порядок");
        assert_eq!(next(&[("a", 10), ("b", 20), ("c", 200), ("d", 210)]), (3, 2), "далеко — не рядом");
        assert_eq!(next(&[("a", 10), ("b", 10), ("d", 20)]), (1, 1), "свёрнутые ICF — одна функция; ненайденные пропущены");
    }

    /// Порча порядка при полном списке: разбросаны, лежат тесно в чужом порядке, ничего не найдено.
    #[test]
    fn lost_order_is_red_whatever_the_age() {
        let names: Vec<String> = (0..100).map(|i| format!("f{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let at = |place: &dyn Fn(u64) -> u64, found: usize| {
            let f = names.iter().take(found).zip(0..).map(|(n, i)| (n.to_string(), vec![place(i)])).collect();
            share(&names, &f, WINDOW, STEP)
        };
        assert!(applied(&at(&|i| i * 64, 100)));
        assert!(applied(&at(&|i| i * 64, 40)), "старый список, порядок применён");
        assert!(!applied(&at(&|i| i * WINDOW, 100)), "разбросаны");
        assert!(!applied(&at(&|i| (i * 37 % 100) * 64, 100)), "тесно, но не по списку");
        assert!(!applied(&at(&|i| i * 64, 0)), "пусто — не зелёное");
    }

    #[test]
    fn old_list_only_warns() {
        let at = |found| Share { listed: 1000, found, dense: found, pairs: 9, next: 9 };
        assert!(!old(&at(1000)) && !old(&at(FOUND_WARN * 10)));
        for found in [FOUND_WARN * 10 - 1, 500, 1] {
            assert!(old(&at(found)) && applied(&at(found)), "найдено {found}: предупреждение, не красное");
        }
        assert!(!applied(&at(0)), "не найдено ничего — порядок не проверить, красное");
    }
}
