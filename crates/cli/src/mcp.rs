//! `untra mcp`: MCP-сервер по stdio; `--print-config` — только блок настройки клиента.

use std::{path::{Path, PathBuf}, process::ExitCode, sync::Arc, time::Duration};

use untra_mcp::Config;
use untra_net::ResolveOverride;
use untra_web::StorageBackend;

#[cfg(unix)]
use crate::broker::EngineProc;
use crate::fetch::Usage;
use crate::fullpage::FullPage;
use crate::netloader::NetLoader;

const FLAGS: &[&str] = &[
    "--profile", "--user-agent", "--dnt", "--gpc", "--identity", "--ca-file", "--session", "--proxy", "--proxy-auth-file", "--proxy-bypass", "--allow-private",
    "--handoff", "--handoff-port", "--handoff-bind", "--handoff-allow-remote", "--engine", "--script-timeout-ms", "--resolve", "--print-config",
    "--show", "--upload-dir", "--timezone", "--tz", "--lang", "--geo",
];

/// Код 0 — ввод закрыт штатно; 1 — ошибка; 2 — неверные аргументы (в том числе нет профиля).
pub fn main(args: &[String]) -> Result<ExitCode, Usage> {
    let mut profile = std::env::var_os("UNTRA_PROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let (mut ca, mut session) = (None, None);
    let (mut identity, mut user_agent) = (None, None);
    let mut region = crate::region::Region::default();
    let mut sets = Vec::new();
    let mut proxy = crate::proxy::ProxyArgs::default();
    let mut resolve: Vec<ResolveOverride> = Vec::new();
    let mut allow_private = false;
    let mut script_timeout = Some(untra_page::SCRIPT_TIMEOUT);
    let mut process = false;
    let mut handoff: Option<crate::handoff::Opts> = None;
    let mut print = false;
    let mut show = false;
    let mut upload_dir: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next().cloned().ok_or_else(|| {
                eprintln!("untra mcp: {arg} needs a value");
                Usage
            })
        };
        match arg.as_str() {
            "--profile" => profile = Some(PathBuf::from(value()?)),
            "--user-agent" => user_agent = Some(value()?),
            "--dnt" | "--gpc" => sets.push(crate::profile_load::privacy(arg)),
            "--identity" => identity = Some(value()?),
            "--ca-file" => ca = Some(PathBuf::from(value()?)),
            "--session" => session = Some(PathBuf::from(value()?)),
            "--proxy" | "--proxy-auth-file" | "--proxy-bypass" => {
                proxy.set(arg, value()?);
            }
            "--allow-private" => allow_private = true,
            "--handoff" => {
                handoff.get_or_insert_with(Default::default);
            }
            "--handoff-port" => match value()?.parse::<u16>() {
                Ok(p) => handoff.get_or_insert_with(Default::default).port = p,
                Err(_) => {
                    eprintln!("untra: --handoff-port: a port is required");
                    return Err(Usage);
                }
            },
            "--handoff-bind" | "--bind" => match value()?.parse::<std::net::IpAddr>() {
                Ok(ip) => handoff.get_or_insert_with(Default::default).bind = ip,
                Err(_) => {
                    eprintln!("untra: --handoff-bind: an IP address is required");
                    return Err(Usage);
                }
            },
            "--handoff-allow-remote" => handoff.get_or_insert_with(Default::default).allow_remote = true,
            "--engine" => match value()?.as_str() {
                "thread" => process = false,
                #[cfg(unix)]
                "process" => process = true,
                #[cfg(not(unix))]
                "process" => {
                    eprintln!("untra mcp: --engine process: unix only");
                    return Err(Usage);
                }
                _ => {
                    eprintln!("untra mcp: --engine: thread or process");
                    return Err(Usage);
                }
            },
            "--script-timeout-ms" => match value()?.parse::<u64>() {
                Ok(0) => script_timeout = None,
                Ok(ms) => script_timeout = Some(Duration::from_millis(ms)),
                Err(_) => {
                    eprintln!("untra: --script-timeout-ms: an integer is required");
                    return Err(Usage);
                }
            },
            "--resolve" => match value()?.parse() {
                Ok(r) => resolve.push(r),
                Err(_) => {
                    eprintln!("untra: --resolve: expected host:port:addr");
                    return Err(Usage);
                }
            },
            "--print-config" => print = true,
            "--show" => show = true,
            "--upload-dir" => upload_dir = Some(PathBuf::from(value()?)),
            other => {
                if !region.take(other, &mut value)? {
                    return Err(crate::unknown_arg("mcp", other, FLAGS));
                }
            }
        }
    }
    if show && let Err(e) = crate::show::args::check(process) {
        eprintln!("untra mcp: {e}");
        return Ok(ExitCode::from(2));
    }
    if let Err(e) = region.check() {
        eprintln!("untra mcp: {e}");
        return Err(Usage);
    }
    let known = identity.as_deref().is_some_and(crate::identity::exists);
    if let Err(e) = crate::identity::apply(args, identity, &mut profile, &mut session, &mut proxy) {
        // Ошибка запуска называет имя, а вместо имени могли передать логин и пароль.
        if print && !known {
            eprintln!("untra mcp: --print-config: --identity: no usable identity record (and it is not combined with --profile, --session or proxy keys)");
        } else {
            eprintln!("untra mcp: {e}");
        }
        return Err(Usage);
    }
    // Только печать: профиль по умолчанию не создаётся, сервер не запускается; ключи проверяет `client_config`.
    if print {
        return match client_config(args, proxy) {
            Ok(config) => {
                println!("{config}");
                Ok(ExitCode::SUCCESS)
            }
            Err(e) => {
                eprintln!("untra mcp: --print-config: {e}");
                Err(Usage)
            }
        };
    }
    let profile = match crate::profile_default::resolve(profile) {
        Ok(path) => crate::profile_load::Source { path, region, user_agent, sets },
        Err(e) => {
            eprintln!("untra mcp: {e}");
            return Err(Usage);
        }
    };
    let auth_file = proxy.auth_file();
    let proxy = match proxy.resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("untra mcp: {e}");
            return Err(Usage);
        }
    };
    let scrubber = proxy.clone();
    let mut uploads = match upload_dir {
        None => untra_mcp::UploadDir::working(),
        Some(d) => match untra_mcp::UploadDir::new(&d) {
            Ok(d) => Ok(d),
            Err(e) => {
                eprintln!("untra mcp: --upload-dir: {e}");
                return Err(Usage);
            }
        },
    };
    for secret in session.iter().chain(&auth_file) {
        uploads = uploads.map(|u| u.deny(secret));
    }
    Ok(
        match run(profile, ca, session, proxy, resolve, allow_private, Pages { script_timeout, process, handoff, show, uploads }) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("untra mcp: {}", scrubber.scrub(e));
                ExitCode::FAILURE
            }
        },
    )
}

/// Блок настройки клиента MCP: этот исполняемый файл с теми же ключами (без `--print-config`), пути —
/// абсолютными (клиент запускает сервер из своего каталога). `args` уже разобраны [`main`]. Логин и
/// пароль в блок не попадают: с ними — отказ, значение не печатается. Каждое значение (и повторённого
/// ключа, не только действующее) проверяется тем же разбором, что при запуске.
fn client_config(args: &[String], proxy: crate::proxy::ProxyArgs) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("the path of the executable: {e}"))?;
    let exe = exe.to_str().ok_or("the path of the executable is not valid UTF-8")?;
    let mut out = vec!["mcp".to_string()];
    let mut it = args.iter();
    while let Some(key) = it.next() {
        match key.as_str() {
            "--print-config" => {}
            "--allow-private" | "--dnt" | "--gpc" | "--handoff" | "--handoff-allow-remote" | "--show" => out.push(key.clone()),
            _ => {
                let Some(value) = it.next() else { break };
                let secret = match key.as_str() {
                    "--proxy" => crate::proxy::parts(value).is_some_and(|p| p.userinfo.is_some()),
                    _ => crate::proxy::scrub_userinfo(value) != value.as_str(),
                };
                if secret {
                    return Err(format!(
                        "{key}: a login or password is not written into a client config (for a proxy: an address without them and --proxy-auth-file <file> with a login:password line)"
                    ));
                }
                check_value(key, value)?;
                let value = match key.as_str() {
                    "--profile" | "--ca-file" | "--session" | "--proxy-auth-file" | "--upload-dir" => std::path::absolute(value)
                        .map_err(|e| format!("{key}: {e}"))?
                        .into_os_string()
                        .into_string()
                        .map_err(|_| format!("{key}: the path is not valid UTF-8"))?,
                    _ => value.clone(),
                };
                out.extend([key.clone(), value]);
            }
        }
    }
    // `resolve` здесь советовал бы логин в адресе, который эта команда отклоняет.
    let has = |k: &str| out.iter().any(|a| a == k);
    if has("--proxy") && !has("--proxy-auth-file") && std::env::var_os(crate::proxy::PASSWORD_ENV).is_some_and(|v| !v.is_empty()) {
        return Err(format!(
            "{} is set, but a client config takes no login in the proxy address: pass --proxy-auth-file <file> with a login:password line, or unset the variable",
            crate::proxy::PASSWORD_ENV
        ));
    }
    proxy.resolve()?;
    let config = serde_json::json!({"mcpServers": {"untra": {"command": exe, "args": out}}});
    serde_json::to_string_pretty(&config).map_err(|e| e.to_string())
}

/// Значение ключа из `--print-config`: может ли запуск его принять. Вместо него могли передать логин и
/// пароль, поэтому в ошибке значения нет. `--session` (каталога может ещё не быть) проверить нечем.
fn check_value(key: &str, value: &str) -> Result<(), String> {
    let one = |url: &str, auth: Option<&str>| {
        let mut p = crate::proxy::ProxyArgs::default();
        p.set("--proxy", url.to_string());
        if let Some(a) = auth {
            p.set("--proxy-auth-file", a.to_string());
        }
        p.resolve().map(|_| ())
    };
    match key {
        // Разобранный адрес уже годен; у неразобранного — текст ошибки запуска.
        "--proxy" if crate::proxy::parts(value).is_none() => one(value, None),
        // Не файл (FIFO, каталог) не читается.
        "--profile" | "--ca-file" if !std::path::Path::new(value).is_file() => Err(format!("{key}: an existing regular file is required")),
        "--proxy-auth-file" if !std::path::Path::new(value).is_file() => {
            Err(format!("{key}: an existing regular file with a login:password line is required"))
        }
        // Строку `login:password` читает только разбор с адресом: адрес здесь любой годный.
        "--proxy-auth-file" => one("http://localhost:1", Some(value)),
        // Запуск неразобранные правила молча пропускает; в блок они не пишутся.
        "--proxy-bypass" => {
            let bad = value.split([',', ';']).filter(|t| !t.trim().is_empty()).any(|t| !untra_net::ProxyBypassRules::default().add_rule(t));
            if bad { Err(format!("{key}: not a list of proxy bypass rules")) } else { Ok(()) }
        }
        "--identity" => crate::identity::apply(&[], Some(value.to_string()), &mut None, &mut None, &mut Default::default())
            .map_err(|e| if crate::identity::exists(value) { e } else { format!("{key}: no usable identity record for one of the values") }),
        _ => Ok(()),
    }
}

/// Страницы полного режима: сторож скрипта и где они живут (`--engine`).
struct Pages {
    script_timeout: Option<Duration>,
    /// В процессе движка (`--engine process`), иначе на потоках этого процесса.
    process: bool,
    /// Окно просмотра для человека (`--handoff`).
    handoff: Option<crate::handoff::Opts>,
    /// Окно просмотра страницы (`--show`).
    show: bool,
    /// Каталог файлов для `upload` (`--upload-dir`).
    uploads: Result<untra_mcp::UploadDir, String>,
}

fn run(
    profile: crate::profile_load::Source,
    ca: Option<PathBuf>,
    session: Option<PathBuf>,
    proxy: crate::proxy::Proxy,
    resolve: Vec<ResolveOverride>,
    allow_private: bool,
    pages: Pages,
) -> Result<ExitCode, String> {
    let Pages { script_timeout, process, handoff, show, uploads } = pages;
    let persistent = session.is_some();
    let read = |p: &PathBuf| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (profile, text) = profile.load()?;
    let ca_pem = ca.as_ref().map(read).transpose()?;
    let full = match untra_page::check_profile(&profile) {
        Ok(_) => Some(Arc::new(profile.clone())),
        Err(e) => {
            // Профиль ОС без полевого слоя признаков: страницы нет, `fetch` работает.
            eprintln!("untra mcp: full mode is off: {e}");
            if show {
                eprintln!("untra mcp: --show: there are no pages to show without the full mode, no window is opened");
            }
            None
        }
    };
    let storage = open_storage(session.as_deref());
    let client = Arc::new(crate::netloader::session_client(Config {
        profile,
        ca_pem,
        resolve,
        allow_private,
        proxy: proxy.url.clone(),
        session,
    }, proxy.bypass.clone())?);
    let Some(profile) = full else {
        let on_exit = once({
            let c = client.clone();
            move || {
                let _ = c.flush_cookies();
            }
        });
        flush_on_signal(on_exit.clone());
        let r = untra_mcp::serve_stdio(untra_mcp::Untra::with_client(client));
        on_exit();
        return r.map(|()| ExitCode::SUCCESS);
    };
    // Страницы ходят в сеть через тот же клиент, что и `fetch`: общие cookies и сессия,
    // тот же запрет частных адресов.
    let loader = Arc::new(NetLoader::with_client(client.clone()).map_err(|e| format!("network: {e}"))?);
    // Большие тела журнала и ответов — в каталоге сессии; нет каталога — журнал держит начало тела.
    let spill = match untra_mcp::SpillDir::new() {
        Ok(d) => Some(Arc::new(d)),
        Err(e) => {
            eprintln!("untra mcp: large bodies are cut: {e}");
            None
        }
    };
    // `localStorage` — сессии сервера, как cookies клиента: общее для всех страниц фабрики.
    #[cfg(not(unix))]
    let _ = (process, text);
    #[cfg(unix)]
    if process {
        if handoff.is_some() {
            return Err("--handoff works with pages in threads of this process (--engine thread)".into());
        }
        // Процесс движка на сессию (ADR 008): страницы — его потоки, сеть и cookies — здесь.
        let engine = EngineProc::spawn(&text, script_timeout, loader, storage)?;
        let on_exit = once({
            let (engine, client, spill) = (engine.clone(), client.clone(), spill.clone());
            move || {
                engine.shutdown();
                let _ = client.flush_cookies();
                if let Some(d) = &spill {
                    d.remove();
                }
            }
        });
        flush_on_signal(on_exit.clone());
        let factory: untra_mcp::PageFactory = Box::new({
            let engine = engine.clone();
            move || Box::new(engine.page())
        });
        let mut server = untra_mcp::Untra::with_pages(client, crate::tabs::wrap(factory, Default::default())).with_uploads(uploads);
        if let Some(d) = spill {
            server = server.with_spill(d);
        }
        let r = untra_mcp::serve_stdio(server);
        on_exit();
        return r.map(|()| ExitCode::SUCCESS);
    }
    let show = match show.then(|| crate::show::Show::start(Some(&profile))).transpose() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("untra mcp: {e}");
            return Ok(ExitCode::from(2));
        }
    };
    let handoff_profile = profile.clone();
    let local_storage = untra_page::StorageNamespace::with_backend(storage);
    let limits = untra_page::BodyLimits { spill_dir: spill.as_ref().map(|d| d.path().to_path_buf()), ..Default::default() };
    let journal = untra_page::NetJournal::new(untra_page::BodyCapture::On(limits)).with_console();
    let on_exit = once({
        let (local_storage, client, spill) = (local_storage.clone(), client.clone(), spill.clone());
        move || {
            let _ = local_storage.flush();
            let _ = client.flush_cookies();
            if let Some(d) = &spill {
                d.remove();
            }
        }
    });
    flush_on_signal(on_exit.clone());
    let favicons = untra_page::FaviconHistory::default();
    let tabs_storage = local_storage.clone();
    let session_journal = journal.clone();
    let factory: crate::tabs::TabFactory = Box::new(move |sight| {
        let mut page = FullPage::new(loader.clone(), local_storage.clone(), favicons.clone(), profile.clone(), script_timeout);
        page.set_sight(sight);
        page.set_capture(journal.clone());
        Box::new(page)
    });
    let on_close = crate::tabs::OnClose::default();
    let hub = show.as_ref().map(|s| s.hub().clone());
    let mut server = untra_mcp::Untra::with_pages(client, crate::tabs::wrap_shown(factory, on_close.clone(), Some(tabs_storage), hub, Some(session_journal))).with_uploads(uploads);
    if let Some(d) = spill {
        server = server.with_spill(d);
    }
    if let Some(o) = handoff {
        let link = server.page_link().ok_or("no pages")?;
        let window = crate::handoff::start(link, &on_close, &handoff_profile, o, persistent)?;
        server = server.with_handoff(window);
    }
    let r = untra_mcp::serve_stdio(server);
    on_exit();
    r.map(|()| ExitCode::SUCCESS)
}

/// `localStorage` сессии: на диске в `<session>/local_storage/` (ADR 070 п. 6), без каталога
/// или при ошибке открытия — в памяти.
pub(crate) fn open_storage(session: Option<&Path>) -> Arc<dyn StorageBackend> {
    if let Some(dir) = session {
        match untra_storage::DiskBackend::open(dir) {
            Ok(b) => return Arc::new(b),
            Err(e) => eprintln!("untra: localStorage on disk is unavailable ({}): {e}", dir.display()),
        }
    }
    Arc::new(untra_web::MemoryBackend::new())
}

/// Однократное завершение: штатный выход и сигнал могут прийти вместе — второй вызов ждёт конца
/// первого (иначе `exit` сигнала оборвёт сброс) и ничего не делает.
pub(crate) fn once(f: impl Fn() + Send + Sync + 'static) -> impl Fn() + Clone + Send + Sync + 'static {
    let state = Arc::new((std::sync::Mutex::new(false), f));
    move || {
        let mut done = state.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*done {
            (state.1)();
            *done = true;
        }
    }
}

/// Штатное завершение по SIGTERM/SIGINT: `on_exit` (сброс `localStorage` и cookies на диск),
/// затем выход с кодом `128 + сигнал`. На Windows — Ctrl-C, Ctrl-Break, закрытие консоли и
/// выход из сеанса (коды `130`, `130`, `129`, `143`).
pub(crate) fn flush_on_signal(on_exit: impl Fn() + Send + 'static) {
    let _ = std::thread::Builder::new().name("untra-signals".into()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        #[cfg(unix)]
        let code = rt.block_on(async {
            use tokio::signal::unix::{SignalKind, signal};
            let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else { return None };
            tokio::select! {
                _ = term.recv() => Some(143),
                _ = int.recv() => Some(130),
            }
        });
        #[cfg(windows)]
        let code = rt.block_on(async {
            use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};
            let (Ok(mut int), Ok(mut brk), Ok(mut close), Ok(mut down)) = (ctrl_c(), ctrl_break(), ctrl_close(), ctrl_shutdown()) else { return None };
            tokio::select! {
                _ = int.recv() => Some(130),
                _ = brk.recv() => Some(130),
                _ = close.recv() => Some(129),
                _ = down.recv() => Some(143),
            }
        });
        #[cfg(not(any(unix, windows)))]
        let code: Option<i32> = {
            let _ = rt;
            None
        };
        if let Some(code) = code {
            on_exit();
            std::process::exit(code);
        }
    });
}
