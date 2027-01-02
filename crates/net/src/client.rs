//! Клиент: сборка `wreq` из профиля и цикл редиректов.

use std::{
    borrow::Cow,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant},
};

use untra_profile::{Profile, derive, types::OsFamily};
use untra_url::{Origin, Url, default_port_for_scheme};
use wreq::{
    Method, ProxyFailure,
    header::{COOKIE, HeaderMap, HeaderName, HeaderValue, LOCATION, SET_COOKIE, USER_AGENT},
    http2::{
        Http2Options, PseudoId, PseudoOrder, SettingId, SettingsOrder, StreamDependency, StreamId,
    },
    tls::{
        AlpnProtocol, AlpsProtocol, TlsOptions, TlsVersion,
        compress::{CertificateCompressionAlgorithm, CertificateCompressor, Codec},
        trust::CertStore,
    },
};

use wreq_proto::ext::BodyFailure;

use crate::transfer;
use crate::{
    BodyError, BodyStream, CertificateName, Credentials, Destination, FetchRequest, FetchResponse, FetchStream, STREAM_CHUNKS, NetError, Observer, PriorityHandle, Received, Redirect, RedirectMode, RequestKind, RequestPriority, Transfer,
    ResponseError, ResponseTainting, SocketError, StaleMode, Subresource,
    cache::{self, After, Begin, Cache, Entry, Flags, Head, KeyKind, Partition},
    chrome::{self, CertCompression, Proto, Pseudo, Setting},
    clear_site_data,
    client_hints::{self, HintSet, ResponseHints, Scope},
    cookies::{
        CookieChange, CookieDetails, CookieJar, CookiePartitionKey, CookieSubscription, PartitionNonce, SameSiteContext,
        ScriptCookieWrite,
    },
    document_cookie::{self, DocumentScope},
    guard::{Forbidden, Guard, GuardResolver, ResolveOverride, overrides_by_port},
    header_map,
    headers::{self, BodyType, DownloadHeaders, HintPlace, NavHeaders, OrderLayer, SubresourceHeaders, Wire},
    hsts,
    navigation::{FrameHop, NavigationState},
    nested::NestedState,
    observe::Observed,
    preflight,
    proxy_bypass::ProxyBypassRules,
    subresource::{self, Hop, State, parse_origin, parse_url, same_site},
    websocket::{self as ws, Handshake, WebSocketRequest, WsHeaders},
    www,
};

/// Предел редиректов, как в Chrome (`net::URLRequest`, `kMaxRedirects`).
pub const MAX_REDIRECTS: usize = 20;

/// Файл cookies в каталоге сессии.
const COOKIES_FILE: &str = "cookies.json";
const COOKIES_LOCK: &str = "cookies.lock";

/// Параметры сессии и профиль. Значений, видимых серверу, здесь нет:
/// они только из профиля.
pub struct ClientBuilder {
    profile: Profile,
    allow_private: bool,
    proxy: Option<String>,
    proxy_bypass: ProxyBypassRules,
    ca_pem: Option<Vec<u8>>,
    resolve: Vec<ResolveOverride>,
    session_dir: Option<PathBuf>,
    connect_timeout: Option<Duration>,
    timeout: Option<Duration>,
    max_body_bytes: Option<u64>,
    cache_size: Option<u64>,
}

impl ClientBuilder {
    /// Разрешить loopback, частные, link-local и прочие запрещённые адреса.
    pub fn allow_private(mut self, allow: bool) -> Self {
        self.allow_private = allow;
        self
    }

    /// Прокси: `http://`, `https://`, `socks5://`, `socks5h://` (DNS на прокси;
    /// `socks5://` и `socks5h://` одинаковы, как в Chrome), учётные данные — в URL
    /// (`user:pass@`).
    pub fn proxy(mut self, url: impl Into<String>) -> Self {
        self.proxy = Some(url.into());
        self
    }

    /// Правила обхода прокси (`ProxyHostMatchingRules`): подходящие URL и
    /// неявные (localhost, loopback, link-local, если не `<-loopback>`) идут
    /// напрямую. По умолчанию — только неявные.
    pub fn proxy_bypass(mut self, rules: ProxyBypassRules) -> Self {
        self.proxy_bypass = rules;
        self
    }

    /// Корневые сертификаты (PEM) вместо встроенного набора.
    pub fn ca_pem(mut self, pem: Vec<u8>) -> Self {
        self.ca_pem = Some(pem);
        self
    }

    pub fn resolve(mut self, entry: ResolveOverride) -> Self {
        self.resolve.push(entry);
        self
    }

    /// Каталог сессии: cookies читаются при сборке и пишутся после каждого запроса.
    pub fn session_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.session_dir = Some(dir.into());
        self
    }

    /// Срок установки соединения (TCP, прокси, TLS) — на каждое соединение.
    pub fn connect_timeout(mut self, d: Duration) -> Self {
        self.connect_timeout = Some(d);
        self
    }

    /// Общий срок одного [`Client::fetch`]: все шаги редиректов и чтение тела.
    /// Истёк — [`NetError::Timeout`].
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }

    /// Предел тела ответа после распаковки, байт. Тело читается потоком;
    /// первый байт сверх предела обрывает чтение — [`NetError::BodyTooLarge`]
    /// (бомба распаковки не раздувает память дальше предела).
    pub fn max_body_bytes(mut self, n: u64) -> Self {
        self.max_body_bytes = Some(n);
        self
    }

    /// HTTP-кэш сессии с пределом `bytes` (`0` — без кэша): на диске в
    /// каталоге сессии, без него (или если каталог занят другим процессом) —
    /// в памяти. Пределы Chrome — [`crate::CACHE_DISK_BYTES`],
    /// [`crate::CACHE_MEMORY_BYTES`]. Без вызова кэша нет: включает его
    /// вызывающий, который передаёт режим и [`FetchRequest::top_frame`].
    pub fn cache_size(mut self, bytes: u64) -> Self {
        self.cache_size = Some(bytes);
        self
    }

    pub fn build(self) -> Result<Client, NetError> {
        let net = &self.profile.net;
        let tls = chrome::lookup(&net.tls_profile)
            .ok_or_else(|| NetError::Profile(format!("no TLS profile {}", net.tls_profile)))?;
        let h2 = chrome::lookup(&net.http2_profile).ok_or_else(|| {
            NetError::Profile(format!("no HTTP/2 profile {}", net.http2_profile))
        })?;
        let major = headers::chrome_major(&self.profile)?;
        let nav_name = derive::network_profile_name(major);
        let nav = chrome::lookup(&nav_name)
            .ok_or_else(|| NetError::Profile(format!("no navigation headers {nav_name}")))?;

        let streams = h2.http2.stream_priorities.as_ref();
        let subresource =
            SubresourceHeaders::new(&self.profile, &nav.navigation, &nav.subresource, streams)?;
        let navigation = NavHeaders::new(&self.profile, &nav.navigation, &nav.subresource, streams)?;
        let download = DownloadHeaders::new(&self.profile, &nav.navigation, &nav.subresource, streams)?;
        let wire = navigation.wire();
        let websocket = WsHeaders::new(&self.profile, &nav.navigation, &nav.subresource, &nav.websocket)?;

        // Пароль прокси в текстах ошибок не печатается: URL — без userinfo.
        let proxy_host = match &self.proxy {
            Some(p) => Some(
                proxy_host(p)
                    .ok_or_else(|| NetError::Config(format!("proxy: {}", redact_proxy(p))))?,
            ),
            None => None,
        };
        // Один `wreq::Proxy` на все внутренние клиенты: общее состояние
        // авторизации туннеля (кэш авторизации Chrome один на сеанс).
        // CONNECT несёт `User-Agent` профиля (`HttpProxyConnectJob::GetUserAgent`).
        let proxy = match &self.proxy {
            Some(p) => {
                let ua = HeaderValue::from_str(&self.profile.net.user_agent)
                    .map_err(|_| NetError::Profile("User-Agent is not a valid header value".into()))?;
                // Текст ошибки `wreq` может содержать URL: не выводится.
                let proxy = wreq::Proxy::all(socks5_by_name(p).as_str())
                    .map_err(|_| NetError::Config(format!("proxy: invalid URL {}", redact_proxy(p))))?;
                Some(proxy.tunnel_user_agent(ua))
            }
            None => None,
        };
        // `http://` через HTTP(S)-прокси идёт без туннеля: авторизация прокси
        // на уровне запроса, общая с CONNECT (`HttpAuthCache` сеанса один).
        let get_proxy = match (&self.proxy, &proxy) {
            (Some(p), Some(proxy)) if proxy_is_http(p) => Some(GetProxy {
                proxy: proxy.clone(),
                url: parse_url(p).ok_or_else(|| NetError::Config(format!("proxy: invalid URL {}", redact_proxy(p))))?,
                connect_timeout: self.connect_timeout,
                basic: parse_url(p).as_ref().and_then(basic_from_url).map(|mut v| {
                    v.set_sensitive(true);
                    v
                }),
            }),
            _ => None,
        };
        let proxy_local_dns = self.proxy.as_deref().is_some_and(proxy_resolves_locally);
        let resolutions = Arc::new(AtomicU64::new(0));
        let guard = Arc::new(Guard::new(self.allow_private, proxy_host, proxy_local_dns).counting(resolutions.clone()));
        let tls_options = tls_options(&tls.tls, &self.profile.net)?;
        // `proxy` — через прокси сессии; без него — напрямую.
        let (ca_pem, connect_timeout) = (self.ca_pem, self.connect_timeout);
        let make = move |overrides, guard: &Arc<Guard>, proxy: Option<&wreq::Proxy>| -> Result<wreq::Client, NetError> {
            let mut b = wreq::Client::builder()
                .tls_options(tls_options.clone())
                .http2_options(http2_options(&h2.http2))
                .redirect(wreq::redirect::Policy::none())
                .dns_resolver(GuardResolver {
                    guard: guard.clone(),
                    overrides,
                })
                .gzip(true)
                .deflate(true)
                .brotli(true)
                .zstd(true)
                .layer(OrderLayer(wire.clone(), h2.http2.pseudo_order));
            b = match proxy {
                Some(p) => b.proxy(p.clone()),
                None => b.no_proxy(),
            };
            if let Some(pem) = &ca_pem {
                let store = CertStore::from_pem_stack(pem.as_slice())
                    .map_err(|e| NetError::Config(format!("CA: {e}")))?;
                b = b.tls_cert_store(store);
            }
            if let Some(d) = connect_timeout {
                b = b.connect_timeout(d).connect_total_timeout(d);
            }
            b.build().map_err(|e| NetError::Config(chain(&e)))
        };
        let http = make(HashMap::new(), &guard, proxy.as_ref())?;
        let mut by_port = HashMap::new();
        for (port, overrides) in overrides_by_port(&self.resolve) {
            by_port.insert(port, make(overrides, &guard, proxy.as_ref())?);
        }
        // Обход прокси: свои клиенты и фильтр без исключения для имени прокси.
        let direct = match self.proxy {
            Some(_) => {
                let guard = Arc::new(Guard::new(self.allow_private, None, false).counting(resolutions.clone()));
                let http = make(HashMap::new(), &guard, None)?;
                let mut by_port = HashMap::new();
                for (port, overrides) in overrides_by_port(&self.resolve) {
                    by_port.insert(port, make(overrides, &guard, None)?);
                }
                Some(Direct { http, by_port, guard })
            }
            None => None,
        };
        let resolve = self.resolve;
        let isolated = Box::new(move |port, guard: &Arc<Guard>, proxied: bool| {
            let overrides = overrides_by_port(&resolve).into_iter().find(|(p, _)| *p == port);
            make(overrides.map(|(_, o)| o).unwrap_or_default(), guard, proxy.as_ref().filter(|_| proxied))
        });

        let jar = CookieJar::new();
        let mut cookies_path = self.session_dir.as_ref().map(|d| d.join(COOKIES_FILE));
        let mut cookies_lock = None;
        if let (Some(dir), Some(path)) = (&self.session_dir, &cookies_path) {
            // Каталог проверяется до сети: недоступный — ошибка сборки, а не
            // потерянный ответ после запроса.
            let lock = lock_cookies_dir(dir)?;
            let (count, skipped) =
                jar.load_records(path).map_err(|e| NetError::Cookies(format!("{}: {e}", path.display())))?;
            if skipped > 0 {
                eprintln!("untra: {}: skipped {skipped} of {count} cookies: invalid records", path.display());
            }
            match lock {
                Some(l) => cookies_lock = Some(l),
                // Другой клиент владеет файлом: свои cookies в памяти, чужой
                // файл не затирается (last writer wins).
                None => cookies_path = None,
            }
        }
        // Загруженное уже на диске.
        let saved = jar.changes();
        // `Accept-CH` — на диске рядом с cookies, пока файл cookies наш.
        let hints = match (&self.session_dir, &cookies_path) {
            (Some(dir), Some(_)) => client_hints::Store::file(dir.join(client_hints::FILE))?,
            _ => client_hints::Store::memory(),
        };
        let hsts = match (&self.session_dir, &cookies_path) {
            (Some(dir), Some(_)) => hsts::Store::file(dir.join(hsts::FILE)),
            _ => hsts::Store::memory(),
        };
        let cache = match (self.cache_size, &self.session_dir) {
            (None | Some(0), _) => None,
            (Some(size), Some(dir)) => {
                let dir = dir.join(cache::DIR);
                let disk = Cache::disk(dir.clone(), size)
                    .map_err(|e| NetError::Config(format!("cache {}: {e}", dir.display())))?;
                Some(Arc::new(disk.unwrap_or_else(|| Cache::memory(size.min(cache::MEMORY_BYTES)))))
            }
            (Some(size), None) => Some(Arc::new(Cache::memory(size))),
        };
        Ok(Client {
            http,
            by_port,
            guard,
            resolutions,
            direct,
            isolated,
            get_proxy,
            proxy_bypass: self.proxy_bypass,
            os: self.profile.meta.os.family,
            nav_hints: navigation.hints_available(None),
            sub_hints: subresource.hints_available(None),
            navigation,
            download,
            subresource,
            hints,
            hsts,
            preflight: &nav.subresource.preflight,
            websocket,
            preflights: preflight::Cache::default(),
            auth: AuthCache::default(),
            jar,
            cookies_path,
            _cookies_lock: cookies_lock,
            cookies_saved: AtomicU64::new(saved),
            cookies_error: std::sync::Mutex::new(None),
            timeout: self.timeout,
            max_body_bytes: self.max_body_bytes,
            cache,
        })
    }
}

/// HTTP(S)-прокси для запросов без туннеля (`UsingHttpProxyWithoutTunnel`).
struct GetProxy {
    /// Тот же `wreq::Proxy`, что у клиентов: состояние авторизации общее с CONNECT.
    proxy: wreq::Proxy,
    /// `Basic` из учётных данных URL прокси: их даёт обработчик авторизации
    /// после 407 (сам Chrome учётку из `--proxy-server` не берёт).
    basic: Option<HeaderValue>,
    /// Адрес прокси: туннель `ws://` ([`crate::websocket`]).
    url: Url,
    connect_timeout: Option<Duration>,
}

/// Внутренние клиенты без прокси, по порту — как у `Client`.
struct Direct {
    http: wreq::Client,
    by_port: HashMap<u16, wreq::Client>,
    guard: Arc<Guard>,
}

/// Сборщик одноразового клиента: порт, запрет адресов, через прокси ли.
type IsolatedClient = dyn Fn(u16, &Arc<Guard>, bool) -> Result<wreq::Client, NetError> + Send + Sync;

/// Клиент одной сессии.
pub struct Client {
    http: wreq::Client,
    /// Клиенты с переопределениями DNS, по порту URL.
    by_port: HashMap<u16, wreq::Client>,
    guard: Arc<Guard>,
    /// Имена целей, разрешённые локально (см. [`Client::local_resolutions`]).
    resolutions: Arc<AtomicU64>,
    /// Клиенты мимо прокси; есть, только когда прокси задан.
    direct: Option<Direct>,
    /// Новый клиент со своими соединениями для порта: через прокси сессии или
    /// напрямую ([`Client::www_redirect`]).
    isolated: Box<IsolatedClient>,
    /// HTTP(S)-прокси: `http://` через него — без туннеля.
    get_proxy: Option<GetProxy>,
    proxy_bypass: ProxyBypassRules,
    /// ОС профиля: неявные правила обхода прокси зависят от неё.
    os: OsFamily,
    /// Заголовки навигации верхнего уровня и кадра.
    navigation: NavHeaders,
    /// Заголовки загрузки по ссылке.
    download: DownloadHeaders,
    subresource: SubresourceHeaders,
    /// Подсказки со значением в профиле: навигации и подресурса.
    nav_hints: HintSet,
    sub_hints: HintSet,
    /// `Accept-CH` по происхождению (`ClientHintsDelegate`).
    hints: client_hints::Store,
    hsts: Arc<hsts::Store>,
    preflight: &'static chrome::Preflight,
    /// Заголовки рукопожатия WebSocket.
    pub(crate) websocket: WsHeaders,
    /// Кэш предварительных запросов CORS сессии.
    preflights: preflight::Cache,
    /// Кэш HTTP-авторизации сессии (`HttpAuthCache`).
    auth: AuthCache,
    jar: CookieJar,
    cookies_path: Option<PathBuf>,
    /// Исключительная блокировка файла cookies на срок клиента.
    _cookies_lock: Option<std::fs::File>,
    /// Хранилище могло измениться после последней записи на диск.
    /// Номер последнего изменения cookies, дошедшего до файла ([`CookieJar::changes`]).
    cookies_saved: AtomicU64,
    /// Последний отказ записи cookies ([`Client::cookies_error`]).
    cookies_error: std::sync::Mutex<Option<String>>,
    timeout: Option<Duration>,
    max_body_bytes: Option<u64>,
    /// HTTP-кэш сессии.
    cache: Option<Arc<Cache>>,
}

impl Client {
    pub fn builder(profile: Profile) -> ClientBuilder {
        ClientBuilder {
            profile,
            allow_private: false,
            proxy: None,
            proxy_bypass: ProxyBypassRules::default(),
            ca_pem: None,
            resolve: Vec::new(),
            session_dir: None,
            connect_timeout: None,
            timeout: None,
            max_body_bytes: None,
            cache_size: None,
        }
    }

    /// Хранилище cookies сессии.
    /// Сколько раз имя цели разрешено у нас (системный DNS или `--resolve`)
    /// за сессию; имя самого прокси и IP-литералы не считаются. Через
    /// `http://`, `https://`, `socks5://`, `socks5h://`, `socks4a://` прокси имя
    /// цели разрешает прокси, и счётчик не растёт (кроме обхода прокси);
    /// `socks4://` разрешает локально.
    pub fn local_resolutions(&self) -> u64 {
        self.resolutions.load(Ordering::Relaxed)
    }

    pub fn cookies(&self) -> &CookieJar {
        // Обращение тоже повод записать файл (время доступа); сами изменения вызывающего хранилище
        // считает само.
        self.jar.touch();
        &self.jar
    }

    /// Геттер `document.cookie` (ADR 029): cookies документа `url`, видимые
    /// скрипту (без `HttpOnly`, `Secure` — только в безопасном контексте), в
    /// порядке Chrome (длинный путь раньше, затем раньше созданные), `a=1; b=2`.
    /// Не http(s) — пусто. Общее с сетью хранилище: потокобезопасно.
    /// URL документа — пока в типе крейта `url` (на нём ещё `dom` и `cli`,
    /// ADR 038); разбирается заново `untra-url`.
    /// Документ — верхнего уровня; у кадра — [`Client::document_cookies_in`].
    pub fn document_cookies(&self, url: &url::Url) -> String {
        self.document_cookies_in(url, &DocumentScope::top_level(url))
    }

    /// [`Client::document_cookies`] документа в месте `scope`: неразделённые cookies и
    /// cookies его раздела; межсайтовому кадру — только `SameSite=None`.
    pub fn document_cookies_in(&self, url: &url::Url, scope: &DocumentScope) -> String {
        let url = Url::parse(url.as_str());
        if !document_cookie::cookieable(&url) {
            return String::new();
        }
        self.jar.script_cookies(&url, scope.context, scope.partition.as_ref())
    }

    /// Сеттер `document.cookie` (ADR 029): одна строка cookie по правилам Chrome
    /// для скрипта; отказ молчаливый, как у Chrome (`HttpOnly`, управляющие
    /// символы, имя и значение больше 4096 байт, `Secure` и префиксы
    /// `__Secure-`/`__Host-` не по правилам, чужой домен, перезапись `HttpOnly`,
    /// не http(s)). Принятое хранилище пишет на диск сессии, как после `fetch`;
    /// ошибка — только записи. URL и место документа — как у
    /// [`Client::document_cookies`].
    pub fn set_document_cookie(&self, url: &url::Url, line: &str) -> Result<(), NetError> {
        self.set_document_cookie_in(url, &DocumentScope::top_level(url), line)
    }

    /// [`Client::set_document_cookie`] документа в месте `scope`: `Partitioned` cookie
    /// (только `Secure`) пишется в его раздел; межсайтовый кадр ставит только
    /// `SameSite=None`.
    pub fn set_document_cookie_in(&self, url: &url::Url, scope: &DocumentScope, line: &str) -> Result<(), NetError> {
        let url = Url::parse(url.as_str());
        if !document_cookie::cookieable(&url) {
            return Ok(());
        }
        self.jar.set_script_cookie(line, &url, scope.context, scope.partition.as_ref());
        self.save_cookies()
    }

    /// `cookieStore.get` и `getAll` документа в месте `scope`: cookies, видимые его скрипту, в порядке
    /// `document.cookie`; `name` — только с этим именем. Не http(s) — пусто. `done` зовётся с любого
    /// потока, хоть до возврата, в порядке вызовов [`Client::script_cookies`] и
    /// [`Client::set_script_cookie`].
    pub fn script_cookies(
        &self,
        url: &url::Url,
        scope: &DocumentScope,
        name: Option<&str>,
        done: impl FnOnce(Vec<CookieDetails>) + Send + 'static,
    ) {
        let url = Url::parse(url.as_str());
        if !document_cookie::cookieable(&url) {
            return done(Vec::new());
        }
        self.jar.list_for_script(&url, scope.context, scope.partition.as_ref(), name, done);
    }

    /// `cookieStore.set` и `delete` (запись с прошедшим сроком): правила
    /// `CanonicalCookie::CreateSanitizedCookie` и хранилища для скрипта; `done(false)` — отказ. `done`
    /// зовётся раньше уведомления подписчиков об этой записи. На диск запись уходит со следующим
    /// сохранением ([`Client::save_dirty_cookies`]): вызов диска не ждёт.
    pub fn set_script_cookie(
        &self,
        url: &url::Url,
        scope: &DocumentScope,
        cookie: ScriptCookieWrite,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        let url = Url::parse(url.as_str());
        if !document_cookie::cookieable(&url) {
            return done(false);
        }
        self.jar.write_from_script(&url, scope.context, scope.partition.as_ref(), cookie, done);
    }

    /// Подписка документа в месте `scope` на изменения cookies, видимых его скрипту, кем бы они ни были
    /// сделаны: ответ сервера, скрипт, отладчик, истечение, вытеснение. `on_change` зовётся с любого
    /// потока и не должен ждать; снимается, когда ручка отброшена.
    pub fn watch_script_cookies(
        &self,
        url: &url::Url,
        scope: &DocumentScope,
        on_change: impl Fn(CookieChange) + Send + Sync + 'static,
    ) -> CookieSubscription {
        let url = Url::parse(url.as_str());
        if !document_cookie::cookieable(&url) {
            return CookieSubscription::default();
        }
        self.jar.subscribe(&url, scope.context, scope.partition.as_ref(), Box::new(on_change))
    }

    /// Запрос с редиректами как в Chrome: до [`MAX_REDIRECTS`], 301/302 с POST
    /// и 303 (кроме HEAD) — в GET без тела, cookies на каждом шаге.
    /// Общий срок ([`ClientBuilder::timeout`]) — на весь вызов.
    pub async fn fetch(&self, req: FetchRequest) -> Result<FetchResponse, NetError> {
        self.fetch_observed(req, None).await
    }

    /// [`Client::fetch`] с наблюдателем звеньев запроса.
    pub async fn fetch_observed(&self, req: FetchRequest, observer: Option<Arc<dyn Observer>>) -> Result<FetchResponse, NetError> {
        let result = match self.timeout {
            Some(d) => tokio::time::timeout(d, self.run(req, observer))
                .await
                .unwrap_or(Err(NetError::Timeout)),
            None => self.run(req, observer).await,
        };
        self.save_dirty_cookies();
        result
    }

    /// `false`, если каталог сессии занят другим клиентом и cookies этого
    /// клиента живут только в памяти (на диск не пишутся).
    pub fn cookies_persistent(&self) -> bool {
        self.cookies_path.is_some()
    }

    /// Записать cookies на диск сейчас (штатное завершение): включая изменения
    /// `document.cookie` после последнего `fetch`. Без каталога сессии — ничего.
    /// Там же — несохранённые записи HSTS.
    pub fn flush_cookies(&self) -> Result<(), NetError> {
        let cookies = self.save_cookies();
        cookies.and(self.hsts.flush())
    }

    /// Последняя ошибка файла HSTS сессии: не прочитан при создании клиента
    /// (состояние начато без него) или не записан. Запросов она не роняет;
    /// успешная запись её снимает.
    pub fn hsts_error(&self) -> Option<String> {
        self.hsts.error()
    }

    /// Последняя ошибка записи cookies сессии. Запросов она не роняет: cookies
    /// остаются в памяти, следующий запрос пишет их снова; успешная запись её снимает.
    pub fn cookies_error(&self) -> Option<String> {
        self.cookies_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn save_cookies(&self) -> Result<(), NetError> {
        self.try_save_cookies().0
    }

    /// Запись cookies и признак «первый отказ подряд».
    fn try_save_cookies(&self) -> (Result<(), NetError>, bool) {
        let Some(path) = &self.cookies_path else { return (Ok(()), false) };
        let r = save(&self.jar, path);
        if let Ok(changes) = r {
            self.cookies_saved.fetch_max(changes, Ordering::AcqRel);
        }
        let r = r.map(|_| ());
        let error = r.as_ref().err().map(ToString::to_string);
        let mut last = self.cookies_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let first = error.is_some() && last.is_none();
        *last = error;
        (r, first)
    }

    /// Запись после запроса. Его результат от неё не зависит (хранилище Chrome
    /// пишет в фоне): отказ — в [`Client::cookies_error`] и одной строкой в
    /// stderr на серию, изменения ждут следующей записи.
    pub fn save_dirty_cookies(&self) {
        // Сравниваются номера, а не признак: изменение во время чужой записи остаётся несохранённым, а
        // пока чужая запись не кончилась, её изменения ещё не на диске.
        if self.cookies_path.is_none() || self.jar.changes() <= self.cookies_saved.load(Ordering::Acquire) {
            return;
        }
        if let (Err(e), true) = self.try_save_cookies() {
            eprintln!("untra: {e} (kept in memory, will retry)");
        }
    }

    async fn run(&self, req: FetchRequest, observer: Observed) -> Result<FetchResponse, NetError> {
        let st = self.head(req, observer).await?;
        let body = match st.body {
            Body::Network(r) => match read_body(*r, self.max_body_bytes).await {
                Ok(b) => b,
                Err(e) => {
                    // Как `pump`: тело не дочитано — запись не фиксируется, прежняя снимается.
                    if let Some((c, tx)) = st.pending {
                        c.abandon(tx);
                    }
                    return Err(e);
                }
            },
            Body::Cached(b) => (b, None),
        };
        let (body, ended) = body;
        if let Some((c, tx)) = st.pending {
            // Длина сырого тела — после его конца, не на заголовках.
            c.store(tx, body.clone(), st.info.as_ref().map(wreq::conn_info::RequestInfo::encoded_body_bytes));
        }
        let mut transfer = st.transfer;
        if let (Some(t), Some(at), Some(s)) = (transfer.timing.as_mut(), ended, st.started) {
            t.receive_body_end = s.ms_at(at);
        }
        if let Some(i) = &st.info {
            transfer.received_bytes = i.received_bytes();
            transfer.sent_bytes = i.sent_bytes();
            transfer.encoded_body_size = Some(i.encoded_body_bytes());
        }
        Ok(FetchResponse {
            status: st.status,
            status_text: st.status_text,
            version: st.version,
            headers: st.headers,
            body,
            url: st.url,
            redirects: st.redirects,
            tainting: st.tainting,
            from_cache: st.from_cache,
            stale: st.stale,
            transfer,
        })
    }

    /// Потоковый вариант [`Client::fetch`]: возвращается, как только получены
    /// заголовки итогового ответа (после редиректов); тело — по кускам через
    /// [`BodyStream`]. Срок ([`ClientBuilder::timeout`]) действует до заголовков;
    /// тело читается без общего срока (потребитель может ждать сколько нужно).
    /// Предел `max_body_bytes` действует на сумму кусков. На загрузку
    /// ([`FetchRequest::download`]) не действуют ни срок, ни предел. Противодавление:
    /// канал на [`STREAM_CHUNKS`] кусков; пока он полон, из сокета не читают.
    /// Сброс [`BodyStream`] закрывает соединение (HTTP/1.x) или сбрасывает
    /// поток (HTTP/2). Ответ пишется в HTTP-кэш по мере чтения: запись — при чистом
    /// конце тела; сброс потока, ошибка или превышение размера записи — запись не
    /// фиксируется, прежняя запись ключа снимается (`Writers::RemoveTransaction`).
    pub async fn fetch_stream(&self, req: FetchRequest) -> Result<FetchStream, NetError> {
        self.fetch_stream_observed(req, None).await
    }

    /// [`Client::fetch_stream`] с наблюдателем звеньев запроса.
    pub async fn fetch_stream_observed(&self, req: FetchRequest, observer: Option<Arc<dyn Observer>>) -> Result<FetchStream, NetError> {
        // Файл бывает любого размера и идёт сколько угодно: у загрузки нет ни срока, ни предела.
        let bounded = !matches!(req.kind, RequestKind::Download);
        let result = match self.timeout.filter(|_| bounded) {
            Some(d) => tokio::time::timeout(d, self.head(req, observer))
                .await
                .unwrap_or(Err(NetError::Timeout)),
            None => self.head(req, observer).await,
        };
        self.save_dirty_cookies();
        let st = result?;
        let (tx, rx) = tokio::sync::mpsc::channel(STREAM_CHUNKS);
        let limit = self.max_body_bytes.filter(|_| bounded);
        let end = Arc::new(std::sync::atomic::AtomicU64::new(crate::NO_END));
        let encoded = st.transfer.encoded_body_size.filter(|_| st.from_cache);
        match st.body {
            Body::Cached(b) => {
                if !b.is_empty() {
                    let _ = tx.try_send(Ok(b));
                }
            }
            Body::Network(r) => {
                let ended = st.started.map(|s| (s, end.clone()));
                tokio::spawn(pump(*r, limit, tx, st.pending, ended, st.info.clone()));
            }
        }
        Ok(FetchStream {
            status: st.status,
            status_text: st.status_text,
            version: st.version,
            headers: st.headers,
            url: st.url,
            redirects: st.redirects,
            tainting: st.tainting,
            from_cache: st.from_cache,
            stale: st.stale,
            transfer: st.transfer,
            body: BodyStream { rx, encoded, info: st.info, end },
        })
    }

    /// Всё до чтения тела итогового ответа.
    async fn head(&self, req: FetchRequest, observer: Observed) -> Result<Stage, NetError> {
        let mut url = request_url(&req.url)?;
        let mut method = Method::from_bytes(req.method.as_bytes())
            .map_err(|e| NetError::Http(format!("method {}: {e}", req.method)))?;
        let start = headers::NavStart::of(&req);
        let mut body = req.body;
        let mut redirects = Vec::new();
        // Команда `setUserAgentOverride` и заголовки сессии — один список; скрипты service worker грузит браузер без них.
        let agent = req.agent.as_deref().filter(|_| !matches!(&req.kind, RequestKind::Subresource(s) if service_worker_script(s)));
        let own_hints = self.navigation.agent_hints(agent)?;
        let own_hints = own_hints.as_ref();
        let (nav_hints, sub_hints) = match own_hints {
            Some(_) => (self.navigation.hints_available(own_hints), self.subresource.hints_available(own_hints)),
            None => (self.nav_hints, self.sub_hints),
        };
        let extra = match &req.kind {
            RequestKind::Subresource(s) if subresource::worker_main_script(s) => crate::agent::worker_script(req.extra_headers, agent),
            RequestKind::Subresource(s) => crate::agent::blink(s, req.extra_headers, agent),
            RequestKind::Navigate | RequestKind::Nested(_) => crate::agent::browser(req.extra_headers, agent),
            // Заголовки сессии загрузка не получает: `DownloadURL` зовёт только `ApplyNetworkOverridesForDownload`
            // (`render_frame_host_impl.cc:8074`). Её `User-Agent` и `Accept-Language` команды — долг, `SPEC.md`.
            RequestKind::Download => Vec::new(),
        };
        let agent_ua = agent.is_some_and(|a| a.user_agent().is_some());
        let session = match &req.kind {
            RequestKind::Subresource(s) => SessionHeaders::new(s, &extra),
            RequestKind::Navigate | RequestKind::Nested(_) | RequestKind::Download => None,
        };
        let mut sub = match &req.kind {
            RequestKind::Subresource(s) => Some((s, State::new(session.as_ref().map_or(s, |x| &x.sub))?.with_top_frame(req.top_frame.as_deref())?)),
            RequestKind::Navigate | RequestKind::Nested(_) | RequestKind::Download => None,
        };
        if let Some((_, st)) = &sub
            && let Some(up) = st.upgraded(&url)
        {
            url = up;
        }
        let mut nested = match &req.kind {
            RequestKind::Nested(n) => Some(NestedState::new(n, req.user_activation)?),
            RequestKind::Navigate | RequestKind::Subresource(_) | RequestKind::Download => None,
        };
        // Клиентские подсказки: выбор по виду запроса и шагу.
        // `ch_context` — верхний уровень и предки (у подресурса — документ и
        // верхний уровень, без `top_frame` — документ): ответ первой стороны,
        // если все они одного сайта с URL (`StorageKey::IsThirdPartyContext`).
        // Политика документа (ADR 120) — у кадра и подресурса.
        let delegation = req.client_hints.as_ref().map(client_hints::Delegation::of).transpose()?;
        let (mut scope, ch_context): (Scope, Vec<Origin>) = match &req.kind {
            RequestKind::Navigate | RequestKind::Download => (Scope::top(), Vec::new()),
            RequestKind::Nested(n) => {
                let ancestors = n.ancestors.iter().map(|a| parse_origin(a)).collect::<Result<Vec<_>, _>>()?;
                (Scope::frame(&self.hints, &ancestors, delegation), ancestors)
            }
            RequestKind::Subresource(s) => {
                let top = req.top_frame.as_deref().map(parse_origin).transpose()?;
                let doc = parse_origin(&s.initiator)?;
                let scope = Scope::subresource(&self.hints, &doc, top.as_ref(), delegation);
                (scope, [doc].into_iter().chain(top).collect())
            }
        };
        // `Critical-CH` навигации верхнего уровня (`CriticalClientHintsThrottle`):
        // исходный запрос для перезапуска, подсказки самого первого запроса,
        // происхождения, по которым перезапуск уже был, место блока подсказок.
        let restart_from = matches!(req.kind, RequestKind::Navigate).then(|| (url.clone(), method.clone(), body.clone()));
        let mut first_hints: Option<HintSet> = None;
        let mut restarted: Vec<String> = Vec::new();
        let mut place = HintPlace::Initial;
        // Подсказки запроса после перезапуска: их получает и следующий редирект.
        let mut kept: Vec<(HeaderName, HeaderValue)> = Vec::new();
        let download = matches!(req.kind, RequestKind::Download);
        // Навигация уже уходила редиректом к другому происхождению.
        let mut crossed = false;
        // Цепочка уже уходила с надёжного адреса на ненадёжный.
        let mut downgraded = false;
        // Шаг цепочки отдан устаревшим (`Resource::StaleRevalidationRequested`).
        let mut stale = false;
        // Непрозрачный сайт верхнего уровня (`null`) — тождество документа из
        // запроса (как в его `NetworkIsolationKey`); без него — одно на весь
        // `fetch`. Навигация верхнего уровня — сайт своего URL.
        let opaque_top = match &req.kind {
            RequestKind::Subresource(_) | RequestKind::Nested(_) => req.opaque_top_level,
            RequestKind::Navigate | RequestKind::Download => None,
        }
        .unwrap_or_default();
        // Состояние навигации верхнего уровня; у прочих видов не используется.
        let mut top = match &req.kind {
            RequestKind::Navigate | RequestKind::Download => NavigationState::new(
                req.navigation_initiator.as_deref(),
                req.user_activation,
                req.navigation_referrer.as_deref(),
                req.navigation_referrer_policy,
            )?,
            RequestKind::Nested(_) | RequestKind::Subresource(_) => {
                NavigationState::new(None, false, None, req.navigation_referrer_policy)?
            }
        };
        loop {
            if let Some(o) = &observer {
                o.hop(method.as_str(), &url.to_string(), body.is_some());
            }
            self.direct(&url).map_or(&*self.guard, |d| &*d.guard).check_url(&url)?;
            // Навигация верхнего уровня: cookies по инициатору и методу, все
            // `Set-Cookie` принимаются (`ComputeSameSiteContextForResponse`).
            // Подресурс — по шагу Fetch, навигация кадра — по «site for
            // cookies» и инициатору; межсайтовым — только `SameSite=None`.
            let context_of = |same: bool| if same { SameSiteContext::SameSite } else { SameSiteContext::CrossSite };
            let mut flags = Flags::of(req.cache);
            let mut author = Vec::new();
            let mut accept_all_set_cookie = false;
            // Тип тела навигации — только при методе не GET/HEAD: смена метода
            // на редиректе его снимает (`RedirectUtil::UpdateHttpRequest`).
            let content_type = req
                .navigation_content_type
                .as_deref()
                .filter(|_| !matches!(method, Method::GET | Method::HEAD))
                .map(|value| BodyType { value, from_history: req.navigation_content_type_from_history });
            let (mut headers, wire, credentials, context, cookie_partition) = match (&mut sub, &mut nested) {
                (None, Some(state)) => {
                    let hop = state.hop(&url, method.as_str());
                    let hints = scope.hop(&self.hints, &url, nav_hints);
                    let place = if redirects.is_empty() { HintPlace::Initial } else { HintPlace::Redirect };
                    let (mut h, mut wire) =
                        self.navigation.build(&hop.headers, Some(state.nested.destination), content_type, (hints, own_hints), (start, place))?;
                    for (n, v) in flags.network_headers() {
                        h.insert(n, v);
                    }
                    let step = Step { method: &method, changed: method.as_str() != req.method, crossed, downgraded, first: redirects.is_empty(), agent_ua };
                    wire.names = session_navigation(&mut h, &extra, &hop.headers, flags.disable, step);
                    let part = CookiePartitionOf::new(state.nested.ancestors.last().map(String::as_str), !hop.first_party, opaque_top)?;
                    (h, Some(wire), true, context_of(hop.same_site), part)
                }
                (None, None) if download => {
                    let hop = top.hop(&url, method.as_str());
                    let (h, wire) = self.download.build(&hop.headers)?;
                    (h, Some(wire), true, hop.context, CookiePartitionOf::top_level(&url, opaque_top))
                }
                (None, None) => {
                    let hop = top.hop(&url, method.as_str());
                    let hints = scope.hop(&self.hints, &url, nav_hints);
                    first_hints.get_or_insert(hints);
                    let (mut h, mut wire) = self.navigation.build(&hop.headers, None, content_type, (hints, own_hints), (start, place))?;
                    keep_restart_hints(&mut h, &mut wire, &mut kept, place == HintPlace::Restart);
                    place = HintPlace::Redirect;
                    for (n, v) in flags.network_headers() {
                        h.insert(n, v);
                    }
                    let step = Step { method: &method, changed: method.as_str() != req.method, crossed, downgraded, first: redirects.is_empty(), agent_ua };
                    wire.names = session_navigation(&mut h, &extra, &hop.headers, flags.disable, step);
                    accept_all_set_cookie = true;
                    (h, Some(wire), true, hop.context, CookiePartitionOf::top_level(&url, opaque_top))
                }
                (Some((s, state)), _) => {
                    let mut hop = state.hop(&url, method.as_str())?;
                    flags = Flags::for_request(req.cache, &hop.author);
                    flags.allow_stale = req.stale == StaleMode::Accept;
                    hop.range_tail = subresource::range_after_cache(&hop.author, method.as_str(), flags.disable);
                    if let Some(need) = &hop.preflight {
                        let agent = session.as_ref().and_then(SessionHeaders::user_agent);
                        // `credentials_mode = kOmit` (preflight_controller.cc:129), тот же
                        // `NetworkAnonymizationKey`, что у запроса.
                        let anonymous = ConnKey::of(&req.kind, req.top_frame.as_deref(), &url, false, opaque_top)?;
                        self.preflight((s, req.top_frame.as_deref(), &anonymous, &observer), state, &hop, (need, agent), &url, flags.preflight()).await?;
                    }
                    let hints = scope.hop(&self.hints, &url, sub_hints);
                    let stack = flags.network_headers();
                    let build = || self.subresource.build(s, &hop, &stack, (hints, own_hints), scope.initial());
                    let (mut h, mut wire) = if req.stale == StaleMode::Revalidate { revalidation(build).await? } else { build()? };
                    if let Some(x) = &session {
                        wire.names = x.wire_names(&h, &hop, &stack, redirects.is_empty(), (self.subresource.blink_map(), scope.initial()));
                        x.apply((&mut h, &mut wire), &hop, &stack, (self.subresource.blink_map(), scope.initial()), redirects.is_empty(), downgraded)?;
                    }
                    author = hop.author.iter().map(|(n, _)| n.clone()).collect();
                    let part = CookiePartitionOf::new(req.top_frame.as_deref(), !hop.same_site, opaque_top)?;
                    (h, Some(wire), hop.credentials, context_of(hop.same_site), part)
                }
            };
            let wire = wire.map(|w| Wire { observer: observer.clone(), ..w });
            let conn = ConnKey::of(&req.kind, req.top_frame.as_deref(), &url, credentials, opaque_top)?;
            // Chrome: длина тела — и `0` у POST и PUT без тела.
            if body.is_some() || matches!(method, Method::POST | Method::PUT) {
                let len = body.as_ref().map_or(0, Vec::len);
                headers.insert(http::header::CONTENT_LENGTH, HeaderValue::from(len));
            }
            if credentials {
                let cookie = self.jar.get_cookie_header_partitioned(&url, context, cookie_partition.get());
                if !cookie.is_empty() {
                    headers.insert(COOKIE, cookie_value(&cookie)?);
                }
            }
            let request = cache::Request {
                method: method.as_str(),
                has_body: body.is_some(),
                key: partition(&req.kind, req.top_frame.as_deref(), req.navigation_initiator.as_deref(), &url)?.map(|p| p.key(&url)),
                flags,
                headers: cache_view(&headers, &flags, &author, wire.as_ref()),
            };
            let store_cookies = |headers: &HeaderMap| {
                // `Clear-Site-Data` раньше `Set-Cookie` того же ответа
                // (`URLRequestHttpJob::OnStartCompleted`): тот не сохраняется, даже
                // если URL ненадёжный и удаления нет (`ClearSiteDataHandler::Run`).
                match clear_site_data::cookies(headers) {
                    clear_site_data::Cookies::Keep => {}
                    order => {
                        if order == clear_site_data::Cookies::Clear && subresource::potentially_trustworthy(&url) {
                            self.jar.remove_site(&url, cookie_partition.get());
                        }
                        return;
                    }
                }
                let date = server_time(headers);
                for v in headers.get_all(SET_COOKIE) {
                    // Байты >0x7F не отбрасываются: `to_str` их отвергает, а Chrome
                    // принимает UTF-8 (kDisallowNonAsciiCookies выключен).
                    let s = String::from_utf8_lossy(v.as_bytes());
                    let s = s.as_ref();
                    if accept_all_set_cookie
                        || context == SameSiteContext::SameSite
                        || subresource::cross_site_cookie_allowed(s)
                    {
                        self.jar.set_response_cookie(s, &url, cookie_partition.get(), date);
                    }
                }
            };
            let mut pending = None;
            // HSTS (`URLRequestHttpJob::Create`): `http:` хоста под HSTS — до кэша
            // и сети внутренний редирект 307 на `https:`.
            let begin = match self.hsts.upgrade(&url, headers.get("origin")) {
                Some(i) => Err(i),
                None => Ok(cache::begin_wait(self.cache.as_deref(), request, cache::LOCK_TIMEOUT).await),
            };
            let resp = match begin {
                Err(i) => Answer {
                    status: i.status,
                    status_text: i.status_text,
                    version: i.version,
                    headers: i.headers,
                    lines: i.lines,
                    body: Body::Cached(Vec::new()),
                    from_cache: false,
                    transfer: i.transfer,
                    info: None,
                    started: None,
                },
                Ok(Begin::Miss) => return Err(NetError::CacheMiss(url.to_string())),
                Ok(Begin::Wait(_)) => unreachable!("begin_wait не возвращает Wait"),
                Ok(Begin::Hit(e)) => Answer::cached(&e, &method),
                Ok(Begin::Stale(e)) => {
                    stale = true;
                    Answer::cached(&e, &method)
                }
                Ok(Begin::Network(mut tx)) => {
                    let conditional = !tx.conditional.is_empty();
                    // Условные заголовки кэша — в конец, после `cookie`.
                    for (n, v) in tx.conditional.drain(..) {
                        headers.insert(n, v);
                    }
                    let request_time = cache::now();
                    let started = transfer::Start::now();
                    // Авторизация Basic (`HttpAuthController`): только при учётных
                    // данных, разрешающих её (`PRIVACY_MODE_DISABLED`); запись кэша
                    // области — упреждающе, учётные данные URL — после 401.
                    let auth_key = AuthKey::of(&url, req.top_frame.as_deref());
                    let may_auth = credentials && !headers.contains_key(http::header::AUTHORIZATION);
                    let mut first = headers.clone();
                    let own_auth = |on: bool| wire.clone().map(|w| Wire { own_auth: on, ..w });
                    // Упреждающая подстановка — только без имени в URL (`SelectPreemptiveAuth`).
                    let cached = (may_auth && url.user().is_empty())
                        .then(|| self.auth.lookup(&auth_key))
                        .flatten();
                    if let Some((_, v)) = &cached {
                        first.insert(http::header::AUTHORIZATION, v.clone());
                    }
                    let mut resp = self.send(method.clone(), &url, first, own_auth(cached.is_some()), body.clone(), &conn).await?;
                    if may_auth
                        && resp.status().as_u16() == 401
                        && let Some(realm) = basic_realm(resp.headers())
                    {
                        // Отказ: убирается запись только этой области и только с теми же
                        // данными (`InvalidateRejectedAuthFromCache`); иначе кэш цел.
                        if let Some((_, v)) = &cached {
                            self.auth.forget(&auth_key, &realm, v);
                        }
                        // Эмбеддед-учётка не для межсайтовых картинок (сайт без учёта
                        // схемы) и не для смешанного содержимого (`IsBannedCrossSiteAuth`).
                        let top = req.top_frame.as_deref().or(sub.as_ref().map(|(s, _)| s.initiator.as_str()));
                        let banned = matches!(&sub, Some((s, _)) if s.destination == Destination::Image)
                            && (!top.is_some_and(|t| same_site_ignoring_scheme(t, &url))
                                || (top.is_some_and(|t| t.starts_with("https:")) && !subresource::potentially_trustworthy(&url)));
                        // `SelectNextAuthIdentityToTry`: учётка URL, затем область кэша
                        // (источник REALM_LOOKUP) без учёта пути.
                        // Цикл `HandleAuthChallenge`: каждый источник не более раза,
                        // затем отказ (`identity_.source`).
                        let (mut url_tried, mut realm_tried) = (false, false);
                        let mut sent = cached.as_ref().map(|(_, v)| v.clone());
                        let mut realm = realm;
                        loop {
                            let next = if !banned && !url_tried && let Some(auth) = basic_from_url(&url) {
                                url_tried = true;
                                Some((auth, true))
                            } else if !realm_tried {
                                realm_tried = true;
                                self.auth.by_realm(&auth_key, &realm).map(|v| (v, false))
                            } else {
                                None
                            };
                            let Some((auth, source_url)) = next else { break };
                            if sent.as_ref() == Some(&auth) {
                                continue;
                            }
                            // `Set-Cookie` ответа 401 сохраняется.
                            store_cookies(resp.headers());
                            self.hsts.note(&url, resp.headers());
                            // `Cookie` снимается и считается заново
                            // (`URLRequestHttpJob::RestartTransaction`); условный запрос
                            // кэша идёт с копией прежних заголовков
                            // (`HttpCache::Transaction::EnsureMutableRequest`).
                            if !conditional {
                                let cookie = self.jar.get_cookie_header_partitioned(&url, context, cookie_partition.get());
                                headers = with_cookie(&headers, &cookie)?;
                            }
                            let mut again = headers.clone();
                            again.insert(http::header::AUTHORIZATION, auth.clone());
                            resp = self.send(method.clone(), &url, again, own_auth(true), body.clone(), &conn).await?;
                            sent = Some(auth.clone());
                            if resp.status().as_u16() != 401 {
                                self.auth.add(&auth_key, realm, auth);
                                break;
                            }
                            if !source_url {
                                self.auth.forget(&auth_key, &realm, &auth);
                            }
                            match basic_realm(resp.headers()) {
                                // Новая область — новый обработчик: поиск в кэше заново
                                // (учётка URL повторно не берётся, `embedded_identity_used_`).
                                Some(r) => {
                                    if r != realm {
                                        realm_tried = false;
                                    }
                                    realm = r;
                                }
                                None => break,
                            }
                        }
                    }
                    let lines = response_lines(&resp);
                    check_response_headers(&lines, resp.version())?;
                    let mut answer = Answer::network(resp, &lines, started);
                    if let Some(c) = &self.cache {
                        let head = Head {
                            status: answer.status,
                            status_text: answer.status_text.clone(),
                            version: answer.version.clone(),
                            headers: answer.lines.clone(),
                            decoded: answer.transfer.decoded,
                            request_time,
                            response_time: cache::now(),
                        };
                        match c.response(&mut tx, head) {
                            After::Validated(e) => answer = Answer::cached(&e, &method),
                            After::Forward { store, add } => {
                                if let Some((name, v)) = add
                                    && let (Ok(n), Ok(v)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(&v))
                                {
                                    answer.lines.push((name, latin1(v.as_bytes())));
                                    answer.headers.append(n, v);
                                }
                                if store {
                                    pending = Some((c.clone(), tx));
                                }
                            }
                        }
                    }
                    answer
                }
            };
            if credentials {
                store_cookies(&resp.headers);
            }
            self.hsts.note(&url, &resp.headers);
            // До перезапуска по `Critical-CH`: отброшенный им ответ сервер тоже отдал.
            if let Some(o) = &observer {
                o.received(Received {
                    status: resp.status,
                    status_text: &resp.status_text,
                    version: &resp.version,
                    headers: &resp.lines,
                    from_cache: resp.from_cache,
                    transfer: &resp.transfer,
                });
            }
            // `Clear-Site-Data` (`ClearSiteDataHandler::Run`): тип `"clientHints"`,
            // `"cookies"`, `"cache"` (и `"*"`) снимает набор `Accept-CH` происхождения ответа — на
            // надёжном URL, с учётными данными (иначе `LOAD_DO_NOT_SAVE_COOKIES`),
            // только первой стороне. До разбора `Accept-CH` этого ответа.
            if credentials
                && subresource::potentially_trustworthy(&url)
                && client_hints::clears_client_hints(&resp.lines)
            {
                let origin = Origin::from_url(&url);
                if !origin.is_opaque() && ch_context.iter().all(|o| same_site(o, &origin)) {
                    self.hints.set(&origin.serialize(), HintSet::EMPTY)?;
                }
            }
            // `Accept-CH` навигации верхнего уровня на надёжном URL — набор его
            // происхождения (и на редиректе); `Critical-CH` — перезапуск
            // навигации с исходного URL, если критичных подсказок не было.
            if let Some((start_url, start_method, start_body)) = &restart_from
                && subresource::potentially_trustworthy(&url)
            {
                let rh = ResponseHints::of(&resp.lines);
                let origin = Origin::from_url(&url);
                let key = origin.serialize();
                let before = self.hints.enabled(Some(&origin));
                if let Some(accept) = rh.accept {
                    self.hints.set(&key, accept)?;
                }
                if let (Some(accept), Some(critical)) = (rh.accept, rh.critical)
                    && !restarted.contains(&key)
                    && !critical.intersect(accept).is_empty()
                    && !critical.intersect(accept).is_subset(before)
                {
                    restarted.push(key);
                    let now = self.hints.enabled(Some(&origin)).intersect(nav_hints);
                    if !now.is_subset(first_hints.unwrap_or_default()) {
                        // Ответ отбрасывается (cookies его уже сохранены).
                        drop(pending.take());
                        url = start_url.clone();
                        method = start_method.clone();
                        body = start_body.clone();
                        redirects.clear();
                        downgraded = false;
                        top = NavigationState::new(
                            req.navigation_initiator.as_deref(),
                            req.user_activation,
                            req.navigation_referrer.as_deref(),
                            req.navigation_referrer_policy,
                        )?;
                        place = HintPlace::Restart;
                        continue;
                    }
                }
            }
            let status = resp.status;
            let redirect = match &sub {
                Some((s, state)) => {
                    state.cors_check(&resp.headers)?;
                    s.redirect
                }
                None => RedirectMode::Follow,
            };
            let is_redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
            // Пустой `Location` — не редирект (`HttpResponseHeaders::IsRedirect`).
            // Только первый `Location`; пустой — не редирект.
            // Из всех строк: `Location` с управляющими байтами в `HeaderMap` нет.
            let location: Option<Vec<u8>> = resp
                .lines
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(LOCATION.as_str()))
                .map(|(_, v)| v.chars().map(|c| c as u8).collect())
                .filter(|v: &Vec<u8>| !v.is_empty());
            if is_redirect && location.is_some() && redirect == RedirectMode::Error {
                return Err(NetError::Blocked(format!("redirect mode is error: {status} {url}")));
            }
            let location = location.filter(|_| redirect == RedirectMode::Follow);
            if let (true, Some(loc)) = (is_redirect, location) {
                if redirects.len() == MAX_REDIRECTS {
                    return Err(NetError::TooManyRedirects);
                }
                // Тело редиректа не читается (`DoneReadingRedirectResponse`).
                if let Some((c, tx)) = pending.take() {
                    c.store(tx, Vec::new(), Some(0));
                }
                let loc = escape_invalid_utf8(&loc);
                let mut next = Url::join(&url, &loc);
                if !next.is_valid() {
                    return Err(NetError::InvalidRedirect(format!("Location {loc}")));
                }
                check_scheme(&next)?;
                // `RedirectInfo::ComputeRedirectInfo`: без своего фрагмента —
                // фрагмент исходного URL.
                if !next.has_fragment_identifier() {
                    next.set_fragment_identifier(url.fragment_identifier());
                }
                let policy = resp
                    .headers
                    .get("referrer-policy")
                    .and_then(|v| v.to_str().ok());
                // Fetch «HTTP-redirect fetch» шаг 12: 301/302 с POST и 303
                // (кроме HEAD) — GET без тела.
                let to_get = (matches!(status, 301 | 302) && method == Method::POST)
                    || (status == 303 && method != Method::HEAD);
                let method_changed = to_get && method != Method::GET;
                if let Some((_, state)) = &mut sub {
                    state.redirect(&url, &next, policy)?;
                }
                if let Some(state) = &mut nested {
                    state.redirect(&url, &next, policy, method_changed);
                }
                if matches!(req.kind, RequestKind::Navigate | RequestKind::Download) {
                    top.redirect(&url, &next, policy, method_changed);
                }
                if to_get {
                    if method_changed
                        && let Some((_, state)) = &mut sub
                    {
                        state.drop_body_headers();
                    }
                    method = Method::GET;
                    body = None;
                }
                redirects.push(Redirect {
                    url: url.to_string(),
                    status,
                    location: next.to_string(),
                    status_text: resp.status_text.clone(),
                    version: resp.version.clone(),
                    headers: resp.lines.clone(),
                    transfer: resp.transfer.clone(),
                });
                let leaves = Origin::from_url(&url) != Origin::from_url(&next);
                // Загрузка на чужой источник не идёт (`RedirectMode::kManual`): ответ — само перенаправление.
                if !(download && leaves) {
                    crossed |= leaves;
                    downgraded |= subresource::potentially_trustworthy(&url) && !subresource::potentially_trustworthy(&next);
                    url = next;
                    continue;
                }
            }
            let tainting = sub.as_ref().map_or(ResponseTainting::Basic, |(_, state)| state.tainting());
            let out_headers = page_headers(&resp.lines);
            let (version, status_text, from_cache) = (resp.version, resp.status_text, resp.from_cache);
            let (transfer, info, started) = (resp.transfer, resp.info, resp.started);
            return Ok(Stage {
                status,
                status_text,
                version,
                headers: out_headers,
                url: url.to_string(),
                redirects,
                tainting,
                from_cache,
                stale,
                transfer,
                info,
                started,
                body: resp.body,
                pending,
            });
        }
    }
}

/// Итоговый ответ до чтения тела.
struct Stage {
    status: u16,
    status_text: String,
    version: String,
    headers: Vec<(String, String)>,
    url: String,
    redirects: Vec<Redirect>,
    tainting: ResponseTainting,
    from_cache: bool,
    stale: bool,
    transfer: Transfer,
    info: Option<wreq::conn_info::RequestInfo>,
    /// Начало сетевого запроса итогового ответа; у кэша — `None`.
    started: Option<transfer::Start>,
    body: Body,
    pending: Option<(Arc<Cache>, cache::Tx)>,
}

/// Читает тело и отдаёт куски; выходит, когда получатель сброшен (даже при
/// блокировке на сокете), и тогда `resp` сбрасывается вместе с соединением.
///
/// Транзакция кэша (`pending`): пока тело не больше записи кэша, сеть читается
/// независимо от потребителя (куски копятся в очереди `backlog` и в `kept` как общие
/// `Bytes`, память ограничена `entry_limit`); чистый конец тела — `store` и
/// освобождение ключа, даже если потребитель не дочитал. Тело больше записи —
/// кэширование прекращается, ключ освобождается сразу, дальше поток идёт с
/// противодавлением потребителя. Уход потребителя до конца тела (одна ветка:
/// `closed` или отказ `reserve`) — `abandon`: прежняя запись ключа снимается
/// (`HttpCache::Writers::RemoveTransaction(success=false)`, `http_cache_writers.cc:
/// 195-210`; усечённая запись требует докачки по `Range`, у кэша её нет — doom).
/// Запись — до закрытия канала: следующий запрос, начатый после конца тела,
/// уже видит её.
async fn pump(
    resp: wreq::Response,
    limit: Option<u64>,
    tx: tokio::sync::mpsc::Sender<Result<Vec<u8>, NetError>>,
    pending: Option<(Arc<Cache>, cache::Tx)>,
    ended: Option<(transfer::Start, Arc<std::sync::atomic::AtomicU64>)>,
    info: Option<wreq::conn_info::RequestInfo>,
) {
    use http_body_util::BodyExt;
    let mut body = wreq::Body::from(resp);
    let mut total = 0u64;
    let mut pending = pending;
    let mut kept = Vec::new();
    let mut backlog = std::collections::VecDeque::new();
    // `Some(None)` — чистый конец, `Some(Some(e))` — ошибка; отдаются после очереди.
    let mut end: Option<Option<NetError>> = None;
    let release = |p: &mut Option<(Arc<Cache>, cache::Tx)>| {
        if let Some((c, t)) = p.take() {
            c.abandon(t);
        }
    };
    loop {
        if end.is_some() && backlog.is_empty() {
            if let Some(Some(e)) = end {
                let _ = tx.send(Err(e)).await;
            }
            return;
        }
        let read = end.is_none() && (pending.is_some() || backlog.is_empty());
        tokio::select! {
            () = tx.closed() => {
                release(&mut pending);
                return;
            }
            permit = tx.reserve(), if !backlog.is_empty() => {
                let Ok(permit) = permit else {
                    release(&mut pending);
                    return;
                };
                if let Some(data) = backlog.pop_front() {
                    permit.send(Ok(AsRef::<[u8]>::as_ref(&data).to_vec()));
                }
            }
            frame = body.frame(), if read => match frame {
                None => {
                    if let Some((s, slot)) = &ended {
                        let ms = s.ms_at(std::time::Instant::now());
                        slot.store(ms.to_bits(), std::sync::atomic::Ordering::Release);
                    }
                    if let Some((c, t)) = pending.take() {
                        c.store(t, kept.concat(), info.as_ref().map(wreq::conn_info::RequestInfo::encoded_body_bytes));
                    }
                    kept = Vec::new();
                    end = Some(None);
                }
                Some(Err(e)) => {
                    release(&mut pending);
                    end = Some(Some(map_body_err(e)));
                }
                Some(Ok(f)) => {
                    let Ok(data) = f.into_data() else { continue };
                    total += data.len() as u64;
                    if let Some(max) = limit
                        && total > max
                    {
                        release(&mut pending);
                        end = Some(Some(NetError::BodyTooLarge(max)));
                        continue;
                    }
                    if let Some((c, _)) = &pending {
                        if total > c.entry_limit() {
                            release(&mut pending);
                            kept = Vec::new();
                        } else {
                            kept.push(data.clone());
                        }
                    }
                    backlog.push_back(data);
                }
            },
        }
    }
}

/// Раздел кэша шага `url` (Chromium `IsolationInfo` запроса и префиксы
/// `GenerateCacheKey`): навигация верхнего уровня — сайт URL шага дважды,
/// `cn_` при инициаторе другого сайта; кадр — сайт верхнего уровня
/// (последний предок) и сайт URL кадра, `s_`; подресурс — `top_frame` и сайт
/// инициатора. Верхний уровень неизвестен — `None` (мимо кэша).
fn partition(
    kind: &RequestKind,
    top_frame: Option<&str>,
    navigation_initiator: Option<&str>,
    url: &Url,
) -> Result<Option<Partition>, NetError> {
    let here = Origin::from_url(url);
    Ok(match kind {
        RequestKind::Navigate | RequestKind::Download => {
            let cross_site_initiator = match navigation_initiator {
                Some(i) => !same_site(&parse_origin(i)?, &here),
                None => false,
            };
            Partition::new(KeyKind::MainFrame { cross_site_initiator }, &here, &here)
        }
        RequestKind::Nested(n) => match n.ancestors.last() {
            Some(top) => Partition::new(KeyKind::SubframeDocument, &parse_origin(top)?, &here),
            None => None,
        },
        RequestKind::Subresource(s) => match top_frame {
            Some(top) => Partition::new(KeyKind::Resource, &parse_origin(top)?, &parse_origin(&s.initiator)?),
            None => None,
        },
    })
}

/// Ключ группы соединений шага сверх пункта назначения (Chrome
/// `ClientSocketPool::GroupId`, client_socket_pool_manager.cc:104-109; те же
/// поля в `SpdySessionKey` и `SSLClientSessionCache::Key`): privacy mode и
/// `NetworkAnonymizationKey`. Разделение по нему Chrome включает по умолчанию
/// (`NetworkAnonymizationKey::PartitionByDefault`, chrome_main_delegate.cc:1108).
/// Разные ключи — разные соединения, сессии HTTP/2 и возобновление TLS.
struct ConnKey {
    /// `URLRequest::allow_credentials` (Fetch «includeCredentials»); без них —
    /// `PRIVACY_MODE_ENABLED` (`URLRequestHttpJob::DeterminePrivacyMode`;
    /// клиентские сертификаты разрешены: `kOmitCorsClientCert` выключен).
    credentials: bool,
    /// Сайт верхнего уровня; непрозрачный — тождество документа.
    top: Result<String, PartitionNonce>,
    /// Сайт кадра отличается от сайта верхнего уровня (`CreateFromFrameSite`).
    cross_site: bool,
}

impl ConnKey {
    /// Ключ шага `url` по виду запроса (`IsolationInfo` Chrome): навигация
    /// верхнего уровня — сайт URL шага; кадр — сайт верхнего уровня
    /// (последний предок) и сайт URL кадра; подресурс — `top_frame` (без него —
    /// сам документ) и сайт инициатора.
    fn of(
        kind: &RequestKind,
        top_frame: Option<&str>,
        url: &Url,
        credentials: bool,
        opaque: PartitionNonce,
    ) -> Result<Self, NetError> {
        let (top, frame) = match kind {
            RequestKind::Navigate | RequestKind::Download => (None, Origin::from_url(url)),
            RequestKind::Nested(n) => (n.ancestors.last().map(String::as_str), Origin::from_url(url)),
            RequestKind::Subresource(s) => (top_frame, parse_origin(&s.initiator)?),
        };
        let top = top.map(parse_origin).transpose()?;
        Ok(Self::new(top.as_ref().unwrap_or(&frame), &frame, credentials, opaque))
    }

    /// `opaque` — тождество непрозрачного верхнего уровня. Тождества
    /// непрозрачного кадра в запросе нет: внутри непрозрачного верхнего уровня
    /// он считается тем же сайтом (в Chrome так только у самого документа).
    fn new(top: &Origin, frame: &Origin, credentials: bool, opaque: PartitionNonce) -> Self {
        let (top, frame) = (cache::site(top), cache::site(frame));
        Self { credentials, cross_site: top != frame, top: top.ok_or(opaque) }
    }

    fn group(&self) -> wreq::Group {
        let mut g = wreq::Group::default();
        if !self.credentials {
            g.privacy_mode_enabled(true);
        }
        match &self.top {
            Ok(site) => g.network_anonymization_key(site, self.cross_site),
            Err(nonce) => g.network_anonymization_key_opaque(nonce.id(), self.cross_site),
        };
        g
    }
}

/// Часы сервера по первому `Date` ответа, мкс эпохи (`HttpResponseHeaders::GetDateValue`).
fn server_time(headers: &HeaderMap) -> Option<i64> {
    cache::parse_date(headers.get(http::header::DATE)?.to_str().ok()?)
}

/// Раздел cookies шага (`CookiePartitionKey::FromNetworkIsolationKey`).
pub(crate) enum CookiePartitionOf {
    /// Верхний уровень неизвестен (подресурс без `top_frame`).
    Unknown,
    Key(CookiePartitionKey),
}

impl CookiePartitionOf {
    /// Верхний уровень — происхождение `top` (ASCII; `None` — неизвестен),
    /// `cross` — межсайтовый предок (не первая сторона «site for cookies»);
    /// непрозрачное — сайт `opaque` (раздел только в памяти).
    pub(crate) fn new(top: Option<&str>, cross: bool, opaque: PartitionNonce) -> Result<Self, NetError> {
        let Some(top) = top else {
            return Ok(Self::Unknown);
        };
        Ok(Self::Key(match cache::site(&parse_origin(top)?) {
            Some(site) => CookiePartitionKey::new(site, cross),
            None => CookiePartitionKey::opaque(opaque, cross),
        }))
    }

    /// Навигация верхнего уровня: сайт самого URL, без межсайтового предка.
    fn top_level(url: &Url, opaque: PartitionNonce) -> Self {
        Self::Key(CookiePartitionKey::top_level(url).unwrap_or_else(|| CookiePartitionKey::opaque(opaque, false)))
    }

    pub(crate) fn get(&self) -> Option<&CookiePartitionKey> {
        match self {
            Self::Unknown => None,
            Self::Key(k) => Some(k),
        }
    }
}

/// Ответ шага: из сети или из кэша.
struct Answer {
    status: u16,
    status_text: String,
    version: String,
    /// Для логики сети; без значений, которых не принимает `HeaderValue`.
    headers: HeaderMap,
    /// Для наблюдателя и кэша: все строки (Latin-1) в порядке и регистре провода; странице — [`page_headers`].
    lines: Vec<(String, String)>,
    body: Body,
    from_cache: bool,
    transfer: Transfer,
    info: Option<wreq::conn_info::RequestInfo>,
    started: Option<transfer::Start>,
}

/// Фраза статуса: с провода (wreq-proto кладёт её, если она не каноническая), у HTTP/2 — пусто.
fn status_text(resp: &wreq::Response) -> String {
    match resp.version() {
        http::Version::HTTP_09 | http::Version::HTTP_10 | http::Version::HTTP_11 => {
            match resp.extensions().get::<wreq_proto::ext::ReasonPhrase>() {
                Some(r) => String::from_utf8_lossy(r.as_ref()).into_owned(),
                None => resp.status().canonical_reason().unwrap_or("").to_string(),
            }
        }
        _ => String::new(),
    }
}

enum Body {
    Network(Box<wreq::Response>),
    Cached(Vec<u8>),
}

impl Answer {
    fn network(resp: wreq::Response, lines: &[(String, Vec<u8>)], started: transfer::Start) -> Answer {
        let (transfer, info) = transfer::of_response(&resp, started);
        Answer {
            status: resp.status().as_u16(),
            status_text: status_text(&resp),
            version: format!("{:?}", resp.version()),
            headers: resp.headers().clone(),
            lines: lines.iter().map(|(n, v)| (n.clone(), latin1(v))).collect(),
            body: Body::Network(Box::new(resp)),
            from_cache: false,
            transfer,
            info,
            started: Some(started),
        }
    }

    /// Запись кэша; у `HEAD` — без тела.
    fn cached(e: &Entry, method: &Method) -> Answer {
        let mut headers = HeaderMap::with_capacity(e.headers.len());
        for (n, v) in &e.headers {
            if let (Ok(n), Ok(v)) = (HeaderName::from_bytes(n.as_bytes()), HeaderValue::from_bytes(v.as_bytes())) {
                headers.append(n, v);
            }
        }
        Answer {
            status: e.status,
            status_text: e.status_text.clone(),
            version: e.version.clone(),
            headers,
            lines: e.headers.clone(),
            body: Body::Cached(if *method == Method::HEAD { Vec::new() } else { e.body.clone() }),
            from_cache: true,
            // Chrome: у попадания в кэш — байты, прочитанные из записи (`prefilter_bytes_read`,
            // `url_request.cc:GetRawBodyBytes`); у `HEAD` тело не читают — 0; у записи без поля — неизвестно.
            transfer: Transfer {
                decoded: e.decoded,
                encoded_body_size: if *method == Method::HEAD { Some(0) } else { e.encoded_body_size },
                ..Transfer::default()
            },
            info: None,
            started: None,
        }
    }
}

/// Пробел и табуляция по краям (`HttpUtil::ValuesIterator`).
fn trim_lws(v: &[u8]) -> &[u8] {
    let is = |b: &u8| *b == b' ' || *b == b'\t';
    let start = v.iter().position(|b| !is(b)).unwrap_or(v.len());
    let end = v.iter().rposition(|b| !is(b)).map_or(start, |i| i + 1);
    &v[start..end]
}

/// Значения по запятым вне кавычек, без LWS по краям (`HttpUtil::ValuesIterator`).
fn split_values(v: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let (mut start, mut in_quote, mut escaped) = (0, false, false);
    for (i, &c) in v.iter().enumerate() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_quote = false;
            }
        } else if c == b'"' {
            in_quote = true;
        } else if c == b',' {
            out.push(trim_lws(&v[start..i]));
            start = i + 1;
        }
    }
    out.push(trim_lws(&v[start..]));
    out
}

/// `HeadersContainMultipleCopiesOfField`: значения (у коалесцируемых заголовков
/// `HttpResponseHeaders::AddHeader` режет строки по запятым, пустые остаются)
/// сравниваются с первым как строки.
fn has_distinct_copies(lines: &[(String, Vec<u8>)], name: &HeaderName, split: bool) -> bool {
    let mut parts = lines.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name.as_str())).flat_map(|(_, v)| {
        let whole: &[u8] = v;
        let items: Vec<&[u8]> = if split { whole.split(|b| *b == b',').collect() } else { vec![whole] };
        items.into_iter().map(trim_lws)
    });
    match parts.next() {
        Some(first) => parts.any(|p| p != first),
        None => false,
    }
}

/// `HttpStreamParser::kMaxHeaderBufSize` (http_stream_parser.h:169).
const MAX_HEADER_BUF_SIZE: usize = 256 * 1024;

/// Предел головы HTTP/1.x, проверки `HttpStreamParser::ValidateHeaders` (HTTP/1.x) и
/// `spdy_http_utils` (HTTP/2): разные копии `Location` (не коалесцируется) и
/// `Content-Disposition` — сетевая ошибка (подозрение на смуглинг); для HTTP/1.x
/// без chunked (`IsChunkEncoded`: версия не ниже 1.1 и значение `chunked`) то же
/// для `Content-Length`.
fn check_response_headers(h: &[(String, Vec<u8>)], version: http::Version) -> Result<(), NetError> {
    let invalid = |kind, text: &str| Err(NetError::InvalidResponse(kind, text.into()));
    let http1 = matches!(version, http::Version::HTTP_09 | http::Version::HTTP_10 | http::Version::HTTP_11);
    if http1 {
        // Незаконченную голову такого размера отвергает `wreq-proto`, законченная доходит сюда. Разобранные строки
        // короче сырых (обрезанные пробелы, пропущенные строки), поэтому отказ не бывает лишним.
        let head: usize = "HTTP/1.1 200\r\n\r\n".len() + h.iter().map(|(n, v)| n.len() + v.len() + ":\r\n".len()).sum::<usize>();
        if head > MAX_HEADER_BUF_SIZE {
            return invalid(ResponseError::HeadersTooBig, "response headers are too big");
        }
        let chunked = version == http::Version::HTTP_11
            && h.iter().filter(|(n, _)| n.eq_ignore_ascii_case("transfer-encoding")).any(|(_, v)| {
                split_values(v).into_iter().any(|t| t.eq_ignore_ascii_case(b"chunked"))
            });
        if !chunked && has_distinct_copies(h, &http::header::CONTENT_LENGTH, true) {
            return invalid(ResponseError::MultipleContentLength, "response has multiple distinct Content-Length headers");
        }
    }
    if has_distinct_copies(h, &http::header::CONTENT_DISPOSITION, true) {
        return invalid(
            ResponseError::MultipleContentDisposition,
            "response has multiple distinct Content-Disposition headers",
        );
    }
    if has_distinct_copies(h, &LOCATION, false) {
        return invalid(ResponseError::MultipleLocation, "response has multiple distinct Location headers");
    }
    Ok(())
}

/// Байт → U+00XX.
pub(crate) fn latin1(v: &[u8]) -> String {
    v.iter().map(|b| char::from(*b)).collect()
}

/// Заголовки ответа для страницы: имена строчными, в порядке первого появления, значения имени подряд.
fn page_headers(lines: &[(String, String)]) -> Vec<(String, String)> {
    let mut names: Vec<String> = Vec::new();
    for (n, _) in lines {
        if !names.iter().any(|x| x.eq_ignore_ascii_case(n)) {
            names.push(n.to_ascii_lowercase());
        }
    }
    let mut out = Vec::with_capacity(lines.len());
    for name in &names {
        out.extend(lines.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| (name.clone(), v.clone())));
    }
    out
}

/// Все строки заголовков ответа. HTTP/1.x — как на проводе (`ResponseHeaderLines` из wreq-proto): регистр имён,
/// порядок, значения с управляющими байтами. HTTP/2 — имена строчные, повторы имени подряд на месте первого: так же
/// их хранит Chrome (`quiche::HttpHeaderBlock::AppendValueOrAddHeader`).
fn response_lines(resp: &wreq::Response) -> Vec<(String, Vec<u8>)> {
    match resp.extensions().get::<wreq_proto::ext::ResponseHeaderLines>() {
        Some(l) => l.iter().map(|(n, v)| (latin1(n), v.to_vec())).collect(),
        None => resp.headers().iter().map(|(n, v)| (n.as_str().to_string(), v.as_bytes().to_vec())).collect(),
    }
}

/// Что браузер ставит в запрос скрипта воркера до сессии, по порядку (`browser_initiated_resource_request.cc:18-60`).
const BROWSER_SETTINGS: [&str; 3] = ["dnt", "sec-gpc", "save-data"];

/// Заголовки сессии отладчика у подресурса. Blink ставит их в запрос сам (`InspectorNetworkAgent::PrepareRequest`,
/// `SetHttpHeaderField`), поэтому запреты Fetch на заголовки страницы ([`subresource::author_headers`]) на них не
/// действуют: `Via`, `Date`, `Cookie`, `User-Agent` и подобные уходят в сеть и не требуют предварительного запроса.
/// Снятое у Chrome 157 — `SPEC.md`.
struct SessionHeaders {
    /// Запрос страницы, в котором разрешённые автору заголовки сессии заменили одноимённые или встали в конец: они
    /// участвуют в предварительном запросе CORS и снимаются на редиректе, как авторские.
    sub: Subresource,
    /// Имена автора в порядке вставки в `HTTPHeaderMap`.
    author: Vec<String>,
    /// Имена заголовков сессии.
    names: Vec<String>,
    /// Они же в написании для HTTP/1.1.
    written: Vec<String>,
    /// Запрещённые автору.
    browser: Vec<(HeaderName, HeaderValue)>,
}

/// Скрипты service worker грузит браузер: агента страницы у их запросов нет.
fn service_worker_script(s: &Subresource) -> bool {
    matches!(
        s.destination,
        Destination::ServiceWorker
            | Destination::ServiceWorkerUpdateImport
            | Destination::ServiceWorkerImportScripts
            | Destination::ServiceWorkerModuleImport
    )
}

impl SessionHeaders {
    fn new(s: &Subresource, extra: &[(String, String)]) -> Option<SessionHeaders> {
        if extra.is_empty() || service_worker_script(s) {
            return None;
        }
        let page = subresource::request_headers(s);
        let page: Vec<&str> = page.iter().map(|(n, _)| n.as_str()).collect();
        let mut out = SessionHeaders {
            sub: s.clone(),
            author: header_map::author_insertion(&page, s.source).into_iter().map(str::to_string).collect(),
            names: Vec::new(),
            written: Vec::new(),
            browser: Vec::new(),
        };
        for (n, v) in extra {
            let lower = n.to_ascii_lowercase();
            // `ByteString` Blink: вне Latin-1 — `?`.
            let v: String = v.chars().map(|c| if u32::from(c) < 0x100 { c } else { '?' }).collect();
            // Имя, уже заданное страницей, сохраняет её написание (`HTTPHeaderMap::Set`).
            let mut written = n.clone();
            if subresource::author_headers(&[(lower.clone(), v.clone())]).is_empty() {
                let bytes: Vec<u8> = v.chars().map(|c| c as u8).collect();
                let (Ok(name), Ok(value)) = (HeaderName::from_bytes(lower.as_bytes()), HeaderValue::from_bytes(&bytes)) else { continue };
                out.browser.retain(|(m, _)| *m != name);
                out.browser.push((name, value));
            } else {
                let list = &mut out.sub.headers;
                match list.iter().position(|(m, _)| m.eq_ignore_ascii_case(&lower)) {
                    Some(i) => {
                        written.clone_from(&list[i].0);
                        list[i].1 = v;
                        let mut at = 0;
                        list.retain(|(m, _)| {
                            at += 1;
                            at <= i + 1 || !m.eq_ignore_ascii_case(&lower)
                        });
                    }
                    None => list.push((n.clone(), v)),
                }
            }
            out.names.push(lower);
            out.written.push(written);
        }
        Some(out)
    }

    /// `User-Agent` сессии — и в предварительном запросе.
    fn user_agent(&self) -> Option<&HeaderValue> {
        self.browser.iter().find(|(n, _)| *n == USER_AGENT).map(|(_, v)| v)
    }

    /// Главный скрипт воркера: его запрашивает браузер в режиме `same-origin`; зависимости графа модулей (`cors`) — Blink.
    fn worker_main(&self) -> bool {
        matches!(self.sub.destination, Destination::Worker | Destination::SharedWorker) && self.sub.mode == crate::RequestMode::SameOrigin
    }

    /// Имена сессии для [`Wire::names`] — кроме тех, что на этом шаге ставит сеть на своё место: `Range` после кэша,
    /// заголовки флагов кэша `stack`, `Cookie` хранилища после редиректа, — и тех, что Blink поставил до сессии (подсказки
    /// `initial`, `User-Agent`): `HTTPHeaderMap::Set` меняет значение, написание остаётся. `headers` — запрос до сессии: у
    /// скрипта воркера так же остаётся написание настроек, которые поставил браузер.
    fn wire_names(
        &self,
        headers: &HeaderMap,
        hop: &Hop,
        stack: &[(HeaderName, HeaderValue)],
        first: bool,
        (blink_map, initial): (&[&str], HintSet),
    ) -> Arc<Vec<(HeaderName, String)>> {
        let blink = !self.worker_main();
        let network = |n: &str| {
            (hop.range_tail && n == "range")
                || (!first && n == "cookie")
                || stack.iter().any(|(s, _)| s == n)
                || if blink { headers::set_by_blink(n, blink_map, initial) } else { BROWSER_SETTINGS.contains(&n) && headers.contains_key(n) }
        };
        let mut own: Vec<(String, String)> =
            self.written.iter().filter(|n| !network(&n.to_ascii_lowercase())).map(|n| (n.clone(), String::new())).collect();
        // Запрос браузера уже в порядке `agent::browser`.
        if blink {
            own.sort();
        }
        headers::extra_names(&own)
    }

    /// Заголовки сессии в собранный запрос шага и порядок обхода `HTTPHeaderMap` с ними. `Cookie` — только на первом
    /// шаге: на редиректе его снимает сеть (`url_loader.cc`, `FollowRedirect`), дальше — cookies хранилища. После ухода
    /// с надёжного адреса (`downgraded`) — без [`sec_header`].
    fn apply(
        &self,
        (headers, wire): (&mut HeaderMap, &mut Wire),
        hop: &Hop,
        stack: &[(HeaderName, HeaderValue)],
        (blink_map, initial): (&[&str], HintSet),
        first: bool,
        downgraded: bool,
    ) -> Result<(), NetError> {
        let before: Vec<HeaderName> =
            BROWSER_SETTINGS.into_iter().filter(|n| headers.contains_key(*n)).map(HeaderName::from_static).collect();
        for (n, v) in &self.browser {
            if (*n != COOKIE || first) && !(downgraded && sec_header(n.as_str())) {
                headers.insert(n.clone(), v.clone());
            }
        }
        // Подсказки без `Sec-` (`Save-Data`, `DPR`): сессия ставит своё значение поверх профиля.
        for (n, v) in hop.author.iter().filter(|(n, _)| client_hints::index(n).is_some() && self.names.contains(n)) {
            let (n, v) = headers::author_header(n, v, Arc::make_mut(&mut wire.raw))?;
            headers.insert(n, v);
        }
        if self.worker_main() {
            // Главный скрипт воркера запрашивает браузер, `HTTPHeaderMap` нет: заголовки сессии — за `Accept` и настройками
            // приватности (`worker_script_fetcher.cc:413-423`), в порядке `agent::browser`.
            let mut map: Vec<HeaderName> = vec![http::header::ACCEPT];
            map.extend(before);
            for n in self.written.iter().filter_map(|n| HeaderName::from_bytes(n.as_bytes()).ok()) {
                if headers.contains_key(&n) && !map.contains(&n) && !stack.iter().any(|(s, _)| *s == n) {
                    map.push(n);
                }
            }
            let mut rest: Vec<(&HeaderName, &usize)> = wire.map.iter().filter(|(n, _)| !map.contains(n)).collect();
            rest.sort_by_key(|(_, i)| **i);
            let rest: Vec<HeaderName> = rest.into_iter().map(|(n, _)| n.clone()).collect();
            map.extend(rest);
            wire.map = Arc::new(map.into_iter().enumerate().map(|(i, n)| (n, i)).collect());
            return Ok(());
        }
        let mut list: Vec<&str> = Vec::new();
        if subresource::blink_sets_origin(&self.sub) {
            list.push("origin");
        }
        // Вставка Blink: автор, подсказки (`resource_request_utils.cc:169`), `User-Agent` (`frame_fetch_context.cc:424`) и
        // лишь затем сессия (`:447`); повтор имени места не меняет.
        list.extend(self.author.iter().map(String::as_str).filter(|n| !(hop.range_tail && *n == "range")));
        list.extend(blink_map.iter().copied().filter(|n| headers::set_by_blink(n, blink_map, initial)));
        list.extend(self.names.iter().map(String::as_str).filter(|n| !(hop.range_tail && *n == "range")));
        let session = |n: &str| self.names.iter().any(|m| m == n) && headers.contains_key(n) && !stack.iter().any(|(s, _)| s == n);
        let map = header_map::iteration_order(&list)
            .into_iter()
            .filter_map(|i| HeaderName::from_bytes(list[i].as_bytes()).ok())
            .filter(|n| wire.map.contains_key(n) || session(n.as_str()))
            .enumerate()
            .map(|(i, n)| (n, i))
            .collect();
        wire.map = Arc::new(map);
        Ok(())
    }
}

/// Сеть Chrome не начинает запрос с таким заголовком сессии отладчика (`net::ERR_INVALID_ARGUMENT`):
/// `IsRequestHeaderSafe` (`services/network/public/cpp/header_util.cc:75-126`), у подресурса ещё `Origin` и `Sec-*` кроме
/// допустимых (`ContainsForbiddenSecurityHeader`, `:140-212`). Рукопожатия WebSocket не касается: там лишнее отброшено.
pub fn session_header_refused(name: &str, value: &str, navigation: bool) -> bool {
    let n = name.to_ascii_lowercase();
    let mut list = value.split(',').map(|t| t.trim_matches([' ', '\t'])).filter(|t| !t.is_empty());
    let unsafe_name = match n.as_str() {
        "connection" => list.any(|t| !t.eq_ignore_ascii_case("close") && !t.eq_ignore_ascii_case("keep-alive")),
        "accept-encoding" => accept_encodings(value).is_none_or(|e| e.iter().any(|e| matches!(e.as_str(), "dcb" | "dcz" | "*"))),
        "x-http-method" | "x-http-method-override" | "x-method-override" => {
            list.any(|t| ["connect", "trace", "track"].iter().any(|m| t.eq_ignore_ascii_case(m)))
        }
        _ => headers::extra_unsafe(&n, value),
    };
    let security = || match n.as_str() {
        "origin" => true,
        "sec-purpose" => value.len() >= 256,
        "sec-gpc" => value != "1",
        "sec-browsing-topics" => value.len() >= 1024,
        "sec-shared-storage-writable" => value != "?1",
        "sec-shared-storage-data-origin" => value.len() > 267,
        "sec-speculation-tags" => false,
        _ => n.starts_with("sec-") && !n.starts_with("sec-ch-"),
    };
    unsafe_name || (!navigation && security())
}

/// `HttpUtil::ParseAcceptEncoding` (`net/http/http_util.cc:1208`): кодировки с ненулевым весом строчными; `None` — значение
/// не разобрано; ничего не названо — `*`.
fn accept_encodings(value: &str) -> Option<Vec<String>> {
    let blank = |c: char| c == ' ' || c == '\t';
    if value.contains('"') {
        return None;
    }
    let mut out = Vec::new();
    for entry in value.split(',').filter(|e| !e.is_empty()) {
        let (name, weight) = match entry.split_once(';') {
            None => (entry.trim_matches(blank), None),
            Some((n, p)) => {
                let (k, q) = p.split_once('=')?;
                if !k.trim_matches(blank).eq_ignore_ascii_case("q") {
                    return None;
                }
                (n.trim_matches(blank), Some(q.trim_matches(blank)))
            }
        };
        if name.contains(blank) {
            return None;
        }
        let taken = match weight {
            None => true,
            Some(q) if q.starts_with('1') => "1.000".starts_with(q).then_some(true)?,
            Some("0") => false,
            Some(q) => {
                let digits = q.strip_prefix("0.").filter(|d| (1..=3).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))?;
                digits.bytes().any(|b| b != b'0')
            }
        };
        if taken {
            out.push(name.to_ascii_lowercase());
        }
    }
    if out.is_empty() {
        out.push("*".into());
    }
    Some(out)
}

/// Подсказки шага навигации вместе с оставшимися от перезапуска по `Critical-CH`. Перезапуск у Chrome — свой
/// редирект на исходный URL; `ThrottlingURLLoader::FollowRedirect` (throttling_url_loader.cc:322-332) после него не
/// чистит `headers_update_params_`, а `MergeFrom` (http_request_headers_update_params.cc:45-59) снятые имена из
/// добавленных не убирает. Поэтому следующий редирект получает и подсказки исходного адреса, каким бы ни был сам.
/// Порядок — `HttpRequestHeaders::SetHeaderInternal` (http_request_headers.cc:303): прежние на своих местах, новые
/// за ними.
fn keep_restart_hints(headers: &mut HeaderMap, wire: &mut Wire, kept: &mut Vec<(HeaderName, HeaderValue)>, restart: bool) {
    if !kept.is_empty() {
        wire.order = Arc::new(wire.order.hints_first(kept));
    }
    for (n, v) in kept.drain(..) {
        headers.entry(n).or_insert(v);
    }
    if restart {
        kept.extend(headers.iter().filter(|(n, _)| client_hints::NAMES.contains(&n.as_str())).map(|(n, v)| (n.clone(), v.clone())));
        kept.sort_by_key(|(n, _)| wire.order.place(n));
    }
}

/// Заголовки фоновой проверки устаревшего ответа: запрос тот же, приоритет — `RawResource` с `kVeryLow`
/// (`ResourceFetcher::RevalidateStaleResource`): `u=4, i` при любом назначении. Значение автора остаётся.
async fn revalidation(build: impl FnOnce() -> Result<(HeaderMap, Wire), NetError>) -> Result<(HeaderMap, Wire), NetError> {
    let priority = RequestPriority::Idle;
    let handle = PriorityHandle::new();
    handle.set(priority)?;
    let (headers, mut wire) = handle.scope(async { build() }).await?;
    if let Some(value) = subresource::priority(priority.urgency(), true)
        && let Some((_, v)) = Arc::make_mut(&mut wire.http2_extra).iter_mut().find(|(n, _)| n == "priority")
    {
        *v = HeaderValue::from_str(&value).map_err(|e| NetError::Http(format!("priority: {e}")))?;
    }
    Ok((headers, wire))
}

/// Заголовок, который сеть снимает на редиректе с надёжного адреса на ненадёжный (`MaybeRemoveSecHeaders`,
/// sec_header_helpers.cc:310-331; url_loader.cc:799). Имя — в нижнем регистре.
fn sec_header(name: &str) -> bool {
    name.starts_with("sec-ch-") || name.starts_with("sec-fetch-")
}

/// Шаг навигации для [`session_navigation`].
struct Step<'a> {
    method: &'a Method,
    /// Редирект уже сменил метод.
    changed: bool,
    /// Редирект уже вёл к другому происхождению.
    crossed: bool,
    /// Редирект уже уводил с надёжного адреса на ненадёжный.
    downgraded: bool,
    /// Редиректов не было.
    first: bool,
    /// `User-Agent` — команды `setUserAgentOverride`: на редиректе остаётся (`navigation_request.cc:6564`).
    agent_ua: bool,
}

/// Заголовки сессии отладчика в собранном шаге навигации; порядок один у HTTP/1.1 и HTTP/2 (съёмка Chrome 157).
///
/// Имя, которое к подмене уже стоит в списке (`NetworkHandler::ApplyOverrides` после `AddAdditionalRequestHeaders`:
/// подсказки, `Upgrade-Insecure-Requests`, `User-Agent`, тип тела и `Origin` формы), и заголовки флагов кэша меняют только
/// значение. Прочие — в [`Wire::names`]. `Range` при включённом кэше — в конце, как у подресурса. Значения
/// `Sec-Fetch-Site`/`-User`/`-Dest`/`-Storage-Access` сеть ставит поверх (`SetFetchMetadataHeaders`), место остаётся.
///
/// На редиректе (`first` — нет) браузер снимает все подсказки (`navigation_request.cc:6536`), сеть — `Cookie`, а
/// `User-Agent` ставится обычный; смена метода (`changed`) снимает заголовки тела и `Origin`, переход к другому
/// происхождению (`crossed`) делает `Origin` равным `null` (`redirect_util.cc:44-91`). Уход с надёжного адреса на
/// ненадёжный (`downgraded`) снимает [`sec_header`] до конца цепочки.
fn session_navigation(
    h: &mut HeaderMap,
    extra: &[(String, String)],
    hop: &FrameHop,
    cache_disabled: bool,
    Step { method, changed, crossed, downgraded, first, agent_ua }: Step<'_>,
) -> Arc<Vec<(HeaderName, String)>> {
    let lower: Vec<(String, String)> = extra.iter().map(|(n, v)| (n.to_ascii_lowercase(), v.clone())).collect();
    let range_tail = subresource::range_after_cache(&lower, method.as_str(), cache_disabled);
    let mut names = Vec::new();
    for (n, v) in extra {
        let Some((name, value)) = headers::extra_header(n, v) else { continue };
        let hint = client_hints::index(name.as_str()).is_some();
        if !first && (hint || name == COOKIE || name == USER_AGENT && !agent_ua) || downgraded && sec_header(name.as_str()) {
            continue;
        }
        let name_str = name.as_str();
        if changed && matches!(name_str, "origin" | "content-type" | "content-encoding" | "content-language" | "content-location") {
            continue;
        }
        let in_place = hint
            || matches!(
                name_str,
                "upgrade-insecure-requests" | "user-agent" | "content-type" | "origin" | "pragma" | "cache-control" | "dnt" | "sec-gpc"
            );
        if !(in_place && h.contains_key(&name)) && !(range_tail && name == http::header::RANGE) {
            names.push((n.clone(), v.clone()));
        }
        let value = if crossed && name_str == "origin" { HeaderValue::from_static("null") } else { value };
        let network = matches!(name_str, "sec-fetch-site" | "sec-fetch-user" | "sec-fetch-dest" | "sec-fetch-storage-access");
        if !(network && hop.trustworthy) {
            h.insert(name, value);
        }
    }
    headers::extra_names(&names)
}

/// Заголовки запроса, какими их видит кэш (`HttpRequestInfo::extra_headers`):
/// без длины тела и заголовков сетевого стека, если автор не задал то же имя.
fn cache_view(h: &HeaderMap, flags: &Flags, author: &[String], wire: Option<&Wire>) -> Vec<(String, String)> {
    let stack = flags.network_headers();
    h.iter()
        .map(|(n, v)| {
            let b = wire.and_then(|w| w.raw_of(v)).unwrap_or(v.as_bytes());
            (n.as_str().to_string(), latin1(b))
        })
        .filter(|(n, _)| n != "content-length")
        .filter(|(n, _)| !stack.iter().any(|(s, _)| s == n.as_str()) || author.contains(n))
        .collect()
}

impl Client {
    /// Клиенты для `url` мимо прокси (`ProxyConfig::ProxyRules::Apply`:
    /// правило обхода — напрямую); `None` — через прокси или прокси нет.
    fn direct(&self, url: &Url) -> Option<&Direct> {
        self.direct.as_ref().filter(|_| self.proxy_bypass.matches(url, self.os))
    }

    /// Один запрос без редиректов: URL без фрагмента, клиент по порту,
    /// порядок на проводе `wire` (без него — навигационный), группа
    /// соединений `conn`.
    ///
    /// 421 Misdirected Request: один повтор тем же запросом на новом
    /// соединении (`HttpNetworkTransaction::DoReadHeadersComplete`,
    /// http_network_transaction.cc:1733-1746: `ResetConnectionAndRequestForResend`
    /// при выключенных IP-пулинге и alt-svc; флаги снимаются, второй 421 уходит
    /// странице). Тело — буфер, повторяемое (`has_null_source` у потока).
    ///
    /// 408 по HTTP/1 на соединении из пула — сервер закрыл простаивавшее:
    /// повтор без счётчика (:1673-1690), на свежем соединении 408 уходит
    /// странице.
    async fn send(
        &self,
        method: Method,
        url: &Url,
        headers: HeaderMap,
        wire: Option<Wire>,
        body: Option<Vec<u8>>,
        conn: &ConnKey,
    ) -> Result<wreq::Response, NetError> {
        let mut misdirected = false;
        loop {
            let resp = self.send_auth(method.clone(), url, headers.clone(), wire.clone(), body.clone(), conn).await?;
            let http2 = resp.version() == http::Version::HTTP_2;
            let resend = match resp.status().as_u16() {
                408 => !http2 && resp.extensions().get::<wreq::conn_info::RequestInfo>().is_some_and(wreq::conn_info::RequestInfo::reused),
                421 => !std::mem::replace(&mut misdirected, true),
                _ => false,
            };
            if !resend {
                return Ok(resp);
            }
            // `stream_->Close(true)`: HTTP/1 соединение не возвращается в пул;
            // сессия HTTP/2 цела (ключ тот же, закрывается только поток).
            if !http2 {
                resp.forbid_recycle();
            }
        }
    }

    /// Запрос с авторизацией прокси без туннеля (`http://` через HTTP(S)-прокси,
    /// `ShouldApplyProxyAuth`, http_network_transaction.cc:2441-2446):
    /// `Proxy-Connection: keep-alive` вместо `Connection`; `Proxy-Authorization`
    /// — только когда прокси уже принял учётные данные (`HaveAuth`,
    /// `SelectPreemptiveAuth`, http_auth_controller.cc:169-210). 407 с `Basic`
    /// без отправленных данных — данные в кэш, тело слито, повтор
    /// (`RestartWithAuth`, `PrepareForAuthRestart`, :533-616); отвергнутые
    /// снимаются (`InvalidateRejectedAuthFromCache`), и ответ 407 уходит
    /// странице, как и 407 без `Basic` или без учётных данных.
    async fn send_auth(
        &self,
        method: Method,
        url: &Url,
        mut headers: HeaderMap,
        wire: Option<Wire>,
        body: Option<Vec<u8>>,
        conn: &ConnKey,
    ) -> Result<wreq::Response, NetError> {
        let get_proxy = self
            .get_proxy
            .as_ref()
            .filter(|_| url.protocol() == "http" && self.direct(url).is_none());
        let Some(p) = get_proxy else {
            let resp = self.send_once(method, url, headers, wire, body, conn).await?;
            // 407 не от прокси без туннеля (`HandleAuthChallenge`,
            // http_network_transaction.cc:2462-2470).
            if resp.status().as_u16() == 407 {
                return Err(NetError::UnexpectedProxyAuth(resp.uri().to_string()));
            }
            return Ok(resp);
        };
        headers.insert(HeaderName::from_static(headers::PROXY_CONNECTION), HeaderValue::from_static("keep-alive"));
        let sent = p.basic.clone().filter(|_| p.proxy.auth_cached());
        let mut first = headers.clone();
        if let Some(v) = &sent {
            first.insert(http::header::PROXY_AUTHORIZATION, v.clone());
        }
        let resp = self.send_once(method.clone(), url, first, wire.clone(), body.clone(), conn).await?;
        if resp.status().as_u16() != 407 || !proxy_basic_challenge(resp.headers()) {
            return Ok(resp);
        }
        if sent.is_some() {
            p.proxy.set_auth_cached(false);
            return Ok(resp);
        }
        let Some(basic) = p.basic.clone() else { return Ok(resp) };
        p.proxy.set_auth_cached(true);
        // Слив тела: соединение keep-alive возвращается в пул и несёт повтор.
        let _ = resp.bytes().await;
        headers.insert(http::header::PROXY_AUTHORIZATION, basic);
        let resp = self.send_once(method, url, headers, wire, body, conn).await?;
        if resp.status().as_u16() == 407 && proxy_basic_challenge(resp.headers()) {
            p.proxy.set_auth_cached(false);
        }
        Ok(resp)
    }

    /// Клиент запроса: мимо прокси или через него, с переопределениями DNS
    /// порта URL.
    fn pool(&self, url: &Url) -> &wreq::Client {
        let port = effective_port(url);
        let (default, by_port) = match self.direct(url) {
            Some(d) => (&d.http, &d.by_port),
            None => (&self.http, &self.by_port),
        };
        by_port.get(&port).unwrap_or(default)
    }

    async fn send_once(
        &self,
        method: Method,
        url: &Url,
        headers: HeaderMap,
        wire: Option<Wire>,
        body: Option<Vec<u8>>,
        conn: &ConnKey,
    ) -> Result<wreq::Response, NetError> {
        let uri = wire_uri(url)?;
        let mut rb = self.pool(url).request(method, uri).headers(headers).group(conn.group());
        if let Some(b) = body {
            rb = rb.body(b);
        }
        let (http, request) = rb.build_split();
        let mut request = request.map_err(map_err)?;
        if let Some(w) = wire {
            request.extensions_mut().insert(w);
        }
        http.execute(request).await.map_err(|e| match e.certificate_name_mismatch() {
            Some(m) => NetError::CertificateName(CertificateName {
                url: url.to_string(),
                only_error: m.only_error,
                dns_names: m.dns_names.clone(),
                text: chain(&e),
            }),
            // Сервер закрыл соединение, не ответив (http_stream_parser.cc:855-867); переиспользованное
            // `wreq` повторяет сам. По `https:` сюда же попадает оборванная голова (долг, SPEC.md).
            None if closed_before_reply(&e) => {
                NetError::Transport(SocketError::EmptyResponse, chain(&e))
            }
            None => map_err(e),
        })
    }

    /// Проба `url` (`CommonNameMismatchHandler::CheckSuggestedUrl`): HEAD на
    /// отдельном соединении без учётных данных, cookies и подмен отладчика,
    /// срок [`www::PROBE_TIMEOUT`]; годится только ответ 200, редирект — нет.
    async fn www_probe(&self, url: &Url) -> Result<bool, NetError> {
        let direct = self.direct(url);
        let guard = direct.map_or(&self.guard, |d| &d.guard);
        guard.check_url(url)?;
        let http = (self.isolated)(effective_port(url), guard, direct.is_none())?;
        let (headers, wire) = self.subresource.www_probe();
        let (http, request) = http.request(Method::HEAD, wire_uri(url)?).headers(headers).build_split();
        let mut request = request.map_err(map_err)?;
        request.extensions_mut().insert(wire);
        let resp = tokio::time::timeout(www::PROBE_TIMEOUT, http.execute(request))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(map_err)?;
        self.hsts.note(url, resp.headers());
        Ok(resp.status().as_u16() == 200)
    }

    /// Переход верхнего кадра между `host` и `www.host` после отказа
    /// сертификата по имени (`SSLErrorHandler`, `CommonNameMismatchHandler`):
    /// имя — единственная ошибка, хост не под HSTS, сертификат выписан на
    /// соседнее имя и проба по нему ответила 200. Возвращает URL новой
    /// навигации: сменился только хост. Ответ исходного хоста не читается.
    pub async fn www_redirect(&self, e: &CertificateName) -> Option<String> {
        let url = parse_url(&e.url)?;
        if !e.only_error || self.hsts.enforced(&url) {
            return None;
        }
        let to = www::suggested_url(&url, &e.dns_names)?;
        self.www_probe(&to).await.unwrap_or(false).then(|| to.to_string())
    }

    /// Fetch «CORS-preflight fetch» перед шагом `hop` (Chromium
    /// `PreflightController`): живая запись кэша, разрешающая запрос, —
    /// без запроса; иначе OPTIONS без учётных данных, ответ — проверка CORS
    /// (учётные данные — по исходному запросу), статус 2xx (редирект —
    /// ошибка), разрешённые методы и заголовки; запись — в кэш сессии.
    /// Тело ответа не читается (`SimpleURLLoader::DownloadHeadersOnly`).
    async fn preflight(
        &self,
        (sub, top_frame, conn, observer): (&Subresource, Option<&str>, &ConnKey, &Observed),
        state: &State<'_>,
        hop: &Hop,
        (need, user_agent): (&subresource::Preflight, Option<&HeaderValue>),
        url: &Url,
        flags: Flags,
    ) -> Result<(), NetError> {
        // Раздел кэша — сайт верхнего уровня (`NetworkIsolationKey`); пока
        // `top_frame` не передают — сайт инициатора; непрозрачный — без кэша
        // (`IsTransient`).
        let top_site = cache::site(&parse_origin(top_frame.unwrap_or(&sub.initiator))?);
        let include = sub.credentials == Credentials::Include;
        // С флагами кэша запрос предварительного кэша не читает
        // (`PreflightController::PerformPreflightCheck`).
        if !flags.any()
            && let Some(key) = &need.key
            && let Some(top) = &top_site
            && self.preflights.allows(top, key, need, include, Instant::now())
        {
            return Ok(());
        }
        let (mut headers, wire) = self.subresource.preflight(sub, hop, need, &flags.network_headers())?;
        if let Some(ua) = user_agent {
            headers.insert(USER_AGENT, ua.clone());
        }
        let blocked = |why: String| NetError::Blocked(format!("CORS preflight: {why} {url}"));
        // Внутренний редирект HSTS вместо отправки — тоже редирект
        // (`PreflightLoader::HandleRedirect`, `kPreflightDisallowedRedirect`).
        if let Some(i) = self.hsts.upgrade(url, headers.get("origin")) {
            return Err(blocked(format!("redirect {}", i.status)));
        }
        let observer = observer.as_ref().and_then(|o| o.preflight(url.as_str()));
        let wire = Wire { observer: observer.clone(), ..wire };
        let started = transfer::Start::now();
        let resp = self.send(Method::OPTIONS, url, headers, Some(wire), None, conn).await.inspect_err(|e| {
            if let Some(o) = &observer {
                o.end(Some(&e.to_string()));
            }
        })?;
        if let Some(o) = &observer {
            let lines: Vec<_> = response_lines(&resp).into_iter().map(|(n, v)| (n, latin1(&v))).collect();
            o.received(Received {
                status: resp.status().as_u16(),
                status_text: &status_text(&resp),
                version: &format!("{:?}", resp.version()),
                headers: &lines,
                from_cache: false,
                transfer: &transfer::of_response(&resp, started).0,
            });
            o.end(None);
        }
        self.hsts.note(url, resp.headers());
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) && resp.headers().get(LOCATION).is_some_and(|v| !v.as_bytes().is_empty()) {
            return Err(blocked(format!("redirect {status}")));
        }
        state.cors_check(resp.headers())?;
        if !(200..300).contains(&status) {
            return Err(blocked(format!("status {status}")));
        }
        let now = Instant::now();
        let entry = preflight::Entry::parse(resp.headers(), include, self.preflight, now)?;
        entry.allows(need, include, true).map_err(blocked)?;
        if let (Some(key), Some(top)) = (need.key.clone().filter(|_| !flags.disable), &top_site) {
            self.preflights.insert(top, key, entry, now);
        }
        Ok(())
    }

    /// Рукопожатие WebSocket до ответа ([`crate::websocket`]; `url` — со
    /// схемой `http(s)`): фильтр адресов, cookies как у подресурса (контекст
    /// SameSite и раздел — по `origin` и `top_frame`, учётные данные всегда),
    /// транспорт, `Set-Cookie` ответа. `ws://` через HTTP-прокси — свой туннель
    /// CONNECT (Chrome туннелирует WebSocket всегда: `HttpProxyConnectJob`
    /// при `is_for_websockets`), прочее — пул `wreq`, только HTTP/1.1
    /// (`WebSocketHandshakeStreamCreateHelper`; HTTP/2 extended CONNECT нет).
    pub(crate) async fn websocket_handshake(
        &self,
        req: &WebSocketRequest,
        url: &Url,
        mut headers: HeaderMap,
    ) -> Result<(Handshake, HeaderMap), NetError> {
        let direct = self.direct(url);
        direct.map_or(&*self.guard, |d| &*d.guard).check_url(url)?;
        let origin = parse_origin(&req.origin)?;
        let target = Origin::from_url(url);
        let top = req.top_frame.as_deref().map(parse_origin).transpose()?;
        let same = same_site(&target, &origin)
            && top.as_ref().is_none_or(|t| same_site(&target, t) && same_site(&origin, t));
        let context = if same { SameSiteContext::SameSite } else { SameSiteContext::CrossSite };
        let opaque_top = req.opaque_top_level.unwrap_or_default();
        let part = CookiePartitionOf::new(req.top_frame.as_deref(), !same, opaque_top)?;
        let cookie = self.jar.get_cookie_header_partitioned(url, context, part.get());
        if !cookie.is_empty() {
            headers.insert(COOKIE, cookie_value(&cookie)?);
        }
        let sent = headers.clone();
        let tunnel = self.get_proxy.as_ref().filter(|_| url.protocol() == "http" && direct.is_none());
        let shake = match tunnel {
            Some(p) => {
                let io = ws::tunnel(&p.url, &p.proxy, p.basic.as_ref(), p.connect_timeout, &self.websocket, url).await?;
                ws::raw_handshake(io, &self.websocket, url, headers, &req.extra_headers).await?
            }
            None => {
                // Учётные данные всегда разрешены: privacy mode выключен.
                let conn = ConnKey::new(top.as_ref().unwrap_or(&origin), &origin, true, opaque_top);
                let (http, request) = self
                    .pool(url)
                    .get(wire_uri(url)?)
                    .version(http::Version::HTTP_11)
                    .headers(headers)
                    .group(conn.group())
                    .build_split();
                let mut request = request.map_err(map_err)?;
                request.extensions_mut().insert(self.websocket.wire(&req.extra_headers));
                let resp = http.execute(request).await.map_err(map_err)?;
                let status = resp.status().as_u16();
                let status_text = status_text(&resp);
                let headers = resp.headers().clone();
                let raw = response_lines(&resp).into_iter().map(|(n, v)| (n, String::from_utf8_lossy(&v).into_owned())).collect();
                let io: Option<ws::Stream> = if status == 101 {
                    Some(Box::new(resp.upgrade().await.map_err(map_err)?))
                } else {
                    // Неудачное рукопожатие: соединение в пул не возвращается
                    // (`WebSocketBasicHandshakeStream` его не отдаёт).
                    resp.forbid_recycle();
                    None
                };
                Handshake { status, status_text, headers, io, raw }
            }
        };
        // Рукопожатие `Clear-Site-Data` не исполняет: у него нет `URLLoader`
        // (`NetworkServiceNetworkDelegate::HandleClearSiteDataHeader`).
        let stores = clear_site_data::cookies(&shake.headers) == clear_site_data::Cookies::Keep;
        let date = server_time(&shake.headers);
        for v in shake.headers.get_all(SET_COOKIE).iter().filter(|_| stores) {
            let s = String::from_utf8_lossy(v.as_bytes());
            if context == SameSiteContext::SameSite || subresource::cross_site_cookie_allowed(&s) {
                self.jar.set_response_cookie(&s, url, part.get(), date);
            }
        }
        Ok((shake, sent))
    }
}

fn cookie_value(cookie: &str) -> Result<HeaderValue, NetError> {
    HeaderValue::from_str(cookie).map_err(|e| NetError::Http(format!("cookie: {e}")))
}

/// Те же заголовки в том же порядке, `Cookie` — новый и последний; пустой `cookie` — без него.
fn with_cookie(headers: &HeaderMap, cookie: &str) -> Result<HeaderMap, NetError> {
    let mut out = HeaderMap::with_capacity(headers.len());
    for (n, v) in headers.iter().filter(|(n, _)| **n != COOKIE) {
        out.append(n.clone(), v.clone());
    }
    if !cookie.is_empty() {
        out.insert(COOKIE, cookie_value(cookie)?);
    }
    Ok(out)
}

/// Тело ответа потоком (уже распакованное слоем клиента) с отсечкой по
/// пределу: первый кадр сверх `limit` обрывает чтение, соединение закрывается.
/// Вторым значением — момент, когда сеть дочитала тело.
async fn read_body(resp: wreq::Response, limit: Option<u64>) -> Result<(Vec<u8>, Option<std::time::Instant>), NetError> {
    use http_body_util::BodyExt;
    let mut body = wreq::Body::from(resp);
    let mut out = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(map_body_err)?;
        let Ok(data) = frame.into_data() else { continue };
        let len = (out.len() + data.len()) as u64;
        if let Some(max) = limit
            && len > max
        {
            return Err(NetError::BodyTooLarge(max));
        }
        out.extend_from_slice(&data);
    }
    Ok((out, Some(std::time::Instant::now())))
}

/// Создаёт каталог сессии и берёт блокировку `cookies.lock`; `None` — каталог
/// занят другим клиентом. Недоступный на запись каталог — `NetError::Cookies`.
fn lock_cookies_dir(dir: &Path) -> Result<Option<std::fs::File>, NetError> {
    let err = |p: &Path, e: &dyn std::fmt::Display| NetError::Cookies(format!("{}: {e}", p.display()));
    std::fs::create_dir_all(dir).map_err(|e| err(dir, &e))?;
    let path = dir.join(COOKIES_LOCK);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| err(&path, &e))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(err(&path, &e)),
    }
}

/// Файл cookies: очередь сохранений и временный файл на вызов (`rename` в конце); истёкшие не
/// пишутся (`save_to_file`). Сессионные cookies (без `expires`) пишутся тоже: при явном
/// `--session` сеанс восстанавливается, как «continue where you left off» Chrome и `storageState`
/// Playwright. Возвращает номер последнего записанного изменения.
fn save(jar: &CookieJar, path: &Path) -> Result<u64, NetError> {
    static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let _guard = SAVING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let part = path.with_extension(format!("json.{}.{}.part", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let r = jar
        .save_snapshot(&part)
        .and_then(|changes| std::fs::OpenOptions::new().write(true).open(&part)?.sync_all().map(|()| changes))
        .and_then(|changes| std::fs::rename(&part, path).map(|()| changes))
        .and_then(|changes| sync_dir(path).map(|()| changes));
    r.map_err(|e| {
        let _ = std::fs::remove_file(&part);
        NetError::Cookies(format!("{}: {e}", path.display()))
    })
}

/// fsync каталога после rename (unix): запись имени в каталог переживает падение.
fn sync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        std::fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// URI запроса: схема, учётные данные (их `wreq` переносит в
/// `authorization`), хост, порт, путь и запрос — из канонической строки `Url`
/// без фрагмента. Отказ `http::Uri` возможен только из-за хоста: Chrome
/// (`kHostCharLookup`) оставляет в нём `"`, `` ` ``, `{`, `}`, которых нет в
/// authority `http::Uri`.
fn wire_uri(url: &Url) -> Result<http::Uri, NetError> {
    let mut wire_url = url.clone();
    wire_url.remove_fragment_identifier();
    let full = wire_url.as_str();
    // Учётные данные в запрос не идут: Chrome (`HttpAuthController`) пробует их
    // только после 401 (см. `basic_from_url`).
    let stripped = match full.find("://") {
        Some(i) => {
            let rest = &full[i + 3..];
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            match rest[..end].rfind('@') {
                Some(at) => format!("{}{}", &full[..i + 3], &rest[at + 1..]),
                None => full.to_string(),
            }
        }
        None => full.to_string(),
    };
    http::Uri::try_from(stripped.as_str()).map_err(|e| NetError::InvalidUrl(format!("{wire_url}: {e}")))
}

/// `Authorization: Basic …` из `user:pass@` URL (`HttpAuthHandlerBasic`:
/// `base64(user:pass)` в UTF-8, после снятия `%XX`); `None` — учётных данных нет.
fn basic_from_url(url: &Url) -> Option<HeaderValue> {
    // `auth_url_.has_username()`: пустое имя — учётных данных нет.
    if url.user().is_empty() {
        return None;
    }
    let mut raw = percent_decode(url.user());
    raw.push(b':');
    raw.extend(percent_decode(url.pass()));
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("Basic ");
    for c in raw.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    HeaderValue::from_str(&out).ok()
}

/// Область Basic из `WWW-Authenticate` (`realm`, пусто, если нет); `None` — вызова Basic нет.
fn basic_realm(h: &HeaderMap) -> Option<String> {
    h.get_all(http::header::WWW_AUTHENTICATE).iter().find_map(|v| {
        let t = String::from_utf8_lossy(v.as_bytes());
        let t = t.trim_start();
        if t.len() < 5 || !t.is_char_boundary(5) || !t[..5].eq_ignore_ascii_case("basic") {
            return None;
        }
        let rest = &t[5..];
        let i = rest.to_ascii_lowercase().find("realm=")?;
        let v = rest[i + 6..].trim_start_matches('"');
        Some(v.split(['"', ',']).next().unwrap_or("").to_string())
    }).or_else(|| {
        h.get_all(http::header::WWW_AUTHENTICATE).iter().any(|v| {
            v.as_bytes().len() >= 5 && v.as_bytes()[..5].eq_ignore_ascii_case(b"basic")
        }).then(String::new)
    })
}

/// Ключ кэша авторизации: происхождение, сайт верхнего уровня (NAK), каталог пути.
struct AuthKey {
    origin: String,
    nak: Option<String>,
    path: String,
}

impl AuthKey {
    fn of(url: &Url, top_frame: Option<&str>) -> AuthKey {
        let origin = Origin::from_url(url);
        let nak = match top_frame {
            Some(t) => parse_origin(t).ok().and_then(|o| cache::site(&o)),
            None => cache::site(&origin),
        };
        AuthKey { origin: origin.serialize(), nak, path: url.path().to_string() }
    }
}

struct AuthEntry {
    origin: String,
    nak: Option<String>,
    realm: String,
    dirs: Vec<String>,
    value: HeaderValue,
}

/// `HttpAuthCache`: учётные данные Basic по (происхождение, NAK, область);
/// поиск по каталогу пути запроса (`LookupByPath`), самый длинный каталог.
#[derive(Default)]
struct AuthCache(std::sync::Mutex<Vec<AuthEntry>>);

impl AuthCache {
    fn dir(path: &str) -> String {
        path.rfind('/').map_or("/".to_string(), |i| path[..=i].to_string())
    }

    fn lookup(&self, k: &AuthKey) -> Option<(String, HeaderValue)> {
        let g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.iter()
            .filter(|e| e.origin == k.origin && e.nak == k.nak)
            .filter_map(|e| e.dirs.iter().filter(|d| k.path.starts_with(d.as_str())).map(String::len).max().map(|l| (l, e)))
            .max_by_key(|(l, _)| *l)
            .map(|(_, e)| (e.realm.clone(), e.value.clone()))
    }

    fn add(&self, k: &AuthKey, realm: String, value: HeaderValue) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Self::dir(&k.path);
        match g.iter_mut().find(|e| e.origin == k.origin && e.nak == k.nak && e.realm == realm) {
            Some(e) => {
                e.value = value;
                if !e.dirs.contains(&dir) {
                    e.dirs.push(dir);
                }
            }
            None => g.push(AuthEntry { origin: k.origin.clone(), nak: k.nak.clone(), realm, dirs: vec![dir], value }),
        }
    }

    /// Запись области без учёта пути (`LookupByRealm`).
    fn by_realm(&self, k: &AuthKey, realm: &str) -> Option<HeaderValue> {
        let g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.iter().find(|e| e.origin == k.origin && e.nak == k.nak && e.realm == realm).map(|e| e.value.clone())
    }

    /// Удаляет запись области, если учётные данные те же.
    fn forget(&self, k: &AuthKey, realm: &str, value: &HeaderValue) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|e| !(e.origin == k.origin && e.nak == k.nak && e.realm == realm && e.value == *value));
    }
}

/// «Тот же сайт» без схемы (`compute_schemefully = false`): регистрируемый домен
/// (у IP и хоста без него — хост).
fn same_site_ignoring_scheme(top: &str, url: &Url) -> bool {
    let host = |o: &Origin| match o {
        Origin::Tuple { host, .. } => Some(subresource::registrable(host).unwrap_or_else(|| host.clone())),
        Origin::Opaque => None,
    };
    parse_origin(top).ok().and_then(|o| host(&o)).is_some_and(|h| Some(h) == host(&Origin::from_url(url)))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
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
    out
}

/// HTTP- или HTTPS-прокси (не SOCKS).
fn proxy_is_http(proxy: &str) -> bool {
    proxy
        .split_once("://")
        .is_some_and(|(scheme, _)| matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https"))
}

/// Схема вызова `Basic` среди `Proxy-Authenticate` (`HttpAuthChallengeTokenizer`:
/// схема — до пробела).
pub(crate) fn proxy_basic_challenge(h: &HeaderMap) -> bool {
    h.get_all(http::header::PROXY_AUTHENTICATE).iter().any(|v| {
        let v = v.as_bytes().trim_ascii_start();
        let scheme = v.split(|b| *b == b' ' || *b == b'\t').next().unwrap_or(v);
        scheme.eq_ignore_ascii_case(b"basic")
    })
}

/// Имя цели резолвит сам клиент, а не прокси: только `socks4://`
/// (`SOCKSClientSocket::DoResolveHost`, socks_client_socket.cc:284-300).
fn proxy_resolves_locally(proxy: &str) -> bool {
    proxy.split_once("://").is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("socks4"))
}

/// `socks5://` для `wreq` — как `socks5h://`: Chrome шлёт в SOCKS5 всегда имя
/// цели (`ATYP` 3, `SOCKS5ClientSocket::BuildHandshakeWriteBuffer`,
/// socks5_client_socket.cc:337-357), локального DNS нет.
fn socks5_by_name(proxy: &str) -> String {
    match proxy.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("socks5") => format!("socks5h://{rest}"),
        _ => proxy.to_string(),
    }
}

/// URL прокси без учётных данных (для текстов ошибок): `scheme://host:port`. Безопасна на любой
/// строке: адрес, не разобранный как хост и числовой порт (`h:3128:bob:secret`, `bob:secret%40h:1`),
/// и неизвестная схема не показываются вовсе.
pub(crate) fn redact_proxy(proxy: &str) -> String {
    const HIDDEN: &str = "<invalid proxy URL>";
    let (scheme, rest) = proxy.split_once("://").unwrap_or(("", proxy));
    if !scheme.is_empty() && !["http", "https", "socks4", "socks4a", "socks5", "socks5h"].iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
        return HIDDEN.into();
    }
    // После последнего `@`: пароль с неэкранированными `/`, `?`, `#`, `@` не
    // попадает в текст.
    let rest = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if !host_port_ok(host) {
        return HIDDEN.into();
    }
    if scheme.is_empty() { host.to_string() } else { format!("{scheme}://{host}") }
}

/// `host[:port]`: имя, IPv4 или IPv6 в скобках; порт — число 1..=65535.
fn host_port_ok(s: &str) -> bool {
    let (host, port) = match s.strip_prefix('[') {
        Some(r) => {
            let Some((ip, tail)) = r.split_once(']') else { return false };
            if ip.parse::<std::net::Ipv6Addr>().is_err() {
                return false;
            }
            match tail {
                "" => return true,
                t => match t.strip_prefix(':') {
                    Some(p) => (ip, Some(p)),
                    None => return false,
                },
            }
        }
        None => match s.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        },
    };
    let host_ok = s.starts_with('[') || (!host.is_empty() && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_')));
    host_ok && port.is_none_or(|p| p.len() <= 5 && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n != 0))
}

/// Имя прокси-сервера из его URL (`socks5h://`, `http://user:pass@…`);
/// без хоста — `None`.
fn proxy_host(proxy: &str) -> Option<String> {
    parse_url(proxy).map(|u| u.host().to_string()).filter(|h| !h.is_empty())
}

/// Значение `Location`: допустимый UTF-8 как есть, недопустимые байты — `%XX`
/// (`EscapeNonASCII` вместо подстановки U+FFFD).
fn escape_invalid_utf8(mut b: &[u8]) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(b) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (ok, rest) = b.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(ok).unwrap_or(""));
                let bad = e.error_len().unwrap_or(rest.len());
                for x in &rest[..bad] {
                    out.push_str(&format!("%{x:02X}"));
                }
                b = &rest[bad..];
            }
        }
    }
}

fn request_url(s: &str) -> Result<Url, NetError> {
    let url = parse_url(s).ok_or_else(|| NetError::InvalidUrl(s.to_string()))?;
    check_scheme(&url)?;
    Ok(url)
}

fn check_scheme(url: &Url) -> Result<(), NetError> {
    match url.protocol() {
        "http" | "https" => crate::port_util::check_url(url),
        other => Err(NetError::UnsupportedScheme(other.to_string())),
    }
}

/// Текст ошибки со всей цепочкой причин.
fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cur = c.source();
    }
    s
}

/// Порт URL или порт схемы по умолчанию.
fn effective_port(url: &Url) -> u16 {
    if url.has_port() {
        return url.port();
    }
    u16::try_from(default_port_for_scheme(url.protocol().as_bytes())).unwrap_or(0)
}

fn map_err(e: wreq::Error) -> NetError {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(c) = cur {
        if let Some(f) = c.downcast_ref::<Forbidden>() {
            return NetError::Forbidden(f.0.clone());
        }
        cur = c.source();
    }
    // Запасной путь: причина, обёрнутая без `source()`, видна только в тексте.
    let text = chain(&e);
    if let Some((_, host)) = text.split_once(Forbidden::PREFIX) {
        let host = host.split(':').next().unwrap_or(host);
        return NetError::Forbidden(host.trim().to_string());
    }
    // Отказы прокси раздельно, как у Chrome (`ProxyFailure`).
    if let Some(kind) = e.proxy_failure() {
        let m = chain(&e);
        return match kind {
            ProxyFailure::Connect => NetError::ProxyConnectionFailed(m),
            ProxyFailure::Socks => NetError::SocksConnectionFailed(m),
            ProxyFailure::Tunnel => NetError::TunnelConnectionFailed(m),
            ProxyFailure::AuthRequired => NetError::ProxyAuthRequired(m),
            ProxyFailure::AuthUnsupported => NetError::ProxyAuthUnsupported(m),
            ProxyFailure::Certificate => NetError::ProxyCertificateInvalid(m),
            ProxyFailure::EmptyResponse => NetError::TunnelBroken(SocketError::EmptyResponse, m),
            ProxyFailure::ConnectionClosed => NetError::TunnelBroken(SocketError::ConnectionClosed, m),
            ProxyFailure::ConnectionReset => NetError::TunnelBroken(SocketError::ConnectionReset, m),
            ProxyFailure::ConnectionAborted => NetError::TunnelBroken(SocketError::ConnectionAborted, m),
            ProxyFailure::SocketNotConnected => NetError::TunnelBroken(SocketError::SocketNotConnected, m),
            ProxyFailure::HeadersTruncated => {
                NetError::TunnelBroken(SocketError::ResponseHeadersTruncated, m)
            }
        };
    }
    if e.is_timeout() {
        NetError::Timeout
    } else if e.is_connect() || e.is_proxy_connect() || e.is_tls() || e.is_dns() {
        NetError::Connect(chain(&e))
    } else {
        match (NetError::http(chain(&e)), socket_error(&e)) {
            (NetError::Http(m), Some(kind)) => NetError::Transport(kind, m),
            (other, _) => other,
        }
    }
}

/// Причины ошибки, начиная с неё самой.
fn causes<'a>(e: &'a (dyn std::error::Error + 'static)) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(e), |e| e.source())
}

/// Ошибка чтения тела ответа: обрыв — по виду ошибки транспорта, остальное — [`map_err`].
fn map_body_err(e: wreq::Error) -> NetError {
    let Some(failure) = causes(&e).find_map(|c| c.downcast_ref::<wreq_proto::Error>()?.body_failure()) else {
        return map_err(e);
    };
    let m = chain(&e);
    let kind = match failure {
        BodyFailure::ContentLengthMismatch => BodyError::ContentLengthMismatch,
        BodyFailure::IncompleteChunked => BodyError::IncompleteChunked,
        BodyFailure::InvalidChunked => BodyError::InvalidChunked,
        BodyFailure::Http2Protocol => BodyError::Http2Protocol,
        BodyFailure::Http2Refused => BodyError::Http2Refused,
        BodyFailure::Http11Required => BodyError::Http11Required,
        BodyFailure::Http2Io(std::io::ErrorKind::BrokenPipe) => return NetError::Transport(SocketError::ConnectionClosed, m),
        BodyFailure::Http2Io(kind) => {
            return match socket_error_kind(kind) {
                Some(kind) => NetError::Transport(kind, m),
                None => NetError::Http(m),
            };
        }
    };
    NetError::Body(kind, m)
}

/// Соединение закрыто, пока ждали голову ответа. Вызывать только до её получения.
fn closed_before_reply(e: &wreq::Error) -> bool {
    e.proxy_failure().is_none()
        && causes(e).any(|c| c.downcast_ref::<wreq_proto::Error>().is_some_and(wreq_proto::Error::is_incomplete_message))
}

/// Ошибка сокета в цепочке причин (`MapSystemError`, net/base/net_errors_posix.cc).
fn socket_error(e: &wreq::Error) -> Option<SocketError> {
    causes(e).filter_map(|c| c.downcast_ref::<std::io::Error>()).find_map(|e| socket_error_kind(e.kind()))
}

fn socket_error_kind(kind: std::io::ErrorKind) -> Option<SocketError> {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => Some(SocketError::ConnectionReset),
        ErrorKind::ConnectionAborted => Some(SocketError::ConnectionAborted),
        ErrorKind::NotConnected => Some(SocketError::SocketNotConnected),
        _ => None,
    }
}

fn tls_version((major, minor): (u8, u8)) -> TlsVersion {
    match (major, minor) {
        (1, 0) => TlsVersion::TLS_1_0,
        (1, 1) => TlsVersion::TLS_1_1,
        (1, 2) => TlsVersion::TLS_1_2,
        _ => TlsVersion::TLS_1_3,
    }
}

/// Сжатие сертификата brotli (RFC 8879). Клиенту нужна только распаковка:
/// сжимающей части brotli в поставке нет, а `wreq` требует оба направления.
#[derive(Debug)]
struct Brotli;

impl CertificateCompressor for Brotli {
    fn compress(&self) -> Codec {
        Codec::Pointer(|_, _| {
            Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "сжатие сертификата не поддерживается"))
        })
    }

    fn decompress(&self) -> Codec {
        Codec::Pointer(|input, output| {
            let mut r = brotli_decompressor::Decompressor::new(input, 4096);
            std::io::copy(&mut r, output).map(|_| ())
        })
    }

    fn algorithm(&self) -> CertificateCompressionAlgorithm {
        CertificateCompressionAlgorithm::BROTLI
    }
}

static BROTLI: Brotli = Brotli;

/// Идентификаторы якорей доверия в проводном формате
/// (draft-ietf-tls-trust-anchor-ids: относительный OID в base-128, перед каждым — длина),
/// по возрастанию байтов (`EncodeTlsRequestedTrustAnchorIDList`, x509_util.cc:746).
fn trust_anchor_ids(ids: &[String]) -> Result<Vec<u8>, NetError> {
    let mut encoded = Vec::with_capacity(ids.len());
    for id in ids {
        let mut enc = Vec::new();
        for arc in id.split('.') {
            let mut v: u64 = arc
                .parse()
                .map_err(|_| NetError::Profile(format!("trust anchor ID {id}")))?;
            let mut bytes = vec![(v & 0x7f) as u8];
            v >>= 7;
            while v > 0 {
                bytes.push((v & 0x7f) as u8 | 0x80);
                v >>= 7;
            }
            bytes.reverse();
            enc.extend(bytes);
        }
        let len = u8::try_from(enc.len())
            .map_err(|_| NetError::Profile(format!("trust anchor ID {id}: too long")))?;
        encoded.push((enc, len));
    }
    encoded.sort();
    let mut out = Vec::new();
    for (enc, len) in encoded {
        out.push(len);
        out.extend(enc);
    }
    Ok(out)
}

fn tls_options(t: &chrome::Tls, net: &untra_profile::types::Net) -> Result<TlsOptions, NetError> {
    let alpn: Vec<AlpnProtocol> = t
        .alpn
        .iter()
        .map(|p| match p {
            Proto::Http1 => AlpnProtocol::HTTP1,
            Proto::Http2 => AlpnProtocol::HTTP2,
        })
        .collect();
    let alps: Vec<AlpsProtocol> = t
        .alps
        .iter()
        .map(|p| match p {
            Proto::Http1 => AlpsProtocol::HTTP1,
            Proto::Http2 => AlpsProtocol::HTTP2,
        })
        .collect();
    let compressors: Vec<&'static dyn CertificateCompressor> = t
        .cert_compression
        .iter()
        .map(|c| match c {
            CertCompression::Brotli => &BROTLI as &'static dyn CertificateCompressor,
        })
        .collect();
    let mut b = TlsOptions::builder()
        .alpn_protocols(alpn)
        .alps_protocols(alps)
        .alps_use_new_codepoint(t.alps_new_codepoint)
        .session_ticket(t.session_ticket)
        .min_tls_version(tls_version(t.min_version))
        .max_tls_version(tls_version(t.max_version))
        .pre_shared_key(t.pre_shared_key)
        .enable_ech_grease(t.ech_grease)
        .permute_extensions(t.permute_extensions)
        .grease_enabled(t.grease)
        .enable_ocsp_stapling(t.ocsp_stapling)
        .enable_signed_cert_timestamps(t.signed_cert_timestamps)
        .renegotiation(t.renegotiation)
        .curves_list(t.curves.join(":"))
        .cipher_list(t.ciphers.join(":"))
        .verify_algorithm_prefs(t.verify_sigalgs)
        .grease_sigalgs(t.grease_sigalgs)
        .certificate_compressors(Cow::Owned(compressors))
        ;
    if !net.trust_anchor_ids.is_empty() {
        b = b.requested_trust_anchors(trust_anchor_ids(&net.trust_anchor_ids)?);
    }
    if let Some(n) = net.server_padding {
        b = b.server_padding_request(n);
    }
    Ok(b.build())
}

/// PING сессии h2 вместе с запросом, если столько ничего не читали
/// (`kSpdyDefaultConnectionAtRiskOfLossSeconds`, net/spdy/spdy_session.h:111).
const H2_AT_RISK_AFTER: Duration = Duration::from_secs(10);
/// Срок ответа на него (`kHungIntervalSeconds`, spdy_session.cc:102).
const H2_HUNG_INTERVAL: Duration = Duration::from_secs(10);

fn http2_options(h: &chrome::Http2) -> Http2Options {
    let settings = SettingsOrder::builder()
        .extend(h.settings_order.iter().map(|s| match s {
            Setting::HeaderTableSize => SettingId::HeaderTableSize,
            Setting::EnablePush => SettingId::EnablePush,
            Setting::MaxConcurrentStreams => SettingId::MaxConcurrentStreams,
            Setting::InitialWindowSize => SettingId::InitialWindowSize,
            Setting::MaxFrameSize => SettingId::MaxFrameSize,
            Setting::MaxHeaderListSize => SettingId::MaxHeaderListSize,
            Setting::EnableConnectProtocol => SettingId::EnableConnectProtocol,
            Setting::NoRfc7540Priorities => SettingId::NoRfc7540Priorities,
        }))
        .build();
    let pseudo = PseudoOrder::builder()
        .extend(h.pseudo_order.iter().map(|p| match p {
            Pseudo::Method => PseudoId::Method,
            Pseudo::Authority => PseudoId::Authority,
            Pseudo::Scheme => PseudoId::Scheme,
            Pseudo::Path => PseudoId::Path,
        }))
        .build();
    let mut b = Http2Options::builder()
        .header_table_size(h.header_table_size)
        .max_concurrent_streams(h.max_concurrent_streams)
        .initial_window_size(h.initial_window_size)
        .max_frame_size(h.max_frame_size)
        .initial_connection_window_size(h.initial_connection_window_size)
        .settings_order(settings)
        .headers_pseudo_order(pseudo)
        .headers_stream_dependency(
            h.headers_priority
                .map(|(dep, w, ex)| StreamDependency::new(StreamId::from(dep), w, ex)),
        )
        .preface_ping(H2_AT_RISK_AFTER, H2_HUNG_INTERVAL);
    if let Some(p) = h.enable_push {
        b = b.enable_push(p);
    }
    if let Some(m) = h.max_header_list_size {
        b = b.max_header_list_size(m);
    }
    b.build()
}

impl Drop for Client {
    /// Изменения хранилища, не дошедшие до диска (очистка через
    /// [`Client::cookies`] после последнего `fetch`): пишется всегда, ошибка
    /// записи игнорируется.
    fn drop(&mut self) {
        let _ = self.save_cookies();
        let _ = self.hsts.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_token_respects_quotes() {
        let h = |v: &str| vec![("Transfer-Encoding".to_string(), v.as_bytes().to_vec()), ("Content-Length".to_string(), b"1".to_vec()), ("content-length".to_string(), b"2".to_vec())];
        assert!(check_response_headers(&h("gzip, chunked"), http::Version::HTTP_11).is_ok());
        assert!(check_response_headers(&h("\"x,chunked\""), http::Version::HTTP_11).is_err());
    }

    /// `kMaxHeaderBufSize`: ровно 256 КиБ проходит, байтом больше — `ERR_RESPONSE_HEADERS_TOO_BIG`; HTTP/2 не касается.
    #[test]
    fn complete_head_is_limited() {
        let h = |n: usize| vec![("x-a".to_string(), vec![b'a'; n])];
        let max = 256 * 1024 - "HTTP/1.1 200\r\nx-a:\r\n\r\n".len();
        assert!(check_response_headers(&h(max), http::Version::HTTP_11).is_ok());
        let e = check_response_headers(&h(max + 1), http::Version::HTTP_11).unwrap_err();
        assert_eq!(e.chrome_error(), Some(("net::ERR_RESPONSE_HEADERS_TOO_BIG", -325)));
        assert!(check_response_headers(&h(max + 1), http::Version::HTTP_2).is_ok());
    }

    /// Веса и кодировки `ParseAcceptEncoding`; `*` и словарные кодировки сеть не пускает.
    #[test]
    fn session_accept_encoding() {
        let refused = |v: &str| session_header_refused("Accept-Encoding", v, true);
        for v in ["gzip", "v", "identity", "gzip, br;q=0.5", "gzip;q=1.000", "gzip;Q=0.001", "dcb;q=0, gzip", "identity;q=1, *;q=0", ",gzip,"] {
            assert!(!refused(v), "{v}");
        }
        for v in ["", "*", "dcb", "gzip, DCZ", "gzip;q=0", "gzip;q=1.5", "gzip;q=1.0000", "gzip;q=x", "gzip;q=0.", "gzip;q=0.0001", "gzip;level=1", "gzip;q", "g zip", "\"gzip\""] {
            assert!(refused(v), "{v}");
        }
        assert_eq!(accept_encodings(" GZIP ; q = 0.5 ,br;q=0"), Some(vec!["gzip".to_string()]));
    }

    /// Пределы `ContainsForbiddenSecurityHeader`: у подресурса отказ, навигацию не касаются.
    #[test]
    fn session_security_headers() {
        let (p, t) = ("a".repeat(255), "a".repeat(1023));
        for (n, v, refused) in [
            ("Origin", "http://o.example", true),
            ("Sec-Foo", "1", true),
            ("SEC-CH-Foo", "1", false),
            ("Sec-Purpose", p.as_str(), false),
            ("Sec-Purpose", format!("{p}a").as_str(), true),
            ("Sec-GPC", "1", false),
            ("Sec-GPC", "0", true),
            ("Sec-Browsing-Topics", t.as_str(), false),
            ("Sec-Browsing-Topics", format!("{t}a").as_str(), true),
            ("Sec-Shared-Storage-Writable", "?1", false),
            ("Sec-Shared-Storage-Writable", "?0", true),
        ] {
            assert_eq!(session_header_refused(n, v, false), refused, "{n}: {v}");
            assert!(!session_header_refused(n, v, true), "{n}: {v}");
        }
        for navigation in [false, true] {
            assert!(session_header_refused("host", "h", navigation));
            assert!(!session_header_refused("Via", "v", navigation));
        }
    }

    /// Шаг навигации: имена, уже стоящие в списке, в блок сессии не входят; редирект снимает `Cookie` и `User-Agent`,
    /// смена метода — `Origin` и `Content-*` (`redirect_util.cc:44-66`).
    #[test]
    fn session_headers_after_navigation_redirect() {
        let extra: Vec<(String, String)> =
            [("Content-Language", "l"), ("Origin", "o"), ("User-Agent", "ua"), ("Via", "v"), ("X-Ok", "1"), ("cookie", "k=v")]
                .map(|(n, v)| (n.into(), v.into()))
                .to_vec();
        let hop = FrameHop::new(&Url::parse("https://a.test/"), "none", true, None, None, true);
        let step = |changed, crossed, first, agent_ua| {
            let mut h = HeaderMap::new();
            h.insert(USER_AGENT, HeaderValue::from_static("browser"));
            let names = session_navigation(&mut h, &extra, &hop, false, Step { method: &Method::GET, changed, crossed, downgraded: false, first, agent_ua });
            assert!(names.iter().all(|(n, _)| h.contains_key(n)), "{names:?}");
            let origin = h.get("origin").map(|v| v.to_str().unwrap().to_string());
            (names.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>(), h[USER_AGENT].clone(), h.len(), origin)
        };
        let all: &[&str] = &["Content-Language", "Origin", "Via", "X-Ok", "cookie"];
        for (changed, first, names, ua) in
            [(false, true, all, "ua"), (false, false, &all[..4], "browser"), (true, false, &all[2..4], "browser")]
        {
            let got = step(changed, false, first, false);
            assert_eq!(got.0, names);
            // `User-Agent` команды отладчика редирект не снимает.
            assert_eq!(step(changed, false, first, true).1, "ua");
            assert_eq!((got.1.to_str().unwrap(), got.2), (ua, names.len() + 1));
            assert_eq!(got.3.as_deref(), (!changed).then_some("o"));
        }
        assert_eq!(step(false, true, false, false).3.as_deref(), Some("null"));
        assert_eq!(step(true, true, false, false).3, None);
    }

    #[test]
    fn proxy_dns_side() {
        for p in ["socks4://h:1", "SOCKS4://h:1"] {
            assert!(proxy_resolves_locally(p), "{p}");
        }
        for p in ["socks5://h:1", "socks5h://h:1", "socks4a://h:1", "http://h:1", "https://h:1", "h:1"] {
            assert!(!proxy_resolves_locally(p), "{p}");
        }
        assert_eq!(socks5_by_name("SOCKS5://u:p@h:1"), "socks5h://u:p@h:1");
        for p in ["socks5h://h:1", "socks4://h:1", "http://h:1", "h:1"] {
            assert_eq!(socks5_by_name(p), p);
        }
    }

    #[test]
    fn redacted_proxy_has_no_credentials() {
        assert_eq!(redact_proxy("http://user:s3cret@proxy.test:8080/x"), "http://proxy.test:8080");
        assert_eq!(redact_proxy("socks5h://u:a/b?c#d@e@proxy.test:1"), "socks5h://proxy.test:1");
        assert_eq!(redact_proxy("user:s3cret@proxy.test:1"), "proxy.test:1");
        assert_eq!(redact_proxy("https://proxy.test"), "https://proxy.test");
        for bad in ["http://h:3128:bob:secret", "h:3128:bob:secret", "http://bob:secret%40h:3128", "http://h:1/bob:secret", "bob:secret://h:1", "socks5://h:3128:bob:secret", "bob:secret"] {
            let r = redact_proxy(bad);
            assert!(!r.contains("bob") && !r.contains("secret"), "{bad} -> {r}");
        }
        assert_eq!(redact_proxy("http://u:p@[::1]:80/"), "http://[::1]:80");
        assert_eq!(redact_proxy("socks4a://u:p@h:1"), "socks4a://h:1");
    }

    #[test]
    fn proxy_host_of_any_scheme() {
        assert_eq!(proxy_host("socks5h://user:pass@proxy.test:1080").as_deref(), Some("proxy.test"));
        assert_eq!(proxy_host("socks5://127.0.0.1:1080").as_deref(), Some("127.0.0.1"));
        assert_eq!(proxy_host("http://u:p@[::1]:8080").as_deref(), Some("[::1]"));
        assert_eq!(proxy_host("https://Proxy.Test").as_deref(), Some("proxy.test"));
        assert_eq!(proxy_host("proxy.test:8080"), None);
    }

    #[test]
    fn wire_uri_from_canonical_url() {
        let uri = wire_uri(&request_url("https://u:p@A.test:443/a b?q=1#f").unwrap()).unwrap();
        assert_eq!(uri, "https://a.test/a%20b?q=1");
        assert_eq!(basic_from_url(&request_url("https://u:p@a.test/").unwrap()).unwrap(), "Basic dTpw");
        assert_eq!(basic_from_url(&request_url("https://a@a.test/").unwrap()).unwrap(), "Basic YTo=");
        // Хост с символами, которые Chrome оставляет, а `http::Uri` не принимает.
        for host in ["a{b.test", "a}b.test", "a`b.test", "a\"b.test"] {
            let url = request_url(&format!("http://{host}/")).unwrap();
            assert_eq!(url.host(), host, "Chrome не экранирует");
            assert!(matches!(wire_uri(&url), Err(NetError::InvalidUrl(_))), "{host}");
        }
    }

    #[test]
    fn request_url_only_http() {
        assert!(request_url("https://a.test/x").is_ok());
        assert!(matches!(request_url("ftp://a.test/"), Err(NetError::UnsupportedScheme(_))));
        assert!(matches!(request_url("http://"), Err(NetError::InvalidUrl(_))));
    }
}
