//! Связь с верхним уровнем (`fetch`, ADR 025): окружение документа для `Request` и `Response`
//! и обмен простыми данными — запрос как данные ([`RequestData`]), ответ из данных
//! ([`build_response`]). Сетевого вызова и `Window.fetch` здесь нет.

use crate::body::Body;
use crate::streams::OsFamily;
use crate::{Guard, Headers, Response};
use std::cell::RefCell;
use std::rc::Rc;
use untra_bindings::{Platform, ReferrerPolicy, RequestCache, RequestCredentials, RequestMode, RequestRedirect, ResponseType};
use untra_js::{Error, Fallible, Gc, Scope};

/// Окружение, которое знает только документ (`untra-dom`): базовый URL текущего глобального
/// объекта (HTML «API base URL»), по нему разбираются относительные URL и сравнивается
/// происхождение `referrer`. Ставится один раз на поток — [`set_environment`]; без него
/// относительные URL не разбираются (`Failed to parse URL from …`), `referrer` — `about:client`.
pub trait Environment {
    fn base_url(&self, cx: &mut Scope<'_, '_>) -> Option<url::Url>;

    /// Сериализованное происхождение контекста (`GetExecutionContext()->GetSecurityOrigin()`):
    /// `null` для непрозрачного (`about:blank` без родителя, `srcdoc`, sandbox без `allow-same-origin`,
    /// `data:`). Реализация по умолчанию — происхождение базового URL (не учитывает `<base href>`,
    /// sandbox и наследование): встраиватель переопределяет.
    fn security_origin(&self, cx: &mut Scope<'_, '_>) -> Option<String> {
        self.base_url(cx).map(|b| untra_url::url_utils::origin(&untra_url::Url::parse(b.as_str())))
    }

    /// ОС профиля текущего глобального объекта (`endings: "native"` у `Blob`). Реализация по
    /// умолчанию — платформа без профиля ([`host_os`]): встраиватель переопределяет.
    fn os_family(&self, _cx: &mut Scope<'_, '_>) -> OsFamily {
        host_os()
    }
}

/// ОС без профиля — по `Platform::host()` (на Mac — Windows, ADR 148).
fn host_os() -> OsFamily {
    if Platform::host() == Platform::Win { OsFamily::Windows } else { OsFamily::Linux }
}

thread_local! {
    static ENVIRONMENT: RefCell<Option<Rc<dyn Environment>>> = const { RefCell::new(None) };
}

/// Окружение для `Request`, `Response.redirect` на этом потоке (поток — один изолят и его страницы).
pub fn set_environment(env: Rc<dyn Environment>) {
    ENVIRONMENT.with(|e| *e.borrow_mut() = Some(env));
}

/// ОС текущего глобального объекта; нет окружения — [`host_os`].
pub(crate) fn os_family(cx: &mut Scope<'_, '_>) -> OsFamily {
    let env = ENVIRONMENT.with(|e| e.borrow().clone());
    env.map_or_else(host_os, |e| e.os_family(cx))
}

/// Базовый URL текущего глобального объекта.
pub(crate) fn base_url(cx: &mut Scope<'_, '_>) -> Option<url::Url> {
    let env = ENVIRONMENT.with(|e| e.borrow().clone())?;
    env.base_url(cx)
}

/// Происхождение текущего контекста; нет окружения или пустое — `null`.
pub(crate) fn security_origin(cx: &mut Scope<'_, '_>) -> String {
    let env = ENVIRONMENT.with(|e| e.borrow().clone());
    env.and_then(|e| e.security_origin(cx)).filter(|o| !o.is_empty()).unwrap_or_else(|| "null".into())
}

/// Базовый URL как `untra_url::Url`; нет окружения — null-URL (`KURL()`).
pub(crate) fn base_kurl(cx: &mut Scope<'_, '_>) -> untra_url::Url {
    base_url(cx).map_or_else(untra_url::Url::null, |b| untra_url::Url::parse(b.as_str()))
}

/// Разбор URL `input` относительно базового: `KURL(base_url, input)`; `None` — не разобрался.
pub(crate) fn parse_url(cx: &mut Scope<'_, '_>, input: &str) -> Option<untra_url::Url> {
    let u = untra_url::Url::join(&base_kurl(cx), input);
    u.is_valid().then_some(u)
}

/// Запрос как простые данные (Fetch «request» для сетевого вызова).
#[derive(Clone, Debug)]
pub struct RequestData {
    pub url: String,
    pub method: String,
    /// Заголовки: строчные имена, порядок добавления.
    pub headers: Vec<(String, String)>,
    /// Тело; `None` — «null body».
    pub body: Option<Vec<u8>>,
    pub mode: RequestMode,
    pub credentials: RequestCredentials,
    pub cache: RequestCache,
    pub redirect: RequestRedirect,
    /// `about:client`, пустая строка или URL.
    pub referrer: String,
    pub referrer_policy: ReferrerPolicy,
    pub integrity: String,
    pub keepalive: bool,
}

/// Ответ как простые данные для `build_response`.
#[derive(Clone, Debug)]
pub struct ResponseData {
    pub status: u16,
    pub status_text: String,
    /// Заголовки как пришли (для `cors` — уже без не открытых страницей).
    pub headers: Vec<(String, String)>,
    /// Тело; `None` — «null body».
    pub body: Option<Vec<u8>>,
    /// URL ответа (последний в цепочке), `Response.url`.
    pub url: String,
    pub redirected: bool,
    /// `basic`, `cors`, `opaque`, `opaqueredirect`, `error`, `default`.
    pub kind: ResponseType,
}

/// Fetch «response» → `Response` страницы: охранник `immutable`; фильтр по типу — `error` и
/// `opaque`/`opaqueredirect`: статус 0, пустые статусная строка, заголовки и тело (у `error` —
/// тип `error`); `basic`: без `set-cookie` и `set-cookie2`.
pub fn build_response<'s>(cx: &mut Scope<'s, '_>, data: ResponseData) -> Fallible<Gc<'s, Response>> {
    let hidden = matches!(data.kind, ResponseType::Error | ResponseType::Opaque | ResponseType::Opaqueredirect);
    let (status, status_text, headers, body, url) = if hidden {
        // У `opaqueredirect` список URL сохраняется (Fetch «opaque-redirect filtered response»).
        let url = if data.kind == ResponseType::Opaqueredirect {
            data.url
        } else {
            String::new()
        };
        (0, String::new(), Vec::new(), None, url)
    } else {
        let h = data
            .headers
            .into_iter()
            .filter(|(n, _)| data.kind != ResponseType::Basic || !n.eq_ignore_ascii_case("set-cookie") && !n.eq_ignore_ascii_case("set-cookie2"))
            .collect();
        (data.status, data.status_text, h, data.body, data.url)
    };
    if !hidden && !(200..=599).contains(&status) {
        return Err(Error::Range(format!("The status provided ({status}) is outside the range [200, 599].")));
    }
    let headers = Headers::from_network(cx, Guard::Immutable, headers);
    let body = Body { data: body.map(Into::into), used: false, streamed: false };
    Ok(Response::assemble(cx, headers, status, status_text, data.kind, url, data.redirected, body))
}
