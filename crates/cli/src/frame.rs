//! Кадры брокер ↔ движок (ADR 070 п. 2): `u32 LE` длина остатка, `u32 LE` номер запроса
//! (0 — без ответа), `u16 LE` вид, тело. Поля тела по порядку: числа LE, строки и байты —
//! `u32 LE` длина + байты (строки UTF-8). Кадр больше 64 МиБ — разрыв.

use std::io::{self, Read};
#[cfg(test)]
use std::io::Write;
use std::sync::Arc;

use untra_net::obstacle::{Kind, Obstacle};
use untra_mcp::{ConsoleLog, Evaluated, Navigated, NetRecord, SnapNode, SnapshotTree};
use untra_page::{
    CacheMode, CookieChange, CookieChangeCause, CredentialsMode, Destination, HintAllow, HintsPolicy, LoadError, LoadResult, PhaseTimes, RedirectMode, RedirectTiming, ReferrerPolicy,
    Request, RequestMode, RequestSource, Response, ResponseTiming, ScriptCookie, ScriptSameSite, ScriptSetCookie, SNAPSHOT_MAX_DEPTH, SNAPSHOT_MAX_NODES, StepTiming, Tainting,
    Url, WebSocketCommand, WebSocketEvent, WebSocketRequest,
};
use untra_profile::agent::AgentOverride;

/// Предел кадра (ADR 070 п. 2): больше — движок считается скомпрометированным.
pub const MAX_FRAME: usize = 64 << 20;

/// Сообщение WebSocket больше этого идёт частями: движку — `WS_PART`, брокеру — `WS_SEND_PART`. Решение: сообщение у Chrome бывает до 2^32−1 байт и в
/// кадр не помещается, а меньший кадр не задерживает кадры других страниц.
pub const WS_PART_SIZE: usize = 1 << 20;

/// Виды кадров. Брокер → движок: 1–31, команды CDP странице — 32–99 (`pageop.rs`); движок → брокер:
/// 100–127; ответ — `REPLY` в обе стороны.
pub mod kind {
    pub const INIT: u16 = 1;
    pub const OPEN: u16 = 2;
    pub const NAVIGATE: u16 = 3;
    pub const EVALUATE: u16 = 4;
    pub const SNAPSHOT: u16 = 6;
    pub const CLOSE: u16 = 8;
    pub const CLOSE_PAGE: u16 = 9;
    pub const CONSOLE: u16 = 10;
    pub const NETWORK: u16 = 11;
    pub const PENDING: u16 = 12;
    pub const PUMP: u16 = 13;
    pub const DROP_PAGE: u16 = 14;
    pub const DROP_CONTEXT: u16 = 15;
    pub const FETCH_RESULT: u16 = 20;
    pub const FETCH_HEAD: u16 = 21;
    pub const FETCH_CHUNK: u16 = 22;
    pub const FETCH_END: u16 = 23;
    /// Событие соединения WebSocket движка: номер запроса — номер `WS_OPEN`, тело — [`enc_ws_event`].
    pub const WS_EVENT: u16 = 24;
    /// Заголовки принятого рукопожатия WebSocket движка: номер запроса — номер `WS_OPEN`, тело — [`enc_ws_shake`].
    pub const WS_HANDSHAKE: u16 = 25;
    /// Начало большого сообщения WebSocket движка: номер запроса — номер `WS_OPEN`, тело — `{total u64, part bytes}`. Части
    /// идут подряд, последнюю несёт сам `WS_EVENT` ([`WS_PART_SIZE`]).
    pub const WS_PART: u16 = 26;
    /// Изменение cookies для подписки движка: номер запроса — номер `COOKIE_WATCH`, тело — [`enc_cookie_change`].
    pub const COOKIE_CHANGE: u16 = 27;
    /// Звено запроса движка для журнала сессии: номер запроса — номер `FETCH`, тело — [`enc_net_fact`]. Только при
    /// признаке журнала в хвосте `FETCH`.
    pub const FETCH_FACT: u16 = 28;
    pub const FETCH: u16 = 100;
    pub const FETCH_CANCEL: u16 = 101;
    pub const COOKIES_GET: u16 = 102;
    pub const COOKIES_SET: u16 = 103;
    /// Соединение WebSocket (без ответа, события — `WS_EVENT` с номером запроса):
    /// `{ctx u32, `[`enc_ws_request`]`}`.
    pub const WS_OPEN: u16 = 108;
    /// Команда соединению `{ws u32, `[`enc_ws_command`]`}`; `None` — команды брошены (разрыв).
    pub const WS_SEND: u16 = 109;
    /// В журналах страницы новое (`FullPage::activity`), без ответа; тело — номер страницы. Шлёт только страница,
    /// открытая с наблюдением (`OPEN` с флагом, `untra cdp --engine process`): брокер будит рассылку её цели. 104–107 — `broker::storage_kind`.
    pub const ACTIVITY: u16 = 110;
    /// Навигация `{ctx u32, page u32, url str, failed str}` кончилась ошибкой `failed`: куда её повторить, если дело в
    /// имени сертификата (`netloader::NameRedirect`); ответ — `opt_str`, после пробы брокера.
    pub const NAME_REDIRECT: u16 = 111;
    /// Начало большого сообщения, отправленного страницей: `{номер WS_OPEN u32, total u64, part bytes}`; последнюю часть
    /// несёт сам `WS_SEND`.
    pub const WS_SEND_PART: u16 = 112;
    /// `cookieStore`: `{ctx u32, url str, предки strs, имя opt_str}` → [`enc_script_cookies`].
    pub const COOKIE_LIST: u16 = 113;
    /// `{ctx u32, url str, предки strs, `[`enc_script_write`]`}` → `bool`: принята ли запись.
    pub const COOKIE_STORE: u16 = 114;
    /// Подписка на изменения cookies `{ctx u32, url str, предки strs}`, без ответа; её номер — номер запроса.
    pub const COOKIE_WATCH: u16 = 115;
    /// Конец подписки `{watch u32}`.
    pub const COOKIE_UNWATCH: u16 = 116;
    pub const REPLY: u16 = 0xFFFF;
}

pub struct Frame {
    pub id: u32,
    pub kind: u16,
    pub body: Vec<u8>,
}

/// Кадр одним вызовом `write_all`.
#[cfg(test)]
pub fn write_frame(w: &mut impl Write, id: u32, kind: u16, body: &[u8]) -> io::Result<()> {
    w.write_all(&encode(id, kind, body)?)?;
    w.flush()
}

/// Кадр целиком: заголовок и тело.
pub fn encode(id: u32, kind: u16, body: &[u8]) -> io::Result<Vec<u8>> {
    let rest = 6 + body.len();
    if rest > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame over 64 MiB"));
    }
    let mut b = Vec::with_capacity(4 + rest);
    b.extend_from_slice(&u32::try_from(rest).unwrap_or(u32::MAX).to_le_bytes());
    b.extend_from_slice(&id.to_le_bytes());
    b.extend_from_slice(&kind.to_le_bytes());
    b.extend_from_slice(body);
    Ok(b)
}

/// Следующий кадр; `None` — конец потока ровно на границе кадра.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Frame>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let rest = u32::from_le_bytes(len) as usize;
    if !(6..=MAX_FRAME).contains(&rest) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame length {rest}")));
    }
    let mut b = vec![0u8; rest];
    r.read_exact(&mut b)?;
    let id = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let kind = u16::from_le_bytes([b[4], b[5]]);
    b.drain(..6);
    Ok(Some(Frame { id, kind, body: b }))
}

/// Сборка тела кадра.
#[derive(Default)]
pub struct Enc(pub Vec<u8>);

impl Enc {
    pub fn new() -> Enc {
        Enc(Vec::new())
    }
    pub fn u8(mut self, v: u8) -> Enc {
        self.0.push(v);
        self
    }
    pub fn bool(self, v: bool) -> Enc {
        self.u8(u8::from(v))
    }
    pub fn u32(mut self, v: u32) -> Enc {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(mut self, v: u64) -> Enc {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    /// Число IEEE 754 битами (`u64 LE`): значение переносится без округления.
    pub fn f64(self, v: f64) -> Enc {
        self.u64(v.to_bits())
    }
    /// Длина списка или строки; больше `u32` в кадр 64 МиБ не помещается.
    pub fn len(self, n: usize) -> Enc {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX))
    }
    pub fn bytes(self, v: &[u8]) -> Enc {
        let mut e = self.len(v.len());
        e.0.extend_from_slice(v);
        e
    }
    pub fn str(self, v: &str) -> Enc {
        self.bytes(v.as_bytes())
    }
    pub fn opt_str(self, v: Option<&str>) -> Enc {
        match v {
            Some(s) => self.u8(1).str(s),
            None => self.u8(0),
        }
    }
    pub fn opt_u64(self, v: Option<u64>) -> Enc {
        match v {
            Some(n) => self.u8(1).u64(n),
            None => self.u8(0),
        }
    }
    pub fn pairs(self, v: &[(String, String)]) -> Enc {
        v.iter().fold(self.len(v.len()), |e, (a, b)| e.str(a).str(b))
    }
    pub fn strs(self, v: &[String]) -> Enc {
        v.iter().fold(self.len(v.len()), |e, s| e.str(s))
    }
    pub fn done(self) -> Vec<u8> {
        self.0
    }
}

/// Разбор тела кадра; ошибка — порча кадра.
pub struct Dec<'a> {
    b: &'a [u8],
    at: usize,
}

fn bad() -> String {
    "malformed frame".into()
}

impl<'a> Dec<'a> {
    pub fn new(b: &'a [u8]) -> Dec<'a> {
        Dec { b, at: 0 }
    }
    /// Тело разобрано целиком; лишние байты — порча кадра.
    pub fn end(&self) -> Result<(), String> {
        if self.at == self.b.len() { Ok(()) } else { Err(bad()) }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len()).ok_or_else(bad)?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    pub fn bool(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(bad()),
        }
    }
    pub fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub fn u64(&mut self) -> Result<u64, String> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    pub fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_bits(self.u64()?))
    }
    /// Длина списка: каждый элемент занимает хотя бы байт, иначе кадр испорчен.
    pub fn len(&mut self) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n > self.b.len() - self.at {
            return Err(bad());
        }
        Ok(n)
    }
    pub fn bytes(&mut self) -> Result<Vec<u8>, String> {
        let n = self.len()?;
        Ok(self.take(n)?.to_vec())
    }
    pub fn str(&mut self) -> Result<String, String> {
        String::from_utf8(self.bytes()?).map_err(|_| bad())
    }
    pub fn opt_str(&mut self) -> Result<Option<String>, String> {
        Ok(if self.bool()? { Some(self.str()?) } else { None })
    }
    pub fn opt_u64(&mut self) -> Result<Option<u64>, String> {
        Ok(if self.bool()? { Some(self.u64()?) } else { None })
    }
    pub fn pairs(&mut self) -> Result<Vec<(String, String)>, String> {
        let n = self.len()?;
        (0..n).map(|_| Ok((self.str()?, self.str()?))).collect()
    }
    pub fn strs(&mut self) -> Result<Vec<String>, String> {
        let n = self.len()?;
        (0..n).map(|_| self.str()).collect()
    }
    pub fn url(&mut self) -> Result<Url, String> {
        Url::parse(&self.str()?).map_err(|e| e.to_string())
    }
    /// Перечисление по номеру из кодировщика `enc` (номера — исчерпывающий `match` в нём).
    fn pick<T: Copy>(&mut self, all: &[T], enc: fn(T) -> u8) -> Result<T, String> {
        let b = self.u8()?;
        all.iter().copied().find(|&v| enc(v) == b).ok_or_else(bad)
    }
}

fn destination(d: Destination) -> u8 {
    match d {
        Destination::Document => 0,
        Destination::Iframe => 1,
        Destination::Frame => 2,
        Destination::Script => 3,
        Destination::Style => 4,
        Destination::Image => 5,
        Destination::Empty => 6,
        Destination::Worker => 7,
        Destination::Font => 8,
        Destination::Track => 9,
        Destination::Audio => 10,
        Destination::Video => 11,
        Destination::Prefetch => 12,
        Destination::Manifest => 13,
        Destination::Favicon => 14,
    }
}
const DESTINATIONS: [Destination; 15] = [
    Destination::Document,
    Destination::Iframe,
    Destination::Frame,
    Destination::Script,
    Destination::Style,
    Destination::Image,
    Destination::Empty,
    Destination::Worker,
    Destination::Font,
    Destination::Track,
    Destination::Audio,
    Destination::Video,
    Destination::Prefetch,
    Destination::Manifest,
    Destination::Favicon,
];

fn mode(m: RequestMode) -> u8 {
    match m {
        RequestMode::Navigate => 0,
        RequestMode::NoCors => 1,
        RequestMode::Cors => 2,
        RequestMode::SameOrigin => 3,
    }
}
const MODES: [RequestMode; 4] = [RequestMode::Navigate, RequestMode::NoCors, RequestMode::Cors, RequestMode::SameOrigin];

fn policy(p: ReferrerPolicy) -> u8 {
    match p {
        ReferrerPolicy::NoReferrer => 0,
        ReferrerPolicy::NoReferrerWhenDowngrade => 1,
        ReferrerPolicy::SameOrigin => 2,
        ReferrerPolicy::Origin => 3,
        ReferrerPolicy::StrictOrigin => 4,
        ReferrerPolicy::OriginWhenCrossOrigin => 5,
        ReferrerPolicy::StrictOriginWhenCrossOrigin => 6,
        ReferrerPolicy::UnsafeUrl => 7,
    }
}
const POLICIES: [ReferrerPolicy; 8] = [
    ReferrerPolicy::NoReferrer,
    ReferrerPolicy::NoReferrerWhenDowngrade,
    ReferrerPolicy::SameOrigin,
    ReferrerPolicy::Origin,
    ReferrerPolicy::StrictOrigin,
    ReferrerPolicy::OriginWhenCrossOrigin,
    ReferrerPolicy::StrictOriginWhenCrossOrigin,
    ReferrerPolicy::UnsafeUrl,
];

fn credentials(c: CredentialsMode) -> u8 {
    match c {
        CredentialsMode::Omit => 0,
        CredentialsMode::SameOrigin => 1,
        CredentialsMode::Include => 2,
    }
}
const CREDENTIALS: [CredentialsMode; 3] = [CredentialsMode::Omit, CredentialsMode::SameOrigin, CredentialsMode::Include];

fn redirect(r: RedirectMode) -> u8 {
    match r {
        RedirectMode::Follow => 0,
        RedirectMode::Error => 1,
        RedirectMode::Manual => 2,
    }
}
const REDIRECTS: [RedirectMode; 3] = [RedirectMode::Follow, RedirectMode::Error, RedirectMode::Manual];

fn source(s: RequestSource) -> u8 {
    match s {
        RequestSource::Fetch => 0,
        RequestSource::Xhr => 1,
        RequestSource::Beacon => 2,
    }
}
const SOURCES: [RequestSource; 3] = [RequestSource::Fetch, RequestSource::Xhr, RequestSource::Beacon];

fn cache(c: CacheMode) -> u8 {
    match c {
        CacheMode::Default => 0,
        CacheMode::ValidateCache => 1,
        CacheMode::BypassCache => 2,
        CacheMode::NoStore => 3,
    }
}
const CACHES: [CacheMode; 4] = [CacheMode::Default, CacheMode::ValidateCache, CacheMode::BypassCache, CacheMode::NoStore];

fn tainting(t: Tainting) -> u8 {
    match t {
        Tainting::Basic => 0,
        Tainting::Cors => 1,
        Tainting::Opaque => 2,
    }
}
const TAINTINGS: [Tainting; 3] = [Tainting::Basic, Tainting::Cors, Tainting::Opaque];

fn script_same_site(s: ScriptSameSite) -> u8 {
    match s {
        ScriptSameSite::Strict => 0,
        ScriptSameSite::Lax => 1,
        ScriptSameSite::None => 2,
    }
}
const SCRIPT_SAME_SITES: [ScriptSameSite; 3] = [ScriptSameSite::Strict, ScriptSameSite::Lax, ScriptSameSite::None];

fn change_cause(c: CookieChangeCause) -> u8 {
    match c {
        CookieChangeCause::Inserted => 0,
        CookieChangeCause::InsertedNoValueChangeOverwrite => 1,
        CookieChangeCause::InsertedNoChangeOverwrite => 2,
        CookieChangeCause::Explicit => 3,
        CookieChangeCause::UnknownDeletion => 4,
        CookieChangeCause::Overwrite => 5,
        CookieChangeCause::Expired => 6,
        CookieChangeCause::Evicted => 7,
        CookieChangeCause::ExpiredOverwrite => 8,
    }
}
const CHANGE_CAUSES: [CookieChangeCause; 9] = [
    CookieChangeCause::Inserted,
    CookieChangeCause::InsertedNoValueChangeOverwrite,
    CookieChangeCause::InsertedNoChangeOverwrite,
    CookieChangeCause::Explicit,
    CookieChangeCause::UnknownDeletion,
    CookieChangeCause::Overwrite,
    CookieChangeCause::Expired,
    CookieChangeCause::Evicted,
    CookieChangeCause::ExpiredOverwrite,
];

fn enc_opt_same_site(e: Enc, s: Option<ScriptSameSite>) -> Enc {
    match s {
        Some(s) => e.u8(1).u8(script_same_site(s)),
        None => e.u8(0),
    }
}

fn dec_opt_same_site(d: &mut Dec) -> Result<Option<ScriptSameSite>, String> {
    if d.bool()? { d.pick(&SCRIPT_SAME_SITES, script_same_site).map(Some) } else { Ok(None) }
}

fn enc_script_cookie(e: Enc, c: &ScriptCookie) -> Enc {
    let e = e.str(&c.name).str(&c.value).str(&c.domain).str(&c.path);
    let e = e.opt_u64(c.expires.map(i64::cast_unsigned)).bool(c.secure);
    enc_opt_same_site(enc_opt_same_site(e, c.same_site), c.effective_same_site).bool(c.partitioned)
}

fn dec_script_cookie(d: &mut Dec) -> Result<ScriptCookie, String> {
    Ok(ScriptCookie {
        name: d.str()?,
        value: d.str()?,
        domain: d.str()?,
        path: d.str()?,
        expires: d.opt_u64()?.map(u64::cast_signed),
        secure: d.bool()?,
        same_site: dec_opt_same_site(d)?,
        effective_same_site: dec_opt_same_site(d)?,
        partitioned: d.bool()?,
    })
}

/// Cookies, видимые скрипту документа (ответ `COOKIE_LIST`).
pub fn enc_script_cookies(cookies: &[ScriptCookie]) -> Vec<u8> {
    cookies.iter().fold(Enc::new().len(cookies.len()), enc_script_cookie).done()
}

pub fn dec_script_cookies(d: &mut Dec) -> Result<Vec<ScriptCookie>, String> {
    let n = d.len()?;
    (0..n).map(|_| dec_script_cookie(d)).collect()
}

/// Запись `cookieStore` (`COOKIE_STORE`).
pub fn enc_script_write(e: Enc, c: &ScriptSetCookie) -> Enc {
    let e = e.str(&c.name).str(&c.value).str(&c.domain).str(&c.path);
    e.opt_u64(c.expires.map(i64::cast_unsigned)).u8(script_same_site(c.same_site)).bool(c.partitioned)
}

pub fn dec_script_write(d: &mut Dec) -> Result<ScriptSetCookie, String> {
    Ok(ScriptSetCookie {
        name: d.str()?,
        value: d.str()?,
        domain: d.str()?,
        path: d.str()?,
        expires: d.opt_u64()?.map(u64::cast_signed),
        same_site: d.pick(&SCRIPT_SAME_SITES, script_same_site)?,
        partitioned: d.bool()?,
    })
}

pub fn enc_cookie_change(c: &CookieChange) -> Vec<u8> {
    enc_script_cookie(Enc::new().u8(change_cause(c.cause)), &c.cookie).done()
}

pub fn dec_cookie_change(d: &mut Dec) -> Result<CookieChange, String> {
    let cause = d.pick(&CHANGE_CAUSES, change_cause)?;
    Ok(CookieChange { cookie: dec_script_cookie(d)?, cause })
}

/// Запрос страницы (`Fetch`, ADR 070 п. 3).
pub fn enc_request(r: &Request) -> Vec<u8> {
    let e = Enc::new().str(r.url.as_str()).str(&r.method).pairs(&r.headers);
    let e = match &r.body {
        Some(b) => e.u8(1).bytes(b),
        None => e.u8(0),
    };
    let e = e
        .u8(destination(r.destination))
        .u8(mode(r.mode))
        .opt_str(r.referrer.as_deref())
        .u8(policy(r.referrer_policy))
        .opt_str(r.initiator.as_deref())
        .u8(credentials(r.credentials))
        .u8(redirect(r.redirect))
        .bool(r.async_or_defer)
        .bool(r.synchronous)
        .u8(source(r.source))
        .bool(r.use_cors_preflight)
        .strs(&r.ancestors)
        .bool(r.user_activation)
        .bool(r.body_from_history)
        .bool(r.downloads_sandboxed)
        .u8(cache(r.cache))
        .pairs(&r.exempt_headers);
    enc_agent(enc_hints(e, r.client_hints.as_ref()), r.agent.as_deref()).done()
}

/// Команда `setUserAgentOverride` (ADR 161) — строка JSON.
fn enc_agent(e: Enc, a: Option<&AgentOverride>) -> Enc {
    e.opt_str(a.and_then(|a| serde_json::to_string(a).ok()).as_deref())
}

fn dec_agent(d: &mut Dec) -> Result<Option<Arc<AgentOverride>>, String> {
    d.opt_str()?.map(|s| serde_json::from_str(&s).map(Arc::new).map_err(|_| bad())).transpose()
}

/// Политика подсказок запроса (ADR 120): `0` — нет; `1`, `top`, включённые, число записей и
/// каждая — имя, `all`, происхождения.
fn enc_hints(e: Enc, h: Option<&HintsPolicy>) -> Enc {
    let Some(h) = h else { return e.u8(0) };
    let e = e.u8(1).str(&h.top).strs(&h.enabled).len(h.allow.len());
    h.allow.iter().fold(e, |e, a| e.str(&a.name).bool(a.all).strs(&a.origins))
}

fn dec_hints(d: &mut Dec) -> Result<Option<HintsPolicy>, String> {
    if !d.bool()? {
        return Ok(None);
    }
    let (top, enabled) = (d.str()?, d.strs()?);
    let n = d.len()?;
    let allow = (0..n)
        .map(|_| Ok(HintAllow { name: d.str()?, all: d.bool()?, origins: d.strs()? }))
        .collect::<Result<_, String>>()?;
    Ok(Some(HintsPolicy { top, enabled, allow }))
}

pub fn dec_request(d: &mut Dec) -> Result<Request, String> {
    Ok(Request {
        url: d.url()?,
        method: d.str()?,
        headers: d.pairs()?,
        body: if d.bool()? { Some(d.bytes()?) } else { None },
        destination: d.pick(&DESTINATIONS, destination)?,
        mode: d.pick(&MODES, mode)?,
        referrer: d.opt_str()?,
        referrer_policy: d.pick(&POLICIES, policy)?,
        initiator: d.opt_str()?,
        credentials: d.pick(&CREDENTIALS, credentials)?,
        redirect: d.pick(&REDIRECTS, redirect)?,
        async_or_defer: d.bool()?,
        synchronous: d.bool()?,
        source: d.pick(&SOURCES, source)?,
        use_cors_preflight: d.bool()?,
        ancestors: d.strs()?,
        user_activation: d.bool()?,
        body_from_history: d.bool()?,
        downloads_sandboxed: d.bool()?,
        cache: d.pick(&CACHES, cache)?,
        exempt_headers: d.pairs()?,
        client_hints: dec_hints(d)?,
        agent: dec_agent(d)?,
    })
}

/// Ответ или его заголовок (у потока тело пустое). Последнее поле — замеры сети
/// (`Response::nav`): `0` — нет, `1` + [`enc_timing`].
pub fn enc_response(e: Enc, r: &Response) -> Enc {
    let e = e.u32(u32::from(r.status)).str(&r.status_text).pairs(&r.headers).bytes(&r.body).str(r.url.as_str());
    let e = r.redirects.iter().fold(e.len(r.redirects.len()), |e, u| e.str(u.as_str())).u8(tainting(r.tainting));
    match &r.nav {
        Some(n) => enc_timing(e.u8(1), n),
        None => e.u8(0),
    }
}

pub fn dec_response(d: &mut Dec) -> Result<Response, String> {
    let status = u16::try_from(d.u32()?).map_err(|_| bad())?;
    let (status_text, headers, body, url) = (d.str()?, d.pairs()?, d.bytes()?, d.url()?);
    let n = d.len()?;
    let redirects = (0..n).map(|_| d.url()).collect::<Result<_, _>>()?;
    let tainting = d.pick(&TAINTINGS, tainting)?;
    let nav = if d.bool()? { Some(Box::new(dec_timing(d)?)) } else { None };
    Ok(Response { status, status_text, headers, body, url, redirects, tainting, nav })
}

/// Замеры сети ответа как есть (значения загрузчика, без пересчёта): версия, `from_cache`, `decoded`,
/// шаг итогового ответа, число шагов перенаправлений и каждый — код ответа (`u32`), заголовки,
/// шаг. Шаг:
/// `connection_reused`, `0`/`1` + времена ([`PhaseTimes`] по порядку полей, `f64`),
/// `received_bytes`, `sent_bytes`, `encoded_body_size` (`opt_u64`). `request_time` — секунды часов процесса сети:
/// движок берёт только их разности внутри ответа.
fn enc_timing(e: Enc, n: &ResponseTiming) -> Enc {
    let e = enc_step(e.str(&n.version).bool(n.from_cache).bool(n.decoded), &n.response);
    n.redirects.iter().fold(e.len(n.redirects.len()), |e, r| enc_step(e.u32(u32::from(r.status)).pairs(&r.headers), &r.step))
}

fn dec_timing(d: &mut Dec) -> Result<ResponseTiming, String> {
    let (version, from_cache, decoded, response) = (d.str()?, d.bool()?, d.bool()?, dec_step(d)?);
    let n = d.len()?;
    let redirects = (0..n)
        .map(|_| {
            let status = u16::try_from(d.u32()?).map_err(|_| bad())?;
            Ok(RedirectTiming { status, headers: d.pairs()?, step: dec_step(d)? })
        })
        .collect::<Result<_, String>>()?;
    Ok(ResponseTiming { version, from_cache, decoded, response, redirects })
}

fn enc_step(e: Enc, s: &StepTiming) -> Enc {
    let e = e.bool(s.connection_reused);
    let e = match &s.times {
        Some(t) => [
            t.request_time,
            t.dns_start,
            t.dns_end,
            t.connect_start,
            t.ssl_start,
            t.ssl_end,
            t.connect_end,
            t.send_start,
            t.send_end,
            t.receive_headers_start,
            t.receive_headers_end,
            t.receive_body_end,
        ]
        .into_iter()
        .fold(e.u8(1), Enc::f64),
        None => e.u8(0),
    };
    e.opt_u64(s.received_bytes).opt_u64(s.sent_bytes).opt_u64(s.encoded_body_size)
}

fn dec_step(d: &mut Dec) -> Result<StepTiming, String> {
    let connection_reused = d.bool()?;
    let times = if d.bool()? {
        Some(PhaseTimes {
            request_time: d.f64()?,
            dns_start: d.f64()?,
            dns_end: d.f64()?,
            connect_start: d.f64()?,
            ssl_start: d.f64()?,
            ssl_end: d.f64()?,
            connect_end: d.f64()?,
            send_start: d.f64()?,
            send_end: d.f64()?,
            receive_headers_start: d.f64()?,
            receive_headers_end: d.f64()?,
            receive_body_end: d.f64()?,
        })
    } else {
        None
    };
    Ok(StepTiming {
        connection_reused,
        times,
        received_bytes: d.opt_u64()?,
        sent_bytes: d.opt_u64()?,
        encoded_body_size: d.opt_u64()?,
    })
}

/// Событие наблюдателя запроса ([`untra_net::Observer`]) в кадре `FETCH_FACT`.
#[derive(Clone, Debug, PartialEq)]
pub enum NetFact {
    Hop { method: String, url: String, has_body: bool },
    Sent(Vec<(String, String)>),
    Received(Box<untra_page::NetHop>),
    /// Начат предварительный запрос на этот адрес.
    Preflight(String),
    End(Option<String>),
    /// Наблюдателя предварительного запроса больше нет.
    Gone,
}

/// Кадр `FETCH_FACT`; `preflight` — событие предварительного запроса.
pub fn enc_net_fact(preflight: bool, f: &NetFact) -> Vec<u8> {
    let e = Enc::new().bool(preflight);
    match f {
        NetFact::Hop { method, url, has_body } => e.u8(0).str(method).str(url).bool(*has_body),
        NetFact::Sent(h) => e.u8(1).pairs(h),
        NetFact::Received(h) => {
            let e = e.u8(2).u32(u32::from(h.reply.status)).str(&h.reply.status_text).pairs(&h.reply.headers);
            enc_step(e.str(&h.protocol).opt_str(h.remote.as_deref()).bool(h.from_cache), &h.step)
        }
        NetFact::Preflight(url) => e.u8(3).str(url),
        NetFact::End(error) => e.u8(4).opt_str(error.as_deref()),
        NetFact::Gone => e.u8(5),
    }
    .done()
}

pub fn dec_net_fact(d: &mut Dec) -> Result<(bool, NetFact), String> {
    let preflight = d.bool()?;
    let fact = match d.u8()? {
        0 => NetFact::Hop { method: d.str()?, url: d.str()?, has_body: d.bool()? },
        1 => NetFact::Sent(d.pairs()?),
        2 => {
            let reply = untra_page::NetReply { status: code(u64::from(d.u32()?))?, status_text: d.str()?, headers: d.pairs()? };
            NetFact::Received(Box::new(untra_page::NetHop { reply, protocol: d.str()?, remote: d.opt_str()?, from_cache: d.bool()?, step: dec_step(d)? }))
        }
        3 => NetFact::Preflight(d.str()?),
        4 => NetFact::End(d.opt_str()?),
        5 => NetFact::Gone,
        _ => return Err(bad()),
    };
    Ok((preflight, fact))
}

/// Исход загрузки: `0` + ответ или `1` + текст ошибки.
pub fn enc_result(e: Enc, r: &LoadResult) -> Enc {
    match r {
        Ok(resp) => enc_response(e.u8(0), resp),
        Err(LoadError(m)) => e.u8(1).str(m),
    }
}

pub fn dec_result(d: &mut Dec) -> Result<LoadResult, String> {
    Ok(match d.u8()? {
        0 => Ok(dec_response(d)?),
        1 => Err(LoadError(d.str()?)),
        _ => return Err(bad()),
    })
}

/// Конец тела потокового ответа (`FETCH_END`): ошибка (`opt_str`), сырые байты тела (`opt_u64`),
/// конец тела (`f64`, как [`PhaseTimes::receive_body_end`]).
pub fn enc_body_end(e: Enc, r: &Result<(), LoadError>, encoded_body_size: Option<u64>, receive_body_end: f64) -> Enc {
    e.opt_str(r.as_ref().err().map(|e| e.0.as_str())).opt_u64(encoded_body_size).f64(receive_body_end)
}

pub type BodyEnd = (Result<(), LoadError>, Option<u64>, f64);

pub fn dec_body_end(d: &mut Dec) -> Result<BodyEnd, String> {
    Ok((d.opt_str()?.map_or(Ok(()), |m| Err(LoadError(m))), d.opt_u64()?, d.f64()?))
}

/// Ответы страницы (структуры `untra-mcp`) — полями кадра: снимок — дерево в прямом порядке
/// (вложенность DOM не ограничена, у `serde_json` предел глубины 128).
pub fn enc_navigated(n: &Navigated) -> Vec<u8> {
    let e = Enc::new().str(&n.url).opt_u64(n.status.map(u64::from)).str(&n.title).u64(n.errors as u64).bool(n.settled);
    match &n.obstacle {
        None => e.bool(false),
        Some(o) => put_obstacle(e.bool(true), o),
    }
    .done()
}

pub fn dec_navigated(d: &mut Dec) -> Result<Navigated, String> {
    Ok(Navigated {
        url: d.str()?,
        status: d.opt_u64()?.map(|s| u16::try_from(s).map_err(|_| bad())).transpose()?,
        title: d.str()?,
        errors: usize::try_from(d.u64()?).map_err(|_| bad())?,
        settled: d.bool()?,
        obstacle: if d.bool()? { Some(get_obstacle(d)?) } else { None },
    })
}

/// Препятствие документа: вид номером, затем поля по порядку (общий для кадра брокера и операций страницы).
pub fn put_obstacle(e: Enc, o: &Obstacle) -> Enc {
    let kind = match o.kind {
        Kind::HttpError => 0,
        Kind::RateLimited => 1,
        Kind::Challenge => 2,
        Kind::CaptchaSuspected => 3,
    };
    e.u8(kind).u64(u64::from(o.status)).opt_u64(o.retry_after_s).str(&o.url).str(&o.reason).bool(o.needs_human)
}

pub fn get_obstacle(d: &mut Dec) -> Result<Obstacle, String> {
    let kind = match d.u8()? {
        0 => Kind::HttpError,
        1 => Kind::RateLimited,
        2 => Kind::Challenge,
        3 => Kind::CaptchaSuspected,
        _ => return Err(bad()),
    };
    Ok(Obstacle {
        kind,
        status: u16::try_from(d.u64()?).map_err(|_| bad())?,
        retry_after_s: d.opt_u64()?,
        url: d.str()?,
        reason: d.str()?,
        needs_human: d.bool()?,
    })
}

pub fn enc_evaluated(v: &Evaluated) -> Vec<u8> {
    match v {
        Evaluated::Json(s) => Enc::new().u8(0).str(s),
        Evaluated::Opaque(s) => Enc::new().u8(1).str(s),
    }
    .done()
}

pub fn dec_evaluated(d: &mut Dec) -> Result<Evaluated, String> {
    Ok(match d.u8()? {
        0 => Evaluated::Json(d.str()?),
        1 => Evaluated::Opaque(d.str()?),
        _ => return Err(bad()),
    })
}

fn enc_node(e: Enc, n: &SnapNode) -> Enc {
    match n {
        SnapNode::Text(t) => e.u8(0).str(t),
        SnapNode::Element { tag, attrs, children } => {
            children.iter().fold(e.u8(1).str(tag).pairs(attrs).len(children.len()), enc_node)
        }
    }
}

/// Узел снимка на глубине `depth` (корни — 0); `left` — сколько узлов ещё можно.
///
/// Пределы — те же, что у снимка движка (`untra_page::snapshot`): дети есть только у элементов
/// мельче [`SNAPSHOT_MAX_DEPTH`], узлов не больше [`SNAPSHOT_MAX_NODES`]. Больше движок не
/// строит, так что кадр сверх них — порча (ADR 008: движок мог быть взломан), а рекурсия
/// разбора и всех обходов снимка у брокера ограничена `SNAPSHOT_MAX_DEPTH + 1` уровнями.
fn dec_node(d: &mut Dec, depth: usize, left: &mut usize) -> Result<SnapNode, String> {
    *left = left.checked_sub(1).ok_or_else(bad)?;
    Ok(match d.u8()? {
        0 => SnapNode::Text(d.str()?),
        1 => {
            let (tag, attrs, n) = (d.str()?, d.pairs()?, d.len()?);
            if n > 0 && depth >= SNAPSHOT_MAX_DEPTH {
                return Err(bad());
            }
            let children = (0..n).map(|_| dec_node(d, depth + 1, left)).collect::<Result<_, _>>()?;
            SnapNode::Element { tag, attrs, children }
        }
        _ => return Err(bad()),
    })
}

pub fn enc_snapshot(t: &SnapshotTree) -> Vec<u8> {
    let e = Enc::new().str(&t.url).str(&t.title).bool(t.truncated).u64(t.document);
    t.nodes.iter().fold(e.len(t.nodes.len()), enc_node).done()
}

pub fn dec_snapshot(d: &mut Dec) -> Result<SnapshotTree, String> {
    let (url, title, truncated, document, n) = (d.str()?, d.str()?, d.bool()?, d.u64()?, d.len()?);
    let mut left = SNAPSHOT_MAX_NODES;
    let nodes = (0..n).map(|_| dec_node(d, 0, &mut left)).collect::<Result<_, _>>()?;
    Ok(SnapshotTree { url, title, truncated, nodes, document })
}

pub fn enc_console(c: &ConsoleLog) -> Vec<u8> {
    Enc::new().u64(c.total as u64).strs(&c.messages).done()
}

pub fn dec_console(d: &mut Dec) -> Result<ConsoleLog, String> {
    Ok(ConsoleLog { total: usize::try_from(d.u64()?).map_err(|_| bad())?, messages: d.strs()? })
}

pub fn enc_network(v: &[NetRecord]) -> Vec<u8> {
    v.iter()
        .fold(Enc::new().len(v.len()), |e, r| {
            e.str(&r.method)
                .str(&r.url)
                .opt_u64(r.status.map(u64::from))
                .str(&r.resource_type)
                .opt_str(r.failed.as_deref())
                .u64(r.bytes)
                .opt_u64(r.duration_ms)
        })
        .done()
}

pub fn dec_network(d: &mut Dec) -> Result<Vec<NetRecord>, String> {
    let n = d.len()?;
    (0..n)
        .map(|_| {
            Ok(NetRecord {
                method: d.str()?,
                url: d.str()?,
                status: d.opt_u64()?.map(|s| u16::try_from(s).map_err(|_| bad())).transpose()?,
                resource_type: d.str()?,
                failed: d.opt_str()?,
                bytes: d.u64()?,
                duration_ms: d.opt_u64()?,
            })
        })
        .collect()
}

pub fn enc_ws_request(r: &WebSocketRequest) -> Vec<u8> {
    let e = Enc::new().str(&r.url).str(&r.origin).opt_str(r.top_frame.as_deref()).strs(&r.protocols);
    enc_agent(e, r.agent.as_deref()).done()
}

pub fn enc_ws_shake(h: &crate::netloader::WsShake) -> Vec<u8> {
    Enc::new().pairs(&h.request).u32(u32::from(h.status)).str(&h.status_text).pairs(&h.response).done()
}

pub fn dec_ws_shake(d: &mut Dec) -> Result<crate::netloader::WsShake, String> {
    Ok(crate::netloader::WsShake { request: d.pairs()?, status: code(u64::from(d.u32()?))?, status_text: d.str()?, response: d.pairs()? })
}

pub fn dec_ws_request(d: &mut Dec) -> Result<WebSocketRequest, String> {
    Ok(WebSocketRequest { url: d.str()?, origin: d.str()?, top_frame: d.opt_str()?, protocols: d.strs()?, agent: dec_agent(d)? })
}

/// Части большого сообщения WebSocket, кроме последней; текст делится между символами: последняя часть — сама строка UTF-8.
pub fn ws_parts(data: &[u8], text: bool) -> Vec<&[u8]> {
    let (mut parts, mut rest) = (Vec::new(), data);
    while rest.len() > WS_PART_SIZE {
        let mut end = WS_PART_SIZE;
        while text && rest[end] & 0xc0 == 0x80 {
            end -= 1;
        }
        let (part, next) = rest.split_at(end);
        parts.push(part);
        rest = next;
    }
    parts
}

/// Тело `WS_PART` (у `WS_SEND_PART` — после номера соединения).
pub fn enc_ws_part(e: Enc, total: usize, part: &[u8]) -> Vec<u8> {
    e.u64(total as u64).bytes(part).done()
}

/// Пришедшие части большого сообщения.
#[derive(Default)]
pub struct WsParts {
    data: Vec<u8>,
    total: usize,
}

impl WsParts {
    /// Часть из тела [`enc_ws_part`]. Не хватило памяти — ошибка, как у сообщения сверх предела (`untra-net`).
    pub fn add(&mut self, d: &mut Dec) -> Result<(), String> {
        let (total, part) = (d.u64()?, d.bytes()?);
        if self.data.is_empty() {
            self.total = usize::try_from(total).unwrap_or(usize::MAX);
            if self.total > untra_net::WS_MAX_BUFFER || self.data.try_reserve_exact(self.total).is_err() {
                return Err("Message size is too large.".into());
            }
        }
        if part.is_empty() || total != self.total as u64 || self.data.len() + part.len() > self.total {
            return Err(bad());
        }
        self.data.extend_from_slice(&part);
        Ok(())
    }

    /// Сообщение целиком: `last` — его последняя часть (или всё оно, если частей не было).
    fn join(&mut self, last: Vec<u8>) -> Result<Vec<u8>, String> {
        let mut data = std::mem::take(&mut self.data);
        if data.is_empty() {
            return Ok(last);
        }
        if data.len() + last.len() != self.total {
            return Err(bad());
        }
        data.extend_from_slice(&last);
        Ok(data)
    }

    pub fn event(&mut self, e: WebSocketEvent) -> Result<WebSocketEvent, String> {
        Ok(match e {
            WebSocketEvent::Text(t) if !self.data.is_empty() => WebSocketEvent::Text(String::from_utf8(self.join(t.into_bytes())?).map_err(|_| bad())?),
            WebSocketEvent::Binary(b) => WebSocketEvent::Binary(self.join(b)?),
            e => e,
        })
    }

    pub fn command(&mut self, c: WebSocketCommand) -> Result<WebSocketCommand, String> {
        Ok(match c {
            WebSocketCommand::Text(t) if !self.data.is_empty() => WebSocketCommand::Text(String::from_utf8(self.join(t.into_bytes())?).map_err(|_| bad())?),
            WebSocketCommand::Binary(b) => WebSocketCommand::Binary(self.join(b)?),
            c => c,
        })
    }
}

/// Команда с данными (или их последней частью).
pub fn enc_ws_data(e: Enc, data: &[u8], text: bool) -> Enc {
    e.u8(if text { 1 } else { 2 }).bytes(data)
}

pub fn enc_ws_command(e: Enc, c: Option<&WebSocketCommand>) -> Enc {
    match c {
        None => e.u8(0),
        Some(WebSocketCommand::Text(t)) => enc_ws_data(e, t.as_bytes(), true),
        Some(WebSocketCommand::Binary(b)) => enc_ws_data(e, b, false),
        Some(WebSocketCommand::Close { code, reason }) => e.u8(3).opt_u64(code.map(u64::from)).str(reason),
        Some(WebSocketCommand::Consumed(n)) => e.u8(4).u32(*n),
    }
}

pub fn dec_ws_command(d: &mut Dec) -> Result<Option<WebSocketCommand>, String> {
    Ok(Some(match d.u8()? {
        0 => return Ok(None),
        1 => WebSocketCommand::Text(d.str()?),
        2 => WebSocketCommand::Binary(d.bytes()?),
        3 => WebSocketCommand::Close { code: d.opt_u64()?.map(code).transpose()?, reason: d.str()? },
        4 => WebSocketCommand::Consumed(d.u32()?),
        t => return Err(format!("bad websocket command {t}")),
    }))
}

pub fn enc_ws_event(e: &WebSocketEvent) -> Vec<u8> {
    match e {
        WebSocketEvent::Open { protocol, extensions } => Enc::new().u8(0).str(protocol).str(extensions),
        WebSocketEvent::Text(t) => Enc::new().u8(1).str(t),
        WebSocketEvent::Binary(b) => Enc::new().u8(2).bytes(b),
        WebSocketEvent::Sent(n) => Enc::new().u8(3).u64(*n),
        WebSocketEvent::ClosingHandshake => Enc::new().u8(4),
        WebSocketEvent::Fail(m) => Enc::new().u8(5).str(m),
        WebSocketEvent::Drop { was_clean, code, reason } => Enc::new().u8(6).bool(*was_clean).u64(u64::from(*code)).str(reason),
    }
    .done()
}

pub fn dec_ws_event(d: &mut Dec) -> Result<WebSocketEvent, String> {
    Ok(match d.u8()? {
        0 => WebSocketEvent::Open { protocol: d.str()?, extensions: d.str()? },
        1 => WebSocketEvent::Text(d.str()?),
        2 => WebSocketEvent::Binary(d.bytes()?),
        3 => WebSocketEvent::Sent(d.u64()?),
        4 => WebSocketEvent::ClosingHandshake,
        5 => WebSocketEvent::Fail(d.str()?),
        6 => WebSocketEvent::Drop { was_clean: d.bool()?, code: code(d.u64()?)?, reason: d.str()? },
        t => return Err(format!("bad websocket event {t}")),
    })
}

fn code(v: u64) -> Result<u16, String> {
    u16::try_from(v).map_err(|_| format!("bad close code {v}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip_and_limits() {
        let mut buf = Vec::new();
        write_frame(&mut buf, 7, kind::NAVIGATE, &Enc::new().u32(3).str("https://a.test/").done()).unwrap();
        write_frame(&mut buf, 0, kind::CLOSE, &[]).unwrap();
        assert_eq!(&buf[..4], &(6u32 + 4 + 4 + 15).to_le_bytes());
        let mut r = buf.as_slice();
        let f = read_frame(&mut r).unwrap().unwrap();
        assert_eq!((f.id, f.kind), (7, kind::NAVIGATE));
        let mut d = Dec::new(&f.body);
        assert_eq!((d.u32().unwrap(), d.str().unwrap().as_str()), (3, "https://a.test/"));
        let f = read_frame(&mut r).unwrap().unwrap();
        assert_eq!((f.id, f.kind, f.body.len()), (0, kind::CLOSE, 0));
        assert!(read_frame(&mut r).unwrap().is_none());
        // Обрыв внутри кадра и длина сверх предела — ошибка, не конец потока.
        assert!(read_frame(&mut &buf[..5]).is_err());
        let huge = (MAX_FRAME as u32 + 1).to_le_bytes();
        assert!(read_frame(&mut &huge[..]).is_err());
        // Длина списка больше остатка — порча.
        assert!(Dec::new(&Enc::new().u32(1000).done()).strs().is_err());
    }

    /// Кадры `cookieStore`: каждое поле, причина и `SameSite` доходят как были; порча — ошибка.
    #[test]
    fn script_cookie_frames_round_trip() {
        let same_sites = [None, Some(ScriptSameSite::Strict), Some(ScriptSameSite::Lax), Some(ScriptSameSite::None)];
        let cookies: Vec<ScriptCookie> = (0i64..)
            .zip(same_sites)
            .map(|(i, same_site)| ScriptCookie {
                name: format!("имя{i}"),
                value: "v".into(),
                domain: "a.test".into(),
                path: "/p".into(),
                expires: [None, Some(-1), Some(i64::MAX), Some(0)][i as usize],
                secure: i % 2 == 0,
                same_site,
                effective_same_site: same_site.or(Some(ScriptSameSite::Lax)).filter(|_| i != 3),
                partitioned: i == 2,
            })
            .collect();
        assert_eq!(dec_script_cookies(&mut Dec::new(&enc_script_cookies(&cookies))).unwrap(), cookies);
        for (cause, cookie) in CHANGE_CAUSES.into_iter().zip(cookies.iter().cycle()) {
            let change = CookieChange { cookie: cookie.clone(), cause };
            assert_eq!(dec_cookie_change(&mut Dec::new(&enc_cookie_change(&change))).unwrap(), change);
        }
        for same_site in SCRIPT_SAME_SITES {
            let write = ScriptSetCookie {
                name: "n".into(),
                value: String::new(),
                domain: "a.test".into(),
                path: "/".into(),
                expires: Some(-5),
                same_site,
                partitioned: true,
            };
            assert_eq!(dec_script_write(&mut Dec::new(&enc_script_write(Enc::new(), &write).done())).unwrap(), write);
        }
        assert!(dec_cookie_change(&mut Dec::new(&[200])).is_err());
        assert!(dec_script_cookies(&mut Dec::new(&Enc::new().u32(1000).done())).is_err());
    }

    #[test]
    fn request_and_response_round_trip() {
        let mut r = Request::navigation(Url::parse("https://a.test/x?y").unwrap());
        r.method = "POST".into();
        r.headers = vec![("Content-Type".into(), "text/plain".into())];
        r.body = Some(b"hi".to_vec());
        r.destination = Destination::Video;
        r.referrer = Some("https://b.test/".into());
        r.referrer_policy = ReferrerPolicy::UnsafeUrl;
        r.credentials = CredentialsMode::Omit;
        r.source = RequestSource::Beacon;
        r.ancestors = vec!["https://c.test".into()];
        r.cache = CacheMode::NoStore;
        r.body_from_history = true;
        r.synchronous = true;
        r.downloads_sandboxed = true;
        r.exempt_headers = vec![("last-event-id".into(), "5".into())];
        let b = enc_request(&r);
        let back = dec_request(&mut Dec::new(&b)).unwrap();
        assert_eq!(format!("{r:?}"), format!("{back:?}"));
        assert!(back.client_hints.is_none());
        assert!(back.body_from_history && back.downloads_sandboxed && !back.user_activation);
        // Политика подсказок (ADR 120) переживает кадр: сохранённое происхождение, включённые
        // подсказки и списки разрешённых (`*`, происхождения, пустой).
        r.client_hints = Some(HintsPolicy {
            top: "https://a.test".into(),
            enabled: vec!["sec-ch-ua-platform-version".into()],
            allow: vec![
                HintAllow { name: "sec-ch-ua".into(), all: true, origins: Vec::new() },
                HintAllow { name: "sec-ch-ua-platform-version".into(), all: false, origins: vec!["https://b.test".into()] },
                HintAllow { name: "sec-ch-ua-model".into(), all: false, origins: Vec::new() },
            ],
        });
        r.agent = Some(Arc::new(AgentOverride { user_agent: "é\"".into(), accept_language: "it,es".into(), ..Default::default() }));
        let b = enc_request(&r);
        let back = dec_request(&mut Dec::new(&b)).unwrap();
        assert_eq!((&r.client_hints, &r.agent), (&back.client_hints, &back.agent));
        let resp = Response {
            status: 302,
            status_text: "Found".into(),
            headers: vec![("a".into(), "b".into())],
            body: vec![0, 1, 2],
            url: Url::parse("https://a.test/z").unwrap(),
            redirects: vec![Url::parse("https://a.test/y").unwrap()],
            tainting: Tainting::Opaque,
            nav: None,
        };
        let b = enc_result(Enc::new(), &Ok(resp.clone())).done();
        let back = dec_result(&mut Dec::new(&b)).unwrap().unwrap();
        assert_eq!(format!("{resp:?}"), format!("{back:?}"));
        let b = enc_result(Enc::new(), &Err(LoadError("boom".into()))).done();
        assert_eq!(dec_result(&mut Dec::new(&b)).unwrap().unwrap_err().0, "boom");
    }

    /// Замеры сети ответа переходят кадром как есть: с перенаправлениями, с пустыми этапами
    /// (`-1`), шагом без времён (кэш) и без замеров вовсе; заголовок потока — так же.
    #[test]
    fn response_timing_round_trip() {
        let times = PhaseTimes {
            request_time: 12_345.678_901_234,
            dns_start: -1.0,
            dns_end: -1.0,
            connect_start: 0.25,
            ssl_start: 1.5,
            ssl_end: 7.125,
            connect_end: 7.125,
            send_start: 7.5,
            send_end: 7.75,
            receive_headers_start: 20.0,
            receive_headers_end: 21.000_1,
            receive_body_end: 40.5,
        };
        let step = |times: Option<PhaseTimes>, reused: bool, bytes: Option<u64>| StepTiming {
            connection_reused: reused,
            times,
            received_bytes: bytes,
            sent_bytes: bytes.map(|b| b / 2),
            encoded_body_size: bytes.map(|b| b / 3),
        };
        let nav = ResponseTiming {
            version: "HTTP/2.0".into(),
            from_cache: true,
            decoded: true,
            response: step(Some(PhaseTimes { request_time: 12_345.7, ..times }), true, None),
            redirects: vec![
                RedirectTiming {
                    status: 301,
                    headers: vec![("Timing-Allow-Origin".into(), "*".into())],
                    step: step(Some(times), false, Some(321)),
                },
                RedirectTiming { status: 308, headers: vec![], step: step(None, false, None) },
            ],
        };
        for nav in [Some(nav), Some(ResponseTiming::default()), None] {
            let resp = Response {
                status: 200,
                status_text: String::new(),
                headers: vec![],
                body: b"ok".to_vec(),
                url: Url::parse("https://a.test/end").unwrap(),
                redirects: vec![Url::parse("https://a.test/a").unwrap(), Url::parse("https://b.test/b").unwrap()],
                tainting: Tainting::Basic,
                nav: nav.map(Box::new),
            };
            let b = enc_result(Enc::new(), &Ok(resp.clone())).done();
            let mut d = Dec::new(&b);
            let back = dec_result(&mut d).unwrap().unwrap();
            d.end().unwrap();
            assert_eq!(back.nav, resp.nav);
            assert_eq!(format!("{resp:?}"), format!("{back:?}"));
            let b = enc_response(Enc::new(), &resp).done();
            let mut d = Dec::new(&b);
            assert_eq!(dec_response(&mut d).unwrap().nav, resp.nav);
            d.end().unwrap();
        }
    }

    #[test]
    fn body_end_round_trip() {
        for (r, size, end) in [(Ok(()), Some(29), 40.5), (Err(LoadError("cut".into())), Some(7), -1.0), (Ok(()), None, -1.0)] {
            let b = enc_body_end(Enc::new(), &r, size, end).done();
            let mut d = Dec::new(&b);
            let back = dec_body_end(&mut d).unwrap();
            d.end().unwrap();
            assert_eq!((back.0.map_err(|e| e.0), back.1, back.2), (r.map_err(|e| e.0), size, end));
            assert!(dec_body_end(&mut Dec::new(&b[..b.len() - 1])).is_err());
        }
    }

    #[test]
    fn page_answers_round_trip() {
        // Вложенность глубже предела `serde_json` (128) проходит до предела снимка движка.
        let nest = |levels: usize| {
            let mut node = SnapNode::Text("x".into());
            for _ in 0..levels {
                node = SnapNode::Element { tag: "div".into(), attrs: vec![(" ref".into(), "e1".into())], children: vec![node] };
            }
            SnapshotTree { url: "https://a.test/".into(), title: "T".into(), nodes: vec![node, SnapNode::Text("y".into())], truncated: true, document: 42 }
        };
        let t = nest(SNAPSHOT_MAX_DEPTH);
        let back = dec_snapshot(&mut Dec::new(&enc_snapshot(&t))).unwrap();
        assert_eq!(format!("{t:?}"), format!("{back:?}"));
        // Глубже, чем строит движок, — порча кадра, не переполнение стека брокера.
        assert!(dec_snapshot(&mut Dec::new(&enc_snapshot(&nest(SNAPSHOT_MAX_DEPTH + 1)))).is_err());
        let mut deep = Enc::new().str("u").str("t").bool(false).u64(0).len(1);
        for _ in 0..1_000_000 {
            deep = deep.u8(1).str("div").len(0).len(1);
        }
        assert!(dec_snapshot(&mut Dec::new(&deep.u8(0).str("x").done())).is_err());
        // Узлов больше предела снимка — тоже.
        let flat = |n: usize| (0..n).fold(Enc::new().str("u").str("t").bool(false).u64(0).len(n), |e, _| e.u8(0).str("")).done();
        assert!(dec_snapshot(&mut Dec::new(&flat(SNAPSHOT_MAX_NODES))).is_ok());
        assert!(dec_snapshot(&mut Dec::new(&flat(SNAPSHOT_MAX_NODES + 1))).is_err());
        let n = Navigated { url: "u".into(), status: Some(404), title: "t".into(), errors: 2, settled: false, obstacle: None };
        assert_eq!(dec_navigated(&mut Dec::new(&enc_navigated(&n))).unwrap(), n);
        let o = Obstacle { kind: Kind::RateLimited, status: 429, retry_after_s: Some(7), url: "u".into(), reason: "r".into(), needs_human: false };
        let n = Navigated { obstacle: Some(o), ..n };
        assert_eq!(dec_navigated(&mut Dec::new(&enc_navigated(&n))).unwrap(), n);
        let v = Evaluated::Opaque("f".into());
        assert_eq!(dec_evaluated(&mut Dec::new(&enc_evaluated(&v))).unwrap(), v);
        let c = ConsoleLog { total: 3, messages: vec!["a".into()] };
        assert_eq!(dec_console(&mut Dec::new(&enc_console(&c))).unwrap(), c);
        let r = vec![NetRecord { method: "GET".into(), url: "u".into(), status: None, resource_type: "script".into(), failed: Some("net".into()), bytes: 9, duration_ms: Some(4) }];
        assert_eq!(dec_network(&mut Dec::new(&enc_network(&r))).unwrap(), r);
    }

    /// Части: деление текста между символами, лишнее и недостающее — порча, сверх предела буфера — отказ без падения.
    #[test]
    fn websocket_parts_round_trip() {
        let text = format!("{}😀{}", "a".repeat(WS_PART_SIZE - 2), "я".repeat(WS_PART_SIZE));
        let mut p = WsParts::default();
        let send = |p: &mut WsParts, total: usize, b: &[u8]| p.add(&mut Dec::new(&enc_ws_part(Enc::new(), total, b)));
        let parts = ws_parts(text.as_bytes(), true);
        assert_eq!(parts.iter().map(|b| b.len()).collect::<Vec<_>>(), [WS_PART_SIZE - 2, WS_PART_SIZE, WS_PART_SIZE]);
        let mut at = 0;
        for b in parts {
            send(&mut p, text.len(), b).unwrap();
            at += b.len();
        }
        assert!(p.event(WebSocketEvent::Text(text[at..].into())) == Ok(WebSocketEvent::Text(text.clone())));
        assert!(ws_parts(&[0; WS_PART_SIZE], false).is_empty());
        assert_eq!(p.command(WebSocketCommand::Text("b".into())), Ok(WebSocketCommand::Text("b".into())));
        for (total, more) in [(3, &[1, 2, 3][..]), (4, &[1]), (3, &[])] {
            let mut p = WsParts::default();
            send(&mut p, 3, &[1]).unwrap();
            assert!(send(&mut p, total, more).is_err(), "{total} {more:?}");
        }
        send(&mut p, 3, &[1]).unwrap();
        assert!(p.command(WebSocketCommand::Binary(vec![2])).is_err());
        for total in [untra_net::WS_MAX_BUFFER + 1, usize::MAX] {
            assert_eq!(send(&mut p, total, &[1]), Err("Message size is too large.".into()));
        }
    }

    #[test]
    fn websocket_frames_round_trip() {
        let r = WebSocketRequest { url: "wss://h/x".into(), origin: "null".into(), top_frame: None, protocols: vec!["a".into(), "b".into()], agent: None };
        let agent = AgentOverride { user_agent: "é\"".into(), metadata: Some(untra_profile::derive::UaData { mobile: true, ..Default::default() }), ..Default::default() };
        for r in [WebSocketRequest { agent: Some(Arc::new(agent)), ..r.clone() }, r] {
            assert_eq!(dec_ws_request(&mut Dec::new(&enc_ws_request(&r))).unwrap(), r);
        }
        let commands = [
            None,
            Some(WebSocketCommand::Text("т".into())),
            Some(WebSocketCommand::Binary(vec![0, 255])),
            Some(WebSocketCommand::Close { code: Some(4000), reason: "r".into() }),
            Some(WebSocketCommand::Close { code: None, reason: String::new() }),
            Some(WebSocketCommand::Consumed(u32::MAX)),
        ];
        for c in commands {
            assert_eq!(dec_ws_command(&mut Dec::new(&enc_ws_command(Enc::new(), c.as_ref()).done())).unwrap(), c);
        }
        let events = [
            WebSocketEvent::Open { protocol: "a".into(), extensions: "permessage-deflate".into() },
            WebSocketEvent::Text("т".into()),
            WebSocketEvent::Binary(vec![1]),
            WebSocketEvent::Sent(7),
            WebSocketEvent::ClosingHandshake,
            WebSocketEvent::Fail("x".into()),
            WebSocketEvent::Drop { was_clean: true, code: 1000, reason: "ok".into() },
        ];
        for e in events {
            assert_eq!(dec_ws_event(&mut Dec::new(&enc_ws_event(&e))).unwrap(), e);
        }
    }
}
