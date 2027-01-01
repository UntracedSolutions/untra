//! `document.cookie` (ADR 029): правила Chrome для записи из скрипта. Разбор
//! строки (`ParsedCookie`: управляющие символы, пределы 4096 и 1024, безымянные
//! cookie) и `CanonicalCookie::Create` — единые для ответа сервера и скрипта, в
//! хранилище (`cookies::CookieJar`); отказ по `HttpOnly` из
//! скрипта — там же. Здесь — схемы, у документов которых есть cookies, и место
//! документа среди кадров.

use untra_url::{Origin, Url};

use crate::{
    NetError,
    client::CookiePartitionOf,
    cookies::{CookiePartitionKey, PartitionNonce, SameSiteContext},
    nested::site_for_cookies,
    subresource::{parse_origin, same_site},
};

/// Схемы, у документов которых есть cookies (Chrome `kDefaultCookieableSchemes`
/// без `ws`/`wss`: у документа их не бывает; `file:` — выключены по умолчанию).
pub(crate) fn cookieable(url: &Url) -> bool {
    url.protocol_is_in_http_family()
}

/// Какие cookies видит и ставит скрипт документа: контекст `SameSite`
/// (`ComputeSameSiteContextForScriptGet`, `ComputeSameSiteContextForScriptSet`) и
/// раздел CHIPS.
#[derive(Debug, Clone)]
pub struct DocumentScope {
    pub(crate) context: SameSiteContext,
    pub(crate) partition: Option<CookiePartitionKey>,
}

impl DocumentScope {
    /// Документ верхнего уровня: свой сайт, раздел — сайт `url` ([`CookiePartitionKey::top_level`]).
    pub fn top_level(url: &url::Url) -> DocumentScope {
        DocumentScope {
            context: SameSiteContext::SameSite,
            partition: CookiePartitionKey::top_level(&Url::parse(url.as_str())),
        }
    }

    /// Документ `url` в кадре. `ancestors` — происхождения предков от родителя до
    /// верхнего уровня, как в `Nested`; пусто — документ верхнего уровня. `opaque_top` —
    /// тождество непрозрачного верхнего уровня (см. `FetchRequest::opaque_top_level`);
    /// без него раздел под таким верхним уровнем — свой у каждого вызова.
    pub fn frame(
        url: &url::Url,
        ancestors: &[String],
        opaque_top: Option<PartitionNonce>,
    ) -> Result<DocumentScope, NetError> {
        let Some(top) = ancestors.last() else {
            return Ok(DocumentScope::top_level(url));
        };
        let origins = ancestors.iter().map(|a| parse_origin(a)).collect::<Result<Vec<_>, _>>()?;
        let document = Origin::from_url(&Url::parse(url.as_str()));
        let first_party = site_for_cookies(&origins).is_some_and(|site| same_site(site, &document));
        let partition = CookiePartitionOf::new(Some(top), !first_party, opaque_top.unwrap_or_default())?;
        Ok(DocumentScope {
            context: if first_party { SameSiteContext::SameSite } else { SameSiteContext::CrossSite },
            partition: partition.get().cloned(),
        })
    }
}
