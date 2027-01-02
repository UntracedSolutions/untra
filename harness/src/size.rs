//! `./x size` — храповик размера бинарника `untra` (release): загружаемая часть ELF (сумма `p_filesz`
//! сегментов PT_LOAD, без символов) не больше последней записи базы + 1 %. База — журнал
//! `perf/size-linux-x64.txt`, строка «<байты> <причина>»; новая запись — только `./x size --update "<причина>"`.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::{root, untra_bin, Out};

/// Допуск роста без записи причины, доля базы: 1/100.
const TOLERANCE_DIV: u64 = 100;
const PT_LOAD: u32 = 1;

fn log_path() -> PathBuf {
    root().join("perf/size-linux-x64.txt")
}

fn le(b: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(b.get(at..at.checked_add(n)?)?.iter().rev().fold(0, |v, x| v << 8 | u64::from(*x)))
}

/// Сумма `p_filesz` сегментов PT_LOAD по началу файла ELF64 little-endian.
fn load_size(head: &[u8]) -> Option<u64> {
    if !head.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let off = usize::try_from(le(head, 32, 8)?).ok()?;
    let (entry, count) = (le(head, 54, 2)? as usize, le(head, 56, 2)? as usize);
    let mut sum = 0;
    for i in 0..count {
        let at = off.checked_add(i * entry)?;
        if le(head, at, 4)? == u64::from(PT_LOAD) {
            sum += le(head, at.checked_add(32)?, 8)?;
        }
    }
    (sum > 0).then_some(sum)
}

fn measure(bin: &Path) -> Result<u64, String> {
    let mut head = Vec::new();
    std::fs::File::open(bin)
        .and_then(|f| f.take(1 << 16).read_to_end(&mut head))
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    load_size(&head).ok_or_else(|| format!("{}: не ELF64 или нет сегментов PT_LOAD", bin.display()))
}

/// Последняя запись журнала: байты.
fn last(log: &str) -> Option<u64> {
    let line = log.lines().rfind(|l| !l.trim().is_empty() && !l.starts_with('#'))?;
    line.split_whitespace().next()?.parse().ok()
}

fn within(now: u64, base: u64) -> bool {
    now <= base + base / TOLERANCE_DIV
}

/// `size` — сверка с базой; `size --update "<причина>"` — новая запись в журнал.
pub fn gate(out: &mut Out, args: &[String]) -> bool {
    // мерить нечем ни на другой платформе, ни у программы Windows из WSL: пропуск не зелёный
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) || crate::winexe::foreign_exe(&untra_bin()) {
        return crate::winexe::unchecked(out, "size", "база есть только для linux-x64");
    }
    let run = || -> Result<(bool, String), String> {
        let now = measure(&untra_bin())?;
        let path = log_path();
        let mut log = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        match args {
            [] => {
                let base = last(&log).ok_or_else(|| format!("{}: нет записей", path.display()))?;
                let diff = (now as f64 / base as f64 - 1.0) * 100.0;
                let ok = within(now, base);
                let hint = if ok { "" } else { " — рост без причины; обоснованный: ./x size --update \"<причина>\"" };
                Ok((ok, format!("size: {now} Б, база {base} Б ({diff:+.2} %, допуск +1 %){hint}")))
            }
            [flag, why] if flag == "--update" && !why.trim().is_empty() && !why.contains('\n') => {
                let _ = writeln!(log, "{now} {}", why.trim());
                std::fs::write(&path, log).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok((true, format!("size: записано {now} Б")))
            }
            _ => Err("использование: ./x size [--update \"<причина>\"]".into()),
        }
    };
    let (ok, line) = run().unwrap_or_else(|e| (false, format!("size: {e}")));
    out.line(line);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf(segments: &[(u32, u64)]) -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[..6].copy_from_slice(b"\x7fELF\x02\x01");
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&(segments.len() as u16).to_le_bytes());
        for (kind, size) in segments {
            let mut p = [0u8; 56];
            p[..4].copy_from_slice(&kind.to_le_bytes());
            p[32..40].copy_from_slice(&size.to_le_bytes());
            b.extend_from_slice(&p);
        }
        b
    }

    #[test]
    fn sums_only_load_segments() {
        assert_eq!(load_size(&elf(&[(1, 1000), (2, 7), (1, 70_000)])), Some(71_000));
        assert_eq!(load_size(&elf(&[(2, 7)])), None);
        assert_eq!(load_size(b"MZ"), None);
        let cut = elf(&[(1, 5)]);
        assert_eq!(load_size(&cut[..80]), None);
    }

    #[test]
    fn last_record_is_the_base() {
        assert_eq!(last("# журнал\n100 начало\n250 шрифты\n\n"), Some(250));
        assert_eq!(last("# журнал\n"), None);
    }

    #[test]
    fn growth_over_one_percent_is_red() {
        assert!(within(101_000, 100_000));
        assert!(!within(101_001, 100_000));
        assert!(within(1, 100_000));
    }
}
