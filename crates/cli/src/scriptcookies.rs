//! `cookieStore` страницы ([`untra_page::ScriptCookies`]) поверх `untra_net::Client`: общее у загрузчика в том же процессе
//! (`netloader::NetCookies`) и у брокера, который отвечает движку (`broker.rs`). Правила и уведомления — в `untra-net`,
//! здесь — перевод типов.

use std::sync::Arc;

use untra_net::cookies::{self as net, CookieDetails, CookieSubscription, ScriptCookieWrite};
use untra_net::{Client, DocumentScope};
use untra_page::{CookieChange, CookieChangeCause, ScriptCookie, ScriptSameSite, ScriptSetCookie, Url};

/// Cookies, видимые скрипту документа `url` в месте `scope`; `name` — только с этим именем.
pub(crate) fn list(
    client: &Client,
    url: &Url,
    scope: &DocumentScope,
    name: Option<&str>,
    done: impl FnOnce(Vec<ScriptCookie>) + Send + 'static,
) {
    client.script_cookies(url, scope, name, move |found| {
        done(found.into_iter().map(|c| script_cookie(c, true)).collect());
    });
}

/// Запись скрипта документа; диск сессии — потом, на потоках `handle`: `done` его не ждёт.
pub(crate) fn set(
    client: &Arc<Client>,
    handle: &tokio::runtime::Handle,
    url: &Url,
    scope: &DocumentScope,
    cookie: ScriptSetCookie,
    done: impl FnOnce(bool) + Send + 'static,
) {
    let ScriptSetCookie { name, value, domain, path, expires, same_site, partitioned } = cookie;
    let same_site = match same_site {
        ScriptSameSite::Strict => "Strict",
        ScriptSameSite::Lax => "Lax",
        ScriptSameSite::None => "None",
    };
    let write = ScriptCookieWrite { name, value, domain, path, expires, same_site: same_site.into(), partitioned };
    client.set_script_cookie(url, scope, write, done);
    let client = client.clone();
    handle.spawn_blocking(move || client.save_dirty_cookies());
}

/// Подписка документа на изменения cookies, видимых его скрипту.
pub(crate) fn watch(
    client: &Client,
    url: &Url,
    scope: &DocumentScope,
    on_change: impl Fn(CookieChange) + Send + Sync + 'static,
) -> CookieSubscription {
    client.watch_script_cookies(url, scope, move |c| on_change(script_change(c)))
}

fn script_change(change: net::CookieChange) -> CookieChange {
    let cause = match change.cause {
        net::CookieChangeCause::Inserted => CookieChangeCause::Inserted,
        net::CookieChangeCause::InsertedNoValueChangeOverwrite => CookieChangeCause::InsertedNoValueChangeOverwrite,
        net::CookieChangeCause::InsertedNoChangeOverwrite => CookieChangeCause::InsertedNoChangeOverwrite,
        net::CookieChangeCause::Explicit => CookieChangeCause::Explicit,
        net::CookieChangeCause::Overwrite => CookieChangeCause::Overwrite,
        net::CookieChangeCause::Expired => CookieChangeCause::Expired,
        net::CookieChangeCause::Evicted => CookieChangeCause::Evicted,
        net::CookieChangeCause::ExpiredOverwrite => CookieChangeCause::ExpiredOverwrite,
    };
    CookieChange { cookie: script_cookie(change.cookie, change.cause.is_insertion()), cause }
}

/// `present` — cookie есть в хранилище: действующий `SameSite` (без атрибута — `Lax`) Chrome считает только у таких, у
/// удалённой он не определён.
fn script_cookie(c: CookieDetails, present: bool) -> ScriptCookie {
    let same_site = match c.info.same_site.as_str() {
        _ if c.same_site_unspecified => None,
        "Strict" => Some(ScriptSameSite::Strict),
        "Lax" => Some(ScriptSameSite::Lax),
        "None" => Some(ScriptSameSite::None),
        _ => None,
    };
    let domain = c.domain();
    let expires = c.info.expires.map(|s| s.saturating_mul(1_000_000).saturating_add(i64::from(c.expires_fraction_us)));
    ScriptCookie {
        name: c.info.name,
        value: c.info.value,
        domain,
        path: c.info.path,
        expires,
        secure: c.info.secure,
        same_site,
        effective_same_site: present.then(|| same_site.unwrap_or(ScriptSameSite::Lax)),
        partitioned: c.partition_key.is_some(),
    }
}
