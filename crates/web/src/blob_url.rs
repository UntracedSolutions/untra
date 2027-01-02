//! Хранилище `blob:` URL (File API «blob URL store») и «scheme fetch» для `blob:`: статус,
//! `Content-Type` из `Blob`, `Content-Length`, одиночный `Range` (206 и `Content-Range`).
//! Разбор `Range` — `HttpUtil::ParseFetchSingleRange` Chrome 157 с пробелами, вычисление
//! границ — `HttpByteRange::ComputeBounds`. Хранилище общее на процесс (воркеры видят URL окна).

use crate::blob::{Content, DownloadBody};
use crate::fetcher::{Failure, NetRequest, NetResponse, Tainting};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

struct Entry {
    content: Content,
    content_type: String,
    /// Происхождение зарегистрировавшего контекста: чужому `fetch` и `revoke` запись не видна.
    origin: String,
    /// Поток контекста-владельца: [`clear_blob_urls`] убирает только его записи.
    owner: ThreadId,
}

/// Реестр `blob:` URL агента-кластера (Blink `BlobURLStore` процесса отрисовки с ключом-происхождением).
/// Клон делит реестр: встраиватель отдаёт воркерам тот же, что у окна ([`set_blob_registry`]).
#[derive(Clone, Default)]
pub struct BlobUrlRegistry(Arc<Mutex<HashMap<String, Entry>>>);

thread_local! {
    static REGISTRY: RefCell<Option<BlobUrlRegistry>> = const { RefCell::new(None) };
}

/// Реестр этого потока на время его жизни; без вызова — свой, созданный при первом обращении.
pub fn set_blob_registry(registry: BlobUrlRegistry) {
    REGISTRY.with(|r| *r.borrow_mut() = Some(registry));
}

/// `PublicURLManager::ContextDestroyed`: убирает записи, созданные на этом потоке.
pub fn clear_blob_urls() {
    let owner = std::thread::current().id();
    registry().0.lock().unwrap().retain(|_, e| e.owner != owner);
}

fn registry() -> BlobUrlRegistry {
    REGISTRY.with(|r| r.borrow_mut().get_or_insert_with(Default::default).clone())
}

/// Ключ хранилища: URL без фрагмента.
fn key(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Регистрирует содержимое (файл с диска читает ответ на загрузку) и возвращает `blob:<origin>/<uuid>`; непрозрачное происхождение — `null`.
pub(crate) fn register(origin: &str, content: Content, content_type: String) -> String {
    let url = new_url(origin);
    let entry = Entry { content, content_type, origin: origin.into(), owner: std::thread::current().id() };
    registry().0.lock().unwrap().insert(url.clone(), entry);
    url
}

/// Новый `blob:<origin>/<uuid>` (Blink `BlobURL::CreatePublicURL`).
pub(crate) fn new_url(origin: &str) -> String {
    format!("blob:{origin}/{}", uuid_v4())
}

/// `PublicURLManager::Revoke`: не `blob:`, с фрагментом или чужого происхождения — ничего
/// (`false`).
pub(crate) fn revoke(origin: &str, url: &str) -> bool {
    let Some(rest) = url.strip_prefix("blob:") else { return false };
    if url.contains('#') || rest.rsplit_once('/').is_none_or(|(o, _)| o != origin) {
        return false;
    }
    let reg = registry();
    let mut map = reg.0.lock().unwrap();
    if map.get(url).is_some_and(|e| e.origin == origin) {
        map.remove(url);
    }
    true
}

/// UUID версии 4 (`base::Uuid::GenerateRandomV4`) из случайных байт ОС, как у Chrome.
fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    crate::os_random(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// `HttpUtil::ParseFetchSingleRange(value, allow_whitespace = true)`.
fn parse_range(v: &str) -> Option<(Option<u64>, Option<u64>)> {
    let b = v.strip_prefix("bytes")?.as_bytes();
    let mut p = 0;
    let ws = |p: &mut usize| {
        while *p < b.len() && (b[*p] == b' ' || b[*p] == b'\t') {
            *p += 1;
        }
    };
    let delim = |p: &mut usize, d: u8| {
        ws(p);
        if *p >= b.len() || b[*p] != d {
            return false;
        }
        *p += 1;
        ws(p);
        true
    };
    let num = |p: &mut usize| {
        let s = *p;
        while *p < b.len() && b[*p].is_ascii_digit() {
            *p += 1;
        }
        (*p > s).then(|| std::str::from_utf8(&b[s..*p]).unwrap().parse::<u64>().unwrap_or(i64::MAX as u64))
    };
    if !delim(&mut p, b'=') {
        return None;
    }
    let start = num(&mut p);
    if !delim(&mut p, b'-') {
        return None;
    }
    let end = num(&mut p);
    if p < b.len() || (start.is_none() && end.is_none()) {
        return None;
    }
    Some((start, end))
}

/// `net::ParseMimeTypeWithoutParameter`: `type/subtype` из знаков токена; иначе `Content-Type`
/// ответа пуст (тип `Blob` остаётся как есть, `blob.type == "invalid"`).
fn valid_mime(t: &str) -> bool {
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
    };
    let essence = t.split(';').next().unwrap_or("").trim();
    essence.split_once('/').is_some_and(|(a, b)| token(a) && token(b))
}

/// Запись хранилища, взятая в начале загрузки (Blink `PublicURLManager::Resolve`): отзыв URL и уход
/// контекста, зарегистрировавшего его, начатой загрузке не мешают. `None` — URL не найден.
#[derive(Clone)]
pub(crate) struct Captured(Option<(Content, String)>);

/// Запись `url`, видимая происхождению `origin`; тело не читается.
pub(crate) fn capture(origin: &str, url: &str) -> Captured {
    let reg = registry();
    let map = reg.0.lock().unwrap();
    Captured(map.get(key(url)).filter(|e| e.origin == origin).map(|e| (e.content.clone(), e.content_type.clone())))
}

/// Есть ли у `url` запись, видимая происхождению `origin`: отозванный URL Blink убирает и из кэша
/// памяти (`URLFileAPI::revokeObjectURL` → `MemoryCache::RemoveURLFromCache`).
pub fn blob_url_exists(origin: &str, url: &url::Url) -> bool {
    capture(origin, url.as_str()).0.is_some()
}

/// Ответ на запрос `blob:` без `fetch()` (подресурсы и навигации страницы); любой отказ — сетевая
/// ошибка.
pub fn load_blob(origin: &str, url: &url::Url, method: &str) -> Result<NetResponse, Failure> {
    response(url, capture(origin, url.as_str()).respond(method, None))
}

impl Captured {
    /// Ответ на запрос `blob:`; любой отказ — сетевая ошибка.
    pub(crate) fn fetch(self, request: &NetRequest) -> Result<NetResponse, Failure> {
        let range = request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("range")).map(|(_, v)| v.as_str());
        response(&request.url, self.respond(&request.method, range))
    }
}

fn response(url: &url::Url, reply: Result<Reply, &'static str>) -> Result<NetResponse, Failure> {
    let (status, status_text, headers, body) = reply.map_err(|m| Failure::Network(m.into()))?;
    Ok(NetResponse {
        status,
        status_text: status_text.into(),
        headers,
        body,
        decoded: false,
        url: url.clone(),
        redirected: false,
        tainting: Tainting::Basic,
    })
}

/// Тело загрузки по адресу `url` для документа происхождения `origin` (Blink
/// `PublicURLManager::ResolveAsBlobURLToken`): запись берётся сейчас, поздний отзыв адреса тела не отнимает.
/// `None` — адреса в хранилище нет или он чужой.
pub fn download_body(origin: &str, url: &str) -> Option<DownloadBody> {
    let reg = registry();
    let map = reg.0.lock().unwrap();
    let e = map.get(key(url)).filter(|e| e.origin == origin)?;
    let content_type = if valid_mime(&e.content_type) { e.content_type.clone() } else { String::new() };
    Some(DownloadBody::new(e.content.clone(), content_type))
}

/// Файл не прочитался.
const UNREAD: &str = "blob: file cannot be read";

type Reply = (u16, &'static str, Vec<(String, String)>, Vec<u8>);

impl Captured {
    fn respond(self, method: &str, range: Option<&str>) -> Result<Reply, &'static str> {
        if method != "GET" {
            return Err("blob: only GET is allowed");
        }
        let (content, content_type) = self.0.ok_or("blob: URL not found")?;
        let content_type = if valid_mime(&content_type) { content_type } else { String::new() };
        let mut headers = vec![("Content-Type".to_string(), content_type)];
        let (status, status_text, body) = match range {
            None => (200, "OK", content.read(None).map_err(|_| UNREAD)?),
            Some(v) => {
                let (start, end) = parse_range(v).ok_or("invalid Range")?;
                let size = content.len().ok_or(UNREAD)?;
                // HttpByteRange::ComputeBounds.
                let (first, last) = match (start, end) {
                    _ if size == 0 => return Err("Range not satisfiable"),
                    (None, Some(n)) if n > 0 => (size - n.min(size), size - 1),
                    (Some(f), l) if f < size && l.is_none_or(|l| l >= f) => (f, l.map_or(size - 1, |l| l.min(size - 1))),
                    _ => return Err("Range not satisfiable"),
                };
                headers.push(("Content-Range".into(), format!("bytes {first}-{last}/{size}")));
                (206, "Partial Content", content.read(Some((first, last - first + 1))).map_err(|_| UNREAD)?)
            }
        };
        headers.insert(1, ("Content-Length".into(), body.len().to_string()));
        Ok((status, status_text, headers, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn respond(origin: &str, url: &str, method: &str, range: Option<&str>) -> Result<Reply, &'static str> {
        capture(origin, url).respond(method, range)
    }

    fn reg(origin: &str, data: &[u8]) -> String {
        register(origin, Content::memory(data.to_vec()), "text/plain".into())
    }

    #[test]
    fn empty_blob_with_range_is_error_not_panic() {
        let u = reg("https://a.test", b"");
        for r in ["bytes=-5", "bytes=0-", "bytes=-1"] {
            assert!(respond("https://a.test", &u, "GET", Some(r)).is_err(), "{r}");
        }
        assert_eq!(respond("https://a.test", &u, "GET", None).unwrap().0, 200);
    }

    #[test]
    fn foreign_origin_cannot_fetch_or_revoke() {
        let u = reg("https://a.test", b"abc");
        assert!(respond("https://b.test", &u, "GET", None).is_err());
        revoke("https://b.test", &u);
        assert!(respond("https://a.test", &u, "GET", None).is_ok());
        revoke("https://a.test", &format!("{u}#frag"));
        assert!(respond("https://a.test", &u, "GET", None).is_ok());
        assert!(respond("https://a.test", &format!("{u}#x"), "GET", None).is_ok());
        revoke("https://a.test", &u);
        assert!(respond("https://a.test", &u, "GET", None).is_err());
    }

    #[test]
    fn download_body_outlives_revoke() {
        fn send<T: Send>(v: T) -> T {
            v
        }
        let u = reg("https://a.test", b"abcde");
        assert!(download_body("https://b.test", &u).is_none());
        let mut b = send(download_body("https://a.test", &format!("{u}#x")).unwrap());
        revoke("https://a.test", &u);
        assert!(download_body("https://a.test", &u).is_none());
        assert_eq!(b.size().unwrap(), 5);
        assert_eq!(b.content_type(), "text/plain");
        let mut out = Vec::new();
        assert!(!b.fill(&mut out, 2).unwrap());
        assert_eq!(out, b"ab");
        while !b.fill(&mut out, 2).unwrap() {}
        assert_eq!(out, b"abcde");
        let u = register("https://a.test", Content::memory(vec![]), "invalid".into());
        assert_eq!(download_body("https://a.test", &u).unwrap().content_type(), "");
    }

    #[test]
    fn registry_is_shared_by_clone_and_cleared_with_context() {
        let shared = registry();
        let u = reg("null", b"abc");
        let other = std::thread::spawn({
            let shared = shared.clone();
            let u = u.clone();
            move || {
                set_blob_registry(shared);
                let seen = respond("null", &u, "GET", None).is_ok();
                let v = reg("null", b"w");
                clear_blob_urls();
                (seen, respond("null", &v, "GET", None).is_err())
            }
        })
        .join()
        .unwrap();
        assert_eq!(other, (true, true));
        assert!(respond("null", &u, "GET", None).is_ok());
        clear_blob_urls();
        assert!(respond("null", &u, "GET", None).is_err());
    }

    #[test]
    fn uuid_is_v4() {
        let u = uuid_v4();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!("89ab".contains(&u[19..20]));
        assert_ne!(u, uuid_v4());
    }

    #[test]
    fn captured_entry_survives_revoke() {
        let u = reg("https://a.test", b"abc");
        let taken = capture("https://a.test", &u);
        assert!(blob_url_exists("https://a.test", &url::Url::parse(&u).unwrap()));
        revoke("https://a.test", &u);
        assert!(!blob_url_exists("https://a.test", &url::Url::parse(&u).unwrap()));
        assert_eq!(taken.respond("GET", None).unwrap().3, b"abc");
        assert!(load_blob("https://a.test", &url::Url::parse(&u).unwrap(), "GET").is_err());
    }
}
