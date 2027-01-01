//! Источник записи консоли страницы: Blink `mojom::ConsoleMessageSource`
//! (`third_party/blink/public/mojom/devtools/console_message.mojom`) в именах CDP
//! `Log.LogEntry.source` (`devtools_protocol/domains/Log.pdl`).

/// Источник записи консоли. [`ConsoleSource::ConsoleApi`] — вызов `console.*` страницы (CDP
/// `Runtime.consoleAPICalled`); прочие — сообщения самого браузера (CDP `Log.entryAdded`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConsoleSource {
    /// `console.*` страницы (Blink `kConsoleApi`).
    #[default]
    ConsoleApi,
    Xml,
    Javascript,
    Network,
    Storage,
    /// Есть в `Log.LogEntry.source`, в `mojom::ConsoleMessageSource` 157 — нет.
    Appcache,
    Rendering,
    Security,
    Deprecation,
    Worker,
    Violation,
    Intervention,
    Recommendation,
    Other,
}

impl ConsoleSource {
    /// Имя CDP `Log.LogEntry.source`; у [`ConsoleSource::ConsoleApi`] — `None` (запись идёт
    /// `Runtime.consoleAPICalled`).
    pub const fn log_name(self) -> Option<&'static str> {
        use ConsoleSource::*;
        Some(match self {
            ConsoleApi => return None,
            Xml => "xml",
            Javascript => "javascript",
            Network => "network",
            Storage => "storage",
            Appcache => "appcache",
            Rendering => "rendering",
            Security => "security",
            Deprecation => "deprecation",
            Worker => "worker",
            Violation => "violation",
            Intervention => "intervention",
            Recommendation => "recommendation",
            Other => "other",
        })
    }
}
