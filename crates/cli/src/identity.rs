//! `untra identity add|list|show|remove`: имя → профиль, каталог сессии, прокси, пояс и язык.
//! Обёртка над `--profile`, `--session`, `--proxy`: запись — один JSON в каталоге настроек
//! (`<настройки>/untra/identities/<имя>.json`), рядом каталог имени `<имя>/` (своя сессия и
//! профиль с поясом и языком). Пароль прокси хранится только ссылкой `${VAR}`.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Ключи, которые вместе с `--identity` дают ошибку использования.
const CONFLICTING: [&str; 5] = ["--profile", "--session", "--proxy", "--proxy-auth-file", "--proxy-bypass"];

pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    let device = matches!(name, "con" | "prn" | "aux" | "nul")
        || (name.len() == 4 && (name.starts_with("com") || name.starts_with("lpt")) && matches!(b[3], b'1'..=b'9'));
    !b.is_empty()
        && !device
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

fn store_dir() -> Result<PathBuf, String> {
    let file = crate::profile_default::default_path()?;
    Ok(file.parent().unwrap_or_else(|| Path::new(".")).join("identities"))
}

fn record_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

fn load(dir: &Path, name: &str) -> Result<Value, String> {
    if !valid_name(name) {
        return Err(format!("identity name \"{}\" is invalid: use [a-z0-9][a-z0-9_-]{{0,63}}", crate::shown(name)));
    }
    let path = record_path(dir, name);
    let text = std::fs::read_to_string(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("identity \"{name}\" does not exist"),
        _ => format!("{}: {e}", path.display()),
    })?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn field<'a>(rec: &'a Value, key: &str) -> Option<&'a str> {
    rec.get(key).and_then(Value::as_str)
}

/// Имя переменной из `${VAR}`.
fn var_ref(s: &str) -> Option<&str> {
    let n = s.strip_prefix("${")?.strip_suffix('}')?;
    let mut c = n.chars();
    let first = c.next()?;
    ((first.is_ascii_alphabetic() || first == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some(n)
}

/// Проверяет URL прокси: разбор тот же, что при запуске (`proxy::parts`); пароля открытым текстом
/// быть не может. Адрес в тексте ошибки не печатается.
fn check_proxy(url: &str) -> Result<(), String> {
    let Some(p) = crate::proxy::parts(url) else {
        return Err("the proxy URL is invalid: http://, https://, socks5:// or socks5h://, a host with a numeric port, no path; the password must not be given in plain text: use a reference, for example http://user:${PROXY_PASSWORD}@host:3128".into());
    };
    if p.userinfo.is_some_and(|(_, pass)| !pass.is_empty() && var_ref(pass).is_none()) {
        return Err("the proxy password must not be given in plain text: use a reference, for example http://user:${PROXY_PASSWORD}@host:3128, and set the variable at launch".into());
    }
    Ok(())
}

/// URL с подставленным паролем из окружения (значение кодируется как в `proxy`).
fn expand_proxy(name: &str, url: &str) -> Result<String, String> {
    let Some(p) = crate::proxy::parts(url) else { return Ok(url.to_string()) };
    let Some((login, pass)) = p.userinfo else { return Ok(url.to_string()) };
    let Some(var) = var_ref(pass) else { return Ok(url.to_string()) };
    let value = std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("identity \"{name}\": environment variable {var} (proxy password) is not set"))?;
    Ok(format!("{}://{login}:{}@{}", p.scheme, crate::proxy::encode(&value), p.rest))
}

/// Адрес прокси записи для показа: запись могли поправить руками.
fn mask_proxy(url: &str) -> String {
    crate::proxy::redact(url)
}

/// Есть ли запись с таким именем. Тогда имя — не секрет, и ошибку [`apply`] с ним можно напечатать.
pub fn exists(name: &str) -> bool {
    store_dir().is_ok_and(|d| load(&d, name).is_ok())
}

/// Общий разбор `--identity <имя>` для fetch, cdp, mcp: подставляет профиль, сессию и прокси
/// записи. `args` — все аргументы подкоманды (для проверки несовместимых флагов).
pub fn apply(
    args: &[String],
    name: Option<String>,
    profile: &mut Option<PathBuf>,
    session: &mut Option<PathBuf>,
    proxy: &mut crate::proxy::ProxyArgs,
) -> Result<(), String> {
    let Some(name) = name else { return Ok(()) };
    if let Some(k) = args.iter().find(|a| CONFLICTING.contains(&a.as_str())) {
        return Err(format!("--identity cannot be combined with {k}: the identity already sets the profile, session and proxy"));
    }
    let rec = load(&store_dir()?, &name)?;
    // Профиль записи (или по умолчанию): `UNTRA_PROFILE` с `--identity` не учитывается.
    *profile = field(&rec, "profile").map(PathBuf::from);
    *session = field(&rec, "session").map(PathBuf::from);
    if let Some(url) = field(&rec, "proxy") {
        proxy.set_identity(expand_proxy(&name, url)?, field(&rec, "proxy_bypass").map(str::to_string));
    }
    Ok(())
}

fn usage_err(msg: &str) -> ExitCode {
    eprintln!("untra identity: {msg}\nsee 'untra identity --help'");
    ExitCode::from(2)
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("untra identity: {msg}");
    ExitCode::from(1)
}

pub fn main(args: &[String]) -> ExitCode {
    let rest = &args[args.len().min(1)..];
    match args.first().map(String::as_str) {
        Some("add") => add(rest),
        Some("list") => list(rest),
        Some("show") if rest.len() == 1 => show(&rest[0]),
        Some("remove") => remove(rest),
        Some("show") => usage_err("show takes one name"),
        Some(other) => usage_err(&format!("unknown subcommand '{}'", crate::shown(other))),
        None => usage_err("a subcommand is required: add, list, show or remove"),
    }
}

/// Каталог только владельцу: на unix 0700; на Windows права наследуются от родительского каталога.
fn mkdir_private(p: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(p)
}

/// Блокировка имени на время `add` и `remove`; ОС снимает её и при гибели процесса.
fn lock_name(dir: &Path, name: &str) -> Result<std::fs::File, String> {
    mkdir_private(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let path = dir.join(format!(".{name}.lock"));
    let f = o.open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!("identity \"{name}\" is being changed by another process")),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}

/// Файл только владельцу: запись во временный файл и перенос на место (под блокировкой имени).
/// `replace` — заменить существующий; иначе существующий не затирается ([`publish`](crate::profile_default::publish)).
fn put_file(path: &Path, text: &str, replace: bool) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!(".tmp{}-{}", std::process::id(), path.file_name().and_then(|n| n.to_str()).unwrap_or("f")));
    let _ = std::fs::remove_file(&tmp);
    let done = crate::profile_default::write_new(&tmp, text).and_then(|()| if replace { std::fs::rename(&tmp, path) } else { crate::profile_default::publish(&tmp, path) });
    let _ = std::fs::remove_file(&tmp);
    done
}

/// Убирает созданное `add`, если он не дошёл до записи; чужое не трогает.
struct Undo(Vec<PathBuf>);

impl Drop for Undo {
    fn drop(&mut self) {
        for p in self.0.iter().rev() {
            let _ = std::fs::remove_file(p).or_else(|_| std::fs::remove_dir(p));
        }
    }
}

fn absolute(p: &str) -> Result<PathBuf, String> {
    std::path::absolute(p).map_err(|e| format!("{p}: {e}"))
}

/// Аргумент для сообщения об ошибке: у `--ключ=значение` только ключ, прочее (значение без ключа) не печатается.
fn shown(arg: &str) -> String {
    match arg.strip_prefix("--") {
        Some(k) => format!("--{}", k.split('=').next().unwrap_or("")),
        None => "(an argument without --)".into(),
    }
}

fn add(args: &[String]) -> ExitCode {
    let Some(name) = args.first().filter(|a| !a.starts_with("--")) else { return usage_err("a name is required") };
    if !valid_name(name) {
        return usage_err(&format!("identity name \"{}\" is invalid: use [a-z0-9][a-z0-9_-]{{0,63}}, not a Windows device name", crate::shown(name)));
    }
    let (mut profile, mut session, mut proxy, mut bypass, mut ua) = (None, None, None, None, None);
    let mut region = crate::region::Region::default();
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        let Some(val) = it.next() else { return usage_err(&format!("{} has no value", shown(flag))) };
        let slot = match flag.as_str() {
            "--profile" => &mut profile,
            "--session" => &mut session,
            "--proxy" => &mut proxy,
            "--proxy-bypass" => &mut bypass,
            "--user-agent" => &mut ua,
            _ => match region.take::<std::convert::Infallible>(flag, &mut || Ok(val.clone())) {
                Ok(true) => continue,
                _ => return usage_err(&format!("unknown parameter {}", shown(flag))),
            },
        };
        *slot = Some(val.clone());
    }
    if bypass.is_some() && proxy.is_none() {
        return usage_err("--proxy-bypass needs --proxy");
    }
    if let Some(u) = &proxy
        && let Err(e) = check_proxy(u)
    {
        return usage_err(&e);
    }
    // Профиль: как есть (проверяется сразу); с поясом, языком, координатами или User-Agent — своя копия, правленная кодом `profile set`.
    let mut profile_path = None;
    let mut base_text = None;
    if let Some(p) = &profile {
        let abs = match absolute(p) {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        let text = match std::fs::read_to_string(&abs) {
            Ok(t) => t,
            Err(e) => return usage_err(&format!("--profile {}: {e}", abs.display())),
        };
        if let Err(e) = untra_profile::load(&text) {
            return usage_err(&format!("--profile {}: {e}", abs.display()));
        }
        base_text = Some(text);
        profile_path = Some(abs);
    }
    let dir = match store_dir() {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    // Имя захватывается раньше любой записи: проигравший ничего чужого не трогает.
    let _lock = match lock_name(&dir, name) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    let rec_path = record_path(&dir, name);
    if rec_path.exists() {
        return fail(format!("identity \"{name}\" already exists"));
    }
    let mut undo = Undo(Vec::new());
    let own = dir.join(name);
    if !own.exists() {
        if let Err(e) = mkdir_private(&own) {
            return fail(format!("{}: {e}", own.display()));
        }
        undo.0.push(own.clone());
    }
    let derived = region.any() || ua.is_some();
    if derived {
        let text = match base_text {
            Some(t) => t,
            None => match crate::profile_default::resolve(None).and_then(|b| std::fs::read_to_string(&b).map_err(|e| format!("{}: {e}", b.display()))) {
                Ok(t) => t,
                Err(e) => return fail(e),
            },
        };
        let text = match region.apply(text) {
            Ok(t) => t,
            Err(e) => return usage_err(&e),
        };
        let text = match ua.as_ref().map(|ua| untra_profile::user_agent::edit(&text, &[], ua)) {
            None => text,
            Some(Ok((t, note))) => {
                if let Some(note) = note {
                    eprintln!("untra identity: --user-agent: {note}");
                }
                t
            }
            Some(Err(e)) => return usage_err(&format!("--user-agent: {e}")),
        };
        let out = own.join("profile.json");
        undo.0.push(out.clone());
        if let Err(e) = put_file(&out, &text, true) {
            return fail(format!("{}: {e}", out.display()));
        }
        profile_path = Some(out);
    }
    let owned_session = session.is_none();
    let session_dir = match &session {
        Some(s) => match absolute(s) {
            Ok(p) => p,
            Err(e) => return fail(e),
        },
        None => own.join("session"),
    };
    // Старые cookies связали бы новую личность с прежней: каталог берётся только явным `--session`.
    if owned_session && has_entries(&session_dir) {
        let d = session_dir.display();
        return fail(format!("{d} still holds the session of a removed identity: delete it to start clean, or pass --session {d} to keep using it"));
    }
    if owned_session && !session_dir.exists() {
        if let Err(e) = mkdir_private(&session_dir) {
            return fail(format!("{}: {e}", session_dir.display()));
        }
        undo.0.push(session_dir.clone());
    }
    let rec = json!({
        "name": name,
        "profile": profile_path.as_ref().map(|p| p.display().to_string()),
        "profile_owned": derived,
        "session": session_dir.display().to_string(),
        "session_owned": owned_session,
        "proxy": proxy,
        "proxy_bypass": bypass,
        "timezone": region.timezone,
        "lang": region.lang,
        "geo": region.geo,
    });
    let text = serde_json::to_string_pretty(&rec).unwrap_or_default() + "\n";
    match put_file(&rec_path, &text, false) {
        Ok(()) => {
            undo.0.clear();
            println!("identity \"{name}\" added");
            ExitCode::SUCCESS
        }
        Err(e) => fail(format!("{}: {e}", rec_path.display())),
    }
}

/// Каталог есть и не пуст (или его нельзя прочесть).
fn has_entries(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut d) => d.next().is_some(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|f| f.strip_suffix(".json").map(str::to_string))
        .filter(|n| valid_name(n))
        .collect();
    v.sort();
    v
}

fn list(args: &[String]) -> ExitCode {
    let json_out = match args {
        [] => false,
        [f] if f == "--json" => true,
        _ => return usage_err("list takes only --json"),
    };
    let dir = match store_dir() {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let mut recs = Vec::new();
    for n in names(&dir) {
        match load(&dir, &n) {
            Ok(mut r) => {
                if let Some(p) = field(&r, "proxy").map(mask_proxy) {
                    r["proxy"] = Value::String(p);
                }
                recs.push(r);
            }
            Err(e) => eprintln!("untra identity: {e}"),
        }
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&recs).unwrap_or_default());
        return ExitCode::SUCCESS;
    }
    println!("{:<20} {:<12} {:<28} {:<10} PROXY", "NAME", "TIMEZONE", "LANG", "PROFILE");
    for r in &recs {
        let g = |k| field(r, k).unwrap_or("-");
        let prof = if field(r, "profile").is_some() { "custom" } else { "default" };
        println!("{:<20} {:<12} {:<28} {:<10} {}", g("name"), g("timezone"), g("lang"), prof, g("proxy"));
    }
    ExitCode::SUCCESS
}

fn show(name: &str) -> ExitCode {
    let dir = match store_dir() {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let r = match load(&dir, name) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let g = |k| field(&r, k);
    println!("name      {name}");
    println!("profile   {}", g("profile").unwrap_or("(default profile)"));
    println!("session   {}", g("session").unwrap_or("-"));
    println!("proxy     {}", g("proxy").map(mask_proxy).as_deref().unwrap_or("-"));
    if let Some(b) = g("proxy_bypass") {
        println!("bypass    {b}");
    }
    if let Some(t) = g("timezone") {
        println!("timezone  {t}");
    }
    if let Some(l) = g("lang") {
        println!("lang      {l}");
    }
    if let Some(g) = g("geo") {
        println!("geo       {g}");
    }
    ExitCode::SUCCESS
}

/// Замок сессии (`cookies.lock`, как у клиента сети): пока им владеет живой процесс, сессию удалять нельзя.
/// `None` — каталога сессии нет.
fn lock_session(session: &Path) -> Result<Option<std::fs::File>, String> {
    if !session.is_dir() {
        return Ok(None);
    }
    let path = session.join("cookies.lock");
    let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!("the session {} is in use by a running process: stop it first; nothing was removed", session.display())),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}

/// Удаляет каталог сессии под замком: всё, кроме `cookies.lock`, пока замок держится (на Windows открытый
/// файл не даёт удалить каталог), затем замок снимается и уходит остаток.
fn delete_session(session: &Path, lock: Option<std::fs::File>) -> std::io::Result<()> {
    if let Some(l) = lock {
        for e in std::fs::read_dir(session)? {
            let e = e?;
            if e.file_name() == "cookies.lock" {
                continue;
            }
            let p = e.path();
            if e.file_type()?.is_dir() { std::fs::remove_dir_all(&p)? } else { std::fs::remove_file(&p)? }
        }
        drop(l);
    }
    std::fs::remove_dir_all(session)
}

fn remove(args: &[String]) -> ExitCode {
    let (name, del) = match args {
        [n] => (n, false),
        [n, f] if f == "--delete-session" => (n, true),
        _ => return usage_err("remove takes <name> [--delete-session]"),
    };
    let dir = match store_dir() {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    if !valid_name(name) || !record_path(&dir, name).exists() {
        return fail(format!("identity \"{name}\" does not exist"));
    }
    let _lock = match lock_name(&dir, name) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    // Повреждённая запись (не читается или не JSON) удаляется тоже: что в ней было, неизвестно, поэтому
    // чужое по ней не трогается, а пустой каталог имени убирается.
    let (r, damaged) = match load(&dir, name) {
        Ok(r) => (r, false),
        Err(_) => (Value::Null, true),
    };
    if damaged {
        eprintln!("untra identity: the record of \"{name}\" is damaged: it is removed, the files of the identity are left alone");
    }
    let own = dir.join(name.as_str());
    let is_link = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    let gone = |r: std::io::Result<()>| r.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
    let session = own.join("session");
    let ours = r.get("session_owned").and_then(Value::as_bool) == Some(true) && field(&r, "session").map(Path::new) == Some(session.as_path());
    // Замок сессии берётся до любого удаления: занят — ни запись, ни сессия, ни профиль не тронуты.
    let mut session_lock = None;
    if del && ours && !is_link(&own) && !is_link(&session) {
        match lock_session(&session) {
            Ok(l) => session_lock = l,
            Err(e) => return fail(e),
        }
    }
    // Запись удаляется последней: после сбоя `remove` можно повторить.
    if is_link(&own) {
        eprintln!("untra identity: {} is a symbolic link, its contents are left alone", own.display());
    } else {
        if r.get("profile_owned").and_then(Value::as_bool) == Some(true)
            && let Err(e) = gone(std::fs::remove_file(own.join("profile.json")))
        {
            return fail(format!("{}: {e}", own.join("profile.json").display()));
        }
        if del && ours {
            if is_link(&session) {
                eprintln!("untra identity: {} is a symbolic link, it is kept", session.display());
            } else if let Err(e) = gone(delete_session(&session, session_lock.take())) {
                return fail(format!("{}: {e}", session.display()));
            }
        } else if del && damaged {
            eprintln!("untra identity: the session path cannot be read from the damaged record: the session is kept, not guessed");
        } else if del {
            eprintln!("untra identity: the session directory was not created by the identity and is kept");
        } else if ours && has_entries(&session) {
            eprintln!("untra identity: the session is kept in {}", session.display());
        }
        let _ = std::fs::remove_dir(&own);
    }
    if let Err(e) = gone(std::fs::remove_file(record_path(&dir, name))) {
        return fail(format!("{name}: {e}"));
    }
    println!("identity \"{name}\" removed");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["a", "0", "work-1", "a_b", "com", "com0", "console", "lpt10"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "-a", "_a", "A", "a/b", "..", "a.b", "con", "nul", "com1", "lpt9", &"a".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn proxy_password_only_by_reference() {
        assert!(check_proxy("http://u:${PW}@h:1").is_ok());
        assert!(check_proxy("http://u@h:1").is_ok());
        assert!(check_proxy("http://h:1").is_ok());
        assert!(check_proxy("http://u:secret@h:1").is_err());
        assert!(check_proxy("http://u:${a b}@h:1").is_err());
        for bad in ["http://h:3128:bob:secret", "http://bob:secret%40h:3128", "http://h:1/bob:secret", "socks5://h:3128:bob:secret", "socks5://bob:secret%40h:3128", "socks5://h:1/bob:secret"] {
            let e = check_proxy(bad).unwrap_err();
            assert!(!e.contains("secret") && !e.contains("bob"), "{bad}: {e}");
        }
        assert!(check_proxy("http://u:${PW}@h:1/").is_ok());
        assert!(check_proxy("socks5://[::1]:1080").is_ok());
    }

    #[test]
    fn masking() {
        assert_eq!(mask_proxy("http://u:${PW}@h:1"), "http://***@h:1");
        assert_eq!(mask_proxy("http://h:1"), "http://h:1");
        assert_eq!(mask_proxy("http://h:3128:bob:secret"), "<invalid proxy URL>");
    }
}
