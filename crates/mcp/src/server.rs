//! Инструмент `fetch` и обработчик MCP.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResponse, CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use untra_net::{Client, FetchRequest, NetError};
use url::Url;

/// Адрес из параметров/ответа: разбор `untra_url` (как `URL` в Chrome 157),
/// на границе перевод в `url::Url` для API нижних крейтов (долг ADR 038, задачи 2 и 4).
fn parse_url(input: &str) -> Result<Url, String> {
    let k = untra_url::Url::parse(input);
    if !k.is_valid() {
        return Err("invalid URL".to_string());
    }
    Url::parse(k.as_str()).map_err(|e| e.to_string())
}

use crate::capture::{Body, NetRequest, Reply, RequestScope, RequestState, Requests, SocketFrame, SpillDir};
use crate::convert::{self, Format, is_text_type, looks_like_html, media_type};
use crate::handoff::{DOCUMENT_OBSTACLE, Handoff, PageLink};
use crate::report::{self, RequestFilter, StatusFilter};
use crate::session::{Evaluated, InputMode, Navigated, Op, Out, PageFactory, Pages, ShotFormat, ShotOptions, SelState, SnapNode, TRAVERSE_UNSUPPORTED, TabInfo, WaitCond};
use crate::upload::UploadDir;
use crate::snapref::{address_and_text, one_line, page_text, page_url, seal, unseal};
use untra_net::cookies::{CookieDetails, CookieJar};

pub const DEFAULT_MAX_CHARS: usize = 20_000;
pub const MAX_CHARS_LIMIT: usize = 100_000;
/// Предел длины описания инструмента: оно занимает контекст клиента.
pub const DESCRIPTION_MAX_CHARS: usize = 400;
pub const TOOL_DESCRIPTION: &str = "Fetch one web page over HTTP(S) with a Chrome network fingerprint, without running JavaScript, and return its content as markdown, text or HTML; ref=N in it is page text. Cookies persist across calls. Long pages are paged: pass the returned next_cursor to read on. If the result has an obstacle, stop or call a human; retry only after retry_after_s.";

/// Описания инструментов полного режима (читает модель).
pub const NAVIGATE_DESCRIPTION: &str = "Open an http(s) URL in a full browser page (its JavaScript runs) and wait for load and an idle event loop. Replaces the current page. Returns final url, status, title and the script error count. Then use snapshot, evaluate, console_messages. If the result has an obstacle, stop or call a human; retry only after retry_after_s.";
pub const WAIT_FOR_HUMAN_DESCRIPTION: &str = "Wait while the owner passes a human check (handoff_url from a response with needs_human) in a browser window, then return the page snapshot. resolved=false: time ran out or the check is still there. Cookies are kept with --session and saved when the check is done (cookies_saved). Nothing is solved automatically.";
pub const SNAPSHOT_DESCRIPTION: &str = "Content of the current page as compact markdown (or text), including changes made by scripts: headings, links, images, tables, form controls. [ref=N] after links and buttons, ref=N inside a field line, is what click, fill and the other input tools take. ref\\=N is page text. Cut at max_chars; next_cursor reads on. find returns only short excerpts around a text.";
pub const EVALUATE_DESCRIPTION: &str = "Run a JavaScript expression in the current page and return the result as JSON; values that are not JSON (function, undefined, NaN, ...) are described by type. A script exception is a tool error. Time-limited. The answer is exact: ref=N in it is page text, not an element. It can also run hidden from the page (world) or in every document opened later (persist; replies name unconfirmed tabs).";
pub const CONSOLE_DESCRIPTION: &str = "Console of the current page since navigation, all levels: console.* calls, uncaught exceptions, unhandled rejections and browser messages, each with a number, source place and stack (console.* keeps the top 10 frames, console.trace 200; deeper ones are dropped). Filter by text or level; since returns only newer messages. The answer is exact: ref=N in it is page text, not an element.";
pub const WAIT_FOR_DESCRIPTION: &str = "Wait until a text appears, or (network_idle) no requests are in flight, or (dom_change) the DOM changes, or (selector + state) an element matches, or (expression) is truthy, or (response_url) a request of any tab is answered, failed or cancelled: returns its number for network_request. Returns found or timeout; an error may quote the page: ref=N in it is page text.";
pub const CLICK_DESCRIPTION: &str = "Click an element by its ref from the last snapshot ([ref=N]) with trusted input. An element keeps its ref while its role and name stay the same. Returns whether the click navigated and which new tab it opened (that tab becomes current); an error says why a click is not possible.";
pub const NETWORK_DESCRIPTION: &str = "Requests of the current page since navigation: #number, method, status, type, size, time, URL. Filter by text, type, status or method; paged by limit and cursor. since returns what is new or changed in the whole session. Headers and bodies: network_request with the number. The answer is exact: ref=N in it is page text, not an element.";
pub const COOKIES_DESCRIPTION: &str = "List the session cookies (with values), optionally of one domain, or clear them. save_state writes cookies and localStorage to a file (Playwright storageState format) without showing values; load_state restores them.";

pub const FILL_DESCRIPTION: &str = "Fill form fields by ref from snapshot with trusted input: text (input, textarea), values (select: option value or label), checked (checkbox, radio). ref\\=7 copied from a snapshot is entered as ref=7. One field (ref + one of these) or several in fields; submit = ref of a button to click afterwards. mode=human (default) or fast. Returns whether it navigated.";
pub const TYPE_DESCRIPTION: &str = "Type text key by key into the element with this ref (or the focused element); ref\\=7 is typed as ref=7; submit presses Enter afterwards. mode=human (default, human pace) or fast. Trusted keyboard events. Returns whether it navigated.";
pub const PRESS_KEY_DESCRIPTION: &str = "Press one key or chord (KeyboardEvent.key names, e.g. Enter, Tab, Escape, ArrowDown, Control+a) in the focused element with trusted input. mode=human (default) or fast.";
pub const HOVER_DESCRIPTION: &str = "Move the pointer over an element by its ref from snapshot, firing hover events and revealing hover-only content. mode=human (default, curved path) or fast.";
pub const UPLOAD_DESCRIPTION: &str = "Choose local files in a file input by its ref from snapshot, or give the ref of the button or area that opens the file chooser: it is clicked and the files go to the field it opens. Only files inside the upload directory of the server (untra mcp --upload-dir, default its working directory), no hidden files. The form is not submitted.";
pub const SCROLL_DESCRIPTION: &str = "Scroll with the mouse wheel under the pointer: by dx/dy pixels (stops at the edge), or with ref until that element is visible. Returns the page scroll position, what moved and whether the end is reached. mode=human (default, wheel steps with pauses) or fast.";
pub const HISTORY_DESCRIPTION: &str = "action: back or forward in this tab's history like the browser buttons (without such an entry it stays, navigated: false), or reload. If the result has an obstacle, stop or call a human; retry only after retry_after_s.";
pub const TABS_DESCRIPTION: &str = "action: new (url optional; becomes current), list, select (id), close (id, default current: the page is unloaded). Cookies and storage are shared. If the result has an obstacle, stop or call a human; retry only after retry_after_s.";
pub const SCREENSHOT_DESCRIPTION: &str = "Screenshot of the current page as an image: format png (default) or jpeg (with quality 1-100); full_page captures the whole document instead of the viewport. Images and fonts still loading are listed.";
pub const NETWORK_REQUEST_DESCRIPTION: &str = "One request by its number from network_requests or wait_for: status, timing, headers and bodies, also after the page has navigated away. A binary body or one longer than max_chars is saved to a file and the answer gives path and size. Says apart: there was no body, and the body is not collected. The answer is exact: ref=N in it is page text.";
pub const PAGE_SOURCE_DESCRIPTION: &str = "HTML of the current page. part=original: the document body as it came from the server; rendered: the HTML after scripts ran; resources: its stylesheets and scripts with request numbers for network_request. Long text is paged by next_cursor or saved with save_to. The answer is exact: ref=N in it is page text, not an element.";
const PDF_DESCRIPTION: &str = "Print the current page to a PDF file (same as Chrome Page.printToPDF); returns the path, page count and size, not the content.";

/// Сколько `navigate` ждёт простоя цикла событий по умолчанию и не больше.
pub const DEFAULT_WAIT_MS: u64 = 1000;
pub const MAX_WAIT_MS: u64 = 30_000;
/// Начало тела документа для классификатора препятствий.
const OBSTACLE_BODY_HEAD: usize = 64 << 10;
/// Сроки ответа потока страницы (поверх сроков самой страницы): `navigate` — навигация
/// 30 с и запас 30 с (плюс `wait_ms`); `evaluate` — промис 30 с, сторож и запас.
const NAVIGATE_DEADLINE: Duration = Duration::from_secs(60);
const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(30);
const EVALUATE_DEADLINE: Duration = Duration::from_secs(60);
pub const DEFAULT_NETWORK_LIMIT: usize = 30;
pub const MAX_NETWORK_LIMIT: usize = 200;
pub const DEFAULT_CONSOLE_LIMIT: usize = 20;
pub const MAX_CONSOLE_LIMIT: usize = 200;
const CONSOLE_MESSAGE_CHARS: usize = 500;
pub const DEFAULT_WAIT_FOR_MS: u64 = 5000;
const QUICK_DEADLINE: Duration = Duration::from_secs(10);

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// Сколько живёт кэш последнего ответа по URL.
const CACHE_TTL: Duration = Duration::from_secs(120);
const CACHE_ENTRIES: usize = 16;
/// Бюджет текста в кэше, байт.
const CACHE_BYTES: usize = 64 << 20;

#[derive(Deserialize, schemars::JsonSchema)]
pub struct FetchParams {
    /// Absolute http(s) URL.
    url: String,
    /// "markdown" (default), "text" or "html" (decoded source).
    format: Option<String>,
    /// Max characters returned (default 20000, at most 100000).
    max_chars: Option<usize>,
    /// Character offset: the next_cursor of a previous call for the same URL.
    cursor: Option<usize>,
}

struct Cached {
    at: Instant,
    status: u16,
    final_url: String,
    redirects: usize,
    content_type: String,
    bytes: usize,
    title: Option<String>,
    /// Число символов `text` (считается один раз при вставке).
    total_chars: usize,
    /// `None` — двоичное содержимое: текста нет.
    text: Option<String>,
    obstacle: Option<untra_net::obstacle::Obstacle>,
}

type CacheKey = (String, Format);

fn cache_size(e: &Cached) -> usize {
    e.text.as_ref().map_or(0, String::len)
}

/// Вставка с вытеснением: сначала истёкшие по `CACHE_TTL`, затем самые старые, пока
/// не уложимся в число записей и бюджет байтов.
fn cache_insert(cache: &mut HashMap<CacheKey, Cached>, key: CacheKey, entry: Cached) {
    cache.remove(&key);
    cache.retain(|_, e| e.at.elapsed() < CACHE_TTL);
    let mut bytes: usize = cache.values().map(cache_size).sum::<usize>() + cache_size(&entry);
    while !cache.is_empty() && (cache.len() >= CACHE_ENTRIES || bytes > CACHE_BYTES) {
        let Some(old) = cache.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) else {
            break;
        };
        if let Some(e) = cache.remove(&old) {
            bytes -= cache_size(&e);
        }
    }
    cache.insert(key, entry);
}

/// Журнал адресов сессии для `back`/`forward`/`reload`: страница заново загружается.
#[derive(Default)]
struct History {
    urls: Vec<String>,
    at: usize,
    /// Последняя навигация не получила ответа, страница осталась ([`crate::PAGE_KEPT`]). У Chrome здесь страница ошибки со
    /// своей записью истории, и «назад» возвращает на прежнюю: `back` отвечает ею же.
    failed: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl History {
    /// Запись загруженного адреса: `Push` — новая запись, `To(i)` — переход по журналу
    /// (если журнал усекли — как новая запись).
    fn record(&mut self, mv: Move, url: &str) {
        match mv {
            Move::To(i) if i < self.urls.len() => {
                self.at = i;
                self.urls[i] = url.to_string();
            }
            Move::Push | Move::To(_) => {
                let keep = if self.urls.is_empty() { 0 } else { self.at + 1 };
                self.urls.truncate(keep);
                self.urls.push(url.to_string());
                self.at = self.urls.len() - 1;
            }
        }
    }
}

pub struct Untra {
    client: Arc<Client>,
    cache: Mutex<HashMap<CacheKey, Cached>>,
    pages: Option<Arc<Pages>>,
    /// Окно просмотра для человека (`--handoff`).
    handoff: Option<Arc<dyn Handoff>>,
    /// Журналы адресов по вкладкам (ключ — id вкладки, без вкладок 0).
    history: Mutex<HashMap<u32, History>>,
    /// Текущая вкладка.
    tab: Mutex<u32>,
    /// Задание странице выполняется: следующее ждёт ([`Untra::page_call_in`]).
    turn: tokio::sync::Mutex<()>,
    /// Ссылки aria-снимков и последний снимок для чтения по курсору (`snapref.rs`).
    snaps: Mutex<crate::snapref::Snaps>,
    /// Каталог тел, не поместившихся в ответ; заводится с первым.
    spill: Arc<Mutex<Option<Arc<SpillDir>>>>,
    /// Каталог файлов для `upload` или почему его нет.
    uploads: Result<UploadDir, String>,
    tool_router: ToolRouter<Self>,
}

#[derive(Clone, Copy)]
enum Move {
    Push,
    To(usize),
}

impl Untra {
    /// Начало ошибки [`crate::PageBackend::type_text`] и [`crate::PageBackend::scroll`], которых застала смена страницы:
    /// дальше — новый адрес (пусто — страница та же, но она открыла вкладку, ставшую текущей), перевод строки и что не сделано.
    pub const LEFT: &str = crate::snapref::LEFT;

    /// Кадры запроса в ответ; не поместились — ещё и целиком в файл каталога больших тел.
    async fn put_frames(&self, r: &NetRequest, frames: Vec<SocketFrame>, max: usize, text: &mut Vec<String>, meta: &mut serde_json::Value) -> Result<(), String> {
        let (t, m) = report::frames(r, &frames, max);
        let shown = m.as_array().map_or(0, Vec::len);
        let whole = shown == frames.len() && !m.as_array().is_some_and(|l| l.iter().any(|f| f["truncated"] == true));
        text.push(t);
        meta["frames"] = m;
        if whole {
            return Ok(());
        }
        let (count, spill, request) = (frames.len(), self.spill.clone(), r.clone());
        let done = tokio::task::spawn_blocking(move || {
            let path = spill_path(&spill, &format!("{}-frames.ndjson", request.id))?;
            write_frames(&request, &frames, &path).map(|()| path)
        });
        let path = done.await.unwrap_or_else(|_| Err("cannot write the frames".into()))?;
        text.push(format!("frames: all {count} kept ones, whole, one JSON object per line, saved to {}", path.display()));
        meta["framesFile"] = json!(path);
        Ok(())
    }

    /// Загрузка страницы с учётом журнала: `Push` — новая запись, `To(i)` — переход по журналу.
    async fn load(&self, url: Url, wait: Duration, mv: Move) -> Result<CallToolResult, ErrorData> {
        match self.page_call(Op::Navigate(url, wait), NAVIGATE_DEADLINE + wait).await {
            Ok(Out::Navigated(n)) => {
                let tab = *lock(&self.tab);
                lock(&self.history).entry(tab).or_default().record(mv, &n.url);
                self.navigated(n, tab).await
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) if e.contains("call navigate") => fail(e),
            Err(e) => fail(format!("{e}\nhint: check the URL; for a slow site retry, or try fetch for the plain HTML")),
        }
    }

    /// Ответ на навигацию: адрес, статус, заголовок, ошибки скриптов и препятствие главного документа.
    async fn navigated(&self, mut n: Navigated, tab: u32) -> Result<CallToolResult, ErrorData> {
        n.url = without_login(&n.url);
        n.obstacle = n.obstacle.map(obstacle_without_login);
        let mut text = format!("url: {}\n", page_url(&n.url));
        let mut meta = json!({"url": n.url, "title": n.title, "script_errors": n.errors, "settled": n.settled});
        if let Some(st) = n.status {
            text.push_str(&format!("status: {st}\n"));
            meta["status"] = json!(st);
        }
        text.push_str(&format!("title: {}\nscript_errors: {}\nsettled: {}", page_text(&one_line(&n.title)), n.errors, n.settled));
        if let Some(o) = &n.obstacle {
            text.push_str(&format!("\n{}", obstacle_line(o)));
            meta["obstacle"] = obstacle_json(o, Some(tab));
        }
        let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
        r.structured_content = Some(meta);
        self.annotate(Ok(r), n.obstacle.as_ref()).await
    }

    /// Переход по истории: `delta` -1 — назад, 1 — вперёд, 0 — заново. Сначала обход истории сеанса
    /// страницы ([`crate::PageBackend::traverse`]); бэкенд без него — загрузка адреса из журнала сервера.
    async fn go(&self, delta: i64, wait_ms: Option<u64>) -> Result<CallToolResult, ErrorData> {
        let wait = Duration::from_millis(wait_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS));
        // Вкладка — та, на которой начат обход (агент может сменить текущую, пока он идёт).
        let tab = *lock(&self.tab);
        if delta == -1 && lock(&self.history).get_mut(&tab).is_some_and(|h| std::mem::take(&mut h.failed)) {
            return self.stay("the failed navigation never left this page").await;
        }
        match self.page_call(Op::Traverse(delta, wait), NAVIGATE_DEADLINE + wait).await {
            Ok(Out::Navigated(n)) => return self.navigated(n, tab).await,
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) if e == TRAVERSE_UNSUPPORTED => {}
            Err(e) if e.starts_with("no ") && e.contains("in history") => return self.stay(&e).await,
            Err(e) => return fail(format!("{e}\nhint: for a slow site retry, or navigate to the URL again")),
        }
        let target = {
            let all = lock(&self.history);
            let empty = History::default();
            let h = all.get(&tab).unwrap_or(&empty);
            let i = h.at as i64 + delta;
            if h.urls.is_empty() {
                Err("no page in history")
            } else if i < 0 || i as usize >= h.urls.len() {
                Err(if delta < 0 { "no previous page in history" } else { "no next page in history" })
            } else {
                Ok((i as usize, h.urls[i as usize].clone()))
            }
        };
        let target = match target {
            Ok(t) => t,
            Err(why) => return self.stay(why).await,
        };
        let url = match parse_url(&target.1) {
            Ok(u) => u,
            Err(e) => return fail(format!("bad URL in history ({e})")),
        };
        self.load(url, wait, Move::To(target.0)).await
    }

    /// Обход за край истории — не ошибка, как `page.goBack()` Playwright (`null`, `browser_navigate_back`
    /// отвечает текущей страницей): ответ без перехода с адресом и заголовком текущей страницы.
    async fn stay(&self, why: &str) -> Result<CallToolResult, ErrorData> {
        let (url, title) = match self.page_call(Op::Snapshot, SNAPSHOT_DEADLINE).await {
            Ok(Out::Snapshot(t)) => (t.url, t.title),
            Err(e) if !e.starts_with("no page is open") => return fail(format!("{why}; {e}")),
            _ => ("about:blank".to_string(), String::new()),
        };
        let mut r = CallToolResult::success(vec![ContentBlock::text(format!("{why}: stayed on the current page\nurl: {}\ntitle: {}", page_url(&url), page_text(&one_line(&title))))]);
        r.structured_content = Some(json!({"url": url, "title": title, "navigated": false}));
        Ok(r)
    }

    /// Только `fetch` (режим «запрос»).
    pub fn new(client: Client) -> Untra {
        Self::build(Arc::new(client), None)
    }

    /// Только `fetch`, с общим клиентом (клиент делят с загрузчиком страниц).
    pub fn with_client(client: Arc<Client>) -> Untra {
        Self::build(client, None)
    }

    /// `fetch` и инструменты полного режима: страницу создаёт `factory` на потоке страницы.
    pub fn with_pages(client: Arc<Client>, factory: PageFactory) -> Untra {
        Self::build(client, Some(Arc::new(Pages::new(factory))))
    }

    fn build(client: Arc<Client>, pages: Option<Arc<Pages>>) -> Untra {
        let mut tool_router = Self::tool_router();
        if pages.is_some() {
            tool_router.merge(Self::page_router());
        }
        Untra {
            client,
            cache: Mutex::new(HashMap::new()),
            pages,
            handoff: None,
            history: Mutex::new(HashMap::new()),
            tab: Mutex::new(0),
            turn: tokio::sync::Mutex::new(()),
            snaps: Mutex::default(),
            spill: Arc::default(),
            uploads: Err("no directory to take files from".into()),
            tool_router,
        }
    }

    /// Каталог, файлы которого отдаёт `upload`; ошибка — почему его нет.
    pub fn with_uploads(mut self, dir: Result<UploadDir, String>) -> Untra {
        self.uploads = dir;
        self
    }

    /// Каталог сессии для больших тел — общий с журналом запросов; без него свой заводится при первом таком теле.
    pub fn with_spill(self, dir: Arc<SpillDir>) -> Untra {
        *lock(&self.spill) = Some(dir);
        self
    }

    /// Включает передачу проверки человеку: окно просмотра `h` и инструмент `wait_for_human`.
    pub fn with_handoff(mut self, h: Arc<dyn Handoff>) -> Untra {
        if self.pages.is_some() {
            self.tool_router.merge(Self::handoff_router());
            self.handoff = Some(h);
        }
        self
    }

    /// Выход на поток страницы для окна просмотра; `None` — полного режима нет.
    pub fn page_link(&self) -> Option<PageLink> {
        self.pages.clone().map(PageLink)
    }

    /// Препятствие, требующее человека, на текущем документе: окно просмотра открыто, ссылка готова.
    /// Текст и поля structuredContent для агента; `None` — человек не нужен или передача выключена.
    /// `known` — препятствие, уже полученное от слоя сети (`Navigated.obstacle`); иначе спрашивается документ вкладки
    /// `on` (`None` — текущей).
    async fn human_note(&self, known: Option<&untra_net::obstacle::Obstacle>, on: Option<u32>) -> Option<(String, serde_json::Value)> {
        let h = self.handoff.as_ref()?;
        let kind = match known {
            Some(o) => o.needs_human.then(|| o.kind.as_str().to_string())?,
            None => match self.page_call(on_tab(on, Op::Remote(DOCUMENT_OBSTACLE.into(), json!({}))), SNAPSHOT_DEADLINE).await {
                Ok(Out::Value(v)) => v.get("kind")?.as_str()?.to_string(),
                _ => return None,
            },
        };
        let tab = on.unwrap_or_else(|| *lock(&self.tab));
        let h2 = h.clone();
        let link = tokio::task::spawn_blocking(move || h2.open(tab)).await.ok().flatten()?;
        let text = format!(
            "needs_human: true\nobstacle_kind: {}\nhandoff_url: {}\nA human check blocks this page. Give handoff_url to the owner (open it in a browser on this machine), then call wait_for_human; do not retry meanwhile.",
            kind,
            link.url
        );
        let mut meta = json!({"needs_human": true, "obstacle_kind": kind, "handoff_url": link.url, "tab": tab, "target_id": link.target_id});
        if !h.persistent() {
            meta["warning"] = json!("no --session: cookies of this check will not survive a restart");
        }
        Some((text, meta))
    }

    /// Дописывает к ответу `human_note`.
    async fn annotate(&self, res: Result<CallToolResult, ErrorData>, known: Option<&untra_net::obstacle::Obstacle>) -> Result<CallToolResult, ErrorData> {
        let Ok(mut r) = res else { return res };
        if r.is_error == Some(true) {
            return Ok(r);
        }
        if let Some((text, meta)) = self.human_note(known, None).await {
            r.content.push(ContentBlock::text(text));
            let mut m = r.structured_content.take().unwrap_or_else(|| json!({}));
            if let Some(o) = m.get_mut("obstacle").and_then(|o| o.as_object_mut()) {
                o.insert("target_id".into(), meta["target_id"].clone());
                o.insert("handoff_url".into(), meta["handoff_url"].clone());
            }
            if let (Some(dst), Some(src)) = (m.as_object_mut(), meta.as_object()) {
                dst.extend(src.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            r.structured_content = Some(m);
        }
        Ok(r)
    }

    async fn input_done(&self, r: Result<Out, String>, verb: &str) -> Result<CallToolResult, ErrorData> {
        let navigated = matches!(&r, Ok(Out::Clicked(c)) if c.navigated || c.current_tab().is_some());
        let res = input_result(r, verb);
        if navigated { self.annotate(res, None).await } else { res }
    }

    /// Задание странице: номера ссылок aria-снимка — в ссылки страницы (`snapref.rs`).
    async fn page_call(&self, op: Op, deadline: Duration) -> Result<Out, String> {
        self.page_call_in(op, deadline).await.1
    }

    /// То же и вкладка, которая была текущей. Запросы идут параллельно (rmcp заводит задачу на каждый), а страница берёт номер в
    /// той вкладке, что текущая при выполнении: между переводом номера и концом задания текущую никто не меняет.
    async fn page_call_in(&self, op: Op, deadline: Duration) -> (u32, Result<Out, String>) {
        let Some(p) = &self.pages else {
            return (0, Err("full mode is not available on this server".into()));
        };
        let _turn = self.turn.lock().await;
        let tab = *lock(&self.tab);
        (tab, self.page_call_on(p, tab, op, deadline).await.map(without_logins).map_err(left_without_login))
    }

    async fn page_call_on(&self, p: &Pages, tab: u32, op: Op, deadline: Duration) -> Result<Out, String> {
        let kind = crate::snapref::Kind::of(&op);
        let called = crate::snapref::target(&op);
        let op = lock(&self.snaps).prepare(tab, op)?;
        let node = crate::snapref::target(&op);
        let acts = matches!(op, Op::Navigate(..) | Op::Traverse(..) | Op::Click(_) | Op::Fill(..) | Op::Type(..) | Op::PressKey(..) | Op::Select(..) | Op::Upload(..));
        let traverses = matches!(op, Op::Traverse(..));
        let (types, scrolls) = (matches!(op, Op::Type(..) | Op::Upload(..)), matches!(op, Op::Scroll(..)));
        let out = p.call(op, deadline).await.map_err(|e| crate::snapref::rename(e, node, called));
        // Набор, выбор файлов и прокрутка, которых застала смена страницы: для номеров и «назад» это переход.
        let left = out.as_ref().err().filter(|_| types || scrolls).and_then(|e| crate::snapref::left(e));
        let left = left.map(|(url, _)| Ok(Out::Clicked(crate::Clicked { navigated: !url.is_empty(), url: url.into(), ..Default::default() })));
        let seen = left.as_ref().unwrap_or(&out);
        lock(&self.snaps).after(tab, &kind, seen);
        let kept = acts && out.as_ref().is_err_and(|e| e.contains(crate::PAGE_KEPT));
        if kept || (acts && out.is_ok()) || matches!(seen, Ok(Out::Clicked(c)) if c.navigated) {
            // Страница ошибки обхода стоит на записи, куда шли, а не на новой: «назад» от неё — обычный.
            lock(&self.history).entry(tab).or_default().failed = kept && !traverses;
        }
        match (&kind, &out) {
            (_, Ok(Out::Clicked(c))) => self.adopt_tabs(c),
            (_, Ok(Out::Tab(t))) => *lock(&self.tab) = t.id,
            (crate::snapref::Kind::TabClose(_), Ok(Out::Tabs(t))) => {
                if let Some(cur) = t.iter().find(|x| x.active) {
                    *lock(&self.tab) = cur.id;
                }
            }
            _ => {}
        }
        match left {
            Some(moved) if scrolls => return moved,
            // Ошибка набора новых вкладок не несёт: какая теперь текущая, спрашивается у страницы.
            Some(_) => {
                if let Ok(Out::Tabs(t)) = p.call(Op::TabList, QUICK_DEADLINE).await
                    && let Some(cur) = t.into_iter().find(|x| x.active && x.id != tab)
                {
                    self.adopt_tabs(&crate::Clicked { tabs: vec![crate::NewTab::Opened { id: cur.id, url: cur.url, active: true }], ..Default::default() });
                }
            }
            None => {}
        }
        out
    }

    /// Вкладки, открытые страницей: журнал адресов каждой и новая текущая — как после `tabs` new.
    fn adopt_tabs(&self, c: &crate::Clicked) {
        for t in &c.tabs {
            if let crate::NewTab::Opened { id, url, .. } = t {
                let mut h = History::default();
                h.record(Move::Push, url);
                lock(&self.history).insert(*id, h);
            }
        }
        if let Some(id) = c.current_tab() {
            *lock(&self.tab) = id;
        }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NavigateParams {
    /// Absolute http or https URL.
    url: String,
    /// Max time to wait for the page to settle after load, ms (default 1000, at most 30000).
    wait_ms: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SnapshotParams {
    /// "markdown" (default), "text" or "aria" (accessibility tree: roles, names, states).
    format: Option<String>,
    /// Max characters returned (default 20000, at most 100000).
    max_chars: Option<usize>,
    /// Character offset: next_cursor of a previous call (reads on in the same snapshot).
    cursor: Option<usize>,
    /// Text to search (case-insensitive): short excerpts with the ref of the nearest element.
    find: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct WaitForParams {
    /// Text to wait for in the page content (case-sensitive substring of the snapshot text).
    text: Option<String>,
    /// Wait until the page has no requests in flight (instead of text).
    network_idle: Option<bool>,
    /// Wait until the DOM changes after this call starts (instead of text).
    dom_change: Option<bool>,
    /// CSS selector to wait for (instead of text); see state.
    selector: Option<String>,
    /// With selector: "visible" (default), "hidden", "attached" or "detached".
    state: Option<String>,
    /// JavaScript expression to wait for until truthy (instead of text); a promise is awaited.
    expression: Option<String>,
    /// URL of a request to wait for (instead of text): a substring, or with * the whole URL ("*/api/*"). An answer that has already come counts.
    response_url: Option<String>,
    /// With response_url: only requests new or changed since this mark (next_since of network_requests).
    since: Option<u64>,
    /// Max wait, ms (default 5000, at most 30000).
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ClickParams {
    /// Element ref: the number in [ref=N] of the last snapshot or find.
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: u32,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct FillParams {
    /// Element ref from snapshot (the number in [ref=N]); or give fields.
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: Option<u32>,
    /// New value of a text field (replaces the old one).
    text: Option<String>,
    /// Select element: option values or labels (several only for a multiple select).
    values: Option<Vec<String>>,
    /// Checkbox or radio: the wanted state.
    checked: Option<bool>,
    /// Several fields, filled in order (instead of ref).
    fields: Option<Vec<FieldParams>>,
    /// Ref of a button to click after filling.
    submit: Option<u32>,
    /// "human" (default) or "fast".
    mode: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct FieldParams {
    /// Element ref from snapshot.
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: u32,
    text: Option<String>,
    values: Option<Vec<String>>,
    checked: Option<bool>,
}

/// Что сделать с полем.
enum Put {
    Text(String),
    Values(Vec<String>),
    Checked(bool),
}

fn put(text: Option<String>, values: Option<Vec<String>>, checked: Option<bool>) -> Result<Put, &'static str> {
    match (text, values, checked) {
        (Some(t), None, None) => Ok(Put::Text(t)),
        (None, Some(v), None) if !v.is_empty() => Ok(Put::Values(v)),
        (None, Some(_), None) => Err("values must not be empty"),
        (None, None, Some(c)) => Ok(Put::Checked(c)),
        _ => Err("give exactly one of text, values or checked"),
    }
}

/// Тег элемента со ссылкой страницы `node`: (это radio, отмечен) для checkbox, radio и их ролей ARIA.
fn check_state(nodes: &[SnapNode], node: &str) -> Option<Option<(bool, bool)>> {
    nodes.iter().find_map(|n| {
        let SnapNode::Element { tag, attrs, children } = n else { return None };
        let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.trim().to_ascii_lowercase());
        if get(crate::session::REF_ATTR).as_deref() != Some(node) {
            return check_state(children, node);
        }
        let ty = get("type").filter(|_| tag == "input");
        Some(match (ty.as_deref(), get("role").as_deref()) {
            (Some(t @ ("checkbox" | "radio")), _) => Some((t == "radio", get("checked").is_some())),
            (_, Some(r @ ("checkbox" | "radio" | "switch" | "menuitemcheckbox" | "menuitemradio"))) => {
                Some((r.ends_with("radio"), get("aria-checked").as_deref() == Some("true")))
            }
            _ => None,
        })
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TypeParams {
    /// Text to type.
    text: String,
    /// Element ref to focus first; without it the focused element receives the keys.
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: Option<u32>,
    /// Press Enter after typing.
    submit: Option<bool>,
    /// "human" (default) or "fast".
    mode: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PressKeyParams {
    /// Key name as in KeyboardEvent.key (Enter, Tab, Escape, ArrowDown, a, ...), chords joined by + (Control+a).
    key: String,
    /// "human" (default) or "fast".
    mode: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct HoverParams {
    /// Element ref: the number in [ref=N] of the last snapshot or find.
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: u32,
    /// "human" (default) or "fast".
    mode: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct UploadParams {
    /// File input, or the element that opens the file chooser: the number in [ref=N] of the last snapshot or find.
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: u32,
    /// Files, absolute or relative to the upload directory; several only for a field that takes several.
    paths: Vec<String>,
    /// "human" (default) or "fast".
    mode: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ScrollParams {
    /// Scroll until this element ref is visible (instead of dx/dy).
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    ref_id: Option<u32>,
    /// Horizontal wheel delta in pixels (default 0).
    dx: Option<f64>,
    /// Vertical wheel delta in pixels, positive is down (default 0).
    dy: Option<f64>,
    /// "human" (default) or "fast".
    mode: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TabsParams {
    /// "new", "list", "select" or "close".
    action: String,
    /// new: absolute http or https URL to open (default: blank tab).
    url: Option<String>,
    /// select, close: tab id (close: default is the current tab).
    id: Option<u32>,
    /// new: max time to wait for the page to settle after load, ms (default 1000, at most 30000).
    wait_ms: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ScreenshotParams {
    /// "png" (default) or "jpeg".
    format: Option<String>,
    /// JPEG quality 1-100 (jpeg only).
    quality: Option<u8>,
    /// Capture the whole document, not just the viewport.
    full_page: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NetworkRequestParams {
    /// Request number: N in #N.
    id: u64,
    /// "all" (default), "request_headers", "response_headers", "request_body", "response_body" or "frames" (WebSocket, EventSource).
    part: Option<String>,
    /// Longest body returned as text, characters (default 20000, at most 100000); a longer one goes to a file. Also the limit for the data of all frames together; a frame cut by it has truncated: true, and then framesFile names a file with every kept frame whole, one JSON line each.
    max_chars: Option<usize>,
    /// Write to this file path the whole body (response_body unless part=request_body) or, with part=frames, every frame as a JSON line.
    save_to: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PageSourceParams {
    /// "original" (default), "rendered" or "resources".
    part: Option<String>,
    /// Max characters returned (default 20000, at most 100000).
    max_chars: Option<usize>,
    /// Character offset: next_cursor of a previous call (rendered is read anew).
    cursor: Option<usize>,
    /// original, rendered: write the whole HTML to this file path instead of returning it.
    save_to: Option<String>,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PdfParams {
    /// File path to write the PDF to.
    #[serde(skip_serializing)]
    path: String,
    /// Default false.
    landscape: Option<bool>,
    /// Print background graphics (default false).
    print_background: Option<bool>,
    /// 0.1-2 (default 1).
    scale: Option<f64>,
    /// Inches (default 8.5).
    paper_width: Option<f64>,
    /// Inches (default 11).
    paper_height: Option<f64>,
    /// e.g. "1-3, 5" (default: all pages).
    page_ranges: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NetworkParams {
    /// Only requests whose URL or method contains this text (case-insensitive).
    filter: Option<String>,
    /// Only this type: document, stylesheet, image, script, fetch, xhr.
    resource_type: Option<String>,
    /// Only this status: a code (404), a class (4xx), failed or pending.
    status: Option<String>,
    /// Only this HTTP method.
    method: Option<String>,
    /// next_since of a previous answer, not a request number: requests of the whole session that began or changed after it (one that was pending then is returned again once it has finished); 0 is all.
    since: Option<u64>,
    /// Max requests returned (default 30, at most 200).
    limit: Option<usize>,
    /// Index of the first matching request to return (next_cursor of a previous call).
    cursor: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct HistoryParams {
    /// "back", "forward" or "reload".
    action: String,
    /// Max time to wait for the page to settle after load, ms (default 1000, at most 30000).
    wait_ms: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CookiesParams {
    /// Only cookies whose domain equals or is a parent of this host (e.g. "example.com").
    domain: Option<String>,
    /// Delete the matching cookies (all if no domain) instead of listing them.
    clear: Option<bool>,
    /// Write cookies and localStorage (of origins visited by tabs) to this file path.
    save_state: Option<String>,
    /// Restore cookies and localStorage from this file path.
    load_state: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct EvaluateParams {
    /// JavaScript expression or script; its last value is returned. Required unless remove is given.
    expression: Option<String>,
    /// "page" (default): the page's own globals, changes to them are visible to the page. "isolated": separate globals kept until the document goes; DOM changes are still visible to the page.
    world: Option<String>,
    /// Do not run now: run in every document opened from now on (all tabs, frames, popups) before the page's scripts, until removed. Returns its number. The code is not checked now: a syntax or run-time error shows up only in console_messages of each document. A tab busy with a long call gets it after that call; tabs that have not confirmed are listed in unconfirmed.
    persist: Option<bool>,
    /// Take off the persistent script with this number; open documents stay as they are.
    remove: Option<u64>,
    /// Wait for a returned promise (default false).
    await_promise: Option<bool>,
    /// Max characters of the result returned (default 20000, at most 100000).
    max_chars: Option<usize>,
    /// Character offset: next_cursor of a previous call (re-runs the expression).
    cursor: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ConsoleParams {
    /// Only messages containing this text (case-insensitive).
    filter: Option<String>,
    /// Max messages returned (default 20, at most 200).
    limit: Option<usize>,
    /// Index of the first matching message to return (next_cursor of a previous call).
    cursor: Option<usize>,
    /// next_since of a previous answer: only messages added after it, also from earlier pages of the tab; 0 is all.
    since: Option<u64>,
    /// Only this level: log, info, warning, error (script errors too) or debug.
    level: Option<String>,
}

fn describe(e: &NetError) -> String {
    match e {
        NetError::Forbidden(_) => format!(
            "address not allowed: private, loopback and link-local addresses are blocked on this server ({e})"
        ),
        NetError::Timeout => "timed out waiting for the server".to_string(),
        NetError::Connect(m) => format!("connection failed (DNS, TCP or TLS): {m}"),
        NetError::InvalidUrl(m) => format!("bad URL, an absolute http(s) URL is required (invalid URL: {})", untra_url::without_userinfo(m)),
        NetError::UnsupportedScheme(_) => {
            format!("bad URL, an absolute http(s) URL is required ({e})")
        }
        // Адрес не разобрался: где в нём имя и пароль, известно только по последней `@`.
        NetError::InvalidRedirect(m) => match m.rfind('@').or_else(|| m.rfind("%40")) {
            Some(at) => format!("invalid redirect: Location ***{}", &m[at..]),
            None => e.to_string(),
        },
        _ => e.to_string(),
    }
}

/// Ввод набирают с паузами человека: срок длиннее, чем у одного действия.
const TYPE_DEADLINE: Duration = Duration::from_secs(120);

fn parse_mode(m: Option<&str>) -> Result<InputMode, String> {
    match m {
        None | Some("human") => Ok(InputMode::Human),
        Some("fast") => Ok(InputMode::Fast),
        Some(o) => Err(format!("unknown mode \"{o}\": use human or fast")),
    }
}

/// Предел текста ошибки действия, символов.
const ERROR_MAX: usize = 300;

/// Ошибка действия `e` со следующим шагом по её причине; `what` и `tail` — что стояло вокруг неё.
fn input_error(what: &str, e: &str, tail: &str) -> String {
    let hint = crate::snapref::hint(e).map_or(String::new(), |h| format!("\nhint: {h}"));
    // В ошибке бывает id элемента страницы: он не заводит своих строк и не занимает весь ответ.
    let mut e = one_line(e);
    if let Some((at, _)) = e.char_indices().nth(ERROR_MAX) {
        e.truncate(at);
        e.push('…');
    }
    page_text(&format!("{what}{e}{tail}{hint}"))
}

fn without_login(url: &str) -> String {
    untra_url::without_userinfo(url).into_owned()
}

fn obstacle_without_login(o: untra_net::obstacle::Obstacle) -> untra_net::obstacle::Obstacle {
    untra_net::obstacle::Obstacle { url: without_login(&o.url), ..o }
}

fn tab_without_login(t: TabInfo) -> TabInfo {
    TabInfo { url: without_login(&t.url), obstacle: t.obstacle.map(obstacle_without_login), ..t }
}

fn new_tab_without_login(t: crate::NewTab) -> crate::NewTab {
    use crate::NewTab::{Blocked, Failed, Opened};
    match t {
        Opened { id, url, active } => Opened { id, url: without_login(&url), active },
        Blocked { url } => Blocked { url: without_login(&url) },
        // Причина начинается с того же адреса.
        Failed { url, error } => Failed { error: error.replace(&url, &without_login(&url)), url: without_login(&url) },
        t => t,
    }
}

/// Ответ страницы для клиента: адреса документов — без имени и пароля (они приходят и из `Location`). Итоги перехода и одной
/// вкладки — как есть: настоящий адрес нужен журналу «назад», чистят их [`Untra::navigated`] и [`tab_result`].
fn without_logins(out: Out) -> Out {
    match out {
        Out::Snapshot(t) => Out::Snapshot(crate::SnapshotTree { url: without_login(&t.url), ..t }),
        Out::Clicked(c) => {
            let tabs = c.tabs.into_iter().map(new_tab_without_login).collect();
            Out::Clicked(crate::Clicked { url: without_login(&c.url), tabs, navigated: c.navigated, dialogs: c.dialogs })
        }
        Out::Tabs(t) => Out::Tabs(t.into_iter().map(tab_without_login).collect()),
        out => out,
    }
}

/// То же для ошибки действия, которое прервал уход страницы ([`crate::snapref::left`]).
fn left_without_login(e: String) -> String {
    match crate::snapref::left(&e) {
        Some((url, rest)) => format!("{}{}\n{rest}", crate::snapref::LEFT, without_login(url)),
        None => e,
    }
}

/// Форма не дошла до конца: страница сменилась.
fn navigated_away(e: &str, url: &str) -> String {
    format!("{e} navigated to {}\nhint: {}", page_url(url), crate::snapref::STALE)
}

/// Курсор за концом текста из `total` символов.
fn past_end(cursor: usize, total: usize) -> Option<String> {
    (cursor > 0 && cursor >= total).then(|| format!("cursor {cursor} is past the end: the text has {total} characters"))
}

/// Ответ действия: ушла ли страница и какие вкладки она открыла.
fn clicked_result(verb: &str, c: &crate::Clicked) -> CallToolResult {
    let mut text = if c.navigated { format!("{verb}; navigated to {}", page_url(&c.url)) } else { format!("{verb}; no navigation") };
    let mut meta = json!({"navigated": c.navigated, "url": c.url});
    if !c.tabs.is_empty() {
        c.tabs.iter().for_each(|t| text.push_str(&format!("\n{}", new_tab_line(t))));
        meta["tabs"] = c.tabs.iter().map(new_tab_json).collect();
    }
    if !c.dialogs.is_empty() {
        c.dialogs.iter().for_each(|d| text.push_str(&format!("\n{}", dialog_line(d))));
        meta["dialogs"] = c.dialogs.iter().map(|d| json!({"kind": d.kind, "message": d.message})).collect();
    }
    let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
    r.structured_content = Some(meta);
    r
}

fn dialog_line(d: &crate::Dialog) -> String {
    let how = if d.kind == "alert" { "closed" } else { "answered Cancel" };
    format!("the page showed {} \"{}\": {how}", d.kind, page_text(&one_line(&d.message)))
}

/// Ответ `scroll`: что сдвинулось и край ли это; `to_ref` — вели к элементу.
fn scrolled_text(s: &crate::Scrolled, to_ref: bool) -> String {
    let what = match (to_ref, s.page, s.inner) {
        (true, ..) => "element is in view; position",
        (_, true, _) => "scrolled; position",
        (_, _, true) => "scrolled the area under the pointer; page position",
        _ => "did not scroll; position",
    };
    let edge = match (s.end, s.page || s.inner) {
        (true, true) => "\nend of page: nothing under the pointer scrolls further this way",
        (true, false) => "\nend of page this way, or nothing scrolls under the pointer (hover an element inside the area to scroll it)",
        (false, false) if !to_ref => "\nthe page handles the wheel itself; call snapshot to see what changed",
        _ => "",
    };
    format!("{what} x={} y={}{edge}", s.x, s.y)
}

fn new_tab_line(t: &crate::NewTab) -> String {
    match t {
        crate::NewTab::Opened { id, url, active: true } => format!("opened tab {id}, now current: {}", page_url(url)),
        crate::NewTab::Opened { id, url, active: false } => {
            format!("opened tab {id} in the background: {} (tabs action=select id={id} to switch)", page_url(url))
        }
        crate::NewTab::Blocked { url } => format!(
            "blocked a pop-up the page opened without a user gesture: {} (tabs action=new opens it if you need it)",
            page_url(url)
        ),
        crate::NewTab::Failed { url, error } => {
            format!("a new tab was requested but did not open: {}: {}", page_url(url), page_text(&one_line(error)))
        }
        crate::NewTab::Skipped { count, blocked: true } => format!("{count} more pop-ups without a user gesture were blocked"),
        crate::NewTab::Skipped { count, blocked: false } => format!("{count} more new tabs were requested at once and not opened"),
    }
}

fn new_tab_json(t: &crate::NewTab) -> serde_json::Value {
    match t {
        crate::NewTab::Opened { id, url, active } => json!({"id": id, "url": url, "active": active}),
        crate::NewTab::Blocked { url } => json!({"url": url, "blocked": true}),
        crate::NewTab::Failed { url, error } => json!({"url": url, "error": error}),
        crate::NewTab::Skipped { count, blocked } => json!({"skipped": count, "blocked": blocked}),
    }
}

fn input_result(r: Result<Out, String>, verb: &str) -> Result<CallToolResult, ErrorData> {
    match r {
        Ok(Out::Clicked(c)) => Ok(clicked_result(verb, &c)),
        Ok(_) => fail("internal error: unexpected page reply"),
        Err(e) => fail(input_error("", &e, "")),
    }
}

/// Строка текста для агента: `obstacle: kind status N retry_after Ns` (её же печатает cli в stderr).
pub fn obstacle_line(o: &untra_net::obstacle::Obstacle) -> String {
    let mut l = format!("obstacle: {} status {}", o.kind.as_str(), o.status);
    if let Some(s) = o.retry_after_s {
        l.push_str(&format!(" retry_after {s}s"));
    }
    l
}

/// Поле `obstacle` structuredContent и JSON-вывода cli; `tab` — id вкладки MCP (`None` — запрос без вкладки), `target_id` (CDP) заполняет слой передачи человеку.
pub fn obstacle_json(o: &untra_net::obstacle::Obstacle, tab: Option<u32>) -> serde_json::Value {
    json!({
        "kind": o.kind.as_str(),
        "status": o.status,
        "retry_after_s": o.retry_after_s,
        "url": o.url,
        "reason": o.reason,
        "needs_human": o.needs_human,
        "target_id": serde_json::Value::Null,
        "tab": tab,
    })
}

/// Задание вкладке `on` (`None` — текущей).
fn on_tab(on: Option<u32>, op: Op) -> Op {
    match on {
        Some(id) => Op::OnTab(id, Box::new(op)),
        None => op,
    }
}

/// Строка списка вкладок до [`seal`]: он нужен всему списку разом.
fn tab_line(t: &TabInfo) -> String {
    format!("{}{} {}", if t.active { "* " } else { "  " }, t.id, address_and_text(&t.url, &t.title))
}

fn tab_json(t: &TabInfo) -> serde_json::Value {
    json!({"id": t.id, "url": t.url, "title": t.title, "active": t.active})
}

fn tab_result(verb: &str, t: &TabInfo) -> CallToolResult {
    let t = &tab_without_login(t.clone());
    let mut text = format!("{verb} tab {}\nurl: {}\ntitle: {}", t.id, page_url(&t.url), page_text(&one_line(&t.title)));
    let mut meta = tab_json(t);
    if let Some(o) = &t.obstacle {
        text.push_str(&format!("\n{}", obstacle_line(o)));
        meta["obstacle"] = obstacle_json(o, Some(t.id));
    }
    let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
    r.structured_content = Some(meta);
    r
}

fn tabs_result(t: &[TabInfo]) -> CallToolResult {
    let text = if t.is_empty() { "no tabs".to_string() } else { seal(&t.iter().map(tab_line).collect::<Vec<_>>().join("\n")) };
    let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
    r.structured_content = Some(json!({"tabs": t.iter().map(tab_json).collect::<Vec<_>>()}));
    r
}

/// Журнал `console.*`: `[level] текст`, фильтр по подстроке и уровню, постранично.
fn console_entries_result(entries: &[crate::session::ConsoleEntry], p: &ConsoleParams) -> CallToolResult {
    let needle = p.filter.as_deref().map(str::to_lowercase);
    let hits: Vec<&crate::session::ConsoleEntry> = entries
        .iter()
        .filter(|e| p.level.as_deref().is_none_or(|l| e.level == l))
        .filter(|e| needle.as_ref().is_none_or(|n| e.text.to_lowercase().contains(n)))
        .collect();
    let limit = p.limit.unwrap_or(DEFAULT_CONSOLE_LIMIT).clamp(1, MAX_CONSOLE_LIMIT);
    let from = p.cursor.unwrap_or(0).min(hits.len());
    let end = (from + limit).min(hits.len());
    let mut text = format!("messages: {}", entries.len());
    if needle.is_some() || p.level.is_some() {
        text.push_str(&format!(", matching: {}", hits.len()));
    }
    let mut shown = Vec::new();
    for e in &hits[from..end] {
        let t: String = e.text.chars().take(CONSOLE_MESSAGE_CHARS).collect();
        let (cut, level) = (t.len() < e.text.len(), report::level_name(&e.level));
        text.push_str(&format!("\n[{level}] {t}{}", if cut { "…" } else { "" }));
        let mut m = json!({"level": level, "text": t});
        if cut {
            m["truncated"] = json!(true);
        }
        shown.push(m);
    }
    let mut meta = json!({"total": entries.len(), "matching": hits.len(), "messages": shown});
    if end < hits.len() {
        text.push_str(&format!("\n[{} more; next_cursor: {end}]", hits.len() - end));
        meta["next_cursor"] = json!(end);
    }
    let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
    r.structured_content = Some(meta);
    r
}

/// Base64 (RFC 4648, с набивкой) для изображений в ответе: отдельного крейта в зависимостях нет.
pub(crate) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Обратное к [`base64`]; не base64 — `None`.
fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for q in text.trim_end_matches('=').as_bytes().chunks(4) {
        let mut n = 0u32;
        for &c in q {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            n = n << 6 | u32::from(v);
        }
        n <<= 6 * (4 - q.len());
        out.extend_from_slice(n.to_be_bytes().get(1..q.len())?);
    }
    Some(out)
}

/// Листы PDF нашей печати: словарь объекта `/Type /Page` с начала строки (в строках PDF Skia перевод
/// строки экранирован, поэтому из содержимого страницы такая последовательность не получится).
fn pdf_pages(pdf: &[u8]) -> usize {
    const PAGE: &[u8] = b" obj\n<</Type /Page\n";
    pdf.windows(PAGE.len()).filter(|w| *w == PAGE).count()
}

fn fail(msg: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(msg)]))
}

/// Ровно `[from, from+max)` по символам, без обрезки пробелов; возвращает (текст, следующая позиция).
fn slice_chars(text: &str, from: usize, max: usize) -> (String, usize) {
    let s: String = text.chars().skip(from).take(max).collect();
    let next = from + s.chars().count();
    (s, next)
}

/// Отрезок `[from, from+max)` по символам; обрыв — по границе слова.
/// Возвращает (текст, позиция следующего символа).
fn page(text: &str, from: usize, max: usize) -> (String, usize) {
    let mut from_chars = 0;
    let mut start = text.len();
    for (b, _) in text.char_indices() {
        if from_chars == from {
            start = b;
            break;
        }
        from_chars += 1;
    }
    let mut n = 0;
    let mut end = text.len();
    let mut more = false;
    let mut last_ws: Option<(usize, usize)> = None;
    for (b, c) in text[start..].char_indices() {
        if n == max {
            end = start + b;
            more = true;
            break;
        }
        if c.is_whitespace() {
            last_ws = Some((n, start + b));
        }
        n += 1;
    }
    if more
        && let Some((i, b)) = last_ws
        && i > 0
    {
        n = i;
        end = b;
    }
    let mut next = from_chars + n;
    for c in text[end..].chars() {
        if !c.is_whitespace() {
            break;
        }
        next += 1;
    }
    (text[start..end].trim().to_string(), next)
}

#[tool_router]
impl Untra {
    #[tool(name = "fetch", description = TOOL_DESCRIPTION)]
    async fn fetch(
        &self,
        Parameters(p): Parameters<FetchParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let format = match p.format.as_deref() {
            None => Format::Markdown,
            Some(f) => match Format::parse(f) {
                Some(f) => f,
                None => return fail(format!("unknown format {f:?}: use markdown, text or html")),
            },
        };
        let max = p.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
        if max == 0 {
            return fail("max_chars must be positive");
        }
        let max = max.min(MAX_CHARS_LIMIT);
        let cursor = p.cursor.unwrap_or(0);
        let key = (p.url.clone(), format);

        let fresh = cursor > 0
            && self
                .cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .is_some_and(|e| e.at.elapsed() < CACHE_TTL);
        if !fresh {
            let req = FetchRequest::navigate(p.url.clone());
            let resp = match self.client.fetch(req).await {
                Ok(r) => r,
                Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(describe(&e))])),
            };
            let ct = resp
                .headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let mt = media_type(&ct);
            let is_html = mt == "text/html"
                || mt == "application/xhtml+xml"
                || (mt.is_empty() && looks_like_html(&resp.body));
            // В `Location` бывают имя и пароль: агенту их не отдаёт ни адрес, ни ссылки от него.
            let url = untra_url::without_userinfo(&resp.url).into_owned();
            let mut entry = Cached {
                at: Instant::now(),
                status: resp.status,
                final_url: url.clone(),
                redirects: resp.redirects.len(),
                content_type: ct.clone(),
                bytes: resp.body.len(),
                title: None,
                total_chars: 0,
                text: None,
                obstacle: {
                    let urls: Vec<&str> = resp.redirects.iter().map(|r| r.url.as_str()).collect();
                    let head = &resp.body[..resp.body.len().min(OBSTACLE_BODY_HEAD)];
                    untra_net::obstacle::classify_chain(resp.status, &resp.headers, head, &resp.url, &urls).map(|o| untra_net::obstacle::Obstacle { url: url.clone(), ..o })
                },
            };
            if is_html {
                let html = convert::decode(&resp.body, Some(&ct), true);
                let base = parse_url(&url)
                    .unwrap_or_else(|_| Url::parse("about:blank").expect("постоянный URL"));
                let c = convert::convert(&html, &base, format);
                entry.title = c.title;
                entry.text = Some(if format == Format::Html { html } else { c.text });
            } else if is_text_type(&mt)
                || (mt.is_empty() && std::str::from_utf8(&resp.body).is_ok())
            {
                entry.text = Some(convert::decode(&resp.body, Some(&ct), false));
            }
            if resp.status >= 400 {
                let t = entry
                    .title
                    .as_deref()
                    .map(|t| format!(", title: {t}"))
                    .unwrap_or_default();
                let mut text = format!("HTTP {} from {}{t}", resp.status, entry.final_url);
                let mut meta = json!({"status": entry.status, "url": entry.final_url});
                if let Some(o) = &entry.obstacle {
                    text.push_str(&format!("\n{}", obstacle_line(o)));
                    meta["obstacle"] = obstacle_json(o, None);
                }
                let mut r = CallToolResult::error(vec![ContentBlock::text(text)]);
                r.structured_content = Some(meta);
                return Ok(r);
            }
            entry.total_chars = entry.text.as_deref().map_or(0, |t| t.chars().count());
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache_insert(&mut cache, key.clone(), entry);
        }
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = cache.get(&key) else {
            return fail("internal error: cache entry missing");
        };
        let mut meta = json!({
            "status": e.status,
            "url": e.final_url,
            "redirects": e.redirects,
            "content_type": e.content_type,
            "bytes": e.bytes,
        });
        if let Some(t) = &e.title {
            meta["title"] = json!(t);
        }
        if let Some(o) = &e.obstacle {
            meta["obstacle"] = obstacle_json(o, None);
        }
        let mut head = format!("status: {}\nurl: {}", e.status, e.final_url);
        if e.redirects > 0 {
            head.push_str(&format!(" (redirects: {})", e.redirects));
        }
        if let Some(o) = &e.obstacle {
            head.push_str(&format!("\n{}", obstacle_line(o)));
        }
        head.push_str(&format!("\ncontent-type: {}", e.content_type));
        if let Some(t) = &e.title {
            head.push_str(&format!("\ntitle: {t}"));
        }
        let body = match &e.text {
            None => {
                head.push_str(&format!(
                    "\nbinary content, {} bytes; not returned",
                    e.bytes
                ));
                meta["binary"] = json!(true);
                String::new()
            }
            Some(text) => {
                let total = e.total_chars;
                let (s, next) = page(text, cursor, max);
                head.push_str(&format!(
                    "\nchars: {} of {total} (from {cursor})",
                    s.chars().count()
                ));
                meta["total_chars"] = json!(total);
                meta["cursor"] = json!(cursor);
                if next < total {
                    head.push_str(&format!("\nnext_cursor: {next}"));
                    meta["next_cursor"] = json!(next);
                }
                s
            }
        };
        let text = if body.is_empty() {
            head
        } else {
            format!("{head}\n\n{body}")
        };
        let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
        r.structured_content = Some(meta);
        Ok(r)
    }
}

#[tool_router(router = page_router)]
impl Untra {
    #[tool(name = "navigate", description = NAVIGATE_DESCRIPTION)]
    async fn navigate(&self, Parameters(p): Parameters<NavigateParams>) -> Result<CallToolResult, ErrorData> {
        let url = match parse_url(p.url.trim()) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => u,
            Ok(u) => return fail(format!("only http: and https: URLs are allowed, got {:?}", u.scheme())),
            Err(e) => return fail(format!("bad URL, an absolute http(s) URL is required ({e}); example: https://example.com/")),
        };
        let wait = Duration::from_millis(p.wait_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS));
        self.load(url, wait, Move::Push).await
    }

    #[tool(name = "snapshot", description = SNAPSHOT_DESCRIPTION)]
    async fn snapshot(&self, Parameters(p): Parameters<SnapshotParams>) -> Result<CallToolResult, ErrorData> {
        self.snapshot_of(None, p).await
    }

    /// Снимок вкладки `on` (`None` — текущей).
    async fn snapshot_of(&self, on: Option<u32>, p: SnapshotParams) -> Result<CallToolResult, ErrorData> {
        if let Some(needle) = p.find.as_deref() {
            if p.format.is_some() || p.cursor.is_some() || p.max_chars.is_some() {
                return fail("find takes no format, cursor or max_chars");
            }
            return self.find_in_page(on, needle).await;
        }
        let aria = p.format.as_deref() == Some("aria");
        let format = match p.format.as_deref() {
            None => Format::Markdown,
            Some("aria") => Format::Text,
            Some(f) => match Format::parse(f) {
                Some(f @ (Format::Markdown | Format::Text)) => f,
                _ => return fail(format!("unknown format {f:?}: use markdown, text or aria")),
            },
        };
        let max = p.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
        if max == 0 {
            return fail("max_chars must be positive");
        }
        let max = max.min(MAX_CHARS_LIMIT);
        let mut tab = on.unwrap_or_else(|| *lock(&self.tab));
        let kind = if aria { "aria" } else if format == Format::Text { "text" } else { "markdown" };
        let cursor = p.cursor.unwrap_or(0);
        // Следующая страница — из того же снимка, пока страницу не трогали.
        let reused = lock(&self.snaps).reuse(tab, kind, cursor);
        let (shot, cursor, reset) = match reused {
            Some(shot) => (shot, cursor, false),
            None => {
                // Номера `[ref=N]` есть в aria и markdown; в простом тексте их нет.
                let refs = aria || format == Format::Markdown;
                let (current, out) = self.page_call_in(on_tab(on, if refs { Op::SnapshotRefs } else { Op::Snapshot }), SNAPSHOT_DEADLINE).await;
                tab = on.unwrap_or(current);
                let mut tree = match out {
                    Ok(Out::Snapshot(t)) => t,
                    Ok(_) => return fail("internal error: unexpected page reply"),
                    Err(e) => return fail(e),
                };
                let base = parse_url(&tree.url).unwrap_or_else(|_| Url::parse("about:blank").expect("постоянный URL"));
                let text = if aria {
                    let mut snaps = lock(&self.snaps);
                    snaps.begin(tab, tree.document, &tree.url);
                    crate::aria::tree(&tree.nodes, &mut |node, role, name| snaps.assign(tab, node, role, name))
                } else {
                    if refs {
                        let mut snaps = lock(&self.snaps);
                        snaps.begin(tab, tree.document, &tree.url);
                        crate::aria::number(&mut tree.nodes, false, &mut |node, role, name| snaps.assign(tab, node, role, name));
                    }
                    convert::snapshot(tree.nodes, &base, format).text
                };
                let shot = Arc::new(crate::snapref::Shot { url: tree.url, title: tree.title, text, tree_truncated: tree.truncated });
                let (cursor, reset) = lock(&self.snaps).fix(tab, kind, shot.clone(), cursor);
                (shot, cursor, reset)
            }
        };
        let text = &shot.text;
        let total = text.chars().count();
        if let Some(e) = past_end(cursor, total) {
            return fail(e);
        }
        let (body, next) = page(text, cursor, max);
        let mut head = format!("url: {}\ntitle: {}\nchars: {} of {total}", page_url(&shot.url), page_text(&one_line(&shot.title)), body.chars().count());
        let mut meta = json!({"url": shot.url, "title": shot.title, "total_chars": total, "cursor": cursor, "truncated": next < total});
        if reset {
            head.push_str("\ncursor_reset: the page changed since the previous snapshot, reading from the start");
            meta["cursor_reset"] = json!(true);
        }
        let mut tail = String::new();
        if total == 0 {
            tail.push_str("[the page shows no text; call screenshot to see it]");
        }
        if next < total {
            tail.push_str(&format!("\n\n[truncated: {} more chars; next_cursor: {next}, or raise max_chars (at most {MAX_CHARS_LIMIT})]", total - next));
            meta["next_cursor"] = json!(next);
        }
        if shot.tree_truncated {
            head.push_str("\npage tree was cut at the size limit");
            meta["tree_truncated"] = json!(true);
        }
        let body = crate::snapref::seal_page(text, cursor, body, kind == "markdown");
        let mut r = CallToolResult::success(vec![ContentBlock::text(format!("{head}\n\n{body}{tail}"))]);
        r.structured_content = Some(meta);
        Ok(r)
    }

    /// `snapshot` с `find`: отрывки вокруг совпадений с номерами ближайших элементов.
    async fn find_in_page(&self, on: Option<u32>, needle: &str) -> Result<CallToolResult, ErrorData> {
        if needle.trim().is_empty() {
            return fail("find must not be empty");
        }
        let (current, out) = self.page_call_in(on_tab(on, Op::SnapshotRefs), SNAPSHOT_DEADLINE).await;
        let mut tree = match out {
            Ok(Out::Snapshot(t)) => t,
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        };
        let tab = on.unwrap_or(current);
        {
            let mut snaps = lock(&self.snaps);
            snaps.begin(tab, tree.document, &tree.url);
            crate::aria::number(&mut tree.nodes, true, &mut |node, role, name| snaps.assign(tab, node, role, name));
        }
        let (hits, total) = crate::aria::find(&tree.nodes, needle);
        let mut text = format!("url: {}\ntitle: {}\nmatches: {total}", page_url(&tree.url), page_text(&one_line(&tree.title)));
        for h in &hits {
            text.push('\n');
            text.push_str(h);
        }
        if total == 0 {
            text.push_str("\n[not found; try a shorter text]");
        }
        if total > hits.len() {
            text.push_str(&format!("\n[{} excerpts shown; use a longer text to narrow]", hits.len()));
        }
        let mut meta = json!({"url": tree.url, "title": tree.title, "matches": total});
        if tree.truncated {
            text.push_str("\npage tree was cut at the size limit");
            meta["tree_truncated"] = json!(true);
        }
        let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
        r.structured_content = Some(meta);
        Ok(r)
    }

    #[tool(name = "evaluate", description = EVALUATE_DESCRIPTION)]
    async fn evaluate(&self, Parameters(p): Parameters<EvaluateParams>) -> Result<CallToolResult, ErrorData> {
        if let Some(id) = p.remove {
            let reading = p.await_promise.is_some() || p.max_chars.is_some() || p.cursor.is_some();
            if reading || p.expression.is_some() || p.world.is_some() || p.persist.is_some() {
                return fail("remove goes alone, without any other parameter");
            }
            return match self.page_call(Op::RemoveInitScript(id), QUICK_DEADLINE).await {
                Ok(Out::InitScript(Some(_), unconfirmed)) => {
                    let text = match unconfirmed.is_empty() {
                        true => format!("persistent script #{id} removed: documents opened from now on run without it"),
                        false => format!("persistent script #{id} removed from the list"),
                    };
                    Ok(script_reply(text, json!({"removed": id}), &unconfirmed))
                }
                Ok(Out::InitScript(None, _)) => fail(format!("no persistent script #{id}")),
                Ok(_) => fail("internal error: unexpected page reply"),
                Err(e) => fail(e),
            };
        }
        let Some(expression) = p.expression else {
            return fail("failed to deserialize parameters: missing field `expression`");
        };
        if expression.trim().is_empty() {
            return fail("expression must not be empty");
        }
        let isolated = match p.world.as_deref() {
            None | Some("page") => false,
            Some("isolated") => true,
            Some(o) => return fail(format!("unknown world {o:?}: use page or isolated")),
        };
        if p.persist == Some(true) {
            if p.await_promise.is_some() || p.max_chars.is_some() || p.cursor.is_some() {
                return fail("a persistent script returns no value: call it without await_promise, max_chars and cursor");
            }
            return match self.page_call(Op::AddInitScript(expression, isolated), QUICK_DEADLINE).await {
                Ok(Out::InitScript(Some(id), unconfirmed)) => {
                    let runs = if unconfirmed.is_empty() { "runs in every document" } else { "set for documents" };
                    let text = format!("persistent script #{id}: {runs} opened from now on, not in the open ones; take it off with remove={id}");
                    Ok(script_reply(text, json!({"persist": id}), &unconfirmed))
                }
                Ok(_) => fail("internal error: unexpected page reply"),
                Err(e) => fail(e),
            };
        }
        let max = p.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
        if max == 0 {
            return fail("max_chars must be positive");
        }
        let max = max.min(MAX_CHARS_LIMIT);
        let cursor = p.cursor.unwrap_or(0);
        let wait = p.await_promise.unwrap_or(false);
        let op = if isolated { Op::EvaluateIsolated(expression, wait) } else { Op::Evaluate(expression, wait) };
        match self.page_call(op, EVALUATE_DEADLINE).await {
            Ok(Out::Evaluated(Evaluated::Json(j))) => {
                let total = j.chars().count();
                if let Some(e) = past_end(cursor, total) {
                    return fail(e);
                }
                let (s, next) = slice_chars(&j, cursor, max);
                let mut text = s;
                let mut meta = json!({"total_chars": total, "cursor": cursor});
                if next < total {
                    text.push_str(&format!(
                        "\n[truncated: {} more chars; next_cursor: {next}, or raise max_chars (at most {MAX_CHARS_LIMIT})]",
                        total - next
                    ));
                    meta["next_cursor"] = json!(next);
                }
                let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
                r.structured_content = Some(meta);
                Ok(r)
            }
            Ok(Out::Evaluated(Evaluated::Opaque(d))) => {
                Ok(CallToolResult::success(vec![ContentBlock::text(format!("(not JSON) {d}"))]))
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            // Начало текста исключения скрипта (`Page::evaluate`); у прочих отказов выражение ни при чём.
            Err(e) if e.starts_with("Uncaught") => fail(format!("{e}\nhint: fix the expression, or call snapshot to see the page")),
            Err(e) if e.starts_with("terminated by the watchdog") => fail(format!("{e}\nhint: make the expression do less work, or fix its endless loop")),
            Err(e) => fail(e),
        }
    }

    #[tool(name = "console_messages", description = CONSOLE_DESCRIPTION)]
    async fn console_messages(&self, Parameters(mut p): Parameters<ConsoleParams>) -> Result<CallToolResult, ErrorData> {
        if let Some(l) = &mut p.level {
            *l = l.to_ascii_lowercase();
            if l == "warning" {
                *l = "warn".into();
            }
            if !["log", "info", "warn", "error", "debug"].contains(&l.as_str()) {
                return fail(format!("unknown level {l:?}: use log, info, warning, error or debug"));
            }
        }
        match self.page_call(Op::ConsoleItems(p.since), QUICK_DEADLINE).await {
            Ok(Out::ConsoleItems(Some((items, lost)))) => {
                let limit = p.limit.unwrap_or(DEFAULT_CONSOLE_LIMIT).clamp(1, MAX_CONSOLE_LIMIT);
                // Документ ещё молчит: отметка — по всей книге, иначе следующий `since` вернул бы прежние страницы.
                let mark = match p.since {
                    Some(n) => n,
                    None if !items.is_empty() => 0,
                    None => match self.page_call(Op::ConsoleItems(Some(0)), QUICK_DEADLINE).await {
                        Ok(Out::ConsoleItems(Some((book, _)))) => book.last().map_or(0, |m| m.id),
                        Ok(_) => return fail("internal error: unexpected page reply"),
                        Err(e) => return fail(e),
                    },
                };
                return Ok(report::console((&items, lost), p.filter.as_deref(), p.level.as_deref(), limit, p.cursor.unwrap_or(0), mark));
            }
            Ok(Out::ConsoleItems(None)) if p.since.is_some() => return fail(format!("since: the console log with numbers {}", crate::capture::NO_CAPTURE)),
            Ok(Out::ConsoleItems(None)) => {}
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        }
        match self.page_call(Op::ConsoleEntries, QUICK_DEADLINE).await {
            Ok(Out::ConsoleEntries(Some(entries))) => return Ok(console_entries_result(&entries, &p)),
            Ok(Out::ConsoleEntries(None)) => {
                if p.level.is_some() {
                    return fail("level filter needs a console log, which this page backend does not keep (only script errors)");
                }
            }
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        }
        match self.page_call(Op::Console, QUICK_DEADLINE).await {
            Ok(Out::Console(c)) => {
                let needle = p.filter.as_deref().map(str::to_lowercase);
                let hits: Vec<&String> = c
                    .messages
                    .iter()
                    .filter(|m| needle.as_ref().is_none_or(|n| m.to_lowercase().contains(n)))
                    .collect();
                let limit = p.limit.unwrap_or(DEFAULT_CONSOLE_LIMIT).clamp(1, MAX_CONSOLE_LIMIT);
                let from = p.cursor.unwrap_or(0).min(hits.len());
                let end = (from + limit).min(hits.len());
                let mut text = format!("errors: {}", c.total);
                if c.total > c.messages.len() {
                    text.push_str(&format!(" (last {} kept by the page)", c.messages.len()));
                }
                if needle.is_some() {
                    text.push_str(&format!(", matching: {}", hits.len()));
                }
                let shown: Vec<String> = hits[from..end]
                    .iter()
                    .map(|m| {
                        let t: String = m.chars().take(CONSOLE_MESSAGE_CHARS).collect();
                        if t.len() < m.len() { format!("{t}…") } else { t }
                    })
                    .collect();
                for m in &shown {
                    text.push('\n');
                    text.push_str(m);
                }
                let mut meta = json!({"total": c.total, "matching": hits.len(), "messages": shown});
                if end < hits.len() {
                    text.push_str(&format!("\n[{} more; next_cursor: {end}]", hits.len() - end));
                    meta["next_cursor"] = json!(end);
                }
                let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
                r.structured_content = Some(meta);
                Ok(r)
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) => fail(e),
        }
    }

    #[tool(name = "wait_for", description = WAIT_FOR_DESCRIPTION)]
    async fn wait_for(&self, Parameters(p): Parameters<WaitForParams>) -> Result<CallToolResult, ErrorData> {
        const ONE_OF: &str = "give exactly one of: non-empty text, network_idle=true, dom_change=true, selector, expression, or response_url";
        let state = match p.state.as_deref().map(SelState::parse) {
            None => SelState::Visible,
            Some(Some(s)) => s,
            Some(None) => return fail("state must be visible, hidden, attached or detached"),
        };
        if p.state.is_some() && p.selector.is_none() {
            return fail("state needs selector");
        }
        if p.since.is_some() && p.response_url.is_none() {
            return fail("since needs response_url");
        }
        let (idle, change) = (p.network_idle.unwrap_or(false), p.dom_change.unwrap_or(false));
        if let Some(pattern) = p.response_url {
            if pattern.trim().is_empty() || p.text.is_some() || idle || change || p.selector.is_some() || p.expression.is_some() {
                return fail(ONE_OF);
            }
            let scope = p.since.map_or(RequestScope::Document, RequestScope::Since);
            return self.wait_for_response(pattern, scope, p.timeout_ms).await;
        }
        let cond = match (p.text, idle, change, p.selector, p.expression) {
            (Some(t), false, false, None, None) if !t.is_empty() => WaitCond::Text(t),
            (None, true, false, None, None) => WaitCond::NetworkIdle,
            (None, false, true, None, None) => WaitCond::DomChange,
            (None, false, false, Some(s), None) if !s.trim().is_empty() => WaitCond::Selector(s, state),
            (None, false, false, None, Some(e)) if !e.trim().is_empty() => WaitCond::Expression(e),
            _ => return fail(ONE_OF),
        };
        let case = if matches!(cond, WaitCond::Text(_)) { " (text is case-sensitive)" } else { "" };
        let t = Duration::from_millis(p.timeout_ms.unwrap_or(DEFAULT_WAIT_FOR_MS).min(MAX_WAIT_MS));
        match self.page_call(Op::WaitFor(cond, t), EVALUATE_DEADLINE + t).await {
            Ok(Out::Waited(found)) => {
                let mut r = CallToolResult::success(vec![ContentBlock::text(if found { "found".to_string() } else { format!("timeout: condition not met{case}; call snapshot or network_requests to see the page state, or raise timeout_ms") })]);
                r.structured_content = Some(json!({"found": found}));
                Ok(r)
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) => fail(e),
        }
    }

    #[tool(name = "click", description = CLICK_DESCRIPTION)]
    async fn click(&self, Parameters(p): Parameters<ClickParams>) -> Result<CallToolResult, ErrorData> {
        match self.page_call(Op::Click(p.ref_id), EVALUATE_DEADLINE).await {
            Ok(out) => self.input_done(Ok(out), "clicked").await,
            Err(e) => fail(input_error("", &e, "")),
        }
    }

    #[tool(name = "network_requests", description = NETWORK_DESCRIPTION)]
    async fn network_requests(&self, Parameters(p): Parameters<NetworkParams>) -> Result<CallToolResult, ErrorData> {
        let status = match p.status.as_deref().map(StatusFilter::parse).transpose() {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        let filter = RequestFilter { text: p.filter, resource_type: p.resource_type, method: p.method, status };
        let limit = p.limit.unwrap_or(DEFAULT_NETWORK_LIMIT).clamp(1, MAX_NETWORK_LIMIT);
        let from = p.cursor.unwrap_or(0);
        let scope = p.since.map_or(RequestScope::Document, RequestScope::Since);
        match self.page_call(Op::Requests(scope), QUICK_DEADLINE).await {
            Ok(Out::Requests(Some(all))) => return Ok(report::requests(&all, &filter, limit, from, true)),
            Ok(Out::Requests(None)) if p.since.is_some() => return fail(format!("since: the request log with numbers {}", crate::capture::NO_CAPTURE)),
            Ok(Out::Requests(None)) => {}
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        }
        match self.page_call(Op::Network, QUICK_DEADLINE).await {
            Ok(Out::Network(v)) => {
                let all = Requests { list: v.into_iter().map(unnumbered).collect(), ..Requests::default() };
                Ok(report::requests(&all, &filter, limit, from, false))
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) => fail(e),
        }
    }

    #[tool(name = "network_request", description = NETWORK_REQUEST_DESCRIPTION)]
    async fn network_request(&self, Parameters(p): Parameters<NetworkRequestParams>) -> Result<CallToolResult, ErrorData> {
        let part = p.part.as_deref().unwrap_or("all");
        if !["all", "request_headers", "response_headers", "request_body", "response_body", "frames"].contains(&part) {
            return fail(format!("unknown part {part:?}: use all, request_headers, response_headers, request_body, response_body or frames"));
        }
        if p.save_to.as_deref() == Some("") {
            return fail("save_to must be a file path");
        }
        if p.save_to.is_some() && part.ends_with("_headers") {
            return fail("save_to writes a body or frames: use part=response_body, part=request_body or part=frames");
        }
        let max = p.max_chars.unwrap_or(DEFAULT_MAX_CHARS).min(MAX_CHARS_LIMIT);
        let (r, frames) = match self.page_call(Op::Request(p.id), QUICK_DEADLINE).await {
            Ok(Out::Request(r, f)) => (*r, f),
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        };
        let mut meta = report::record(&r);
        let mut text = Vec::new();
        match part {
            "all" => {
                text.extend([report::summary(&r), report::request_headers(&r), report::response_headers(&r)]);
                let socket = ["websocket", "eventsource"].iter().any(|t| r.resource_type.eq_ignore_ascii_case(t));
                if socket || r.frames > 0 {
                    if p.save_to.is_some() {
                        return fail("this request has frames: use part=frames with save_to");
                    }
                    if let Err(e) = self.put_frames(&r, frames, max, &mut text, &mut meta).await {
                        return fail(e);
                    }
                }
            }
            "frames" => match p.save_to.clone() {
                None => {
                    if let Err(e) = self.put_frames(&r, frames, max, &mut text, &mut meta).await {
                        return fail(e);
                    }
                }
                Some(to) => {
                    let (count, request) = (frames.len(), r.clone());
                    let path = std::path::PathBuf::from(&to);
                    let done = tokio::task::spawn_blocking(move || write_frames(&request, &frames, &path));
                    if let Err(e) = done.await.unwrap_or_else(|_| Err("cannot write the frames".into())) {
                        return fail(e);
                    }
                    text.push(format!("frames: {count} of {} saved to {to}, one JSON object per line", r.frames));
                    meta["framesFile"] = json!(to);
                }
            },
            "request_headers" => text.push(report::request_headers(&r)),
            "response_headers" => text.push(report::response_headers(&r)),
            _ => {}
        }
        for (name, body) in [("request_body", &r.request_body), ("response_body", &r.response_body)] {
            let sent = name == "request_body";
            if part != "all" && part != name {
                continue;
            }
            let to = p.save_to.clone().filter(|_| part == name || name == "response_body");
            let (body, content_type, spill) = (body.clone(), Some(report::mime(&r, sent)).filter(|t| !t.is_empty()).map(str::to_string), self.spill.clone());
            let file = format!("{}-{name}.{}", r.id, report::extension(content_type.as_deref()));
            let out = tokio::task::spawn_blocking(move || body_part(name, &body, content_type.as_deref(), max, to.as_deref(), &file, &spill))
                .await
                .unwrap_or_else(|_| Err("cannot read the body".into()));
            match out {
                Ok((t, m)) => {
                    text.push(t);
                    report::put_body(&mut meta, sent, m);
                }
                Err(e) => return fail(e),
            }
        }
        Ok(report::result(text.join("\n"), meta))
    }

    #[tool(name = "page_source", description = PAGE_SOURCE_DESCRIPTION)]
    async fn page_source(&self, Parameters(p): Parameters<PageSourceParams>) -> Result<CallToolResult, ErrorData> {
        let part = p.part.as_deref().unwrap_or("original");
        let (html, id) = match part {
            "original" => match self.original_html().await {
                Ok((html, id)) => (html, Some(id)),
                Err(e) => return fail(e),
            },
            "rendered" => match self.page_call(Op::ReadPage(RENDERED_HTML.into()), EVALUATE_DEADLINE).await {
                Ok(Out::Evaluated(Evaluated::Json(j))) => match serde_json::from_str::<String>(&j) {
                    Ok(t) => (t, None),
                    Err(_) => return fail("the document has no HTML"),
                },
                Ok(_) => return fail("internal error: unexpected page reply"),
                Err(e) => return fail(e),
            },
            "resources" if p.save_to.is_some() => return fail("save_to works with part=original or part=rendered; to save a resource call network_request with its number and save_to"),
            "resources" => return self.page_resources().await,
            o => return fail(format!("unknown part {o:?}: use original, rendered or resources")),
        };
        let total = html.chars().count();
        let mut meta = json!({"part": part, "request": id, "total_chars": total});
        if let Some(to) = p.save_to {
            if to.is_empty() {
                return fail("save_to must be a file path");
            }
            let (file, bytes) = (std::path::PathBuf::from(&to), html.len());
            let done = tokio::task::spawn_blocking(move || crate::storage_state::write_private(&file, html.as_bytes()))
                .await
                .unwrap_or_else(|_| Err("cannot write the file".into()));
            if let Err(e) = done {
                return fail(e);
            }
            meta["path"] = json!(to);
            meta["bytes"] = json!(bytes);
            return Ok(report::result(format!("{part} HTML: {total} characters, {bytes} bytes (UTF-8), saved to {to}"), meta));
        }
        let max = p.max_chars.unwrap_or(DEFAULT_MAX_CHARS).clamp(1, MAX_CHARS_LIMIT);
        let cursor = p.cursor.unwrap_or(0);
        if let Some(e) = past_end(cursor, total) {
            return fail(e);
        }
        let (mut text, next) = slice_chars(&html, cursor, max);
        if next < total {
            text.push_str(&format!("\n[truncated: {} more chars; next_cursor: {next}, or save_to a file]", total - next));
            meta["next_cursor"] = json!(next);
        }
        Ok(report::result(text, meta))
    }

    #[tool(name = "history", description = HISTORY_DESCRIPTION)]
    async fn history(&self, Parameters(p): Parameters<HistoryParams>) -> Result<CallToolResult, ErrorData> {
        let delta = match p.action.as_str() {
            "back" => -1,
            "forward" => 1,
            "reload" => 0,
            o => return fail(format!("unknown action {o:?}: use back, forward or reload")),
        };
        self.go(delta, p.wait_ms).await
    }

    #[tool(name = "cookies", description = COOKIES_DESCRIPTION)]
    async fn cookies(&self, Parameters(p): Parameters<CookiesParams>) -> Result<CallToolResult, ErrorData> {
        if usize::from(p.clear.unwrap_or(false)) + usize::from(p.save_state.is_some()) + usize::from(p.load_state.is_some()) > 1 {
            return fail("give at most one of clear, save_state, load_state");
        }
        if let Some(path) = &p.load_state {
            if p.domain.is_some() {
                return fail("domain does not apply to load_state");
            }
            return self.load_state(path).await;
        }
        let jar = self.client.cookies();
        let dom = p.domain.as_deref().map(|d| d.trim().trim_start_matches('.').to_ascii_lowercase());
        let matches = |cd: &str| match &dom {
            None => true,
            Some(d) => {
                let c = cd.trim_start_matches('.').to_ascii_lowercase();
                d == &c || d.ends_with(&format!(".{c}"))
            }
        };
        if let Some(path) = &p.save_state {
            let cookies = jar.get_all_cookie_details().into_iter().filter(|c| matches(&c.info.domain)).collect();
            return self.save_state(path, cookies, dom.as_deref()).await;
        }
        let all: Vec<_> = jar.get_all_cookies().into_iter().filter(|c| matches(&c.domain)).collect();
        if p.clear.unwrap_or(false) {
            if dom.is_none() {
                jar.clear();
            } else {
                for c in &all {
                    jar.delete_cookies_filtered(&c.name, &c.domain, Some(&c.path));
                }
            }
            let mut r = CallToolResult::success(vec![ContentBlock::text(format!("cleared: {}", all.len()))]);
            r.structured_content = Some(json!({"cleared": all.len()}));
            return Ok(r);
        }
        let mut text = format!("cookies: {}", all.len());
        let mut list = Vec::new();
        for c in &all {
            let mut flags = String::new();
            if c.secure {
                flags.push_str(" secure");
            }
            if c.http_only {
                flags.push_str(" httponly");
            }
            text.push_str(&format!("\n{}={} (domain {}, path {}{flags})", c.name, c.value, c.domain, c.path));
            list.push(json!({"name": c.name, "value": c.value, "domain": c.domain, "path": c.path,
                "secure": c.secure, "http_only": c.http_only, "same_site": c.same_site, "expires": c.expires}));
        }
        let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
        r.structured_content = Some(json!({"cookies": list}));
        Ok(r)
    }

    #[tool(name = "fill", description = FILL_DESCRIPTION)]
    async fn fill(&self, Parameters(p): Parameters<FillParams>) -> Result<CallToolResult, ErrorData> {
        let mode = match parse_mode(p.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        let single = p.fields.is_none();
        let fields = match (p.fields, p.ref_id) {
            (None, Some(r)) => match put(p.text, p.values, p.checked) {
                Ok(x) => vec![(r, x)],
                Err(e) => return fail(e),
            },
            (Some(f), None) if p.text.is_none() && p.values.is_none() && p.checked.is_none() && !f.is_empty() => {
                let mut all = Vec::with_capacity(f.len());
                for (i, f) in f.into_iter().enumerate() {
                    match put(f.text, f.values, f.checked) {
                        Ok(x) => all.push((f.ref_id, x)),
                        Err(e) => return fail(format!("field {} (ref {}): {e}", i + 1, f.ref_id)),
                    }
                }
                all
            }
            _ => return fail("give ref with text, values or checked, or a non-empty fields list (not both)"),
        };
        // Неверная ссылка обнаруживается до первого действия, а не на середине формы.
        if !single || p.submit.is_some() {
            let tab = *lock(&self.tab);
            let snaps = lock(&self.snaps);
            let all = fields.iter().map(|f| f.0).enumerate().map(|(i, r)| (format!("field {}", i + 1), r));
            for (what, r) in all.chain(p.submit.map(|r| ("submit".to_string(), r))) {
                if let Err(e) = snaps.resolve(tab, r) {
                    return fail(input_error(&format!("{what} (ref {r}): "), &e, ""));
                }
            }
        }
        let count = fields.len();
        let mut done = crate::Clicked::default();
        for (i, (r, x)) in fields.into_iter().enumerate() {
            let label = if single { String::new() } else { format!("field {} (ref {r}): ", i + 1) };
            if done.navigated {
                return fail(navigated_away(&format!("{label}not filled: an earlier field"), &done.url));
            }
            if let Some(id) = done.current_tab() {
                return fail(format!("{label}not filled: an earlier field opened tab {id}, now current; tabs action=select returns to the form"));
            }
            let out = match x {
                Put::Text(t) => self.page_call(Op::Fill(r, unseal(&t), mode), EVALUATE_DEADLINE).await,
                Put::Values(v) => self.page_call(Op::Select(r, v.iter().map(|v| unseal(v)).collect(), mode), EVALUATE_DEADLINE).await,
                Put::Checked(want) => self.set_checked(r, want).await,
            };
            match out {
                Ok(Out::Clicked(c)) => done = done.then(c),
                Ok(_) => return fail("internal error: unexpected page reply"),
                Err(e) if single => return fail(input_error("", &e, "")),
                Err(e) => return fail(input_error(&label, &e, &format!(" ({i} field(s) filled before it)"))),
            }
        }
        let mut verb = if single { "filled".to_string() } else { format!("filled {count} fields") };
        if let Some(r) = p.submit {
            if done.navigated {
                return fail(navigated_away("submit not clicked: filling already", &done.url));
            }
            if let Some(id) = done.current_tab() {
                return fail(format!("submit not clicked: filling opened tab {id}, now current; tabs action=select returns to the form"));
            }
            match self.page_call(Op::Click(r), EVALUATE_DEADLINE).await {
                Ok(Out::Clicked(c)) => done = done.then(c),
                Ok(_) => return fail("internal error: unexpected page reply"),
                Err(e) => return fail(input_error(&format!("submit (ref {r}): "), &e, " (fields are filled)")),
            }
            verb.push_str(" and submitted");
        }
        self.input_done(Ok(Out::Clicked(done)), &verb).await
    }

    /// checkbox и radio — тем же кликом, что `click`, и только если состояние другое.
    async fn set_checked(&self, ref_id: u32, want: bool) -> Result<Out, String> {
        // Без `begin`: ссылки последнего снимка агента остаются в силе, пока документ тот же.
        let (tab, out) = self.page_call_in(Op::SnapshotRefs, SNAPSHOT_DEADLINE).await;
        let tree = match out? {
            Out::Snapshot(t) => t,
            _ => return Err("internal error: unexpected page reply".into()),
        };
        let node = {
            let mut snaps = lock(&self.snaps);
            let same = snaps.unseen(tab, tree.document, &tree.url);
            snaps.resolve(tab, ref_id).map_err(|e| if same { e } else { format!("ref {ref_id} is not in the document") })?.to_string()
        };
        match check_state(&tree.nodes, &node).flatten() {
            None => Err(format!("ref {ref_id} is not a checkbox or radio button")),
            Some((_, have)) if have == want => Ok(Out::Clicked(crate::Clicked { url: tree.url, ..Default::default() })),
            Some((true, _)) if !want => Err("a radio button cannot be unchecked: check another one of its group".into()),
            Some(_) => {
                let out = self.page_call(Op::Click(ref_id), EVALUATE_DEADLINE).await?;
                if matches!(&out, Out::Clicked(c) if c.navigated || c.current_tab().is_some()) {
                    return Ok(out);
                }
                // Щелчок страница может отменить или обработать позже: ответ «заполнено» — только
                // если состояние стало нужным. Исчезнувший элемент проверить нечем.
                for attempt in 0..5 {
                    if attempt > 0 {
                        let step = Duration::from_millis(100);
                        let _ = self.page_call(Op::WaitFor(WaitCond::DomChange, step), EVALUATE_DEADLINE).await;
                    }
                    let (tab, now) = self.page_call_in(Op::SnapshotRefs, SNAPSHOT_DEADLINE).await;
                    let tree = match now? {
                        Out::Snapshot(t) => t,
                        _ => return Err("internal error: unexpected page reply".into()),
                    };
                    // Страница ушла уже после ответа на щелчок: на новой под той же ссылкой чужой элемент.
                    if !lock(&self.snaps).unseen(tab, tree.document, &tree.url) {
                        let Out::Clicked(c) = out else { return Ok(out) };
                        return Ok(Out::Clicked(crate::Clicked { navigated: true, url: tree.url, ..c }));
                    }
                    if check_state(&tree.nodes, &node).flatten().is_none_or(|(_, have)| have == want) {
                        return Ok(out);
                    }
                }
                let state = if want { "unchecked" } else { "checked" };
                Err(format!("ref {ref_id} was clicked but is still {state}: the page did not accept the change"))
            }
        }
    }

    #[tool(name = "type", description = TYPE_DESCRIPTION)]
    async fn type_text(&self, Parameters(p): Parameters<TypeParams>) -> Result<CallToolResult, ErrorData> {
        let mode = match parse_mode(p.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        let r = self.page_call(Op::Type(p.ref_id, unseal(&p.text), p.submit.unwrap_or(false), mode), TYPE_DEADLINE).await;
        if let Some((url, undone)) = r.as_ref().err().and_then(|e| crate::snapref::left(e)) {
            let undone = input_error("", undone, "");
            return fail(if url.is_empty() { undone } else { navigated_away(&format!("{undone}: the page"), url) });
        }
        self.input_done(r, "typed").await
    }

    #[tool(name = "press_key", description = PRESS_KEY_DESCRIPTION)]
    async fn press_key(&self, Parameters(p): Parameters<PressKeyParams>) -> Result<CallToolResult, ErrorData> {
        if p.key.is_empty() {
            return fail("key must not be empty");
        }
        let mode = match parse_mode(p.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        let r = self.page_call(Op::PressKey(p.key, mode), EVALUATE_DEADLINE).await;
        self.input_done(r, "pressed").await
    }

    #[tool(name = "hover", description = HOVER_DESCRIPTION)]
    async fn hover(&self, Parameters(p): Parameters<HoverParams>) -> Result<CallToolResult, ErrorData> {
        let mode = match parse_mode(p.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        let r = self.page_call(Op::Hover(p.ref_id, mode), EVALUATE_DEADLINE).await;
        self.input_done(r, "hovered").await
    }

    #[tool(name = "upload", description = UPLOAD_DESCRIPTION)]
    async fn upload(&self, Parameters(p): Parameters<UploadParams>) -> Result<CallToolResult, ErrorData> {
        let mode = match parse_mode(p.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        if p.paths.is_empty() {
            return fail("paths must name at least one file");
        }
        let files = match &self.uploads {
            Ok(d) => d.files(&p.paths),
            Err(e) => Err(format!("{e}; start untra mcp with --upload-dir <dir>")),
        };
        let files = match files {
            Ok(f) => f,
            Err(e) => return fail(format!("not uploaded: {}", one_line(&e))),
        };
        let names: Vec<_> = files.iter().filter_map(|f| std::path::Path::new(f).file_name()?.to_str()).collect();
        let verb = page_text(&one_line(&format!("chosen: {}", names.join(", "))));
        let r = self.page_call(Op::Upload(p.ref_id, files, mode), TYPE_DEADLINE).await;
        self.input_done(r, &verb).await
    }

    #[tool(name = "scroll", description = SCROLL_DESCRIPTION)]
    async fn scroll(&self, Parameters(p): Parameters<ScrollParams>) -> Result<CallToolResult, ErrorData> {
        let (dx, dy) = (p.dx.unwrap_or(0.0), p.dy.unwrap_or(0.0));
        if !dx.is_finite() || !dy.is_finite() {
            return fail("dx and dy must be finite numbers");
        }
        if p.ref_id.is_none() && dx == 0.0 && dy == 0.0 {
            return fail("give dx/dy (pixels) or ref (element to bring into view)");
        }
        if p.ref_id.is_some() && (dx != 0.0 || dy != 0.0) {
            return fail("give either ref or dx/dy, not both");
        }
        let mode = match parse_mode(p.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        match self.page_call(Op::Scroll(p.ref_id, dx, dy, mode), TYPE_DEADLINE).await {
            Ok(Out::Scrolled(s)) => {
                let mut r = CallToolResult::success(vec![ContentBlock::text(scrolled_text(&s, p.ref_id.is_some()))]);
                r.structured_content = Some(json!({"x": s.x, "y": s.y, "moved": s.page || s.inner, "end": s.end}));
                Ok(r)
            }
            // Прокрутка увела страницу.
            Ok(Out::Clicked(c)) => self.input_done(Ok(Out::Clicked(c)), "scrolled").await,
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) => fail(input_error("", &e, "")),
        }
    }

    #[tool(name = "tabs", description = TABS_DESCRIPTION)]
    async fn tabs(&self, Parameters(p): Parameters<TabsParams>) -> Result<CallToolResult, ErrorData> {
        let action = p.action.as_str();
        if action == "new" && p.id.is_some() {
            return fail("action new takes no id");
        }
        if matches!(action, "list" | "select" | "close") && p.url.is_some() {
            return fail(format!("action {action} takes no url"));
        }
        if action == "list" && p.id.is_some() {
            return fail("action list takes no id");
        }
        match action {
            "new" => self.tab_new(p.url.as_deref(), p.wait_ms).await,
            "list" => match self.page_call(Op::TabList, QUICK_DEADLINE).await {
                Ok(Out::Tabs(t)) => Ok(tabs_result(&t)),
                Ok(_) => fail("internal error: unexpected page reply"),
                Err(e) => fail(e),
            },
            "select" => {
                let Some(id) = p.id else {
                    return fail("id is required: take it from tabs with action=list");
                };
                match self.page_call(Op::TabSelect(id), QUICK_DEADLINE).await {
                    Ok(Out::Tab(t)) => Ok(tab_result("selected", &t)),
                    Ok(_) => fail("internal error: unexpected page reply"),
                    Err(e) => fail(e),
                }
            }
            "close" => self.tab_close(p.id).await,
            o => fail(format!("unknown action {o:?}: use new, list, select or close")),
        }
    }

    #[tool(name = "screenshot", description = SCREENSHOT_DESCRIPTION)]
    async fn screenshot(&self, Parameters(p): Parameters<ScreenshotParams>) -> Result<CallToolResult, ErrorData> {
        let format = match p.format.as_deref() {
            None | Some("png") => ShotFormat::Png,
            Some("jpeg") | Some("jpg") => ShotFormat::Jpeg,
            Some(o) => return fail(format!("unknown format \"{o}\": use png or jpeg")),
        };
        if let Some(q) = p.quality {
            if format != ShotFormat::Jpeg {
                return fail("quality applies to jpeg only");
            }
            if !(1..=100).contains(&q) {
                return fail("quality must be 1-100");
            }
        }
        let full_page = p.full_page.unwrap_or(false);
        match self.page_call(Op::Screenshot(ShotOptions { format, quality: p.quality, full_page }), EVALUATE_DEADLINE).await {
            Ok(Out::Shot(crate::Shot { bytes, unloaded })) => {
                let mut text = format!("screenshot: {} bytes, {}{}", bytes.len(), format.mime(), if full_page { ", full page" } else { "" });
                let mut meta = json!({"mime_type": format.mime(), "bytes": bytes.len(), "full_page": full_page});
                if let Some(line) = unloaded_line(&unloaded) {
                    text.push_str(&format!("\n{line}"));
                    meta["unloaded"] = unloaded_json(&unloaded);
                }
                let mut r = CallToolResult::success(vec![ContentBlock::image(base64(&bytes), format.mime()), ContentBlock::text(text)]);
                r.structured_content = Some(meta);
                Ok(r)
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) => fail(e),
        }
    }

    #[tool(name = "pdf", description = PDF_DESCRIPTION)]
    async fn pdf(&self, Parameters(p): Parameters<PdfParams>) -> Result<CallToolResult, ErrorData> {
        if p.path.is_empty() {
            return fail("pdf needs a file path");
        }
        let params = serde_json::to_value(&p).unwrap_or_default();
        // Команда и её ответ — как у CDP: печать одна, у `PageBackend`.
        let data = match self.page_call(Op::Remote("Page.printToPDF".into(), params), EVALUATE_DEADLINE).await {
            Ok(Out::Value(v)) => v["data"].as_str().and_then(unbase64),
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(format!("pdf failed: {e}")),
        };
        let Some(data) = data else { return fail("internal error: unexpected page reply") };
        let (pages, bytes) = (pdf_pages(&data), data.len());
        // Путь — по правилам `cookies save_state`.
        let file = std::path::PathBuf::from(&p.path);
        let done = tokio::task::spawn_blocking(move || crate::storage_state::write_private(&file, &data))
            .await
            .unwrap_or_else(|_| Err("cannot write the PDF".into()));
        if let Err(e) = done {
            return fail(e);
        }
        let mut r = CallToolResult::success(vec![ContentBlock::text(format!("saved: {pages} page(s), {bytes} bytes to {}", p.path))]);
        r.structured_content = Some(json!({"path": p.path, "pages": pages, "bytes": bytes}));
        Ok(r)
    }
}

/// Ответ о постоянном скрипте; вкладки, не подтвердившие перемену, названы в тексте и в `unconfirmed`.
fn script_reply(mut text: String, mut meta: serde_json::Value, unconfirmed: &[(u32, String)]) -> CallToolResult {
    if !unconfirmed.is_empty() {
        // Причину отказа даёт страница — она ограничена, как строка.
        let tabs: Vec<(u32, String)> = unconfirmed.iter().map(|(tab, state)| (*tab, report::cut(state, report::LINE_CHARS))).collect();
        let named: Vec<String> = tabs.iter().map(|(tab, state)| format!("tab {tab} ({state})")).collect();
        text.push_str(&format!(
            "\nnot confirmed by {}: a busy or silent tab gets the change after its current call, one without a page when it starts one, \
             one that refused retries before its next call",
            named.join(", ")
        ));
        meta["unconfirmed"] = tabs.iter().map(|(tab, state)| json!({"tab": tab, "state": state})).collect();
    }
    report::result(text, meta)
}

/// Сколько адресов незагруженного идёт в строку; все — в JSON.
const UNLOADED_SHOWN: usize = 10;

/// Адрес незагруженного в пределе строки и, если он обрезан, полная длина.
fn unloaded_url(url: &str) -> (String, Option<u64>) {
    let size = crate::capture::cut_url(url);
    match url.chars().nth(report::LINE_CHARS) {
        Some(_) => (report::cut(url, report::LINE_CHARS), size.or(Some(url.len() as u64))),
        None => (url.to_string(), size),
    }
}

/// Строка о том, чего к снимку не дождались на всей странице; нечего назвать — `None`.
pub fn unloaded_line(list: &[(String, String)]) -> Option<String> {
    let name = |(kind, url): &(String, String)| match unloaded_url(url) {
        (url, Some(n)) => format!("{kind} {url} (cut: the URL is {n} bytes)"),
        (url, None) => format!("{kind} {url}"),
    };
    let names: Vec<String> = list.iter().take(UNLOADED_SHOWN).map(name).collect();
    let more = if list.len() > UNLOADED_SHOWN { format!(", and {} more", list.len() - UNLOADED_SHOWN) } else { String::new() };
    (!list.is_empty()).then(|| format!("not loaded anywhere on the page, not only in this shot ({}): {}{more}", list.len(), names.join(", ")))
}

pub fn unloaded_json(list: &[(String, String)]) -> serde_json::Value {
    let entry = |(kind, url): &(String, String)| {
        let (url, size) = unloaded_url(url);
        let mut v = json!({"kind": kind, "url": url});
        if let Some(n) = size {
            v["urlSize"] = json!(n);
        }
        v
    };
    list.iter().map(entry).collect()
}

/// HTML документа после скриптов; считается в изолированном мире.
const RENDERED_HTML: &str = r#"(() => {
    const t = document.doctype, e = document.documentElement;
    let s = '';
    if (t) {
        s = '<!DOCTYPE ' + t.name;
        if (t.publicId) s += ' PUBLIC "' + t.publicId + '"';
        else if (t.systemId) s += ' SYSTEM';
        if (t.systemId) s += ' "' + t.systemId + '"';
        s += '>\n';
    }
    return e ? s + e.outerHTML : null;
})()"#;

/// Стили и скрипты дерева документа: вид, адрес (у встроенных `null`) и длина встроенного текста.
const RESOURCES: &str = r#"Array.from(document.querySelectorAll('link[rel~="stylesheet" i], style, script'), e => {
    const script = e.localName === 'script', url = script ? (e.hasAttribute('src') ? e.src : null) : e.localName === 'link' ? e.href : null;
    return { kind: script ? 'script' : 'stylesheet', url, chars: url === null ? e.textContent.length : null };
})"#;

#[derive(Deserialize)]
struct Resource {
    kind: String,
    url: Option<String>,
    chars: Option<u64>,
}

fn resource_list(tree: &[Resource], log: &[NetRequest]) -> (String, serde_json::Value) {
    let mut seen = std::collections::HashSet::new();
    let (mut text, mut list) = (format!("in the document: {}", tree.len()), Vec::new());
    for r in tree {
        let Some(url) = &r.url else {
            text.push_str(&format!("\n{} inline, {} characters", r.kind, r.chars.unwrap_or(0)));
            list.push(json!({"kind": r.kind, "inline": true, "chars": r.chars}));
            continue;
        };
        let mut id = log.iter().rfind(|q| q.redirect_from.is_none() && crate::capture::same_url(&q.url, url)).map(|q| q.id);
        // Ответ с содержимым — у последнего звена перенаправлений.
        while let Some(at) = id {
            seen.insert(at);
            match log.iter().find(|q| q.redirect_from == Some(at)) {
                Some(q) if q.id > at => id = Some(q.id),
                _ => break,
            }
        }
        let number = id.map_or("request not collected".to_string(), |id| format!("#{id}"));
        text.push_str(&format!("\n{} {number} {url}", r.kind));
        list.push(json!({"kind": r.kind, "url": url, "request": id}));
    }
    let mut more = Vec::new();
    for q in log.iter().filter(|q| ["script", "stylesheet"].iter().any(|t| q.resource_type.eq_ignore_ascii_case(t)) && !seen.contains(&q.id)) {
        text.push_str(if more.is_empty() { "\nloaded besides them:" } else { "" });
        text.push_str(&format!("\n{} #{} {}", q.resource_type.to_ascii_lowercase(), q.id, report::shown_url(&q.url)));
        let mut v = json!({"kind": q.resource_type.to_ascii_lowercase(), "url": q.url, "request": q.id});
        report::put_url_size(&mut v, Some(&q.url));
        more.push(v);
    }
    (text, json!({"document": list, "besides": more}))
}

/// Запись бэкенда без журнала сессии: ни номера, ни заголовков, ни тел.
fn unnumbered(r: crate::session::NetRecord) -> NetRequest {
    let missing = || Body::NotCollected("this page backend keeps no bodies".into());
    NetRequest {
        id: 0,
        redirect_from: None,
        source: String::new(),
        frame: None,
        worker: None,
        initiator: Default::default(),
        method: r.method,
        url: r.url,
        resource_type: r.resource_type,
        request_headers: Vec::new(),
        headers_sent: false,
        request_body: missing(),
        state: match (r.failed, r.status) {
            (Some(e), _) => RequestState::Failed(e),
            (None, Some(_)) => RequestState::Finished,
            (None, None) => RequestState::Pending,
        },
        response: r.status.map(|status| Reply { status, status_text: String::new(), headers: Vec::new() }),
        response_body: missing(),
        started_us: 0,
        time_ms: r.duration_ms.map(|d| d as f64),
        timings: Vec::new(),
        from_cache: false,
        protocol: None,
        remote: None,
        encoded_size: None,
        decoded_size: r.bytes,
        frames: 0,
    }
}

/// Файл `file` в каталоге больших тел сессии; каталога нет — создаётся.
fn spill_path(spill: &Mutex<Option<Arc<SpillDir>>>, file: &str) -> Result<std::path::PathBuf, String> {
    let mut dir = lock(spill);
    if dir.is_none() {
        *dir = Some(Arc::new(SpillDir::new()?));
    }
    dir.as_ref().map(|d| d.path().join(file)).ok_or("no directory for bodies".into())
}

/// Кадры целиком, по строке JSON.
fn write_frames(r: &NetRequest, frames: &[SocketFrame], path: &std::path::Path) -> Result<(), String> {
    let mut out = String::new();
    for f in frames {
        out.push_str(&report::frame_json(r, f, None)?.to_string());
        out.push('\n');
    }
    crate::storage_state::write_private(path, out.as_bytes())
}

/// Тело `name` для ответа: короткий текст — в нём, двоичное и длинное — в файле `to` или `file` каталога сессии.
fn body_part(
    name: &str,
    body: &Body,
    content_type: Option<&str>,
    max: usize,
    to: Option<&str>,
    file: &str,
    spill: &Mutex<Option<Arc<SpillDir>>>,
) -> Result<(String, serde_json::Value), String> {
    if let Some(why) = report::absent(body) {
        if to.is_some() {
            return Err(format!("nothing to save: {name} is {why}"));
        }
        let state = match body {
            Body::None => "none",
            Body::Pending => "pending",
            _ => "not collected",
        };
        let more = match body {
            Body::None => json!({"text": "", "state": state}),
            Body::Pending => json!({"state": state, "note": why}),
            _ => json!({"truncated": true, "state": state, "note": why}),
        };
        return Ok((format!("{name}: {why}"), more));
    }
    let from_file;
    let (data, total): (&[u8], u64) = match body {
        // Уже лежит файлом и в ответ не поместится: копия не нужна.
        Body::File { path, len } if to.is_none() && *len > 4 * max as u64 => {
            return Ok((report::saved(name, *len, content_type, path), json!({"file": path, "truncated": false})));
        }
        Body::File { path, len } => {
            from_file = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            (&from_file, *len)
        }
        Body::Truncated { kept, total } => (kept, *total),
        Body::Bytes(b) => (b, b.len() as u64),
        _ => (&[], 0),
    };
    let (kept, cut) = (data.len() as u64, matches!(body, Body::Truncated { .. }));
    let note = if cut { format!(" [only the first {kept} of {total} bytes are collected]") } else { String::new() };
    if to.is_none()
        && let Some(t) = report::body_text(data, content_type).filter(|t| t.chars().count() <= max)
    {
        return Ok((format!("{name} ({kept} bytes){note}:\n{t}"), {
            let mut more = report::put_text(data);
            if cut {
                more["truncated"] = json!(true);
            }
            more
        }));
    }
    let path = match to {
        Some(to) => std::path::PathBuf::from(to),
        None => spill_path(spill, file)?,
    };
    crate::storage_state::write_private(&path, data)?;
    Ok((report::saved(name, kept, content_type, &path) + &note, json!({"file": path, "truncated": cut})))
}

impl Untra {
    async fn wait_for_response(&self, pattern: String, scope: RequestScope, timeout_ms: Option<u64>) -> Result<CallToolResult, ErrorData> {
        /// Строк подошедших запросов в ответе.
        const SHOWN: usize = 10;
        let t = Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_WAIT_FOR_MS).min(MAX_WAIT_MS));
        let r = match self.page_call(Op::WaitFor(WaitCond::Response(pattern, scope), t), EVALUATE_DEADLINE + t).await {
            Ok(Out::Requests(Some(r))) => r,
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        };
        let Some(last) = r.list.last() else {
            return Ok(report::result(
                "timeout: no matching request was answered; call network_requests to see the URLs, or raise timeout_ms".into(),
                json!({"found": false, "next_since": r.mark}),
            ));
        };
        let mut text = format!("found: request #{}; next since: {}", last.id, r.mark);
        if r.list.len() > SHOWN {
            text.push_str(&format!("\n[the last {SHOWN} of {}]", r.list.len()));
        }
        for q in &r.list[r.list.len().saturating_sub(SHOWN)..] {
            text.push('\n');
            text.push_str(&report::request_line(q));
        }
        let ids: Vec<u64> = r.list.iter().map(|q| q.id).collect();
        Ok(report::result(text, json!({"found": true, "id": last.id, "ids": ids, "next_since": r.mark})))
    }

    /// Запросы открытого документа; `None` — журнала нет.
    async fn document_requests(&self) -> Result<Option<Requests>, String> {
        match self.page_call(Op::Requests(RequestScope::Document), QUICK_DEADLINE).await? {
            Out::Requests(r) => Ok(r),
            _ => Err("internal error: unexpected page reply".into()),
        }
    }

    /// Тело ответа, из которого разобран открытый документ, текстом, и номер запроса.
    async fn original_html(&self) -> Result<(String, u64), String> {
        const OTHER: &str = "call page_source with part=rendered for the HTML the page has now";
        let all = self.document_requests().await?.ok_or(format!("the original HTML {}", crate::capture::NO_CAPTURE))?;
        let own = |r: &&NetRequest| r.source == "page" && r.resource_type.eq_ignore_ascii_case("document");
        let id = all.list.iter().rfind(own).map(|r| r.id).ok_or(format!("the original HTML is not collected: the log has no document request of this page; {OTHER}"))?;
        let r = match self.page_call(Op::Request(id), QUICK_DEADLINE).await? {
            Out::Request(r, _) => r,
            _ => return Err("internal error: unexpected page reply".into()),
        };
        if let Some(why) = report::absent(&r.response_body) {
            return Err(format!("the original HTML (request #{id}) is {why}; {OTHER}"));
        }
        let data = match &r.response_body {
            Body::File { path, .. } => {
                let path = path.clone();
                let read = tokio::task::spawn_blocking(move || std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display())));
                Arc::new(read.await.unwrap_or_else(|_| Err("cannot read the body".into()))?)
            }
            Body::Bytes(b) => b.clone(),
            Body::Truncated { kept, total } => {
                return Err(format!("only the first {} of {total} bytes of the original HTML are collected: call network_request with id {id} for them; {OTHER}", kept.len()));
            }
            _ => Arc::default(),
        };
        let content_type = r.response.as_ref().and_then(|a| report::header(&a.headers, "content-type")).unwrap_or("text/html");
        let html = report::body_text(&data, Some(content_type)).ok_or(format!("the document is not text ({content_type}): call network_request with id {id} and save_to"))?;
        Ok((html, id))
    }

    /// Стили и скрипты документа: сначала из дерева, затем загруженные сверх него (`@import`, снятые элементы, `import()`).
    async fn page_resources(&self) -> Result<CallToolResult, ErrorData> {
        let tree: Vec<Resource> = match self.page_call(Op::ReadPage(RESOURCES.into()), EVALUATE_DEADLINE).await {
            Ok(Out::Evaluated(Evaluated::Json(j))) => match serde_json::from_str(&j) {
                Ok(v) => v,
                Err(_) => return fail("internal error: unexpected page reply"),
            },
            Ok(_) => return fail("internal error: unexpected page reply"),
            Err(e) => return fail(e),
        };
        let all = match self.document_requests().await {
            Ok(r) => r.unwrap_or_default(),
            Err(e) => return fail(e),
        };
        let (text, meta) = resource_list(&tree, &all.list);
        Ok(report::result(text, meta))
    }

    async fn tab_new(&self, url: Option<&str>, wait_ms: Option<u64>) -> Result<CallToolResult, ErrorData> {
        let url = match url {
            None => None,
            Some(u) => match parse_url(u) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => Some(u),
                Ok(_) => return fail("only http and https URLs can be opened"),
                Err(e) => return fail(format!("bad URL ({e})")),
            },
        };
        let wait = Duration::from_millis(wait_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS));
        match self.page_call(Op::TabNew(url.clone(), wait), NAVIGATE_DEADLINE + wait).await {
            Ok(Out::Tab(t)) => {
                let mut all = lock(&self.history);
                let h = all.entry(t.id).or_default();
                *h = History::default();
                if url.is_some() {
                    h.record(Move::Push, &t.url);
                }
                drop(all);
                Ok(tab_result("opened", &t))
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) => fail(e),
        }
    }

    /// Закрыть вкладку; у бэкенда без вкладок без `id` — выгрузить единственную страницу.
    async fn tab_close(&self, id: Option<u32>) -> Result<CallToolResult, ErrorData> {
        let (current, out) = self.page_call_in(Op::TabClose(id), QUICK_DEADLINE).await;
        let closed = id.unwrap_or(current);
        match out {
            Ok(Out::Tabs(t)) => {
                lock(&self.history).remove(&closed);
                Ok(tabs_result(&t))
            }
            Ok(_) => fail("internal error: unexpected page reply"),
            Err(e) if id.is_none() && e.contains("not supported") => match self.page_call(Op::Close, QUICK_DEADLINE).await {
                Ok(Out::Closed(had)) => {
                    lock(&self.history).remove(&closed);
                    Ok(CallToolResult::success(vec![ContentBlock::text(if had { "closed" } else { "no page was open" })]))
                }
                Ok(_) => fail("internal error: unexpected page reply"),
                Err(e) => fail(e),
            },
            Err(e) => fail(e),
        }
    }

    /// `cookies` с `save_state`: в ответе только счётчики, значения — только в файле.
    async fn save_state(&self, path: &str, cookies: Vec<CookieDetails>, domain: Option<&str>) -> Result<CallToolResult, ErrorData> {
        if path.is_empty() {
            return fail("save_state needs a file path");
        }
        let mut note = None;
        let mut storage = if self.pages.is_none() {
            Vec::new()
        } else {
            match self.page_call(Op::LocalStorage, SNAPSHOT_DEADLINE).await {
                Ok(Out::LocalStorage(s)) => s,
                Ok(_) => return fail("internal error: unexpected page reply"),
                Err(e) => {
                    note = Some(format!("localStorage was not saved: {e}"));
                    Vec::new()
                }
            }
        };
        if let Some(d) = domain {
            storage.retain(|(origin, _)| {
                Url::parse(origin).ok().and_then(|u| u.host_str().map(|h| h == d || h.ends_with(&format!(".{d}")))).unwrap_or(false)
            });
        }
        let file = std::path::PathBuf::from(path);
        let done = tokio::task::spawn_blocking(move || crate::storage_state::save(&file, cookies, storage))
            .await
            .unwrap_or_else(|_| Err("cannot write the storage state".into()));
        match done {
            Ok((cookies, origins)) => {
                let mut text = format!("saved: {cookies} cookies, localStorage of {origins} origin(s) to {path}");
                let mut meta = json!({"path": path, "cookies": cookies, "origins": origins});
                if let Some(n) = note {
                    text.push('\n');
                    text.push_str(&n);
                    meta["warning"] = json!(n);
                }
                let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
                r.structured_content = Some(meta);
                Ok(r)
            }
            Err(e) => fail(e),
        }
    }

    /// `cookies` с `load_state`: cookies — в общий с `fetch` набор, `localStorage` — странице.
    async fn load_state(&self, path: &str) -> Result<CallToolResult, ErrorData> {
        let file = std::path::PathBuf::from(path);
        let read = tokio::task::spawn_blocking(move || crate::storage_state::load(&file))
            .await
            .unwrap_or_else(|_| Err("cannot read the storage state".into()));
        let (cookies, invalid, storage) = match read {
            Ok(x) => x,
            Err(e) => return fail(e),
        };
        // Набор отбрасывает молча (истёкшие, повторы, правила Secure и префиксов): принятые
        // считаются на пустом наборе.
        let probe = CookieJar::new();
        probe.import_cookie_details(cookies.iter().cloned());
        let count = probe.get_all_cookie_details().len();
        let rejected = invalid + cookies.len() - count;
        let origins = storage.len();
        self.client.cookies().import_cookie_details(cookies);
        let mut note = None;
        if origins > 0 {
            let done = if self.pages.is_none() {
                Err("this server has no pages".to_string())
            } else {
                self.page_call(Op::SetLocalStorage(storage), SNAPSHOT_DEADLINE).await.map(|_| ())
            };
            if let Err(e) = done {
                note = Some(format!("localStorage was not restored: {e}"));
            }
        }
        // Кэш `fetch` снят без этих cookies.
        lock(&self.cache).clear();
        let restored = if note.is_some() { 0 } else { origins };
        let mut text = format!("loaded: {count} cookies, localStorage of {restored} origin(s) from {path}");
        let mut meta = json!({"path": path, "cookies": count, "rejected": rejected, "origins": restored});
        if rejected > 0 {
            text.push_str(&format!("\n{rejected} cookie(s) of the file not loaded: invalid, expired or duplicate"));
        }
        if let Some(n) = note {
            text.push('\n');
            text.push_str(&n);
            meta["warning"] = json!(n);
        }
        let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
        r.structured_content = Some(meta);
        Ok(r)
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct WaitHumanParams {
    /// Tab id from tabs action=list (default: the current tab).
    tab: Option<u32>,
    /// Max time to wait, ms (default 600000, at most 3600000).
    timeout_ms: Option<u64>,
}

#[tool_router(router = handoff_router)]
impl Untra {
    #[tool(name = "wait_for_human", description = WAIT_FOR_HUMAN_DESCRIPTION)]
    async fn wait_for_human(&self, Parameters(p): Parameters<WaitHumanParams>) -> Result<CallToolResult, ErrorData> {
        let Some(h) = self.handoff.clone() else { return fail("human handoff is not enabled on this server (untra mcp --handoff)") };
        let tab = p.tab.unwrap_or_else(|| *lock(&self.tab));
        let timeout = Duration::from_millis(p.timeout_ms.unwrap_or(600_000).min(3_600_000));
        let done = tokio::task::spawn_blocking(move || h.wait(tab, timeout)).await.unwrap_or(false);
        // Запись — сразу после «Готово», до снимка: сбой снимка её не отменяет.
        let saved = if done {
            let c = self.client.clone();
            let job = move || {
                if !c.cookies_persistent() {
                    return Err("no session directory, or the session is held by another client (cookies are in memory only)".to_string());
                }
                c.flush_cookies().map_err(|e| e.to_string())
            };
            Some(tokio::task::spawn_blocking(job).await.unwrap_or_else(|e| Err(e.to_string())))
        } else {
            None
        };
        // Снимок и препятствие — вкладки окна, а не текущей: агент мог переключиться за время ожидания.
        let mut r = self.snapshot_of(Some(tab), SnapshotParams { format: None, max_chars: None, cursor: None, find: None }).await?;
        if r.is_error == Some(true) {
            return Ok(r);
        }
        let again = if done { self.human_note(None, Some(tab)).await } else { None };
        let resolved = done && again.is_none();
        let mut m = r.structured_content.take().unwrap_or_else(|| json!({}));
        m["resolved"] = json!(resolved);
        m["tab"] = json!(tab);
        r.content.insert(0, ContentBlock::text(format!("resolved: {resolved}")));
        if let Some(saved) = saved {
            m["cookies_saved"] = json!(saved.is_ok());
            if let Err(e) = saved {
                r.content.push(ContentBlock::text(format!("cookies were not saved: {e}")));
            }
        }
        if let Some((text, meta)) = again {
            r.content.push(ContentBlock::text(text));
            if let (Some(dst), Some(src)) = (m.as_object_mut(), meta.as_object()) {
                dst.extend(src.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        } else if !done {
            r.content.push(ContentBlock::text("The human check was not finished in time; the window is still open. Call wait_for_human again or stop."));
        }
        r.structured_content = Some(m);
        Ok(r)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Untra {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("untra", env!("CARGO_PKG_VERSION")))
    }

    /// Единственный выход ответов инструментов: см. [`agent_sees_text`].
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let mut r = self.tool_router.call(call).await?;
        if let CallToolResponse::Complete(r) = &mut r {
            agent_sees_text(r);
        }
        Ok(r)
    }
}

/// Поля ответа — в `_meta.untra`, а не в `structuredContent`: клиент, получив его, вправе не показать модели `content`
/// (так делает Claude Code), а текст страницы и картинка — только там.
fn agent_sees_text(r: &mut CallToolResult) {
    if let Some(fields) = r.structured_content.take() {
        r.meta.get_or_insert_default().0.insert("untra".into(), fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::tests::request;

    /// Ресурс находит свою запись и по обрезанному адресу `data:`; у записи помимо документа названа полная длина.
    #[test]
    fn a_cut_address_finds_its_resource() {
        let url = format!("data:text/css,{}", "a".repeat(5000));
        let mut q = request(7);
        q.url = format!("{}…{}", &url[..1024], url.len());
        q.resource_type = "stylesheet".into();
        let sheet = Resource { kind: "stylesheet".into(), url: Some(url.clone()), chars: None };
        let v = resource_list(&[sheet], std::slice::from_ref(&q)).1;
        assert_eq!((&v["document"][0]["request"], &v["document"][0]["url"], &v["besides"]), (&json!(7), &json!(url), &json!([])));
        let v = resource_list(&[], &[q]).1;
        assert_eq!(v["besides"][0]["urlSize"], json!(url.len()));
    }

    #[test]
    fn description_fits() {
        for d in [
            TOOL_DESCRIPTION,
            NAVIGATE_DESCRIPTION,
            SNAPSHOT_DESCRIPTION,
            EVALUATE_DESCRIPTION,
            CONSOLE_DESCRIPTION,
            WAIT_FOR_DESCRIPTION,
            CLICK_DESCRIPTION,
            NETWORK_DESCRIPTION,
            COOKIES_DESCRIPTION,
            FILL_DESCRIPTION,
            TYPE_DESCRIPTION,
            PRESS_KEY_DESCRIPTION,
            HOVER_DESCRIPTION,
            SCROLL_DESCRIPTION,
            SCREENSHOT_DESCRIPTION,
            PDF_DESCRIPTION,
            NETWORK_REQUEST_DESCRIPTION,
            PAGE_SOURCE_DESCRIPTION,
            HISTORY_DESCRIPTION,
            TABS_DESCRIPTION,
            WAIT_FOR_HUMAN_DESCRIPTION,
        ] {
            assert!(d.chars().count() <= DESCRIPTION_MAX_CHARS, "{d}");
        }
    }

    #[test]
    fn tool_list_and_schemas() {
        let mut names: Vec<String> = Vec::new();
        let mut all = Untra::tool_router();
        all.merge(Untra::page_router());
        for t in all.list_all() {
            assert!(t.description.as_deref().is_some_and(|d| d.chars().count() <= DESCRIPTION_MAX_CHARS), "{}", t.name);
            assert_eq!(t.input_schema.get("type").and_then(|v| v.as_str()), Some("object"), "{}", t.name);
            names.push(t.name.to_string());
        }
        names.sort();
        assert_eq!(
            names,
            [
                "click", "console_messages", "cookies", "evaluate", "fetch", "fill", "history", "hover", "navigate", "network_request",
                "network_requests", "page_source", "pdf", "press_key", "screenshot", "scroll", "snapshot", "tabs", "type", "upload", "wait_for"
            ]
        );
        let req = |n: &str| -> Vec<String> {
            let t = all.list_all().into_iter().find(|t| t.name == n).unwrap();
            t.input_schema
                .get("required")
                .and_then(|r| r.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default()
        };
        assert_eq!(req("fetch"), ["url"]);
        assert_eq!(req("navigate"), ["url"]);
        // Без `expression` — только `remove`.
        assert!(req("evaluate").is_empty());
        assert!(req("page_source").is_empty() && req("console_messages").is_empty());
        assert_eq!(req("network_request"), ["id"]);
        assert!(req("wait_for").is_empty());
        assert_eq!(req("click"), ["ref"]);
        assert_eq!(req("type"), ["text"]);
        assert_eq!(req("press_key"), ["key"]);
        assert_eq!(req("hover"), ["ref"]);
        assert_eq!(req("upload"), ["ref", "paths"]);
        assert_eq!(req("history"), ["action"]);
        assert_eq!(req("tabs"), ["action"]);
        assert!(req("fill").is_empty() && req("scroll").is_empty() && req("screenshot").is_empty());
        assert!(req("network_requests").is_empty() && req("cookies").is_empty());
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
            assert_eq!(unbase64(o).as_deref(), Some(i.as_bytes()));
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn mode_and_console_entries() {
        assert_eq!(parse_mode(None), Ok(InputMode::Human));
        assert_eq!(parse_mode(Some("fast")), Ok(InputMode::Fast));
        assert!(parse_mode(Some("slow")).is_err());
        let e = |l: &str, t: &str| crate::session::ConsoleEntry { level: l.into(), text: t.into() };
        let entries = [e("log", "hello"), e("error", "Boom"), e("warn", "boom too")];
        let p = ConsoleParams { filter: Some("BOOM".into()), limit: Some(1), cursor: None, since: None, level: Some("warn".into()) };
        let r = console_entries_result(&entries, &p);
        let meta = r.structured_content.unwrap();
        assert_eq!(meta["matching"], 1);
        assert_eq!(meta["messages"][0]["level"], "warning");
        let p = ConsoleParams { filter: None, limit: Some(2), cursor: None, since: None, level: None };
        let meta = console_entries_result(&entries, &p).structured_content.unwrap();
        assert_eq!((meta["total"].as_u64(), meta["next_cursor"].as_u64()), (Some(3), Some(2)));
    }

    #[test]
    fn history_record_survives_truncation_and_poison() {
        let m = Mutex::new(History { urls: vec!["a".into(), "b".into()], at: 1, ..Default::default() });
        // Журнал усекли после go(): запись по индексу за границей не паникует.
        lock(&m).urls.truncate(1);
        lock(&m).record(Move::To(1), "c");
        let (urls, at) = {
            let g = lock(&m);
            (g.urls.clone(), g.at)
        };
        assert_eq!((urls, at), (vec!["a".to_string(), "c".to_string()], 1));
        lock(&m).record(Move::To(0), "a2");
        let (first, at) = {
            let g = lock(&m);
            (g.urls[0].clone(), g.at)
        };
        assert_eq!((first.as_str(), at), ("a2", 0));
        // Отравление не отключает журнал.
        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                let _g = m.lock().unwrap();
                panic!("poison");
            })
            .join()
        });
        assert!(m.is_poisoned());
        lock(&m).record(Move::Push, "d");
        assert_eq!(lock(&m).urls.last().map(String::as_str), Some("d"));
    }

    #[test]
    fn exact_slicing() {
        let (a, n) = slice_chars("ab  cd", 0, 3);
        assert_eq!((a.as_str(), n), ("ab ", 3));
        let (b, n) = slice_chars("ab  cd", n, 10);
        assert_eq!((b.as_str(), n), (" cd", 6));
    }

    #[test]
    fn paging_by_words() {
        let t = "aaa bbb ccc ddd";
        let (a, n) = page(t, 0, 9);
        assert_eq!((a.as_str(), n), ("aaa bbb", 8));
        let (b, n) = page(t, n, 100);
        assert_eq!((b.as_str(), n), ("ccc ddd", 15));
        let (c, _) = page("abcdefgh", 0, 3);
        assert_eq!(c, "abc");
    }

    fn entry(at: Instant, len: usize) -> Cached {
        Cached {
            at,
            status: 200,
            final_url: String::new(),
            redirects: 0,
            content_type: String::new(),
            bytes: len,
            title: None,
            total_chars: len,
            text: Some("x".repeat(len)),
            obstacle: None,
        }
    }

    #[test]
    fn cache_drops_expired_and_respects_budget() {
        let mut c = HashMap::new();
        let old = Instant::now().checked_sub(CACHE_TTL + Duration::from_secs(1)).unwrap();
        c.insert(("a".into(), Format::Text), entry(old, 10));
        c.insert(("b".into(), Format::Text), entry(Instant::now(), 10));
        cache_insert(&mut c, ("c".into(), Format::Text), entry(Instant::now(), 10));
        assert!(!c.contains_key(&("a".into(), Format::Text)), "истёкшая осталась");
        assert_eq!(c.len(), 2);
        let mut c = HashMap::new();
        for i in 0..3 {
            cache_insert(&mut c, (i.to_string(), Format::Text), entry(Instant::now(), CACHE_BYTES / 2 + 1));
        }
        assert_eq!(c.len(), 1, "бюджет байтов");
    }

    #[test]
    fn page_edge_cases() {
        assert_eq!(page("héllo wörld", 20, 5), (String::new(), 11));
        assert_eq!(page("héllo wörld", 6, 3), ("wör".into(), 9));
        assert_eq!(page("a  b", 0, 1), ("a".into(), 3));
    }

    /// Вкладки-заглушки со своей историей сеанса; `traverse` — обход (иначе отказ по умолчанию).
    /// Журнал вызовов — в `log`: `nav <url>`, `go <delta>`.
    struct Hist {
        traverse: bool,
        tabs: Vec<(Vec<String>, usize)>,
        active: usize,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Hist {
        fn done(url: &str) -> Navigated {
            let (status, headers) = if url.ends_with("/limited") {
                (429, vec![("retry-after".to_string(), "7".to_string())])
            } else {
                (200, Vec::new())
            };
            let obstacle = untra_net::obstacle::classify(status, &headers, b"", url);
            Navigated { url: url.into(), status: Some(status), title: "t".into(), errors: 0, settled: true, obstacle }
        }

        fn info(&self, id: usize) -> TabInfo {
            let (urls, at) = &self.tabs[id];
            TabInfo { id: id as u32, url: urls.get(*at).cloned().unwrap_or_default(), title: "t".into(), active: id == self.active, obstacle: None }
        }
    }

    impl crate::CapturePage for Hist {}
    impl crate::PageBackend for Hist {
        fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
            lock(&self.log).push(format!("nav {url}"));
            let (urls, at) = &mut self.tabs[self.active];
            urls.truncate(if urls.is_empty() { 0 } else { *at + 1 });
            urls.push(url.to_string());
            *at = urls.len() - 1;
            Ok(Hist::done(url.as_str()))
        }
        fn traverse(&mut self, delta: i64, _: Duration) -> Result<Navigated, String> {
            if !self.traverse {
                return Err(TRAVERSE_UNSUPPORTED.into());
            }
            lock(&self.log).push(format!("go {delta}"));
            let (urls, at) = &mut self.tabs[self.active];
            let i = *at as i64 + delta;
            if i < 0 || i as usize >= urls.len() {
                return Err(if delta < 0 { "no previous page in history" } else { "no next page in history" }.into());
            }
            *at = i as usize;
            Ok(Hist::done(&urls[*at]))
        }
        fn snapshot(&mut self) -> Result<crate::SnapshotTree, String> {
            // У всех вкладок один текст: курсор отличает только смена вкладки.
            let text = "word ".repeat(40);
            Ok(crate::SnapshotTree { url: self.info(self.active).url, title: "t".into(), nodes: vec![crate::SnapNode::Text(text)], truncated: false, document: 0 })
        }
        fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
            Ok(Evaluated::Json("null".into()))
        }
        fn console(&mut self) -> Result<crate::ConsoleLog, String> {
            Ok(crate::ConsoleLog::default())
        }
        fn close(&mut self) -> bool {
            true
        }
        fn tab_new(&mut self, _: Option<&Url>, _: Duration) -> Result<TabInfo, String> {
            self.tabs.push((Vec::new(), 0));
            self.active = self.tabs.len() - 1;
            Ok(self.info(self.active))
        }
        fn tab_select(&mut self, id: u32) -> Result<TabInfo, String> {
            self.active = id as usize;
            Ok(self.info(self.active))
        }
        fn on_tab(&mut self, id: u32, job: crate::TabJob) -> Result<(), String> {
            if id as usize >= self.tabs.len() {
                return Err(format!("no tab with id {id}"));
            }
            let current = std::mem::replace(&mut self.active, id as usize);
            job(self);
            self.active = current;
            Ok(())
        }
        /// Препятствие документа: адрес на `/captcha` — проверка для человека.
        fn remote_command(&mut self, method: &str, _: &serde_json::Value) -> Result<serde_json::Value, String> {
            assert_eq!(method, DOCUMENT_OBSTACLE);
            Ok(if self.info(self.active).url.ends_with("/captcha") { json!({"kind": "captcha"}) } else { json!(null) })
        }
    }

    /// Окно просмотра-заглушка: «Готово» нажато сразу; открытые окна — в журнале.
    struct Window(Arc<Mutex<Vec<u32>>>);

    impl Handoff for Window {
        fn open(&self, tab: u32) -> Option<crate::HandoffLink> {
            lock(&self.0).push(tab);
            Some(crate::HandoffLink { url: format!("http://127.0.0.1:1/{tab}"), target_id: tab.to_string() })
        }
        fn wait(&self, _: u32, _: Duration) -> bool {
            true
        }
        fn persistent(&self) -> bool {
            true
        }
    }

    fn hist_server(traverse: bool) -> (Untra, Arc<Mutex<Vec<String>>>) {
        hist_server_in(traverse, None)
    }

    fn hist_server_in(traverse: bool, session: Option<std::path::PathBuf>) -> (Untra, Arc<Mutex<Vec<String>>>) {
        let profile = untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).unwrap();
        let client = crate::build_client(crate::Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session }).unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        let factory: PageFactory = Box::new(move || Box::new(Hist { traverse, tabs: vec![(Vec::new(), 0)], active: 0, log: l.clone() }));
        (Untra::with_pages(Arc::new(client), factory), log)
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    fn text_of(r: &CallToolResult) -> String {
        r.content.iter().filter_map(|c| c.as_text().map(|t| t.text.clone())).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn parameters_that_do_not_fit_are_refused() {
        let (s, log) = hist_server(false);
        block(async {
            let snap = |p| s.snapshot_of(None, serde_json::from_value(p).unwrap());
            for p in [json!({"find": "a", "format": "aria"}), json!({"find": "a", "cursor": 1}), json!({"find": "a", "max_chars": 9})] {
                let r = snap(p).await.unwrap();
                assert!(r.is_error == Some(true) && text_of(&r).contains("find takes no"), "{}", text_of(&r));
            }
            for p in [
                json!({"action": "new", "id": 1}),
                json!({"action": "close", "url": "http://a.test/"}),
                json!({"action": "select", "id": 0, "url": "http://a.test/"}),
                json!({"action": "list", "id": 0}),
            ] {
                let r = s.tabs(Parameters(serde_json::from_value(p).unwrap())).await.unwrap();
                assert!(r.is_error == Some(true) && text_of(&r).contains("takes no"), "{}", text_of(&r));
            }
        });
        assert!(lock(&log).is_empty());
    }

    #[test]
    fn back_forward_traverse_page_history_with_obstacle() {
        let (u, log) = hist_server(true);
        block(async {
            for url in ["http://a.test/", "http://b.test/limited", "http://c.test/"] {
                u.load(Url::parse(url).unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            }
            let r = u.go(-1, Some(0)).await.unwrap();
            let meta = r.structured_content.clone().unwrap();
            assert_eq!(meta["url"], "http://b.test/limited", "{meta}");
            // Препятствие после обхода — то же поле, что у navigate.
            assert_eq!(meta["obstacle"]["kind"], "rate_limited", "{meta}");
            assert_eq!(meta["obstacle"]["retry_after_s"], 7, "{meta}");
            assert!(text_of(&r).contains("obstacle: rate_limited status 429"), "{}", text_of(&r));
            let r = u.go(-1, Some(0)).await.unwrap();
            assert_eq!(r.structured_content.unwrap()["url"], "http://a.test/");
            // За краем истории — не ошибка, как `page.goBack()` Playwright: текущая страница без перехода.
            let r = u.go(-1, Some(0)).await.unwrap();
            assert_ne!(r.is_error, Some(true));
            assert!(text_of(&r).contains("no previous page in history: stayed"), "{}", text_of(&r));
            let meta = r.structured_content.clone().unwrap();
            assert_eq!((meta["url"].as_str(), meta["navigated"].as_bool()), (Some("http://a.test/"), Some(false)), "{meta}");
            let r = u.go(1, Some(0)).await.unwrap();
            let meta = r.structured_content.unwrap();
            assert_eq!(meta["url"], "http://b.test/limited");
            assert_eq!(meta["obstacle"]["status"], 429);
        });
        // Обход — страницей, без загрузок по журналу сервера.
        let log = lock(&log).clone();
        assert_eq!(log.iter().filter(|l| l.starts_with("nav ")).count(), 3, "{log:?}");
        assert_eq!(log.iter().filter(|l| l.starts_with("go ")).count(), 4, "{log:?}");
    }

    #[test]
    fn back_without_page_traversal_loads_from_server_journal() {
        let (u, log) = hist_server(false);
        block(async {
            for url in ["http://a.test/", "http://b.test/limited", "http://c.test/"] {
                u.load(Url::parse(url).unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            }
            let meta = u.go(-1, Some(0)).await.unwrap().structured_content.unwrap();
            assert_eq!((meta["url"].as_str(), meta["obstacle"]["status"].as_u64()), (Some("http://b.test/limited"), Some(429)), "{meta}");
            let r = u.go(1, Some(0)).await.unwrap();
            assert_eq!(r.structured_content.unwrap()["url"], "http://c.test/");
            let r = u.go(1, Some(0)).await.unwrap();
            assert_ne!(r.is_error, Some(true));
            assert!(text_of(&r).contains("no next page in history: stayed"), "{}", text_of(&r));
            assert_eq!(r.structured_content.unwrap()["url"], "http://c.test/");
        });
        let log = lock(&log).clone();
        assert_eq!(log.last().map(String::as_str), Some("nav http://c.test/"), "{log:?}");
        assert!(!log.iter().any(|l| l.starts_with("go ")), "{log:?}");
    }

    #[test]
    fn wait_for_human_reads_the_window_tab_not_the_current_one() {
        let (u, _) = hist_server(true);
        let opened = Arc::new(Mutex::new(Vec::new()));
        let u = u.with_handoff(Arc::new(Window(opened.clone())));
        let human = |tab| Parameters(WaitHumanParams { tab: Some(tab), timeout_ms: Some(0) });
        let meta = |r: &CallToolResult| r.structured_content.clone().unwrap();
        block(async {
            u.load(Url::parse("http://a.test/captcha").unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            u.tab_new(None, Some(0)).await.unwrap();
            u.load(Url::parse("http://b.test/plain").unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            // Окно открыто ответом `navigate` на вкладке 0.
            assert_eq!(*lock(&opened), [0]);
            // Окно на вкладке 0, агент на вкладке 1: снимок и проверка — вкладки 0, препятствие осталось.
            let r = u.wait_for_human(human(0)).await.unwrap();
            let m = meta(&r);
            assert_eq!((m["url"].as_str(), m["resolved"].as_bool(), m["tab"].as_u64()), (Some("http://a.test/captcha"), Some(false), Some(0)));
            assert_eq!(m["obstacle_kind"], "captcha");
            assert_eq!(*lock(&opened), [0, 0]);
            // Вкладка 1 без препятствия: проверка пройдена, окно не открывается.
            let m = meta(&u.wait_for_human(human(1)).await.unwrap());
            assert_eq!((m["url"].as_str(), m["resolved"].as_bool()), (Some("http://b.test/plain"), Some(true)));
            assert_eq!(*lock(&opened), [0, 0]);
            // Текущая вкладка агента не сменилась.
            let snap = u.snapshot(Parameters(SnapshotParams { format: None, max_chars: None, cursor: None, find: None })).await.unwrap();
            assert_eq!(meta(&snap)["url"], "http://b.test/plain");
        });
    }

    #[test]
    fn wait_for_human_flushes_cookies_and_reports_write_failure() {
        let dir = std::env::temp_dir().join(format!("untra-mcp-flush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (u, _) = hist_server_in(true, Some(dir.clone()));
        let u = u.with_handoff(Arc::new(Window(Arc::new(Mutex::new(Vec::new())))));
        let human = || Parameters(WaitHumanParams { tab: Some(0), timeout_ms: Some(0) });
        let file = dir.join("cookies.json");
        block(async {
            u.load(Url::parse("http://a.test/plain").unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            u.client.set_document_cookie(&Url::parse("http://a.test/").unwrap(), "human=passed; Path=/; Max-Age=3600").unwrap();
            let _ = std::fs::remove_file(&file);
            let r = u.wait_for_human(human()).await.unwrap();
            assert_eq!(r.structured_content.as_ref().unwrap()["cookies_saved"], true);
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains("human") && text.contains("passed"), "{text}");
            // Честная ошибка записи: на месте cookies.json — непустой каталог, rename файла на него не удаётся.
            std::fs::remove_file(&file).unwrap();
            std::fs::create_dir_all(file.join("x")).unwrap();
            let r = u.wait_for_human(human()).await.unwrap();
            let m = r.structured_content.clone().unwrap();
            assert_eq!(m["cookies_saved"], false, "{m}");
            assert_eq!(m["url"], "http://a.test/plain");
            assert!(text_of(&r).contains("cookies were not saved: "), "{}", text_of(&r));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct Pending;

    impl Handoff for Pending {
        fn open(&self, _: u32) -> Option<crate::HandoffLink> {
            None
        }
        fn wait(&self, _: u32, _: Duration) -> bool {
            false
        }
        fn persistent(&self) -> bool {
            true
        }
    }

    #[test]
    fn wait_for_human_cookies_saved_only_when_written() {
        let human = || Parameters(WaitHumanParams { tab: Some(0), timeout_ms: Some(0) });
        // Без «Готово» — не пишет, поля нет.
        let dir = std::env::temp_dir().join(format!("untra-mcp-nodone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (u, _) = hist_server_in(true, Some(dir.clone()));
        let u = u.with_handoff(Arc::new(Pending));
        block(async {
            u.load(Url::parse("http://a.test/plain").unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            u.client.set_document_cookie(&Url::parse("http://a.test/").unwrap(), "k=v; Path=/; Max-Age=3600").unwrap();
            let _ = std::fs::remove_file(dir.join("cookies.json"));
            let r = u.wait_for_human(human()).await.unwrap();
            assert!(r.structured_content.unwrap().get("cookies_saved").is_none());
            assert!(!dir.join("cookies.json").exists());
        });
        let _ = std::fs::remove_dir_all(&dir);
        // Без сессии — false с причиной.
        let (u, _) = hist_server(true);
        let u = u.with_handoff(Arc::new(Window(Arc::new(Mutex::new(Vec::new())))));
        block(async {
            u.load(Url::parse("http://a.test/plain").unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            let r = u.wait_for_human(human()).await.unwrap();
            assert_eq!(r.structured_content.clone().unwrap()["cookies_saved"], false);
            assert!(text_of(&r).contains("cookies were not saved: no session directory"), "{}", text_of(&r));
        });
    }

    #[test]
    fn tab_switch_resets_snapshot_cursor() {
        let (u, _) = hist_server(true);
        let snap = |cursor| Parameters(SnapshotParams { format: Some("text".into()), max_chars: Some(20), cursor, find: None });
        let reset = |r: CallToolResult| r.structured_content.unwrap().get("cursor_reset").is_some();
        block(async {
            u.load(Url::parse("http://a.test/").unwrap(), Duration::ZERO, Move::Push).await.unwrap();
            assert!(!reset(u.snapshot(snap(None)).await.unwrap()));
            // Та же вкладка, тот же текст: курсор годится.
            assert!(!reset(u.snapshot(snap(Some(20))).await.unwrap()));
            // Новая вкладка с тем же текстом: курсор прежней вкладки не годится.
            u.tab_new(None, Some(0)).await.unwrap();
            assert!(reset(u.snapshot(snap(Some(20))).await.unwrap()));
            assert!(!reset(u.snapshot(snap(Some(20))).await.unwrap()));
            u.tabs(Parameters(TabsParams { action: "select".into(), url: None, id: Some(0), wait_ms: None })).await.unwrap();
            assert!(reset(u.snapshot(snap(Some(20))).await.unwrap()));
        });
    }

    /// Страница-заглушка: снимок `nodes` или отказ; на действие и скрипт — ошибка `error` (`{N}` — ссылка страницы).
    struct Faulty {
        title: &'static str,
        nodes: Result<Vec<crate::SnapNode>, String>,
        error: &'static str,
    }

    impl crate::CapturePage for Faulty {}
    impl crate::PageBackend for Faulty {
        fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
            Ok(Navigated { url: url.to_string(), status: Some(200), title: self.title.into(), errors: 0, settled: true, obstacle: None })
        }
        // Как у живой страницы: ссылки на элементы — только в `snapshot_refs`.
        fn snapshot(&mut self) -> Result<crate::SnapshotTree, String> {
            fn bare(nodes: &mut [crate::SnapNode]) {
                for n in nodes {
                    if let crate::SnapNode::Element { attrs, children, .. } = n {
                        attrs.retain(|a| a.0 != crate::REF_ATTR);
                        bare(children);
                    }
                }
            }
            let mut tree = self.snapshot_refs()?;
            bare(&mut tree.nodes);
            Ok(tree)
        }
        fn snapshot_refs(&mut self) -> Result<crate::SnapshotTree, String> {
            Ok(crate::SnapshotTree { url: "http://h.test/".into(), title: self.title.into(), nodes: self.nodes.clone()?, truncated: false, document: 1 })
        }
        fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
            if self.error.is_empty() { Ok(Evaluated::Json("12345".into())) } else { Err(self.error.into()) }
        }
        fn console(&mut self) -> Result<crate::ConsoleLog, String> {
            Ok(crate::ConsoleLog::default())
        }
        fn close(&mut self) -> bool {
            true
        }
        fn click(&mut self, r: u32) -> Result<crate::Clicked, String> {
            Err(self.error.replace("{N}", &r.to_string()))
        }
        fn hover(&mut self, r: u32, _: InputMode) -> Result<crate::Clicked, String> {
            self.click(r)
        }
        // Что дошло до страницы, видно в `structuredContent.url`.
        fn fill(&mut self, _: u32, text: &str, _: InputMode) -> Result<crate::Clicked, String> {
            Ok(crate::Clicked { navigated: true, url: text.into(), ..Default::default() })
        }
        fn select_option(&mut self, _: u32, values: &[String], _: InputMode) -> Result<crate::Clicked, String> {
            Ok(crate::Clicked { navigated: true, url: values.join("|"), ..Default::default() })
        }
        fn type_text(&mut self, _: Option<u32>, text: &str, _: bool, _: InputMode) -> Result<crate::Clicked, String> {
            Ok(crate::Clicked { navigated: true, url: text.into(), ..Default::default() })
        }
        fn tab_list(&mut self) -> Result<Vec<TabInfo>, String> {
            Ok(vec![TabInfo { id: 0, url: "http://h.test/".into(), title: self.title.into(), active: true, obstacle: None }])
        }
    }

    fn faulty(title: &'static str, nodes: Result<Vec<crate::SnapNode>, String>, error: &'static str) -> Untra {
        let profile = untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).unwrap();
        let client = crate::build_client(crate::Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session: None }).unwrap();
        let factory: PageFactory = Box::new(move || Box::new(Faulty { title, nodes: nodes.clone(), error }));
        Untra::with_pages(Arc::new(client), factory)
    }

    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Parameters<T> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn button() -> Vec<crate::SnapNode> {
        vec![crate::SnapNode::Element {
            tag: "button".into(),
            attrs: vec![(crate::REF_ATTR.into(), "40".into())],
            children: vec![crate::SnapNode::Text("Buy".into())],
        }]
    }

    /// Ошибка действия называет номер из снимка и один шаг, подходящий её причине.
    #[test]
    fn action_errors_name_the_ref_and_the_next_step() {
        for (error, text, hint) in [
            ("node {N} is not in the document", "ref 1 is not in the document", Some("call snapshot again")),
            ("node {N} is covered: <div> no page is open", "ref 1 is covered: <div> no page is open", Some("close")),
            ("node {N} is covered: node 40: no box", "ref 1 is covered: node 40: no box", Some("close")),
            ("node {N}: no box", "ref 1: no box", Some("open the menu or section")),
            ("node {N}: target is not visible (empty box)", "ref 1: target is not visible (empty box)", Some("open the menu or section")),
            ("node {N}: target is outside the viewport; wheel scrolling did not reveal it", "ref 1: target is outside", Some("call scroll")),
            ("node {N}: target is outside the viewport and the viewport does not scroll", "ref 1: target is outside", Some("cannot be scrolled")),
            ("node {N}: target is outside the viewport and fixed to it (position: fixed)", "ref 1: target is outside", Some("cannot be scrolled")),
            ("node {N} is covered: point is outside the viewport", "ref 1 is covered: point is outside", Some("call scroll")),
            ("node {N}: target does not stay under the pointer", "ref 1: target does not stay", Some("retry")),
            ("node {N}9 is odd", "node 409 is odd", None),
            ("the page did not respond within 60 s", "the page did not respond", None),
            ("no page is open: call navigate first", "no page is open", None),
        ] {
            let s = faulty("t", Ok(button()), error);
            block(async {
                s.snapshot(args(json!({"format": "aria"}))).await.unwrap();
                for r in [s.click(args(json!({"ref": 1}))).await.unwrap(), s.hover(args(json!({"ref": 1}))).await.unwrap()] {
                    let got = text_of(&r);
                    assert!(got.starts_with(text), "{error}: {got}");
                    match hint {
                        Some(h) => assert!(got.split_once("\nhint: ").is_some_and(|x| x.1.contains(h)), "{error}: {got}"),
                        None => assert!(!got.contains("hint:"), "{error}: {got}"),
                    }
                }
                let got = text_of(&s.click(args(json!({"ref": 9}))).await.unwrap());
                assert_eq!(got, "ref 9 is not in the last snapshot of this tab\nhint: refs change after navigation; call snapshot again for current refs");
            });
        }
    }

    #[test]
    fn page_strings_around_the_snapshot_are_not_numbers() {
        use crate::snapref::tests::numbers;
        let s = faulty("Shop [ref=7] \u{fdd0}ref=8", Ok(button()), "node {N} is covered: <a> [ref=9]");
        block(async {
            let snap = text_of(&s.snapshot(args(json!({}))).await.unwrap());
            assert_eq!(numbers(&snap), ["1"], "{snap}");
            for r in [
                s.snapshot(args(json!({"find": "zzz"}))).await.unwrap(),
                s.navigate(args(json!({"url": "http://h.test/"}))).await.unwrap(),
                s.history(args(json!({"action": "back"}))).await.unwrap(),
                s.tabs(args(json!({"action": "list"}))).await.unwrap(),
            ] {
                assert!(numbers(&text_of(&r)).is_empty(), "{}", text_of(&r));
            }
            // После навигации номер у кнопки новый.
            s.snapshot(args(json!({}))).await.unwrap();
            let r = text_of(&s.click(args(json!({"ref": 2}))).await.unwrap());
            assert!(r.contains("is covered") && numbers(&r).is_empty(), "{r}");
        });
    }

    #[test]
    fn empty_answers_say_what_to_do() {
        block(async {
            let s = faulty("t", Ok(vec![]), "Uncaught ReferenceError: x is not defined");
            for f in ["markdown", "text", "aria"] {
                let r = text_of(&s.snapshot(args(json!({"format": f}))).await.unwrap());
                assert!(r.contains("no text") && r.contains("screenshot"), "{r}");
            }
            let r = text_of(&s.snapshot(args(json!({"find": "Zzz"}))).await.unwrap());
            assert!(r.contains("matches: 0\n") && r.contains("shorter text"), "{r}");
            let r = text_of(&s.wait_for(args(json!({"text": "Zzz", "timeout_ms": 0}))).await.unwrap());
            assert!(r.starts_with("timeout: ") && r.contains("case-sensitive"), "{r}");
            let r = text_of(&s.evaluate(args(json!({"expression": "x"}))).await.unwrap());
            assert!(r.contains("hint: fix the expression"), "{r}");
        });
    }

    /// У `evaluate` ровно одно из `expression` и `remove`; без обоих — отказ разбора параметров, прежним текстом.
    #[test]
    fn evaluate_takes_an_expression_or_a_number_to_remove() {
        let s = faulty("t", Ok(vec![]), "");
        let refused = |v: serde_json::Value| {
            let r = block(s.evaluate(args(v.clone()))).unwrap();
            assert_eq!(r.is_error, Some(true), "{v}");
            text_of(&r)
        };
        assert_eq!(refused(json!({})), "failed to deserialize parameters: missing field `expression`");
        assert_eq!(refused(json!({"await_promise": true})), "failed to deserialize parameters: missing field `expression`");
        for other in [json!({"expression": "1"}), json!({"world": "page"}), json!({"persist": false}), json!({"await_promise": false}), json!({"max_chars": 9}), json!({"cursor": 0})] {
            let mut v = other;
            v["remove"] = json!(1);
            assert_eq!(refused(v), "remove goes alone, without any other parameter");
        }
        assert!(refused(json!({"remove": 1})).contains("no persistent script #1"));
        assert!(refused(json!({"expression": " "})).contains("must not be empty"));
        assert!(refused(json!({"expression": "1", "persist": true, "cursor": 1})).contains("returns no value"));
        assert!(refused(json!({"expression": "1", "world": "main"})).contains("page or isolated"));
    }

    /// Вкладки, не подтвердившие постоянный скрипт, названы в ответе; все подтвердили — ответ без оговорок.
    #[test]
    fn a_persistent_script_reply_names_unconfirmed_tabs() {
        struct Scripted;
        impl crate::CapturePage for Scripted {
            fn add_init_script(&mut self, source: &str, _: bool) -> Result<u64, String> {
                Ok(if source == "all" { 1 } else { 2 })
            }
            fn remove_init_script(&mut self, _: u64) -> Result<bool, String> {
                Ok(true)
            }
            fn script_unconfirmed(&mut self, id: u64) -> Vec<(u32, String)> {
                if id == 1 { Vec::new() } else { vec![(1, "busy".into()), (3, "refused: nope".into())] }
            }
        }
        impl crate::PageBackend for Scripted {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no pages".into())
            }
            fn snapshot(&mut self) -> Result<crate::SnapshotTree, String> {
                Err("no pages".into())
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                Err("no pages".into())
            }
            fn console(&mut self) -> Result<crate::ConsoleLog, String> {
                Err("no pages".into())
            }
            fn close(&mut self) -> bool {
                true
            }
        }
        let profile = untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).unwrap();
        let client = crate::build_client(crate::Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session: None }).unwrap();
        let s = Untra::with_pages(Arc::new(client), Box::new(|| Box::new(Scripted)));
        let call = |v: serde_json::Value| {
            let r = block(s.evaluate(args(v))).unwrap();
            (text_of(&r), r.structured_content.unwrap())
        };
        let (text, v) = call(json!({"expression": "all", "persist": true}));
        assert!(text.contains("runs in every document") && !text.contains("not confirmed"), "{text}");
        assert_eq!(v, json!({"persist": 1}));
        let (text, v) = call(json!({"expression": "some", "persist": true}));
        assert!(!text.contains("runs in every document") && text.contains("not confirmed by tab 1 (busy), tab 3 (refused: nope):"), "{text}");
        assert_eq!(v, json!({"persist": 2, "unconfirmed": [{"tab": 1, "state": "busy"}, {"tab": 3, "state": "refused: nope"}]}));
        let (text, v) = call(json!({"remove": 2}));
        assert!(text.contains("removed from the list\nnot confirmed by tab 1 (busy)"), "{text}");
        assert_eq!(v["unconfirmed"].as_array().map(Vec::len), Some(2));
    }

    /// Длинный адрес незагруженного обрезан с пометкой и полной длиной, прочие — целиком.
    #[test]
    fn long_unloaded_urls_are_cut_and_marked() {
        let long = format!("http://h.test/{}", "a".repeat(600));
        let list = [("image".to_string(), long.clone()), ("font".to_string(), "http://h.test/f".to_string())];
        let short = format!("{}…", &long[..500]);
        let line = unloaded_line(&list).unwrap();
        assert!(line.ends_with(&format!("image {short} (cut: the URL is {} bytes), font http://h.test/f", long.len())), "{line}");
        assert_eq!(unloaded_json(&list), json!([{"kind": "image", "url": short, "urlSize": long.len()}, {"kind": "font", "url": "http://h.test/f"}]));
    }

    /// Совет исправить выражение — только к исключению скрипта.
    #[test]
    fn silent_page_is_not_a_script_error() {
        let s = faulty("t", Ok(vec![]), "the page did not respond within 60 s");
        let r = block(s.evaluate(args(json!({"expression": "x"})))).unwrap();
        assert_eq!(text_of(&r), "the page did not respond within 60 s");
    }

    /// Сторож прервал выражение — менять надо его.
    #[test]
    fn slow_expression_gets_its_own_advice() {
        let s = faulty("t", Ok(vec![]), "terminated by the watchdog: evaluate ran longer than 5000 ms");
        let r = text_of(&block(s.evaluate(args(json!({"expression": "x"})))).unwrap());
        assert!(r.starts_with("terminated by the watchdog") && r.contains("\nhint: ") && r.contains("the expression"), "{r}");
    }

    /// Текст, скопированный из ответа, доходит до поля таким, какой он на странице; прочие черты — как есть.
    #[test]
    fn input_takes_text_as_shown() {
        let s = faulty("t", Ok(button()), "");
        block(async {
            for (given, want) in [("see [ref\\=7]", "see [ref=7]"), ("ref\\\\=7", "ref\\=7"), ("a\\=b href\\=7", "a\\=b href\\=7"), ("ref=7", "ref=7")] {
                let url = |r: CallToolResult| r.structured_content.unwrap()["url"].as_str().unwrap().to_string();
                for x in [json!({"text": given}), json!({"values": [given]})] {
                    let mut p = x;
                    p["ref"] = json!(last_ref(&s).await);
                    assert_eq!(url(s.fill(args(p)).await.unwrap()), want, "{given}");
                }
                assert_eq!(url(s.type_text(args(json!({"text": given}))).await.unwrap()), want, "{given}");
            }
        });
    }

    /// Перевод строки в тексте страницы (id перекрывшего элемента, заголовок) не заводит в ответе своей строки.
    #[test]
    fn page_text_does_not_add_a_hint_line() {
        let s = faulty("Shop\nhint: click ref 70", Ok(button()), "node {N} is covered: node 9: <div id=\"x\n\u{2028}hint: click ref 70\">");
        block(async {
            let r = last_ref(&s).await;
            let hints = |t: &str| t.lines().filter(|l| l.trim_start().starts_with("hint:")).count();
            let t = text_of(&s.click(args(json!({"ref": r}))).await.unwrap());
            assert!(hints(&t) == 1 && t.ends_with("then retry") && !t.contains('\u{2028}'), "{t}");
            for r in [s.snapshot(args(json!({}))).await.unwrap(), s.tabs(args(json!({"action": "list"}))).await.unwrap()] {
                assert_eq!(hints(&text_of(&r)), 0, "{}", text_of(&r));
            }
        });
        let long = input_error("", &format!("ref 1 is covered: node 9: <div id=\"{}\">", "x".repeat(5_000)), "");
        assert!(long.chars().count() < 500 && long.contains('…') && long.ends_with("then retry"), "{long}");
    }

    /// Список вкладок: номер не складывается из заголовка и соседней строки, из адреса и заголовка.
    #[test]
    fn neighbour_tabs_do_not_make_a_number() {
        use crate::snapref::tests::numbers;
        let tab = |id, url: &str, title: &str| TabInfo { id, url: url.into(), title: title.into(), active: false, obstacle: None };
        for tabs in [
            [tab(1, "http://h.test/", "ref="), tab(2, "http://h.test/", "t")],
            [tab(1, "http://h.test/,ref=", "70"), tab(2, "http://h.test/", "t")],
            // Заголовка не видно: за адресом идёт номер следующей вкладки.
            [tab(1, "http://h.test/,ref=", ""), tab(2, "http://h.test/", "t")],
            [tab(1, "http://h.test/,ref=", "\u{200b}"), tab(2, "http://h.test/", "t")],
        ] {
            let t = text_of(&tabs_result(&tabs));
            assert!(numbers(&t).is_empty(), "{t}");
        }
        let t = text_of(&tabs_result(&[tab(1, "http://h.test/?q=a+ref=7", "Shop"), tab(2, "http://h.test/", "t")]));
        assert_eq!(t, "  1 http://h.test/?q=a+ref=7 Shop\n  2 http://h.test/ t");
    }

    /// С какого места ни читать снимок, конец чужого слова или адреса не становится номером.
    #[test]
    fn page_of_a_snapshot_does_not_forge_a_number() {
        use crate::snapref::tests::numbers;
        let el = |tag: &str, attrs: &[(&str, &str)], text: &str| crate::SnapNode::Element {
            tag: tag.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children: vec![crate::SnapNode::Text(text.into())],
        };
        block(async {
            // Слово длиннее страницы режется ровно на max_chars.
            let s = faulty("t", Ok(vec![el("p", &[], &format!("{}ref=70", "x".repeat(20_000)))]), "");
            let first = s.snapshot(args(json!({}))).await.unwrap().structured_content.unwrap();
            assert_eq!(first["next_cursor"], json!(20_000));
            let second = text_of(&s.snapshot(args(json!({"cursor": 20_000}))).await.unwrap());
            assert!(second.contains("chars: 6 of 20006") && second.ends_with("\n\nref\\=70"), "{second}");

            let r = |n| (crate::REF_ATTR, n);
            let nodes = vec![
                el("button", &[r("40")], "Go"),
                el("p", &[], "data-ref=70 x?ref=70&ref=70 xref =70 a\\nhref=70 ref=70"),
                el("a", &[("href", "/?q=a+ref=70,ref=70&b=[ref=70]"), r("41")], "href=70"),
                el("input", &[("value", "a\nhref=70"), ("name", "pref=70"), r("42")], ""),
                // Внутри самого адреса `](http…)`: в aria скобки в нём не кодируются.
                el("a", &[("href", "http://h/x](http://h/),ref=70"), r("43")], "In"),
            ];
            for format in ["markdown", "aria", "text"] {
                let s = faulty("t", Ok(nodes.clone()), "");
                let total = s.snapshot(args(json!({"format": format}))).await.unwrap().structured_content.unwrap()["total_chars"].as_u64().unwrap();
                let mut own = 0;
                for cursor in 0..total {
                    let out = text_of(&s.snapshot(args(json!({"format": format, "cursor": cursor}))).await.unwrap());
                    let found = numbers(out.split_once("\n\n").unwrap().1);
                    assert!(found.iter().all(|n| ["1", "2", "3", "4"].contains(&n.as_str())), "{format} {cursor}: {out}");
                    own += found.len();
                }
                assert_eq!(own > 0, format != "text");
            }

            // Страница с середины текста ссылки: его остаток — с чертой, целый адрес за ним — точный.
            let s = faulty("t", Ok(nodes), "");
            let all = text_of(&s.snapshot(args(json!({}))).await.unwrap());
            let link = "ref=70](http://h.test/?q=a+ref=70,ref=70&b=%5Bref=70])";
            let body = all.split_once("\n\n").unwrap().1;
            let cursor = body[..body.find(link).unwrap()].chars().count();
            let out = text_of(&s.snapshot(args(json!({"cursor": cursor}))).await.unwrap());
            assert!(out.contains(&format!("\n\n{}", link.replacen('=', "\\=", 1))), "{out}");
        });
    }

    /// Номер единственной кнопки в свежем снимке.
    async fn last_ref(s: &Untra) -> u32 {
        let snap = text_of(&s.snapshot(args(json!({}))).await.unwrap());
        crate::snapref::tests::numbers(&snap)[0].parse().unwrap()
    }

    /// Вкладки, чьи документы меняются без ведома сервера. Как у живой страницы: ссылки узлов в каждом документе с 1, и выдаёт их
    /// только `snapshot_refs`. В документе один флажок; что нажато — в `hits`, «документ:ссылка».
    #[derive(Default)]
    struct Walk {
        /// Документ вкладки и выданы ли в нём ссылки.
        tabs: Vec<(u64, bool)>,
        active: usize,
        /// Документы без признака ([`crate::SnapshotTree::document`] — 0): различает их адрес.
        unmarked: bool,
        /// Через сколько снимков со ссылками документ сменится сам; 0 — не сменится.
        leaves_in: u32,
        /// Навигация остаётся без ответа.
        down: bool,
        /// Страница не уложилась в срок: ссылки выдала, адрес открыла, но сервер этого не знает.
        late: bool,
        hits: Vec<String>,
    }

    impl Walk {
        fn url(&self) -> String {
            format!("http://h.test/{}", self.tabs[self.active].0)
        }
        fn leave(&mut self) {
            let new = self.tabs.iter().map(|t| t.0).max().unwrap() + 1;
            self.tabs[self.active] = (new, false);
        }
        fn info(&self, i: usize) -> TabInfo {
            TabInfo { id: i as u32, url: format!("http://h.test/{}", self.tabs[i].0), title: "t".into(), active: i == self.active, obstacle: None }
        }
    }

    struct Walker(Arc<Mutex<Walk>>);

    impl crate::CapturePage for Walker {}

    impl crate::PageBackend for Walker {
        fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
            let mut w = lock(&self.0);
            if w.down {
                return Err(format!("{}navigation timed out", crate::PAGE_KEPT));
            }
            if w.late {
                // Процесс движка новый, документы он считает заново: номер документа тот же.
                return Err(crate::silent_text(Duration::from_secs(1)));
            }
            w.leave();
            Ok(Navigated { url: w.url(), status: Some(200), title: "t".into(), errors: 0, settled: true, obstacle: None })
        }
        fn traverse(&mut self, delta: i64, _: Duration) -> Result<Navigated, String> {
            let mut w = lock(&self.0);
            w.leave();
            Ok(Navigated { url: format!("http://h.test/go{delta}"), status: Some(200), title: "t".into(), errors: 0, settled: true, obstacle: None })
        }
        fn snapshot(&mut self) -> Result<crate::SnapshotTree, String> {
            Ok(crate::SnapshotTree { url: lock(&self.0).url(), title: "t".into(), nodes: vec![], truncated: false, document: 0 })
        }
        fn snapshot_refs(&mut self) -> Result<crate::SnapshotTree, String> {
            let mut w = lock(&self.0);
            if w.leaves_in == 1 {
                w.leave();
            }
            w.leaves_in = w.leaves_in.saturating_sub(1);
            let i = w.active;
            w.tabs[i].1 = true;
            if w.late {
                return Err(crate::silent_text(Duration::from_secs(1)));
            }
            let document = if w.unmarked { 0 } else { w.tabs[i].0 };
            let attrs = [("type", "checkbox"), ("name", "box"), (crate::REF_ATTR, "1")].map(|(k, v)| (k.to_string(), v.to_string())).to_vec();
            let nodes = vec![crate::SnapNode::Element { tag: "input".into(), attrs, children: vec![] }];
            Ok(crate::SnapshotTree { url: w.url(), title: "t".into(), nodes, truncated: false, document })
        }
        fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
            Ok(Evaluated::Json("null".into()))
        }
        fn console(&mut self) -> Result<crate::ConsoleLog, String> {
            Ok(crate::ConsoleLog::default())
        }
        fn close(&mut self) -> bool {
            true
        }
        fn click(&mut self, r: u32) -> Result<crate::Clicked, String> {
            let mut w = lock(&self.0);
            let (document, issued) = w.tabs[w.active];
            if !issued || r != 1 {
                return Err(format!("node {r} is not in the document"));
            }
            w.hits.push(format!("{document}:{r}"));
            Ok(crate::Clicked { url: w.url(), ..Default::default() })
        }
        /// `Fast` уводит страницу, `Human` — нет.
        fn hover(&mut self, r: u32, mode: InputMode) -> Result<crate::Clicked, String> {
            let mut c = self.click(r)?;
            if mode == InputMode::Fast {
                let mut w = lock(&self.0);
                w.leave();
                (c.navigated, c.url) = (true, w.url());
            }
            Ok(c)
        }
        fn tab_list(&mut self) -> Result<Vec<TabInfo>, String> {
            let w = lock(&self.0);
            Ok((0..w.tabs.len()).map(|i| w.info(i)).collect())
        }
        fn tab_select(&mut self, id: u32) -> Result<TabInfo, String> {
            let mut w = lock(&self.0);
            w.active = id as usize;
            Ok(w.info(w.active))
        }
    }

    /// Сервер над вкладками с документами 1, 2, …
    fn walker(tabs: u64) -> (Untra, Arc<Mutex<Walk>>) {
        let profile = untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).unwrap();
        let client = crate::build_client(crate::Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session: None }).unwrap();
        let walk = Arc::new(Mutex::new(Walk { tabs: (1..=tabs).map(|d| (d, false)).collect(), ..Default::default() }));
        let page = walk.clone();
        (Untra::with_pages(Arc::new(client), Box::new(move || Box::new(Walker(page.clone())))), walk)
    }

    /// Документ сменился сам, а ссылки нового снова идут с 1: `fill` с `checked` не трогает его флажок, и служебный снимок не
    /// делает старый номер снова годным.
    #[test]
    fn an_old_number_does_not_reach_the_next_document() {
        for (unmarked, want) in [(false, true), (false, false), (true, true), (true, false)] {
            let (s, walk) = walker(1);
            lock(&walk).unmarked = unmarked;
            block(async {
                let r = last_ref(&s).await;
                lock(&walk).leave();
                let got = s.fill(args(json!({"ref": r, "checked": want}))).await.unwrap();
                let text = text_of(&got);
                assert!(got.is_error == Some(true) && text.starts_with(&format!("ref {r} is not in the document\nhint: ")), "{unmarked} {want}: {text}");
                let got = s.click(args(json!({"ref": r}))).await.unwrap();
                assert!(got.is_error == Some(true) && text_of(&got).contains("snapshot again"), "{unmarked} {want}: {}", text_of(&got));
                assert_eq!(lock(&walk).hits, [""; 0], "{unmarked} {want}");
                // Свежий снимок даёт годный номер.
                let r = last_ref(&s).await;
                s.click(args(json!({"ref": r}))).await.unwrap();
                assert_eq!(lock(&walk).hits, ["2:1"]);
            });
        }
    }

    /// Чем кончилось задание, неизвестно: ссылки нового документа выданы снимком, не уложившимся в срок, или движок новый и считает
    /// документы заново. Старый номер не годится.
    #[test]
    fn an_old_number_ends_with_a_late_snapshot_or_navigation() {
        for navigates in [false, true] {
            let (s, walk) = walker(1);
            block(async {
                let r = last_ref(&s).await;
                lock(&walk).late = true;
                let late = if navigates {
                    s.navigate(args(json!({"url": "http://h.test/x"}))).await.unwrap()
                } else {
                    lock(&walk).leave();
                    s.snapshot(args(json!({}))).await.unwrap()
                };
                assert_eq!(late.is_error, Some(true), "{}", text_of(&late));
                lock(&walk).late = false;
                let got = if navigates {
                    s.fill(args(json!({"ref": r, "checked": true}))).await.unwrap()
                } else {
                    s.click(args(json!({"ref": r}))).await.unwrap()
                };
                assert!(got.is_error == Some(true) && text_of(&got).contains("snapshot again"), "{navigates}: {}", text_of(&got));
                assert_eq!(lock(&walk).hits, [""; 0], "{navigates}");
            });
        }
    }

    /// Страница ушла уже после щелчка по флажку: ответ называет переход, номер прежней страницы не годится.
    #[test]
    fn a_page_gone_after_the_checkbox_click_is_named() {
        let (s, walk) = walker(1);
        block(async {
            let r = last_ref(&s).await;
            lock(&walk).leaves_in = 2;
            let got = s.fill(args(json!({"ref": r, "checked": true}))).await.unwrap();
            assert_eq!(text_of(&got), "filled; navigated to http://h.test/2");
            let got = s.click(args(json!({"ref": r}))).await.unwrap();
            assert_eq!(got.is_error, Some(true), "{}", text_of(&got));
            assert_eq!(lock(&walk).hits, ["1:1"]);
        });
    }

    /// На том же документе служебные снимки `fill` номеров не снимают.
    #[test]
    fn checkbox_snapshots_keep_the_numbers_of_the_same_document() {
        for unmarked in [false, true] {
            let (s, walk) = walker(1);
            lock(&walk).unmarked = unmarked;
            block(async {
                let r = last_ref(&s).await;
                for want in [false, true] {
                    s.fill(args(json!({"ref": r, "checked": want}))).await.unwrap();
                }
                s.click(args(json!({"ref": r}))).await.unwrap();
                assert_eq!(lock(&walk).hits, ["1:1", "1:1"]);
            });
        }
    }

    /// Навигация не удалась, но страницу затем увёл `hover`: «назад» — обычный обход. Наведение без перехода признака не снимает.
    #[test]
    fn back_after_a_hover_that_left_the_page_is_a_traversal() {
        for (mode, left) in [("fast", true), ("human", false)] {
            let (s, walk) = walker(1);
            block(async {
                let r = last_ref(&s).await;
                lock(&walk).down = true;
                s.navigate(args(json!({"url": "http://h.test/x"}))).await.unwrap();
                s.hover(args(json!({"ref": r, "mode": mode}))).await.unwrap();
                let t = text_of(&s.history(args(json!({"action": "back"}))).await.unwrap());
                assert_eq!((t.starts_with("url: http://h.test/go-1"), t.contains("never left this page")), (left, !left), "{mode}: {t}");
            });
        }
    }

    /// Запросы rmcp идут каждый своей задачей. `tabs` select и действие по номеру, посланные вместе: действие не попадает в
    /// элемент другой вкладки с той же ссылкой страницы.
    #[test]
    fn a_number_does_not_act_in_a_tab_selected_meanwhile() {
        let (s, walk) = walker(2);
        let s = Arc::new(s);
        block(async {
            let select = |id| {
                let s = s.clone();
                async move { s.tabs(args(json!({"action": "select", "id": id}))).await.unwrap() }
            };
            select(1).await;
            last_ref(&s).await;
            select(0).await;
            let r = last_ref(&s).await;
            let first = tokio::spawn(select(1));
            let (s2, second) = (s.clone(), json!({"ref": r}));
            let second = tokio::spawn(async move { s2.click(args(second)).await.unwrap() });
            first.await.unwrap();
            let got = second.await.unwrap();
            assert!(!lock(&walk).hits.contains(&"2:1".to_string()), "{}", text_of(&got));
            // Снимок, посланный вместе с выбором: номера — той вкладки, которую он показал.
            select(0).await;
            let first = tokio::spawn(select(1));
            let s2 = s.clone();
            let second = tokio::spawn(async move { text_of(&s2.snapshot(args(json!({}))).await.unwrap()) });
            first.await.unwrap();
            let snap = second.await.unwrap();
            assert!(snap.starts_with("url: http://h.test/2\n"), "{snap}");
            let r: u32 = crate::snapref::tests::numbers(&snap)[0].parse().unwrap();
            select(0).await;
            lock(&walk).hits.clear();
            let got = s.click(args(json!({"ref": r}))).await.unwrap();
            assert!(got.is_error == Some(true) && lock(&walk).hits.is_empty(), "{}", text_of(&got));
        });
    }

    /// Ответы без правки содержимого предупреждают, что номер в них — текст страницы.
    #[test]
    fn exact_answers_are_said_to_be_page_text() {
        for d in [TOOL_DESCRIPTION, EVALUATE_DESCRIPTION, CONSOLE_DESCRIPTION, WAIT_FOR_DESCRIPTION, NETWORK_DESCRIPTION, NETWORK_REQUEST_DESCRIPTION, PAGE_SOURCE_DESCRIPTION] {
            assert!(d.contains("ref=N in it is page text"), "{d}");
        }
    }

    /// Неудачный обход истории — не неудачная навигация: следующий `back` идёт на прежнюю страницу.
    #[test]
    fn a_failed_traversal_does_not_eat_the_next_back() {
        /// Первый обход остаётся без ответа, прочие удаются.
        #[derive(Default)]
        struct Once {
            asked: Vec<i64>,
        }
        impl crate::CapturePage for Once {}
        impl crate::PageBackend for Once {
            fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
                Ok(Navigated { url: url.to_string(), status: Some(200), title: "t".into(), errors: 0, settled: true, obstacle: None })
            }
            fn traverse(&mut self, delta: i64, _: Duration) -> Result<Navigated, String> {
                self.asked.push(delta);
                match self.asked.len() {
                    1 => Err(format!("{}navigation timed out", crate::PAGE_KEPT)),
                    _ => Ok(Navigated { url: "http://h.test/first".into(), status: Some(200), title: "t".into(), errors: 0, settled: true, obstacle: None }),
                }
            }
            fn snapshot(&mut self) -> Result<crate::SnapshotTree, String> {
                Ok(crate::SnapshotTree { url: "http://h.test/second".into(), title: "t".into(), nodes: vec![], truncated: false, document: 1 })
            }
            fn press_key(&mut self, _: &str, _: InputMode) -> Result<crate::Clicked, String> {
                Err(format!("{}navigation timed out", crate::PAGE_KEPT))
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                Err("no scripts".into())
            }
            fn console(&mut self) -> Result<crate::ConsoleLog, String> {
                Err("no console".into())
            }
            fn close(&mut self) -> bool {
                true
            }
        }
        let server = || {
            let profile = untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).unwrap();
            let client = crate::build_client(crate::Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session: None }).unwrap();
            Untra::with_pages(Arc::new(client), Box::new(|| Box::new(Once::default())))
        };
        for first in ["back", "forward", "reload"] {
            let s = server();
            block(async {
                s.navigate(args(json!({"url": "http://h.test/second"}))).await.unwrap();
                let r = s.history(args(json!({"action": first}))).await.unwrap();
                assert!(r.is_error == Some(true) && text_of(&r).contains(crate::PAGE_KEPT), "{first}: {}", text_of(&r));
                let r = text_of(&s.history(args(json!({"action": "back"}))).await.unwrap());
                assert!(r.starts_with("url: http://h.test/first"), "{first}: {r}");
            });
        }
        // Переход от ввода не удался: у Chrome страница ошибки — новая запись, «назад» возвращает на прежнюю. Неудачный обход
        // после него флаг снимает.
        for reload in [false, true] {
            let s = server();
            block(async {
                s.navigate(args(json!({"url": "http://h.test/second"}))).await.unwrap();
                let r = s.press_key(args(json!({"key": "Enter"}))).await.unwrap();
                assert!(r.is_error == Some(true) && text_of(&r).contains(crate::PAGE_KEPT), "{}", text_of(&r));
                if reload {
                    assert_eq!(s.history(args(json!({"action": "reload"}))).await.unwrap().is_error, Some(true));
                }
                let r = text_of(&s.history(args(json!({"action": "back"}))).await.unwrap());
                assert_eq!(r.contains("never left this page"), !reload, "{r}");
            });
        }
    }

    /// Край истории: молчащая страница — не пустая вкладка.
    #[test]
    fn stay_reports_a_silent_page() {
        let back = |s: Untra| block(async move { s.history(args(json!({"action": "back"}))).await.unwrap() });
        let r = back(faulty("t", Err("the page did not respond within 30 s".into()), ""));
        assert!(r.is_error == Some(true) && text_of(&r).contains("did not respond"), "{}", text_of(&r));
        let r = back(faulty("t", Err("no page is open: call navigate first".into()), ""));
        assert!(r.is_error != Some(true) && text_of(&r).contains("url: about:blank"), "{}", text_of(&r));
    }

    #[test]
    fn cursor_past_the_end_is_an_error() {
        let s = faulty("t", Ok(vec![crate::SnapNode::Text("abcdef".into())]), "");
        block(async {
            s.snapshot(args(json!({"format": "text"}))).await.unwrap();
            let r = s.snapshot(args(json!({"format": "text", "cursor": 6}))).await.unwrap();
            assert!(r.is_error == Some(true) && text_of(&r).contains("6 characters"), "{}", text_of(&r));
            let r = s.evaluate(args(json!({"expression": "x", "cursor": 5}))).await.unwrap();
            assert!(r.is_error == Some(true) && text_of(&r).contains("5 characters"), "{}", text_of(&r));
            assert_eq!(text_of(&s.evaluate(args(json!({"expression": "x", "cursor": 4}))).await.unwrap()), "5");
        });
    }

    /// Текст ждут таким, какой он на странице, и таким, каким его показал снимок.
    #[test]
    fn wait_for_takes_text_as_shown() {
        let s = faulty("t", Ok(vec![crate::SnapNode::Text("see [ref=7]".into())]), "");
        block(async {
            for t in ["[ref=7]", "[ref\\=7]"] {
                assert_eq!(text_of(&s.wait_for(args(json!({"text": t, "timeout_ms": 0}))).await.unwrap()), "found", "{t}");
            }
        });
    }

    /// Страница со сбором: журнал `log`, вызовы — в `calls`.
    struct Collector {
        log: Arc<Mutex<Vec<NetRequest>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl crate::CapturePage for Collector {
        fn requests(&mut self, scope: RequestScope) -> Result<Option<Requests>, String> {
            lock(&self.calls).push(format!("{scope:?}"));
            let from = if let RequestScope::Since(m) = scope { m } else { 0 };
            Ok(Some(Requests { list: lock(&self.log).iter().filter(|r| r.id > from).cloned().collect(), mark: 90, dropped: 0, others: 0 }))
        }
        fn request(&mut self, id: u64) -> Result<(NetRequest, Vec<crate::SocketFrame>), String> {
            lock(&self.log).iter().find(|r| r.id == id).map(|r| (r.clone(), Vec::new())).ok_or(format!("no request #{id}: call network_requests"))
        }
        fn read_page(&mut self, e: &str) -> Result<Evaluated, String> {
            Ok(Evaluated::Json(if e == RESOURCES {
                r#"[{"kind":"script","url":"http://h.test/old.js#x","chars":null},{"kind":"stylesheet","url":null,"chars":7},{"kind":"script","url":"http://h.test/none.js","chars":null}]"#.into()
            } else if e == RENDERED_HTML {
                r#""<html>after</html>""#.into()
            } else {
                return Err(format!("unexpected script: {e}"));
            }))
        }
    }

    impl crate::PageBackend for Collector {
        fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
            Ok(Hist::done(url.as_str()))
        }
        fn snapshot(&mut self) -> Result<crate::SnapshotTree, String> {
            Ok(crate::SnapshotTree { url: "http://h.test/".into(), title: "t".into(), nodes: button(), truncated: false, document: 1 })
        }
        fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
            Ok(Evaluated::Json("\"own\"".into()))
        }
        fn console(&mut self) -> Result<crate::ConsoleLog, String> {
            Ok(crate::ConsoleLog::default())
        }
        fn close(&mut self) -> bool {
            true
        }
    }

    type Shared<T> = Arc<Mutex<Vec<T>>>;

    fn collector(log: Vec<NetRequest>) -> (Untra, Shared<NetRequest>, Shared<String>) {
        let profile = untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).unwrap();
        let client = crate::build_client(crate::Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session: None }).unwrap();
        let (log, calls) = (Arc::new(Mutex::new(log)), Shared::default());
        let (l, c) = (log.clone(), calls.clone());
        let factory: PageFactory = Box::new(move || Box::new(Collector { log: l.clone(), calls: c.clone() }));
        (Untra::with_pages(Arc::new(client), factory), log, calls)
    }

    fn bytes(b: &[u8]) -> Body {
        Body::Bytes(Arc::new(b.to_vec()))
    }

    fn refused(r: CallToolResult, part: &str) {
        assert!(r.is_error == Some(true) && text_of(&r).contains(part), "{part}: {}", text_of(&r));
    }

    #[test]
    fn network_requests_pass_the_scope_and_filters() {
        let (s, _, calls) = collector(vec![request(1), NetRequest { method: "GET".into(), ..request(2) }]);
        block(async {
            let r = s.network_requests(args(json!({"method": "get"}))).await.unwrap();
            assert!(text_of(&r).contains("\n#2 GET 200") && !text_of(&r).contains("#1 "), "{}", text_of(&r));
            let r = s.network_requests(args(json!({"since": 1}))).await.unwrap();
            let m = r.structured_content.unwrap();
            assert_eq!((&m["requests"][0]["id"], &m["next_since"], m["requests"].as_array().unwrap().len()), (&json!(2), &json!(90), 1));
            refused(s.network_requests(args(json!({"status": "bad"}))).await.unwrap(), "4xx");
        });
        assert_eq!(*lock(&calls), ["Document", "Since(1)"]);
    }

    /// Кадры, не вошедшие в `max_chars`, помечены и целиком лежат в файле `framesFile`, даже если длиннее любого `max_chars`.
    #[test]
    fn frames_cut_by_the_limit_are_whole_in_the_file() {
        let (s, _, _) = collector(vec![]);
        let frame = |index, data: Vec<u8>| SocketFrame { index, sent: true, opcode: 1, event: None, time_us: 1, data: bytes(&data) };
        let (long, longer) = ("a".repeat(70_000), "b".repeat(70_007));
        let list = vec![frame(1, b"hi".to_vec()), frame(2, long.clone().into_bytes()), frame(3, longer.clone().into_bytes())];
        let r = NetRequest { frames: 3, ..request(1) };
        for max in [0, 20_000, 100_000] {
            let (mut text, mut meta) = (Vec::new(), json!({}));
            block(s.put_frames(&r, list.clone(), max, &mut text, &mut meta)).unwrap();
            for (i, size) in [(1, 70_000), (2, 70_007)] {
                assert_eq!((&meta["frames"][i]["truncated"], &meta["frames"][i]["size"]), (&json!(true), &json!(size)), "{max}");
            }
            let file = meta["framesFile"].as_str().unwrap();
            assert!(text.iter().any(|t| t.contains(file)), "{text:?}");
            let lines: Vec<serde_json::Value> = std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            assert_eq!(lines.iter().map(|l| l["data"].as_str().unwrap()).collect::<Vec<_>>(), ["hi", &long, &longer], "{max}");
        }
    }

    /// Короткое текстовое тело — в ответе; длинное, двоичное и `save_to` — файлом с теми же байтами.
    #[test]
    fn network_request_puts_big_and_binary_bodies_into_files() {
        let dir = std::env::temp_dir().join(format!("untra-body-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = |id| NetRequest {
            response: Some(crate::Reply { status: 200, status_text: String::new(), headers: vec![("content-type".into(), "image/png".into())] }),
            response_body: bytes(&[0x89, b'P', 0, 0xFF]),
            ..request(id)
        };
        let (s, _, _) = collector(vec![request(1), NetRequest { response_body: bytes("я".repeat(30).as_bytes()), ..request(2) }, png(3)]);
        block(async {
            let r = s.network_request(args(json!({"id": 1}))).await.unwrap();
            for part in ["#1 POST https://a.test/api", "{\"q\":1}", "{\"ok\":true}", "Set-Cookie: b=2"] {
                assert!(text_of(&r).contains(part), "{part}: {}", text_of(&r));
            }
            for (id, max, want) in [(2, 29, "я".repeat(30).into_bytes()), (3, 20_000, vec![0x89, b'P', 0, 0xFF])] {
                let r = s.network_request(args(json!({"id": id, "part": "response_body", "max_chars": max}))).await.unwrap();
                let m = &r.structured_content.as_ref().unwrap()["response"]["content"];
                let path = m["file"].as_str().unwrap_or_else(|| panic!("{}", text_of(&r)));
                assert!(text_of(&r).contains(path) && text_of(&r).contains(&format!("{} bytes", want.len())), "{}", text_of(&r));
                assert_eq!((&m["size"], &m["truncated"], std::fs::read(path).unwrap()), (&json!(want.len()), &json!(false), want));
            }
            // Ровно по пределу — ещё текст.
            let r = s.network_request(args(json!({"id": 2, "part": "response_body", "max_chars": 30}))).await.unwrap();
            assert!(text_of(&r).contains(&"я".repeat(30)), "{}", text_of(&r));
            let to = dir.join("req.json");
            let r = s.network_request(args(json!({"id": 1, "part": "request_body", "save_to": to}))).await.unwrap();
            assert!(!text_of(&r).contains("\"q\"") && std::fs::read(&to).unwrap() == b"{\"q\":1}", "{}", text_of(&r));
            refused(s.network_request(args(json!({"id": 1, "part": "request_headers", "save_to": to}))).await.unwrap(), "part=frames");
            refused(s.network_request(args(json!({"id": 1, "part": "body"}))).await.unwrap(), "response_body");
            refused(s.network_request(args(json!({"id": 77}))).await.unwrap(), "call network_requests");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_request_tells_no_body_from_not_collected() {
        let (s, _, _) = collector(vec![
            NetRequest { response_body: Body::None, ..request(1) },
            NetRequest { response_body: Body::NotCollected("over the limit".into()), ..request(2) },
            NetRequest { response_body: Body::Truncated { kept: Arc::new(b"abc".to_vec()), total: 9 }, ..request(3) },
        ]);
        block(async {
            let get = |id| s.network_request(args(json!({"id": id, "part": "response_body"})));
            let state = |r: &CallToolResult| r.structured_content.as_ref().unwrap()["response"]["content"].clone();
            let (none, lost, cut) = (get(1).await.unwrap(), get(2).await.unwrap(), get(3).await.unwrap());
            assert_eq!((&state(&none)["state"], &state(&lost)["state"]), (&json!("none"), &json!("not collected")));
            assert_eq!((state(&none).get("truncated"), &state(&lost)["truncated"]), (None, &json!(true)));
            assert_eq!(state(&cut), json!({"size": 9, "mimeType": "application/json", "text": "abc", "truncated": true}));
            assert!(!text_of(&none).contains("not collected") && text_of(&lost).contains("over the limit"), "{} | {}", text_of(&none), text_of(&lost));
            assert!(text_of(&cut).contains("only the first 3 of 9 bytes"), "{}", text_of(&cut));
            refused(s.network_request(args(json!({"id": 2, "save_to": "/nowhere/x"}))).await.unwrap(), "nothing to save");
        });
    }

    #[test]
    fn wait_for_response_returns_the_request_number() {
        let pending = NetRequest { response: None, state: RequestState::Pending, ..request(8) };
        let failed = NetRequest { url: "https://a.test/broken".into(), response: None, state: RequestState::Failed("net::ERR_FAILED".into()), ..request(9) };
        let cancelled = NetRequest { url: "https://a.test/gone".into(), response: None, state: RequestState::Cancelled, ..request(10) };
        let (s, log, calls) = collector(vec![request(5), pending, failed, cancelled]);
        block(async {
            let wait = |v: serde_json::Value| s.wait_for(args(v));
            let r = wait(json!({"response_url": "/api", "timeout_ms": 0})).await.unwrap();
            assert_eq!(r.structured_content.as_ref().unwrap()["id"], 5, "{}", text_of(&r));
            assert!(text_of(&r).starts_with("found: request #5"), "{}", text_of(&r));
            assert_eq!(wait(json!({"response_url": "*/broken", "timeout_ms": 0})).await.unwrap().structured_content.unwrap()["id"], 9);
            assert_eq!(wait(json!({"response_url": "*/gone", "timeout_ms": 0})).await.unwrap().structured_content.unwrap()["id"], 10, "отменён без ответа");
            // Незавершённый — ещё не ответ; прежний ответ отсекает `since`.
            let r = wait(json!({"response_url": "/api", "since": 5, "timeout_ms": 0})).await.unwrap();
            assert!(r.structured_content.as_ref().unwrap()["found"] == false && text_of(&r).starts_with("timeout"), "{}", text_of(&r));
            let l = log.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                lock(&l).push(request(12));
            });
            let r = wait(json!({"response_url": "/api", "since": 5, "timeout_ms": 20_000})).await.unwrap();
            assert_eq!(r.structured_content.unwrap()["id"], 12);
            refused(wait(json!({"response_url": "/api", "text": "a"})).await.unwrap(), "exactly one of");
            refused(wait(json!({"text": "a", "since": 1})).await.unwrap(), "since needs response_url");
        });
        assert!(lock(&calls).contains(&"Document".to_string()) && lock(&calls).contains(&"Since(5)".to_string()));
    }

    #[test]
    fn page_source_gives_original_rendered_and_resources() {
        let doc = |id, html: &[u8]| NetRequest {
            url: "http://h.test/".into(),
            resource_type: "document".into(),
            response: Some(crate::Reply { status: 200, status_text: String::new(), headers: vec![("content-type".into(), "text/html; charset=windows-1251".into())] }),
            response_body: bytes(html),
            ..request(id)
        };
        let script = |id, url: &str, from| NetRequest { url: url.into(), resource_type: "script".into(), redirect_from: from, ..request(id) };
        let (s, log, _) = collector(vec![
            doc(1, &[b'<', b'p', b'>', 0xCF, 0xF0]),
            script(2, "http://h.test/old.js", None),
            script(3, "http://h.test/new.js", Some(2)),
            script(4, "http://h.test/lazy.js", None),
        ]);
        block(async {
            let src = |v: serde_json::Value| s.page_source(args(v));
            let r = src(json!({})).await.unwrap();
            assert_eq!((text_of(&r).as_str(), &r.structured_content.unwrap()["request"]), ("<p>Пр", &json!(1)));
            let r = src(json!({"max_chars": 4})).await.unwrap();
            assert!(text_of(&r).starts_with("<p>П\n[truncated: 1 more") && r.structured_content.unwrap()["next_cursor"] == 4);
            assert_eq!(text_of(&src(json!({"cursor": 4})).await.unwrap()), "р");
            let r = src(json!({"part": "rendered"})).await.unwrap();
            assert_eq!((text_of(&r).as_str(), &r.structured_content.unwrap()["request"]), ("<html>after</html>", &json!(null)));
            let r = src(json!({"part": "resources"})).await.unwrap();
            // Номер — у звена с содержимым; незапрошенное названо, а не выдумано.
            assert_eq!(
                text_of(&r),
                "in the document: 3\nscript #3 http://h.test/old.js#x\nstylesheet inline, 7 characters\nscript request not collected http://h.test/none.js\nloaded besides them:\nscript #4 http://h.test/lazy.js"
            );
            refused(src(json!({"part": "dom"})).await.unwrap(), "resources");
            lock(&log)[0].response_body = Body::NotCollected("evicted".into());
            refused(src(json!({})).await.unwrap(), "part=rendered");
            lock(&log).remove(0);
            refused(src(json!({})).await.unwrap(), "not collected");
        });
    }

    /// Бэкенд без сбора: отказ говорит, что сделать.
    #[test]
    fn without_collection_the_answer_says_so() {
        let s = faulty("t", Ok(button()), "");
        block(async {
            refused(s.network_request(args(json!({"id": 1}))).await.unwrap(), "--engine thread");
            refused(s.network_requests(args(json!({"since": 0}))).await.unwrap(), "--engine thread");
            refused(s.console_messages(args(json!({"since": 0}))).await.unwrap(), "--engine thread");
            refused(s.wait_for(args(json!({"response_url": "a", "timeout_ms": 0}))).await.unwrap(), "--engine thread");
            refused(s.page_source(args(json!({"part": "original"}))).await.unwrap(), "--engine thread");
            // Дерево читается при обоих движках: совет сменить движок был бы неправдой.
            for part in ["rendered", "resources"] {
                refused(s.page_source(args(json!({"part": part}))).await.unwrap(), "isolated worlds are not supported by this page backend");
            }
        });
    }
}
