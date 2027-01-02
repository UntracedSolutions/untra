//! Рукописные типы CDP для реализованных методов (долг: генерация из `.pdl`, ADR 055 п. 6).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Цель, как её отдаёт `Backend`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TargetInfo {
    pub id: String,
    /// `page`, `service_worker`, …
    pub kind: String,
    pub title: String,
    pub url: String,
    /// Цель, открывшая эту (`openerId`; `canAccessOpener` — когда он есть).
    pub opener_id: Option<String>,
    /// `canAccessOpener`: у `noopener`-цели `opener_id` есть, а доступа нет.
    pub can_access_opener: bool,
    /// Контекст цели; `None` — умолчательный из `Config`.
    pub browser_context_id: Option<String>,
}

/// Метод события [`TargetInfo::changed`].
pub(crate) const TARGET_INFO_CHANGED: &str = "Target.targetInfoChanged";

impl TargetInfo {
    /// Смена адреса или заголовка цели как событие для [`PageReply::after`] и [`crate::Hub::page`]: на своём месте среди
    /// событий страницы. `attached` ставит шина.
    pub fn changed(&self) -> (String, Value) {
        (TARGET_INFO_CHANGED.into(), json!(self))
    }
}

/// Значения `/json/version` и `Browser.getVersion`: из профиля, у крейта своих нет.
#[derive(Debug, Clone)]
pub struct Config {
    /// Например `Chrome/157.0.8103.78`.
    pub product: String,
    pub user_agent: String,
    /// `File-Path-Style` из `/json/version`: `posix` или `windows` (по ОС профиля).
    pub file_path_style: String,
    pub v8_version: String,
    /// Например `537.36 (@<хеш>)`.
    pub webkit_version: String,
    /// Ревизия для `Browser.getVersion` (`@<хеш>`).
    pub revision: String,
    /// Часть пути `/devtools/browser/<id>`; задаёт вызывающий (не случайная).
    pub browser_id: String,
    /// `browserContextId` умолчательного контекста.
    pub browser_context_id: String,
}

/// Ошибка CDP: `code`, `message`, `data`.
#[derive(Debug, Clone, PartialEq)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
    pub data: Option<String>,
}

impl CdpError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        CdpError { code, message: message.into(), data: None }
    }
    pub fn not_found(method: &str) -> Self {
        Self::new(-32601, format!("'{method}' wasn't found"))
    }
    pub fn invalid_params(data: impl Into<String>) -> Self {
        CdpError { code: -32602, message: "Invalid parameters".into(), data: Some(data.into()) }
    }
    pub fn server(message: impl Into<String>) -> Self {
        Self::new(-32000, message)
    }
    pub(crate) fn to_json(&self) -> Value {
        match &self.data {
            Some(d) => json!({"code": self.code, "message": self.message, "data": d}),
            None => json!({"code": self.code, "message": self.message}),
        }
    }
}

/// Ответ страницы на команду сессии: результат и события, которые уходят этой же сессии до ответа
/// (так Chrome шлёт `Runtime.executionContextCreated` на `Runtime.enable`).
#[derive(Debug, Clone, Default)]
pub struct PageReply {
    pub result: Value,
    pub events: Vec<(String, Value)>,
    /// События цели, которые уходят после ответа (как `Page.loadEventFired` у Chrome после ответа на `Page.navigate`):
    /// публикуются в `Hub` и доходят до всех соединений с этой целью, с обычной фильтрацией по включённым доменам.
    pub after: Vec<(String, Value)>,
    /// Отпускается (`Drop`), когда ответ записан в сокет или отправлять его некому: то, что страница делает по ответу
    /// клиента, не обгоняет сам ответ (у Chrome он уходит в том же шаге потока UI, что и разрешение странице).
    pub until_sent: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
    /// Ответ отложен: `result` не читается, ответом клиенту станет [`crate::TargetEvent::Reply`] с номером команды
    /// ([`Backend::page_session_command_later`]); до него команда очередь сессии не держит.
    pub later: bool,
}

/// Цели, страницы и их команды; реализует вызывающий (над `untra-page`).
pub trait Backend: Send + Sync {
    fn targets(&self) -> Vec<TargetInfo>;
    /// Новая страница в контексте `browser_context_id` (`Target.createTarget`; `None` — умолчательный).
    fn create_page(&self, url: &str, browser_context_id: Option<&str>) -> Result<TargetInfo, String>;
    fn close_page(&self, id: &str) -> bool;
    /// Команда страничного домена в сессии цели. Умолчание — домена нет.
    fn page_command(&self, _target: &str, method: &str, _params: &Value) -> Result<Value, CdpError> {
        Err(CdpError::not_found(method))
    }
    /// Команда уровня браузера, которой нет в самом крейте (`Target.createBrowserContext`, `Browser.setDownloadBehavior`
    /// с загрузками, …). Умолчание — метода нет.
    fn browser_command(&self, method: &str, _params: &Value) -> Result<Value, CdpError> {
        Err(CdpError::not_found(method))
    }
    /// `browser_command` с идентификатором соединения (то же, что в `connection_closed`): так бэкенд связывает
    /// `Target.createBrowserContext {disposeOnDetach}` с соединением. Умолчание — `browser_command`.
    fn browser_command_in(&self, _connection: u64, method: &str, params: &Value) -> Result<Value, CdpError> {
        self.browser_command(method, params)
    }
    /// Контексты, созданные `Target.createBrowserContext` и ещё не закрытые, без умолчательного: `Target.getBrowserContexts`
    /// и проверка `browserContextId` в командах, на которые крейт отвечает сам (`Browser.setDownloadBehavior`).
    /// Умолчание — ни одного (есть только умолчательный).
    fn browser_contexts(&self) -> Vec<String> {
        Vec::new()
    }
    /// Соединение закрыто (после `session_closed` его сессий): бэкенд удаляет контексты с `disposeOnDetach` этого соединения.
    fn connection_closed(&self, _connection: u64) {}
    /// Сессия присоединена с `waitForDebuggerOnStart` (`waitingForDebugger: true`): цель стоит на паузе до `session_resumed`
    /// (`Runtime.runIfWaitingForDebugger`) или `session_closed`, чтобы init-скрипты сессии успели до первого документа. Все
    /// такие сессии новой цели известны, когда отпущено `told` из [`crate::Hub::announce`].
    fn session_paused(&self, _session: &str, _target: &str) {}
    /// `Runtime.runIfWaitingForDebugger` в сессии, стоявшей на паузе.
    fn session_resumed(&self, _session: &str, _target: &str) {}
    /// Сессия открыта (`Target.attachToTarget`, автоприсоединение, соединение `/devtools/page/<id>`: `session` пуст).
    fn session_opened(&self, _session: &str, _target: &str) {}
    /// Сессия закрыта: `Target.detachFromTarget`, уничтожение цели или обрыв соединения. Бэкенд снимает всё, что
    /// сессия поставила (init-скрипты, привязки, включённые домены): у Chrome это разбор агентов сессии. Оборванной во время
    /// браузерной команды приходит дважды: сразу и по её окончании (за это время могли кончиться начатые команды сессии).
    fn session_closed(&self, _session: &str, _target: &str) {}
    /// Команда сессии с её идентификатором; умолчание — `page_session_command`.
    fn page_session_command_in(&self, _session: &str, target: &str, method: &str, params: &Value) -> Result<PageReply, CdpError> {
        self.page_session_command(target, method, params)
    }
    /// Команда сессии с номером `token` (в процессе не повторяется): ответ можно отложить ([`PageReply::later`]).
    /// Умолчание — ответ сразу.
    fn page_session_command_later(&self, session: &str, target: &str, method: &str, params: &Value, _token: u64) -> Result<PageReply, CdpError> {
        self.page_session_command_in(session, target, method, params)
    }
    /// Команда сессии цели пришла, но может ещё ждать очереди сессии: прерывающая начатую навигацию действует уже сейчас.
    /// Возвращённое живёт, пока команда ждёт. Вызывается с потока соединения — не блокировать. Умолчание — ничего.
    fn page_command_arrived(&self, _target: &str, _method: &str, _params: &Value) -> Option<std::sync::Arc<dyn std::any::Any + Send + Sync>> {
        None
    }
    /// Очередь команды, о приходе которой говорил [`Self::page_command_arrived`] (`arrived` — его значение), дошла; сейчас
    /// она начнётся. `false` — всё, что она делает, уже сделано при приходе, а после неё пришла навигация, которую она
    /// трогать не вправе: ответ — успех без исполнения. Не блокировать. Умолчание — исполнять.
    fn page_command_starts(&self, _session: &str, _target: &str, _method: &str, _params: &Value, _arrived: std::sync::Arc<dyn std::any::Any + Send + Sync>) -> bool {
        true
    }
    /// Команда `method` сама называет место включения событий сессии среди событий цели
    /// ([`crate::TargetEvent::Enabled`]): события цели до её ответа не задерживаются. Умолчание — нет.
    fn marks_enable(&self, _method: &str) -> bool {
        false
    }
    /// О каждой исчезнувшей цели шина сообщает [`crate::TargetEvent::Destroyed`]: команда, оборванная закрытием, остаётся
    /// без ответа, вместо него — отсоединение. `false` — не сообщает: ответом будет ошибка команды.
    fn announces_closed_targets(&self) -> bool {
        true
    }
    /// То же с событиями для запросившей сессии; умолчание — `page_command` без событий.
    fn page_session_command(&self, target: &str, method: &str, params: &Value) -> Result<PageReply, CdpError> {
        self.page_command(target, method, params).map(|result| PageReply { result, ..Default::default() })
    }
}

#[derive(Deserialize)]
pub(crate) struct Request {
    pub id: Option<i64>,
    pub method: Option<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
}
