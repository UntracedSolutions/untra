//! Загрузка профиля для рабочего пути: схема, формат (`untra_profile::check_format`) и архитектура хоста
//! (ADR 005 п. 5), а не только `untra_profile::load`. Ошибка запуска — только профиль, с которым движок не
//! работает; о сочетаниях, которых у настоящего Chrome не бывает, говорит `untra profile lint`. Чужую архитектуру (в том числе в сборке с
//! `UNTRA_GATE_PLATFORM`, ADR 044) разрешает явная переменная `UNTRA_ALLOW_ARCH_MISMATCH=1`;
//! профиль x86-64 на хосте aarch64 — и без неё, если процесс даёт страницам NaN x86 (ADR 146).
//! Ошибка содержит все нарушения.

use untra_page::FpuMode;
use untra_profile::rules::HostNan;
use untra_profile::types::Arch;
use untra_profile::{Profile, Report, Violation, check_format, rules};

/// Профиль запуска: файл и ключи запуска поверх него (пояс, языки, координаты, User-Agent, приватность); файл не меняется.
#[derive(Default)]
pub struct Source {
    pub path: std::path::PathBuf,
    pub region: crate::region::Region,
    pub user_agent: Option<String>,
    /// Поля профиля и значения, как у `untra profile set`.
    pub sets: Vec<(String, String)>,
}

impl Source {
    /// Профиль процесса ([`load_for_process`]) и его текст с правкой: он нужен процессу движка.
    pub fn load(&self) -> Result<(Profile, String), String> {
        let name = self.path.display().to_string();
        let mut text = std::fs::read_to_string(&self.path).map_err(|e| format!("{name}: {e}"))?;
        text = self.region.apply(text)?;
        if !self.sets.is_empty() {
            text = untra_profile::edit::apply(&text, &self.sets).map_err(|e| format!("{name}: {e}"))?;
        }
        if let Some(ua) = &self.user_agent {
            let (edited, note) = untra_profile::user_agent::edit(&text, &[], ua).map_err(|e| format!("{name}: --user-agent: {e}"))?;
            if let Some(note) = note {
                eprintln!("untra: warning: --user-agent: {note}");
            }
            text = edited;
        }
        Ok((load_for_process(&text, &name)?, text))
    }
}

/// Поле профиля, которое включает ключ `--dnt` или `--gpc`.
pub fn privacy(flag: &str) -> (String, String) {
    let (field, value) = if flag == "--gpc" { ("navigator.global_privacy_control", "true") } else { ("navigator.do_not_track", "1") };
    (field.to_string(), value.to_string())
}

/// Профиль процесса (все входы: `run`, `fetch`, `mcp`, `cdp`, движок): [`load_checked`] и архитектура
/// растра Skia по профилю (ADR 145) — до первой отрисовки. Второй профиль другой архитектуры в том же
/// процессе — ошибка запуска, не тихая подмена.
pub fn load_for_process(text: &str, name: &str) -> Result<Profile, String> {
    let p = load_checked(text, name)?;
    untra_page::set_raster_arch(p.meta.os.arch).map_err(|e| format!("{name}: {e}"))?;
    let mode = untra_page::set_fpu_arch(p.meta.os.arch).map_err(|e| format!("{name}: {e}"))?;
    if let Some(why) = fpu_leak(mode) {
        // Профиль x86-64 на aarch64 без NaN x86 (разрешён переменной) — утечка архитектуры не молча; одна строка на процесс.
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| eprintln!("untra: warning: {name}: x86-64 profile on an aarch64 host: {why}, NaN bits are those of ARM (ADR 143)"));
    }
    Ok(p)
}

/// Причина, по которой профиль x86-64 на aarch64 идёт без NaN x86; `None` — утечки нет.
fn fpu_leak(mode: FpuMode) -> Option<&'static str> {
    match mode {
        FpuMode::Native | FpuMode::X86Nan => None,
        FpuMode::NoAfp => Some("the CPU has no FEAT_AFP"),
        FpuMode::V8Unpatched => Some("V8 is built without packaging/v8/arm64-ah-safe-fp.patch"),
    }
}

/// Факт для правила 5 по режиму FPU процесса.
fn host_nan(mode: FpuMode) -> HostNan<'static> {
    match fpu_leak(mode) {
        Some(why) => HostNan::X86Unavailable(why),
        None if mode == FpuMode::X86Nan => HostNan::X86,
        None => HostNan::Native,
    }
}

/// Схема, формат и архитектура этой машины. Профиль x86-64 на aarch64 задаёт режим FPU процесса
/// (`set_fpu_arch`, до запуска V8): правило судит по режиму, который процесс получил, а не по догадке.
pub(crate) fn validate_on_host(text: &str, allow_arch_mismatch: bool) -> Report {
    match rules::host_arch() {
        Some(host) => validate_on(text, host, allow_arch_mismatch, || untra_page::set_fpu_arch(Arch::X86_64)),
        None => check_format(text, None),
    }
}

/// [`validate_on_host`] для машины `host`; `x86_mode` зовётся, только когда от режима зависит ответ, —
/// для профиля x86-64 на aarch64.
fn validate_on(text: &str, host: Arch, allow_arch_mismatch: bool, x86_mode: impl FnOnce() -> Result<FpuMode, String>) -> Report {
    let mut report = check_format(text, None);
    if let Some(p) = &report.profile {
        let checked = if p.meta.os.arch == Arch::X86_64 && host == Arch::Aarch64 {
            x86_mode().and_then(|mode| rules::check_host_nan(p, host, allow_arch_mismatch, host_nan(mode)))
        } else {
            rules::check_host_arch(p, host, allow_arch_mismatch)
        };
        if let Err(m) = checked {
            report.violations.push(Violation { rule: rules::RULE_ARCH_HOST.to_owned(), message: m });
        }
    }
    report
}

/// Профиль из текста файла `name`; ошибка — все нарушения, по одному в строке.
pub fn load_checked(text: &str, name: &str) -> Result<Profile, String> {
    let allow = std::env::var_os("UNTRA_ALLOW_ARCH_MISMATCH").is_some_and(|v| v == "1");
    accept(validate_on_host(text, allow), name)
}

/// Итог проверки — профиль или ошибка запуска.
fn accept(report: Report, name: &str) -> Result<Profile, String> {
    match report.profile {
        Some(p) if report.violations.is_empty() => {
            // Нет частоты кадров — не отказ запуска, а одно предупреждение (значение не подставляется).
            if let Err(m) = rules::screen_refresh_rate(&p) {
                eprintln!("untra: warning: {name}: {m}");
            }
            Ok(p)
        }
        _ => {
            let lines: Vec<String> = report.violations.iter().map(|v| format!("{name}: [{}] {}", v.rule, v.message)).collect();
            Err(lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS_X64: &str = include_str!("../../profile/examples/windows-x64-chrome157.json");
    const WINDOWS_X64_REF: &str = include_str!("../../profile/examples/windows-x64-cft157-ref.json");
    const LINUX_X64: &str = include_str!("../../profile/examples/linux-x64-cft157-ref.json");

    /// Профиль aarch64 (родной путь NEON): эталон Linux x64 с другой архитектурой и производной от неё
    /// подсказкой `Sec-CH-UA-Arch` (`untra_profile::derive::client_hint_architecture`).
    fn linux_aarch64() -> String {
        let mut p: serde_json::Value = serde_json::from_str(LINUX_X64).unwrap();
        p["meta"]["os"]["arch"] = "aarch64".into();
        p["net"]["client_hints"]["architecture"] = "arm".into();
        p.to_string()
    }

    /// Профиль x86-64 на aarch64 без переменной — только в режиме `X86Nan`; отказ называет причину,
    /// переменная его снимает.
    #[test]
    fn x86_profile_on_aarch64_follows_the_fpu_mode() {
        let load = |allow, mode: Result<FpuMode, String>| accept(validate_on(WINDOWS_X64, Arch::Aarch64, allow, || mode), "p.json");
        assert!(load(false, Ok(FpuMode::X86Nan)).is_ok());
        for (mode, why) in [
            (FpuMode::NoAfp, "the CPU has no FEAT_AFP"),
            (FpuMode::V8Unpatched, "V8 is built without packaging/v8/arm64-ah-safe-fp.patch"),
            (FpuMode::Native, "changes NaN bits)"),
        ] {
            let e = load(false, Ok(mode)).expect_err("режима NaN x86 нет");
            assert!(e.starts_with("p.json: [arch-host] ") && e.contains(why) && e.lines().count() == 1, "{mode:?}: {e}");
            assert!(load(true, Ok(mode)).is_ok(), "{mode:?}: переменная снимает отказ");
        }
        // Режим процесса уже задан профилем другой архитектуры: отказ и с переменной.
        for allow in [false, true] {
            assert!(load(allow, Err("taken".to_owned())).expect_err("режим занят").contains("taken"));
        }
    }

    /// Остальные пары архитектур режима FPU не спрашивают; чужую снимает только переменная.
    #[test]
    fn other_arch_pairs_do_not_ask_for_the_fpu_mode() {
        let load = |text, host, allow| accept(validate_on(text, host, allow, || panic!("режим не нужен")), "p.json");
        assert!(load(WINDOWS_X64, Arch::X86_64, false).is_ok());
        let arm = linux_aarch64();
        assert!(load(&arm, Arch::Aarch64, false).is_ok());
        let e = load(&arm, Arch::X86_64, false).expect_err("профиль aarch64 на x86-64");
        assert!(e.contains("[arch-host]"), "{e}");
        assert!(load(&arm, Arch::X86_64, true).is_ok());
    }

    #[test]
    fn schema_violation_is_a_startup_error() {
        let e = load_checked("{\"schema\": 3}", "p.json").expect_err("ошибка");
        assert!(e.contains("p.json: ["), "{e}");
        assert!(load_checked("не json", "p.json").is_err());
    }

    #[test]
    fn error_lists_every_violation() {
        let text = "{\"schema\": 3}";
        let n = check_format(text, None).violations.len();
        let e = load_checked(text, "p.json").expect_err("ошибка");
        assert_eq!(e.lines().count(), n, "{e}");
    }

    #[test]
    fn missing_refresh_rate_is_a_warning_not_a_refusal() {
        let mut p: serde_json::Value = serde_json::from_str(WINDOWS_X64_REF).unwrap();
        p["screen"]["refresh_rate"] = serde_json::Value::Null;
        let text = p.to_string();
        assert!(untra_profile::lint(&untra_profile::load(&text).unwrap()).iter().any(|v| v.rule == rules::RULE_REFRESH_RATE));
        // Машина и режим FPU заданы явно: режим настоящего процесса ставится только до запуска V8, а его
        // в общем процессе тестов могли уже запустить соседи.
        let load = |host, mode| accept(validate_on(&text, host, false, || Ok(mode)), "p.json");
        assert!(load(Arch::X86_64, FpuMode::Native).is_ok());
        assert!(load(Arch::Aarch64, FpuMode::X86Nan).is_ok());
        // чужая архитектура — единственная причина отказа, частота кадров среди причин не названа
        let e = load(Arch::Aarch64, FpuMode::NoAfp).expect_err("чужая архитектура");
        assert!(e.contains("arch-host") && !e.contains("screen-refresh-rate"), "{e}");
    }
}
