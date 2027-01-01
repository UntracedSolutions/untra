//! `untra profile check|lint|show|expand|get|set|new|fields`: тонкая обёртка над `untra-profile` для пользователя.
//! Ничего не генерирует: «уникальность» — своя настоящая конфигурация, заданная через `set`.

use std::process::ExitCode;
use untra_profile::r#gen::{self as pgen, GpuChoice, Opts};
use untra_profile::short::ShortFile;
use untra_profile::types::MachineClass;
use untra_profile::{Profile, Report, check_format, derive, edit, fields, lint, rules, user_agent};

fn read(file: &str) -> Result<String, ExitCode> {
    std::fs::read_to_string(file).map_err(|e| {
        eprintln!("untra: {file}: {e}");
        ExitCode::from(2)
    })
}

pub fn main(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("new") {
        return new(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("fields") {
        return list_fields(&args[1..]);
    }
    let (Some(cmd), Some(file)) = (args.first(), args.get(1)) else {
        return usage_err("profile: a subcommand and a file are required: check, lint, show, expand, get, set; or new, fields");
    };
    let rest = &args[2..];
    match cmd.as_str() {
        "check" => check(file, rest),
        "lint" if rest.is_empty() => advice(file),
        "get" if rest.len() == 1 => get(file, &rest[0]),
        "show" if rest.is_empty() => show(file),
        "expand" => expand(file, rest),
        "set" if !rest.is_empty() => set(file, rest),
        _ => usage_err("profile: unknown subcommand or wrong arguments"),
    }
}

/// Таблица всех полей профиля: Markdown или JSON.
fn list_fields(args: &[String]) -> ExitCode {
    let text = match args {
        [] => fields::table(),
        [flag] if flag == "--json" => fields::fields().and_then(|f| serde_json::to_string_pretty(&f).map(|s| s + "\n").map_err(|e| e.to_string())),
        _ => return usage_err("fields: only --json is accepted"),
    };
    match text {
        Ok(t) => emit(None, &t),
        Err(e) => {
            eprintln!("untra: {e}");
            ExitCode::from(1)
        }
    }
}

fn check(file: &str, flags: &[String]) -> ExitCode {
    if let Some(bad) = flags.iter().find(|f| !matches!(f.as_str(), "--host" | "--allow-arch-mismatch")) {
        return usage_err(&format!("unknown parameter {}", crate::shown(bad)));
    }
    let text = match read(file) {
        Ok(t) => t,
        Err(c) => return c,
    };
    let r = if flags.iter().any(|a| a == "--host") {
        if rules::host_arch().is_none() {
            eprintln!("untra: the machine architecture is not supported by profiles");
            return ExitCode::from(2);
        }
        crate::profile_load::validate_on_host(&text, flags.iter().any(|a| a == "--allow-arch-mismatch"))
    } else {
        check_format(&text, None)
    };
    // Не ошибки: чего не знает каталог и чего нет на машине.
    for note in r.profile.iter().flat_map(|p| [rules::gpu_unverified(p), untra_gfx::missing_families(&p.fonts.families)]).flatten() {
        eprintln!("untra: warning: {file}: {note}");
    }
    let Some(p) = valid(file, r) else { return ExitCode::from(1) };
    println!("{file}: the format is valid (sha256 {})", p.hash());
    ExitCode::SUCCESS
}

/// Профиль без ошибок формата; иначе печатает их.
fn valid(file: &str, r: Report) -> Option<Profile> {
    if !r.violations.is_empty() {
        println!("{file}: format errors {}", r.violations.len());
    }
    for v in &r.violations {
        println!("  [{}] {}", v.rule, v.message);
    }
    r.profile.filter(|_| r.violations.is_empty())
}

/// Советы: чего у настоящего Chrome не бывает. Код 0 — и с советами; 1 — это не профиль.
fn advice(file: &str) -> ExitCode {
    let text = match read(file) {
        Ok(t) => t,
        Err(c) => return c,
    };
    let Some(p) = valid(file, check_format(&text, None)) else { return ExitCode::from(1) };
    let notes = lint(&p);
    println!("{file}: notes {}", notes.len());
    for v in &notes {
        // Пробел, записанный в `<имя>.gaps.txt` рядом с эталоном.
        let known = if is_known_gap(file, &v.rule) { "known reference gap " } else { "" };
        println!("  {known}[{}] {}", v.rule, v.message);
    }
    ExitCode::SUCCESS
}

/// Значение поля: строка без кавычек, остальное — JSON в одну строку.
fn get(file: &str, key: &str) -> ExitCode {
    let text = match read(file) {
        Ok(t) => t,
        Err(c) => return c,
    };
    match edit::get(&text, key) {
        Ok(Some(serde_json::Value::String(s))) => println!("{s}"),
        Ok(Some(v)) => println!("{v}"),
        Ok(None) => {
            eprintln!("untra: {file}: `{}` is not set", crate::shown(key));
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("untra: {file}: {e}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

/// Правило `screen-refresh-rate` записано пробелом эталона: в `<файл без .json>.gaps.txt` есть
/// строка с полем `screen.refresh_rate`.
fn is_known_gap(file: &str, rule: &str) -> bool {
    let (field, Some(base)) = (match rule {
        rules::RULE_REFRESH_RATE => "screen.refresh_rate",
        _ => return false,
    }, file.strip_suffix(".json")) else {
        return false;
    };
    std::fs::read_to_string(format!("{base}.gaps.txt"))
        .is_ok_and(|t| t.lines().any(|l| l.split_whitespace().next() == Some(field)))
}

fn show(file: &str) -> ExitCode {
    let text = match read(file) {
        Ok(t) => t,
        Err(c) => return c,
    };
    let r = check_format(&text, None);
    let Some(p) = r.profile else {
        for v in &r.violations {
            eprintln!("untra: {file}: [{}] {}", v.rule, v.message);
        }
        return ExitCode::from(1);
    };
    let (s, w) = (&p.screen, &p.screen.window);
    println!("profile   {}  (Chrome {})", p.meta.id, p.meta.chrome_version);
    println!("sha256    {}", p.hash());
    println!("format    {}", if r.violations.is_empty() { "valid".to_string() } else { format!("NOT valid, errors {}", r.violations.len()) });
    println!("UA        {}", p.net.user_agent);
    println!("platform  {} ({:?} {:?} {})", derive::platform(&p), p.meta.os.family, p.meta.os.arch, p.meta.os.version);
    println!("languages {}  (Accept-Language: {})", p.locale.languages.join(", "), p.net.accept_language);
    println!("timezone  {}", p.locale.timezone);
    println!("screen    {}x{} (available {}x{}), scale {}, depth {}", s.width, s.height, s.avail_width, s.avail_height, s.device_pixel_ratio, s.color_depth);
    println!("window    outer {}x{}, inner {}x{}, position {},{}", w.outer_width, w.outer_height, w.inner_width, w.inner_height, w.screen_x, w.screen_y);
    match p.meta.machine.as_ref().and_then(|m| m.cpu_name.as_deref()) {
        Some(cpu) => println!("cores     {} ({cpu}: a note, sites do not see it)", p.navigator.hardware_concurrency),
        None => println!("cores     {}", p.navigator.hardware_concurrency),
    }
    println!("memory    {} GB", p.navigator.device_memory);
    // Версии — как их отдаёт странице `getParameter(VERSION)`, а не копия `gpu.version`.
    let versions: Vec<&str> = [&p.gpu.webgl, &p.gpu.webgl2].into_iter().flatten().filter_map(|c| c.params.get("VERSION")?.as_str()).collect();
    match (&p.gpu.unmasked_vendor, &p.gpu.unmasked_renderer) {
        (Some(v), Some(r)) if !versions.is_empty() => {
            println!("gpu       {} / {}", printable(v), printable(r));
            println!("WebGL     {}", versions.join("; "));
        }
        _ => {
            println!("gpu       none: WebGL is unavailable, getContext('webgl'/'webgl2') returns null");
            println!("WebGL     unavailable");
        }
    }
    for line in untra_profile::gpu_custom::describe(&p) {
        println!("card      {line}");
    }
    println!("fonts     {}", p.fonts.families.len());
    println!("network   {} {}", p.net.tls_profile, p.net.http2_profile);
    println!("link      {:?}, rtt {} ms, downlink {} kbit/s", p.connection.effective_type, p.connection.rtt_raw_ms, p.connection.downlink_raw_kbps);
    if !r.violations.is_empty() {
        for v in &r.violations {
            println!("  [{}] {}", v.rule, v.message);
        }
    }
    ExitCode::SUCCESS
}

/// Полный вид профиля: все значения, которые видит сайт (короткий файл — развёрнутый, ADR 138).
fn expand(file: &str, args: &[String]) -> ExitCode {
    let out = match args {
        [] => None,
        [flag, path] if flag == "-o" => Some(path.as_str()),
        _ => return usage_err("expand: only -o FILE is accepted"),
    };
    let text = match read(file) {
        Ok(t) => t,
        Err(c) => return c,
    };
    match untra_profile::load(&text).and_then(|p| pgen::to_text(&p)) {
        Ok(t) => emit(out, &t),
        Err(e) => {
            eprintln!("untra: {file}: {e}");
            ExitCode::from(1)
        }
    }
}

fn set(file: &str, args: &[String]) -> ExitCode {
    let mut pairs = Vec::new();
    for a in args {
        let Some((k, v)) = a.split_once('=') else {
            return usage_err(&format!("\"{}\": key=value expected", crate::shown(a)));
        };
        pairs.push((k.to_string(), v.to_string()));
    }
    if let Err(c) = read(file) {
        return c;
    }
    match crate::profile_default::update(std::path::Path::new(file), |text| edited(text, &pairs)) {
        Ok(Ok(())) => {
            println!("{file}: fields changed {}", pairs.len());
            ExitCode::SUCCESS
        }
        Ok(Err(code)) => code,
        Err(e) => {
            eprintln!("untra: {file}: {e}");
            ExitCode::from(1)
        }
    }
}

fn write_out(file: &str, text: &str) -> Result<(), ExitCode> {
    std::fs::write(file, text).map_err(|e| {
        eprintln!("untra: {file}: {e}");
        ExitCode::from(1)
    })
}

/// Текст профиля с правками `set`: сперва карта — `gpu=<id>` или `gpu.custom={…}` (`edit::change_gpu*`), затем остальные пары — правка поля сильнее
/// карты — и `ua=<строка>` (`user_agent::edit`); вид файла (короткий или полный) сохраняется.
fn edited(text: &str, pairs: &[(String, String)]) -> Result<String, ExitCode> {
    let (gpu, rest): (Vec<_>, Vec<_>) = pairs.iter().cloned().partition(|(k, _)| k == "gpu" || k == "gpu.custom");
    let (ua, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|(k, _)| k == "ua");
    if gpu.iter().any(|(k, _)| *k != gpu[0].0) {
        return Err(usage_err("set: gpu and gpu.custom both replace the card, give one of them"));
    }
    let mut text = text.to_string();
    let mut notes: Vec<String> = Vec::new();
    if let Some((key, value)) = gpu.last() {
        let new = match key.as_str() {
            "gpu" => edit::change_gpu(&text, value).map_err(|e| format!("gpu={}: {e}", crate::shown(value))),
            _ => edit::change_gpu_custom(&text, value),
        };
        let new = new.map_err(|e| {
            eprintln!("untra: file not changed\n{e}");
            ExitCode::from(1)
        })?;
        text = new.text;
        notes = new.notes;
        notes.extend(new.dropped.iter().map(|(k, v)| format!("the edit gave way to the card, its value was {}", quoted(&format!("{k}={v}")))));
    }
    if !rest.is_empty() || !ua.is_empty() {
        let done = match ua.last() {
            Some((_, ua)) => user_agent::edit(&text, &rest, ua),
            None => edit::apply(&text, &rest).map(|t| (t, None)),
        };
        let (new, note) = done.map_err(|e| match e {
            edit::EditError::Key(_) => {
                eprintln!("untra: {e}");
                ExitCode::from(2)
            }
            edit::EditError::Rules(_) => {
                eprintln!("untra: file not changed\n{e}");
                ExitCode::from(1)
            }
        })?;
        if let Some(note) = note {
            eprintln!("untra: ua: {note}");
        }
        text = new;
    }
    for (key, _) in &rest {
        if let Some(to) = edit::alias(key).filter(|to| to.starts_with("gpu.")) {
            notes.push(format!("{key} is written to {to}: one value for both WebGL contexts"));
        }
    }
    for n in notes {
        eprintln!("untra: gpu: {n}");
    }
    let rows = fields::fields().unwrap_or_default();
    for (key, _) in &rest {
        if let Some(why) = fields::unread(&rows, edit::alias(key).unwrap_or(key)) {
            eprintln!("untra: warning: {key} is saved, but pages do not get it: {why}");
        }
    }
    Ok(text)
}

/// Управляющие символы — `\uXXXX`: строку профиля терминал не исполняет.
fn printable(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { format!("\\u{:04x}", c as u32) } else { c.to_string() }).collect()
}

/// Аргумент для оболочки: в одинарных кавычках. Управляющих символов C0 в JSON нет, остальные — `\u`.
fn quoted(arg: &str) -> String {
    format!("'{}'", printable(arg).replace('\'', r"'\''"))
}

fn usage_err(msg: &str) -> ExitCode {
    eprintln!("untra: {msg}\nsee 'untra profile --help'");
    ExitCode::from(2)
}

/// Зерно от ОС (`RandomState` берёт его у системы); печатается в stderr, чтобы профиль воспроизводился.
pub(crate) fn os_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

fn new(args: &[String]) -> ExitCode {
    let mut o = Opts { seed: 0, gpu: GpuChoice::Any, lang: None, tz: None, screen: None, class: None };
    let (mut seed, mut out) = (None, None);
    let mut region = crate::region::Region::default();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let Some(val) = it.next() else {
            return usage_err(&format!("{} has no value", crate::shown(flag)));
        };
        match flag.as_str() {
            "--seed" => match val.parse::<u64>() {
                Ok(n) => seed = Some(n),
                Err(_) => return usage_err(&format!("--seed: \"{}\" is not a number", crate::shown(val))),
            },
            "--gpu" => {
                o.gpu = match val.as_str() {
                    "nvidia" => GpuChoice::Nvidia,
                    "amd" => GpuChoice::Amd,
                    "intel" => GpuChoice::Intel,
                    "any" => GpuChoice::Any,
                    _ => return usage_err(&format!("--gpu: \"{}\", valid values are nvidia, amd, intel, any", crate::shown(val))),
                }
            }
            "--lang" => {
                let l: Vec<String> = val.split(',').map(str::to_string).collect();
                if l.iter().any(String::is_empty) {
                    return usage_err("--lang: empty language in the list");
                }
                o.lang = Some(l);
            }
            "--timezone" | "--tz" => o.tz = Some(val.clone()),
            "--geo" => region.geo = Some(val.clone()),
            "--screen" => {
                let wh = val.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
                match wh {
                    Some(wh) => o.screen = Some(wh),
                    None => return usage_err(&format!("--screen: \"{}\", expected WxH, for example 2560x1440", crate::shown(val))),
                }
            }
            "--class" => {
                o.class = Some(match val.as_str() {
                    "desktop" => MachineClass::Desktop,
                    "laptop" => MachineClass::Laptop,
                    _ => return usage_err(&format!("--class: \"{}\", valid values are desktop, laptop", crate::shown(val))),
                })
            }
            "-o" => out = Some(val.clone()),
            _ => return usage_err(&format!("unknown parameter {}", crate::shown(flag))),
        }
    }
    let values = crate::region::Region { timezone: o.tz.clone(), lang: o.lang.as_ref().map(|l| l.join(",")), geo: region.geo.clone() };
    if let Err(e) = values.check() {
        return usage_err(&e);
    }
    o.seed = seed.unwrap_or_else(os_seed);
    if seed.is_none() {
        eprintln!("untra: seed {} (to repeat: --seed {})", o.seed, o.seed);
    }
    let text = match pgen::generate(&o).and_then(|p| ShortFile::of(&p)?.to_text()).and_then(|t| region.apply(t)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("untra: {e}");
            return ExitCode::from(2);
        }
    };
    emit(out.as_deref(), &text)
}

/// Текст профиля — в файл или в stdout.
fn emit(out: Option<&str>, text: &str) -> ExitCode {
    match out {
        Some(f) => match write_out(f, text) {
            Ok(()) => ExitCode::SUCCESS,
            Err(c) => c,
        },
        None => {
            use std::io::Write;
            match std::io::stdout().write_all(text.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("untra: stdout: {e}");
                    ExitCode::from(1)
                }
            }
        }
    }
}
