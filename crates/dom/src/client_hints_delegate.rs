// Copyright 2017 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78:
//   services/network/public/cpp/client_hints.cc (`ParseClientHintsHeader`,
//   `ParseClientHintToDelegatedThirdPartiesHeader`),
//   services/network/public/cpp/permissions_policy/client_hints_permissions_policy_mapping.cc,
//   third_party/blink/renderer/platform/loader/fetch/client_hints_preferences.cc
//   (`UpdateFromMetaCH`, `IsClientHintsAllowed`),
//   third_party/blink/renderer/core/html/html_meta_element.cc (`ProcessMetaCH`),
//   third_party/blink/renderer/core/loader/http_equiv.cc (`accept-ch`, `delegate-ch`).

//! Клиентские подсказки документа (ADR 120): `<meta http-equiv="accept-ch">` и
//! `delegate-ch` верхнего уровня, карта подсказка → возможность `ch-*` и политика подсказок
//! запросов кадра и подресурса для загрузчика (сеть применяет её к каждому шагу).

use crate::address;
use crate::node::Node;
use crate::permissions_policy as pp;
use crate::window::Window;
use untra_js::{Gc, Scope};
use untra_url::Url;

/// Подсказки в порядке `WebClientHintsType` с возможностями политики
/// (`GetClientHintToPolicyFeatureMap`); имена — как в `Accept-CH`.
pub(crate) const HINTS: [(&str, &str); 27] = [
    ("device-memory", "ch-device-memory"),
    ("dpr", "ch-dpr"),
    ("width", "ch-width"),
    ("viewport-width", "ch-viewport-width"),
    ("rtt", "ch-rtt"),
    ("downlink", "ch-downlink"),
    ("ect", "ch-ect"),
    ("sec-ch-ua", "ch-ua"),
    ("sec-ch-ua-arch", "ch-ua-arch"),
    ("sec-ch-ua-platform", "ch-ua-platform"),
    ("sec-ch-ua-model", "ch-ua-model"),
    ("sec-ch-ua-mobile", "ch-ua-mobile"),
    ("sec-ch-ua-full-version", "ch-ua-full-version"),
    ("sec-ch-ua-platform-version", "ch-ua-platform-version"),
    ("sec-ch-prefers-color-scheme", "ch-prefers-color-scheme"),
    ("sec-ch-ua-bitness", "ch-ua-bitness"),
    ("sec-ch-viewport-height", "ch-viewport-height"),
    ("sec-ch-device-memory", "ch-device-memory"),
    ("sec-ch-dpr", "ch-dpr"),
    ("sec-ch-width", "ch-width"),
    ("sec-ch-viewport-width", "ch-viewport-width"),
    ("sec-ch-ua-full-version-list", "ch-ua-full-version-list"),
    ("sec-ch-ua-wow64", "ch-ua-wow64"),
    ("save-data", "ch-save-data"),
    ("sec-ch-prefers-reduced-motion", "ch-prefers-reduced-motion"),
    ("sec-ch-ua-form-factors", "ch-ua-form-factors"),
    ("sec-ch-prefers-reduced-transparency", "ch-prefers-reduced-transparency"),
];

/// Политика подсказок запроса документа (net `ClientHintsPolicy`, ADR 120).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HintsPolicy {
    /// Происхождение верхнего уровня (ASCII; `null` — непрозрачное): сохранённый `Accept-CH`.
    pub top: String,
    /// Подсказки, включённые сверх сохранённых.
    pub enabled: Vec<String>,
    /// Список разрешённых каждой подсказки, в порядке [`HINTS`].
    pub allow: Vec<HintAllow>,
}

/// Чему разрешена подсказка `name` (net `HintAllowlist`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HintAllow {
    pub name: String,
    /// `*` — любому происхождению.
    pub all: bool,
    /// Выражения происхождений (сериализация `CSPSource`).
    pub origins: Vec<String>,
}

/// Подсказки навигации кадра элемента `owner` (`iframe`, `frame`, `object`, `embed`) в окне
/// `parent`: политика верхнего уровня с контейнерной политикой кадра.
pub fn frame_navigation<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, owner: Gc<'s, Node>) -> HintsPolicy {
    pp::frame_navigation_hints(cx, parent, owner)
}

/// Подсказки подресурсов документа окна `w`.
pub fn subresource<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> HintsPolicy {
    pp::document_hints(cx, w)
}

/// Номер подсказки по имени `Accept-CH` (`GetDecodeMap`, с учётом регистра).
fn hint_index(name: &str) -> Option<usize> {
    HINTS.iter().position(|(n, _)| *n == name)
}

/// Chromium `ParseClientHintsHeader`: номера подсказок списка лексем; иное — `None`.
pub(crate) fn parse_accept_ch(value: &str) -> Option<u32> {
    let list = pp::token_list(value)?;
    Some(list.iter().filter_map(|t| hint_index(t)).fold(0, |b, i| b | (1 << i)))
}

/// Chromium `ParseClientHintToDelegatedThirdPartiesHeader` (`delegate-ch`): записи через `;`
/// (в нижнем регистре, без пробелов по краям), в записи через пробел — подсказка и
/// делегаты (допустимый URL не непрозрачного происхождения). Первая запись подсказки — в
/// силе; результат — по возрастанию номера.
pub(crate) fn parse_delegate_ch(value: &str) -> Vec<(usize, Vec<Url>)> {
    const WS: &[char] = &[' ', '\t', '\n', '\x0B', '\x0C', '\r'];
    let lower = value.to_ascii_lowercase();
    let mut out: Vec<(usize, Vec<Url>)> = Vec::new();
    for entry in lower.split(';').map(|e| e.trim_matches(WS)).filter(|e| !e.is_empty()) {
        let mut parts = entry.split(' ').map(|c| c.trim_matches(WS)).filter(|c| !c.is_empty());
        let Some(hint) = parts.next().and_then(hint_index) else { continue };
        let delegates: Vec<Url> = parts
            .map(Url::parse)
            .filter(|u| u.is_valid() && !untra_url::Origin::from_url(u).is_opaque())
            .collect();
        if !out.iter().any(|(h, _)| *h == hint) {
            out.push((hint, delegates));
        }
    }
    out.sort_by_key(|(h, _)| *h);
    out
}

/// Chromium `ClientHintsPreferences::IsClientHintsAllowed`: только http(s) надёжного
/// происхождения.
fn allowed_url(url: &Url) -> bool {
    matches!(url.protocol(), "http" | "https") && address::trustworthy(url)
}

/// Blink `HttpEquiv::Process` для `accept-ch` и `delegate-ch` → `ProcessMetaCH` в документе
/// окна `w` (`sync_parser` — `is_sync_parser || is_doc_preloader`: `meta` вставлен разборщиком
/// не из `document.write`, до `FinishParsingChildren`, или найден сканером предзагрузки главного
/// документа; иначе `delegate-ch` не в силе). Только верхний уровень; значение — только ASCII.
pub(crate) fn http_equiv<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, equiv: &str, content: &str, sync_parser: bool) {
    let delegate = if equiv.eq_ignore_ascii_case("accept-ch") {
        false
    } else if equiv.eq_ignore_ascii_case("delegate-ch") {
        true
    } else {
        return;
    };
    if w.parent_window(cx).is_some() || !allowed_url(&w.kurl(cx)) || !content.is_ascii() {
        return;
    }
    if !delegate {
        if let Some(hints) = parse_accept_ch(content) {
            pp::enable_hints(cx, w, hints);
        }
        return;
    }
    if !sync_parser {
        return;
    }
    let map = parse_delegate_ch(content);
    if map.is_empty() {
        return;
    }
    pp::enable_hints(cx, w, map.iter().fold(0, |b, (i, _)| b | (1 << i)));
    pp::delegate_hints(cx, w, &map);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_ch_is_token_list() {
        assert_eq!(parse_accept_ch("sec-ch-ua-arch, dpr"), Some((1 << 8) | (1 << 1)));
        assert_eq!(parse_accept_ch("sec-ch-ua-arch;x=1, unknown"), Some(1 << 8));
        assert_eq!(parse_accept_ch("Sec-CH-UA-Arch"), Some(0));
        assert_eq!(parse_accept_ch("\"sec-ch-ua-arch\""), None);
        assert_eq!(parse_accept_ch("(dpr)"), None);
        assert_eq!(parse_accept_ch("dpr,"), None);
        assert_eq!(parse_accept_ch(""), Some(0));
    }

    #[test]
    fn delegate_ch_like_chrome() {
        let m = parse_delegate_ch(" SEC-CH-UA-Bitness https://B.test:8443/x https://c.test; dpr; bad x; sec-ch-ua-bitness https://d.test; sec-ch-ua-arch data:,x");
        let got: Vec<(usize, Vec<String>)> =
            m.iter().map(|(h, us)| (*h, us.iter().map(crate::address::url_origin).collect())).collect();
        assert_eq!(
            got,
            [
                (1, vec![]),
                (8, vec![]),
                (15, vec!["https://b.test:8443".to_string(), "https://c.test".to_string()]),
            ]
        );
    }

    #[test]
    fn hints_map_to_known_features() {
        for (h, f) in HINTS {
            assert!(f.starts_with("ch-"), "{h}");
        }
        assert_eq!(hint_index("sec-ch-ua-bitness"), Some(15));
    }
}
