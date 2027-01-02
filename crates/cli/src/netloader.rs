//! Загрузчик страницы поверх `untra_net::Client` (ADR 025): свой поток с
//! рантаймом tokio, страница отдаёт запросы через `ResourceLoader::start` и
//! получает ответы в свой цикл событий. Поток создаётся только при сетевом
//! запуске и останавливается вместе с загрузчиком.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use untra_net::{
    BodyStream, Client, ClientBuilder, Credentials, DocumentScope, FetchRequest, FetchResponse, FetchStream, FrameDestination, Nested, NetError,
    ReferrerPolicy, Subresource, cookies::PartitionNonce,
};
use untra_page::{
    CookieStore, CredentialsMode, Destination, LoadError, LoadResult, RedirectMode, ReferrerPolicy as PagePolicy,
    CookieChange, PhaseTimes, RedirectTiming, Reply, Request, RequestMode, RequestSource, ResourceLoader, Response, ResponseTiming,
    ScriptCookie, ScriptCookies, ScriptSetCookie,
    StepTiming, Tainting, Url, WebSocketCommand, WebSocketCommands, WebSocketEvent, WebSocketEvents, WebSocketRequest,
};

use crate::scriptcookies;

pub(crate) mod facts;

/// Сигнал остановки потока сети: будущее, которое завершается по `stop`.
#[derive(Clone, Default)]
pub(crate) struct Stop(Arc<Mutex<(bool, Option<Waker>)>>);

impl Stop {
    pub(crate) fn stop(&self) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = true;
        if let Some(w) = s.1.take() {
            w.wake();
        }
    }
}

impl Future for Stop {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.0 {
            Poll::Ready(())
        } else {
            s.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// Откуда берётся клиент потока сети.
enum Source {
    Build(Box<ClientBuilder>),
    Shared(Arc<Client>),
}

/// Ответ без документа на запрос документа: загрузка (`Content-Disposition: attachment`) — с телом того же ответа, второго
/// запроса за файлом нет — или 204 и 205.
pub(crate) struct Download {
    request: String,
    /// Адрес ответа после редиректов.
    pub(crate) url: String,
    /// `Content-Disposition` загрузки; `None` — просто ответ 204 или 205.
    pub(crate) disposition: Option<String>,
    pub(crate) status: u16,
    pub(crate) status_text: String,
    pub(crate) headers: Vec<(String, String)>,
    /// `None` — тело не читалось: сохранять загрузку не разрешено.
    pub(crate) body: Option<Vec<u8>>,
}

/// Начало текста отказа перехода, на который ответили 204 или 205 (`NavigationRequest::OnResponseStarted`: такой ответ
/// документа не даёт, переход прерван). В адресе пробелов нет, подделать текст им нельзя.
const NO_DOCUMENT: &str = "net::ERR_ABORTED: HTTP ";

/// Отказ `e` — ответ 204 или 205 на запрос документа.
pub(crate) fn is_no_document(e: &str) -> bool {
    e.contains(NO_DOCUMENT)
}

/// Исход запроса документа с ответом `status`, если документа он не даёт.
pub(crate) fn no_document(status: u16) -> Option<LoadError> {
    matches!(status, 204 | 205).then(|| LoadError(format!("{NO_DOCUMENT}{status} has no document")))
}

/// `Content-Disposition` ответа-загрузки.
pub(crate) fn attachment(headers: &[(String, String)]) -> Option<&str> {
    let (_, v) = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-disposition"))?;
    let attachment = v.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("attachment"));
    attachment.then_some(v)
}

/// Невостребованные ответы без документа: не больше четырёх последних.
#[derive(Default)]
pub(crate) struct Downloads {
    pending: std::sync::Mutex<Vec<Download>>,
    /// `Browser.setDownloadBehavior` этого контекста — `allow` или `allowAndName`: только тогда тело читается.
    allowed: AtomicBool,
    /// Заголовки последнего ответа на запрос документа: по ним называется ответ, который движок не открыл.
    document: std::sync::Mutex<Vec<(String, String)>>,
}

/// Отказ сертификата по имени на запрос документа нынешней навигации вкладки: номер навигации, адрес запроса, отказ.
/// Странице достаётся только текст ошибки, а переход на соседнее имя `www` решается по самому отказу. Новая навигация
/// забывает прежний отказ, и опоздавший отказ прежней сюда уже не попадает.
/// Второе поле — тождество непрозрачного источника нынешнего документа вкладки (`IsolationInfo` документа Chrome):
/// по нему его запросы делят соединения, билеты TLS и раздел cookies, а запросы следующего документа — уже нет.
/// Третье — сетевые сведения запросов вкладки для событий `Network.*` и журнала: их пишет тот же загрузчик.
#[derive(Default)]
pub(crate) struct NameSlot(Mutex<(u64, Option<(String, untra_net::CertificateName)>)>, Mutex<PartitionNonce>, pub(crate) facts::NetFacts);

impl NameSlot {
    /// Начало навигации; возвращает её номер.
    pub(crate) fn begin(&self) -> u64 {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *s = (s.0 + 1, None);
        s.0
    }

    /// Навигация `nav` дала документ: тождество новое. Без документа (загрузка, 204, 205, отказ) остаётся прежнее.
    fn committed(&self, nav: u64) {
        if self.0.lock().unwrap_or_else(|e| e.into_inner()).0 == nav {
            *self.1.lock().unwrap_or_else(|e| e.into_inner()) = PartitionNonce::new();
        }
    }

    /// Тождество нынешнего документа — на случай, если его источник непрозрачный.
    fn opaque_top(&self) -> PartitionNonce {
        *self.1.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Отказ запроса документа `request` навигации `nav`.
    pub(crate) fn failed(&self, nav: u64, request: &str, e: &NetError) {
        let NetError::CertificateName(m) = e else { return };
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.0 == nav {
            s.1 = Some((request.into(), m.clone()));
        }
    }

    /// Отказ навигации `url`, кончившейся ошибкой `failed`, — один раз. Запрос ушёл по другому адресу
    /// (`Fetch.continueRequest` с подменой) или ошибка не в имени — `None`, как у Chrome 157.
    pub(crate) fn take(&self, url: &Url, failed: &str) -> Option<untra_net::CertificateName> {
        let (request, m) = self.0.lock().unwrap_or_else(|e| e.into_inner()).1.take()?;
        (request == url.as_str() && failed.contains("net::ERR_CERT_COMMON_NAME_INVALID")).then_some(m)
    }
}

/// Запрос документа: куда записать загрузку и отказ имени (у загрузчика вкладки, [`TabLoader`]).
struct DocumentRequest {
    url: String,
    downloads: Arc<Downloads>,
    names: Option<(Arc<NameSlot>, u64)>,
}

impl Downloads {
    /// Запоминает ответ на запрос документа `request`, если документа он не даёт; прочие пропускает.
    pub(crate) fn record(&self, request: &str, url: &str, (status, status_text): (u16, &str), headers: &[(String, String)], body: Option<Vec<u8>>) {
        let disposition = attachment(headers);
        if disposition.is_none() && no_document(status).is_none() {
            return;
        }
        let (disposition, status_text) = (disposition.map(String::from), status_text.to_string());
        let mut d = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        d.push(Download { request: request.into(), url: url.into(), disposition, status, status_text, headers: headers.to_vec(), body });
        let extra = d.len().saturating_sub(4);
        d.drain(..extra);
    }

    /// Ответ без документа на запрос по адресу `request` — один раз.
    pub(crate) fn take(&self, request: &str) -> Option<Download> {
        let request = untra_page::Url::parse(request).map_or_else(|_| request.to_string(), String::from);
        let mut d = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let i = d.iter().rposition(|d| d.request == request)?;
        Some(d.remove(i))
    }
}

pub struct NetLoader {
    handle: tokio::runtime::Handle,
    client: Arc<Client>,
    stop: Stop,
    thread: Option<JoinHandle<()>>,
    /// Ответы-загрузки документов: страница отдаёт загрузку текстом ошибки, имя и тело файла берутся отсюда.
    downloads: Arc<Downloads>,
    /// Раздел `document.cookie` кадров под непрозрачным верхним уровнем: один на загрузчик, у запросов — свой у вкладки
    /// ([`NameSlot::opaque_top`]; долг).
    opaque_top: PartitionNonce,
}

impl NetLoader {
    /// Поток сети с рантаймом tokio и клиентом из `builder`.
    pub fn start(builder: ClientBuilder) -> Result<NetLoader, String> {
        Self::spawn(Source::Build(Box::new(builder)))
    }

    /// Поток сети с готовым клиентом (общие cookies и сессия с другим владельцем клиента,
    /// например с инструментом `fetch` сервера MCP).
    pub fn with_client(client: Arc<Client>) -> Result<NetLoader, String> {
        Self::spawn(Source::Shared(client))
    }

    fn spawn(source: Source) -> Result<NetLoader, String> {
        let stop = Stop::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("untra-net".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let client = match source {
                    Source::Build(b) => rt.block_on(async { (*b).build() }).map(Arc::new).map_err(|e| e.to_string()),
                    Source::Shared(c) => Ok(c),
                };
                match client {
                    Ok(c) => {
                        let _ = tx.send(Ok((rt.handle().clone(), c)));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                }
                rt.block_on(s);
                // Незавершённые запросы отбрасываются; поток не ждёт задач
                // `spawn_blocking` (DNS), чтобы остановка не зависела от сети.
                rt.shutdown_background();
            })
            .map_err(|e| e.to_string())?;
        let (handle, client) = rx.recv().map_err(|_| "network thread has exited".to_string())??;
        Ok(NetLoader {
            handle,
            client,
            stop,
            downloads: Arc::default(),
            opaque_top: PartitionNonce::new(),
            thread: Some(thread),
        })
    }
}

/// Навигация верхнего окна на `url` кончилась ошибкой `failed`; причина — имя в сертификате — куда её повторить
/// (`CommonNameMismatchHandler` Chrome: соседнее имя `www`, если проба ответила 200). `None` — некуда. Ждёт пробу.
pub(crate) trait NameRedirect: Send + Sync {
    fn name_redirect(&self, url: &Url, failed: &str) -> Option<Url>;
}

/// Загрузчик одной вкладки: общая сеть контекста и отказ имени навигации этой вкладки.
pub(crate) struct TabLoader {
    pub net: Arc<NetLoader>,
    pub names: Arc<NameSlot>,
}

impl TabLoader {
    pub(crate) fn new(net: Arc<NetLoader>) -> TabLoader {
        TabLoader { net, names: Arc::default() }
    }
}

impl ResourceLoader for TabLoader {
    fn start(&self, request: Request, reply: Reply) {
        self.net.start_in(request, reply, Some(&self.names));
    }

    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        self.net.websocket_in(request, events, Some(self.names.opaque_top()))
    }
}

impl NameRedirect for TabLoader {
    fn name_redirect(&self, url: &Url, failed: &str) -> Option<Url> {
        self.net.name_hop(self.names.take(url, failed)?, Stop::default()).map(|h| h.to)
    }
}

/// Адрес, чей сертификат отвергнут по имени (после редиректов — не адрес запроса), и тот же адрес на соседнем имени.
pub(crate) struct NameHop {
    pub from: Url,
    pub to: Url,
}

impl NetLoader {
    /// Ответ-загрузка запроса документа по адресу `request` — один раз.
    pub(crate) fn take_download(&self, request: &str) -> Option<Download> {
        self.downloads.take(request)
    }

    /// Куда повторить навигацию, отвергнутую с `m` (`Client::www_redirect`); `done` вызывается один раз, после пробы, на
    /// потоке сети. `cancel` бросает пробу (соединение рвётся): `None`.
    pub(crate) fn name_redirect_then(&self, m: untra_net::CertificateName, cancel: Stop, done: impl FnOnce(Option<NameHop>) + Send + 'static) {
        let client = self.client.clone();
        self.handle.spawn(async move {
            let to = unless(client.www_redirect(&m), cancel).await.flatten();
            done(to.and_then(|to| Some(NameHop { from: Url::parse(&m.url).ok()?, to: Url::parse(&to).ok()? })));
        });
    }

    /// [`Self::name_redirect_then`] с ожиданием пробы.
    pub(crate) fn name_hop(&self, m: untra_net::CertificateName, cancel: Stop) -> Option<NameHop> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.name_redirect_then(m, cancel, move |hop| {
            let _ = tx.send(hop);
        });
        rx.recv().ok()?
    }

    /// Заголовки последнего ответа на запрос документа.
    pub(crate) fn document_headers(&self) -> Vec<(String, String)> {
        self.downloads.document.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Разрешено ли сохранять загрузки контекста этого загрузчика.
    pub(crate) fn allow_downloads(&self, allowed: bool) {
        self.downloads.allowed.store(allowed, SeqCst);
    }

    /// Клиент потока сети: его хранилище cookies — единственное у этого загрузчика.
    pub fn client(&self) -> &Arc<Client> {
        &self.client
    }

    /// Хранилище cookies документа поверх клиента (ADR 029): то же, что у
    /// запросов загрузчика.
    pub fn cookie_store(&self) -> Arc<dyn CookieStore> {
        Arc::new(NetCookies { client: self.client.clone(), handle: self.handle.clone(), opaque_top: self.opaque_top, ancestors: Vec::new() })
    }

    /// Запрос загрузки по ссылке: уходит сразу, ответ (заголовки) — в канал. Загрузчик он не держит: с остановкой сети или
    /// отменой запроса канал закрывается.
    pub(crate) fn request_download(&self, request: FetchRequest) -> (std::sync::mpsc::Receiver<Result<FetchStream, NetError>>, tokio::task::AbortHandle) {
        let (tx, rx) = std::sync::mpsc::channel();
        let client = self.client.clone();
        let task = self.handle.spawn(async move {
            let _ = tx.send(client.fetch_stream(request).await);
        });
        (rx, task.abort_handle())
    }

    /// Рантайм потока сети.
    pub(crate) fn handle(&self) -> &tokio::runtime::Handle {
        &self.handle
    }

    /// Место документа `url` с предками `ancestors` (от родителя до верхнего уровня; пусто — верхний уровень) для
    /// `document.cookie`.
    pub(crate) fn cookie_scope(&self, url: &Url, ancestors: &[String]) -> Result<DocumentScope, NetError> {
        DocumentScope::frame(url, ancestors, Some(self.opaque_top))
    }
}

/// `document.cookie` и `cookieStore` поверх `untra_net::Client`: правила Chrome и хранилище —
/// в `untra-net` (общее с `Cookie`/`Set-Cookie` запросов потока сети, под
/// своей блокировкой); запись на диск сессии — как после запроса.
/// `SameSite` и раздел — по предкам документа.
struct NetCookies {
    client: Arc<Client>,
    handle: tokio::runtime::Handle,
    opaque_top: PartitionNonce,
    ancestors: Vec<String>,
}

impl NetCookies {
    fn scope(&self, url: &Url) -> Result<DocumentScope, NetError> {
        DocumentScope::frame(url, &self.ancestors, Some(self.opaque_top))
    }
}

impl CookieStore for NetCookies {
    fn cookies_for_document(&self, url: &Url) -> String {
        self.scope(url).map(|s| self.client.document_cookies_in(url, &s)).unwrap_or_default()
    }

    fn set_from_document(&self, url: &Url, cookie: &str) {
        if let Err(e) = self.scope(url).and_then(|s| self.client.set_document_cookie_in(url, &s, cookie)) {
            eprintln!("untra: {e}");
        }
    }

    fn in_frame(&self, ancestors: Vec<String>) -> Option<Arc<dyn CookieStore>> {
        Some(Arc::new(NetCookies { client: self.client.clone(), handle: self.handle.clone(), opaque_top: self.opaque_top, ancestors }))
    }

    fn registrable_domain(&self, host: &str) -> Option<String> {
        untra_net::registrable_domain(host)
    }

    fn script_cookies(&self) -> Option<&dyn ScriptCookies> {
        Some(self)
    }
}

impl ScriptCookies for NetCookies {
    fn list(&self, url: &Url, name: Option<String>, done: Box<dyn FnOnce(Vec<ScriptCookie>) + Send>) {
        match self.scope(url) {
            Ok(s) => scriptcookies::list(&self.client, url, &s, name.as_deref(), done),
            Err(e) => {
                eprintln!("untra: {e}");
                done(Vec::new());
            }
        }
    }

    fn set(&self, url: &Url, cookie: ScriptSetCookie, done: Box<dyn FnOnce(bool) + Send>) {
        match self.scope(url) {
            Ok(s) => scriptcookies::set(&self.client, &self.handle, url, &s, cookie, done),
            Err(e) => {
                eprintln!("untra: {e}");
                done(false);
            }
        }
    }

    fn subscribe(&self, url: &Url, on_change: Box<dyn Fn(CookieChange) + Send + Sync>) -> Box<dyn Send> {
        match self.scope(url) {
            Ok(s) => Box::new(scriptcookies::watch(&self.client, url, &s, on_change)),
            Err(e) => {
                eprintln!("untra: {e}");
                Box::new(())
            }
        }
    }
}

impl Drop for NetLoader {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(t) = self.thread.take() {
            // Последняя ссылка может освободиться в задаче самого потока сети (ответ, переживший владельца):
            // ждать себя нельзя (EDEADLK) — поток уже остановлен флагом и завершится сам.
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}

/// [`link_filename`] без атрибута и типа.
pub(crate) fn suggested_filename(disposition: Option<&str>, url: &str) -> String {
    link_filename(disposition, None, url, None)
}

/// Имя из адреса без очистки (`GetFileNameFromURL`, `net/base/filename_util_internal.cc:119`): последний сегмент пути до `;`
/// (`DoExtractFileName`, `url_parse.cc:722`) с раскрытыми `%XX`; у `data:` и `about:` его нет.
fn url_filename(url: &str) -> String {
    if url.split_once(':').is_some_and(|(s, _)| s.eq_ignore_ascii_case("data") || s.eq_ignore_ascii_case("about")) {
        return String::new();
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    let segment = path.rsplit(['/', '\\']).next().unwrap_or("").split(';').next().unwrap_or("");
    let b = segment.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| char::from(*c).to_digit(16));
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Имя из `Content-Disposition` без очистки; пустое — не имя.
fn disposition_filename(disposition: &str) -> Option<String> {
    let mut plain = None;
    let mut ext = None;
    for (name, value) in disposition_params(disposition) {
        match name.as_str() {
            "filename*" if ext.is_none() => ext = decode_ext_value(&value),
            "filename" if plain.is_none() => plain = Some(value),
            _ => {}
        }
    }
    ext.or(plain).filter(|n| !n.trim().is_empty())
}

/// Имя файла загрузки, как `net::GetSuggestedFilename` на Windows с умолчанием `download` (`GetSuggestedFilenameImpl`,
/// `net/base/filename_util_internal.cc:227`): `filename*` (RFC 5987, UTF-8 или ISO-8859-1) или `filename` из
/// `Content-Disposition`, без них атрибут `download`, затем адрес. Имени без расширения его даёт тип, имени из адреса с `?`
/// тип расширение меняет; имя из `Content-Disposition` по типу не правится. Пустой тип — `text/plain` (съёмка 157); `None` —
/// ответа или типа нет.
pub(crate) fn link_filename(disposition: Option<&str>, download: Option<&str>, url: &str, mime: Option<&str>) -> String {
    if let Some(name) = disposition.and_then(disposition_filename) {
        return safe_filename(&name, None, false);
    }
    if let Some(name) = download.filter(|n| !n.is_empty()) {
        return safe_filename(name, mime, false);
    }
    let query = url.split('#').next().is_some_and(|u| u.contains('?'));
    safe_filename(&url_filename(url), mime, query)
}

/// Начало расширения — место точки (`ExtensionSeparatorPosition`, `base/files/file_path.cc:155`): `.tar.gz` — одно расширение.
fn extension_dot(name: &str) -> Option<usize> {
    const DOUBLE: [&str; 9] = ["bz", "bz2", "gz", "lz", "lzma", "lzo", "xz", "z", "zst"];
    let last = name.rfind('.')?;
    let Some(dot) = name[..last].rfind('.') else { return Some(last) };
    let double = DOUBLE.iter().any(|e| name[last + 1..].eq_ignore_ascii_case(e)) && (1..=4).contains(&name[dot + 1..last].encode_utf16().count());
    Some(if double || name[dot + 1..].eq_ignore_ascii_case("user.js") { dot } else { last })
}

/// Расширение `current` имени, каким его оставляет Chrome: по типу `mime` (`GetCorrectedExtensionUnsafe`,
/// `filename_util_internal.cc:30`) — у имени без расширения или при `overwrite`; расширения, которые исполняет или скрывает
/// оболочка Windows, — `download` (`EnsureSafeExtension`, там же, `:195`).
fn safe_extension<'a>(current: &'a str, mime: Option<&str>, overwrite: bool) -> &'a str {
    let mut ext = current;
    if let Some(mime) = mime.filter(|_| current.is_empty() || overwrite) {
        let essence = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let essence = if essence.contains('/') { essence.as_str() } else { "text/plain" };
        let mut all = EXTENSIONS.iter().filter(|(m, _)| *m == essence).flat_map(|(_, list)| list.split(',')).peekable();
        if let Some(&preferred) = all.peek() {
            let last = current.rsplit('.').next().unwrap_or("");
            if !all.any(|e| e == current || e == last) {
                ext = preferred;
            }
        }
    }
    let lower = ext.to_ascii_lowercase();
    if matches!(lower.as_str(), "local" | "lnk" | "scf" | "url") || (lower.starts_with('{') && lower.ends_with('}')) { "download" } else { ext }
}

/// Расширения типов, у типа первое — предпочтительное: `kPrimaryMappings`, затем `kSecondaryMappings`
/// (`net/base/mime_util.cc:169`, Chromium 157). `application/octet-stream` здесь нет: предпочтительного у него нет, и
/// расширение имени не меняется. Copyright The Chromium Authors, BSD.
const EXTENSIONS: &[(&str, &str)] = &[
    ("video/webm", "webm"),
    ("audio/mpeg", "mp3"),
    ("application/wasm", "wasm"),
    ("application/x-chrome-extension", "crx"),
    ("application/xhtml+xml", "xhtml,xht,xhtm"),
    ("audio/flac", "flac"),
    ("audio/matroska", "mka"),
    ("audio/mp3", "mp3"),
    ("audio/ogg", "ogg,oga,opus"),
    ("audio/wav", "wav"),
    ("audio/webm", "webm"),
    ("audio/x-m4a", "m4a"),
    ("image/avif", "avif"),
    ("image/gif", "gif"),
    ("image/jpeg", "jpeg,jpg,jpe"),
    ("image/jxl", "jxl"),
    ("image/png", "png"),
    ("image/apng", "png,apng"),
    ("image/svg+xml", "svg,svgz"),
    ("image/webp", "webp"),
    ("multipart/related", "mht,mhtml"),
    ("text/css", "css"),
    ("text/html", "html,htm,shtml,shtm"),
    ("text/javascript", "js,mjs"),
    ("text/xml", "xml"),
    ("video/matroska", "mkv"),
    ("video/mp4", "mp4,m4v"),
    ("video/ogg", "ogv,ogm"),
    ("text/csv", "csv"),
    ("image/x-icon", "ico"),
    ("application/epub+zip", "epub"),
    ("application/font-woff", "woff"),
    ("application/gzip", "gz,tgz"),
    ("application/javascript", "js"),
    ("application/json", "json"),
    ("application/msword", "doc,dot"),
    ("application/pdf", "pdf"),
    ("application/pkcs7-mime", "p7m,p7c,p7z"),
    ("application/pkcs7-signature", "p7s"),
    ("application/postscript", "ps,eps,ai"),
    ("application/rdf+xml", "rdf"),
    ("application/rss+xml", "rss"),
    ("application/rtf", "rtf"),
    ("application/vnd.android.package-archive", "apk"),
    ("application/vnd.mozilla.xul+xml", "xul"),
    ("application/vnd.ms-excel", "xls"),
    ("application/vnd.ms-powerpoint", "ppt"),
    ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "pptx"),
    ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "xlsx"),
    ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "docx"),
    ("application/x-gzip", "gz,tgz"),
    ("application/x-mpegurl", "m3u8"),
    ("application/x-shockwave-flash", "swf,swl"),
    ("application/x-tar", "tar"),
    ("application/x-x509-ca-cert", "cer,crt"),
    ("application/zip", "zip"),
    ("audio/webm", "weba"),
    ("image/bmp", "bmp"),
    ("image/jpeg", "jfif,pjpeg,pjp"),
    ("image/tiff", "tiff,tif"),
    ("image/vnd.microsoft.icon", "ico"),
    ("image/x-png", "png"),
    ("image/x-xbitmap", "xbm"),
    ("message/rfc822", "eml"),
    ("text/calendar", "ics"),
    ("text/html", "ehtml"),
    ("text/markdown", "md"),
    ("text/plain", "txt,text"),
    ("text/vtt", "vtt"),
    ("text/x-sh", "sh"),
    ("text/xml", "xsl,xbl,xslt"),
    ("video/mpeg", "mpeg,mpg,mpe"),
];

/// Имя файла, безопасное для каталога загрузки: `net::GenerateFileName` Chrome 157 на Windows —
/// `SanitizeGeneratedFileName` (`filename_util_internal.cc:79`), `ReplaceIllegalCharactersInPath`
/// (`base/i18n/file_util_icu.cc:190`), расширение ([`safe_extension`]) и приставка `_` у занятых имён (`IsReservedNameOnWindows`,
/// `base/files/file_util.cc:537`). Copyright The Chromium Authors, BSD.
fn safe_filename(name: &str, mime: Option<&str>, mut overwrite: bool) -> String {
    let kept = name.trim_end_matches([' ', '.']).trim_end();
    let mut s = String::new();
    if !kept.is_empty() {
        let trailing = name.chars().count() - kept.chars().count();
        s = kept.chars().chain(std::iter::repeat_n('_', trailing)).collect();
        s = s.trim_matches('.').replace(['/', '\\'], "_");
    }
    if s.chars().all(|c| c == '-' || c == '_') {
        s = "download".into();
        overwrite = false;
    }
    let last = s.chars().count() - 1;
    let mut s: String = s
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let end = (i == 0 || i == last) && (c.is_whitespace() || c == '.' || c == '~');
            if end || illegal_in_filename(c) { '_' } else { c }
        })
        .collect();
    let dot = extension_dot(&s).unwrap_or(s.len());
    let current = s.get(dot + 1..).unwrap_or("");
    let ext = safe_extension(current, mime, overwrite);
    if ext != current {
        s = format!("{}.{ext}", &s[..dot]);
    }
    let lower = s.to_ascii_lowercase();
    let lower = lower.trim_end_matches([' ', '.']);
    let stem = lower.split_once('.').map_or(lower, |(stem, _)| stem);
    let device = |n: &str| {
        matches!(n, "con" | "prn" | "aux" | "nul" | "clock$") || (n.len() == 4 && (n.starts_with("com") || n.starts_with("lpt")) && matches!(n.as_bytes()[3], b'1'..=b'9'))
    };
    if device(stem) || matches!(lower, "desktop.ini" | "thumbs.db" | "conin$" | "conout$") { format!("_{s}") } else { s }
}

/// `"*/:<>?\\|`, управляющие (`Cc`), форматирующие (`Cf`) и не-символы.
fn illegal_in_filename(c: char) -> bool {
    let n = u32::from(c);
    c.is_control()
        || "\"*/:<>?\\|".contains(c)
        || (0xFDD0..=0xFDEF).contains(&n)
        || n & 0xFFFE == 0xFFFE
        || matches!(n, 0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
            | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// Параметры `name=value` заголовка (имя в нижнем регистре; значение в кавычках — без них и без экранирования).
fn disposition_params(h: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = h.chars().peekable();
    // Первый элемент — тип (`attachment`).
    for c in chars.by_ref() {
        if c == ';' {
            break;
        }
    }
    loop {
        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ';' {
                break;
            }
            name.push(c);
            chars.next();
        }
        let mut value = String::new();
        if chars.peek() == Some(&'=') {
            chars.next();
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            if chars.peek() == Some(&'"') {
                chars.next();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => value.extend(chars.next()),
                        _ => value.push(c),
                    }
                }
                while let Some(&c) = chars.peek() {
                    if c == ';' {
                        break;
                    }
                    chars.next();
                }
            } else {
                while let Some(&c) = chars.peek() {
                    if c == ';' {
                        break;
                    }
                    value.push(c);
                    chars.next();
                }
                value = value.trim().to_string();
            }
            out.push((name.trim().to_ascii_lowercase(), value));
        }
        if chars.next().is_none() {
            return out;
        }
    }
}

/// `charset'язык'проценты` (RFC 5987); поддержаны UTF-8 и ISO-8859-1, как у Chrome.
fn decode_ext_value(v: &str) -> Option<String> {
    let mut parts = v.splitn(3, '\'');
    let charset = parts.next()?.to_ascii_lowercase();
    parts.next()?;
    let enc = parts.next()?;
    let mut bytes = Vec::new();
    let b = enc.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            bytes.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            bytes.push(b[i]);
            i += 1;
        }
    }
    match charset.as_str() {
        "utf-8" => String::from_utf8(bytes).ok(),
        "iso-8859-1" => Some(bytes.iter().map(|&c| c as char).collect()),
        _ => None,
    }
}

/// Текст ошибки сети: отказ прокси — с именем ошибки Chrome впереди.
pub(crate) fn error_message(e: &NetError) -> String {
    match e.chrome_error() {
        Some((name, _)) => format!("{name}: {e}"),
        None => e.to_string(),
    }
}

/// Ошибка сети страницы. Отказ прокси начинается с имени ошибки Chrome из `NetError::chrome_error`
/// (`net::ERR_…: пояснение`): CDP берёт имя, MCP, `fetch` и `run` показывают всё. Без отката на прямое соединение.
pub(crate) fn load_error(e: &NetError) -> LoadError {
    LoadError(crate::proxy::scrub(error_message(e), &[]))
}

/// Часть идущей загрузки — пишущему потоку.
pub(crate) enum DownloadPiece {
    Bytes(Vec<u8>),
    /// Пора сообщить, сколько принято.
    Progress,
    /// Тело принято целиком.
    End,
}

/// Как часто сообщается принятое.
const DOWNLOAD_PROGRESS: std::time::Duration = std::time::Duration::from_millis(500);

/// Тело загрузки по частям: следующая читается, когда прошлую забрали, срока у тела нет. Канал закрыт без
/// [`DownloadPiece::End`] — тело оборвалось, приём отменён или сеть остановлена.
pub(crate) fn stream_download(handle: &tokio::runtime::Handle, mut body: BodyStream) -> (tokio::sync::mpsc::Receiver<DownloadPiece>, tokio::task::AbortHandle) {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let task = handle.spawn(async move {
        // Когда сообщить принятое; `None` — нового нет.
        let mut due: Option<tokio::time::Instant> = None;
        loop {
            let next = match due {
                Some(at) => tokio::time::timeout_at(at, body.next()).await.ok(),
                None => Some(body.next().await),
            };
            match next {
                Some(Some(Ok(bytes))) => {
                    if tx.send(DownloadPiece::Bytes(bytes)).await.is_err() {
                        return;
                    }
                    let now = tokio::time::Instant::now();
                    // Сплошной поток срока ожидания не истекает: проверка — и после части.
                    if now < *due.get_or_insert(now + DOWNLOAD_PROGRESS) {
                        continue;
                    }
                }
                Some(Some(Err(e))) => return eprintln!("untra: download: {}", load_error(&e).0),
                Some(None) => {
                    let _ = tx.send(DownloadPiece::End).await;
                    return;
                }
                None => {}
            }
            due = None;
            if tx.send(DownloadPiece::Progress).await.is_err() {
                return;
            }
        }
    });
    (rx, task.abort_handle())
}

/// Ответ клиента — ответ страницы.
fn convert(r: Result<FetchResponse, NetError>) -> LoadResult {
    let r = r.map_err(|e| load_error(&e))?;
    let nav = timing(r.version, r.from_cache, &r.transfer, &r.redirects);
    let body = r.body;
    head(r.status, r.status_text, r.headers, &r.url, &r.redirects, r.tainting, nav).map(|head| Response { body, ..head })
}

/// Ответ на запрос `data:` (`net::DataURL::Parse`): сеть схему не знает, статус 200 и тип из самого адреса.
fn data_response(request: &Request) -> LoadResult {
    let Some((mime, body)) = untra_page::data_url(&request.url) else {
        return Err(LoadError(format!("{}: net::ERR_INVALID_URL", request.url)));
    };
    // Fetch «data: URL processor»: тип из одних параметров — `text/plain`, пустой или без `/` — `text/plain;charset=US-ASCII`.
    let mime = match mime {
        m if m.starts_with(';') => format!("text/plain{m}"),
        m if m.split(';').next().is_some_and(|t| t.contains('/')) => m,
        _ => "text/plain;charset=US-ASCII".into(),
    };
    head(200, "OK".into(), vec![("content-type".into(), mime)], request.url.as_str(), &[], untra_net::ResponseTainting::Basic, Default::default())
        .map(|h| Response { body, ..h })
}

/// Звенья запроса — в журнал сессии ([`untra_page::NetJournal`]).
struct Journal(untra_page::NetProbe);

/// Наблюдатель запроса `reply`; журнала у страницы нет — нет и его.
fn observer(reply: &Reply) -> Option<Arc<dyn untra_net::Observer>> {
    reply.probe().map(|p| Arc::new(Journal(p)) as _)
}

impl untra_net::Observer for Journal {
    fn hop(&self, method: &str, url: &str, has_body: bool) {
        self.0.hop(method, url, has_body);
    }

    fn sent(&self, mut headers: Vec<(String, String)>, own_auth: bool) {
        if own_auth {
            untra_net::hide_authorization(&mut headers);
        }
        self.0.sent(headers);
    }

    fn received(&self, r: untra_net::Received<'_>) {
        self.0.received(net_hop(r));
    }

    fn preflight(&self, url: &str) -> Option<Arc<dyn untra_net::Observer>> {
        Some(Arc::new(Journal(self.0.preflight(url)?)))
    }

    fn end(&self, error: Option<&str>) {
        self.0.end(error);
    }
}

/// Ответ звена для журнала сессии.
pub(crate) fn net_hop(r: untra_net::Received<'_>) -> untra_page::NetHop {
    untra_page::NetHop {
        reply: untra_page::NetReply { status: r.status, status_text: r.status_text.into(), headers: r.headers.to_vec() },
        protocol: r.version.into(),
        remote: r.transfer.remote_addr.clone(),
        from_cache: r.from_cache,
        step: step_timing(r.transfer),
    }
}

/// Замеры одного звена из `Transfer`/`ResourceTiming` клиента — как есть, без пересчёта.
fn step_timing(t: &untra_net::Transfer) -> StepTiming {
    StepTiming {
        connection_reused: t.connection_reused,
        times: t.timing.as_ref().map(|r| PhaseTimes {
            request_time: r.request_time,
            dns_start: r.dns_start,
            dns_end: r.dns_end,
            connect_start: r.connect_start,
            ssl_start: r.ssl_start,
            ssl_end: r.ssl_end,
            connect_end: r.connect_end,
            send_start: r.send_start,
            send_end: r.send_end,
            receive_headers_start: r.receive_headers_start,
            receive_headers_end: r.receive_headers_end,
            receive_body_end: r.receive_body_end,
        }),
        received_bytes: t.received_bytes,
        sent_bytes: t.sent_bytes,
        encoded_body_size: t.encoded_body_size,
    }
}

/// Замеры сети ответа и его перенаправлений.
fn timing(version: String, from_cache: bool, transfer: &untra_net::Transfer, redirects: &[untra_net::Redirect]) -> ResponseTiming {
    ResponseTiming {
        version,
        from_cache,
        decoded: transfer.decoded,
        response: step_timing(transfer),
        redirects: redirects.iter().map(|r| RedirectTiming { status: r.status, headers: r.headers.clone(), step: step_timing(&r.transfer) }).collect(),
    }
}

fn head(
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    url: &str,
    redirects: &[untra_net::Redirect],
    tainting: untra_net::ResponseTainting,
    nav: ResponseTiming,
) -> LoadResult {
    let url = Url::parse(url).map_err(|e| LoadError(format!("{url}: {e}")))?;
    let redirects = redirects.iter().filter_map(|x| Url::parse(&x.url).ok()).collect();
    let tainting = match tainting {
        untra_net::ResponseTainting::Basic => Tainting::Basic,
        untra_net::ResponseTainting::Cors => Tainting::Cors,
        untra_net::ResponseTainting::Opaque => Tainting::Opaque,
    };
    Ok(Response {
        status,
        status_text,
        headers,
        body: Vec::new(),
        url,
        redirects,
        tainting,
        nav: Some(Box::new(nav)),
    })
}

/// Ответ без документа и его тело для журнала сессии; `None` — тело не прочитано или журнала нет.
struct Undocumented(Option<Vec<u8>>);

impl Undocumented {
    /// Прочитанное тело и его замеры — в ответ страницы: оттуда их берёт журнал сессии. Сама страница тело загрузки не читает.
    fn fill(self, r: &mut Response, body: &untra_net::BodyStream) {
        let Some(read) = self.0 else { return };
        r.body = read;
        if let Some(n) = &mut r.nav {
            n.response.encoded_body_size = body.encoded_body_size();
            if let Some(t) = &mut n.response.times {
                t.receive_body_end = body.receive_body_end();
            }
        }
    }
}

/// `Client::fetch_stream`; ответ без документа (загрузка, 204, 205) запоминается до того, как заголовки увидит страница (по ним она
/// прерывает переход). Тело читается целиком, только если загрузки разрешены; иначе его не ждут. Второе значение —
/// ответ без документа: тело дальше не нужно, бросок `BodyStream` рвёт соединение. `journal` — прочитанное тело вернуть в нём.
async fn fetch_keeping(
    client: &Client,
    request: FetchRequest,
    document: Option<DocumentRequest>,
    observer: Option<Arc<dyn untra_net::Observer>>,
    journal: bool,
) -> Result<(untra_net::FetchStream, Option<Undocumented>), NetError> {
    let mut s = client.fetch_stream_observed(request, observer).await.inspect_err(|e| {
        if let Some(DocumentRequest { url, names: Some((names, nav)), .. }) = &document {
            names.failed(*nav, url, e);
        }
    })?;
    if let Some(d) = &document {
        d.downloads.document.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&s.headers);
    }
    let download = attachment(&s.headers).is_some();
    let empty = download || no_document(s.status).is_some();
    if let Some(DocumentRequest { names: Some((names, nav)), .. }) = document.as_ref().filter(|_| !empty) {
        names.committed(*nav);
    }
    let kept = document.filter(|_| empty);
    let mut found = None;
    if let Some(d) = kept {
        let mut body = None;
        if download && d.downloads.allowed.load(SeqCst) {
            let mut all = Vec::new();
            while let Some(chunk) = s.body.next().await {
                all.extend(chunk?);
            }
            body = Some(all);
        }
        found = Some(Undocumented(body.clone().filter(|_| journal)));
        d.downloads.record(&d.url, &s.url, (s.status, &s.status_text), &s.headers, body);
    }
    Ok((s, found))
}

/// Потоковый ответ `fetch()`: заголовки сразу, куски тела — в `BodySink` с
/// противодавлением; отмена страницей бросает `BodyStream` (соединение рвётся).
async fn stream_fetch(client: Arc<Client>, request: FetchRequest, reply: Reply, document: Option<DocumentRequest>, track: Option<facts::Track>) {
    let mut fetch = std::pin::pin!(fetch_keeping(&client, request, document, facts::Track::observer(track.as_ref(), observer(&reply)), reply.probe().is_some()));
    let mut cancelled = std::pin::pin!(reply.cancelled());
    let r = std::future::poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        fetch.as_mut().poll(cx).map(Some)
    })
    .await;
    let (mut s, kept) = match r {
        None => return,
        Some(Err(e)) => return reply.send(Err(load_error(&e))),
        Some(Ok(s)) => s,
    };
    if let Some(t) = &track {
        t.head(&s);
    }
    if let Some(e) = no_document(s.status).filter(|_| kept.is_some()) {
        s.body.cancel();
        return reply.send(Err(e));
    }
    let nav = timing(s.version, s.from_cache, &s.transfer, &s.redirects);
    let response = head(s.status, s.status_text, s.headers, &s.url, &s.redirects, s.tainting, nav);
    let mut response = match response {
        Ok(r) => r,
        Err(e) => return reply.send(Err(e)),
    };
    if let Some(k) = kept {
        k.fill(&mut response, &s.body);
        s.body.cancel();
        return reply.send(Ok(response));
    }
    let mut sink = reply.stream(response);
    loop {
        if sink.is_cancelled() {
            break;
        }
        if !sink.has_room() {
            let mut ready = std::pin::pin!(sink.ready());
            let mut cancelled = std::pin::pin!(sink.cancelled());
            let gone = std::future::poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(true);
                }
                ready.as_mut().poll(cx).map(|_| false)
            })
            .await;
            if gone {
                break;
            }
            continue;
        }
        let next = {
            let mut next = std::pin::pin!(s.body.next());
            let mut cancelled = std::pin::pin!(sink.cancelled());
            std::future::poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                next.as_mut().poll(cx).map(Some)
            })
            .await
        };
        match next {
            None => break,
            Some(None) => {
                if let Some(t) = &track {
                    t.end(&s.body);
                }
                sink.measured(s.body.encoded_body_size(), s.body.receive_body_end());
                return sink.finish(Ok(()));
            }
            Some(Some(Ok(bytes))) => {
                if let Some(t) = &track {
                    t.chunk(&bytes, s.body.encoded_body_size());
                }
                sink.push(bytes);
            }
            Some(Some(Err(e))) => {
                sink.measured(s.body.encoded_body_size(), s.body.receive_body_end());
                return sink.finish(Err(load_error(&e)));
            }
        }
    }
    // Отмена страницей: пришедшее к этому моменту — в журнал сессии.
    sink.measured(s.body.encoded_body_size(), s.body.receive_body_end());
    s.body.cancel();
}

/// Запрос страницы — запрос сети: навигация верхнего уровня или подресурс
/// (ADR 030, 033) с методом, заголовками автора, телом, назначением, режимом,
/// учётными данными, режимом редиректа, инициатором, реферером и признаком
/// `async`/`defer`.
fn to_fetch(r: &Request) -> FetchRequest {
    let mut f = to_fetch_base(r);
    f.client_hints = r.client_hints.as_ref().map(|h| untra_net::ClientHintsPolicy {
        top: h.top.clone(),
        enabled: h.enabled.clone(),
        allow: h
            .allow
            .iter()
            .map(|a| (a.name.clone(), untra_net::HintAllowlist { all: a.all, origins: a.origins.clone() }))
            .collect(),
    });
    f.agent = r.agent.as_deref().cloned().map(Box::new);
    f
}

/// [`to_fetch`] с заголовками сессии отладчика у подресурса: они идут отдельно от заголовков страницы, запреты Fetch для
/// страницы на них не действуют (`FetchRequest::extra_headers`). `session` — пары из `r.headers`; `top` — тождество
/// документа вкладки (без вкладки — своё у каждого запроса).
fn with_session(r: &Request, session: Vec<(String, String)>, top: Option<PartitionNonce>) -> FetchRequest {
    if session.is_empty() {
        return FetchRequest { opaque_top_level: top, ..to_fetch(r) };
    }
    let mut page = r.clone();
    page.headers.retain(|h| !session.contains(h));
    let mut f = to_fetch(&page);
    f.extra_headers = session;
    f.opaque_top_level = top;
    f
}

fn to_fetch_base(r: &Request) -> FetchRequest {
    let referrer_policy = match r.referrer_policy {
        PagePolicy::NoReferrer => ReferrerPolicy::NoReferrer,
        PagePolicy::NoReferrerWhenDowngrade => ReferrerPolicy::NoReferrerWhenDowngrade,
        PagePolicy::SameOrigin => ReferrerPolicy::SameOrigin,
        PagePolicy::Origin => ReferrerPolicy::Origin,
        PagePolicy::StrictOrigin => ReferrerPolicy::StrictOrigin,
        PagePolicy::OriginWhenCrossOrigin => ReferrerPolicy::OriginWhenCrossOrigin,
        PagePolicy::StrictOriginWhenCrossOrigin => ReferrerPolicy::StrictOriginWhenCrossOrigin,
        PagePolicy::UnsafeUrl => ReferrerPolicy::UnsafeUrl,
    };
    // Навигация: метод, тело и тип тела формы — как дала страница; `Origin`
    // и смену метода на редиректе считает сеть.
    let navigation = |mut f: FetchRequest| {
        f.method = r.method.clone();
        f.body = r.body.clone();
        // Chrome: POST-навигация валидирует кэш (`UpdateLoadFlagsWithCacheFlags`
        // → `Cache-Control: max-age=0`).
        if !matches!(r.method.as_str(), "GET" | "HEAD") {
            f.cache = untra_net::CacheMode::NoCache;
        }
        // Вид перезагрузки: `LOAD_VALIDATE_CACHE` / `LOAD_BYPASS_CACHE`.
        match r.cache {
            untra_page::CacheMode::Default => {}
            untra_page::CacheMode::ValidateCache => f.cache = untra_net::CacheMode::NoCache,
            untra_page::CacheMode::BypassCache => f.cache = untra_net::CacheMode::Reload,
            untra_page::CacheMode::NoStore => f.cache = untra_net::CacheMode::NoStore,
        }
        f.user_activation = r.user_activation;
        f.navigation_content_type =
            r.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.clone());
        f.navigation_content_type_from_history = r.body_from_history;
        f
    };
    // Тип тела формы идёт своим полем (`navigation_content_type`); у GET и HEAD тела нет — `Content-Type` там только от
    // сессии отладчика.
    let bodyless = matches!(r.method.as_str(), "GET" | "HEAD");
    let extra = || r.headers.iter().filter(|(n, _)| bodyless || !n.eq_ignore_ascii_case("content-type")).cloned().collect();
    // Навигация кадра: инициатор — родитель, «site for cookies» — по предкам.
    let nested = |destination| {
        let mut f = navigation(FetchRequest::nested(
            r.url.as_str(),
            Nested {
                destination,
                initiator: r.initiator.clone().unwrap_or_else(|| "null".into()),
                referrer: r.referrer.clone(),
                referrer_policy,
                ancestors: r.ancestors.clone(),
            },
        ));
        f.extra_headers = extra();
        f
    };
    let top = || {
        let mut f = navigation(FetchRequest::navigate(r.url.as_str()));
        f.navigation_initiator = r.initiator.clone();
        f.navigation_referrer = r.referrer.clone();
        f.navigation_referrer_policy = referrer_policy;
        f.extra_headers = extra();
        f
    };
    let destination = match r.destination {
        Destination::Document => return top(),
        Destination::Iframe => return nested(FrameDestination::Iframe),
        Destination::Frame => return nested(FrameDestination::Frame),
        Destination::Script => untra_net::Destination::Script,
        Destination::Style => untra_net::Destination::Style,
        Destination::Image => untra_net::Destination::Image,
        Destination::Empty => untra_net::Destination::Empty,
        Destination::Worker => untra_net::Destination::Worker,
        Destination::Font => untra_net::Destination::Font,
        Destination::Track => untra_net::Destination::Track,
        Destination::Audio => untra_net::Destination::Audio,
        Destination::Video => untra_net::Destination::Video,
        Destination::Prefetch => untra_net::Destination::Prefetch,
        Destination::Favicon => untra_net::Destination::Favicon,
        Destination::Manifest => untra_net::Destination::Manifest,
    };
    let mode = match r.mode {
        RequestMode::Navigate => return top(),
        RequestMode::NoCors => untra_net::RequestMode::NoCors,
        RequestMode::Cors => untra_net::RequestMode::Cors,
        RequestMode::SameOrigin => untra_net::RequestMode::SameOrigin,
    };
    let credentials = match r.credentials {
        CredentialsMode::Omit => Credentials::Omit,
        CredentialsMode::SameOrigin => Credentials::SameOrigin,
        CredentialsMode::Include => Credentials::Include,
    };
    let redirect = match r.redirect {
        RedirectMode::Follow => untra_net::RedirectMode::Follow,
        RedirectMode::Error => untra_net::RedirectMode::Error,
        RedirectMode::Manual => untra_net::RedirectMode::Manual,
    };
    let mut f = FetchRequest::subresource(
        r.url.as_str(),
        Subresource {
            destination,
            mode,
            credentials,
            // Без инициатора у подресурса — непрозрачное происхождение.
            initiator: r.initiator.clone().unwrap_or_else(|| "null".into()),
            referrer: r.referrer.clone(),
            // На редиректах сеть применяет политику заново.
            referrer_policy,
            async_or_defer: r.async_or_defer,
            synchronous: r.synchronous,
            // Временно: `exempt_headers` net ещё не принимает (поле `Subresource` — за S); до этого они
            // идут заголовками автора, как раньше (preflight из-за них возможен только на переподключении).
            headers: r.headers.iter().chain(&r.exempt_headers).cloned().collect(),
            redirect,
            source: match r.source {
                RequestSource::Fetch => untra_net::RequestSource::Fetch,
                RequestSource::Xhr => untra_net::RequestSource::Xhr,
                RequestSource::Beacon => untra_net::RequestSource::Beacon,
            },
            use_cors_preflight: r.use_cors_preflight,
        },
    );
    f.method = r.method.clone();
    f.body = r.body.clone();
    // Верхний уровень страница отдаёт с подсказками: у окна — свой, у воркера — происхождение инициатора (у воркера кадра
    // это не верхний документ; долг). `file:` — `null`, как в предках навигации кадра (`Nested::ancestors`): ключи
    // документа кадра и его подресурсов совпадают.
    f.top_frame = match &r.client_hints {
        Some(h) if h.top == "file://" => Some("null".into()),
        Some(h) => Some(h.top.clone()),
        None => r.initiator.clone(),
    };
    f.cache = match r.cache {
        untra_page::CacheMode::Default => untra_net::CacheMode::Default,
        untra_page::CacheMode::ValidateCache => untra_net::CacheMode::NoCache,
        untra_page::CacheMode::BypassCache => untra_net::CacheMode::Reload,
        untra_page::CacheMode::NoStore => untra_net::CacheMode::NoStore,
    };
    f
}

/// Клиент сессии сервера (`cdp`, `mcp`) с HTTP-кэшем: на диске в каталоге сессии, без него в
/// памяти. Копия `untra_mcp::build_client` (сроки — `CONNECT_TIMEOUT`/`STEP_TIMEOUT` mcp,
/// закрытые от крейта) плюс `cache_size`.
pub(crate) fn session_client(c: untra_mcp::Config, bypass: untra_net::ProxyBypassRules) -> Result<Client, String> {
    let mut b = Client::builder(c.profile)
        .allow_private(c.allow_private)
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .max_body_bytes(untra_mcp::MAX_BODY_BYTES)
        .cache_size(if c.session.is_some() { untra_net::CACHE_DISK_BYTES } else { untra_net::CACHE_MEMORY_BYTES });
    if let Some(p) = c.ca_pem {
        b = b.ca_pem(p);
    }
    for r in c.resolve {
        b = b.resolve(r);
    }
    if let Some(p) = c.proxy {
        b = b.proxy(p).proxy_bypass(bypass);
    }
    if let Some(d) = c.session {
        b = b.session_dir(d);
    }
    b.build().map_err(|e| e.to_string())
}

/// Тело — потоком: `fetch()`, маяк и медиа (страница берёт начало тела и отменяет загрузку).
fn streams(request: &Request) -> bool {
    matches!(request.source, RequestSource::Fetch | RequestSource::Beacon) || matches!(request.destination, Destination::Audio | Destination::Video)
}

/// `f`, если `cancel` не завершится раньше; иначе `None`.
pub(crate) async fn unless<T>(f: impl Future<Output = T>, cancel: impl Future<Output = ()>) -> Option<T> {
    let mut f = std::pin::pin!(f);
    let mut cancel = std::pin::pin!(cancel);
    std::future::poll_fn(|cx| {
        if cancel.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        f.as_mut().poll(cx).map(Some)
    })
    .await
}

/// Исход запроса процесса движка (ADR 070 `Fetch`): брокер пересылает его кадрами.
/// Поток (`head`, `chunk`…, `end`) — у тех же запросов, что у [`NetLoader`], прочие — `result`.
#[cfg(unix)]
pub(crate) trait RemoteReply: Send + 'static {
    /// Готовность каждого исхода — когда его можно отдать дальше (противодавление).
    fn result(&self, r: LoadResult) -> impl Future<Output = ()> + Send;
    fn head(&self, head: Response) -> impl Future<Output = ()> + Send;
    /// Кусок тела и сырые байты тела, прочитанные к нему (отмену страница движка брокера не ждёт, итог нужен до неё); готовность —
    /// когда его можно отдать дальше (противодавление).
    fn chunk(&self, bytes: Vec<u8>, encoded: Option<u64>) -> impl Future<Output = ()> + Send;
    /// Конец тела с его итогами ([`untra_page::BodySink::measured`]).
    fn end(&self, r: Result<(), LoadError>, encoded_body_size: Option<u64>, receive_body_end: f64);
}

#[cfg(unix)]
impl NetLoader {
    /// Запрос движка на потоке сети брокера; `cancel` — отмена страницей движка (и во время
    /// ожидания места для исхода); `names` — отказ имени страницы; `observer` — звенья для журнала сессии.
    pub(crate) fn start_remote(&self, request: Request, session: Vec<(String, String)>, out: impl RemoteReply, cancel: Stop, names: Option<&Arc<NameSlot>>, observer: Option<Arc<dyn untra_net::Observer>>) {
        let client = self.client.clone();
        let document = self.document(&request, names);
        let track = facts::Track::new(names, &request);
        let journal = observer.is_some();
        let observer = facts::Track::observer(track.as_ref(), observer);
        if request.url.scheme() == "data" {
            if let Some(DocumentRequest { names: Some((names, nav)), .. }) = &document {
                names.committed(*nav);
            }
            self.handle.spawn(async move {
                unless(out.result(data_response(&request)), cancel).await;
            });
            return;
        }
        let streamed = streams(&request);
        let request = with_session(&request, session, names.map(|n| n.opaque_top()));
        if !streamed {
            self.handle.spawn(async move {
                if let Some(r) = unless(client.fetch_observed(request, observer), cancel.clone()).await {
                    if let (Some(t), Ok(r)) = (&track, &r) {
                        t.whole(r);
                    }
                    unless(out.result(convert(r)), cancel).await;
                }
            });
            return;
        }
        self.handle.spawn(async move {
            let (mut s, kept) = match unless(fetch_keeping(&client, request, document, observer, journal), cancel.clone()).await {
                None => return,
                Some(Err(e)) => {
                    unless(out.result(Err(load_error(&e))), cancel).await;
                    return;
                }
                Some(Ok(s)) => s,
            };
            if let Some(t) = &track {
                t.head(&s);
            }
            if let Some(e) = no_document(s.status).filter(|_| kept.is_some()) {
                s.body.cancel();
                unless(out.result(Err(e)), cancel).await;
                return;
            }
            let nav = timing(s.version, s.from_cache, &s.transfer, &s.redirects);
            let sent = match (head(s.status, s.status_text, s.headers, &s.url, &s.redirects, s.tainting, nav), kept) {
                (Ok(mut r), Some(k)) => {
                    k.fill(&mut r, &s.body);
                    s.body.cancel();
                    unless(out.result(Ok(r)), cancel).await;
                    return;
                }
                (Ok(r), None) => unless(out.head(r), cancel.clone()).await,
                (Err(e), _) => {
                    unless(out.result(Err(e)), cancel).await;
                    return;
                }
            };
            if sent.is_none() {
                return s.body.cancel();
            }
            loop {
                match unless(s.body.next(), cancel.clone()).await {
                    None => return s.body.cancel(),
                    Some(None) => {
                        if let Some(t) = &track {
                            t.end(&s.body);
                        }
                        return out.end(Ok(()), s.body.encoded_body_size(), s.body.receive_body_end());
                    }
                    Some(Some(Ok(bytes))) => {
                        if let Some(t) = &track {
                            t.chunk(&bytes, s.body.encoded_body_size());
                        }
                        if unless(out.chunk(bytes, s.body.encoded_body_size()), cancel.clone()).await.is_none() {
                            return s.body.cancel();
                        }
                    }
                    Some(Some(Err(e))) => {
                        return out.end(Err(load_error(&e)), s.body.encoded_body_size(), s.body.receive_body_end());
                    }
                }
            }
        });
    }
}

/// Получатель событий соединения WebSocket (последнее — `Fail` или `Drop`); готовность —
/// когда следующее можно отдать дальше (противодавление).
pub(crate) trait WebSocketOut: Send + 'static {
    fn event(&self, e: WebSocketEvent) -> impl Future<Output = ()> + Send;

    /// Сообщение, занимающее место `held` в очереди соединения до разбора страницей. Возвращённое место освободит
    /// команда `Consumed` получателя; `None` — получатель освободит его сам.
    fn message(&self, e: WebSocketEvent, held: untra_net::WsHeld) -> impl Future<Output = Option<untra_net::WsHeld>> + Send {
        let sent = self.event(e);
        async move {
            sent.await;
            Some(held)
        }
    }

    /// Рукопожатие принято: заголовки запроса и ответа (до `Open`); по умолчанию никому не нужны.
    fn handshake(&self, _h: WsShake) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Ответ рукопожатия не принят (до `Fail`). Отладчику Chrome показывает только запрос: статус 0 — ответа нет.
    fn refused(&self, h: WsShake) -> impl Future<Output = ()> + Send
    where
        Self: Sync,
    {
        self.handshake(h.unanswered())
    }
}

/// Получатель `out`, чьи события пишутся и в журнал сессии ([`untra_page::NetSocket`]).
struct Recorded<O> {
    out: O,
    journal: Option<untra_page::NetSocket>,
}

impl<O: WebSocketOut + Sync> WebSocketOut for Recorded<O> {
    async fn event(&self, e: WebSocketEvent) {
        if let Some(j) = &self.journal {
            j.received(&e);
        }
        self.out.event(e).await;
    }

    async fn message(&self, e: WebSocketEvent, held: untra_net::WsHeld) -> Option<untra_net::WsHeld> {
        if let Some(j) = &self.journal {
            j.received(&e);
        }
        self.out.message(e, held).await
    }

    async fn handshake(&self, h: WsShake) {
        if let Some(j) = &self.journal {
            j.handshake(&h.request, h.status, &h.status_text, &h.response);
        }
        self.out.handshake(h).await;
    }

    async fn refused(&self, h: WsShake) {
        if let Some(j) = &self.journal {
            j.handshake(&h.request, h.status, &h.status_text, &h.response);
        }
        self.out.refused(h).await;
    }
}

/// Заголовки принятого рукопожатия WebSocket для `Network.webSocket*`.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct WsShake {
    pub request: Vec<(String, String)>,
    pub status: u16,
    pub status_text: String,
    pub response: Vec<(String, String)>,
}

impl WsShake {
    pub(crate) fn unanswered(self) -> WsShake {
        WsShake { request: self.request, ..WsShake::default() }
    }
}

impl WebSocketOut for WebSocketEvents {
    async fn event(&self, e: WebSocketEvent) {
        self.send(e);
    }

    async fn message(&self, e: WebSocketEvent, held: untra_net::WsHeld) -> Option<untra_net::WsHeld> {
        self.send_with(e, move || drop(held));
        None
    }
}

/// Шаг пересылки открытого соединения.
enum WsStep {
    Command(WebSocketCommand),
    /// Команды брошены: разрыв.
    Gone,
    Event(Option<(untra_net::WsEvent, untra_net::WsHeld)>),
}

/// Команда соединению; `None` — подтверждение разбора, сети оно не касается.
fn ws_command(c: WebSocketCommand) -> Option<untra_net::WsCommand> {
    Some(match c {
        WebSocketCommand::Text(t) => untra_net::WsCommand::Text(t),
        WebSocketCommand::Binary(b) => untra_net::WsCommand::Binary(b),
        WebSocketCommand::Close { code, reason } => untra_net::WsCommand::Close { code, reason },
        WebSocketCommand::Consumed(_) => return None,
    })
}

fn ws_event(e: untra_net::WsEvent) -> WebSocketEvent {
    use untra_net::WsEvent as E;
    match e {
        E::Text(t) => WebSocketEvent::Text(t),
        E::Binary(b) => WebSocketEvent::Binary(b),
        E::Sent(n) => WebSocketEvent::Sent(n),
        E::ClosingHandshake => WebSocketEvent::ClosingHandshake,
        E::Fail(m) => WebSocketEvent::Fail(m),
        E::Drop { was_clean, code, reason } => WebSocketEvent::Drop { was_clean, code, reason },
    }
}

impl NetLoader {
    /// Соединение WebSocket на потоке сети через клиент загрузчика (пул, прокси, TLS-профиль):
    /// команды страницы — из `commands` (закрыт — разрыв, до конца рукопожатия — отмена),
    /// события — в `out`.
    #[cfg(unix)]
    pub(crate) fn websocket_remote(
        &self,
        request: WebSocketRequest,
        extra_headers: Vec<(String, String)>,
        commands: tokio::sync::mpsc::UnboundedReceiver<WebSocketCommand>,
        out: impl WebSocketOut + Sync,
    ) {
        self.websocket_as(request, extra_headers, None, commands, out);
    }

    /// [`NetLoader::websocket_remote`] документа с тождеством непрозрачного источника `opaque_top_level`.
    fn websocket_as(
        &self,
        request: WebSocketRequest,
        extra_headers: Vec<(String, String)>,
        opaque_top_level: Option<PartitionNonce>,
        mut commands: tokio::sync::mpsc::UnboundedReceiver<WebSocketCommand>,
        out: impl WebSocketOut + Sync,
    ) {
        let out = Recorded { out, journal: untra_page::NetSocket::current() };
        let client = self.client.clone();
        self.handle.spawn(async move {
            let req = untra_net::WebSocketRequest {
                url: request.url,
                origin: request.origin,
                top_frame: request.top_frame,
                protocols: request.protocols,
                opaque_top_level,
                extra_headers,
                agent: request.agent.as_deref().cloned().map(Box::new),
            };
            // Команды до конца рукопожатия (объект их не шлёт в `CONNECTING`) — следом за ним.
            let mut early = Vec::new();
            let mut refused = None;
            let r = {
                let mut connect = std::pin::pin!(client.websocket_traced(req, &mut refused));
                std::future::poll_fn(|cx| {
                    loop {
                        match commands.poll_recv(cx) {
                            Poll::Ready(Some(c)) => early.push(c),
                            Poll::Ready(None) => return Poll::Ready(None),
                            Poll::Pending => break,
                        }
                    }
                    connect.as_mut().poll(cx).map(Some)
                })
                .await
            };
            let conn = match r {
                None => return,
                Some(Err(e)) => {
                    if let Some(r) = refused {
                        out.refused(WsShake { request: r.request_headers, status: r.response_status, status_text: r.response_status_text, response: r.response_headers }).await;
                    }
                    return out.event(WebSocketEvent::Fail(e.websocket_failure())).await;
                }
                Some(Ok(c)) => c,
            };
            out.handshake(WsShake {
                request: conn.request_headers,
                status: conn.response_status,
                status_text: conn.response_status_text,
                response: conn.response_headers,
            })
            .await;
            out.event(WebSocketEvent::Open { protocol: conn.protocol, extensions: conn.extensions }).await;
            let (to_net, mut events) = (conn.commands, conn.events);
            for c in early.into_iter().filter_map(ws_command) {
                let _ = to_net.send(c);
            }
            // Места сообщений, отданных другому процессу и ещё не разобранных страницей, по порядку.
            let mut unread = std::collections::VecDeque::new();
            loop {
                let step = std::future::poll_fn(|cx| {
                    match commands.poll_recv(cx) {
                        Poll::Ready(Some(c)) => return Poll::Ready(WsStep::Command(c)),
                        Poll::Ready(None) => return Poll::Ready(WsStep::Gone),
                        Poll::Pending => {}
                    }
                    events.poll_held(cx).map(WsStep::Event)
                })
                .await;
                match step {
                    // Процесс страницы не доверенный: подтверждение сверх отданного ничего не освобождает.
                    WsStep::Command(WebSocketCommand::Consumed(n)) => {
                        unread.drain(..unread.len().min(n as usize));
                    }
                    WsStep::Command(c) => {
                        if let Some(c) = ws_command(c) {
                            let _ = to_net.send(c);
                        }
                    }
                    WsStep::Gone => return,
                    WsStep::Event(Some((e @ (untra_net::WsEvent::Text(_) | untra_net::WsEvent::Binary(_)), held))) => {
                        unread.extend(out.message(ws_event(e), held).await);
                    }
                    WsStep::Event(Some((e, _))) => {
                        let e = ws_event(e);
                        let last = matches!(e, WebSocketEvent::Fail(_) | WebSocketEvent::Drop { .. });
                        out.event(e).await;
                        if last {
                            return;
                        }
                    }
                    // Задача соединения кончилась без исхода: закрытие без Close (1006).
                    WsStep::Event(None) => {
                        return out.event(WebSocketEvent::Drop { was_clean: false, code: 1006, reason: String::new() }).await;
                    }
                }
            }
        });
    }
}

impl NetLoader {
    /// Блокирующая работа `work` (чтение файла) вне потока страницы: пул `spawn_blocking` рантайма сети; отмена
    /// запроса страницей бросает её без ответа (остановка рантайма такую задачу не ждёт).
    pub(crate) fn off_thread(&self, reply: Reply, work: impl FnOnce() -> LoadResult + Send + 'static) {
        self.handle.spawn(async move {
            if reply.is_cancelled() {
                return;
            }
            let mut read = tokio::task::spawn_blocking(work);
            let mut cancelled = std::pin::pin!(reply.cancelled());
            let r = std::future::poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                std::pin::Pin::new(&mut read).poll(cx).map(Some)
            })
            .await;
            // Паника чтения — ошибка сети, а не отмена; отмена — ответ не нужен.
            match r {
                Some(Ok(r)) => reply.send(r),
                Some(Err(e)) if e.is_panic() => reply.send(Err(LoadError("net::ERR_FAILED".into()))),
                _ => {}
            }
        });
    }
}

impl ResourceLoader for NetLoader {
    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        self.websocket_in(request, events, None)
    }

    fn start(&self, request: Request, reply: Reply) {
        self.start_in(request, reply, None);
    }
}

impl NetLoader {
    /// Соединение — задача рантайма потока сети ([`NetLoader::websocket_as`]); `top` — тождество документа вкладки.
    fn websocket_in(&self, request: WebSocketRequest, events: WebSocketEvents, top: Option<PartitionNonce>) -> WebSocketCommands {
        // Страница под `untra cdp` с `Network.enable`: соединение попадает в журнал `Network.webSocket*`.
        if let Some(tap) = crate::cdpws::Tap::current() {
            let id = tap.created(&request.url);
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let extra = tap.headers();
            self.websocket_as(request, extra, top, rx, crate::cdpws::TapOut { events, tap: tap.clone(), id });
            // Порядок полей: запись о конце соединения — до закрытия канала, по которому кончается задача сети.
            let socket = (crate::cdpws::TapSocket { tap, id }, tx);
            return Box::new(move |c| {
                let (page, tx) = &socket;
                page.tap.sent(page.id, &c);
                let _ = tx.send(c);
            });
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.websocket_as(request, crate::cdpws::Tap::worker_headers(), top, rx, events);
        Box::new(move |c| {
            let _ = tx.send(c);
        })
    }

    /// Запрос документа верхнего окна (не кадра) начинает навигацию вкладки `names`.
    fn document(&self, request: &Request, names: Option<&Arc<NameSlot>>) -> Option<DocumentRequest> {
        matches!(request.destination, Destination::Document).then(|| DocumentRequest {
            url: request.url.to_string(),
            downloads: self.downloads.clone(),
            names: names.map(|n| (n.clone(), n.begin())),
        })
    }

    /// Запрос — задача рантайма потока сети; задачи начинаются в порядке
    /// `start` (рантайм `current_thread`, очередь FIFO). Отмена страницей
    /// бросает запрос, ручка отбрасывается без ответа. `names` — отказ имени вкладки.
    fn start_in(&self, request: Request, reply: Reply, names: Option<&Arc<NameSlot>>) {
        if request.url.scheme() == "data" {
            if let Some(DocumentRequest { names: Some((names, nav)), .. }) = self.document(&request, names) {
                names.committed(nav);
            }
            reply.send(data_response(&request));
            return;
        }
        let session = crate::cdpws::take_session(&request);
        let client = self.client.clone();
        let document = self.document(&request, names);
        let track = facts::Track::new(names, &request);
        let streamed = streams(&request);
        let request = with_session(&request, session, names.map(|n| n.opaque_top()));
        if streamed {
            self.handle.spawn(stream_fetch(client, request, reply, document, track));
            return;
        }
        self.handle.spawn(async move {
            let mut fetch = std::pin::pin!(client.fetch_observed(request, facts::Track::observer(track.as_ref(), observer(&reply))));
            let mut cancelled = std::pin::pin!(reply.cancelled());
            let r = std::future::poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                fetch.as_mut().poll(cx).map(Some)
            })
            .await;
            if let Some(r) = r {
                if let (Some(t), Ok(r)) = (&track, &r) {
                    t.whole(r);
                }
                reply.send(convert(r));
            }
        });
    }
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../net/tests/it/common/www.rs"]
pub(crate) mod www;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn data_url_responses() {
        let parse = |u: &str| data_response(&untra_page::Request::navigation(untra_page::Url::parse(u).unwrap())).map(|r| (r.headers[0].1.clone(), r.body));
        let ok = |mime: &str, body: &[u8]| Ok((mime.to_string(), body.to_vec()));
        let invalid = |u: &str| Err(LoadError(format!("{u}: net::ERR_INVALID_URL")));
        assert_eq!(parse("data:text/html,<b>%31</b>#f"), ok("text/html", b"<b>1</b>"));
        assert_eq!(parse("data:,hi"), ok("text/plain;charset=US-ASCII", b"hi"));
        assert_eq!(parse("data:text/plain;charset=utf-8;base64,aGk="), ok("text/plain;charset=utf-8", b"hi"));
        assert_eq!(parse("data:;charset=utf-8,hi"), ok("text/plain;charset=utf-8", b"hi"));
        assert_eq!(parse("data:text/html"), invalid("data:text/html"));
        assert_eq!(parse("data:;base64,!!"), invalid("data:;base64,!!"));
        assert_eq!(parse("data:;base64,aGk_"), invalid("data:;base64,aGk_"));
    }

    #[test]
    fn hostile_download_names() {
        let f = |n: &str| safe_filename(n, None, false);
        for (name, safe) in [
            ("..", "download"), ("", "download"), ("/", "download"), ("\\", "download"), ("...", "download"),
            ("C:x.dll", "C_x.dll"), ("..\\..\\x", "_.._x"), ("/etc/passwd", "_etc_passwd"),
            ("CON", "_CON"), ("nul.tar.gz", "_nul.tar.gz"), ("com1.txt", "_com1.txt"), ("desktop.ini", "_desktop.ini"),
            ("a<b>c|d?e*f\"g\u{1}h", "a_b_c_d_e_f_g_h"), ("x.txt. .", "x.txt___"), ("~a", "_a"), (".bashrc", "bashrc"), ("com10", "com10"),
            // `IsShellIntegratedExtension` (`filename_util_internal.cc:155`).
            ("a.lnk", "a.download"), ("a.URL", "a.download"), ("a.scf", "a.download"), ("x.exe.local", "x.exe.download"), ("a.{0b-c}", "a.download"),
            ("CON.lnk", "_CON.download"), ("a.lnk.txt", "a.lnk.txt"), ("lnk", "lnk"), ("a.lnk ", "a.lnk_"),
        ] {
            assert_eq!(f(name), safe, "{name:?}");
        }
    }

    #[test]
    fn download_filename_like_chrome() {
        let f = |d: &str| suggested_filename(Some(d), "http://h/dir/path.bin?x=1");
        assert_eq!(f("attachment; filename=\"x.bin\""), "x.bin");
        assert_eq!(f("attachment; filename=x.bin"), "x.bin");
        assert_eq!(f("attachment; filename=\"a;b\\\"c.txt\""), "a;b_c.txt");
        assert_eq!(f("attachment; filename=\"old.bin\"; filename*=UTF-8''%D0%B0%20b.bin"), "а b.bin");
        assert_eq!(f("attachment; filename*=iso-8859-1''%E9.txt"), "é.txt");
        assert_eq!(f("attachment; filename=\"../a/b.bin\""), "_a_b.bin");
        assert_eq!(f("attachment; filename=\"x.lnk\""), "x.download");
        assert_eq!(f("attachment; filename*=UTF-8''..%2F..%2Fx.Url"), "_.._x.download");
        assert_eq!(f("attachment"), "path.bin");
        for (url, name) in [
            ("http://h/dl", "dl"), ("http://h/", "download"), ("about:blank", "download"), ("http://h/a%20b.txt", "a b.txt"),
            ("http://h/%D0%B0.txt", "а.txt"), ("http://h/a.txt;v=1", "a.txt"), ("http://h/100%.txt", "100%.txt"), ("http://h/a%2", "a%2"),
            ("http://h/%2e%2e%2fx", "_x"), ("http://h/%2E%2E%5C%2e%2e%5cx", "_.._x"), ("http://h/a%00b", "a_b"), ("http://h/%2fetc%2fpasswd", "_etc_passwd"),
        ] {
            assert_eq!(suggested_filename(None, url), name, "{url}");
        }
    }

    #[test]
    fn link_filename_like_chrome() {
        let blob = "blob:http://h/0a1b2c3d-0000-4000-8000-000000000000";
        for (download, url, mime, name) in [
            (Some("../a/b:c*?.txt"), "data:,x", Some(""), "_a_b_c__.txt"),
            (None, "data:text/csv,x", Some("text/csv"), "download.csv"),
            (None, blob, Some(""), "0a1b2c3d-0000-4000-8000-000000000000.txt"),
            (Some("a"), blob, Some("Application/JSON;v=1"), "a.json"),
            (Some("c"), blob, Some("application/x-unknown-thing"), "c"),
            (Some("c"), blob, Some("application/octet-stream"), "c"),
            (Some("d.txt"), blob, Some("application/json"), "d.txt"),
            (Some("n"), blob, None, "n"),
        ] {
            assert_eq!(link_filename(None, download, url, mime), name);
        }
        // Ответ http: имя из `Content-Disposition` сильнее атрибута (съёмка 157), без имени в нём — атрибут, затем адрес.
        let http = |disposition, download| link_filename(disposition, download, "http://h/dir/path?x=1", Some("text/plain"));
        assert_eq!(http(Some("attachment; filename=\"header.bin\""), Some("attr.bin")), "header.bin");
        // Имя из `Content-Disposition` расширения по типу не получает (`filename_util_internal.cc:296-302`).
        assert_eq!(http(Some("attachment; filename=\"../h\""), Some("attr.bin")), "_h");
        assert_eq!(http(Some("attachment"), Some("attr.bin")), "attr.bin");
        assert_eq!(http(Some("attachment; filename=\"\""), Some("attr.bin")), "attr.bin");
        assert_eq!(http(Some("attachment"), None), "path.txt");
        assert_eq!(http(None, None), "path.txt");
        assert_eq!(http(None, Some("a.php")), "a.php");
    }

    /// Адрес с `?`, в том числе пустым: расширение меняется по типу (`filename_util_internal.cc:146, 295`).
    #[test]
    fn query_url_takes_the_extension_of_the_type() {
        for (file, mime, name) in [
            ("a.php?", "application/pdf", "a.pdf"),
            ("a.php?x=1", "text/html; charset=utf-8", "a.html"),
            ("a.php", "application/pdf", "a.php"),
            ("a.php#?", "application/pdf", "a.php"),
            ("a.jpg?", "image/jpeg", "a.jpg"),
            ("a.pjp?", "image/jpeg", "a.pjp"),
            ("a.JPG?", "image/jpeg", "a.jpeg"),
            ("a.tar.gz?", "application/gzip", "a.tar.gz"),
            ("a.tar.gz?", "application/zip", "a.zip"),
            ("a.b.php?", "application/zip", "a.b.zip"),
            ("a.user.js?", "text/plain", "a.txt"),
            ("a.php?", "application/octet-stream", "a.php"),
            ("a.php?", "application/x-unknown-thing", "a.php"),
            ("a.lnk?", "application/octet-stream", "a.download"),
            ("?x", "application/pdf", "download.pdf"),
        ] {
            assert_eq!(link_filename(None, None, &format!("http://h/{file}"), Some(mime)), name, "{file} {mime}");
        }
    }

    /// Текст отказа прокси содержит URL прокси с паролем: имя ошибки Chrome сохраняется, пароль — нет.
    #[test]
    fn proxy_error_text_drops_password() {
        let raw = "connect to http://user:p)a>\"s'@127.0.0.1:1/ failed";
        for e in [NetError::ProxyConnectionFailed(raw.into()), NetError::SocksConnectionFailed(raw.into()), NetError::TunnelConnectionFailed(raw.into())] {
            assert!(e.to_string().contains("p)a>"), "тест не содержателен: {e}");
            let m = load_error(&e).0;
            assert!(m.starts_with("net::ERR_") && m.contains("127.0.0.1:1") && m.contains("***@") && !m.contains("user:"), "{m}");
            assert!(!m.contains("p)a>") && !m.contains("s'@"), "{m}");
        }
    }

    /// HTTP/1.1 на 127.0.0.1: на каждый запрос — `Set-Cookie: n<номер>=1` и
    /// заголовок `Cookie` запроса в теле.
    fn server() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (i, conn) in l.incoming().enumerate() {
                let Ok(mut s) = conn else { continue };
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_string();
                let cookie = head
                    .lines()
                    .find_map(|l| l.strip_prefix("cookie: ").or_else(|| l.strip_prefix("Cookie: ")))
                    .unwrap_or("")
                    .to_string();
                let r = format!(
                    "HTTP/1.1 200 OK\r\nSet-Cookie: n{i}=1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{cookie}",
                    cookie.len()
                );
                let _ = s.write_all(r.as_bytes());
            }
        });
        port
    }

    /// `document.cookie` поверх клиента загрузчика видит `Set-Cookie` его
    /// запросов, а запись из документа уходит в следующий запрос.
    #[test]
    fn document_cookies_share_loader_jar() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = NetLoader::start(Client::builder(profile).allow_private(true)).unwrap();
        let store = loader.cookie_store();
        let port = server();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let fetch = |u: &Url| {
            let r = loader.handle.block_on(loader.client.fetch(FetchRequest::navigate(u.as_str()))).unwrap();
            String::from_utf8(r.body).unwrap()
        };
        assert_eq!(fetch(&url), "");
        assert_eq!(store.cookies_for_document(&url), "n0=1");
        store.set_from_document(&url, "doc=2");
        store.set_from_document(&url, "bad=1; HttpOnly");
        assert_eq!(fetch(&url), "n0=1; doc=2");
        assert_eq!(store.cookies_for_document(&url), "n0=1; doc=2; n1=1");
    }

    /// HTTP/1.1 на 127.0.0.1: `/a` перенаправляет на `/b`, `/b` отвечает `200 OK` не сразу.
    fn timing_server() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { continue };
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let r = if data.starts_with(b"GET /a ") {
                    "HTTP/1.1 302 Found\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = s.write_all(r.as_bytes());
            }
        });
        port
    }

    /// Настоящая загрузка с локального сервера: загрузчик отдаёт странице замеры сети итогового
    /// ответа и перенаправления как есть — этапы соединения идут по порядку.
    #[test]
    fn response_carries_network_timing() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = NetLoader::start(Client::builder(profile).allow_private(true)).unwrap();
        let port = timing_server();
        let url = format!("http://127.0.0.1:{port}/a");
        let r = convert(loader.handle.block_on(loader.client.fetch(FetchRequest::navigate(&url)))).unwrap();
        assert_eq!((r.status, r.redirects.len()), (200, 1));
        let nav = r.nav.expect("замеры сети");
        assert_eq!((nav.version.as_str(), nav.from_cache, nav.redirects.len(), nav.redirects[0].status), ("HTTP/1.1", false, 1, 302));
        let first = nav.redirects[0].step.times.expect("времена перенаправления");
        let last = nav.response.times.expect("времена ответа");
        assert!(!nav.response.connection_reused && last.request_time > first.request_time);
        for t in [first, last] {
            // Адрес без DNS и открытый HTTP: этапов имени и TLS нет; соединение → запрос → заголовки.
            assert!(t.dns_start < 0.0 && t.ssl_start < 0.0, "{t:?}");
            assert!(t.connect_start >= 0.0 && t.connect_end >= t.connect_start, "{t:?}");
            assert!(t.send_start >= t.connect_end && t.receive_headers_start >= t.send_start, "{t:?}");
            assert!(t.receive_headers_end >= t.receive_headers_start, "{t:?}");
        }
        // Ответ шёл не меньше паузы сервера.
        assert!(last.receive_headers_start - last.send_start >= 15.0, "{last:?}");
        assert!(last.request_time >= first.request_time + first.receive_headers_end / 1000.0, "{first:?} {last:?}");
    }

    /// HTTP/1.1 на 127.0.0.1: отвечает `200 OK` с `Access-Control-Allow-Origin: *`,
    /// закрытым `X-Hidden` и запросом (строки заголовка и тело) в теле.
    fn echo_server() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { continue };
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                let head_len = loop {
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break data.len(),
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&data[..head_len]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse().unwrap_or(0)))
                    .unwrap_or(0);
                while data.len() < head_len + len {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let r = format!(
                    "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nX-Hidden: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = s.write_all(r.as_bytes());
                let _ = s.write_all(&data);
            }
        });
        port
    }

    /// Запрос `fetch()` (ADR 033) уходит подресурсом без назначения: метод, заголовки
    /// автора, тело, режим `cors`; ответ — статусная строка и tainting `cors`.
    #[test]
    fn fetch_request_goes_as_cors_subresource() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = NetLoader::start(Client::builder(profile).allow_private(true)).unwrap();
        let port = echo_server();
        let request = Request {
            url: Url::parse(&format!("http://127.0.0.1:{port}/x")).unwrap(),
            method: "POST".into(),
            headers: vec![("Content-Language".into(), "ru".into()), ("Cookie".into(), "no".into())],
            body: Some(b"ab".to_vec()),
            destination: Destination::Empty,
            mode: RequestMode::Cors,
            referrer: Some("http://localhost:1/".into()),
            initiator: Some("http://localhost:1".into()),
            credentials: CredentialsMode::Omit,
            redirect: RedirectMode::Follow,
            async_or_defer: false,
            synchronous: false,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
            agent: None,
            exempt_headers: Vec::new(),
            referrer_policy: Default::default(),
            ancestors: Vec::new(),
            user_activation: false,
            body_from_history: false,
            downloads_sandboxed: false,
            cache: Default::default(),
            client_hints: None,
        };
        let r = convert(loader.handle.block_on(loader.client.fetch(to_fetch(&request)))).unwrap();
        assert_eq!((r.status, r.status_text.as_str(), r.tainting), (200, "OK", Tainting::Cors));
        let echo = String::from_utf8(r.body).unwrap().to_ascii_lowercase();
        assert!(echo.starts_with("post /x http/1.1\r\n"), "{echo}");
        for line in ["content-language: ru", "content-length: 2", "sec-fetch-dest: empty", "sec-fetch-mode: cors", "origin: http://localhost:1"] {
            assert!(echo.contains(&format!("\r\n{line}\r\n")), "{line}: {echo}");
        }
        assert!(!echo.contains("cookie"), "{echo}");
        assert!(echo.ends_with("\r\n\r\nab"), "{echo}");
    }

    /// Назначения шрифта, дорожки, медиа и `prefetch` доходят до сети: `sec-fetch-dest` каждого
    /// вида; медиа — `range: bytes=0-` и `accept-encoding: identity`, `prefetch` —
    /// `sec-purpose: prefetch`.
    #[test]
    fn media_font_track_prefetch_headers() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = NetLoader::start(Client::builder(profile).allow_private(true)).unwrap();
        let port = echo_server();
        let cases = [
            (Destination::Font, "font"),
            (Destination::Track, "track"),
            (Destination::Audio, "audio"),
            (Destination::Video, "video"),
            (Destination::Prefetch, "empty"),
        ];
        for (destination, dest) in cases {
            let request = Request {
                url: Url::parse(&format!("http://127.0.0.1:{port}/m")).unwrap(),
                method: "GET".into(),
                headers: Vec::new(),
                body: None,
                destination,
                mode: RequestMode::NoCors,
                referrer: Some(format!("http://127.0.0.1:{port}/")),
                initiator: Some(format!("http://127.0.0.1:{port}")),
                credentials: CredentialsMode::Include,
                redirect: RedirectMode::Follow,
                async_or_defer: false,
                synchronous: false,
                source: RequestSource::Fetch,
                use_cors_preflight: false,
                agent: None,
                exempt_headers: Vec::new(),
                referrer_policy: Default::default(),
                ancestors: Vec::new(),
                user_activation: false,
                body_from_history: false,
                downloads_sandboxed: false,
                cache: Default::default(),
                client_hints: None,
            };
            let r = convert(loader.handle.block_on(loader.client.fetch(to_fetch(&request)))).unwrap();
            let echo = String::from_utf8(r.body).unwrap().to_ascii_lowercase();
            assert!(echo.starts_with("get /m http/1.1\r\n"), "{echo}");
            let has = |line: &str| echo.contains(&format!("\r\n{line}\r\n"));
            assert!(has(&format!("sec-fetch-dest: {dest}")), "{dest}: {echo}");
            assert!(has("sec-fetch-mode: no-cors"), "{dest}: {echo}");
            let media = matches!(destination, Destination::Audio | Destination::Video);
            assert_eq!(has("range: bytes=0-"), media, "{dest}: {echo}");
            assert_eq!(has("accept-encoding: identity"), media, "{dest}: {echo}");
            assert_eq!(has("sec-purpose: prefetch"), destination == Destination::Prefetch, "{dest}: {echo}");
        }
    }

    /// Сервер: `/r/<код>` — редирект с этим кодом на `/b`, остальное — эхо запроса.
    fn redirect_server() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let mut b = [0u8; 4096];
                let mut data = Vec::new();
                let head_len = loop {
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break data.len(),
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&data[..head_len]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse().unwrap_or(0)))
                    .unwrap_or(0);
                while data.len() < head_len + len {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                if let Some(code) = path.strip_prefix("/r/") {
                    let r = format!("HTTP/1.1 {code} X\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = s.write_all(r.as_bytes());
                } else {
                    let r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len());
                    let _ = s.write_all(r.as_bytes());
                    let _ = s.write_all(&data);
                }
            }
        });
        port
    }

    fn form_post(url: String, destination: Destination) -> Request {
        Request {
            url: Url::parse(&url).unwrap(),
            method: "POST".into(),
            headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
            body: Some(b"a=1&b=2".to_vec()),
            destination,
            mode: RequestMode::Navigate,
            referrer: Some("http://localhost:1/form".into()),
            initiator: Some("http://localhost:1".into()),
            credentials: CredentialsMode::Include,
            redirect: RedirectMode::Follow,
            async_or_defer: false,
            synchronous: false,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
            agent: None,
            exempt_headers: Vec::new(),
            referrer_policy: Default::default(),
            ancestors: vec!["http://localhost:1".into()],
            user_activation: false,
            body_from_history: false,
            downloads_sandboxed: false,
            cache: Default::default(),
            client_hints: None,
        }
    }

    fn navigate_echo(req: Request) -> String {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = NetLoader::start(Client::builder(profile).allow_private(true)).unwrap();
        let r = convert(loader.handle.block_on(loader.client.fetch(to_fetch(&req)))).unwrap();
        String::from_utf8(r.body).unwrap().to_ascii_lowercase()
    }

    /// Отказы вкладок одного контекста с одним адресом не вытесняют друг друга; новая навигация забирает только свой.
    #[test]
    fn name_refusal_belongs_to_the_navigation() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let s = rt.block_on(www::serve(&[www::HOSTS[1]], www::Leaf::Good, 200, &[], std::time::Duration::ZERO));
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let resolve = format!("{}:{}:127.0.0.1", www::HOSTS[0], s.port).parse().unwrap();
        let net = Arc::new(NetLoader::start(Client::builder(profile).allow_private(true).ca_pem(s.ca_pem.clone().into_bytes()).resolve(resolve)).unwrap());
        let url = Url::parse(&format!("https://{}:{}/a", www::HOSTS[0], s.port)).unwrap();
        let request = Request::navigation(url.clone());
        let refused = |document| {
            let e = net.handle.block_on(fetch_keeping(&net.client, to_fetch(&request), document, None, false)).map(|_| ()).unwrap_err();
            error_message(&e)
        };
        let tabs = [TabLoader::new(net.clone()), TabLoader::new(net.clone())];
        let failed = tabs.each_ref().map(|t| refused(net.document(&request, Some(&t.names))));
        for (t, failed) in tabs.iter().zip(&failed) {
            assert_eq!(t.names.take(&url, failed).expect("отказ потерян").url, url.as_str());
            assert!(t.names.take(&url, failed).is_none());
        }
        // Отказ прежней навигации пришёл после начала новой.
        let names = &tabs[0].names;
        let old = net.document(&request, Some(names));
        names.begin();
        let failed = refused(old);
        assert!(names.take(&url, &failed).is_none());
        // Ошибка другая или адрес запроса подменён.
        for (nav, error) in [(url.as_str(), "net::ERR_CONNECTION_REFUSED"), ("https://start.untra-probe.com/", &*failed)] {
            refused(net.document(&request, Some(names)));
            assert!(names.take(&Url::parse(nav).unwrap(), error).is_none());
        }
    }

    /// Путь каждого запроса и номер его соединения.
    type Seen = Mutex<Vec<(String, usize)>>;

    /// HTTP/1.1 с keep-alive на 127.0.0.1.
    fn keep_alive_server() -> (u16, Arc<Seen>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        std::thread::spawn(move || {
            for (i, conn) in l.incoming().enumerate() {
                let (Ok(mut s), seen) = (conn, seen.clone()) else { continue };
                std::thread::spawn(move || {
                    let (mut data, mut b) = (Vec::new(), [0u8; 4096]);
                    while let Ok(n @ 1..) = s.read(&mut b) {
                        data.extend_from_slice(&b[..n]);
                        if !data.ends_with(b"\r\n\r\n") {
                            continue;
                        }
                        let head = String::from_utf8_lossy(&data).to_string();
                        seen.lock().unwrap().push((head.split(' ').nth(1).unwrap().into(), i));
                        data.clear();
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nContent-Length: 2\r\n\r\nok");
                    }
                });
            }
        });
        (port, log)
    }

    /// Номера соединений запросов с путями на `prefix`.
    fn conns(log: &Seen, prefix: &str) -> Vec<usize> {
        log.lock().unwrap().iter().filter(|(p, _)| p.starts_with(prefix)).map(|(_, c)| *c).collect()
    }

    /// Документ с непрозрачным источником (`about:blank`, `data:`) ведёт свои запросы по одному соединению, следующий
    /// такой документ — по другому.
    #[test]
    fn an_opaque_document_keeps_one_connection() {
        use untra_mcp::PageBackend;
        let (port, log) = keep_alive_server();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(Client::builder(profile.clone()).allow_private(true)).unwrap());
        let storage = untra_web::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let mut page = crate::fullpage::FullPage::new(loader, storage, Default::default(), Arc::new(profile), None);
        for (url, doc) in [("about:blank", "a"), ("data:text/html,<p>1", "b"), ("data:text/html,<p>2", "c")] {
            page.navigate(&Url::parse(url).unwrap(), std::time::Duration::from_secs(5)).unwrap();
            // Пауза — на возврат соединения в пул.
            let js = format!(
                "(async () => {{ for (let i = 0; i < 3; i++) {{ await (await fetch('http://127.0.0.1:{port}/{doc}' + i)).text(); \
                 await new Promise(r => setTimeout(r, 50)); }} return origin; }})()"
            );
            assert_eq!(page.evaluate(&js, true).unwrap(), untra_mcp::Evaluated::Json("\"null\"".into()));
        }
        let [a, b, c] = ["/a", "/b", "/c"].map(|p| conns(&log, p));
        for doc in [&a, &b, &c] {
            assert_eq!((doc.len(), doc[0] == doc[1], doc[1] == doc[2]), (3, true, true), "{a:?} {b:?} {c:?}");
        }
        assert!(a[0] != b[0] && b[0] != c[0] && a[0] != c[0], "{a:?} {b:?} {c:?}");
    }

    /// То же у запросов процесса движка ([`NetLoader::start_remote`]): тождество меняет только навигация, давшая документ.
    #[cfg(unix)]
    #[test]
    fn a_remote_opaque_document_keeps_one_connection() {
        struct Done(std::sync::mpsc::Sender<()>);
        impl RemoteReply for Done {
            async fn result(&self, r: LoadResult) {
                r.unwrap();
                let _ = self.0.send(());
            }
            async fn head(&self, _: Response) {}
            async fn chunk(&self, _: Vec<u8>, _: Option<u64>) {}
            fn end(&self, r: Result<(), LoadError>, _: Option<u64>, _: f64) {
                r.unwrap();
                let _ = self.0.send(());
            }
        }
        let (port, log) = keep_alive_server();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let net = NetLoader::start(Client::builder(profile).allow_private(true)).unwrap();
        let names = Arc::new(NameSlot::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let run = |request: Request| {
            net.start_remote(request, Vec::new(), Done(tx.clone()), Stop::default(), Some(&names), None);
            rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            // На возврат соединения в пул.
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let sub = |path: &str| Request {
            initiator: Some("null".into()),
            referrer: None,
            ancestors: Vec::new(),
            ..script(format!("http://127.0.0.1:{port}{path}"), Default::default())
        };
        run(sub("/a"));
        run(sub("/a"));
        names.begin();
        run(sub("/a"));
        run(Request::navigation(Url::parse(&format!("http://127.0.0.1:{port}/doc")).unwrap()));
        run(sub("/b"));
        run(sub("/b"));
        let (a, b) = (conns(&log, "/a"), conns(&log, "/b"));
        assert!(a.len() == 3 && a.iter().all(|c| *c == a[0]), "{a:?}");
        assert!(b.len() == 2 && b[0] == b[1] && a[0] != b[0], "{a:?} {b:?}");
    }

    /// Отправка формы (документ и кадр) уходит POST с телом, типом тела и `Origin`.
    #[test]
    fn form_navigation_sends_method_body_and_origin() {
        let port = redirect_server();
        for dest in [Destination::Document, Destination::Iframe] {
            let echo = navigate_echo(form_post(format!("http://127.0.0.1:{port}/x"), dest));
            assert!(echo.starts_with("post /x http/1.1\r\n"), "{echo}");
            for line in ["content-type: application/x-www-form-urlencoded", "content-length: 7", "origin: http://localhost:1"] {
                assert!(echo.contains(&format!("\r\n{line}\r\n")), "{line}: {echo}");
            }
            assert!(echo.ends_with("\r\n\r\na=1&b=2"), "{echo}");
            assert!(echo.contains("\r\ncache-control: max-age=0\r\n"), "{echo}");
            // Порядок, заданный сетью (navigation_request.cc:389-440):
            // content-type раньше origin.
            let at = |h: &str| echo.find(&format!("\r\n{h}:")).unwrap_or_else(|| panic!("{h}: {echo}"));
            assert!(at("content-type") < at("origin"), "{echo}");
        }
    }

    /// Сервер с общим скриптом `max-age=600` + ETag: пишет заголовки каждого запроса, на условный
    /// отвечает 304.
    fn cache_server() -> (u16, Arc<Mutex<Vec<String>>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_ascii_lowercase();
                let cond = head.contains("\r\nif-none-match: \"v1\"");
                log.lock().unwrap().push(head);
                let r = if cond {
                    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nCache-Control: max-age=600\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nCache-Control: max-age=600\r\nContent-Type: text/javascript\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = s.write_all(r.as_bytes());
            }
        });
        (port, seen)
    }

    fn script(url: String, cache: untra_page::CacheMode) -> Request {
        Request {
            destination: Destination::Script,
            mode: RequestMode::NoCors,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            cache,
            client_hints: None,
            ..form_post(url, Destination::Script)
        }
    }

    fn cached_loader() -> NetLoader {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        NetLoader::start(Client::builder(profile).allow_private(true).cache_size(untra_net::CACHE_MEMORY_BYTES)).unwrap()
    }

    /// HTTP-кэш: свежий скрипт второй загрузки — без сети; `ValidateCache` — условный запрос с
    /// `cache-control: max-age=0`, 304 отдаёт тело из кэша; `BypassCache` — в сеть, без условий.
    #[test]
    fn subresource_cache_hit_and_revalidation() {
        let (port, seen) = cache_server();
        let loader = cached_loader();
        let url = format!("http://127.0.0.1:{port}/s.js");
        let get = |c| convert(loader.handle.block_on(loader.client.fetch(to_fetch(&script(url.clone(), c))))).unwrap();
        assert_eq!(get(untra_page::CacheMode::Default).body, b"ok");
        assert_eq!(get(untra_page::CacheMode::Default).body, b"ok");
        assert_eq!(seen.lock().unwrap().len(), 1, "второй запрос должен прийти из кэша");
        assert_eq!(get(untra_page::CacheMode::ValidateCache).body, b"ok");
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2, "{seen:?}");
            assert!(seen[1].contains("\r\ncache-control: max-age=0\r\n"), "{}", seen[1]);
            assert!(seen[1].contains("\r\nif-none-match: \"v1\"\r\n"), "{}", seen[1]);
        }
        assert_eq!(get(untra_page::CacheMode::BypassCache).body, b"ok");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(!seen[2].contains("if-none-match"), "{}", seen[2]);
        assert!(seen[2].contains("\r\npragma: no-cache\r\n"), "{}", seen[2]);
    }

    /// Потоковый путь (`fetch()` страницы) пишет в тот же кэш и читает из него.
    #[test]
    fn streamed_fetch_shares_cache() {
        let (port, seen) = cache_server();
        let loader = cached_loader();
        let url = format!("http://127.0.0.1:{port}/s.js");
        let get = || {
            let mut r = script(url.clone(), untra_page::CacheMode::Default);
            r.source = RequestSource::Fetch;
            loader.handle.block_on(async {
                let mut s = loader.client.fetch_stream(to_fetch(&r)).await.unwrap();
                let mut body = Vec::new();
                while let Some(c) = s.body.next().await {
                    body.extend(c.unwrap());
                }
                body
            })
        };
        assert_eq!(get(), b"ok");
        assert_eq!(get(), b"ok");
        assert_eq!(seen.lock().unwrap().len(), 1, "второй fetch() должен прийти из кэша");
    }

    /// Редирект 303 меняет POST на GET без тела и типа тела; 307 сохраняет оба.
    #[test]
    fn form_navigation_redirects() {
        let port = redirect_server();
        let echo = navigate_echo(form_post(format!("http://127.0.0.1:{port}/r/303"), Destination::Document));
        assert!(echo.starts_with("get /b http/1.1\r\n"), "{echo}");
        assert!(!echo.contains("content-type") && !echo.contains("content-length"), "{echo}");
        let echo = navigate_echo(form_post(format!("http://127.0.0.1:{port}/r/307"), Destination::Document));
        assert!(echo.starts_with("post /b http/1.1\r\n"), "{echo}");
        assert!(echo.contains("\r\ncontent-type: application/x-www-form-urlencoded\r\n"), "{echo}");
        assert!(echo.ends_with("\r\n\r\na=1&b=2"), "{echo}");
    }

    /// HTTP/1.1 без длины: «aaaa», затем ждёт сигнал и шлёт «bb»; ответ о том, чем
    /// кончилось ожидание у сервера (`true` — клиент закрыл соединение).
    fn slow_server() -> (u16, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<bool>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (closed_tx, closed_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Значок вкладки уходит сразу после `load` (как в Chrome) — ему 404, ждём `fetch`.
            let mut b = [0u8; 4096];
            let mut s = loop {
                let Ok((mut s, _)) = l.accept() else { return };
                let mut data = Vec::new();
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                if !data.starts_with(b"GET /favicon.ico ") {
                    break s;
                }
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            };
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\naaaa");
            s.set_read_timeout(Some(std::time::Duration::from_millis(20))).unwrap();
            for _ in 0..250 {
                if go_rx.try_recv().is_ok() {
                    let _ = s.write_all(b"bb");
                    let _ = closed_tx.send(false);
                    return;
                }
                if matches!(s.read(&mut b), Ok(0)) {
                    let _ = closed_tx.send(true);
                    return;
                }
            }
            let _ = closed_tx.send(false);
        });
        (port, go_tx, closed_rx)
    }

    fn stream_page(port: u16) -> (Arc<NetLoader>, untra_page::Page) {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(Client::builder(profile).allow_private(true)).unwrap());
        let opts = untra_page::LoadOptions {
            url: Some(Url::parse(&format!("http://127.0.0.1:{port}/doc")).unwrap()),
            loader: Some(loader.clone()),
            ..untra_page::LoadOptions::DEFAULT
        };
        let page = untra_page::Page::load_with(b"<!DOCTYPE html>", opts).unwrap();
        (loader, page)
    }

    const READ: &str = "__r.read().then(x => x.done ? 'done' : String.fromCharCode(...x.value))";
    const OPEN: &str = "globalThis.__c = new AbortController(); fetch('/x', {signal: __c.signal}).then(r => { globalThis.__r = r.body.getReader(); return r.status })";

    /// Тело `fetch()` приходит кусками, пока сервер ещё не кончил ответ.
    #[test]
    fn fetch_body_streams_before_response_ends() {
        let (port, go, _closed) = slow_server();
        let (_loader, mut p) = stream_page(port);
        assert_eq!(p.evaluate(OPEN).unwrap(), "200");
        assert_eq!(p.evaluate(READ).unwrap(), "aaaa");
        go.send(()).unwrap();
        assert_eq!(p.evaluate(READ).unwrap(), "bb");
        assert_eq!(p.evaluate(READ).unwrap(), "done");
    }

    /// `abort()` во время чтения тела рвёт соединение с сервером.
    #[test]
    fn abort_while_reading_closes_connection() {
        let (port, _go, closed) = slow_server();
        let (_loader, mut p) = stream_page(port);
        assert_eq!(p.evaluate(OPEN).unwrap(), "200");
        assert_eq!(p.evaluate(READ).unwrap(), "aaaa");
        let r = p.evaluate("const q = __r.read().then(() => 'value', e => e.name); __c.abort(); q");
        assert_eq!(r.unwrap(), "AbortError");
        assert_eq!(closed.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
    }

    /// SHA-1 (FIPS 180-4) для `Sec-WebSocket-Accept` тестового сервера.
    pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
        let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
        let mut m = data.to_vec();
        m.push(0x80);
        while m.len() % 64 != 56 {
            m.push(0);
        }
        m.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
        for c in m.chunks(64) {
            let mut w = [0u32; 80];
            for (i, x) in w.iter_mut().take(16).enumerate() {
                *x = u32::from_be_bytes([c[4 * i], c[4 * i + 1], c[4 * i + 2], c[4 * i + 3]]);
            }
            for i in 16..80 {
                w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
            }
            let [mut a, mut b, mut c, mut d, mut e] = h;
            for (i, wi) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                    20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                    _ => (b ^ c ^ d, 0xCA62_C1D6),
                };
                let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
                (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
            }
            for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
                *x = x.wrapping_add(y);
            }
        }
        let mut out = [0u8; 20];
        for (o, x) in out.chunks_mut(4).zip(h) {
            o.copy_from_slice(&x.to_be_bytes());
        }
        out
    }

    /// Рукопожатие сервера с подпротоколом `chat`; заголовки запроса.
    fn ws_accept(s: &mut std::net::TcpStream) -> String {
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap_or(0) == 1 {
            head.push(b[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let key = head.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap_or("").to_string();
        let accept = crate::cdpnet::base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
        let r = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: chat\r\n\r\n"
        );
        s.write_all(r.as_bytes()).unwrap();
        head
    }

    const FLOOD_SIZE: usize = 64 << 10;

    /// Сервер, который шлёт `messages` двоичных сообщений по [`FLOOD_SIZE`] без остановки (первые 4 байта — номер), затем
    /// Close 1000; второе — сколько сообщений он уже записал.
    fn ws_flood_server(messages: u32) -> (u16, Arc<std::sync::atomic::AtomicU32>) {
        use std::sync::atomic::Ordering;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let written = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = written.clone();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            ws_accept(&mut s);
            let mut f = vec![0x82, 127];
            f.extend_from_slice(&(FLOOD_SIZE as u64).to_be_bytes());
            let start = f.len();
            f.resize(start + FLOOD_SIZE, 0);
            for i in 0..messages {
                f[start..start + 4].copy_from_slice(&i.to_be_bytes());
                if s.write_all(&f).is_err() {
                    return;
                }
                count.fetch_add(1, Ordering::SeqCst);
            }
            let _ = s.write_all(&[0x88, 2, 0x03, 0xE8]);
            let _ = s.read_to_end(&mut Vec::new());
        });
        (port, written)
    }

    /// Страница занята, сервер шлёт без остановки: чтение сокета встаёт, после освобождения приходит всё по порядку, затем
    /// `close`.
    #[test]
    fn busy_page_stops_the_websocket() {
        const MESSAGES: u32 = 1600;
        let (port, written) = ws_flood_server(MESSAGES);
        let (_loader, mut p) = stream_page(1);
        let open = format!(
            "new Promise(done => {{
                globalThis.next = 0;
                globalThis.ws = new WebSocket('ws://127.0.0.1:{port}/', 'chat');
                ws.binaryType = 'arraybuffer';
                ws.onmessage = e => {{ if (new DataView(e.data).getUint32(0) === next && e.data.byteLength === {FLOOD_SIZE}) next++; }};
                globalThis.ended = new Promise(r => ws.onclose = e => r(next + ' ' + e.code + ' ' + e.wasClean));
                ws.onopen = () => done('open');
            }})"
        );
        assert_eq!(p.evaluate(&open).unwrap(), "open");
        // Цикл страницы никто не крутит: она занята. Ждём, пока сервер упрётся или допишет всё.
        let mut stalled = written.load(std::sync::atomic::Ordering::SeqCst);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let now = written.load(std::sync::atomic::Ordering::SeqCst);
            if now == stalled {
                break;
            }
            stalled = now;
        }
        // Остальное — буферы TCP ядра (до 10 МБ на петле), всего сервер шлёт 100 МБ.
        assert!(stalled < MESSAGES / 2, "сервер записал {stalled} из {MESSAGES}");
        assert_eq!(p.evaluate("ended").unwrap(), format!("{MESSAGES} 1000 true"));
    }

    /// Получатель в другом процессе: место освобождают его подтверждения, ложные — не больше отданного.
    #[cfg(unix)]
    #[test]
    fn remote_websocket_waits_for_consumed() {
        struct Far(std::sync::mpsc::Sender<WebSocketEvent>);
        impl WebSocketOut for Far {
            async fn event(&self, e: WebSocketEvent) {
                let _ = self.0.send(e);
            }
        }
        let (port, _) = ws_flood_server(50);
        let (loader, _p) = stream_page(1);
        let (events, got) = std::sync::mpsc::channel();
        let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
        let request = WebSocketRequest {
            url: format!("ws://127.0.0.1:{port}/"),
            origin: "http://127.0.0.1:1".into(),
            top_frame: Some("http://127.0.0.1:1".into()),
            protocols: vec!["chat".into()],
            agent: None,
        };
        loader.websocket_remote(request, Vec::new(), rx, Far(events));
        assert!(matches!(got.recv_timeout(std::time::Duration::from_secs(20)), Ok(WebSocketEvent::Open { .. })));
        let mut next = 0u32;
        // Сообщения до остановки: номера по порядку.
        let mut burst = || {
            let mut n = 0;
            while let Ok(e) = got.recv_timeout(std::time::Duration::from_secs(1)) {
                let WebSocketEvent::Binary(b) = e else { panic!("{e:?}") };
                assert_eq!(b[..4], next.to_be_bytes());
                next += 1;
                n += 1;
            }
            n
        };
        // Два сообщения занимают 131 072 байта: больше ёмкости.
        assert_eq!(burst(), 2);
        for (consumed, more) in [(1, 1), (u32::MAX, 2), (0, 0), (2, 2)] {
            commands.send(WebSocketCommand::Consumed(consumed)).unwrap();
            assert_eq!(burst(), more, "Consumed({consumed})");
        }
    }

    /// Эхо-сервер WebSocket на 127.0.0.1 (одно соединение): подпротокол `chat`, сообщения —
    /// эхом, Close — ответным Close; заголовки рукопожатия — в канал.
    pub(crate) fn ws_echo_server() -> (u16, std::sync::mpsc::Receiver<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            let _ = tx.send(ws_accept(&mut s));
            loop {
                let mut h = [0u8; 2];
                if s.read_exact(&mut h).is_err() {
                    return;
                }
                let len = match h[1] & 0x7F {
                    126 => {
                        let mut n = [0u8; 2];
                        s.read_exact(&mut n).unwrap();
                        usize::from(u16::from_be_bytes(n))
                    }
                    n => usize::from(n),
                };
                let mut mask = [0u8; 4];
                s.read_exact(&mut mask).unwrap();
                let mut p = vec![0u8; len];
                s.read_exact(&mut p).unwrap();
                for (i, x) in p.iter_mut().enumerate() {
                    *x ^= mask[i % 4];
                }
                // Кадр сервера: без маски, длина до 125.
                let mut f = vec![h[0] & 0x8F, u8::try_from(p.len()).unwrap()];
                f.extend_from_slice(&p);
                s.write_all(&f).unwrap();
                if h[0] & 0x0F == 0x8 {
                    return;
                }
            }
        });
        (port, rx)
    }

    #[test]
    fn sha1_known_answer() {
        let hex: String = sha1(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    /// `WebSocket` страницы — через сеть загрузчика: рукопожатие, эхо текста и двоичного
    /// сообщения, закрытие с кодом и причиной. Таймер страницы — только предел ожидания:
    /// сообщения сервера будят цикл и в ожидании таймера.
    #[test]
    fn page_websocket_echo_through_loader() {
        let (ws_port, heads) = ws_echo_server();
        let (_loader, mut p) = stream_page(1);
        let script = format!(
            "new Promise(done => {{
                const log = [];
                setTimeout(() => done('timeout ' + log.join('|')), 10000);
                const ws = new WebSocket('ws://127.0.0.1:{ws_port}/s', ['chat', 'x']);
                ws.binaryType = 'arraybuffer';
                log.push(ws.readyState);
                ws.onopen = () => {{
                    log.push('open ' + ws.protocol + ' ' + ws.readyState);
                    ws.send('hi');
                    ws.send(new Uint8Array([1, 2, 3]));
                    log.push(ws.bufferedAmount);
                }};
                ws.onmessage = e => {{
                    log.push(typeof e.data === 'string' ? e.data : new Uint8Array(e.data).join(','));
                    if (log.length === 5) ws.close(4000, 'bye');
                }};
                ws.onclose = e => {{
                    log.push(e.constructor.name + ' ' + e.wasClean + ' ' + e.code + ' ' + e.reason + ' ' + ws.readyState);
                    done(log.join('|'));
                }};
            }})"
        );
        assert_eq!(p.evaluate(&script).unwrap(), "0|open chat 1|5|hi|1,2,3|CloseEvent true 4000 bye 3");
        let head = heads.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(head.starts_with("GET /s HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("\r\nOrigin: http://127.0.0.1:1\r\n"), "{head}");
        assert!(head.contains("\r\nSec-WebSocket-Protocol: chat, x\r\n"), "{head}");
    }
}

#[cfg(test)]
mod proxy_error_tests {
    use super::*;

    #[test]
    fn proxy_error_names_chrome_error_and_hides_password() {
        let e = NetError::ProxyConnectionFailed("connect http://u:S3cr3t)x@127.0.0.1:1 refused, Proxy-Authorization: basic dTpw".into());
        let m = load_error(&e).0;
        assert!(m.starts_with("net::ERR_PROXY_CONNECTION_FAILED: "), "{m}");
        assert!(!m.contains("S3cr3t") && !m.contains("dTpw"), "{m}");
        assert_eq!(crate::cdpnet::error_text(&m), "net::ERR_PROXY_CONNECTION_FAILED");
    }

    /// Последняя ссылка на загрузчик освобождается в задаче потока сети: без паники и без ожидания самого себя.
    #[test]
    fn last_reference_dropped_on_net_thread() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(Client::builder(profile).allow_private(true)).unwrap());
        let handle = loader.handle.clone();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let held = loader.clone();
        handle.spawn(async move {
            let _ = go_rx.await;
            assert_eq!(std::thread::current().name(), Some("untra-net"));
            drop(held);
            let _ = done_tx.send(());
        });
        drop(loader);
        go_tx.send(()).unwrap();
        done_rx.recv_timeout(std::time::Duration::from_secs(10)).expect("поток сети упал при освобождении загрузчика");
    }
}
