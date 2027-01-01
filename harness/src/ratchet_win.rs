//! Блок «windows» в `./x ratchet` (решение №40 п.3): net, net --scen, geom text, geom elements и fp
//! на платформе windows-x64 независимо от `UNTRA_GATE_PLATFORM` запуска. Каждая проверка — дочерний
//! запуск своего бинаря с `UNTRA_GATE_PLATFORM=windows-x64`; логика сверок остаётся в самих воротах,
//! здесь — только разбор их итоговых строк и храповики «только вверх» (значения — факт на pc/main,
//! три прогона подряд совпали).

use std::process::Command;
use std::time::Instant;

use crate::resume::Journal;
use crate::{root, Out};

pub const PLATFORM: &str = "windows-x64";
/// geom text: ширины, точно совпавшие с эталоном (из 560).
const TEXT_WIDTH_MIN: usize = 560;
/// geom text: высоты, точно совпавшие с эталоном (из 560).
const TEXT_HEIGHT_MIN: usize = 560;
/// geom elements: элементов, совпавших в 1 px (из 1517).
const ELEMENTS_MIN: usize = 1481;
/// fp: компонентов, совпавших с эталоном (из 8).
const FP_OK_MIN: usize = 3;
/// fp: расхождений в разделах не больше.
const FP_DIFFS_MAX: &[(&str, usize)] =
    &[("canvas_text", 2), ("canvas_blind", 12), ("canvas_fpjs", 2), ("fonts", 0)];

/// Режим: `UNTRA_RATCHET_WIN=require` — отсутствие шрифтов или эталона красное, иначе пропуск.
fn require() -> bool {
    std::env::var("UNTRA_RATCHET_WIN").is_ok_and(|v| v == "require")
}

fn fonts_dir() -> Option<String> {
    std::env::var("UNTRA_FONTS_DIR")
        .ok()
        .filter(|v| !v.is_empty() && std::path::Path::new(v).is_dir())
}

/// Дочерний запуск `<свой бинарь> <args>` на платформе windows-x64: (успех, stdout).
fn child(args: &[&str]) -> (bool, String) {
    let exe = std::env::current_exe().expect("путь к себе");
    match Command::new(exe).args(args).env("UNTRA_GATE_PLATFORM", PLATFORM).env("UNTRA_ALLOW_ARCH_MISMATCH", "1").output() {
        Ok(o) => (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string()),
        Err(e) => (false, format!("{e}")),
    }
}

/// `A/B` после `prefix` в первой строке с этим префиксом-фрагментом: первое число.
fn num_after(text: &str, marker: &str) -> Option<usize> {
    let i = text.find(marker)? + marker.len();
    let digits: String = text[i..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Из строки «geom text: ширины точно 540/560, высоты точно 560/560» — (ширины, высоты).
pub(crate) fn parse_text(text: &str) -> Option<(usize, usize)> {
    Some((num_after(text, "ширины точно ")?, num_after(text, "высоты точно ")?))
}

/// Из строки «geom box: 33 страниц, в 1 px 1381/1517 — …» — число совпавших в 1 px.
pub(crate) fn parse_elements(text: &str) -> Option<usize> {
    num_after(text, "в 1 px ")
}

/// Из «fp windows-x64: совпало 2/8, …» — число совпавших компонентов.
pub(crate) fn parse_fp_ok(text: &str) -> Option<usize> {
    num_after(text, "совпало ")
}

/// Расхождений в разделе fp: строка «  <имя>: КРАСНЫЙ — расходится N (…)»; 0 — раздел совпал.
/// `None` — раздел красный иначе (ошибка) или строки нет.
pub(crate) fn parse_fp_section(text: &str, name: &str) -> Option<usize> {
    let key = format!("  {name}: ");
    let line = text.lines().find(|l| l.starts_with(&key))?;
    if line.contains("совпадает") {
        return Some(0);
    }
    num_after(line, "расходится ")
}

fn lap(t: &mut Instant) -> u64 {
    let d = t.elapsed().as_secs();
    *t = Instant::now();
    d
}

/// Блок «windows»; строки итога — в `out`. Возвращает зелёность блока.
pub fn run(out: &mut Out, journal: &Journal) -> bool {
    let mut ok = true;
    let mut t;
    let row = |out: &mut Out, name: &str, pass: bool, fact: String, limit: String, t: &mut Instant| {
        let secs = t.elapsed().as_secs_f64();
        out.line(format!(
            "windows {name}: {} — факт {fact}, порог {limit} [{} с]",
            if pass { "зелёное" } else { "КРАСНОЕ" },
            lap(t)
        ));
        journal.record(out, &format!("windows {name}"), pass, secs);
        *t = Instant::now();
        pass
    };
    if !root().join("reference").join(PLATFORM).is_dir() {
        let miss = format!("windows: ПРОПУЩЕНО — нет эталона reference/{PLATFORM}");
        out.line(if require() { miss.replace("ПРОПУЩЕНО", "КРАСНОЕ") } else { miss });
        return !require();
    }
    // На платформе windows-x64 те же ворота `net` уже прошли в общем списке (HEAVY_GATES) и там же красят итог.
    if crate::collect::gate_platform() != PLATFORM && !journal.skip(out, "windows net") {
        t = Instant::now();
        let (p, _) = child(&["net"]);
        ok &= row(out, "net", p, format!("{} расхождений", if p { "0" } else { ">0" }), "0".into(), &mut t);
    }
    if !journal.skip(out, "windows net --scen") {
        t = Instant::now();
        let (p, _) = child(&["net", "--scen"]);
        ok &= row(out, "net --scen", p, if p { "0/0" } else { ">0" }.into(), "0/0".into(), &mut t);
    }
    if fonts_dir().is_none() {
        let miss = "windows: geom/fp ПРОПУЩЕНО — нет UNTRA_FONTS_DIR";
        if require() {
            out.line(miss.replace("ПРОПУЩЕНО", "КРАСНОЕ"));
            return false;
        }
        out.line(miss);
        return ok;
    }
    if !journal.skip(out, "windows geom text") {
        t = Instant::now();
        let (_, s) = child(&["geom", "text"]);
        match parse_text(&s) {
            Some((w, h)) => {
                let pass = w >= TEXT_WIDTH_MIN && h >= TEXT_HEIGHT_MIN;
                ok &= row(out, "geom text", pass, format!("{w}/{h}"), format!("{TEXT_WIDTH_MIN}/{TEXT_HEIGHT_MIN}"), &mut t);
            }
            None => ok &= row(out, "geom text", false, "нет итоговой строки".into(), "-".into(), &mut t),
        }
    }
    if !journal.skip(out, "windows geom elements") {
        t = Instant::now();
        let (_, s) = child(&["geom", "elements"]);
        match parse_elements(&s) {
            Some(n) => ok &= row(out, "geom elements", n >= ELEMENTS_MIN, n.to_string(), format!(">= {ELEMENTS_MIN}"), &mut t),
            None => ok &= row(out, "geom elements", false, "нет итоговой строки".into(), "-".into(), &mut t),
        }
    }
    if !journal.skip(out, "windows fp") {
        t = Instant::now();
        let (_, s) = child(&["fp"]);
        let fp_ok = parse_fp_ok(&s);
        let mut pass = fp_ok.is_some_and(|n| n >= FP_OK_MIN);
        let mut fact = vec![format!("{}/8", fp_ok.map_or("?".to_string(), |n| n.to_string()))];
        for (name, max) in FP_DIFFS_MAX {
            match parse_fp_section(&s, name) {
                Some(n) => {
                    pass &= n <= *max;
                    fact.push(format!("{name} {n}"));
                }
                None => {
                    pass = false;
                    fact.push(format!("{name} ?"));
                }
            }
        }
        let limit = format!(
            ">= {FP_OK_MIN}/8; {}",
            FP_DIFFS_MAX.iter().map(|(n, m)| format!("{n} <= {m}")).collect::<Vec<_>>().join(", ")
        );
        ok &= row(out, "fp", pass, fact.join(", "), limit, &mut t);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gate_summary_lines() {
        assert_eq!(parse_text("geom text: ширины точно 540/560, высоты точно 560/560\n x"), Some((540, 560)));
        assert_eq!(parse_text("мусор"), None);
        assert_eq!(parse_elements("geom box: 33 страниц, в 1 px 1381/1517 — 91.0%"), Some(1381));
        assert_eq!(parse_fp_ok("fp windows-x64: совпало 2/8, не сравнено 0"), Some(2));
    }

    #[test]
    fn parses_fp_sections() {
        let t = "  audio: совпадает\n  fonts: КРАСНЫЙ — расходится 1 (/check)\n  webgl: КРАСНЫЙ — ошибка: \"x\"\n";
        assert_eq!(parse_fp_section(t, "fonts"), Some(1));
        assert_eq!(parse_fp_section(t, "audio"), Some(0));
        assert_eq!(parse_fp_section(t, "webgl"), None);
        assert_eq!(parse_fp_section(t, "canvas_text"), None);
    }
}
