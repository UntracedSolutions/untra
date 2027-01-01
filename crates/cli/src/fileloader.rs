//! `file:` в `untra cdp`: чтение локального файла тем же путём, что у `untra <файл>` (`fetch::read_local`).
//!
//! Граница безопасности — кто просит: документ верхнего уровня отдаётся навигации клиента CDP (без инициатора) и
//! навигации документа `file:`, подресурсы — только документу `file:`. Признак такого документа — инициатор
//! [`FILE_INITIATOR`]: его ставит `untra_page` по URL документа, страница им управлять не может. Всё прочее —
//! отказ; кадры `file:` не отдаются никому (движок счёл бы два документа `file:` одним происхождением).

use untra_page::{
    Destination, LoadError, NetWatch, Reply, Request, RequestMode, ResourceLoader, Response, Tainting, WebSocketCommands,
    WebSocketEvents, WebSocketRequest,
};

use crate::netloader::TabLoader;

pub(crate) const FILE_INITIATOR: &str = "file://";

/// Загрузчик цели CDP: `file:` отвечает сам, остальное — сеть.
pub(crate) struct FileLoader(pub(crate) TabLoader);

impl ResourceLoader for FileLoader {
    fn start(&self, request: Request, reply: Reply) {
        if request.url.scheme() != "file" {
            return self.0.start(request, reply);
        }
        // Диск (сетевой том может не отвечать) читается не на потоке страницы.
        self.0.net.off_thread(reply, move || load(request).map_err(|e| LoadError(e.into())));
    }

    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        self.0.websocket(request, events)
    }

    fn net_watch(&self, watch: &NetWatch) {
        self.0.net_watch(watch);
    }
}

/// Кому отдаётся файл: тип ответа (`tainting`), `None` — отказ.
pub(crate) fn access(request: &Request) -> Option<Tainting> {
    let by_file = request.initiator.as_deref() == Some(FILE_INITIATOR);
    match (request.destination, request.mode) {
        (Destination::Document, RequestMode::Navigate) if by_file || request.initiator.is_none() => Some(Tainting::Basic),
        (Destination::Script | Destination::Style | Destination::Image | Destination::Audio | Destination::Video, RequestMode::NoCors)
            if by_file =>
        {
            Some(Tainting::Opaque)
        }
        _ => None,
    }
}

/// Закодированный байт пути, который путём не становится (`net::FileURLToFilePath` Chromium 157): `/` и NUL, на
/// Windows ещё `\`. Вне Windows `\` и управляющие символы — обычные знаки имени.
fn forbidden_escape(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    ["%2f", "%00"].iter().any(|c| path.contains(c)) || (cfg!(windows) && path.contains("%5c"))
}

/// Ответ на запрос `file:`; ошибки — имена Chrome (`FileURLLoader`).
fn load(request: Request) -> Result<Response, &'static str> {
    let tainting = access(&request).ok_or("net::ERR_ACCESS_DENIED")?;
    if forbidden_escape(request.url.path()) {
        return Err("net::ERR_FAILED");
    }
    // Чужой хост: вне Windows пути нет (`FileURLToFilePath`); на Windows это UNC (обращение в сеть) — долг.
    if request.url.host_str().is_some_and(|h| !h.is_empty() && h != "localhost") {
        return Err(if cfg!(windows) { "net::ERR_FILE_NOT_FOUND" } else { "net::ERR_FAILED" });
    }
    let path = request.url.to_file_path().map_err(|()| "net::ERR_FAILED")?;
    let io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "net::ERR_ACCESS_DENIED",
        _ => "net::ERR_FILE_NOT_FOUND",
    };
    // Только обычные файлы: каталог (листинга нет — долг), канал или устройство не читаются.
    let meta = std::fs::metadata(&path).map_err(io)?;
    if !meta.is_file() {
        return Err("net::ERR_FILE_NOT_FOUND");
    }
    if meta.len() > crate::MAX_BODY_BYTES {
        return Err("net::ERR_FILE_TOO_BIG");
    }
    let (content_type, body) = crate::fetch::read_local(&path, crate::MAX_BODY_BYTES).map_err(|_| "net::ERR_ACCESS_DENIED")?;
    Ok(Response {
        status: 200,
        status_text: "OK".to_string(),
        headers: vec![("content-type".to_string(), content_type.to_string())],
        body,
        url: request.url,
        redirects: Vec::new(),
        tainting,
        nav: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use untra_page::Url;

    #[test]
    fn escapes_that_are_not_a_path() {
        for p in ["/a%2Fb", "/a%2fb", "/a%00"] {
            assert!(forbidden_escape(p), "{p}");
        }
        for p in ["/a%5Cb", "/a%5cb"] {
            assert_eq!(forbidden_escape(p), cfg!(windows), "{p}");
        }
        for p in ["/a%01", "/a%1F", "/a%0a", "/a%20b", "/a%D0%BF", "/a%25", "/a%7F", "/a%2E", "/a"] {
            assert!(!forbidden_escape(p), "{p}");
        }
    }

    /// Кто получает файл: только навигация клиента и документ `file:`.
    #[test]
    fn who_may_read_a_file() {
        let url = Url::from_file_path(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
        let ask = |destination, mode, initiator: Option<&str>| {
            let mut r = Request::navigation(url.clone());
            (r.destination, r.mode, r.initiator) = (destination, mode, initiator.map(str::to_string));
            load(r).map(|r| r.tainting)
        };
        use Destination as D;
        use RequestMode as M;
        assert_eq!(ask(D::Document, M::Navigate, None), Ok(Tainting::Basic));
        assert_eq!(ask(D::Document, M::Navigate, Some(FILE_INITIATOR)), Ok(Tainting::Basic));
        for d in [D::Script, D::Style, D::Image, D::Audio, D::Video] {
            assert_eq!(ask(d, M::NoCors, Some(FILE_INITIATOR)), Ok(Tainting::Opaque), "{d:?}");
            assert!(ask(d, M::Cors, Some(FILE_INITIATOR)).is_err(), "{d:?}");
        }
        for d in [D::Iframe, D::Frame, D::Empty, D::Worker, D::Font, D::Track, D::Prefetch, D::Manifest, D::Favicon] {
            assert!(ask(d, M::NoCors, Some(FILE_INITIATOR)).is_err(), "{d:?}");
            assert!(ask(d, M::Navigate, Some(FILE_INITIATOR)).is_err(), "{d:?}");
        }
        // `http:`, `data:` (`null`), и сериализация происхождения, которой признак не подменить
        for initiator in ["http://a.test", "null", ""] {
            assert!(ask(D::Document, M::Navigate, Some(initiator)).is_err(), "{initiator}");
            assert!(ask(D::Script, M::NoCors, Some(initiator)).is_err(), "{initiator}");
        }
        assert!(ask(D::Script, M::NoCors, None).is_err());
    }
}
