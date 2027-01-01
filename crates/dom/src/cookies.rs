//! Cookies документа (ADR 029): узкий синхронный интерфейс к хранилищу cookies
//! сессии для `document.cookie`. Хранилище общее с сетью (Set-Cookie ответов и
//! Cookie запросов) и живёт у того, кто его реализует (у `untra run` —
//! `untra-cli` поверх `untra_net::Client`; позже — брокер, ADR 008); страница
//! его не видит иначе как через этот трейт (переехал из `untra-page`, ADR 029 п. 2). Только данные:
//! URL и строки.

use url::Url;

/// Хранилище cookies для `document.cookie`. Вызовы синхронны (как у Chrome:
/// геттер и сеттер `document.cookie` не ждут цикла событий) и потокобезопасны
/// относительно сети: запись из скрипта и `Set-Cookie` ответа не теряют друг
/// друга.
pub trait CookieStore: Send + Sync {
    /// Геттер `document.cookie` для документа с URL cookies `url` (URL его создания): cookies, видимые
    /// скрипту (без `HttpOnly`; `Secure` — только в безопасном контексте), в
    /// порядке Chrome, через `; `; нет — пустая строка. Не http(s) — пусто.
    fn cookies_for_document(&self, url: &Url) -> String;

    /// Сеттер `document.cookie`: одна строка cookie по правилам Chrome для
    /// скрипта (отказ — молча: `HttpOnly`, `Secure` и префиксы `__Secure-`/
    /// `__Host-` не по правилам, управляющие символы, имя и значение больше
    /// 4096 байт, чужой домен, перезапись `HttpOnly`-cookie, не http(s)).
    fn set_from_document(&self, url: &Url, cookie: &str);

    /// То же хранилище для документов кадра (Blink `CookieJar`: «site for cookies» и раздел — по
    /// предкам документа). `ancestors` — происхождения предков (ASCII, непрозрачное — `null`) от
    /// родителя до верхнего уровня. `None` — хранилище место документа не различает.
    fn in_frame(&self, ancestors: Vec<String>) -> Option<std::sync::Arc<dyn CookieStore>> {
        let _ = ancestors;
        None
    }

    /// Регистрируемый домен хоста `host` (не IP и не пустого) по реестру общих суффиксов сети
    /// (Chromium `GetDomainAndRegistry` с частными реестрами; публичный суффикс — `None`). Без
    /// реестра — `None`: проверки «тот же сайт» не проходят.
    fn registrable_domain(&self, host: &str) -> Option<String> {
        let _ = host;
        None
    }

    /// Доступ Cookie Store API (`cookieStore`) к тому же хранилищу. `None` — хранилище его не
    /// умеет: методы `cookieStore` отвечают `InvalidStateError`, подписки нет.
    fn script_cookies(&self) -> Option<&dyn ScriptCookies> {
        None
    }
}

/// Асинхронный доступ Cookie Store API к хранилищу cookies (Chromium `RestrictedCookieManager`:
/// `GetAllForUrl`, `SetCanonicalCookie`, `AddChangeListener`). `url` — URL cookies документа.
///
/// Ни один метод не ждёт исполнения: ответ и уведомления приходят с любого потока, хоть до
/// возврата. Порядок — как у одного канала Mojo: операции одного документа исполняются в порядке
/// вызова, а `done` записи зовётся раньше уведомления подписчиков о ней. Отброшенный без вызова
/// `done` оставляет промис страницы без ответа (разрыв канала).
pub trait ScriptCookies: Send + Sync {
    /// Видимые скрипту cookies `url` (без `HttpOnly`) в порядке `document.cookie`; `name` —
    /// только с этим именем (точное совпадение; пустая строка — безымянные).
    fn list(&self, url: &Url, name: Option<String>, done: Box<dyn FnOnce(Vec<ScriptCookie>) + Send>);

    /// Запись по правилам `CanonicalCookie::CreateSanitizedCookie` и хранилища для скрипта;
    /// `done(false)` — отказ. Удаление — запись с прошедшим сроком.
    fn set(&self, url: &Url, cookie: ScriptSetCookie, done: Box<dyn FnOnce(bool) + Send>);

    /// Подписка на изменения cookies, видимых скрипту по `url`, кем бы они ни были сделаны;
    /// снимается, когда возвращённая ручка отброшена.
    fn subscribe(&self, url: &Url, on_change: Box<dyn Fn(CookieChange) + Send + Sync>) -> Box<dyn Send>;
}

/// `net::CookieSameSite` без `UNSPECIFIED`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptSameSite {
    Strict,
    Lax,
    None,
}

/// Cookie хранилища для скрипта (`net::CanonicalCookie` и `CookieAccessResult`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptCookie {
    pub name: String,
    pub value: String,
    /// `CanonicalCookie::Domain()`: с ведущей точкой — cookie домена, без неё — только хоста.
    pub domain: String,
    pub path: String,
    /// Срок, микросекунды от эпохи Unix; `None` — cookie сессии.
    pub expires: Option<i64>,
    pub secure: bool,
    /// Объявленный `SameSite`; `None` — не указан.
    pub same_site: Option<ScriptSameSite>,
    /// `CookieAccessResult::effective_same_site` (без `SameSite` — `Lax`); `None` — не определён.
    pub effective_same_site: Option<ScriptSameSite>,
    pub partitioned: bool,
}

/// Запись Cookie Store API (`RestrictedCanonicalCookieParams`): всегда `Secure`, никогда не
/// `HttpOnly`, приоритет средний.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptSetCookie {
    pub name: String,
    pub value: String,
    /// Домен строчными с ведущей точкой; пусто — cookie хоста.
    pub domain: String,
    /// Путь с `/` на конце; пусто — путь по умолчанию от `url`.
    pub path: String,
    /// Срок, микросекунды от эпохи Unix (`i64::MIN` — `base::Time::Min()`); `None` — cookie сессии.
    pub expires: Option<i64>,
    pub same_site: ScriptSameSite,
    pub partitioned: bool,
}

/// Изменение хранилища (`network::mojom::CookieChangeInfo`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieChange {
    pub cookie: ScriptCookie,
    pub cause: CookieChangeCause,
}

/// `network::mojom::CookieChangeCause`. Замена cookie — `Overwrite` (прежняя) и вставка (новая).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieChangeCause {
    Inserted,
    /// Вставка вместо cookie с тем же значением, но другими свойствами.
    InsertedNoValueChangeOverwrite,
    /// Вставка вместо cookie без наблюдаемых отличий.
    InsertedNoChangeOverwrite,
    Explicit,
    UnknownDeletion,
    Overwrite,
    Expired,
    Evicted,
    /// Замена cookie записью с прошедшим сроком (удаление скриптом).
    ExpiredOverwrite,
}
