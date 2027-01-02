//! `untra fetch <url>`: one request through `untra-net` (mode `request`) or a page load by the
//! engine (mode `page`, see `fetchpage.rs`); `auto` asks first and loads the page when the
//! response needs scripts.

use std::{io::Write, path::PathBuf, process::ExitCode, sync::Arc, time::Duration};

use untra_net::{Client, ClientBuilder, FetchRequest, FetchResponse, NetError, ResolveOverride};

use crate::fetchpage::{self, Shot, ShotFormat, WaitUntil};

/// Неверные аргументы: печатается использование, код 2.
pub struct Usage;

/// `--mode`: who loads the document.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Request,
    Page,
}

/// `--dump`: what is printed instead of the body.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dump {
    Conv(untra_mcp::DumpFormat),
    /// Response bytes as received, bypassing the engine.
    Original,
    /// The session cookie jar as a JSON array.
    Cookies,
    /// Subresource URLs the page requested, one per line.
    Assets,
}

impl Dump {
    fn parse(s: &str) -> Option<Dump> {
        match s {
            "original" => Some(Dump::Original),
            "cookies" => Some(Dump::Cookies),
            "assets" => Some(Dump::Assets),
            _ => untra_mcp::DumpFormat::parse(s).map(Dump::Conv),
        }
    }

    /// The content for a reader: without the hidden parts of a loaded page.
    fn is_reading(self) -> bool {
        matches!(self, Dump::Conv(untra_mcp::DumpFormat::Text | untra_mcp::DumpFormat::Markdown))
    }
}

struct Args {
    url: String,
    /// The target is an existing file: `url` is its `file:` URL.
    local: Option<PathBuf>,
    /// The address was written like a file name, see [`missing_file_name`].
    not_a_file: Option<String>,
    profile: crate::profile_load::Source,
    ca_file: Option<PathBuf>,
    resolve: Vec<ResolveOverride>,
    allow_private: bool,
    proxy: crate::proxy::Proxy,
    session: Option<PathBuf>,
    output: Option<PathBuf>,
    headers: bool,
    json: bool,
    dump: Option<Dump>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
    max_body_bytes: Option<u64>,
    mode: Mode,
    wait_until: Option<WaitUntil>,
    selector: Option<String>,
    eval: Option<String>,
    /// `--init-script`: the sources, in the order given.
    init: Vec<String>,
    /// `--world isolated`.
    isolated: bool,
    shot: Option<Shot>,
    /// `-o x.pdf` in page mode: the loaded page is printed there.
    pdf: Option<PathBuf>,
    /// `--file`: the URL list (batch run); `url` is empty then.
    urls: Option<Vec<String>>,
    concurrency: usize,
    /// `--show`: the page is watched in a window.
    show: bool,
    /// `--net-log`, `--har`, `--console-log`, `--save-page`: what is collected from the page.
    collect: crate::collect::Opts,
}

/// Where the profile, the session and the proxy come from: read by [`resolve_sources`].
struct Sources {
    identity: Option<String>,
    profile: Option<PathBuf>,
    proxy: crate::proxy::ProxyArgs,
}

#[path = "fetchbatch.rs"]
mod fetchbatch;

fn positive(flag: &str, s: &str) -> Result<u64, Usage> {
    s.parse::<u64>().ok().filter(|&v| v > 0).ok_or_else(|| usage(&format!("{flag}: a positive integer, not \"{}\"", crate::shown(s))))
}

fn time(flag: &str, s: &str) -> Result<Duration, Usage> {
    let parse = if flag.ends_with("-ms") { crate::time_limit_ms } else { crate::time_limit };
    parse(s).ok_or_else(|| usage(&crate::bad_time_limit(flag, s)))
}

/// The flags of `fetch`, for the "did you mean" of an unknown one.
pub const FLAGS: &[&str] = &[
    "--profile", "--user-agent", "--dnt", "--gpc", "--identity", "--ca-file", "--resolve", "--allow-private", "--proxy", "--proxy-auth-file", "--proxy-bypass",
    "--session", "-o", "--headers", "--json", "--dump", "--timeout", "--connect-timeout", "--timeout-ms",
    "--connect-timeout-ms", "--max-body-bytes", "--no-js", "--mode", "--wait-until", "--selector", "--eval", "--init-script", "--world", "--file",
    "--concurrency", "--screenshot", "--full-page", "--format", "--fonts-dir", "--show",
    "--net-log", "--net-bodies", "--har", "--console-log", "--save-page",
    "--timezone", "--tz", "--lang", "--geo",
];

/// Schemes written without `//`: such a target is a URL, not a host without a scheme.
const OPAQUE_SCHEMES: &[&str] = &["http:", "https:", "data:", "file:", "about:", "javascript:", "mailto:", "blob:"];

/// The target of `fetch` as a URL: without a scheme it is `https://`.
fn with_scheme(s: &str) -> String {
    let opaque = OPAQUE_SCHEMES.iter().any(|p| s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)));
    if s.contains("://") || opaque { s.to_string() } else { format!("https://{s}") }
}

/// Written as a path, so a missing one is an error and not a host name: `./x`, `../x`, `/x`, `\\x`,
/// `~/x`, `C:\x`, or a path whose first part cannot be a host (`docs/page.html`: no dot, no port,
/// not `localhost`). A bare `page.html` stays an address. Decided by the text alone, on any system.
fn looks_like_path(s: &str) -> bool {
    let b = s.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\');
    let directory = s.split_once(['/', '\\']).is_some_and(|(first, _)| !first.contains(['.', ':']) && !first.eq_ignore_ascii_case("localhost"));
    matches!(b.first(), Some(b'.' | b'/' | b'\\' | b'~')) || drive || directory
}

/// An address that reads like a file name: its failure says that there is no such file either.
fn missing_file_name(s: &str) -> Option<String> {
    let ext = s.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    let file_like = ["html", "htm", "xhtml", "svg", "txt", "md", "json", "xml", "pdf"].contains(&ext.as_str());
    (file_like && !s.contains(['/', '\\', ':'])).then(|| s.to_string())
}

/// Whether a word without a subcommand is something to fetch (`untra <url|file>`): a bare word that
/// is neither is a mistyped command.
pub fn is_target(s: &str) -> bool {
    s.contains(['.', ':', '/', '\\'])
        || s.split('/').next().is_some_and(|h| h.eq_ignore_ascii_case("localhost"))
        || std::path::Path::new(s).is_file()
}

/// The target argument: the URL to load and, when it names an existing file, that file.
fn resolve_target(s: &str) -> Result<(String, Option<PathBuf>), Usage> {
    let path = std::path::Path::new(s);
    if !s.contains("://") {
        if path.is_file() {
            let abs = std::path::absolute(path).map_err(|e| usage(&format!("{}: {e}", crate::shown(s))))?;
            let url = untra_page::Url::from_file_path(&abs).map_err(|()| usage(&format!("{}: the path has no file: URL", crate::shown(s))))?;
            return Ok((url.to_string(), Some(abs)));
        }
        if looks_like_path(s) {
            return Err(usage(&format!("{}: no such file", crate::shown(s))));
        }
    }
    let url = with_scheme(s);
    // Неверный URL — ошибка использования (код 2), а не сетевая.
    check_url(&url).map_err(|e| usage(&format!("invalid URL {}: {e}", crate::shown(s))))?;
    Ok((url, None))
}

fn usage(msg: &str) -> Usage {
    eprintln!("untra fetch: {msg}");
    Usage
}

fn parse(args: &[String]) -> Result<(Args, Sources), Usage> {
    let mut url = None;
    let mut profile = None;
    let mut identity = None;
    let mut proxy = crate::proxy::ProxyArgs::default();
    let (mut mode, mut full_page, mut format, mut screenshot, mut no_js) = (None, false, None, None::<PathBuf>, false);
    let mut auto = false;
    let mut a = Args {
        url: String::new(),
        local: None,
        not_a_file: None,
        profile: Default::default(),
        ca_file: None,
        resolve: Vec::new(),
        allow_private: false,
        proxy: Default::default(),
        session: None,
        output: None,
        headers: false,
        json: false,
        dump: None,
        timeout: None,
        connect_timeout: None,
        max_body_bytes: None,
        mode: Mode::Request,
        wait_until: None,
        selector: None,
        eval: None,
        init: Vec::new(),
        isolated: false,
        shot: None,
        pdf: None,
        urls: None,
        concurrency: fetchbatch::DEFAULT_CONCURRENCY,
        show: false,
        collect: Default::default(),
    };
    let (mut file, mut concurrency, mut world) = (None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| usage(&format!("{arg} needs a value")));
        match arg.as_str() {
            "--profile" => profile = Some(PathBuf::from(value()?)),
            "--user-agent" => a.profile.user_agent = Some(value()?),
            "--dnt" | "--gpc" => a.profile.sets.push(crate::profile_load::privacy(arg)),
            "--identity" => identity = Some(value()?),
            "--ca-file" => a.ca_file = Some(PathBuf::from(value()?)),
            "--resolve" => {
                let v = value()?;
                match v.parse() {
                    Ok(r) => a.resolve.push(r),
                    Err(_) => return Err(usage("--resolve: expected host:port:addr")),
                }
            }
            "--allow-private" => a.allow_private = true,
            "--proxy" | "--proxy-auth-file" | "--proxy-bypass" => {
                proxy.set(arg, value()?);
            }
            "--session" => a.session = Some(PathBuf::from(value()?)),
            "-o" => a.output = Some(PathBuf::from(value()?)),
            "--headers" => a.headers = true,
            "--json" => a.json = true,
            "--dump" => a.dump = Some(Dump::parse(&value()?).ok_or_else(|| usage("--dump: html, text, markdown, links, original, cookies or assets"))?),
            "--timeout" | "--timeout-ms" => a.timeout = Some(time(arg, &value()?)?),
            "--connect-timeout" | "--connect-timeout-ms" => a.connect_timeout = Some(time(arg, &value()?)?),
            "--max-body-bytes" => a.max_body_bytes = Some(positive(arg, &value()?)?),
            "--no-js" => no_js = true,
            "--mode" => {
                match value()?.as_str() {
                    "request" => (mode, auto) = (Some(Mode::Request), false),
                    "page" => (mode, auto) = (Some(Mode::Page), false),
                    // The former value: the default mode (it used to guess whether to load the page).
                    "auto" => (mode, auto) = (None, true),
                    _ => return Err(usage("--mode: request or page")),
                }
            }
            "--wait-until" => {
                a.wait_until = Some(WaitUntil::parse(&value()?).ok_or_else(|| usage("--wait-until: domcontentloaded, load, networkidle2 or networkidle0"))?)
            }
            "--selector" => a.selector = Some(value()?),
            "--eval" => a.eval = Some(value()?),
            "--init-script" => a.init.push(crate::read_script(&value()?).map_err(|e| usage(&e))?),
            "--world" => world = Some(crate::isolated_world(&value()?).map_err(|e| usage(&e))?),
            "--file" => file = Some(value()?),
            "--concurrency" => concurrency = Some(value()?.parse::<usize>().ok().filter(|&v| v > 0).ok_or_else(|| usage("--concurrency: an integer from 1"))?),
            "--screenshot" => screenshot = Some(PathBuf::from(value()?)),
            "--full-page" => full_page = true,
            "--show" => a.show = true,
            "--format" => format = Some(ShotFormat::parse(&value()?).ok_or_else(|| usage("--format: png, jpeg or webp"))?),
            s if a.collect.take(s, &mut value)? || a.profile.region.take(s, &mut value)? => {}
            s if s.starts_with('-') => return Err(crate::unknown_arg("fetch", s, FLAGS)),
            s if url.is_none() => url = Some(s.to_string()),
            s => return Err(usage(&format!("unexpected argument '{}' (one URL or file per run; --file takes a list)", crate::shown(s)))),
        }
    }
    a.profile.region.check().map_err(|e| usage(&e))?;
    match file {
        Some(src) => {
            if url.is_some() {
                return Err(usage("--file cannot be combined with a URL argument"));
            }
            if screenshot.is_some() || a.output.is_some() {
                return Err(usage("--file cannot be combined with --screenshot or -o (one file name for many URLs)"));
            }
            if a.collect.save_page.is_some() {
                return Err(usage("--file cannot be combined with --save-page (one directory for many pages)"));
            }
            if a.show {
                return Err(usage("--file cannot be combined with --show (one window, many URLs)"));
            }
            a.urls = Some(fetchbatch::read_list(&src).map_err(|e| usage(&e))?);
            a.concurrency = concurrency.unwrap_or(a.concurrency);
        }
        None => {
            if concurrency.is_some() {
                return Err(usage("--concurrency needs --file"));
            }
            let target = url.ok_or_else(|| usage("no URL or file"))?;
            (a.url, a.local) = resolve_target(&target)?;
            a.not_a_file = missing_file_name(&target).filter(|_| a.local.is_none());
        }
    }
    // `-o` chooses the format by its extension; an explicit `--dump` or `--format` is stronger.
    if let Some(out) = a.output.clone() {
        let ext = out.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let contradiction = |flag: &str| usage(&format!("{flag} contradicts -o {}", out.display()));
        let conv = |f: &str| untra_mcp::DumpFormat::parse(f).map(Dump::Conv);
        // Without the engine the body is saved as received; only text and markdown convert it.
        let request = no_js || mode == Some(Mode::Request);
        let as_received = request && a.dump.is_none() && screenshot.is_none() && format.is_none() && !matches!(ext.as_str(), "md" | "markdown" | "txt");
        match ext.as_str() {
            _ if as_received => {}
            "png" | "jpg" | "jpeg" | "webp" => match a.dump {
                // The response bytes: a downloaded picture.
                Some(Dump::Original) => {}
                Some(_) => return Err(contradiction("--dump")),
                None => {
                    if screenshot.is_some() {
                        return Err(contradiction("--screenshot"));
                    }
                    if format.is_some_and(|f| Some(f) != ShotFormat::from_path(&out)) {
                        return Err(contradiction("--format"));
                    }
                    screenshot = a.output.take();
                }
            },
            "md" | "markdown" | "txt" | "html" | "htm" => {
                if screenshot.is_none() && format.is_some() {
                    return Err(contradiction("--format"));
                }
                if a.dump.is_none() {
                    a.dump = conv(match ext.as_str() {
                        "md" | "markdown" => "markdown",
                        "txt" => "text",
                        _ => "html",
                    });
                }
            }
            // `--headers` alone needs no engine either: see below.
            // The loaded page is printed; `--dump original` and `--headers` keep the response.
            "pdf" if !request && a.dump != Some(Dump::Original) && !(a.headers && a.dump.is_none()) => {
                if a.dump.is_some() {
                    return Err(contradiction("--dump"));
                }
                if screenshot.is_none() && format.is_some() {
                    return Err(contradiction("--format"));
                }
                a.pdf = a.output.take();
            }
            "pdf" => {}
            _ => {
                if screenshot.is_none() && a.dump.is_none() && format.is_some() {
                    screenshot = a.output.take();
                }
            }
        }
    }
    if let Some(input) = &a.local {
        for out in [&a.output, &screenshot, &a.pdf].into_iter().flatten() {
            if same_file(input, out) {
                return Err(usage(&format!("the output {} is the input file", out.display())));
            }
        }
    }
    if world.is_some() && a.eval.is_none() {
        return Err(usage("--world needs --eval"));
    }
    a.isolated = world == Some(true);
    if screenshot.is_none() && (full_page || format.is_some()) {
        return Err(usage("--full-page and --format need --screenshot"));
    }
    a.shot = screenshot.map(|path| Shot {
        format: format.or_else(|| ShotFormat::from_path(&path)).unwrap_or(ShotFormat::Png),
        path,
        full_page,
    });
    let named: Vec<&std::path::Path> = [a.output.as_deref(), a.shot.as_ref().map(|s| s.path.as_path()), a.pdf.as_deref()].into_iter().flatten().collect();
    a.collect.check(a.local.as_deref(), &named).map_err(|e| usage(&e))?;
    // The page flags (and the subresource list, which only a loaded page has) switch the page on.
    let page_flags = a.wait_until.is_some() || a.selector.is_some() || a.eval.is_some() || !a.init.is_empty() || a.shot.is_some() || a.pdf.is_some() || a.dump == Some(Dump::Assets) || a.collect.any();
    if no_js {
        if auto || mode == Some(Mode::Page) {
            return Err(usage("--no-js cannot be combined with --mode page or auto"));
        }
        mode = Some(Mode::Request);
    }
    // What the response alone answers needs no engine: its bytes, and its headers with no
    // conversion of the content asked.
    let response_only = a.dump == Some(Dump::Original) || (a.headers && a.dump.is_none());
    a.mode = match (mode, page_flags) {
        (Some(Mode::Request), true) => {
            return Err(usage("--no-js cannot be combined with --wait-until, --selector, --eval, --init-script, --screenshot (or -o with a picture name), --dump assets, --net-log, --har, --console-log or --save-page"));
        }
        (Some(m), false) => m,
        (None, false) if response_only => Mode::Request,
        (None, false) => Mode::Page,
        (_, true) => Mode::Page,
    };
    // The log lines and the --json line are told apart by their fields; the content is not.
    let prints = a.output.is_none() && !a.quiet() || a.eval.is_some();
    if a.collect.to_stdout() && !a.json && a.urls.is_none() && prints {
        return Err(usage("--net-log - and --console-log - share stdout with the output: add -o <file> or --json, or write the log to a file"));
    }
    if a.show && a.mode == Mode::Request {
        return Err(usage("--show needs a page: it cannot be combined with --no-js, --dump original or --headers without --dump"));
    }
    Ok((a, Sources { identity, profile, proxy }))
}

/// The identity record, the profile (the default one is created here) and the proxy password.
fn resolve_sources(args: &[String], a: &mut Args, from: Sources) -> Result<(), Usage> {
    let Sources { identity, mut profile, mut proxy } = from;
    crate::identity::apply(args, identity, &mut profile, &mut a.session, &mut proxy).map_err(|e| {
        eprintln!("untra fetch: {e}");
        Usage
    })?;
    a.profile.path = crate::profile_default::resolve(profile).map_err(|e| {
        eprintln!("untra fetch: {e}");
        Usage
    })?;
    a.proxy = proxy.resolve().map_err(|e| {
        eprintln!("untra fetch: {e}");
        Usage
    })?;
    Ok(())
}

fn check_url(url: &str) -> Result<(), String> {
    crate::parse_url(url).and_then(|u| {
        if matches!(u.scheme(), "http" | "https") { Ok(()) } else { Err("an http or https scheme is required".to_string()) }
    })
}

/// Код 0 — ответ получен и его статус меньше 400; 1 — ошибка или статус ≥ 400.
pub fn main(args: &[String]) -> Result<ExitCode, Usage> {
    let (mut a, sources) = parse(args)?;
    if a.show && let Err(e) = crate::show::args::check(false) {
        eprintln!("untra fetch: {e}");
        return Ok(ExitCode::from(2));
    }
    resolve_sources(args, &mut a, sources)?;
    let json = a.json;
    if a.urls.is_some() {
        return Ok(fetchbatch::run(a));
    }
    let missing = a.not_a_file.clone();
    Ok(match run(a) {
        Ok(code) => code,
        Err(e) => {
            let e = match &missing {
                Some(name) => format!("{e} (there is no file '{name}' either)"),
                None => e,
            };
            if json {
                println!("{}", serde_json::json!({"error": crate::proxy::scrub_userinfo(&e), "obstacle": serde_json::Value::Null}));
            }
            eprintln!("untra: {e}");
            ExitCode::FAILURE
        }
    })
}

/// Начало тела документа для классификатора препятствий.
const OBSTACLE_BODY_HEAD: usize = 64 << 10;

pub use untra_mcp::obstacle_line;

/// A redirect hop; page mode knows only the statuses.
struct Hop {
    status: u16,
    url: Option<String>,
    location: Option<String>,
}

/// The document as the output stage sees it, whoever loaded it.
struct Doc {
    page: bool,
    status: u16,
    url: String,
    version: Option<String>,
    hops: Vec<Hop>,
    headers: Vec<(String, String)>,
    original: Option<Vec<u8>>,
    /// Page mode: the rendered HTML (the `--selector` element), if the document is HTML.
    rendered: Option<String>,
    /// Page mode: HTML of what the page shows, for text and markdown.
    visible: Option<String>,
    /// What is on the screen of a page without text to print.
    unprinted: Option<Vec<&'static str>>,
    /// The load wait expired: the output is what was there by then, exit 1.
    timed_out: Option<String>,
    warnings: Vec<String>,
    eval: Option<String>,
    unloaded: Vec<(String, String)>,
    cookies: Option<String>,
    assets: Option<Vec<String>>,
    obstacle: Option<untra_net::obstacle::Obstacle>,
    /// The capture of the page load, for the `requests` and `console` fields of `--json`.
    session: Option<crate::collect::Session>,
    /// `--show`: the page stays in its window until the owner closes it.
    held: Option<fetchpage::Held>,
}

impl Doc {
    fn content_type(&self) -> &str {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map_or("", |(_, v)| v.as_str())
    }

    /// What is printed without `--dump`: the response bytes, in page mode the rendered HTML.
    fn body(&self) -> &[u8] {
        match (&self.rendered, &self.original) {
            (Some(r), _) => r.as_bytes(),
            (None, Some(o)) => o,
            (None, None) => &[],
        }
    }
}

fn cookies_json(client: &Client) -> String {
    serde_json::Value::Array(crate::cdpctx::all(client.cookies())).to_string()
}

/// Everything `run` shares between the request and the page load.
struct Setup {
    profile: untra_profile::Profile,
    ca_pem: Option<Vec<u8>>,
    timeout: Duration,
}

impl Setup {
    fn builder(&self, a: &Args, page: bool) -> ClientBuilder {
        let mut b = Client::builder(self.profile.clone()).allow_private(a.allow_private);
        if let Some(p) = &self.ca_pem {
            b = b.ca_pem(p.clone());
        }
        for r in &a.resolve {
            b = b.resolve(r.clone());
        }
        if let Some(p) = a.proxy.url.clone() {
            b = b.proxy(p).proxy_bypass(a.proxy.bypass.clone());
        }
        if let Some(d) = &a.session {
            b = b.session_dir(d.clone()).cache_size(untra_net::CACHE_DISK_BYTES);
        } else if page {
            b = b.cache_size(untra_net::CACHE_MEMORY_BYTES);
        }
        // Умолчания как у `run`: без них молчащий сервер или бомба распаковки держали бы процесс.
        b.timeout(self.timeout)
            .connect_timeout(a.connect_timeout.unwrap_or(self.timeout))
            .max_body_bytes(a.max_body_bytes.unwrap_or(crate::MAX_BODY_BYTES))
    }
}

impl Args {
    /// `--eval`, `--screenshot` and a printed `-o x.pdf` without `--dump` or `-o` print only their own result.
    fn quiet(&self) -> bool {
        (self.eval.is_some() || self.shot.is_some() || self.pdf.is_some()) && self.dump.is_none() && self.output.is_none()
    }
}

/// The client of a batch run: one for all URLs (cookies, connection pool, cache), on its own
/// runtime that outlives every request.
struct Shared {
    rt: tokio::runtime::Runtime,
    client: Arc<Client>,
}

/// The content type of a local file, by its extension; an unknown one is HTML, as `run` takes it.
pub fn local_content_type(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "xhtml" | "xht" => "application/xhtml+xml",
        "svg" => "image/svg+xml",
        "xml" => "text/xml",
        "txt" | "md" | "log" | "csv" => "text/plain",
        "json" => "application/json",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => "text/html",
    }
}

pub(crate) fn read_local(path: &std::path::Path, max: u64) -> Result<(&'static str, Vec<u8>), String> {
    use std::io::Read;
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut body = Vec::new();
    std::fs::File::open(path).map_err(err)?.take(max.saturating_add(1)).read_to_end(&mut body).map_err(err)?;
    if body.len() as u64 > max {
        return Err(format!("{}: response body is larger than {max} bytes", path.display()));
    }
    Ok((local_content_type(path), body))
}

/// A file without the engine: its bytes are the response.
fn local_doc(a: &Args, path: &std::path::Path, url: &str) -> Result<Doc, String> {
    let (content_type, body) = read_local(path, a.max_body_bytes.unwrap_or(crate::MAX_BODY_BYTES))?;
    Ok(Doc {
        held: None,
        session: None,
        page: false,
        status: 200,
        url: url.to_string(),
        version: None,
        hops: Vec::new(),
        headers: vec![("content-type".to_string(), content_type.to_string())],
        original: Some(body),
        rendered: None,
        visible: None,
        unprinted: None,
        timed_out: None,
        warnings: Vec::new(),
        eval: None,
        unloaded: Vec::new(),
        cookies: (a.dump == Some(Dump::Cookies)).then(|| "[]".to_string()),
        assets: None,
        obstacle: None,
    })
}

/// Навигация без страницы; отказ по имени в сертификате повторяется на соседнем имени `www`, как у страницы.
async fn navigate(client: &Client, req: FetchRequest) -> Result<FetchResponse, NetError> {
    let cache = req.cache;
    match client.fetch(req).await {
        Err(NetError::CertificateName(m)) => match client.www_redirect(&m).await {
            Some(to) => client.fetch(FetchRequest { cache, ..FetchRequest::navigate(to) }).await,
            None => Err(NetError::CertificateName(m)),
        },
        r => r,
    }
}

fn request_doc(a: &Args, setup: &Setup, url: &str, shared: Option<&Shared>) -> Result<Doc, String> {
    if let Some(path) = &a.local {
        return local_doc(a, path, url);
    }
    let mut req = FetchRequest::navigate(url.to_string());
    if shared.is_some() && a.session.is_none() {
        // A single `fetch` has no cache in the request phase (the page phase gets its own): the
        // shared cache of a batch must not make `auto` answer the request from it or revalidate.
        req.cache = untra_net::CacheMode::Disabled;
    }
    let (resp, client) = match shared {
        Some(s) => {
            let r = s.rt.block_on(navigate(&s.client, req)).map_err(|e| a.proxy.scrub(crate::netloader::error_message(&e)))?;
            (r, s.client.clone())
        }
        None => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            let b = setup.builder(a, false);
            rt.block_on(async {
                let client = b.build()?;
                let r = navigate(&client, req).await;
                r.map(|resp| (resp, Arc::new(client)))
            })
            .map_err(|e| a.proxy.scrub(crate::netloader::error_message(&e)))?
        }
    };
    let obstacle = {
        let urls: Vec<&str> = resp.redirects.iter().map(|r| r.url.as_str()).collect();
        let head = &resp.body[..resp.body.len().min(OBSTACLE_BODY_HEAD)];
        untra_net::obstacle::classify_chain(resp.status, &resp.headers, head, &resp.url, &urls)
    };
    Ok(Doc {
        held: None,
        session: None,
        page: false,
        status: resp.status,
        url: resp.url.to_string(),
        version: Some(resp.version.to_string()),
        hops: resp
            .redirects
            .iter()
            .map(|r| Hop { status: r.status, url: Some(r.url.to_string()), location: Some(r.location.to_string()) })
            .collect(),
        headers: resp.headers.clone(),
        original: Some(resp.body.to_vec()),
        rendered: None,
        visible: None,
        unprinted: None,
        timed_out: None,
        warnings: Vec::new(),
        eval: None,
        unloaded: Vec::new(),
        cookies: (a.dump == Some(Dump::Cookies)).then(|| cookies_json(&client)),
        assets: None,
        obstacle,
    })
}

fn page_doc(a: &Args, setup: &Setup, url: &str, shared: Option<&Shared>, session: Option<crate::collect::Session>) -> Result<Doc, NoDoc> {
    if let Err(e) = untra_page::check_profile(&setup.profile) {
        return Err(format!("page mode is not available for this profile (--no-js loads without it): {e}").into());
    }
    let want = fetchpage::Want {
        wait_until: a.wait_until.unwrap_or(WaitUntil::Load),
        selector: a.selector.clone(),
        eval: a.eval.clone(),
        init: a.init.clone(),
        isolated: a.isolated,
        shot: a.shot.as_ref().map(|s| Shot { path: s.path.clone(), format: s.format, full_page: s.full_page }),
        rendered: match a.dump {
            Some(d) => matches!(d, Dump::Conv(_)),
            None => a.json || !a.quiet(),
        },
        visible: a.dump.is_some_and(Dump::is_reading),
        pdf: a.pdf.clone(),
        cookies: a.dump == Some(Dump::Cookies),
        timeout: setup.timeout,
        capture: session.as_ref().map(crate::collect::Session::tap),
        save_page: a.collect.save_page.clone(),
        output: a.output.as_deref().or(a.pdf.as_deref()).or(a.shot.as_ref().map(|s| s.path.as_path())).map(|p| p.display().to_string()),
    };
    let loader = match shared {
        Some(s) => crate::netloader::NetLoader::with_client(s.client.clone()),
        None => crate::netloader::NetLoader::start(setup.builder(a, true)),
    }
    .map_err(|e| a.proxy.scrub(e))?;
    let max = a.max_body_bytes.unwrap_or(crate::MAX_BODY_BYTES);
    let local = a.local.as_deref().map(|p| read_local(p, max)).transpose()?;
    let show = a.show.then(|| crate::show::Show::start(Some(&setup.profile))).transpose().map_err(NoDoc::NoWindow)?;
    let (l, held) = fetchpage::load(loader, Arc::new(setup.profile.clone()), url.to_string(), local, want, show).map_err(|e| a.proxy.scrub(e))?;
    Ok(Doc {
        page: true,
        status: l.status,
        url: l.url,
        version: None,
        hops: l.redirect_statuses.into_iter().map(|status| Hop { status, url: None, location: None }).collect(),
        headers: l.headers,
        original: l.original,
        rendered: l.rendered,
        visible: l.visible,
        unprinted: l.unprinted,
        timed_out: l.timed_out,
        warnings: l.warnings,
        eval: l.eval,
        unloaded: l.unloaded,
        cookies: l.cookies,
        assets: Some(l.assets),
        obstacle: l.obstacle,
        session,
        held,
    })
}

/// Содержимое для `--dump`; ошибка (бинарное тело) — сообщение и код 1 после вывода метаданных.
fn dump_bytes(d: &Doc, kind: Dump) -> Result<Vec<u8>, String> {
    match kind {
        Dump::Conv(f) => {
            let base = crate::parse_url(&d.url).map_err(|e| format!("{}: {e}", d.url))?;
            let rendered = d.visible.as_ref().filter(|_| kind.is_reading()).or(d.rendered.as_ref());
            let text = match (rendered, &d.original) {
                (Some(r), _) => untra_mcp::dump(r.as_bytes(), "text/html; charset=utf-8", &base, f),
                (None, Some(o)) => untra_mcp::dump(o, d.content_type(), &base, f),
                (None, None) => Err("the document body is not available".to_string()),
            };
            text.map(String::into_bytes)
        }
        Dump::Original => d.original.clone().ok_or_else(|| "the original body is not available (streamed or evicted from the network log)".to_string()),
        Dump::Cookies => d.cookies.clone().map(String::into_bytes).ok_or_else(|| "no cookie jar".to_string()),
        Dump::Assets => d.assets.as_ref().map(|v| v.join("\n").into_bytes()).ok_or_else(|| "--dump assets needs page mode".to_string()),
    }
}

/// Profile, CA and timeout of the run.
fn setup(a: &Args) -> Result<Setup, String> {
    let read = |p: &PathBuf| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    Ok(Setup {
        profile: a.profile.load()?.0,
        ca_pem: a.ca_file.as_ref().map(read).transpose()?,
        timeout: a.timeout.unwrap_or(Duration::from_millis(crate::TIMEOUT_MS)),
    })
}

/// The capture of the run: of a page load only, when a file or the `--json` line needs it.
fn capture(a: &Args) -> Result<Option<crate::collect::Capture>, String> {
    let needed = a.mode == Mode::Page && (a.json || a.collect.any());
    needed.then(|| crate::collect::Capture::start(&a.collect, a.json)).transpose()
}

/// Loads `url` as the mode says.
/// Why there is no document.
enum NoDoc {
    Failed(String),
    /// `--show` and the display did not open a window: exit code 2.
    NoWindow(String),
}

impl From<String> for NoDoc {
    fn from(e: String) -> NoDoc {
        NoDoc::Failed(e)
    }
}

fn fetch_doc(a: &Args, setup: &Setup, url: &str, shared: Option<&Shared>, session: Option<crate::collect::Session>) -> Result<Doc, NoDoc> {
    Ok(match a.mode {
        Mode::Request => request_doc(a, setup, url, shared)?,
        Mode::Page => page_doc(a, setup, url, shared, session)?,
    })
}

/// The same file by any of its names. A hard link is seen on Unix only: on Windows the file number
/// needs an unstable std API or a new dependency.
pub(crate) fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((std::fs::metadata(a), std::fs::metadata(b)), (Ok(a), Ok(b)) if (a.dev(), a.ino()) == (b.dev(), b.ino()))
    }
    #[cfg(not(unix))]
    {
        matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
    }
}

fn run(a: Args) -> Result<ExitCode, String> {
    let setup = setup(&a)?;
    let mut capture = crate::collect::Guard::new(capture(&a)?);
    let resp = match fetch_doc(&a, &setup, &a.url, None, capture.0.as_ref().map(|c| c.session())) {
        Ok(d) => d,
        Err(NoDoc::Failed(e)) => return Err(e),
        Err(NoDoc::NoWindow(e)) => {
            eprintln!("untra fetch: {e}");
            return Ok(ExitCode::from(2));
        }
    };
    let code = output(&a, &resp, None)?;
    if let Some(h) = resp.held {
        // The result is out before the wait: the caller may read it from a pipe.
        let _ = std::io::stdout().flush();
        h.wait();
    }
    capture.0.take().map_or(Ok(()), |c| c.finish(crate::collect::CLOSED))?;
    Ok(code)
}

/// A loaded page that gave the reader nothing: what is known of it and what to try next. An error
/// page and an obstacle have said their own. A repeat is advised only with a wait that is stricter
/// than the one that has just ended, so that the advice does not go in a circle.
fn empty_page(a: &Args, d: &Doc, dump: &[u8]) -> Option<String> {
    let reading = d.rendered.is_some() && a.dump.is_some_and(Dump::is_reading);
    if !reading || !dump.trim_ascii().is_empty() || d.status >= 400 || d.obstacle.is_some() {
        return None;
    }
    let what = if a.selector.is_some() { "the --selector element" } else { "the page" };
    let state = match &d.unprinted {
        Some(seen) if !seen.is_empty() => {
            // A picture waits for the same event: after an expired wait it needs a shorter one.
            let wait = if d.timed_out.is_some() { " --wait-until domcontentloaded" } else { "" };
            return Some(format!("{what} has no text to print; on the screen but not in the output: {}; see it with --screenshot <file>{wait}", seen.join(", ")));
        }
        Some(_) => format!("{what} has no visible text"),
        None => "the output is empty".to_string(),
    };
    let part = if a.selector.is_some() { "a --selector <css> of the part that must have it" } else { "--selector <css> of what must appear" };
    Some(match a.wait_until.unwrap_or(WaitUntil::Load) {
        _ if d.timed_out.is_some() => format!("{state} by the end of the wait: repeat with {part} and a longer --timeout, or see the markup with --dump html"),
        WaitUntil::DomContentLoaded | WaitUntil::Load => {
            format!("{state} yet: it may be drawn after the load; repeat with --wait-until networkidle0 (networkidle2 if the page never stops loading), or {part}")
        }
        WaitUntil::NetworkIdle2 => format!("{state} yet: up to 2 requests may still run; repeat with --wait-until networkidle0, or {part}"),
        WaitUntil::NetworkIdle0 => format!("{state}: repeat with {part}, or see the markup with --dump html"),
    })
}

/// Prints the response: headers and obstacle to stderr, the body or the JSON line to stdout.
fn output(a: &Args, resp: &Doc, tag: Option<(&str, usize)>) -> Result<ExitCode, String> {
    if a.headers {
        let mut err = std::io::stderr().lock();
        for h in &resp.hops {
            match (&h.url, &h.location) {
                (Some(u), Some(l)) => {
                    let _ = writeln!(err, "< {} {} -> {}", h.status, crate::proxy::scrub_userinfo(u), crate::proxy::scrub_header("location", l));
                }
                _ => {
                    let _ = writeln!(err, "< {}", h.status);
                }
            }
        }
        match &resp.version {
            Some(v) => {
                let _ = writeln!(err, "{v} {}", resp.status);
            }
            None => {
                let _ = writeln!(err, "{}", resp.status);
            }
        }
        for (n, v) in &resp.headers {
            let _ = writeln!(err, "{n}: {}", crate::proxy::scrub_userinfo(&crate::proxy::scrub_header(n, v)));
        }
    }
    if let Some(o) = &resp.obstacle {
        eprintln!("untra: {}", obstacle_line(o));
    }
    let dump = a.dump.map(|k| dump_bytes(resp, k));
    let dump_error = dump.as_ref().and_then(|d| d.as_ref().err().cloned());
    if let Some(e) = &dump_error {
        eprintln!("untra: --dump: {e}");
    }
    let empty = dump.as_ref().and_then(|d| d.as_ref().ok()).and_then(|d| empty_page(a, resp, d));
    let warnings: Vec<&String> = resp.warnings.iter().chain(&empty).collect();
    // The shorter wait is no help to a reader who got nothing: the warning has the next step.
    let timed_out = resp.timed_out.as_ref().map(|e| match &empty {
        None => format!("{e}; the document itself is ready and was read as it is: {}", fetchpage::READY_ADVICE),
        Some(_) => format!("{e}; the document itself is ready and was read as it is"),
    });
    for w in timed_out.iter().chain(warnings.iter().copied()).chain(&untra_mcp::unloaded_line(&resp.unloaded)) {
        eprintln!("untra: {w}");
    }
    let mut ok = resp.status < 400 && dump_error.is_none() && resp.timed_out.is_none();
    let payload: Option<&[u8]> = match &dump {
        Some(Ok(t)) => Some(t),
        Some(Err(_)) => None,
        None if a.quiet() => None,
        None => Some(resp.body()),
    };
    let body = resp.body();
    if a.json {
        // Одна строка JSON на stdout: метаданные и тело (текстом, если это UTF-8; иначе `body`
        // — null и `binary` — true). С `-o` тело — только в файле.
        let body_text = if a.output.is_some() { None } else { std::str::from_utf8(body).ok() };
        let mut v = serde_json::json!({
            "status": resp.status,
            "url": resp.url,
            "mode": if resp.page { "page" } else { "request" },
            "version": resp.version,
            "redirects": resp.hops.iter().map(|r| serde_json::json!({"status": r.status, "url": r.url, "location": r.location})).collect::<Vec<_>>(),
            "headers": resp.headers.iter().map(|(n, v)| [n, v]).collect::<Vec<_>>(),
            "bytes": resp.original.as_ref().map_or(body.len(), Vec::len),
            "body": body_text,
        });
        if let Some(d) = &dump {
            v["dump"] = serde_json::Value::Null;
            match d {
                Err(e) => v["dump_error"] = serde_json::json!(e),
                // With `-o` the bytes are in the file, whatever their encoding.
                Ok(_) if a.output.is_some() => {}
                Ok(b) => match std::str::from_utf8(b) {
                    Ok(t) => v["dump"] = serde_json::json!(t),
                    Err(_) => {
                        let e = "the dump is not valid UTF-8; run without --json or with -o";
                        eprintln!("untra: --dump: {e}");
                        v["dump_error"] = serde_json::json!(e);
                        ok = false;
                    }
                },
            }
        }
        if let Some(e) = &resp.eval {
            v["eval"] = serde_json::from_str(e).unwrap_or_else(|_| serde_json::json!(e));
        }
        if !resp.unloaded.is_empty() {
            v["unloaded"] = untra_mcp::unloaded_json(&resp.unloaded);
        }
        if let Some(s) = &resp.session {
            s.json(&mut v);
        }
        if let Some(o) = &resp.obstacle {
            v["obstacle"] = untra_mcp::obstacle_json(o, None);
        }
        if let Some(e) = &timed_out {
            v["error"] = serde_json::json!(e);
        }
        if !warnings.is_empty() {
            v["warnings"] = serde_json::json!(warnings);
        }
        if a.output.is_none() && body_text.is_none() {
            v["binary"] = serde_json::json!(true);
        }
        if let (Some(p), Some(b)) = (&a.output, payload) {
            std::fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        match tag {
            Some((input, index)) => {
                v["input"] = serde_json::json!(input);
                v["index"] = serde_json::json!(index);
                fetchbatch::emit(&v).map_err(|e| format!("stdout: {e}"))?;
            }
            None => println!("{v}"),
        }
        return Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    }
    if let Some(b) = payload {
        match &a.output {
            Some(p) => std::fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))?,
            None => {
                // `original` is the bytes as received: nothing is appended.
                let newline = a.dump.is_some_and(|d| d != Dump::Original) && !b.ends_with(b"\n") && !b.is_empty();
                let mut out = std::io::stdout().lock();
                out.write_all(b)
                    .and_then(|_| if newline { out.write_all(b"\n") } else { Ok(()) })
                    .and_then(|_| out.flush())
                    .map_err(|e| format!("stdout: {e}"))?;
            }
        }
    }
    if let Some(e) = &resp.eval {
        println!("{e}");
    }
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By the text alone, so the Windows forms are checked on any system.
    #[test]
    fn what_is_a_path_and_what_is_an_address() {
        for path in ["./a", "../a", "/x", "\\x", "\\\\server\\share", "~/x", "C:\\x", "c:/x", ".hidden", "docs/page.html", "dir/file", "dir\\page"] {
            assert!(looks_like_path(path), "{path}");
        }
        for address in ["page.html", "example.com", "example.com/docs/a.html", "example.com\\a", "localhost/a", "LOCALHOST", "intranet:8080/a", "[::1]/a", "bob:pw@host/a"] {
            assert!(!looks_like_path(address), "{address}");
        }
        assert_eq!(missing_file_name("page.html").as_deref(), Some("page.html"));
        assert!(["example.com", "a.com/page.html", "https://page.html", "localhost"].iter().all(|s| missing_file_name(s).is_none()));
    }
}
