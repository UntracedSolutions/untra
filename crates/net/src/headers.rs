//! Заголовки навигации и подресурсов и их порядок на проводе.
//!
//! Значения: зависящее от устройства — из профиля и его производных
//! (`untra_profile::derive`), постоянное для версии Chrome — из `chrome`,
//! вычисляемое для подресурса — из `subresource`. Порядок навигации —
//! `net.header_order` профиля, подресурса — таблица версии (ADR 030).
//! Заголовки вне списка (cookie) ставятся перед первым заголовком уровня
//! HTTP/2 (`priority`).

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    task::Poll,
};

use untra_profile::{Profile, agent::AgentOverride, derive};
use wreq::{
    header::{
        ACCEPT, AUTHORIZATION, CACHE_CONTROL, CONNECTION, HeaderMap, HeaderName, HeaderValue, PRAGMA, PROXY_AUTHORIZATION, RANGE,
    },
    http2::{PriorityHandle, StreamPriority},
};
use wreq_proto::ext::OnPreserveHeaderCallback;

use crate::{
    Destination, FrameDestination, NetError, RequestSource, Subresource,
    chrome::{BrowserRequest, Navigation, Pseudo, StreamPriorities, SubresourceKind, Subresources},
    client::latin1,
    client_hints::{self, HintSet, Noise, Values},
    header_map,
    navigation::FrameHop,
    subresource::{self, Hop},
};

/// Мажорная версия Chrome профиля.
pub(crate) fn chrome_major(profile: &Profile) -> Result<u32, NetError> {
    derive::chrome_major(&profile.meta.chrome_version).ok_or_else(|| {
        NetError::Profile(format!(
            "meta.chrome_version: {}",
            profile.meta.chrome_version
        ))
    })
}

/// Значение заголовка устройства (UA, язык) из профиля; `None` — заголовок не из профиля. Подсказки — `Values`.
pub(crate) fn device_value(profile: &Profile, name: &str) -> Option<String> {
    match name {
        "user-agent" => Some(profile.net.user_agent.clone()),
        "accept-language" => Some(profile.net.accept_language.clone()),
        _ => None,
    }
}

/// Значение заголовка — ByteString Fetch: каждый символ до U+00FF — один байт
/// (Blink отдаёт сети байты как есть, не UTF-8). Выше U+00FF — `None`.
pub(crate) fn header_value_bytes(value: &str) -> Option<Vec<u8>> {
    value.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect()
}

pub(crate) fn header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), NetError> {
    let n = HeaderName::from_bytes(name.as_bytes())
        .map_err(|e| NetError::Profile(format!("header {name}: {e}")))?;
    let v = HeaderValue::from_bytes(&header_value_bytes(value).ok_or_else(|| {
        NetError::Profile(format!("value of {name}: character outside ByteString"))
    })?)
    .map_err(|e| NetError::Profile(format!("value of {name}: {e}")))?;
    Ok((n, v))
}

/// Начало подстановки значения автора с управляющими байтами; байт 0x80 в
/// начале — не то, с чего начинается значение, которое мы подставляем сами.
const RAW_PREFIX: &[u8] = b"\x80untra-raw-value:";

/// Значение автора. `net::HttpUtil::IsValidHeaderValue` Chrome отвергает
/// только NUL, CR и LF; остальные управляющие байты (0x01–0x1F, 0x7F) он шлёт
/// как есть. `HeaderValue` их не принимает (и `*_unchecked` у `http` — `unsafe`,
/// а крейт его запрещает), поэтому в `HeaderMap` такое значение стоит
/// подстановкой, а байты лежат в `raw`: на провод HTTP/1.1 их пишет `Callback`.
pub(crate) fn author_header(
    name: &str,
    value: &str,
    raw: &mut HashMap<Vec<u8>, Vec<u8>>,
) -> Result<(HeaderName, HeaderValue), NetError> {
    let bytes = header_value_bytes(value)
        .ok_or_else(|| NetError::Profile(format!("value of {name}: character outside ByteString")))?;
    if bytes.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
        return Err(NetError::Profile(format!("value of {name}: NUL, CR or LF")));
    }
    if !bytes.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return header(name, value);
    }
    let n = HeaderName::from_bytes(name.as_bytes())
        .map_err(|e| NetError::Profile(format!("header {name}: {e}")))?;
    let mut stub = RAW_PREFIX.to_vec();
    stub.extend_from_slice(raw.len().to_string().as_bytes());
    let mut v = HeaderValue::from_bytes(&stub).map_err(|e| NetError::Profile(format!("value of {name}: {e}")))?;
    // Признак подстановки — флаг `sensitive`, а не текст: значение автора его
    // не получает, поэтому текст подстановки в значении автора — просто текст.
    v.set_sensitive(true);
    raw.insert(stub, bytes);
    Ok((n, v))
}

/// Заголовки клиентских подсказок со значениями из профиля, по номеру
/// подсказки (`client_hints::NAMES`); без значения в профиле — `None`.
#[derive(Clone)]
pub(crate) struct HintHeaders {
    values: Vec<Option<(HeaderName, HeaderValue)>>,
    /// Сырые `rtt`, `downlink` и соли профиля: значения заголовков зависят от хоста и пути
    /// (`client_hints::Noise`): соль браузера (навигация) и соль Blink (подресурс).
    rtt_raw_ms: u32,
    downlink_raw_kbps: u32,
    browser_salt: u8,
    blink_salt: u8,
}

impl HintHeaders {
    fn new(profile: &Profile) -> Result<HintHeaders, NetError> {
        let values = Values::new(profile);
        let values = client_hints::NAMES
            .iter()
            .map(|n| values.get(n).map(|v| header(n, v)).transpose())
            .collect::<Result<_, _>>()?;
        let conn = &profile.connection;
        Ok(HintHeaders {
            values,
            rtt_raw_ms: conn.rtt_raw_ms,
            downlink_raw_kbps: conn.downlink_raw_kbps,
            browser_salt: derive::header_salt(profile),
            blink_salt: derive::blink_salt(profile),
        })
    }

    /// Подсказки под командой `setUserAgentOverride`: `Sec-CH-UA*` — её метаданных, без них подсказок UA нет; прочие —
    /// профиля. `None` — своего UA команда не задала.
    fn with_agent(&self, agent: &AgentOverride) -> Result<Option<HintHeaders>, NetError> {
        if agent.user_agent().is_none() {
            return Ok(None);
        }
        let mut out = self.clone();
        for (n, slot) in client_hints::NAMES.iter().zip(&mut out.values) {
            if derive::UaData::default().header(n).is_some() {
                *slot = agent.metadata.as_ref().and_then(|m| m.header(n)).map(|v| header(n, &v)).transpose()?;
            }
        }
        Ok(Some(out))
    }

    /// Подсказка для запроса к `host`: `rtt` и `downlink` — с шумом Chrome пути `noise`.
    fn get(&self, name: &str, host: &str, noise: Noise) -> Option<(HeaderName, HeaderValue)> {
        let salt = match noise {
            Noise::Browser => self.browser_salt,
            Noise::Renderer => self.blink_salt,
        };
        let (n, v) = client_hints::index(name).and_then(|i| self.values[i].as_ref())?;
        let noisy = match name {
            "rtt" => client_hints::noisy_rtt(host, self.rtt_raw_ms, salt, noise).to_string(),
            "downlink" => format!("{}", client_hints::noisy_downlink(host, self.downlink_raw_kbps, salt, noise)),
            _ => return Some((n.clone(), v.clone())),
        };
        Some((n.clone(), HeaderValue::from_str(&noisy).ok()?))
    }

    /// Подсказки, у которых есть значение.
    fn available(&self) -> HintSet {
        let names: Vec<&str> = client_hints::NAMES
            .iter()
            .zip(&self.values)
            .filter(|(_, h)| h.is_some())
            .map(|(n, _)| *n)
            .collect();
        HintSet::of(&names)
    }
}

/// Место блока клиентских подсказок навигации (`Navigation::client_hints`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HintPlace {
    /// Первый запрос навигации.
    Initial,
    /// Шаг после редиректа.
    Redirect,
    /// Первый запрос после перезапуска по `Critical-CH`.
    Restart,
}

/// Место в порядке заголовков навигации и откуда значение.
enum NavSlot {
    /// Из профиля.
    Device(HeaderName, HeaderValue),
    /// Постоянное таблицы версии; `sec-fetch-*` — только надёжному URL.
    Fixed(HeaderName, HeaderValue, bool),
    FetchSite,
    /// Значение таблицы (`document`); у кадра — его назначение.
    FetchDest(HeaderValue),
    /// `?1` таблицы — только при активации.
    FetchUser(HeaderValue),
    /// `sec-fetch-storage-access` межсайтового кадра.
    StorageAccess,
    Origin,
    /// Тип тела небезопасного метода (`FetchRequest::navigation_content_type`).
    ContentType,
    Referer,
    AcceptEncoding,
}

/// Тип тела шага навигации.
#[derive(Clone, Copy)]
pub(crate) struct BodyType<'a> {
    pub(crate) value: &'a str,
    /// Из записи истории (`FetchRequest::navigation_content_type_from_history`).
    pub(crate) from_history: bool,
}

/// `DNT` и `Sec-GPC` настроек профиля в порядке, в котором их ставит Chrome: имя, написание HTTP/1.1 (`kDoNotTrackHeader`,
/// `kGlobalPrivacyControlHeader`, loader_constants.cc:9-10), значение. Обе настройки выключены — пусто.
struct Privacy<'p>(Vec<(&'static str, &'static str, &'p str)>);

impl<'p> Privacy<'p> {
    fn of(profile: &'p Profile) -> Privacy<'p> {
        let n = &profile.navigator;
        let dnt = n.dnt().map(|v| ("dnt", "DNT", v));
        Privacy(dnt.into_iter().chain(n.gpc().then_some(("sec-gpc", "Sec-GPC", "1"))).collect())
    }

    fn names(&self) -> Vec<&'static str> {
        self.0.iter().map(|(n, _, _)| *n).collect()
    }

    fn case(&self) -> Vec<&'static str> {
        self.0.iter().map(|(_, c, _)| *c).collect()
    }

    fn values(&self) -> Vec<(&'static str, &'p str)> {
        self.0.iter().map(|(n, _, v)| (*n, *v)).collect()
    }

    /// Порядок `order` с этими заголовками на месте `at`.
    fn within(&self, order: &[&'static str], at: usize) -> Vec<&'static str> {
        let (head, tail) = order.split_at(at.min(order.len()));
        head.iter().copied().chain(self.names()).chain(tail.iter().copied()).collect()
    }
}

/// Ставит ли имя в `HTTPHeaderMap` сам Blink: `User-Agent`, подсказки `initial` и заголовки [`Privacy`] (в `blink_map`
/// они есть, только когда настройка включена).
pub(crate) fn set_by_blink(n: &str, blink_map: &[&str], initial: HintSet) -> bool {
    n == "user-agent" || initial.contains(n) || (matches!(n, "dnt" | "sec-gpc") && blink_map.contains(&n))
}

/// Кто начал навигацию: от этого зависит место `DNT` и `Sec-GPC` (navigation_request.cc:389-430).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavStart {
    /// Браузер (адресная строка, F5, история): они перед `upgrade-insecure-requests`.
    Browser,
    /// Страница (ссылка, скрипт, кадр): порядок обхода `HTTPHeaderMap` (`RenderFrameImpl::FinalizeRequestInternal`).
    Renderer,
    /// Форма с телом: в карте ещё `content-type`.
    Form,
    /// `location.reload()`: браузер снимает их и ставит заново, после заголовков рендерера.
    Reload,
}

impl NavStart {
    /// Начало навигации по запросу. Браузерную перезагрузку страницы, открытой по ссылке, от `location.reload()` у GET
    /// не отличить (инициатор есть у обеих): считается второй.
    pub(crate) fn of(req: &crate::FetchRequest) -> NavStart {
        let page = matches!(req.kind, crate::RequestKind::Nested(_)) || req.navigation_initiator.is_some();
        let bodyless = matches!(req.method.as_str(), "GET" | "HEAD");
        if !page || req.navigation_content_type_from_history {
            NavStart::Browser
        } else if bodyless && req.cache == crate::CacheMode::NoCache {
            NavStart::Reload
        } else if !bodyless && req.navigation_content_type.is_some() {
            NavStart::Form
        } else {
            NavStart::Renderer
        }
    }

    /// Ставит `privacy` в порядок навигации `names`.
    fn place(self, names: &mut Vec<String>, privacy: &[&str]) {
        const UIR: &str = "upgrade-insecure-requests";
        const TYPE: &str = "content-type";
        let uir = names.iter().position(|n| n == UIR).unwrap_or(0);
        let (at, block) = match self {
            NavStart::Browser => (uir, privacy.to_vec()),
            NavStart::Reload => {
                let last = names.iter().rposition(|n| n == UIR || n == TYPE);
                (last.map_or(0, |i| i + 1), privacy.to_vec())
            }
            NavStart::Renderer | NavStart::Form => {
                let form = (self == NavStart::Form).then_some(TYPE);
                let map: Vec<&str> = form.into_iter().chain([UIR]).chain(privacy.iter().copied()).collect();
                let at = names[..uir].iter().filter(|n| !map.contains(&n.as_str())).count();
                names.retain(|n| !map.contains(&n.as_str()));
                (at, header_map::iteration_order(&map).into_iter().map(|i| map[i]).collect())
            }
        };
        names.splice(at..at, block.into_iter().map(String::from));
    }
}

/// Заголовки навигации — верхнего уровня и кадра (Chromium `NavigationRequest`):
/// порядок — `net.header_order` профиля, постоянное — таблица навигации
/// версии; клиентские подсказки — блоком по набору шага, место блока — по
/// [`HintPlace`] (порядок подсказок `net.header_order` обязан быть порядком
/// таблицы). Не названные в порядке профиля: `referer` — после `sec-fetch-dest`
/// (сетевой стек, `URLRequestHttpJob::Start`: после заголовков навигации, до
/// `accept-encoding`), `content-type` тела — сразу за `upgrade-insecure-requests`
/// (заголовки Blink), `origin` — сразу за `user-agent` (браузерный процесс,
/// `AddAdditionalRequestHeaders`; эталон `form_post`), а `content-type` из записи
/// истории — за `origin` ([`BodyType::from_history`]). Вычисляемое
/// — [`FrameHop`] шага: `sec-fetch-site`, `sec-fetch-user` по активации; client
/// hints и `sec-fetch-*` — только потенциально надёжному URL, `accept-encoding`
/// без `br`/`zstd` — не https и не localhost. Срочность и `priority` — навигации
/// (Chromium: `net::HIGHEST` у всех навигаций).
pub(crate) struct NavHeaders {
    slots: Vec<NavSlot>,
    accept_encoding_secure: &'static str,
    accept_encoding_plain: &'static str,
    hints: HintHeaders,
    hint_order: &'static [&'static str],
    /// Порядок на проводе по [`NavStart`] и [`HintPlace`]; без [`Privacy`] он один — первый.
    wires: Vec<[Wire; 3]>,
    /// То же при типе тела из записи истории.
    resubmit_wires: [Wire; 3],
}

impl NavHeaders {
    pub(crate) fn new(
        profile: &Profile,
        nav: &Navigation,
        table: &'static Subresources,
        streams: Option<&StreamPriorities>,
    ) -> Result<NavHeaders, NetError> {
        let mut names: Vec<String> = profile.net.header_order.iter().map(|n| n.to_ascii_lowercase()).collect();
        if !names.iter().any(|n| n == "sec-fetch-storage-access")
            && let Some(i) = names.iter().position(|n| n == "sec-fetch-dest")
        {
            names.insert(i + 1, "sec-fetch-storage-access".into());
        }
        if !names.iter().any(|n| n == "referer") {
            let at = names
                .iter()
                .position(|n| n == "sec-fetch-storage-access")
                .or_else(|| names.iter().position(|n| n == "sec-fetch-dest"))
                .map(|i| i + 1)
                .or_else(|| names.iter().position(|n| n == "accept-encoding"))
                .unwrap_or(names.len());
            names.insert(at, "referer".into());
        }
        // Тело и Origin у навигации с телом: `content-type` ставит Blink
        // (`FormSubmission::Create`, до `ModifyRequestForCSP`) — он среди заголовков
        // рендерера, сразу за `upgrade-insecure-requests`; `origin` браузерный процесс
        // кладёт `SetHeader` после `user-agent` (`AddAdditionalRequestHeaders`).
        if !names.iter().any(|n| n == "content-type") {
            let at = names.iter().position(|n| n == "upgrade-insecure-requests").map_or(0, |i| i + 1);
            names.insert(at, "content-type".into());
        }
        if !names.iter().any(|n| n == "origin") {
            let at = ["user-agent", "content-type", "upgrade-insecure-requests"]
                .iter()
                .find_map(|m| names.iter().position(|n| n == m))
                .map_or(0, |i| i + 1);
            names.insert(at, "origin".into());
        }
        // Подсказки профиля — по порядку таблицы; блок их всех — на месте первой.
        let is_hint = |n: &str| client_hints::index(n).is_some();
        let mut last = None;
        for n in names.iter().filter(|n| is_hint(n)) {
            let i = nav.client_hints.iter().position(|h| h == n).ok_or_else(|| {
                NetError::Profile(format!("net.header_order: hint {n} is not in the navigation table"))
            })?;
            if last.is_some_and(|l| i <= l) {
                return Err(NetError::Profile(format!("net.header_order: hint {n} is out of place")));
            }
            last = Some(i);
        }
        let first = names
            .iter()
            .position(|n| is_hint(n))
            .ok_or_else(|| NetError::Profile("net.header_order: no client hints".into()))?;
        names.retain(|n| !is_hint(n));
        let mut http2_extra = Vec::new();
        for (n, v) in nav.http2_only {
            http2_extra.push(header(n, v)?);
        }
        let http2_extra = Arc::new(http2_extra);
        let stream = stream_priority(streams, nav.urgency)?;
        let privacy = Privacy::of(profile);
        let case = privacy.case();
        let wire = |names: &[String], at: usize, resubmit: bool| -> Result<Wire, NetError> {
            let mut list: Vec<&str> = names.iter().map(String::as_str).collect();
            list.splice(at..at, nav.client_hints.iter().copied());
            if resubmit {
                // Повторная отправка формы: в заголовках рендерера типа тела нет, его из
                // записи истории добавляет `SetHeaderIfMissing` после
                // `AddAdditionalRequestHeaders` (`navigation_request.cc:2117-2132`), где
                // последним встал `Origin`.
                list.retain(|n| *n != "content-type");
                let after = list.iter().position(|n| *n == "origin").map_or(list.len(), |i| i + 1);
                list.insert(after, "content-type");
            }
            Ok(Wire {
                order: Arc::new(WireOrder::new(list, nav, &case, &[])?),
                http2_extra: http2_extra.clone(),
                stream,
                priority: None,
                map: Arc::new(HashMap::new()),
                page: Arc::default(),
                raw: Arc::default(),
                names: Arc::default(),
                own_auth: false,
                observer: None,
            })
        };
        let layout = |start: NavStart, resubmit: bool| -> Result<[Wire; 3], NetError> {
            let mut list = names.clone();
            start.place(&mut list, &privacy.names());
            let after = |m: &str| {
                list.iter().position(|n| n == m).map(|i| i + 1).ok_or_else(|| {
                    NetError::Profile(format!("net.header_order: no {m} to place the hints at"))
                })
            };
            // Подсказки, стоявшие за `upgrade-insecure-requests`, заголовки приватности сдвигают.
            let moved = names.iter().position(|n| n == "upgrade-insecure-requests").is_some_and(|i| first > i);
            let first = if moved { first + privacy.0.len() } else { first };
            let places = [first, after(nav.client_hints_after_redirect)?, after(nav.client_hints_after_restart)?];
            Ok([wire(&list, places[0], resubmit)?, wire(&list, places[1], resubmit)?, wire(&list, places[2], resubmit)?])
        };
        let mut wires = vec![layout(NavStart::Browser, false)?];
        if !privacy.0.is_empty() {
            for start in [NavStart::Renderer, NavStart::Form, NavStart::Reload] {
                wires.push(layout(start, false)?);
            }
        }
        let resubmit_wires = layout(NavStart::Browser, true)?;
        let mut slots = Vec::with_capacity(names.len());
        for n in &names {
            if nav.http2_only.iter().any(|(h, _)| h == n) {
                continue;
            }
            let fixed = || -> Result<(HeaderName, HeaderValue), NetError> {
                let v = nav.fixed.iter().find(|(h, _)| h == n).map(|(_, v)| *v).ok_or_else(|| {
                    NetError::Profile(format!("net.header_order: no value for header {n}"))
                })?;
                header(n, v)
            };
            slots.push(match n.as_str() {
                "sec-fetch-site" => NavSlot::FetchSite,
                "sec-fetch-storage-access" => NavSlot::StorageAccess,
                "sec-fetch-dest" => NavSlot::FetchDest(fixed()?.1),
                "sec-fetch-user" => NavSlot::FetchUser(fixed()?.1),
                "origin" => NavSlot::Origin,
                "content-type" => NavSlot::ContentType,
                "referer" => NavSlot::Referer,
                "accept-encoding" => NavSlot::AcceptEncoding,
                n => match device_value(profile, n) {
                    Some(v) => {
                        let (hn, hv) = header(n, &v)?;
                        NavSlot::Device(hn, hv)
                    }
                    None => {
                        let (hn, hv) = fixed()?;
                        NavSlot::Fixed(hn, hv, n.starts_with("sec-fetch-"))
                    }
                },
            });
        }
        for (n, v) in privacy.values() {
            let (hn, hv) = header(n, v)?;
            slots.push(NavSlot::Fixed(hn, hv, false));
        }
        Ok(NavHeaders {
            slots,
            accept_encoding_secure: table.accept_encoding_secure,
            accept_encoding_plain: table.accept_encoding_plain,
            hints: HintHeaders::new(profile)?,
            hint_order: nav.client_hints,
            wires,
            resubmit_wires,
        })
    }

    /// Порядок первого запроса навигации (запасной у слоя клиента).
    pub(crate) fn wire(&self) -> Wire {
        self.wires[0][0].clone()
    }

    /// Подсказки, которые навигация может послать: есть значение в профиле или в команде `own`.
    pub(crate) fn hints_available(&self, own: Option<&HintHeaders>) -> HintSet {
        own.unwrap_or(&self.hints).available().intersect(HintSet::of(self.hint_order))
    }

    /// Подсказки запроса под командой `setUserAgentOverride`; `None` — профиля.
    pub(crate) fn agent_hints(&self, agent: Option<&AgentOverride>) -> Result<Option<HintHeaders>, NetError> {
        Ok(agent.map(|a| self.hints.with_agent(a)).transpose()?.flatten())
    }

    /// Заголовки шага `hop` (без `cookie`) и порядок на проводе; `dest` —
    /// назначение кадра (`None` — документ верхнего уровня); `content_type` —
    /// тип тела шага (`None` — без заголовка); `hints` — клиентские подсказки
    /// шага (их выбирает клиент), `own` — их значения под командой, `place` — место их блока, `start` — кто начал навигацию.
    pub(crate) fn build(
        &self,
        hop: &FrameHop,
        dest: Option<FrameDestination>,
        content_type: Option<BodyType<'_>>,
        (hints, own): (HintSet, Option<&HintHeaders>),
        (start, place): (NavStart, HintPlace),
    ) -> Result<(HeaderMap, Wire), NetError> {
        let mut h = HeaderMap::with_capacity(self.slots.len() + 1);
        let put = |h: &mut HeaderMap, name: &'static str, value: &str| -> Result<(), NetError> {
            let v = HeaderValue::from_str(value).map_err(|e| NetError::Http(format!("{name}: {e}")))?;
            h.append(HeaderName::from_static(name), v);
            Ok(())
        };
        for slot in &self.slots {
            match slot {
                NavSlot::Device(n, v) => {
                    h.append(n.clone(), v.clone());
                }
                NavSlot::Fixed(n, v, only_trustworthy) => {
                    if !*only_trustworthy || hop.trustworthy {
                        h.append(n.clone(), v.clone());
                    }
                }
                NavSlot::FetchSite if hop.trustworthy => put(&mut h, "sec-fetch-site", hop.fetch_site)?,
                NavSlot::FetchDest(v) if hop.trustworthy => match dest {
                    Some(FrameDestination::Iframe) => put(&mut h, "sec-fetch-dest", "iframe")?,
                    Some(FrameDestination::Frame) => put(&mut h, "sec-fetch-dest", "frame")?,
                    // `GetDestinationFromFrameTreeNode` (navigation_request.cc:751-766),
                    // имена — request_destination.cc:26,33,45.
                    Some(FrameDestination::Object) => put(&mut h, "sec-fetch-dest", "object")?,
                    Some(FrameDestination::Embed) => put(&mut h, "sec-fetch-dest", "embed")?,
                    Some(FrameDestination::FencedFrame) => put(&mut h, "sec-fetch-dest", "fencedframe")?,
                    None => {
                        h.append(HeaderName::from_static("sec-fetch-dest"), v.clone());
                    }
                },
                NavSlot::FetchUser(v) if hop.trustworthy && hop.user => {
                    h.append(HeaderName::from_static("sec-fetch-user"), v.clone());
                }
                NavSlot::StorageAccess => {
                    if let Some(v) = hop.storage_access {
                        put(&mut h, "sec-fetch-storage-access", v)?;
                    }
                }
                NavSlot::FetchSite | NavSlot::FetchDest(_) | NavSlot::FetchUser(_) => {}
                NavSlot::Origin => {
                    if let Some(o) = &hop.origin {
                        put(&mut h, "origin", o)?;
                    }
                }
                NavSlot::ContentType => {
                    if let Some(t) = content_type {
                        put(&mut h, "content-type", t.value)?;
                    }
                }
                NavSlot::Referer => {
                    if let Some(r) = &hop.referrer {
                        put(&mut h, "referer", r)?;
                    }
                }
                NavSlot::AcceptEncoding => put(
                    &mut h,
                    "accept-encoding",
                    if hop.secure_encoding {
                        self.accept_encoding_secure
                    } else {
                        self.accept_encoding_plain
                    },
                )?,
            }
        }
        for name in self.hint_order {
            if hints.contains(name)
                && let Some((n, v)) = own.unwrap_or(&self.hints).get(name, &hop.host, Noise::Browser)
            {
                h.append(n, v);
            }
        }
        let wires = if content_type.is_some_and(|t| t.from_history) {
            &self.resubmit_wires
        } else {
            self.wires.get(start as usize).unwrap_or(&self.wires[0])
        };
        let wire = match place {
            HintPlace::Initial => &wires[0],
            HintPlace::Redirect => &wires[1],
            HintPlace::Restart => &wires[2],
        };
        Ok((h, wire.clone()))
    }
}

/// Место в порядке заголовков подресурса и откуда значение.
enum Slot {
    /// Из профиля.
    Device(HeaderName, HeaderValue),
    Accept,
    Origin,
    FetchSite,
    FetchMode,
    FetchDest,
    StorageAccess,
    Referer,
    AcceptEncoding,
    /// Только HTTP/2 (`priority`): добавляет обратный вызов на проводе.
    Http2,
    /// Предварительный запрос: `access-control-request-method`.
    RequestMethod,
    /// Предварительный запрос: `access-control-request-headers`.
    RequestHeaders,
}

/// Места заголовков по порядку `names`: значения устройства — из профиля;
/// клиентские подсказки мест не занимают (их ставит набор запроса); `fixed` —
/// постоянные значения версии.
fn make_slots(
    profile: &Profile,
    nav: &Navigation,
    names: &[&str],
    fixed: &[(&str, &str)],
) -> Result<Vec<Slot>, NetError> {
    let mut slots = Vec::with_capacity(names.len());
    for name in names.iter().filter(|n| client_hints::index(n).is_none()) {
        if let Some((n, v)) = fixed.iter().find(|(n, _)| n == name) {
            let (hn, hv) = header(n, v)?;
            slots.push(Slot::Device(hn, hv));
            continue;
        }
        slots.push(match *name {
            "accept" => Slot::Accept,
            "origin" => Slot::Origin,
            "sec-fetch-site" => Slot::FetchSite,
            "sec-fetch-mode" => Slot::FetchMode,
            "sec-fetch-dest" => Slot::FetchDest,
            "sec-fetch-storage-access" => Slot::StorageAccess,
            "referer" => Slot::Referer,
            "accept-encoding" => Slot::AcceptEncoding,
            "access-control-request-method" => Slot::RequestMethod,
            "access-control-request-headers" => Slot::RequestHeaders,
            n if nav.http2_only.iter().any(|(h, _)| *h == n) => Slot::Http2,
            n => {
                let v = device_value(profile, n).ok_or_else(|| {
                    NetError::Profile(format!("subresource headers: no value for {n}"))
                })?;
                let (hn, hv) = header(n, &v)?;
                Slot::Device(hn, hv)
            }
        });
    }
    Ok(slots)
}

/// Что меняется между обычным и предварительным запросом при сборке заголовков.
struct Fill<'a> {
    accept: &'a str,
    urgency: u8,
    incremental: bool,
    /// Предварительный запрос: метод и заголовки, о которых он спрашивает;
    /// `sec-fetch-mode` у него — всегда (`CreatePreflightRequest`).
    preflight: Option<&'a subresource::Preflight>,
}

/// Назначения подресурса, которые таблица версии обязана описать.
const DESTINATIONS: [Destination; 26] = [
    Destination::Script,
    Destination::Style,
    Destination::Image,
    Destination::Font,
    Destination::Empty,
    Destination::Worker,
    Destination::SharedWorker,
    Destination::Track,
    Destination::Audio,
    Destination::Video,
    Destination::Prefetch,
    Destination::Manifest,
    Destination::Favicon,
    Destination::Json,
    Destination::Text,
    Destination::WebBundle,
    Destination::Xslt,
    Destination::AudioWorklet,
    Destination::PaintWorklet,
    Destination::ServiceWorker,
    Destination::ServiceWorkerImportScripts,
    Destination::ServiceWorkerModuleImport,
    Destination::ServiceWorkerUpdateImport,
    Destination::Report,
    Destination::Object,
    Destination::Embed,
];

/// Заголовки подресурса (ADR 030): порядок и постоянное — таблица версии,
/// устройство — профиль, прочее — правила Fetch для шага запроса.
pub(crate) struct SubresourceHeaders {
    table: &'static Subresources,
    streams: Option<&'static StreamPriorities>,
    /// Имена `HTTPHeaderMap` Blink, которые ставит браузер, в порядке вставки: `blink_map` таблицы и [`Privacy`].
    blink_map: Vec<&'static str>,
    slots: Vec<Slot>,
    order: Arc<WireOrder>,
    preflight_slots: Vec<Slot>,
    preflight_order: Arc<WireOrder>,
    /// Главный скрипт воркера: запрос браузера, без карты Blink.
    worker_slots: Vec<Slot>,
    worker_order: Arc<WireOrder>,
    /// Главный скрипт service worker: запрос браузера, без карты Blink.
    sw_slots: Vec<Slot>,
    /// Импорт при проверке обновления: те же места без `service-worker`.
    sw_import_slots: Vec<Slot>,
    sw_order: Arc<WireOrder>,
    www_probe: (HeaderMap, Wire),
    hints: HintHeaders,
}

/// Заголовки пробы соседнего имени `www`: от запроса не зависят.
fn www_probe(
    profile: &Profile,
    nav: &Navigation,
    table: &Subresources,
    streams: Option<&StreamPriorities>,
) -> Result<(HeaderMap, Wire), NetError> {
    let p = &table.www_probe;
    let wire = browser_wire(p, nav, streams)?;
    let fixed: Vec<(&str, &str)> =
        p.fixed.iter().copied().chain([("accept-encoding", table.accept_encoding_secure)]).collect();
    let mut headers = HeaderMap::with_capacity(p.order.len());
    for slot in make_slots(profile, nav, p.order, &fixed)? {
        match slot {
            Slot::Device(n, v) => {
                headers.append(n, v);
            }
            Slot::Http2 => {}
            _ => return Err(NetError::Profile("www probe headers: a value depends on the request".into())),
        }
    }
    Ok((headers, wire))
}

/// Порядок на проводе и приоритет запроса браузера `p`.
fn browser_wire(p: &BrowserRequest, nav: &Navigation, streams: Option<&StreamPriorities>) -> Result<Wire, NetError> {
    let priority = subresource::priority(p.urgency, p.incremental).map(|v| header("priority", &v)).transpose()?;
    Ok(Wire {
        order: Arc::new(WireOrder::new(p.order.iter().copied(), nav, &[], &[])?),
        http2_extra: Arc::new(priority.into_iter().collect()),
        stream: stream_priority(streams, p.urgency)?,
        priority: None,
        map: Arc::default(),
        page: Arc::default(),
        raw: Arc::default(),
        names: Arc::default(),
        own_auth: false,
        observer: None,
    })
}

/// Заголовки загрузки по ссылке (`FetchRequest::download`).
pub(crate) struct DownloadHeaders {
    slots: Vec<Slot>,
    accept_encoding_secure: &'static str,
    accept_encoding_plain: &'static str,
    wire: Wire,
}

impl DownloadHeaders {
    pub(crate) fn new(
        profile: &Profile,
        nav: &Navigation,
        table: &Subresources,
        streams: Option<&StreamPriorities>,
    ) -> Result<DownloadHeaders, NetError> {
        let p = &table.download;
        Ok(DownloadHeaders {
            slots: make_slots(profile, nav, p.order, p.fixed)?,
            accept_encoding_secure: table.accept_encoding_secure,
            accept_encoding_plain: table.accept_encoding_plain,
            wire: browser_wire(p, nav, streams)?,
        })
    }

    /// Заголовки шага `hop` (без `cookie`) и порядок на проводе. `sec-fetch-*` — только надёжному URL.
    pub(crate) fn build(&self, hop: &FrameHop) -> Result<(HeaderMap, Wire), NetError> {
        let mut h = HeaderMap::with_capacity(self.slots.len() + 1);
        for slot in &self.slots {
            let (name, value) = match slot {
                Slot::Device(n, v) => {
                    h.append(n.clone(), v.clone());
                    continue;
                }
                Slot::FetchSite if hop.trustworthy => ("sec-fetch-site", hop.fetch_site),
                Slot::FetchMode if hop.trustworthy => ("sec-fetch-mode", "navigate"),
                Slot::FetchDest if hop.trustworthy => ("sec-fetch-dest", "empty"),
                Slot::Referer => match &hop.referrer {
                    Some(r) => ("referer", r.as_str()),
                    None => continue,
                },
                Slot::AcceptEncoding if hop.secure_encoding => ("accept-encoding", self.accept_encoding_secure),
                Slot::AcceptEncoding => ("accept-encoding", self.accept_encoding_plain),
                Slot::FetchSite | Slot::FetchMode | Slot::FetchDest | Slot::Http2 => continue,
                _ => return Err(NetError::Profile("download headers: unexpected header in the table".into())),
            };
            let (n, v) = header(name, value)?;
            h.append(n, v);
        }
        Ok((h, self.wire.clone()))
    }
}

impl SubresourceHeaders {
    pub(crate) fn new(
        profile: &Profile,
        nav: &Navigation,
        table: &'static Subresources,
        streams: Option<&'static StreamPriorities>,
    ) -> Result<SubresourceHeaders, NetError> {
        for d in DESTINATIONS {
            if !table.kinds.iter().any(|k| k.destination == d) {
                return Err(NetError::Profile(format!("no subresource headers {d:?}")));
            }
        }
        for u in table.kinds.iter().map(|k| k.urgency).chain([table.synchronous_urgency, table.async_or_defer_urgency, table.beacon_urgency, table.worker_script.urgency]) {
            stream_priority(streams, u)?;
        }
        // `DNT` и `Sec-GPC` ставит `FrameFetchContext::PrepareRequest` сразу после `User-Agent` (frame_fetch_context.cc:424-447;
        // у воркера — worker_fetch_context.cc:210-219): место — из обхода карты.
        let privacy = Privacy::of(profile);
        let values = privacy.values();
        let blink_map: Vec<&'static str> = table.blink_map.iter().copied().chain(privacy.names()).collect();
        // За `user-agent`: место карты в порядке задаёт первое её имя.
        let agent = table.order.iter().position(|n| *n == "user-agent").map_or(0, |i| i + 1);
        let names = privacy.within(table.order, agent);
        let slots = make_slots(profile, nav, &names, &values)?;
        // В таблице Blink — `user-agent` и все подсказки; заголовки таблицы
        // Blink в `order` (место её обхода) — только из неё.
        for n in table.blink_map {
            if *n != "user-agent" && client_hints::index(n).is_none() {
                return Err(NetError::Profile(format!("Blink table header {n}: not a hint")));
            }
        }
        for n in client_hints::NAMES.iter().chain(&["user-agent"]) {
            if !table.blink_map.contains(n) {
                return Err(NetError::Profile(format!("header {n} is not in the Blink table")));
            }
        }
        for n in table.order {
            if client_hints::index(n).is_some() && !table.blink_map.contains(n) {
                return Err(NetError::Profile(format!("hint {n} is not in the Blink table")));
            }
        }
        let case: Vec<&'static str> = table.http1_case.iter().copied().chain(privacy.case()).collect();
        let order = Arc::new(WireOrder::new(
            names,
            nav,
            &case,
            &blink_map,
        )?);
        let pf = &table.preflight;
        let sw = &table.service_worker;
        // Запрос браузера: подсказок в нём нет.
        if let Some(n) = sw.order.iter().find(|n| client_hints::index(n).is_some()) {
            return Err(NetError::Profile(format!("hint {n} in a service worker script request")));
        }
        if let Some(n) = table.worker_script.order.iter().find(|n| **n != "save-data" && client_hints::index(n).is_some()) {
            return Err(NetError::Profile(format!("hint {n} in a worker script request")));
        }
        let worker_case: Vec<&'static str> = case.iter().copied().chain(["Save-Data"]).collect();
        let sw_case: Vec<&'static str> = case.iter().chain(sw.http1_case).copied().collect();
        // Запросы браузера (`UpdateAdditionalHeadersForBrowserInitiatedRequest`): у скрипта воркера — сразу за `Accept`
        // (worker_script_fetcher.cc:109-129), у service worker — первыми (service_worker_loader_helpers.cc:296-307).
        let worker_names = privacy.within(table.worker_script.order, 1);
        let sw_names = privacy.within(sw.order, 0);
        let sw_fixed: Vec<(&str, &str)> = sw.fixed.iter().copied().chain(values.iter().copied()).collect();
        Ok(SubresourceHeaders {
            table,
            streams,
            blink_map,
            slots,
            order,
            preflight_slots: make_slots(profile, nav, pf.order, &[])?,
            preflight_order: Arc::new(WireOrder::new(pf.order.iter().copied(), nav, pf.http1_case, &[])?),
            worker_slots: make_slots(profile, nav, &worker_names, &values)?,
            // Заголовки сессии отладчика стоят за `Accept` — на его месте.
            worker_order: Arc::new(WireOrder::new(worker_names, nav, &worker_case, &["accept"])?),
            sw_slots: make_slots(profile, nav, &sw_names, &sw_fixed)?,
            sw_import_slots: make_slots(
                profile,
                nav,
                &sw_names.iter().copied().filter(|n| !sw.fixed.iter().any(|(f, _)| f == n)).collect::<Vec<_>>(),
                &values,
            )?,
            sw_order: Arc::new(WireOrder::new(sw_names, nav, &sw_case, &[])?),
            www_probe: www_probe(profile, nav, table, streams)?,
            hints: HintHeaders::new(profile)?,
        })
    }

    fn kind(&self, d: Destination) -> Result<&'static SubresourceKind, NetError> {
        self.table
            .kinds
            .iter()
            .find(|k| k.destination == d)
            .ok_or_else(|| NetError::Profile(format!("no subresource headers {d:?}")))
    }

    /// Срочность запроса `sub` и постоянное его назначения.
    fn urgency(&self, sub: &Subresource) -> Result<(&'static SubresourceKind, u8), NetError> {
        let kind = self.kind(sub.destination)?;
        let urgency = if sub.synchronous {
            self.table.synchronous_urgency
        } else if sub.destination == Destination::Script && sub.async_or_defer {
            self.table.async_or_defer_urgency
        } else if subresource::worker_main_script(sub) {
            self.table.worker_script.urgency
        } else if sub.destination == Destination::Empty && sub.source == RequestSource::Beacon {
            self.table.beacon_urgency
        } else {
            kind.urgency
        };
        Ok((kind, urgency))
    }

    /// Заголовки и порядок пробы соседнего имени `www`.
    pub(crate) fn www_probe(&self) -> (HeaderMap, Wire) {
        self.www_probe.clone()
    }

    /// Имена `HTTPHeaderMap` Blink, которые ставит браузер, в порядке вставки.
    pub(crate) fn blink_map(&self) -> &[&'static str] {
        &self.blink_map
    }

    /// Подсказки, которые подресурс может послать: есть значение в профиле или в команде `own`.
    pub(crate) fn hints_available(&self, own: Option<&HintHeaders>) -> HintSet {
        own.unwrap_or(&self.hints).available()
    }

    /// Заголовки шага `hop` запроса `sub` в порядке таблицы (без `cookie`) с
    /// заголовками сетевого стека `stack` и порядок на проводе с заголовками
    /// только HTTP/2. `hints` — клиентские подсказки шага, `initial` —
    /// исходного запроса (их Blink положил в `HTTPHeaderMap`; на редиректе
    /// сеть только снимает лишние, порядок остаётся).
    pub(crate) fn build(
        &self,
        sub: &Subresource,
        hop: &Hop,
        stack: &[(HeaderName, HeaderValue)],
        (hints, own): (HintSet, Option<&HintHeaders>),
        initial: HintSet,
    ) -> Result<(HeaderMap, Wire), NetError> {
        let (kind, urgency) = self.urgency(sub)?;
        let (urgency, priority) = crate::priority::adopt(self.streams, urgency);
        let worker = subresource::worker_main_script(sub);
        let fill = Fill {
            accept: if sub.destination == Destination::Prefetch && sub.mode == crate::RequestMode::Cors {
                self.table.prefetch_cors_accept
            } else {
                kind.accept
            },
            urgency,
            incremental: if worker { self.table.worker_script.incremental } else { sub.synchronous || kind.incremental },
            preflight: None,
        };
        match sub.destination {
            Destination::ServiceWorker => return self.service_worker(&self.sw_slots, sub, hop, stack, &fill),
            Destination::ServiceWorkerUpdateImport => {
                return self.service_worker(&self.sw_import_slots, sub, hop, stack, &fill);
            }
            _ => {}
        }
        // Запрос из service worker: `WorkerFetchContext::AddAdditionalRequestHeaders`
        // (worker_fetch_context.cc:232-249) клиентских подсказок не ставит.
        let (hints, initial) = if matches!(
            sub.destination,
            Destination::ServiceWorkerImportScripts | Destination::ServiceWorkerModuleImport
        ) {
            (HintSet::of(&[]), HintSet::of(&[]))
        } else {
            (hints, initial)
        };
        // Главный скрипт воркера: из подсказок браузер ставит только `Save-Data`.
        let hints = if worker { hints.intersect(HintSet::of(&["save-data"])) } else { hints };
        let (slots, order) = if worker { (&self.worker_slots, &self.worker_order) } else { (&self.slots, &self.order) };
        let (mut headers, mut http2) = self.fill(slots, sub, hop, &fill)?;
        // Заголовки автора (ADR 033) — в `HTTPHeaderMap` Blink вместе с его
        // заголовками; `accept`, `accept-language`, `priority` автора заменяют
        // умолчание (сеть ставит его только при отсутствии) и идут на месте в карте,
        // `priority` — и в HTTP/1.1.
        // Заголовки сетевого стека по флагам кэша (`Pragma`, `Cache-Control`)
        // стоят на своём месте — после длины тела, перед заголовками Blink;
        // значение автора того же имени заменяет их на этом месте (`MergeFrom`).
        for (n, v) in stack {
            headers.insert(n.clone(), v.clone());
        }
        let mut raw = HashMap::new();
        for (n, v) in &hop.author {
            let (n, v) = author_header(n, v, &mut raw)?;
            if stack.iter().any(|(s, _)| *s == n) {
                headers.insert(n, v);
            } else if AUTHOR_REPLACES.contains(&n.as_str()) {
                http2.retain(|(h, _)| *h != n);
                // `SetAcceptHeader` (`network_utils.cc:58-66`): у этих назначений `SetHeader`
                // перезаписывает значение автора, место в карте остаётся.
                if !(n == "accept" && accept_forced(sub.destination)) {
                    headers.insert(n, v);
                }
            } else if !order.owns(&n) {
                headers.append(n, v);
            }
        }
        // Подсказку Blink ставит поверх значения автора (`SetHttpHeaderField`).
        for name in client_hints::NAMES {
            if hints.contains(name)
                && let Some((n, v)) = own.unwrap_or(&self.hints).get(name, &hop.host, Noise::Renderer)
            {
                headers.insert(n, v);
            }
        }
        let map = if worker { HashMap::new() } else { self.map_order(sub, hop, &headers, stack, initial)? };
        Ok((
            headers,
            Wire {
                order: order.clone(),
                http2_extra: Arc::new(http2),
                stream: stream_priority(self.streams, urgency)?,
                priority,
                map: Arc::new(map),
                page: Arc::new(page_names(sub, hop, stack)),
                raw: Arc::new(raw),
                names: Arc::default(),
                own_auth: false,
                observer: None,
            },
        ))
    }

    /// Главный скрипт service worker (`CreateRequestForServiceWorkerScript`): запрос
    /// строит браузер — порядок `service_worker` таблицы, без карты Blink, клиентских
    /// подсказок и заголовков автора; `stack` — по флагам кэша
    /// ([`crate::service_worker_script_cache`]).
    fn service_worker(
        &self,
        slots: &[Slot],
        sub: &Subresource,
        hop: &Hop,
        stack: &[(HeaderName, HeaderValue)],
        fill: &Fill<'_>,
    ) -> Result<(HeaderMap, Wire), NetError> {
        if !sub.headers.is_empty() {
            return Err(NetError::Http("service worker script: a browser request has no author headers".into()));
        }
        let (mut headers, http2) = self.fill(slots, sub, hop, fill)?;
        for (n, v) in stack {
            headers.insert(n.clone(), v.clone());
        }
        Ok((
            headers,
            Wire {
                order: self.sw_order.clone(),
                http2_extra: Arc::new(http2),
                stream: stream_priority(self.streams, fill.urgency)?,
                priority: None,
                map: Arc::new(HashMap::new()),
                page: Arc::default(),
                raw: Arc::default(),
                names: Arc::default(),
                own_auth: false,
                observer: None,
            },
        ))
    }

    /// Места в обходе `HTTPHeaderMap` Blink: заголовки автора исходного
    /// запроса (снятые на редиректе выпадают из порядка, как из
    /// `net::HttpRequestHeaders`, остальные не переставляются), затем
    /// `user-agent` и подсказки `initial` из `blink_map` — хэш-таблица только
    /// из добавленных имён, — присутствующие в `headers`.
    fn map_order(
        &self,
        sub: &Subresource,
        hop: &Hop,
        headers: &HeaderMap,
        stack: &[(HeaderName, HeaderValue)],
        initial: HintSet,
    ) -> Result<HashMap<HeaderName, usize>, NetError> {
        let mut names = Vec::new();
        // Порядок вставки — по источнику запроса (`fetch()`/XHR).
        let pairs = subresource::request_headers(sub);
        // `Range` валидного диапазона у GET (`range_after_cache`) в карту Blink не входит:
        // сетевой стек кэша возвращает его в конец заголовков (`partial_data.cc:76-92`).
        let tail = hop.range_tail;
        let inserted: Vec<&str> =
            pairs.iter().map(|(n, _)| n.as_str()).filter(|n| !(tail && *n == "range")).collect();
        // `Origin` первым в карте Blink — только там, где загрузчик вызывает
        // `FetchParameters::SetCrossOriginAccessControl` → `SetHTTPOrigin`
        // (`fetch_parameters.cc:86`): скрипт, модуль, стиль, картинка, шрифт, дорожка,
        // предзагрузка. `fetch()`/XHR, манифест, WebBundle и `<video|audio crossorigin>`
        // только `SetMode(kCors)`: `Origin` добавляет сеть (`CorsURLLoader::
        // MaybeSetOriginHeader`, `cors_url_loader.cc:1242`) на место из списка.
        // Долг: `preload as=fetch crossorigin` Blink тоже ставит сам, но от `fetch()`
        // его не отличить без флага от вызывающего (публичный интерфейс не меняем).
        if subresource::blink_sets_origin(sub) {
            names.push((HeaderName::from_static("origin"), true));
        }
        for n in header_map::author_insertion(&inserted, sub.source) {
            let (n, _) = header(n, "")?;
            if AUTHOR_REPLACES.contains(&n.as_str()) || !self.order.owns(&n) {
                names.push((n, false));
            }
        }
        for n in self.blink_map.iter().filter(|n| set_by_blink(n, &self.blink_map, initial)) {
            let n = header(n, "")?.0;
            if !names.iter().any(|(m, _)| *m == n) {
                names.push((n, true));
            }
        }
        let list: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
        let author: HashSet<&str> = hop.author.iter().map(|(n, _)| n.as_str()).collect();
        let present = |(n, blink): &(HeaderName, bool)| {
            if *blink {
                headers.contains_key(n)
            } else {
                author.contains(n.as_str())
            }
        };
        Ok(header_map::iteration_order(&list)
            .into_iter()
            .map(|i| &names[i])
            .filter(|e| present(e))
            .filter(|(n, _)| !stack.iter().any(|(s, _)| s == n))
            .enumerate()
            .map(|(i, (n, _))| (n.clone(), i))
            .collect())
    }

    /// Предварительный запрос CORS шага `hop` (Chromium
    /// `CreatePreflightRequest`): без учётных данных и заголовков автора,
    /// срочность и приоритет потока — как у самого запроса; заголовки сетевого
    /// стека `stack` — по флагам кэша, перешедшим от запроса.
    pub(crate) fn preflight(
        &self,
        sub: &Subresource,
        hop: &Hop,
        need: &subresource::Preflight,
        stack: &[(HeaderName, HeaderValue)],
    ) -> Result<(HeaderMap, Wire), NetError> {
        let (_, urgency) = self.urgency(sub)?;
        let pf = &self.table.preflight;
        let fill = Fill {
            accept: pf.accept,
            urgency,
            incremental: pf.incremental,
            preflight: Some(need),
        };
        let (mut headers, http2) = self.fill(&self.preflight_slots, sub, hop, &fill)?;
        for (n, v) in stack {
            headers.insert(n.clone(), v.clone());
        }
        Ok((
            headers,
            Wire {
                order: self.preflight_order.clone(),
                http2_extra: Arc::new(http2),
                stream: stream_priority(self.streams, urgency)?,
                priority: None,
                map: Arc::new(HashMap::new()),
                page: Arc::default(),
                raw: Arc::default(),
                names: Arc::default(),
                own_auth: false,
                observer: None,
            },
        ))
    }

    /// Заголовки по местам `slots` и заголовки только HTTP/2.
    fn fill(
        &self,
        slots: &[Slot],
        sub: &Subresource,
        hop: &Hop,
        f: &Fill<'_>,
    ) -> Result<(HeaderMap, Vec<(HeaderName, HeaderValue)>), NetError> {
        let mode = match sub.mode {
            crate::RequestMode::NoCors => "no-cors",
            crate::RequestMode::Cors => "cors",
            crate::RequestMode::SameOrigin => "same-origin",
        };
        let dest = match sub.destination {
            Destination::Script => "script",
            Destination::Style => "style",
            Destination::Image | Destination::Favicon => "image",
            Destination::Font => "font",
            Destination::Empty | Destination::Prefetch => "empty",
            Destination::Worker => "worker",
            Destination::SharedWorker => "sharedworker",
            Destination::Track => "track",
            Destination::Audio => "audio",
            Destination::Video => "video",
            Destination::Manifest => "manifest",
            Destination::Json => "json",
            Destination::Text => "text",
            Destination::WebBundle => "webbundle",
            Destination::Xslt => "xslt",
            // `request_destination.cc:24,26,33-37`.
            Destination::AudioWorklet => "audioworklet",
            Destination::PaintWorklet => "paintworklet",
            Destination::ServiceWorker | Destination::ServiceWorkerModuleImport => "serviceworker",
            Destination::ServiceWorkerImportScripts => "script",
            // `CreateRequestForServiceWorkerScript` (service_worker_loader_helpers.cc:350-388):
            // импорт классического — `kScript` (`no-cors`), модульного — `kServiceWorker` (`cors`).
            Destination::ServiceWorkerUpdateImport if sub.mode == crate::RequestMode::NoCors => "script",
            Destination::ServiceWorkerUpdateImport => "serviceworker",
            Destination::Report => "report",
            Destination::Object => "object",
            Destination::Embed => "embed",
        };
        let mut headers = HeaderMap::with_capacity(slots.len() + 1);
        let h = &mut headers;
        let put = |h: &mut HeaderMap, name: &'static str, value: &str| -> Result<(), NetError> {
            let v = HeaderValue::from_str(value)
                .map_err(|e| NetError::Http(format!("{name}: {e}")))?;
            h.append(HeaderName::from_static(name), v);
            Ok(())
        };
        let mut http2 = Vec::new();
        for slot in slots {
            match slot {
                Slot::Device(n, v) => {
                    h.append(n.clone(), v.clone());
                }
                Slot::Accept => put(h, "accept", f.accept)?,
                Slot::Origin => {
                    if let Some(o) = &hop.origin {
                        put(h, "origin", o)?;
                    }
                }
                Slot::FetchSite if hop.trustworthy => put(h, "sec-fetch-site", hop.fetch_site)?,
                Slot::FetchMode if f.preflight.is_some() => put(h, "sec-fetch-mode", "cors")?,
                Slot::FetchMode if hop.trustworthy => put(h, "sec-fetch-mode", mode)?,
                Slot::FetchDest if hop.trustworthy => put(h, "sec-fetch-dest", dest)?,
                // У предварительного запроса учётных данных нет (`omit`).
                Slot::StorageAccess if f.preflight.is_none() => {
                    if let Some(v) = hop.storage_access {
                        put(h, "sec-fetch-storage-access", v)?;
                    }
                }
                Slot::FetchSite | Slot::FetchMode | Slot::FetchDest | Slot::StorageAccess => {}
                Slot::Referer => {
                    if let Some(r) = &hop.referrer {
                        put(h, "referer", r)?;
                    }
                }
                Slot::AcceptEncoding => put(
                    h,
                    "accept-encoding",
                    // Fetch «HTTP-network-or-cache fetch»: `Range` автора — без сжатия.
                    if hop.author.iter().any(|(n, _)| n == "range") {
                        "identity"
                    } else if hop.secure_encoding {
                        self.table.accept_encoding_secure
                    } else {
                        self.table.accept_encoding_plain
                    },
                )?,
                Slot::Http2 => {
                    if let Some(p) = subresource::priority(f.urgency, f.incremental) {
                        http2.push(header("priority", &p)?);
                    }
                }
                Slot::RequestMethod => {
                    if let Some(p) = f.preflight {
                        put(h, "access-control-request-method", &p.method)?;
                    }
                }
                Slot::RequestHeaders => {
                    if let Some(p) = f.preflight.filter(|p| !p.headers.is_empty()) {
                        put(h, "access-control-request-headers", &p.headers.join(","))?;
                    }
                }
            }
        }
        Ok((headers, http2))
    }
}

/// Назначения, у которых `Accept` сети не уступает автору (`SetHeader`, не `SetHeaderIfMissing`:
/// `network_utils.cc:58-66`).
fn accept_forced(d: Destination) -> bool {
    matches!(d, Destination::Style | Destination::Json | Destination::Text | Destination::WebBundle | Destination::Xslt)
}

/// Имена таблицы, чьё значение по умолчанию автор заменяет своим (ADR 033):
/// Chromium ставит их при отсутствии (`SetHeaderIfMissing` в
/// `request_conversion.cc` для `accept` назначения `empty`, `Accept-Language`
/// сетевого стека, `priority` HTTP/2 — `CreateSpdyHeadersFromHttpRequest`,
/// spdy_http_utils.cc:224-236, только без своего у запроса), значение автора — в
/// `HTTPHeaderMap` Blink. `priority` автора срочности потока не меняет (съёмка Chrome 157:
/// вес HEADERS прежний, кадров PRIORITY нет).
const AUTHOR_REPLACES: &[&str] = &["accept", "accept-language", "priority"];

/// Место в порядке заголовков вне списка.
const SLOT: &str = "x-untra-slot";

/// `Proxy-Connection` запроса через HTTP-прокси без туннеля.
pub(crate) const PROXY_CONNECTION: &str = "proxy-connection";

/// Порядок и написание заголовков на проводе для HTTP/1.1 и HTTP/2.
#[derive(Clone)]
pub(crate) struct WireOrder {
    rank: HashMap<HeaderName, usize>,
    /// Ранг заголовков вне списка.
    slot: usize,
    /// Ранг заголовков `HTTPHeaderMap` Blink (`blink` и автора): место первого
    /// из `blink` в списке (иначе — `slot`); между собой — порядок [`Wire::map`].
    map: usize,
    case: HashMap<HeaderName, &'static str>,
    http1_extra: Vec<(HeaderName, HeaderValue)>,
}

impl WireOrder {
    /// Порядок `names` (после ведущих HTTP/1.1 навигации и `content-length`),
    /// место заголовков вне списка — перед первым заголовком только HTTP/2,
    /// заголовков `HTTPHeaderMap` Blink — место первого из `blink`; написание
    /// HTTP/1.1 — навигации и `extra_case`.
    pub(crate) fn new<'n>(
        names: impl IntoIterator<Item = &'n str>,
        nav: &Navigation,
        extra_case: &[&'static str],
        blink: &[&str],
    ) -> Result<WireOrder, NetError> {
        let bad = |e: String| NetError::Profile(format!("header order: {e}"));
        let name = |s: &str| HeaderName::from_bytes(s.as_bytes()).map_err(|e| bad(e.to_string()));
        let value = |s: &str| HeaderValue::from_str(s).map_err(|e| bad(e.to_string()));
        let mut order: Vec<HeaderName> = Vec::new();
        let mut http1_extra = Vec::new();
        for (n, v) in nav.http1_leading {
            order.push(name(n)?);
            if let Some(v) = v {
                http1_extra.push((name(n)?, value(v)?));
            }
            // `http://` через HTTP-прокси: `Proxy-Connection` на месте
            // `Connection` (`BuildRequestHeaders`, http_network_transaction.cc:1455-1460).
            if n.eq_ignore_ascii_case(CONNECTION.as_str()) {
                order.push(HeaderName::from_static(PROXY_CONNECTION));
            }
        }
        let names: Vec<String> = names.into_iter().map(str::to_ascii_lowercase).collect();
        // Chrome: длина тела — первой после `Host`/`Connection` HTTP/1.1, первой
        // в HTTP/2 (сетевой стек ставит её раньше заголовков Blink).
        if !names.iter().any(|n| n == "content-length") {
            order.push(HeaderName::from_static("content-length"));
        }
        // Сетевой стек ставит `Pragma` и `Cache-Control` флагов кэша сразу за
        // длиной тела.
        // Затем авторизация прокси (`http://` через HTTP-прокси,
        // http_network_transaction.cc:1489-1491).
        for n in [PRAGMA, CACHE_CONTROL, PROXY_AUTHORIZATION] {
            if !names.iter().any(|m| m == n.as_str()) {
                order.push(n);
            }
        }
        let mut slot = None;
        let mut map = None;
        for lower in &names {
            if slot.is_none() && nav.http2_only.iter().any(|(h, _)| h == lower) {
                slot = Some(order.len());
                // Заголовки вне списка занимают это место.
                order.push(HeaderName::from_static(SLOT));
            }
            if map.is_none() && blink.contains(&lower.as_str()) {
                map = Some(order.len());
            }
            order.push(name(lower)?);
        }
        let slot = match slot {
            Some(s) => s,
            None => {
                order.push(HeaderName::from_static(SLOT));
                order.len() - 1
            }
        };
        let map = map.unwrap_or(slot);
        let rank = order
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let r = if blink.contains(&n.as_str()) { map } else { i };
                (n, r)
            })
            .collect();
        let mut case = HashMap::new();
        // Написание имён сетевого стека (`HttpRequestHeaders::kProxyConnection`,
        // `kProxyAuthorization`, `kRange` — `PartialData::RestoreHeaders`).
        for c in nav.http1_case.iter().chain(extra_case).chain(&["Proxy-Connection", "Proxy-Authorization", "Range"]) {
            case.insert(name(&c.to_ascii_lowercase())?, *c);
        }
        Ok(WireOrder {
            rank,
            slot,
            map,
            case,
            http1_extra,
        })
    }

    fn sorted(
        &self,
        headers: &mut HeaderMap,
        extra: &[(HeaderName, HeaderValue)],
        map: &HashMap<HeaderName, usize>,
        names: &[(HeaderName, String)],
        own_auth: bool,
    ) -> Vec<(HeaderName, HeaderValue)> {
        let proxied = headers.contains_key(PROXY_CONNECTION);
        for (n, v) in extra {
            if !headers.contains_key(n) && !(proxied && n == CONNECTION) {
                headers.insert(n.clone(), v.clone());
            }
        }
        let mut list = Vec::with_capacity(headers.len());
        let mut prev: Option<HeaderName> = None;
        for (n, v) in headers.drain() {
            if let Some(n) = n {
                prev = Some(n);
            }
            if let Some(n) = &prev {
                list.push((n.clone(), v));
            }
        }
        // Заголовки сессии отладчика стоят перед `Accept` (после `User-Agent`), если он в таблице; иначе — на месте
        // заголовков вне таблицы.
        let before = self.rank.get(&ACCEPT).copied();
        // `Authorization` сетевого стека — сразу за `Proxy-Authorization`, до заголовков запроса
        // (`BuildRequestHeaders`, http_network_transaction.cc:1489-1496).
        let auth = self.place(&PROXY_AUTHORIZATION);
        list.sort_by_key(|(n, _)| match map.get(n) {
            _ if own_auth && *n == AUTHORIZATION => (auth, 2, 0),
            Some(&i) => (self.map, 1, i),
            None => match names.iter().position(|(m, _)| m == n) {
                Some(p) => match before {
                    Some(r) => (r, 0, 1 + p),
                    None => (self.slot, 1, 1 + p),
                },
                // `Range` возвращает кэш, когда `Cookie` уже в списке (`PartialData::RestoreHeaders`).
                None => (self.rank.get(n).copied().unwrap_or(self.slot), if *n == RANGE { 2 } else { 1 }, 0),
            },
        });
        list
    }

    /// Место имени в порядке; вне списка — общее место таких заголовков.
    pub(crate) fn place(&self, n: &HeaderName) -> usize {
        self.rank.get(n).copied().unwrap_or(self.slot)
    }

    /// Тот же порядок, но в блоке клиентских подсказок сначала `first` по порядку, затем прочие.
    pub(crate) fn hints_first(&self, first: &[(HeaderName, HeaderValue)]) -> WireOrder {
        let mut hints: Vec<(HeaderName, usize)> =
            self.rank.iter().filter(|(n, _)| client_hints::NAMES.contains(&n.as_str())).map(|(n, r)| (n.clone(), *r)).collect();
        hints.sort_by_key(|(_, r)| *r);
        let places: Vec<usize> = hints.iter().map(|(_, r)| *r).collect();
        hints.sort_by_key(|(n, _)| first.iter().position(|(f, _)| f == n).unwrap_or(first.len()));
        let mut order = self.clone();
        order.rank.extend(hints.into_iter().map(|(n, _)| n).zip(places));
        order
    }

    /// Имя из порядка таблицы (не место-заполнитель): его ставит браузер.
    fn owns(&self, n: &HeaderName) -> bool {
        self.rank.contains_key(n) && n != SLOT && n != CACHE_CONTROL && n != PRAGMA
    }
}

/// Приоритет потока HTTP/2 для запроса срочности `urgency` (ADR 030); без
/// таблицы — `None` (у потока приоритет соединения).
pub(crate) fn stream_priority(
    streams: Option<&StreamPriorities>,
    urgency: u8,
) -> Result<Option<StreamPriority>, NetError> {
    let Some(t) = streams else { return Ok(None) };
    let w = t
        .weights
        .get(usize::from(urgency))
        .and_then(|w| u8::try_from(w.checked_sub(1)?).ok())
        .ok_or_else(|| NetError::Profile(format!("no stream weight for urgency {urgency}")))?;
    Ok(Some(StreamPriority::new(urgency, w, t.exclusive)))
}

/// Имена заголовков страницы в её написании: в HTTP/1.1 Blink отдаёт сети ключи `HTTPHeaderMap` как есть
/// (`request_conversion.cc:308-312`), у одноимённых остаётся первое. Без тех, что на этом шаге ставит сетевой стек:
/// по флагам кэша (`stack`) и `Range` после кэша — у них его написание (`HttpRequestHeaders::SetHeader` имя не меняет).
fn page_names(sub: &Subresource, hop: &Hop, stack: &[(HeaderName, HeaderValue)]) -> HashMap<HeaderName, String> {
    let mut out = HashMap::new();
    for (n, _) in &sub.headers {
        let Ok(name) = HeaderName::from_bytes(n.as_bytes()) else { continue };
        let network = (hop.range_tail && name == RANGE) || stack.iter().any(|(s, _)| *s == name);
        if !network && hop.author.iter().any(|(m, _)| name == m.as_str()) {
            out.entry(name).or_insert_with(|| n.clone());
        }
    }
    out
}

/// Порядок одного запроса, его заголовки только HTTP/2 (`priority`) и
/// приоритет потока HTTP/2. Подресурс кладёт его в расширения запроса; без
/// него — навигация.
#[derive(Clone)]
pub(crate) struct Wire {
    pub(crate) order: Arc<WireOrder>,
    pub(crate) http2_extra: Arc<Vec<(HeaderName, HeaderValue)>>,
    pub(crate) stream: Option<StreamPriority>,
    /// Смена приоритета потока после отправки (`crate::priority`).
    pub(crate) priority: Option<PriorityHandle>,
    /// Заголовки `HTTPHeaderMap` Blink и их места в обходе его хэш-таблицы.
    pub(crate) map: Arc<HashMap<HeaderName, usize>>,
    /// Имена заголовков страницы в её написании — для HTTP/1.1 ([`page_names`]).
    pub(crate) page: Arc<HashMap<HeaderName, String>>,
    /// Значения автора с управляющими байтами: подстановка в `HeaderMap` →
    /// байты для провода HTTP/1.1 (см. `author_header`).
    pub(crate) raw: Arc<HashMap<Vec<u8>, Vec<u8>>>,
    /// Заголовки сессии отладчика вне карты Blink, в порядке [`crate::agent`] и заданном написании: стоят перед `Accept` и в
    /// HTTP/1.1, и в HTTP/2 (там — строчные). Пусто — запрос прежний.
    pub(crate) names: Arc<Vec<(HeaderName, String)>>,
    /// `Authorization` поставил движок (логин адреса, 401, кэш области), а не страница и не клиент.
    pub(crate) own_auth: bool,
    /// Кому отдать заголовки, как они ушли.
    pub(crate) observer: crate::observe::Observed,
}

/// Имя (строчное) и значение заголовка сессии, которые сеть Chrome отвергает (`ERR_INVALID_ARGUMENT`):
/// `services/network/public/cpp/header_util.cc`, `kUnsafeHeaders`, префикс `Proxy-`, `Connection` и `Accept-Encoding` с
/// `dcb`/`dcz`/`*` (съёмка Chrome 157, документ, `fetch` и WebSocket).
pub(crate) fn extra_unsafe(lower: &str, value: &str) -> bool {
    matches!(
        lower,
        "content-length" | "host" | "trailer" | "te" | "upgrade" | "cookie2" | "keep-alive" | "transfer-encoding" | "set-cookie" | "available-dictionary" | "connection"
    ) || lower.starts_with("proxy-")
        || (lower == "accept-encoding" && value.split(',').any(|t| matches!(t.trim().split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str(), "dcb" | "dcz" | "*")))
}

/// Заголовок сессии отладчика: значение — байты UTF-8 (Blink отдаёт сети `Utf8()`), недопустимая пара — `None`
/// (запрос не должен ломаться из-за заголовка сессии).
pub(crate) fn extra_header(name: &str, value: &str) -> Option<(HeaderName, HeaderValue)> {
    let n = HeaderName::from_bytes(name.as_bytes()).ok()?;
    let v = HeaderValue::from_bytes(value.as_bytes()).ok()?;
    Some((n, v))
}

/// Заголовки сессии для [`Wire::names`]: в данном порядке и написании.
pub(crate) fn extra_names(extra: &[(String, String)]) -> Arc<Vec<(HeaderName, String)>> {
    let mut v: Vec<(HeaderName, String)> = extra
        .iter()
        .filter_map(|(n, _)| HeaderName::from_bytes(n.as_bytes()).ok().map(|h| (h, n.clone())))
        .collect();
    v.dedup_by(|a, b| a.0 == b.0);
    Arc::new(v)
}

impl Wire {
    /// Сырые байты, если `v` — подстановка `author_header` (с флагом
    /// `sensitive`, который значения автора не получают).
    pub(crate) fn raw_of(&self, v: &HeaderValue) -> Option<&[u8]> {
        v.is_sensitive().then(|| self.raw.get(v.as_bytes())).flatten().map(Vec::as_slice)
    }

    /// Отдаёт наблюдателю отправленные поля. У `Proxy-Authorization` остаются имя, место, регистр и схема; учётные
    /// данные закрыты здесь, до всех выходов. `Authorization` движка — с признаком: его закрывает сбор, CDP отдаёт. На провод уходит настоящее значение.
    fn report(&self, mut fields: Vec<(String, String)>) {
        let Some(o) = &self.observer else { return };
        crate::observe::hide_credentials(&mut fields, &PROXY_AUTHORIZATION);
        o.sent(fields, self.own_auth);
    }
}

/// Обратный вызов `wreq`: HTTP/2 — `call`, HTTP/1.1 — `call_visit`.
struct Callback {
    wire: Wire,
    /// Псевдозаголовки запроса, если он уйдёт по HTTP/2; без наблюдателя — пусто.
    pseudo: Vec<(String, String)>,
}

impl OnPreserveHeaderCallback for Callback {
    fn call(&self, headers: &mut HeaderMap) {
        // HTTP/2: байты вне `HeaderValue` в HPACK не передать без `unsafe`;
        // подстановка в сеть не уходит никогда — значение такого заголовка
        // не отправляется.
        if !self.wire.raw.is_empty() {
            let stubs: Vec<HeaderName> = headers
                .iter()
                .filter(|(_, v)| self.wire.raw_of(v).is_some())
                .map(|(n, _)| n.clone())
                .collect();
            for n in stubs {
                let keep: Vec<HeaderValue> =
                    headers.get_all(&n).iter().filter(|v| self.wire.raw_of(v).is_none()).cloned().collect();
                headers.remove(&n);
                for v in keep {
                    headers.append(n.clone(), v);
                }
            }
        }
        for (n, v) in self.wire.order.sorted(headers, &self.wire.http2_extra, &self.wire.map, &self.wire.names, self.wire.own_auth) {
            headers.append(n, v);
        }
        if self.wire.observer.is_some() {
            let fields = headers.iter().map(|(n, v)| (n.as_str().into(), latin1(v.as_bytes())));
            self.wire.report(self.pseudo.iter().cloned().chain(fields).collect());
        }
    }

    fn call_visit(
        &self,
        headers: &mut HeaderMap,
        dst: &mut dyn FnMut(&dyn AsRef<[u8]>, &[u8]),
    ) {
        let order = &self.wire.order;
        let mut seen = self.wire.observer.as_ref().map(|_| Vec::new());
        let mut dst = |n: &dyn AsRef<[u8]>, v: &[u8]| {
            if let Some(s) = &mut seen {
                s.push((latin1(n.as_ref()), latin1(v)));
            }
            dst(n, v);
        };
        for (n, v) in order.sorted(headers, &order.http1_extra, &self.wire.map, &self.wire.names, self.wire.own_auth) {
            let value = self.wire.raw_of(&v).unwrap_or(v.as_bytes());
            let written = match self.wire.names.iter().find(|(m, _)| *m == n) {
                Some((_, c)) => Some(c.as_str()),
                // `HttpRequestHeaders::kAuthorization`; написание страницы — её.
                None if self.wire.own_auth && n == AUTHORIZATION => Some("Authorization"),
                None => self.wire.page.get(&n).map(String::as_str).or(order.case.get(&n).copied()),
            };
            match written {
                Some(c) => dst(&c, value),
                None => dst(&n, value),
            }
        }
        if let Some(s) = seen {
            self.wire.report(s);
        }
    }
}

/// Слой клиента `wreq`, вешающий порядок заголовков на каждый запрос: из
/// расширения запроса ([`Wire`] подресурса), иначе — навигации.
/// Второе поле — порядок псевдозаголовков HTTP/2, для наблюдателя.
#[derive(Clone)]
pub(crate) struct OrderLayer(pub(crate) Wire, pub(crate) &'static [Pseudo]);

impl<S> tower::Layer<S> for OrderLayer {
    type Service = OrderService<S>;

    fn layer(&self, inner: S) -> OrderService<S> {
        OrderService {
            inner,
            wire: self.0.clone(),
            pseudo: self.1,
        }
    }
}

#[derive(Clone)]
pub(crate) struct OrderService<S> {
    inner: S,
    wire: Wire,
    pseudo: &'static [Pseudo],
}

/// Псевдозаголовки, как их запишет HTTP/2 (`http2::frame::Pseudo::request`).
fn pseudo_fields(order: &[Pseudo], method: &http::Method, uri: &http::Uri) -> Vec<(String, String)> {
    let field = |p: &Pseudo| {
        let (name, value) = match p {
            Pseudo::Method => (":method", method.as_str()),
            Pseudo::Authority => (":authority", uri.authority()?.as_str()),
            Pseudo::Scheme => (":scheme", uri.scheme_str()?),
            Pseudo::Path => (":path", uri.path_and_query().map_or("/", |p| p.as_str())),
        };
        Some((name.to_string(), value.to_string()))
    };
    order.iter().filter_map(field).collect()
}

impl<S, B> tower::Service<http::Request<B>> for OrderService<S>
where
    S: tower::Service<http::Request<B>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut std::task::Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: http::Request<B>) -> S::Future {
        let wire = req
            .extensions_mut()
            .remove::<Wire>()
            .unwrap_or_else(|| self.wire.clone());
        if let Some(p) = wire.stream {
            req.extensions_mut().insert(p);
        }
        if let Some(h) = wire.priority.clone() {
            req.extensions_mut().insert(h);
        }
        let pseudo = match wire.observer {
            Some(_) => pseudo_fields(self.pseudo, req.method(), req.uri()),
            None => Vec::new(),
        };
        wreq_proto::ext::on_preserve_header(&mut req, Callback { wire, pseudo });
        self.inner.call(req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome;

    /// Chromium `spdy::Spdy3PriorityToHttp2Weight`: 255,9/7 на ступень от
    /// самой низкой срочности 7, усечение, плюс 1.
    fn spdy3_weight(urgency: u8) -> u16 {
        let steps = 255.9_f32 / 7.0;
        (steps * f32::from(7 - urgency)) as u16 + 1
    }

    #[test]
    fn stream_weights_follow_spdy3_mapping() {
        let t = chrome::lookup("chrome157").unwrap();
        let s = t.http2.stream_priorities.as_ref().unwrap();
        for u in 0..8u8 {
            assert_eq!(s.weights[usize::from(u)], spdy3_weight(u), "срочность {u}");
            let p = stream_priority(Some(s), u).unwrap().unwrap();
            assert_eq!(u16::from(p.weight()) + 1, s.weights[usize::from(u)]);
            assert_eq!((p.urgency(), p.is_exclusive()), (u, s.exclusive));
        }
        assert!(stream_priority(Some(s), 8).is_err());
        assert_eq!(stream_priority(None, 0).unwrap(), None);
    }

    /// Порядок таблицы для заголовков Blink — обход его хэш-таблицы
    /// (`header_map`), а не данные сами по себе.
    #[test]
    fn blink_names_follow_header_map() {
        let t = &chrome::lookup("chrome157").unwrap().subresource;
        // По умолчанию Blink добавляет `user-agent` и подсказки по умолчанию
        // (`save-data` — только с `connection.save_data`).
        let default = HintSet::LOW_ENTROPY;
        let inserted: Vec<&str> =
            t.blink_map.iter().copied().filter(|n| *n == "user-agent" || (default.contains(n) && *n != "save-data")).collect();
        let got: Vec<&str> = header_map::iteration_order(&inserted).into_iter().map(|i| inserted[i]).collect();
        let table: Vec<&str> = t.order.iter().copied().filter(|n| t.blink_map.contains(n)).collect();
        assert_eq!(got, table);
    }

    /// Все подсказки со значением — обход таблицы Blink из 24 подсказок и
    /// `user-agent`. Ожидание снято локальным Chrome 157 linux (`Accept-CH` со
    /// всеми подсказками, картинка того же происхождения), в `reference/` его
    /// нет — сверить с эталоном (SPEC, «Не сделано»).
    #[test]
    fn all_hints_follow_header_map() {
        let t = &chrome::lookup("chrome157").unwrap().subresource;
        let inserted: Vec<&str> =
            t.blink_map.iter().copied().filter(|n| !matches!(*n, "width" | "sec-ch-width" | "save-data")).collect();
        let got: Vec<&str> = header_map::iteration_order(&inserted).into_iter().map(|i| inserted[i]).collect();
        assert_eq!(
            got,
            [
                "sec-ch-ua-full-version-list",
                "sec-ch-ua-platform",
                "viewport-width",
                "device-memory",
                "sec-ch-ua",
                "sec-ch-dpr",
                "sec-ch-ua-model",
                "sec-ch-ua-mobile",
                "sec-ch-ua-form-factors",
                "sec-ch-ua-bitness",
                "sec-ch-ua-wow64",
                "sec-ch-ua-arch",
                "sec-ch-prefers-reduced-transparency",
                "sec-ch-ua-full-version",
                "sec-ch-viewport-width",
                "downlink",
                "sec-ch-viewport-height",
                "ect",
                "sec-ch-device-memory",
                "sec-ch-prefers-reduced-motion",
                "dpr",
                "sec-ch-prefers-color-scheme",
                "user-agent",
                "rtt",
                "sec-ch-ua-platform-version",
            ]
        );
    }

    type Fields = Vec<(String, String)>;

    #[derive(Default)]
    struct Sent(std::sync::Mutex<Vec<Fields>>);

    impl crate::observe::Observer for Sent {
        fn hop(&self, _: &str, _: &str, _: bool) {}
        fn sent(&self, headers: Fields, _: bool) {
            self.0.lock().unwrap().push(headers);
        }
        fn received(&self, _: crate::observe::Received<'_>) {}
        fn preflight(&self, _: &str) -> Option<Arc<dyn crate::observe::Observer>> {
            None
        }
        fn end(&self, _: Option<&str>) {}
    }

    /// Наблюдатель видит на месте `Proxy-Authorization` только схему, провод HTTP/1.1 и HTTP/2 — настоящее значение.
    #[test]
    fn proxy_credentials_go_to_the_wire_only() {
        let nav = &chrome::lookup("chrome157").unwrap().navigation;
        for (value, shown) in [("Basic aW52ZW50ZWQ6eA==", "Basic ***"), ("aW52ZW50ZWQ6eA==", "***")] {
            let sent = Arc::new(Sent::default());
            let wire = Wire {
                order: Arc::new(WireOrder::new(["accept"], nav, &[], &[]).unwrap()),
                http2_extra: Arc::default(),
                stream: None,
                priority: None,
                map: Arc::default(),
                page: Arc::default(),
                raw: Arc::default(),
                names: Arc::default(),
                own_auth: false,
                observer: Some(sent.clone()),
            };
            let cb = Callback { wire, pseudo: Vec::new() };
            let mut one = HeaderMap::new();
            one.insert(PROXY_AUTHORIZATION, HeaderValue::from_static(value));
            one.insert(http::header::ACCEPT, HeaderValue::from_static("*/*"));
            let mut two = one.clone();
            let mut wires: Vec<Fields> = vec![Vec::new()];
            cb.call_visit(&mut one, &mut |n, v| wires[0].push((latin1(n.as_ref()), latin1(v))));
            cb.call(&mut two);
            wires.push(two.iter().map(|(n, v)| (n.as_str().into(), latin1(v.as_bytes()))).collect());
            for (wire, name) in wires.iter_mut().zip(["Proxy-Authorization", "proxy-authorization"]) {
                let field = wire.iter_mut().find(|(n, _)| n == name).unwrap();
                assert_eq!(std::mem::replace(&mut field.1, shown.into()), value);
            }
            assert_eq!(*sent.0.lock().unwrap(), wires);
        }
    }

    /// `Authorization` клиента — за `Proxy-Authorization`, до прочих заголовков, в HTTP/1.1 с написанием сетевого
    /// стека; у страницы — на месте её заголовков.
    #[test]
    fn own_authorization_goes_where_the_network_stack_puts_it() {
        let nav = &chrome::lookup("chrome157").unwrap().navigation;
        let wires = |own_auth: bool| {
            let wire = Wire {
                order: Arc::new(WireOrder::new(["accept"], nav, &[], &[]).unwrap()),
                http2_extra: Arc::default(),
                stream: None,
                priority: None,
                map: Arc::default(),
                page: Arc::default(),
                raw: Arc::default(),
                names: Arc::default(),
                own_auth,
                observer: None,
            };
            let cb = Callback { wire, pseudo: Vec::new() };
            let mut one = HeaderMap::new();
            for (n, v) in [(ACCEPT, "*/*"), (AUTHORIZATION, "Basic eDp5"), (PROXY_AUTHORIZATION, "Basic eDp6"), (CACHE_CONTROL, "max-age=0")] {
                one.insert(n, HeaderValue::from_static(v));
            }
            let mut two = one.clone();
            let mut h1: Vec<String> = Vec::new();
            cb.call_visit(&mut one, &mut |n, _| h1.push(latin1(n.as_ref())));
            cb.call(&mut two);
            h1.retain(|n| !cb.wire.order.http1_extra.iter().any(|(e, _)| e.as_str().eq_ignore_ascii_case(n)));
            (h1, two.keys().map(|n| n.as_str().to_string()).collect::<Vec<_>>())
        };
        let (h1, h2) = wires(true);
        assert_eq!(h1[1..3], ["Proxy-Authorization", "Authorization"], "{h1:?}");
        assert!(h1[0].eq_ignore_ascii_case("cache-control") && h1[3].eq_ignore_ascii_case("accept"), "{h1:?}");
        assert_eq!(h2, ["cache-control", "proxy-authorization", "authorization", "accept"]);
        let (h1, h2) = wires(false);
        assert_eq!(h1.iter().position(|n| n.eq_ignore_ascii_case("authorization")), Some(3), "{h1:?}");
        assert_eq!(h2, ["cache-control", "proxy-authorization", "accept", "authorization"]);
    }

    /// Срочность навигации — та же, что в её заголовке `priority`.
    #[test]
    fn navigation_urgency_matches_header() {
        let nav = &chrome::lookup("chrome157").unwrap().navigation;
        let (_, v) = nav.http2_only.iter().find(|(n, _)| *n == "priority").unwrap();
        assert!(v.starts_with(&format!("u={},", nav.urgency)) || *v == format!("u={}", nav.urgency));
    }
}
