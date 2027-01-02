//! `untra fetch` in page mode: the document is loaded by the page engine (`FullPage`, the same
//! page the MCP server drives), then waited for, queried and captured from outside. Everything
//! read back (rendered HTML, selector presence) runs in an isolated world, so the page sees
//! nothing new; only `--eval` runs in the page's own world, as the user asked.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

use untra_mcp::{CapturePage, Navigated, PageBackend};
use untra_page::{
    Destination, FaviconHistory, FrameId, Lifecycle, NetWatch, PrintParams, Remote, RemoteError, RemoteOptions, Reply, Request, ResourceLoader, Response, SNAPSHOT_MAX_DEPTH, SNAPSHOT_MAX_NODES, ScreenshotFormat,
    ScreenshotParams, StorageNamespace, Tainting, Url, WebSocketCommands, WebSocketEvents, WebSocketRequest,
};
use untra_profile::Profile;

use crate::{fullpage::{Followed, FullPage}, netloader::NetLoader, show::{Show, Sight}};

/// Poll step between page-loop pumps while waiting.
const STEP: Duration = Duration::from_millis(10);
/// Stack of the page thread: V8 and deep trees (as the MCP page thread).
const STACK: usize = 64 << 20;
/// JPEG quality of `--screenshot` (as the MCP `screenshot` tool default).
const JPEG_QUALITY: u8 = 80;

/// `--wait-until`: which document event ends the load wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitUntil {
    DomContentLoaded,
    Load,
    /// No more than 2 network requests for 500 ms (Blink `networkAlmostIdle`).
    NetworkIdle2,
    /// No network requests for 500 ms (Blink `networkIdle`).
    NetworkIdle0,
}

impl WaitUntil {
    pub fn parse(s: &str) -> Option<WaitUntil> {
        match s {
            "domcontentloaded" => Some(WaitUntil::DomContentLoaded),
            "load" => Some(WaitUntil::Load),
            "networkidle2" => Some(WaitUntil::NetworkIdle2),
            "networkidle0" => Some(WaitUntil::NetworkIdle0),
            _ => None,
        }
    }

    fn event(self) -> Lifecycle {
        match self {
            WaitUntil::DomContentLoaded => Lifecycle::DomContentLoaded,
            WaitUntil::Load => Lifecycle::Load,
            WaitUntil::NetworkIdle2 => Lifecycle::NetworkAlmostIdle,
            WaitUntil::NetworkIdle0 => Lifecycle::NetworkIdle,
        }
    }

    fn name(self) -> &'static str {
        match self {
            WaitUntil::DomContentLoaded => "domcontentloaded",
            WaitUntil::Load => "load",
            WaitUntil::NetworkIdle2 => "networkidle2",
            WaitUntil::NetworkIdle0 => "networkidle0",
        }
    }
}

/// `--format` of `--screenshot`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotFormat {
    Png,
    Jpeg,
    Webp,
}

impl ShotFormat {
    pub fn parse(s: &str) -> Option<ShotFormat> {
        match s {
            "png" => Some(ShotFormat::Png),
            "jpeg" | "jpg" => Some(ShotFormat::Jpeg),
            "webp" => Some(ShotFormat::Webp),
            _ => None,
        }
    }

    /// Format by file extension; none or unknown — `None`.
    pub fn from_path(p: &Path) -> Option<ShotFormat> {
        ShotFormat::parse(&p.extension()?.to_str()?.to_ascii_lowercase())
    }
}

/// `--screenshot <file>` with `--full-page`.
pub struct Shot {
    pub path: PathBuf,
    pub format: ShotFormat,
    pub full_page: bool,
}

/// What to do with the loaded page.
pub struct Want {
    pub wait_until: WaitUntil,
    pub selector: Option<String>,
    pub eval: Option<String>,
    /// Scripts run in every document of the page before its own.
    pub init: Vec<String>,
    /// `--eval` in the isolated world instead of the page's.
    pub isolated: bool,
    pub shot: Option<Shot>,
    /// Print the page to this file, as `Page.printToPDF` with its defaults.
    pub pdf: Option<PathBuf>,
    /// Serialize the rendered DOM (the selected element with `--selector`).
    pub rendered: bool,
    /// Also read the page without its hidden parts (`--dump text|markdown`).
    pub visible: bool,
    /// Read the cookie jar after the page ran.
    pub cookies: bool,
    /// Wait limit counted from the start of the load.
    pub timeout: Duration,
    /// Watch the page in a window (`--show`).
    pub show: bool,
    /// The capture of this load: its journal and the reader of the console.
    pub capture: Option<crate::collect::Tap>,
    /// `--save-page`: the directory for the document and its resources.
    pub save_page: Option<PathBuf>,
    /// The output file asked for: named in the advice when the response is not a page.
    pub output: Option<String>,
}

/// The loaded page as seen from outside.
pub struct Loaded {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub redirect_statuses: Vec<u16>,
    /// Response bytes of the document as the network delivered them (after decompression).
    pub original: Option<Vec<u8>>,
    pub rendered: Option<String>,
    /// HTML of what the page shows, for text and markdown (`visible.rs`).
    pub visible: Option<String>,
    /// With `visible` without text: what is on the screen instead of it (`visible::unprinted`).
    pub unprinted: Option<Vec<&'static str>>,
    /// The load wait expired with the document parsed: this is what was there by then.
    pub timed_out: Option<String>,
    /// What the reader of the output has to know about it.
    pub warnings: Vec<String>,
    /// `--eval` value as JSON text.
    pub eval: Option<String>,
    /// What the screenshot did not wait for: kind and URL.
    pub unloaded: Vec<(String, String)>,
    /// Cookie jar as a JSON array.
    pub cookies: Option<String>,
    /// Subresource URLs the page requested, in order, without repeats.
    pub assets: Vec<String>,
    pub obstacle: Option<untra_net::obstacle::Obstacle>,
}

/// The document of a local file in place of the network; everything else the page asks for goes to
/// the network loader (which refuses `file:`, as `untra run` does).
struct LocalDocument {
    net: Arc<NetLoader>,
    url: Url,
    content_type: &'static str,
    body: Vec<u8>,
}

impl ResourceLoader for LocalDocument {
    fn start(&self, request: Request, reply: Reply) {
        if request.destination != Destination::Document || request.url != self.url || request.method != "GET" {
            return self.net.start(request, reply);
        }
        reply.send(Ok(Response {
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), self.content_type.to_string())],
            body: self.body.clone(),
            url: request.url,
            redirects: Vec::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }

    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        self.net.websocket(request, events)
    }

    fn net_watch(&self, watch: &NetWatch) {
        self.net.net_watch(watch);
    }
}

/// The type and bytes of a local file, served as the document at the target URL.
pub type LocalFile = Option<(&'static str, Vec<u8>)>;

/// A loaded page that lives on in its window (`--show`); dropping it closes the window.
pub struct Held {
    show: Option<Show>,
    page: Option<JoinHandle<()>>,
}

impl Held {
    /// Waits until the window is closed.
    pub fn wait(mut self) {
        if let Some(s) = self.show.take() {
            s.wait();
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // The page leaves its loop once the viewer is gone.
        drop(self.show.take());
        if let Some(t) = self.page.take() {
            let _ = t.join();
        }
    }
}

/// Loads `url` in the engine on a page thread and carries out `want`.
pub fn load(loader: NetLoader, profile: Arc<Profile>, url: String, local: LocalFile, want: Want) -> Result<(Loaded, Option<Held>), String> {
    const CRASHED: &str = "the page crashed (internal error)";
    let thread = std::thread::Builder::new().name("untra-fetch-page".into()).stack_size(STACK);
    if !want.show {
        let worker = thread.spawn(move || run(loader, profile, &url, local, want, None).map(|(l, _)| l)).map_err(|e| e.to_string())?;
        return worker.join().unwrap_or_else(|_| Err(CRASHED.into())).map(|l| (l, None));
    }
    let show = Show::start(Some(&profile));
    let tab = show.hub().register();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let page = thread
        .spawn(move || {
            let sight = tab.sight();
            let collected = want.capture.clone();
            match run(loader, profile, &url, local, want, Some(sight.clone())) {
                Ok((loaded, mut page)) => {
                    let _ = tx.send(Ok(loaded));
                    sight.hold(|| {
                        page.pump(STEP);
                        read_console(&mut page, collected.as_ref());
                        page.next_work()
                    });
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let held = Held { show: Some(show), page: Some(page) };
    let loaded = rx.recv().unwrap_or_else(|_| Err(CRASHED.into()))?;
    Ok((loaded, Some(held)))
}

/// What came instead of a page, and how to save it. The URL is printed without its userinfo; the
/// name from the server is cut to what is safe to paste into any shell.
fn not_a_page(url: &Url, headers: &[(String, String)], output: Option<&str>) -> String {
    let header = |name: &str| headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
    let printable = |s: &str| s.chars().filter(|c| !c.is_control()).take(100).collect::<String>();
    let mime = printable(header("content-type").and_then(|v| v.split(';').next()).unwrap_or_default().trim());
    let disposition = header("content-disposition");
    let attachment = disposition.and_then(|d| d.split(';').next()).is_some_and(|t| t.trim().eq_ignore_ascii_case("attachment"));
    let mut url = url.clone();
    // A URL that cannot have userinfo (`file:`) refuses the change.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let name = printable(&crate::netloader::suggested_filename(disposition, url.as_str()));
    let mut what = if mime.is_empty() { "a response of no declared type".to_string() } else { mime };
    if attachment {
        what.push_str(", an attachment");
    }
    if disposition.is_some_and(|d| d.to_ascii_lowercase().contains("filename")) {
        what.push_str(&format!(", file name '{name}'"));
    }
    let file = match output {
        Some(path) if path.contains(' ') => format!("\"{path}\""),
        Some(path) => path.to_string(),
        None => {
            let safe: String = name.chars().map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
            if safe.starts_with('-') { format!("_{safe}") } else { safe }
        }
    };
    // `--no-js -o` converts to text and markdown by these names.
    let lower = file.to_ascii_lowercase();
    let keep = if [".txt", ".md", ".markdown"].iter().any(|e| lower.ends_with(e)) { " --dump original" } else { "" };
    format!("{url}: not a page: {what}\nto save the response as received, repeat with: --no-js{keep} -o {file}")
}

fn timed_out(what: &str, timeout: Duration) -> String {
    format!("timed out after {} ms waiting for {what}", timeout.as_millis())
}

/// The next step when the document was ready and the rest of the load was not.
pub const READY_ADVICE: &str = "--wait-until domcontentloaded does not wait for the rest";

/// The number of the first element that matches `selector` (a JS literal) in the page snapshot.
fn selected(page: &mut FullPage, world: untra_page::ContextId, selector: &str) -> Result<Option<u32>, String> {
    let opts = RemoteOptions { await_promise: false, return_by_value: false, group: None };
    page.with_page(|p| match p.evaluate_remote(world, &format!("document.querySelector({selector})"), &opts) {
        Ok(Remote::Object(o)) => {
            let id = p.remote_backend_node_id(o.handle);
            p.release(o.handle);
            id.map(Some)
        }
        Ok(_) => Ok(None),
        Err(RemoteError::Failed(e)) => Err(e),
        Err(RemoteError::Thrown(t)) => Err(t.text),
    })?
}

/// One pump of the page loop, not shorter than [`STEP`] (the loop sleeps when it has nothing to do).
fn tick(page: &mut FullPage) {
    let t = Instant::now();
    page.pump(STEP);
    if let Some(rest) = STEP.checked_sub(t.elapsed()) {
        std::thread::sleep(rest);
    }
}

/// Takes the new console messages of the page into the capture.
fn read_console(page: &mut FullPage, tap: Option<&crate::collect::Tap>) {
    if let Some(t) = tap {
        let _ = page.with_page(|p| t.read(p));
    }
}

fn world(page: &mut FullPage) -> Result<untra_page::ContextId, String> {
    page.with_page(|p| {
        let frame = p.main_frame();
        p.create_isolated_world(frame, "untra-internal", false)
    })?
}

fn eval_in(page: &mut FullPage, world: untra_page::ContextId, src: &str) -> Result<String, String> {
    match page.with_page(|p| p.evaluate_json_in_world(world, src, false))?? {
        untra_page::Evaluated::Json(j) => Ok(j),
        untra_page::Evaluated::Opaque(d) => Err(d),
    }
}

/// In the refusal of a response that Chrome saves to a file.
const DOWNLOAD: &str = "downloads are not supported";

/// In the refusal of an address that the engine does not load.
const SCHEME: &str = "unsupported scheme: ";

/// In the `--eval` error of a promise that is still pending.
const UNSETTLED: &str = "Promise was not settled";

/// A navigation error for the user: a response that is not a page is named with the way to save it.
fn refused(e: String, url: &Url, headers: &[(String, String)], want: &Want) -> String {
    // The two refusals of `untra_page` for a response it does not show as a document.
    if !e.contains(DOWNLOAD) && !e.contains("unsupported document type") {
        return e;
    }
    not_a_page(url, headers, want.output.as_deref())
}

/// The document `fetch` is at.
struct Visit {
    nav: Navigated,
    /// Lifecycle events of its main frame so far.
    seen: Vec<Lifecycle>,
    /// Its address, if the page went there itself.
    went: Option<String>,
    /// What the pages asked for and did not get, staying where they were.
    stays: Vec<String>,
}

impl Visit {
    /// Notes `what` once: a page may ask for the same again and again.
    fn stay(&mut self, what: String) {
        if !self.stays.contains(&what) {
            self.stays.push(what);
        }
    }

    /// `e` with the address the page went to by itself.
    fn error(&self, e: String) -> String {
        match &self.went {
            Some(url) => format!("the page went to {url}: {e}"),
            None => e,
        }
    }
}

/// Carries out the navigation the page has started itself, if any, within `deadline`; `true` — a new document.
fn go_on(page: &mut FullPage, at: &mut Visit, loader: &NetLoader, want: &Want, deadline: Instant) -> Result<bool, String> {
    while let Some(Followed { url, result }) = page.follow_requested(Some(deadline.saturating_duration_since(Instant::now()))) {
        let went = crate::proxy::scrub_userinfo(url.as_str());
        match result {
            Ok(Some((nav, life))) => {
                let seen = life.into_iter().filter(|e| e.frame == FrameId::MAIN.get()).map(|e| e.kind).collect();
                *at = Visit { nav, seen, went: Some(went), stays: std::mem::take(&mut at.stays) };
                return Ok(true);
            }
            // A response without a document (204): the page stays.
            Ok(None) => {}
            Err(e) if e.starts_with(crate::gate::STAYS) && e.contains(DOWNLOAD) => at.stay(format!("the page stays, it started a download: {}", refused(e, &url, &loader.document_headers(), want))),
            // An address for another program (`mailto:`): Chrome stays too. A web address may not lead to a file.
            Err(e) if e.starts_with(untra_mcp::PAGE_KEPT) && e.contains(SCHEME) && !e.contains("unsupported scheme: file") => {
                at.stay(format!("the page stays, it asked for an address that is not opened here: {went}"));
            }
            Err(_) if Instant::now() >= deadline => return Err(format!("the page went to {went}: {}", timed_out("the document", want.timeout))),
            Err(e) => return Err(format!("the page went to {went}: {}", refused(e, &url, &loader.document_headers(), want))),
        }
    }
    Ok(false)
}

/// Waits for the document event and `--selector`; following the page where it goes by itself meanwhile: the waits
/// start over in the new document. Returns the error of an expired wait after which the document can still be read, and
/// the isolated world for reading.
fn settle(
    page: &mut FullPage,
    at: &mut Visit,
    loader: &NetLoader,
    want: &Want,
    deadline: Instant,
) -> Result<(Option<String>, Option<untra_page::ContextId>), String> {
    // The idle events come from the page's own network accounting.
    let need = want.wait_until.event();
    let probe = want.selector.as_ref().map(|s| format!("document.querySelector({})!==null", serde_json::to_string(s).unwrap_or_default()));
    let (mut late, mut iso) = (None, None);
    loop {
        at.seen.extend(page.take_lifecycle().into_iter().filter(|e| e.frame == FrameId::MAIN).map(|e| e.kind));
        if late.is_none() && go_on(page, at, loader, want, deadline)? {
            iso = None;
            continue;
        }
        if late.is_none() && !at.seen.contains(&need) {
            if Instant::now() < deadline {
                tick(page);
                read_console(page, want.capture.as_ref());
                continue;
            }
            let error = at.error(timed_out(&format!("--wait-until {}", want.wait_until.name()), want.timeout));
            if !at.seen.contains(&Lifecycle::DomContentLoaded) {
                return Err(error);
            }
            // A script or a picture was asked for the page as it is after the wait: only reading goes on.
            if want.eval.is_some() || want.shot.is_some() || want.pdf.is_some() {
                return Err(format!("{error}; the document itself is ready: {READY_ADVICE}"));
            }
            late = Some(error);
        }
        if iso.is_none() && (want.selector.is_some() || want.rendered) {
            iso = Some(world(page)?);
        }
        let (Some(sel), Some(probe), Some(w)) = (&want.selector, &probe, iso) else { return Ok((late, iso)) };
        if eval_in(page, w, probe).map_err(|e| format!("--selector: {e}"))? == "true" {
            return Ok((late, iso));
        }
        if Instant::now() >= deadline {
            let what = match &late {
                Some(_) => format!("--wait-until {} and for --selector {sel}: the document itself is ready, the element is not in it", want.wait_until.name()),
                None => format!("--selector {sel}"),
            };
            return Err(at.error(timed_out(&what, want.timeout)));
        }
        tick(page);
        read_console(page, want.capture.as_ref());
    }
}

fn run(loader: NetLoader, profile: Arc<Profile>, url: &str, local: LocalFile, mut want: Want, sight: Option<Sight>) -> Result<(Loaded, FullPage), String> {
    untra_page::init(untra_page::InitOptions { stress_gc: false });
    let loader = Arc::new(loader);
    let storage = StorageNamespace::with_backend(crate::mcp::open_storage(None));
    let target = crate::parse_url(url)?;
    let local_type = local.as_ref().map(|(content_type, _)| *content_type);
    let (history, watchdog) = (FaviconHistory::default(), Some(untra_page::SCRIPT_TIMEOUT));
    let mut page = match local {
        None => FullPage::new(loader.clone(), storage, history, profile, watchdog),
        Some((content_type, body)) => {
            let cookies = loader.cookie_store();
            let document = LocalDocument { net: loader.clone(), url: target.clone(), content_type, body };
            FullPage::with_parts(Arc::new(document), cookies, storage, history, profile, watchdog)
        }
    };
    page.set_sight(sight);
    // The journal keeps response bodies: `original` and non-HTML documents read them.
    page.set_keep_bodies(true);
    if let Some(t) = &want.capture {
        page.capture_to(t.clone());
    }
    for source in &want.init {
        page.add_init_script(source, false)?;
    }
    let deadline = Instant::now() + want.timeout;
    let nav = page.navigate(&target, Duration::from_millis(50)).map_err(|e| {
        let headers = match local_type {
            Some(t) => vec![("content-type".to_string(), t.to_string())],
            None => loader.document_headers(),
        };
        refused(e, &target, &headers, &want)
    })?;

    read_console(&mut page, want.capture.as_ref());
    let mut at = Visit { nav, seen: Vec::new(), went: None, stays: Vec::new() };
    let (mut late, mut iso) = settle(&mut page, &mut at, &loader, &want, deadline)?;
    let eval = match want.eval.clone() {
        Some(src) => {
            let result = if want.isolated { page.evaluate_isolated(&src, true) } else { page.evaluate(&src, true) };
            read_console(&mut page, want.capture.as_ref());
            let value = match result {
                Ok(untra_mcp::Evaluated::Json(j)) => Ok(j),
                // The label of the value's type: the string "undefined" comes as JSON.
                Ok(untra_mcp::Evaluated::Opaque(d)) if d == "undefined" => Ok("null".to_string()),
                Ok(untra_mcp::Evaluated::Opaque(d)) => return Err(format!("--eval: the result is not JSON-serializable ({d})")),
                // The script may be waiting for the page to go.
                Err(e) if e.starts_with(UNSETTLED) => Err(format!("--eval: {e}")),
                Err(e) => return Err(format!("--eval: {e}")),
            };
            let busy = page.run_ready(deadline.saturating_duration_since(Instant::now()));
            read_console(&mut page, want.capture.as_ref());
            if busy {
                at.stay("--timeout ended with the page still busy after --eval: a navigation the script started may be missing".to_string());
            }
            if go_on(&mut page, &mut at, &loader, &want, deadline)? {
                // The element was found before the script; the next document need not have it.
                if let Some(s) = want.selector.take() {
                    at.stay(format!("the page went on after --eval: --selector {s} was found before that, the output is the whole new page"));
                }
                (late, iso) = settle(&mut page, &mut at, &loader, &want, deadline)?;
                Some(value.unwrap_or_else(|e| {
                    at.stay(format!("{e}; the page went on, the value is null"));
                    "null".to_string()
                }))
            } else {
                Some(value?)
            }
        }
        None => None,
    };
    let selector_literal = want.selector.as_ref().map(|s| serde_json::to_string(s).unwrap_or_default());
    let Visit { nav, stays: mut warnings, .. } = at;

    let mut unloaded = Vec::new();
    if let Some(s) = &want.shot {
        let format = match s.format {
            ShotFormat::Png => ScreenshotFormat::Png,
            ShotFormat::Jpeg => ScreenshotFormat::Jpeg { quality: JPEG_QUALITY },
            ShotFormat::Webp => return Err("--screenshot: webp encoding is not supported by this engine (use png or jpeg)".into()),
        };
        let params = ScreenshotParams { format, capture_beyond_viewport: s.full_page, ..ScreenshotParams::default() };
        let bytes = page.screenshot(params).map_err(|e| format!("--screenshot: {e}"))?;
        unloaded = page.unloaded();
        std::fs::write(&s.path, bytes).map_err(|e| format!("{}: {e}", s.path.display()))?;
    }

    if let Some(path) = &want.pdf {
        let bytes = page.print_pdf(PrintParams::default()).map_err(|e| format!("-o {}: {e}", path.display()))?;
        std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }

    let content_type = page.with_page(|p| p.content_type().to_string())?;
    let html = matches!(content_type.as_str(), "text/html" | "application/xhtml+xml");
    let rendered = match (want.rendered && html, iso) {
        (true, Some(w)) => {
            let src = match &selector_literal {
                Some(lit) => format!("(()=>{{const e=document.querySelector({lit});return e===null?null:e.outerHTML}})()"),
                None => "(()=>{const d=document,t=d.doctype;return (t?'<!DOCTYPE '+t.name+'>':'')+d.documentElement.outerHTML})()".to_string(),
            };
            let json = eval_in(&mut page, w, &src).map_err(|e| format!("rendered HTML: {e}"))?;
            let html: Option<String> = serde_json::from_str(&json).map_err(|e| format!("rendered HTML: {e}"))?;
            Some(html.ok_or("--selector: the element is gone after the wait")?)
        }
        _ => None,
    };

    let mut unprinted = None;
    let visible = if want.visible && rendered.is_some() {
        let only = match (&selector_literal, iso) {
            (Some(lit), Some(w)) => Some(selected(&mut page, w, lit).map_err(|e| format!("--selector: {e}"))?.ok_or("--selector: the element is gone after the wait")?),
            _ => None,
        };
        let tree = page.with_page(|p| p.snapshot_refs())?;
        // Nothing is lost silently: what the snapshot cannot give is converted from the whole markup.
        if tree.truncated {
            warnings.push(format!(
                "the page is over the limits of a snapshot ({SNAPSHOT_MAX_NODES} nodes, {SNAPSHOT_MAX_DEPTH} levels): printed from the markup, with the parts hidden by styles and without shadow DOM and frames"
            ));
            None
        } else {
            let html = crate::visible::html(&tree.nodes, only);
            if html.is_some() {
                unprinted = page.with_page(|p| {
                    let mut drawn = |id| p.node_box_model(id).is_ok_and(|b| b.width > 1 && b.height > 1);
                    crate::visible::unprinted(&tree.nodes, only, &mut drawn)
                })?;
            } else {
                warnings.push("the --selector element is not visible on the page: printed as it is in the markup".to_string());
            }
            html
        }
    } else {
        None
    };

    let entries = page.net_entries(None);
    let first = entries.iter().find(|e| e.seq == 0);
    let original = first.and_then(|e| e.response.as_ref()).and_then(|r| r.body.as_ref()).map(|b| b.to_vec());
    let headers = first.and_then(|e| e.response.as_ref()).map(|r| r.headers.clone()).unwrap_or_default();
    let mut assets: Vec<String> = Vec::new();
    for e in entries.iter().filter(|e| e.seq != 0) {
        if !assets.contains(&e.url) {
            assets.push(e.url.clone());
        }
    }
    let redirect_statuses = page.with_page(|p| p.redirect_statuses().to_vec())?;
    read_console(&mut page, want.capture.as_ref());
    if let (Some(dir), Some(s)) = (&want.save_page, &want.capture) {
        let markup = page.with_page(crate::savepage::rendered)?;
        let url = page.document_url().unwrap_or_else(|| nav.url.clone());
        markup.and_then(|h| crate::savepage::save(dir, s.session.journal.changes_since(0).1, &url, original.as_deref(), h.as_deref())).map_err(|e| format!("--save-page: {e}"))?;
    }
    let cookies = want.cookies.then(|| serde_json::Value::Array(crate::cdpctx::all(loader.client().cookies())).to_string());
    let loaded = Loaded {
        status: nav.status.unwrap_or(0),
        url: nav.url,
        headers,
        redirect_statuses,
        original,
        rendered,
        visible,
        unprinted,
        timed_out: late,
        warnings,
        eval,
        unloaded,
        cookies,
        assets,
        obstacle: nav.obstacle,
    };
    Ok((loaded, page))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, atomic::{AtomicBool, Ordering::SeqCst}};

    /// Документ пуст, прочие запросы ждут ответа до [`Silent::answer`].
    #[derive(Default)]
    struct Silent(Mutex<Vec<(Url, Reply)>>);

    fn empty(url: Url) -> Response {
        Response {
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: b"<!DOCTYPE html>".to_vec(),
            url,
            redirects: Vec::new(),
            tainting: Tainting::Basic,
            nav: None,
        }
    }

    impl ResourceLoader for Silent {
        fn start(&self, request: Request, reply: Reply) {
            match request.destination {
                Destination::Document => reply.send(Ok(empty(request.url))),
                _ => self.0.lock().unwrap().push((request.url, reply)),
            }
        }
    }

    impl Silent {
        fn answer(&self) {
            self.0.lock().unwrap().drain(..).for_each(|(url, reply)| reply.send(Ok(empty(url))));
        }
    }

    /// Готовое исполняется, а ответа сети не ждут: он пришёл бы через 20 с.
    #[test]
    fn ready_tasks_run_and_nothing_else_is_waited_for() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let cookies = NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap().cookie_store();
        let storage = StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let net = Arc::new(Silent::default());
        let mut page = FullPage::with_parts(net.clone(), cookies, storage, Default::default(), Arc::new(profile), None);
        page.navigate(&Url::parse("http://a.test/").unwrap(), Duration::ZERO).unwrap();
        let answered = Arc::new(AtomicBool::new(false));
        let (late, flag) = (net.clone(), answered.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            flag.store(true, SeqCst);
            late.answer();
        });
        const LONG: Duration = Duration::from_secs(60);
        let eval = |page: &mut FullPage, js: &str| match page.evaluate(js, false).unwrap() {
            untra_mcp::Evaluated::Json(j) => j,
            untra_mcp::Evaluated::Opaque(d) => d,
        };
        let count = |page: &mut FullPage| eval(page, "n").parse::<u32>().unwrap();
        eval(&mut page, "var n = 0, spin = ms => { const end = Date.now() + ms; while (Date.now() < end); }; fetch('/x').then(() => { n = 100 }); 1");
        assert!(!page.run_ready(LONG));
        // Долгие таймеры нулевой задержки готовы и при открытом запросе, а таймер с задержкой — нет.
        eval(&mut page, "for (let i = 0; i < 5; i++) setTimeout(() => { spin(5); n++ }, 0); setTimeout(() => { n = 200 }, 30000); 1");
        assert!(!page.run_ready(LONG));
        assert_eq!((count(&mut page), answered.load(SeqCst)), (5, false));
        // Задачи, которые ставят друг друга без конца, до срока не держат; стоявшие рядом исполнены.
        eval(&mut page, "n = 0; var c = new MessageChannel(), m = 0; c.port1.onmessage = () => { m++; c.port2.postMessage(0) }; c.port2.postMessage(0);
            var d = new MessageChannel(); d.port1.onmessage = () => n++; for (let i = 0; i < 20; i++) d.port2.postMessage(0);
            for (let i = 0; i < 20; i++) setTimeout(() => n++, 0); 1");
        assert!(!page.run_ready(LONG));
        assert_eq!(count(&mut page), 40);
        let turns = eval(&mut page, "m").parse::<u32>().unwrap();
        assert!((1..=100).contains(&turns), "{turns}");
        // Срок вышел, готовая работа осталась.
        assert!(page.run_ready(Duration::ZERO));
    }
}
