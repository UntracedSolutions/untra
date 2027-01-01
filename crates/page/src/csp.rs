//! Единая точка проверки Content-Security-Policy запросов страницы (ADR 106; Blink
//! `BaseFetchContext::CheckCSPForRequest`, директива — `GetDirectiveTypeFromRequestContextType`):
//! назначение запроса → директива → политики документа-инициатора ([`untra_dom::CspList`]).
//! Запрещённый запрос в загрузчик не уходит; нарушение — в консоль страницы.

use crate::loader::{Destination, LoadResult, Response};
use untra_dom::{Check, CspList, Directive};
use url::Url;

/// Директива назначения; `None` — запрос CSP не проверяет (документ верхнего уровня).
fn directive(d: Destination) -> Option<Directive> {
    Some(match d {
        Destination::Document => return None,
        Destination::Iframe | Destination::Frame => Directive::FrameSrc,
        Destination::Script => Directive::ScriptSrcElem,
        Destination::Style => Directive::StyleSrcElem,
        Destination::Image => Directive::ImgSrc,
        // `fetch()`, XHR, `sendBeacon` (контексты FETCH, XML_HTTP_REQUEST, BEACON).
        Destination::Empty => Directive::ConnectSrc,
        Destination::Worker => Directive::WorkerSrc,
        Destination::Font => Directive::FontSrc,
        Destination::Track | Destination::Audio | Destination::Video => Directive::MediaSrc,
        Destination::Prefetch => Directive::DefaultSrc,
        // Контекст MANIFEST (`ManifestFetcher`, ThreadableLoader окна).
        Destination::Manifest => Directive::ManifestSrc,
        // Контекст FAVICON (`MultiResolutionImageResourceFetcher` в кадре,
        // `content_security_policy.cc:839`).
        Destination::Favicon => Directive::ImgSrc,
    })
}

/// Сведения элемента-инициатора скрипта или таблицы стилей (`nonce`, `integrity`, вставка
/// разборщиком); у прочих запросов — [`Initiator::NONE`].
/// Blink `ResourceLoaderOptions`: `content_security_policy_nonce`, `integrity_metadata`,
/// `parser_disposition`.
#[derive(Clone)]
pub(crate) struct Initiator {
    pub(crate) nonce: String,
    pub(crate) integrity: String,
    pub(crate) parser_inserted: bool,
    /// `nonce` и вставка разборщиком известны (иначе — `false`, [`Initiator::UNKNOWN`]).
    pub(crate) nonce_known: bool,
    /// `integrity` известна (у потомков модуля — из карты импорта, ядро её не передаёт).
    pub(crate) integrity_known: bool,
}

impl Initiator {
    pub(crate) const NONE: Initiator = Initiator::element(String::new(), String::new(), true);
    /// Сведения неизвестны (запрос модуля без известного корня): где решение зависит от них —
    /// `nonce`, хеш, `'strict-dynamic'`, — запрос не проверяется; ложный запрет хуже
    /// пропущенного (ADR 106).
    pub(crate) const UNKNOWN: Initiator = Initiator {
        nonce: String::new(),
        integrity: String::new(),
        parser_inserted: false,
        nonce_known: false,
        integrity_known: false,
    };

    /// Известные сведения элемента.
    pub(crate) const fn element(nonce: String, integrity: String, parser_inserted: bool) -> Initiator {
        Initiator { nonce, integrity, parser_inserted, nonce_known: true, integrity_known: true }
    }
}

fn check(list: &CspList, d: Destination, url: &Url, before: &Url, redirected: bool, i: &Initiator) -> bool {
    let Some(directive) = directive(d) else { return true };
    if (!i.nonce_known && list.uses_nonce(directive)) || (!i.integrity_known && list.uses_hashes(directive)) {
        return true;
    }
    let c = Check {
        directive,
        url,
        url_before_redirects: before,
        redirected,
        nonce: &i.nonce,
        integrity: &i.integrity,
        parser_inserted: i.parser_inserted,
    };
    let mut violations = Vec::new();
    let allowed =
        if d == Destination::Prefetch { list.allow_resource_hint(&c, &mut violations) } else { list.allow(&c, &mut violations) };
    list.report(&violations);
    allowed
}

/// Запрос `url` назначения `d` разрешён политиками `list` (до отправки).
pub(crate) fn allow(list: &CspList, d: Destination, url: &Url, i: &Initiator) -> bool {
    list.is_empty() || check(list, d, url, url, false, i)
}

/// Шаги редиректов ответа `r` разрешены (`kFollowedRedirect`: путь не сверяется). Загрузчик
/// исполняет редиректы сам, поэтому шаг проверяется по `Response.redirects` до выдачи ответа
/// странице (ADR 106).
pub(crate) fn allow_redirects(list: &CspList, d: Destination, r: &Response, i: &Initiator) -> bool {
    let Some(first) = r.redirects.first() else { return true };
    list.is_empty() || r.redirects[1..].iter().chain([&r.url]).all(|u| check(list, d, u, first, true, i))
}

/// Ошибка запроса, запрещённого CSP: Blink отменяет его
/// (`ResourceError::CancelledDueToAccessCheckError`, `net::ERR_ABORTED`).
pub(crate) fn blocked() -> crate::loader::LoadError {
    crate::loader::LoadError("net::ERR_ABORTED".into())
}

/// Назначение запроса подресурса вида `kind` (как `Resources::link`).
pub(crate) fn subresource(kind: untra_dom::Subresource) -> Destination {
    use untra_dom::Subresource as S;
    match kind {
        S::Style => Destination::Style,
        S::Image => Destination::Image,
        S::Script => Destination::Script,
        S::Font => Destination::Font,
        S::Track => Destination::Track,
        S::Fetch => Destination::Empty,
        S::Prefetch => Destination::Prefetch,
    }
}

/// Ошибка навигации кадра, запрещённой `frame-src` (`net::ERR_BLOCKED_BY_CSP`, −30).
pub(crate) fn blocked_frame() -> crate::loader::LoadError {
    crate::loader::LoadError("net::ERR_BLOCKED_BY_CSP".into())
}

/// Ответ `r` после проверки шагов его редиректов: запрет — ошибка [`blocked`].
pub(crate) fn checked(list: &CspList, d: Destination, r: Option<LoadResult>, i: &Initiator) -> Option<LoadResult> {
    match r {
        Some(Ok(resp)) if !allow_redirects(list, d, &resp, i) => Some(Err(blocked())),
        r => r,
    }
}
