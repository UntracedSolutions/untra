//! Навигация верхнего уровня (Chromium `NavigationRequest` главного кадра):
//! вычисляемое на каждом шаге редиректов — `sec-fetch-site` по инициатору и
//! цепочке URL (`SetSecFetchSiteHeader`), `referer` по политике, `origin`
//! небезопасного метода и контекст SameSite cookies
//! (`cookie_util::ComputeSameSiteContextForRequest`). Общее с навигацией
//! кадра — `origin` ([`NavOrigin`]) и заголовки шага ([`FrameHop`]).

use untra_url::{Origin, Url};

use crate::{
    NetError, ReferrerPolicy,
    cookies::SameSiteContext,
    subresource::{self, fetch_site, parse_origin, parse_url, potentially_trustworthy, same_origin, same_site},
};

/// Вычисляемые заголовки одного шага навигации (верхнего уровня или кадра).
pub(crate) struct FrameHop {
    pub fetch_site: &'static str,
    /// Активация пользователя: `sec-fetch-user: ?1`.
    pub user: bool,
    pub referrer: Option<String>,
    pub origin: Option<String>,
    /// Потенциально надёжный URL: client hints и `sec-fetch-*` — только ему
    /// (`SetFetchMetadataHeaders`, `IsOriginPotentiallyTrustworthy`).
    pub trustworthy: bool,
    /// `sec-fetch-storage-access` (см. [`subresource::storage_access`]).
    pub storage_access: Option<&'static str>,
    /// Криптографическая схема или localhost: `br` и `zstd` в
    /// `accept-encoding` (`HttpRequestHeaders::SetAcceptEncodingIfMissing`).
    pub secure_encoding: bool,
    /// Хост URL: от него зависит шум `rtt`/`downlink`.
    pub host: String,
}

impl FrameHop {
    /// Шаг к `url`; `first_party` — «site for cookies» кадра совпадает с сайтом `url`.
    pub(crate) fn new(
        url: &Url,
        fetch_site: &'static str,
        user: bool,
        referrer: Option<String>,
        origin: Option<String>,
        first_party: bool,
    ) -> FrameHop {
        let trustworthy = potentially_trustworthy(url);
        FrameHop {
            fetch_site,
            user,
            referrer,
            origin,
            trustworthy,
            // Кадр и навигация — всегда `credentials_mode: include`.
            storage_access: subresource::storage_access(true, trustworthy, first_party),
            secure_encoding: url.protocol_is("https") || subresource::is_localhost(url),
            host: url.host().to_string(),
        }
    }
}

/// Начальный реферер навигации (`None` — без реферера); неверный URL — ошибка.
pub(crate) fn parse_referrer(referrer: Option<&str>) -> Result<Option<Url>, NetError> {
    referrer
        .map(|r| parse_url(r).ok_or_else(|| NetError::InvalidUrl(format!("referrer {r}"))))
        .transpose()
}

/// Следующий реферер по политике для цели `url` (`URLRequestJob::ComputeReferrerForPolicy`
/// на каждом шаге; урезанный не восстанавливается).
pub(crate) fn next_referrer(referrer: &mut Option<Url>, policy: ReferrerPolicy, url: &Url) {
    *referrer = referrer
        .take()
        .and_then(|r| subresource::referrer(policy, &r, url))
        .and_then(|r| parse_url(&r));
}

/// `origin` навигации: Chromium `AddAdditionalRequestHeaders` — при методе не
/// GET/HEAD (`NeedsHTTPOrigin`) происхождение инициатора (без него —
/// непрозрачное), урезанное политикой реферера до `null`
/// (`Referrer::SanitizeOriginForRequest`: пустой реферер — `null`); на
/// редиректах — `RedirectUtil::UpdateHttpRequest`.
pub(crate) struct NavOrigin(Option<String>);

impl NavOrigin {
    pub(crate) fn new(initiator: Option<&Origin>, policy: ReferrerPolicy, url: &Url, method: &str) -> NavOrigin {
        if matches!(method, "GET" | "HEAD") {
            return NavOrigin(None);
        }
        let kept = initiator.filter(|o| {
            !o.is_opaque()
                && parse_url(&o.serialize())
                    .is_some_and(|source| subresource::referrer(policy, &source, url).is_some())
        });
        NavOrigin(Some(kept.map_or_else(|| "null".to_string(), Origin::serialize)))
    }

    pub(crate) fn value(&self) -> Option<String> {
        self.0.clone()
    }

    /// Редирект `from` → `to`: смена метода снимает заголовок, переход к
    /// другому происхождению делает его `null`.
    pub(crate) fn redirect(&mut self, from: &Url, to: &Url, method_changed: bool) {
        if method_changed {
            self.0 = None;
        }
        if let Some(v) = &mut self.0
            && !same_origin(&Origin::from_url(to), &Origin::from_url(from))
        {
            *v = "null".to_string();
        }
    }
}

/// Состояние навигации верхнего уровня между шагами редиректов.
pub(crate) struct NavigationState {
    /// `URLRequest::initiator`: происхождение документа, начавшего навигацию;
    /// `None` — из адресной строки (браузер).
    initiator: Option<Origin>,
    /// `URLRequest::url_chain`: все URL цепочки, включая текущий.
    chain: Vec<Url>,
    /// `sec-fetch-user: ?1` (`SetSecFetchUserHeader`).
    user: bool,
    referrer: Option<Url>,
    policy: ReferrerPolicy,
    /// `origin`: задаётся на первом шаге.
    origin: Option<NavOrigin>,
}

/// Вычисленное для одного шага навигации верхнего уровня.
pub(crate) struct NavigationHop {
    /// `sec-fetch-site`: `none` без инициатора, иначе по инициатору и всей цепочке.
    pub headers: FrameHop,
    pub context: SameSiteContext,
}

impl NavigationState {
    /// Навигация от `initiator` (`None` — браузерная: адресная строка, CDP)
    /// с активацией пользователя `user_activation` (`sec-fetch-user` — только
    /// по ней, `SetSecFetchUserHeader`), реферером `referrer` и политикой `policy`.
    pub(crate) fn new(
        initiator: Option<&str>,
        user_activation: bool,
        referrer: Option<&str>,
        policy: ReferrerPolicy,
    ) -> Result<NavigationState, NetError> {
        Ok(NavigationState {
            initiator: initiator.map(parse_origin).transpose()?,
            chain: Vec::new(),
            user: user_activation,
            referrer: parse_referrer(referrer)?,
            policy,
            origin: None,
        })
    }

    /// Шаг навигации методом `method` к текущему URL `url` (первый или после
    /// редиректа).
    pub(crate) fn hop(&mut self, url: &Url, method: &str) -> NavigationHop {
        self.chain.push(url.clone());
        next_referrer(&mut self.referrer, self.policy, url);
        let origin = self
            .origin
            .get_or_insert_with(|| NavOrigin::new(self.initiator.as_ref(), self.policy, url, method))
            .value();
        let site = self.initiator.as_ref().map_or("none", |i| fetch_site(i, &self.chain));
        NavigationHop {
            headers: FrameHop::new(url, site, self.user, self.referrer.as_ref().map(Url::to_string), origin, true),
            context: self.context(url, method),
        }
    }

    /// Редирект `from` → `to`: `Referrer-Policy` ответа меняет политику,
    /// `origin` — по `RedirectUtil::UpdateHttpRequest`.
    pub(crate) fn redirect(&mut self, from: &Url, to: &Url, policy_header: Option<&str>, method_changed: bool) {
        if let Some(p) = policy_header.and_then(subresource::parse_referrer_policy) {
            self.policy = p;
        }
        if let Some(o) = &mut self.origin {
            o.redirect(from, to, method_changed);
        }
    }

    /// `ComputeSameSiteContext` главного кадра: «site for cookies» — сайт
    /// самого URL, поэтому контекст зависит только от инициатора. Без
    /// инициатора или с инициатором того же схемного сайта, что текущий URL, —
    /// строгий; цепочка редиректов его не понижает
    /// (`kCookieSameSiteConsidersRedirectChain` в 157 выключен). Иначе — Lax,
    /// а при небезопасном методе (`HttpUtil::IsMethodSafe`) —
    /// `SAME_SITE_LAX_METHOD_UNSAFE`.
    fn context(&self, url: &Url, method: &str) -> SameSiteContext {
        let same_site_initiator = self.initiator.as_ref().is_none_or(|i| same_site(i, &Origin::from_url(url)));
        if same_site_initiator {
            SameSiteContext::SameSite
        } else if matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE") {
            SameSiteContext::CrossSiteTopLevelSafe
        } else {
            SameSiteContext::CrossSiteTopLevelUnsafe
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        parse_url(s).unwrap()
    }

    fn nav(initiator: Option<&str>, user_activation: bool) -> NavigationState {
        NavigationState::new(initiator, user_activation, None, ReferrerPolicy::StrictOriginWhenCrossOrigin).unwrap()
    }

    #[test]
    fn address_bar_is_none_and_strict() {
        let mut s = nav(None, false);
        let h = s.hop(&u("https://a.test/"), "GET");
        assert_eq!((h.headers.fetch_site, h.context), ("none", SameSiteContext::SameSite));
        let h = s.hop(&u("https://b.test/"), "POST");
        assert_eq!((h.headers.fetch_site, h.context), ("none", SameSiteContext::SameSite));
    }

    #[test]
    fn initiator_relation() {
        let cases = [
            ("https://a.test/x", "same-origin", SameSiteContext::SameSite),
            ("https://x.a.test/", "same-site", SameSiteContext::SameSite),
            ("http://a.test/", "cross-site", SameSiteContext::CrossSiteTopLevelSafe),
            ("https://b.test/", "cross-site", SameSiteContext::CrossSiteTopLevelSafe),
        ];
        for (url, site, context) in cases {
            let mut s = nav(Some("https://a.test"), false);
            let h = s.hop(&u(url), "GET");
            assert_eq!((h.headers.fetch_site, h.context), (site, context), "{url}");
        }
        let mut s = nav(Some("null"), false);
        let h = s.hop(&u("https://a.test/"), "GET");
        assert_eq!((h.headers.fetch_site, h.context), ("cross-site", SameSiteContext::CrossSiteTopLevelSafe));
    }

    #[test]
    fn unsafe_method_downgrades_lax_only() {
        let mut s = nav(Some("https://a.test"), false);
        assert_eq!(s.hop(&u("https://b.test/"), "POST").context, SameSiteContext::CrossSiteTopLevelUnsafe);
        let mut s = nav(Some("https://a.test"), false);
        assert_eq!(s.hop(&u("https://a.test/"), "POST").context, SameSiteContext::SameSite);
    }

    /// Редирект через чужой сайт: `sec-fetch-site` помнит всю цепочку, а
    /// контекст cookies — только инициатор и текущий URL.
    #[test]
    fn redirect_through_other_site() {
        let mut s = nav(Some("https://a.test"), false);
        let h = s.hop(&u("https://a.test/r"), "GET");
        assert_eq!((h.headers.fetch_site, h.context), ("same-origin", SameSiteContext::SameSite));
        let h = s.hop(&u("https://b.test/r"), "GET");
        assert_eq!((h.headers.fetch_site, h.context), ("cross-site", SameSiteContext::CrossSiteTopLevelSafe));
        let h = s.hop(&u("https://a.test/end"), "GET");
        assert_eq!((h.headers.fetch_site, h.context), ("cross-site", SameSiteContext::SameSite));
    }

    #[test]
    fn user_activation() {
        assert!(!nav(None, false).hop(&u("https://a.test/"), "GET").headers.user);
        assert!(nav(None, true).hop(&u("https://a.test/"), "GET").headers.user);
        let mut s = nav(Some("https://a.test"), false);
        assert!(!s.hop(&u("https://a.test/"), "GET").headers.user);
        let mut s = nav(Some("https://a.test"), true);
        assert!(s.hop(&u("https://b.test/"), "GET").headers.user);
    }

    #[test]
    fn insecure_url_is_not_trustworthy() {
        let mut s = nav(None, false);
        assert!(!s.hop(&u("http://a.test/"), "GET").headers.trustworthy);
        assert!(s.hop(&u("http://localhost/"), "GET").headers.trustworthy);
    }

    /// Реферер по политике на каждом шаге, `Referrer-Policy` редиректа меняет её.
    #[test]
    fn referrer_per_hop() {
        let mut s = NavigationState::new(
            Some("https://a.test"),
            false,
            Some("https://a.test/doc?q#f"),
            ReferrerPolicy::StrictOriginWhenCrossOrigin,
        )
        .unwrap();
        assert_eq!(s.hop(&u("https://a.test/x"), "GET").headers.referrer.as_deref(), Some("https://a.test/doc?q"));
        assert_eq!(s.hop(&u("https://b.test/"), "GET").headers.referrer.as_deref(), Some("https://a.test/"));
        // Урезанный до происхождения не восстанавливается.
        assert_eq!(s.hop(&u("https://a.test/y"), "GET").headers.referrer.as_deref(), Some("https://a.test/"));
        s.redirect(&u("https://a.test/y"), &u("http://b.test/"), Some("no-referrer"), false);
        assert_eq!(s.hop(&u("http://b.test/"), "GET").headers.referrer, None);
        let mut s = nav(None, false);
        assert_eq!(s.hop(&u("https://a.test/"), "GET").headers.referrer, None);
    }

    /// Понижение реферера навигации — по схеме https (`SchemeIsCryptographic`),
    /// не по потенциальной надёжности.
    #[test]
    fn referrer_downgrade_by_https_scheme() {
        let policy = ReferrerPolicy::StrictOriginWhenCrossOrigin;
        let hop = |r: &str, url: &str| {
            let mut s = NavigationState::new(Some("https://a.test"), false, Some(r), policy).unwrap();
            s.hop(&u(url), "GET").headers.referrer
        };
        assert_eq!(hop("https://a.test/doc", "http://localhost/"), None);
        assert_eq!(hop("https://a.test/doc", "http://127.0.0.1/"), None);
        assert_eq!(hop("http://localhost/doc", "http://b.test/").as_deref(), Some("http://localhost/"));
    }

    /// `origin`: только у небезопасного метода, урезание политикой до `null`,
    /// на редиректе к другому происхождению — `null`, смена метода снимает.
    #[test]
    fn origin_for_unsafe_method() {
        let policy = ReferrerPolicy::StrictOriginWhenCrossOrigin;
        let o = |i: Option<&str>, p, url: &str, m: &str| {
            let initiator = i.map(|i| parse_origin(i).unwrap());
            NavOrigin::new(initiator.as_ref(), p, &u(url), m).value()
        };
        assert_eq!(o(Some("https://a.test"), policy, "https://b.test/", "GET"), None);
        assert_eq!(o(Some("https://a.test"), policy, "https://b.test/", "POST").as_deref(), Some("https://a.test"));
        assert_eq!(o(Some("https://a.test"), policy, "http://b.test/", "POST").as_deref(), Some("null"));
        assert_eq!(o(Some("https://a.test"), ReferrerPolicy::NoReferrer, "https://a.test/", "POST").as_deref(), Some("null"));
        assert_eq!(o(Some("https://a.test"), ReferrerPolicy::SameOrigin, "https://b.test/", "PUT").as_deref(), Some("null"));
        assert_eq!(o(Some("null"), policy, "https://a.test/", "POST").as_deref(), Some("null"));
        assert_eq!(o(None, policy, "https://a.test/", "POST").as_deref(), Some("null"));
        // Понижение — по схеме https, не по надёжности: https → localhost —
        // понижение, localhost → http — нет.
        assert_eq!(o(Some("https://a.test"), policy, "http://localhost/", "POST").as_deref(), Some("null"));
        assert_eq!(o(Some("https://a.test"), ReferrerPolicy::StrictOrigin, "http://127.0.0.1/", "POST").as_deref(), Some("null"));
        assert_eq!(o(Some("http://localhost"), policy, "http://b.test/", "POST").as_deref(), Some("http://localhost"));
        assert_eq!(
            o(Some("http://localhost"), ReferrerPolicy::NoReferrerWhenDowngrade, "http://b.test/", "PUT").as_deref(),
            Some("http://localhost")
        );

        let mut s = nav(Some("https://a.test"), false);
        assert_eq!(s.hop(&u("https://a.test/f"), "POST").headers.origin.as_deref(), Some("https://a.test"));
        s.redirect(&u("https://a.test/f"), &u("https://a.test/g"), None, false);
        assert_eq!(s.hop(&u("https://a.test/g"), "POST").headers.origin.as_deref(), Some("https://a.test"));
        s.redirect(&u("https://a.test/g"), &u("https://b.test/"), None, false);
        assert_eq!(s.hop(&u("https://b.test/"), "POST").headers.origin.as_deref(), Some("null"));
        s.redirect(&u("https://b.test/"), &u("https://b.test/2"), None, true);
        assert_eq!(s.hop(&u("https://b.test/2"), "GET").headers.origin, None);
    }

    #[test]
    fn insecure_url_encoding() {
        let mut s = nav(None, false);
        assert!(!s.hop(&u("http://a.test/"), "GET").headers.secure_encoding);
        assert!(s.hop(&u("http://127.0.0.1/"), "GET").headers.secure_encoding);
        assert!(s.hop(&u("https://a.test/"), "GET").headers.secure_encoding);
    }
}
