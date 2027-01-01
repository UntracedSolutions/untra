//! Команда отладчика `setUserAgentOverride` (ADR 161): значения поверх профиля. Один источник заголовков, `navigator`,
//! `userAgentData`, рукопожатий WebSocket и воркеров; чего команда не задала — профиль ([`crate::derive`]).

use crate::derive::{self, UaData};
use serde::{Deserialize, Serialize};

/// Состояние команды; пустая строка — не задано. `Default` — команды нет.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOverride {
    pub user_agent: String,
    /// Список языков, как в команде (`acceptLanguage`), без весов.
    pub accept_language: String,
    /// `navigator.platform`.
    pub platform: String,
    /// `userAgentMetadata`, дополненные профилем; `None` при своём `user_agent` — подсказок UA нет.
    pub metadata: Option<UaData>,
}

impl AgentOverride {
    pub fn is_empty(&self) -> bool {
        *self == AgentOverride::default()
    }

    pub fn user_agent(&self) -> Option<&str> {
        Some(self.user_agent.as_str()).filter(|s| !s.is_empty())
    }

    /// `navigator.appVersion` (Blink `NavigatorID::appVersion`): всё после первого `/`.
    pub fn app_version(&self) -> Option<&str> {
        self.user_agent().map(derive::navigator_app_version)
    }

    pub fn platform(&self) -> Option<&str> {
        Some(self.platform.as_str()).filter(|s| !s.is_empty())
    }

    /// Значение `Accept-Language` (`HttpUtil::GenerateAcceptLanguageHeader`, `http_util.cc:886`): пустые части
    /// выбрасываются без шага веса, пробелы и `_` остаются.
    pub fn accept_language(&self) -> Option<String> {
        if self.accept_language.is_empty() {
            return None;
        }
        let part = |(i, l): (usize, &str)| if i == 0 { l.to_string() } else { format!("{l};q=0.{}", 10usize.saturating_sub(i).max(1)) };
        Some(self.accept_language.split(',').filter(|l| !l.is_empty()).enumerate().map(part).collect::<Vec<_>>().join(","))
    }

    /// `navigator.languages` (Blink `ParseAndSanitize`, `navigator_language.cc:15`): без пробелов по краям, `_` третьим
    /// знаком — `-`; от одних запятых остаётся `ui`, локаль браузера (`DefaultLanguage`, `locale.ui` профиля).
    pub fn languages(&self, ui: &str) -> Option<Vec<String>> {
        if self.accept_language.is_empty() {
            return None;
        }
        let clean = |l: &str| {
            let l = l.trim();
            match l.char_indices().nth(2) {
                Some((i, '_')) => format!("{}-{}", &l[..i], &l[i + 1..]),
                _ => l.to_string(),
            }
        };
        let list: Vec<String> = self.accept_language.split(',').filter(|l| !l.is_empty()).map(clean).collect();
        Some(if list.is_empty() { vec![ui.to_string()] } else { list })
    }

    /// Метаданные `userAgentData`; `None` — профиля. Свой `user_agent` без метаданных — пустые.
    pub fn ua_data(&self) -> Option<UaData> {
        self.user_agent().map(|_| self.metadata.clone().unwrap_or_default())
    }

    /// Что из команды получает новый выделенный воркер: UA и метаданные; язык и платформа у него — профиля.
    pub fn for_worker(&self) -> Option<AgentOverride> {
        self.user_agent().map(|ua| AgentOverride { user_agent: ua.to_string(), metadata: self.metadata.clone(), ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(l: &str) -> AgentOverride {
        AgentOverride { accept_language: l.into(), ..Default::default() }
    }

    /// Съёмка Chrome 157: `navigator.languages` и заголовок одной и той же команды.
    #[test]
    fn languages_and_header_as_in_chrome() {
        let a = lang("sr_Latn_RS,fil_PH,,x_y,_a, en_US ");
        assert_eq!(a.accept_language().unwrap(), "sr_Latn_RS,fil_PH;q=0.9,x_y;q=0.8,_a;q=0.7, en_US ;q=0.6");
        assert_eq!(a.languages("ru").unwrap(), ["sr-Latn_RS", "fil_PH", "x_y", "_a", "en-US"]);
        let many = lang("a,b,c,d,e,f,g,h,i,j,k,l").accept_language().unwrap();
        assert!(many.ends_with("i;q=0.2,j;q=0.1,k;q=0.1,l;q=0.1"), "{many}");
        assert_eq!((lang("").accept_language(), lang("").languages("ru")), (None, None));
    }

    /// Одни запятые — команда есть, языков в ней нет (`ParseAndSanitize`, `GenerateAcceptLanguageHeader`).
    #[test]
    fn commas_alone_leave_the_ui_language_and_an_empty_header() {
        for l in [",", ",,,"] {
            assert_eq!((lang(l).accept_language().as_deref(), lang(l).languages("ru").unwrap()), (Some(""), vec!["ru".to_string()]), "{l}");
        }
        assert_eq!(lang(" ").languages("ru").unwrap(), [""]);
    }

    /// Свой UA без метаданных — `userAgentData` пустой, язык и платформа без UA метаданных не трогают.
    #[test]
    fn metadata_follow_the_user_agent() {
        let ua = AgentOverride { user_agent: "Mozilla/5.0 (X) A/1".into(), ..Default::default() };
        assert_eq!(ua.ua_data(), Some(UaData::default()));
        assert_eq!(ua.app_version(), Some("5.0 (X) A/1"));
        let other = AgentOverride { platform: "P".into(), ..lang("de") };
        assert_eq!((other.ua_data(), other.user_agent(), other.platform()), (None, None, Some("P")));
        assert!(!other.is_empty() && AgentOverride::default().is_empty());
    }

    /// Воркер получает UA и метаданные, но не язык и платформу; без UA — ничего.
    #[test]
    fn worker_takes_only_the_user_agent() {
        let metadata = Some(UaData { platform: "Android".into(), ..Default::default() });
        let a = AgentOverride { user_agent: "U/1".into(), platform: "P".into(), metadata, ..lang("de") };
        let w = a.for_worker().unwrap();
        assert_eq!((w.user_agent(), w.platform(), w.languages("ru"), w.metadata == a.metadata), (Some("U/1"), None, None, true));
        assert_eq!(lang("de").for_worker(), None);
    }
}
