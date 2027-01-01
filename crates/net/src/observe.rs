//! Наблюдатель запроса ([`crate::Client::fetch_observed`]): что клиент отправил и получил на каждом звене
//! цепочки, по мере событий. Поведения запроса не меняет; без наблюдателя ничего не собирается.

use crate::Transfer;
use std::sync::Arc;

/// Ответ звена: перенаправление или итоговый, до чтения тела.
#[derive(Clone, Copy, Debug)]
pub struct Received<'a> {
    pub status: u16,
    pub status_text: &'a str,
    /// `HTTP/1.1`, `HTTP/2.0`.
    pub version: &'a str,
    /// Строки ответа в порядке и регистре провода; HTTP/2 — имена строчные, повторы имени подряд.
    pub headers: &'a [(String, String)],
    pub from_cache: bool,
    pub transfer: &'a Transfer,
}

/// Вызовы — с потоков сети; дольше записи в память не занимать.
pub trait Observer: Send + Sync {
    /// Начинается звено: первое, следующее после перенаправления или перезапуск цепочки с начала
    /// (`Critical-CH`): ответ прежнего звена отброшен, но в [`Observer::received`] был.
    fn hop(&self, method: &str, url: &str, has_body: bool);

    /// Заголовки запроса, как они записаны в соединение: порядок и регистр провода; HTTP/2 —
    /// с псевдозаголовками впереди, `cookie` — одним полем (на крошки его режет HPACK, RFC 9113, 8.2.3). Повтор того же звена (401, 407, 421) — ещё один вызов. Значение `Proxy-Authorization` закрыто: `Basic ***`.
    fn sent(&self, headers: Vec<(String, String)>);

    fn received(&self, r: Received<'_>);

    /// Перед звеном уходит CORS-preflight на `url`: наблюдатель отдельного запроса `OPTIONS`; `None` —
    /// он не нужен. Тело ответа не читается; исход — [`Observer::end`], без него — запрос брошен.
    fn preflight(&self, url: &str) -> Option<Arc<dyn Observer>>;

    /// Исход предварительного запроса; `error` — ответа нет.
    fn end(&self, error: Option<&str>);
}

pub(crate) type Observed = Option<Arc<dyn Observer>>;
