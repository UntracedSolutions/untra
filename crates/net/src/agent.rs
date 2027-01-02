//! `setUserAgentOverride` отладчика в запросе (ADR 161): `User-Agent` и `Accept-Language` команды вместе с заголовками
//! сессии `Network.setExtraHTTPHeaders` — одним списком в порядке, в котором их ставит Chrome 157.

use crate::Subresource;
use untra_profile::agent::AgentOverride;

type Pairs = Vec<(String, String)>;

/// Заголовки команды: UA, затем язык (`EmulationHandler::ApplyOverrides`, `emulation_handler.cc:1271`).
fn own(agent: Option<&AgentOverride>) -> impl Iterator<Item = (&'static str, String)> {
    let ua = agent.and_then(|a| a.user_agent()).map(|v| ("User-Agent", v.to_string()));
    ua.into_iter().chain(agent.and_then(AgentOverride::accept_language).map(|v| ("Accept-Language", v)))
}

/// Запрос, который начинает браузер (документ, кадр, рукопожатие WebSocket): `ApplyNetworkRequestOverrides` ставит
/// заголовки сессии по байтам имён, затем команду — она сильнее.
pub(crate) fn browser(mut extra: Pairs, agent: Option<&AgentOverride>) -> Pairs {
    extra.sort_by(|a, b| a.0.cmp(&b.0));
    for (n, v) in own(agent) {
        match extra.iter_mut().find(|(m, _)| m.eq_ignore_ascii_case(n)) {
            Some(h) => h.1 = v,
            None => extra.push((n.to_string(), v)),
        }
    }
    extra
}

/// Главный скрипт воркера: как [`browser`]; значения команды — байты UTF-8 знаками Latin-1, какими их ждёт
/// [`crate::client`] у подресурса.
pub(crate) fn worker_script(extra: Pairs, agent: Option<&AgentOverride>) -> Pairs {
    let mut out = browser(extra, agent);
    for (n, _) in own(agent) {
        for h in out.iter_mut().filter(|(m, _)| m.eq_ignore_ascii_case(n)) {
            h.1 = h.1.bytes().map(char::from).collect();
        }
    }
    out
}

/// Подресурс Blink (`InspectorEmulationAgent::PrepareRequest`, затем сетевой агент): язык команды, если автор запроса его
/// не задал, UA команды, поверх — заголовки сессии. Значение команды — `ByteString`: вне Latin-1 — `?` на единицу UTF-16.
pub(crate) fn blink(s: &Subresource, extra: Pairs, agent: Option<&AgentOverride>) -> Pairs {
    let authored = |n: &str| n == "Accept-Language" && s.headers.iter().any(|(m, _)| m.eq_ignore_ascii_case(n));
    let bytes = |v: String| v.encode_utf16().map(|u| u8::try_from(u).map_or('?', char::from)).collect::<String>();
    let mut out: Pairs = own(agent).filter(|(n, _)| !authored(n)).map(|(n, v)| (n.to_string(), bytes(v))).collect();
    out.reverse();
    for (n, v) in extra {
        match out.iter_mut().find(|(m, _)| m.eq_ignore_ascii_case(&n)) {
            Some(h) => h.1 = v,
            None => out.push((n, v)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(l: &[(&str, &str)]) -> Pairs {
        l.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    fn command(ua: &str, lang: &str) -> AgentOverride {
        AgentOverride { user_agent: ua.into(), accept_language: lang.into(), ..Default::default() }
    }

    /// Съёмка Chrome 157: у запросов браузера команда сильнее `setExtraHTTPHeaders`, место — у заголовка сессии.
    #[test]
    fn command_wins_in_browser_requests() {
        let a = command("U", "de,fr");
        assert_eq!(browser(vec![], Some(&a)), pairs(&[("User-Agent", "U"), ("Accept-Language", "de,fr;q=0.9")]));
        // Язык из одних запятых — пустой заголовок, а не язык профиля.
        assert_eq!(browser(vec![], Some(&command("", ","))), pairs(&[("Accept-Language", "")]));
        let extra = pairs(&[("X-B", "1"), ("user-agent", "e"), ("Accept-Language", "e")]);
        let sorted = pairs(&[("Accept-Language", "de,fr;q=0.9"), ("X-B", "1"), ("user-agent", "U")]);
        assert_eq!(browser(extra.clone(), Some(&a)), sorted);
        assert_eq!(browser(extra, None), pairs(&[("Accept-Language", "e"), ("X-B", "1"), ("user-agent", "e")]));
        assert_eq!(worker_script(vec![], Some(&command("я", ""))), pairs(&[("User-Agent", "\u{d1}\u{8f}")]));
    }

    /// У подресурса Blink `setExtraHTTPHeaders` сильнее команды, язык автора — сильнее языка команды.
    #[test]
    fn session_and_author_win_in_blink_requests() {
        let a = command("Uя😀é", "de");
        let mut s = Subresource {
            destination: crate::Destination::Empty,
            mode: crate::RequestMode::Cors,
            credentials: crate::Credentials::SameOrigin,
            initiator: "https://a.test".into(),
            referrer: None,
            referrer_policy: crate::ReferrerPolicy::default(),
            async_or_defer: false,
            synchronous: false,
            headers: Vec::new(),
            redirect: crate::RedirectMode::Follow,
            source: crate::RequestSource::Fetch,
            use_cors_preflight: false,
        };
        assert_eq!(blink(&s, vec![], Some(&a)), pairs(&[("Accept-Language", "de"), ("User-Agent", "U???é")]));
        let extra = pairs(&[("X-A", "1"), ("user-agent", "e")]);
        assert_eq!(blink(&s, extra.clone(), Some(&a)), pairs(&[("Accept-Language", "de"), ("User-Agent", "e"), ("X-A", "1")]));
        assert_eq!(blink(&s, extra.clone(), None), extra);
        s.headers = pairs(&[("accept-language", "it")]);
        assert_eq!(blink(&s, vec![], Some(&a)), pairs(&[("User-Agent", "U???é")]));
    }
}
