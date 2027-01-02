//! `untra cdp`: сервер CDP (ADR 055) поверх страниц полного режима.

use std::net::SocketAddr;
use std::{path::PathBuf, process::ExitCode, sync::Arc, time::Duration};

use untra_mcp::Config;
use untra_net::ResolveOverride;
use untra_profile::Profile;

use crate::cdpbackend::CdpBackend;
use crate::fetch::Usage;
use crate::profile_default;
use crate::netloader::NetLoader;

/// `--human-input` — человекоподобный `Input.dispatchMouseEvent` (умолчание выключено, как у Chrome); требует `--human-seed N` (зерно сессии, источника кроме флага нет).
/// `--port N` (умолчание 9222), `--bind <ip>` (умолчание 127.0.0.1); остальное — как у `untra mcp`.
/// Код 0 — штатно; 1 — ошибка; 2 — неверные аргументы.
pub fn main(args: &[String]) -> Result<ExitCode, Usage> {
    let o = parse(args)?;
    if o.show && let Err(e) = crate::show::args::check(o.process) {
        eprintln!("untra cdp: {e}");
        return Ok(ExitCode::from(2));
    }
    let Ok(ip) = o.bind.parse::<std::net::IpAddr>() else {
        eprintln!("untra cdp: --bind: an IP address is required");
        return Err(Usage);
    };
    let serve = o.serve.resolve(ip)?;
    let profile = match profile_default::resolve(o.profile) {
        Ok(path) => crate::profile_load::Source { path, region: o.region, user_agent: o.user_agent, sets: o.sets },
        Err(e) => {
            eprintln!("untra cdp: {e}");
            return Err(Usage);
        }
    };
    let proxy = match o.proxy.resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("untra cdp: {e}");
            return Err(Usage);
        }
    };
    let human = if o.human_input { o.human_seed } else { None };
    Ok(match run(profile, o.ca, o.session, proxy.clone(), o.resolve, o.allow_private, o.script_timeout, SocketAddr::new(ip, o.port), human, o.process, o.show, serve) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("untra cdp: {}", proxy.scrub(e));
            ExitCode::FAILURE
        }
    })
}

struct Opts {
    profile: Option<PathBuf>,
    user_agent: Option<String>,
    /// Поля профиля от `--dnt` и `--gpc`.
    sets: Vec<(String, String)>,
    ca: Option<PathBuf>,
    session: Option<PathBuf>,
    proxy: crate::proxy::ProxyArgs,
    resolve: Vec<ResolveOverride>,
    allow_private: bool,
    script_timeout: Option<Duration>,
    port: u16,
    bind: String,
    human_input: bool,
    human_seed: Option<u64>,
    process: bool,
    show: bool,
    serve: crate::cdpserve::ServeOpts,
    region: crate::region::Region,
}

const FLAGS: &[&str] = &[
    "--profile", "--user-agent", "--dnt", "--gpc", "--identity", "--ca-file", "--session", "--proxy", "--proxy-auth-file", "--proxy-bypass", "--allow-private",
    "--human-input", "--human-seed", "--port", "--bind", "--engine", "--script-timeout-ms", "--resolve", "--max-connections",
    "--ready-file", "--token-file", "--remote-allow-origins", "--show",
    "--timezone", "--tz", "--lang", "--geo",
];

fn parse(args: &[String]) -> Result<Opts, Usage> {
    let mut o = Opts {
        profile: std::env::var_os("UNTRA_PROFILE").filter(|v| !v.is_empty()).map(PathBuf::from),
        user_agent: None,
        sets: Vec::new(),
        ca: None,
        session: None,
        proxy: Default::default(),
        resolve: Vec::new(),
        allow_private: false,
        script_timeout: Some(untra_page::SCRIPT_TIMEOUT),
        port: 9222,
        bind: "127.0.0.1".to_string(),
        human_input: false,
        human_seed: None,
        process: false,
        show: false,
        serve: Default::default(),
        region: Default::default(),
    };
    let mut identity = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next().cloned().ok_or_else(|| {
                eprintln!("untra cdp: {arg} needs a value");
                Usage
            })
        };
        let bad = || {
            eprintln!("untra cdp: {arg}: invalid value");
            Usage
        };
        match arg.as_str() {
            "--profile" => o.profile = Some(PathBuf::from(value()?)),
            "--user-agent" => o.user_agent = Some(value()?),
            "--dnt" | "--gpc" => o.sets.push(crate::profile_load::privacy(arg)),
            "--identity" => identity = Some(value()?),
            "--ca-file" => o.ca = Some(PathBuf::from(value()?)),
            "--session" => o.session = Some(PathBuf::from(value()?)),
            "--proxy" | "--proxy-auth-file" | "--proxy-bypass" => {
                o.proxy.set(arg, value()?);
            }
            "--allow-private" => o.allow_private = true,
            "--show" => o.show = true,
            "--human-input" => o.human_input = true,
            "--human-seed" => o.human_seed = Some(value()?.parse().map_err(|_| bad())?),
            "--port" => o.port = value()?.parse().map_err(|_| bad())?,
            "--bind" => o.bind = value()?,
            "--engine" => match value()?.as_str() {
                "thread" => o.process = false,
                #[cfg(unix)]
                "process" => o.process = true,
                #[cfg(not(unix))]
                "process" => {
                    eprintln!("untra cdp: --engine process: unix only");
                    return Err(Usage);
                }
                _ => {
                    eprintln!("untra cdp: --engine: thread or process");
                    return Err(Usage);
                }
            },
            "--script-timeout-ms" => match value()?.parse::<u64>() {
                Ok(0) => o.script_timeout = None,
                Ok(ms) => o.script_timeout = Some(Duration::from_millis(ms)),
                Err(_) => return Err(bad()),
            },
            "--resolve" => o.resolve.push(value()?.parse().map_err(|_| bad())?),
            other => {
                if !o.region.take(other, &mut value)? && !o.serve.take(other, &mut value)? {
                    return Err(crate::unknown_arg("cdp", other, FLAGS));
                }
            }
        }
    }
    if let Err(e) = o.region.check() {
        eprintln!("untra cdp: {e}");
        return Err(Usage);
    }
    if let Err(e) = crate::identity::apply(args, identity, &mut o.profile, &mut o.session, &mut o.proxy) {
        eprintln!("untra cdp: {e}");
        return Err(Usage);
    }
    if o.human_input && o.human_seed.is_none() {
        eprintln!("untra cdp: --human-input needs --human-seed <N>: the session seed is not stored in the profile (ADR 016 item 8, ADR 005), there are no other sources");
        return Err(Usage);
    }
    Ok(o)
}

/// `untra_cdp::Config` из профиля: версии, ревизия и UA — только из него, версия WebKit — постоянная Chrome;
/// общий для `cdp` и окна `handoff`.
pub fn config(profile: &Profile) -> Result<untra_cdp::Config, String> {
    Ok(untra_cdp::Config {
        product: format!("Chrome/{}", profile.meta.chrome_version),
        user_agent: profile.net.user_agent.clone(),
        file_path_style: if matches!(profile.meta.os.family, untra_profile::types::OsFamily::Windows) { "windows" } else { "posix" }.into(),
        v8_version: profile.meta.v8_version.clone(),
        webkit_version: format!("{} ({})", untra_profile::derive::WEBKIT_VERSION, profile.meta.revision),
        revision: profile.meta.revision.clone(),
        browser_id: untra_cdp::random_browser_id()?,
        browser_context_id: crate::cdpbackend::default_context_id(),
    })
}

#[allow(clippy::too_many_arguments)]
fn run(
    profile: crate::profile_load::Source,
    ca: Option<PathBuf>,
    session: Option<PathBuf>,
    proxy: crate::proxy::Proxy,
    resolve: Vec<ResolveOverride>,
    allow_private: bool,
    script_timeout: Option<Duration>,
    addr: SocketAddr,
    human_seed: Option<u64>,
    process: bool,
    show: bool,
    serve: crate::cdpserve::Serve,
) -> Result<ExitCode, String> {
    let _ready_lock = serve.claim_ready()?;
    let read = |p: &PathBuf| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (profile, text) = profile.load()?;
    untra_page::check_profile(&profile).map_err(|e| format!("pages unavailable: {e}"))?;
    let ca_pem = ca.as_ref().map(read).transpose()?;
    let cfg = config(&profile)?;
    // Контексты браузера: те же параметры сети, но свои cookies в памяти (каталог сессии — только у умолчательного).
    let factory = {
        let (profile, ca_pem, resolve, proxy) = (profile.clone(), ca_pem.clone(), resolve.clone(), proxy.clone());
        Arc::new(move |own_proxy: Option<String>, own_bypass: Option<String>| {
            // Свой `proxyServer` — свои правила обхода (как у Chrome: пустые без `proxyBypassList`); без него — прокси запуска.
            if let Some(u) = &own_proxy {
                crate::proxy::check_url(u)?;
            }
            let (url, bypass) = match own_proxy.clone() {
                Some(u) => (Some(u), own_bypass.as_deref().map(untra_net::ProxyBypassRules::parse).unwrap_or_default()),
                None => (proxy.url.clone(), proxy.bypass.clone()),
            };
            crate::netloader::session_client(Config { profile: profile.clone(), ca_pem: ca_pem.clone(), resolve: resolve.clone(), allow_private, proxy: url, session: None }, bypass)
                .map(Arc::new)
                .map_err(|e| crate::proxy::scrub(e, &[own_proxy.as_deref().unwrap_or(""), proxy.url.as_deref().unwrap_or("")]))
        })
    };
    let storage = crate::mcp::open_storage(session.as_deref());
    let client = Arc::new(crate::netloader::session_client(Config {
        profile: profile.clone(),
        ca_pem,
        resolve,
        allow_private,
        proxy: proxy.url.clone(),
        session,
    }, proxy.bypass.clone())?);
    let loader = Arc::new(NetLoader::with_client(client.clone()).map_err(|e| format!("network: {e}"))?);
    let human = human_seed.map(|seed| {
        untra_cdp::HumanInput::from_profile(seed, &profile)
    });
    #[cfg(unix)]
    let engine = if process {
        // Процесс движка на сессию (ADR 008): страницы целей — его потоки, сеть и cookies — здесь.
        Some(crate::broker::EngineProc::spawn(&text, script_timeout, loader.clone(), storage.clone())?)
    } else {
        None
    };
    #[cfg(not(unix))]
    let engine: Option<std::convert::Infallible> = {
        let _ = (process, text);
        None
    };
    // Умолчательный контекст — на диске сессии; контексты `Target.createBrowserContext` — в памяти.
    let local_storage = untra_page::StorageNamespace::with_backend(storage);
    let show = match show.then(|| crate::show::Show::start(Some(&profile))).transpose() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("untra cdp: {e}");
            return Ok(ExitCode::from(2));
        }
    };
    let backend = CdpBackend::new(loader, local_storage.clone(), Arc::new(profile), script_timeout);
    if let Some(s) = &show {
        backend.set_show(s.hub().clone());
    }
    let on_exit = crate::mcp::once({
        let (engine, client, ready, downloads) = (engine.clone(), client, serve.ready_path(), Arc::downgrade(&backend));
        move || {
            if let Some(b) = downloads.upgrade() {
                b.stop_downloads();
            }
            if let Some(p) = &ready {
                crate::cdpserve::remove_ready_if_own(p);
            }
            match &engine {
                #[cfg(unix)]
                Some(e) => e.shutdown(),
                #[cfg(not(unix))]
                Some(e) => match *e {},
                None => {
                    let _ = local_storage.flush();
                }
            }
            let _ = client.flush_cookies();
        }
    });
    crate::mcp::flush_on_signal(on_exit.clone());
    #[cfg(unix)]
    if let Some(e) = engine {
        backend.set_engine(e);
    }
    backend.set_context_clients(factory);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|e| e.to_string())?;
    let served = rt.block_on(async {
        let browser_id = cfg.browser_id.clone();
        let mut server = serve.apply(untra_cdp::Server::bind(addr, cfg, backend.clone()).await.map_err(|e| format!("{addr}: {e}"))?);
        if let Some(h) = human {
            let b = backend.clone();
            server = server.with_human_input(h.with_press_area(move |target, x, y, at| b.press_area(target, x, y, at)));
        }
        backend.set_hub(server.hub());
        let local = server.local_addr().map_err(|e| e.to_string())?;
        serve.write_ready(local, &browser_id)?;
        eprintln!("untra cdp: ws://{local}/devtools/browser/…  (http://{local}/json/version)");
        server.serve().await.map_err(|e| e.to_string())
    });
    on_exit();
    if served.is_ok() {
        // `Browser.close`: как по сигналу — страницу с бесконечным сценарием и начатые загрузки не ждём.
        std::process::exit(0);
    }
    served.map(|()| ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Opts, Usage> {
        parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn human_input_off_by_default() {
        let o = p(&["--profile", "x.json"]).ok().unwrap();
        assert!(!o.human_input && o.human_seed.is_none());
    }

    #[test]
    fn human_input_flags() {
        let o = p(&["--human-input", "--human-seed", "42", "--port", "1"]).ok().unwrap();
        assert!(o.human_input);
        assert_eq!(o.human_seed, Some(42));
        assert!(p(&["--human-input"]).is_err(), "без зерна --human-input отклоняется");
        assert!(p(&["--human-seed", "x"]).is_err());
        assert!(p(&["--human-seed"]).is_err());
    }
}
