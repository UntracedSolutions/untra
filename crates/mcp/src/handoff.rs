//! Передача проверки человеку (`untra mcp --handoff`): порт к потоку страницы для окна просмотра и
//! точка расширения, за которой живёт само окно (крейт `cli` + `cdp`). Обхода проверок нет: человек проходит их сам.

use std::sync::Arc;
use std::time::Duration;

use crate::session::{Op, Out, Pages};

/// Срок одной команды окна просмотра на потоке страницы.
const REMOTE_DEADLINE: Duration = Duration::from_secs(30);

/// Окно просмотра вкладки: адрес страницы для человека и идентификатор цели CDP (как в `/json/list`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffLink {
    pub url: String,
    pub target_id: String,
}

/// Слой окна просмотра; вкладка — `TabInfo::id` (MCP).
pub trait Handoff: Send + Sync {
    /// Вкладке нужен человек: открыть окно (новый токен) и дать ссылку; `None` — окно недоступно.
    fn open(&self, tab: u32) -> Option<HandoffLink>;
    /// Ждёт «Готово» от человека не дольше `timeout`; `true` — нажато. После этого окно закрыто.
    fn wait(&self, tab: u32, timeout: Duration) -> bool;
    /// Куки живут на диске только с `--session`: без него предупреждение для агента.
    fn persistent(&self) -> bool;
}

/// Выход на поток страницы сессии MCP: команды CDP окна просмотра идут в той же очереди, что задания агента.
#[derive(Clone)]
pub struct PageLink(pub(crate) Arc<Pages>);

impl PageLink {
    /// Команда CDP на странице сессии; ошибка — текст.
    pub fn command(&self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        match self.0.call_blocking(Op::Remote(method.to_string(), params.clone()), REMOTE_DEADLINE)? {
            Out::Value(v) => Ok(v),
            _ => Err("internal error: unexpected page reply".into()),
        }
    }
}

/// Служебная команда `PageBackend::remote_command`: препятствие, требующее человека, на текущем документе
/// (`{"kind": ..}` или `null`). Классификатор один — `untra_net::obstacle`, как у `Navigated.obstacle`.
pub const DOCUMENT_OBSTACLE: &str = "Untra.documentObstacle";
