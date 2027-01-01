//! Навигация вложенного кадра (Chromium `NavigationRequest` подкадра):
//! состояние по шагам редиректов и вычисляемое на каждом шаге —
//! `sec-fetch-site` по инициатору и цепочке URL, `referer` по политике,
//! `origin` небезопасного метода, контекст SameSite cookies по «site for
//! cookies» предков и инициатору.

use untra_url::{Origin, Url};

use crate::{
    NetError, Nested, ReferrerPolicy,
    navigation::{FrameHop, NavOrigin, next_referrer, parse_referrer},
    subresource::{self, fetch_site, parse_origin, same_site},
};

/// Состояние навигации кадра между шагами редиректов.
pub(crate) struct NestedState<'a> {
    pub(crate) nested: &'a Nested,
    initiator: Origin,
    /// «site for cookies» кадра: происхождение верхнего уровня, если все предки
    /// с ним одного схемного сайта; иначе `None` (пустой — межсайтовый контекст).
    site_for_cookies: Option<Origin>,
    /// Fetch «URL list»: все URL цепочки, включая текущий.
    chain: Vec<Url>,
    referrer: Option<Url>,
    policy: ReferrerPolicy,
    /// `origin`: задаётся на первом шаге.
    origin: Option<NavOrigin>,
    /// `sec-fetch-user: ?1` (`SetSecFetchUserHeader`): навигация с активацией.
    user: bool,
}

/// Вычисленное для одного шага навигации кадра.
pub(crate) struct NestedHop {
    pub headers: FrameHop,
    /// Контекст cookies (Chromium `ComputeSameSiteContextForSubframe`): тот же
    /// схемный сайт, что «site for cookies» и инициатор.
    pub same_site: bool,
    /// URL шага того же сайта, что «site for cookies» (`SiteForCookies::IsFirstParty`):
    /// иначе у ключа раздела cookies — межсайтовый предок.
    pub first_party: bool,
}

/// «Site for cookies» документа с предками `ancestors` (верхний уровень последним;
/// Chromium `RenderFrameHostImpl::ComputeSiteForCookies`): сайт верхнего уровня, пока
/// каждый предок с ним одного сайта.
pub(crate) fn site_for_cookies(ancestors: &[Origin]) -> Option<&Origin> {
    ancestors.last().filter(|top| !top.is_opaque() && ancestors.iter().all(|a| same_site(a, top)))
}

impl<'a> NestedState<'a> {
    /// Навигация кадра `nested` с активацией пользователя `user_activation`.
    pub(crate) fn new(nested: &'a Nested, user_activation: bool) -> Result<NestedState<'a>, NetError> {
        let initiator = parse_origin(&nested.initiator)?;
        let ancestors = nested
            .ancestors
            .iter()
            .map(|a| parse_origin(a))
            .collect::<Result<Vec<_>, _>>()?;
        let site_for_cookies = site_for_cookies(&ancestors).cloned();
        Ok(NestedState {
            nested,
            initiator,
            site_for_cookies,
            chain: Vec::new(),
            referrer: parse_referrer(nested.referrer.as_deref())?,
            policy: nested.referrer_policy,
            origin: None,
            user: user_activation,
        })
    }

    /// Шаг навигации методом `method` к текущему URL `url` (первый или после
    /// редиректа). `sec-fetch-user` — только при активации.
    pub(crate) fn hop(&mut self, url: &Url, method: &str) -> NestedHop {
        self.chain.push(url.clone());
        next_referrer(&mut self.referrer, self.policy, url);
        let origin = self
            .origin
            .get_or_insert_with(|| NavOrigin::new(Some(&self.initiator), self.policy, url, method))
            .value();
        let target = Origin::from_url(url);
        let site = fetch_site(&self.initiator, &self.chain);
        let first_party = self.site_for_cookies.as_ref().is_some_and(|s| same_site(s, &target));
        NestedHop {
            headers: FrameHop::new(url, site, self.user, self.referrer.as_ref().map(Url::to_string), origin, first_party),
            same_site: first_party && same_site(&self.initiator, &target),
            first_party,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FrameDestination;

    fn nested(initiator: &str, ancestors: &[&str]) -> Nested {
        Nested {
            destination: FrameDestination::Iframe,
            initiator: initiator.into(),
            referrer: Some(format!("{initiator}/doc")),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            ancestors: ancestors.iter().map(|a| a.to_string()).collect(),
        }
    }

    fn u(s: &str) -> Url {
        subresource::parse_url(s).unwrap()
    }

    #[test]
    fn site_for_cookies_and_fetch_site() {
        let n = nested("https://a.test", &["https://a.test"]);
        let mut s = NestedState::new(&n, false).unwrap();
        let h = s.hop(&u("https://x.a.test/f"), "GET");
        assert_eq!((h.headers.fetch_site, h.same_site), ("same-site", true));
        assert_eq!(h.headers.referrer.as_deref(), Some("https://a.test/"));
        let h = s.hop(&u("https://b.test/f"), "GET");
        assert_eq!((h.headers.fetch_site, h.same_site), ("cross-site", false));

        // Межсайтовый предок: «site for cookies» пуст — межсайтовый контекст и
        // для кадра того же сайта, что верхний уровень.
        let n = nested("https://b.test", &["https://b.test", "https://a.test"]);
        let mut s = NestedState::new(&n, false).unwrap();
        let h = s.hop(&u("https://a.test/f"), "GET");
        assert_eq!((h.headers.fetch_site, h.same_site), ("cross-site", false));

        // Инициатор другого сайта при том же «site for cookies».
        let n = nested("https://b.test", &["https://a.test"]);
        let mut s = NestedState::new(&n, false).unwrap();
        assert!(!s.hop(&u("https://a.test/f"), "GET").same_site);
    }

    #[test]
    fn referrer_policy_applies_per_hop() {
        let mut n = nested("https://a.test", &["https://a.test"]);
        n.referrer_policy = ReferrerPolicy::UnsafeUrl;
        let mut s = NestedState::new(&n, false).unwrap();
        assert_eq!(s.hop(&u("https://b.test/f"), "GET").headers.referrer.as_deref(), Some("https://a.test/doc"));
        s.redirect(&u("https://b.test/f"), &u("https://b.test/g"), Some("no-referrer"), false);
        assert_eq!(s.hop(&u("https://b.test/g"), "GET").headers.referrer, None);
    }

    /// `origin` у POST кадра: происхождение инициатора, через другое
    /// происхождение — `null`.
    #[test]
    fn origin_for_post() {
        let n = nested("https://a.test", &["https://a.test"]);
        let mut s = NestedState::new(&n, false).unwrap();
        assert_eq!(s.hop(&u("https://b.test/f"), "POST").headers.origin.as_deref(), Some("https://a.test"));
        s.redirect(&u("https://b.test/f"), &u("https://a.test/g"), None, false);
        assert_eq!(s.hop(&u("https://a.test/g"), "POST").headers.origin.as_deref(), Some("null"));
        let mut s = NestedState::new(&n, false).unwrap();
        assert_eq!(s.hop(&u("https://b.test/f"), "GET").headers.origin, None);
    }
}
