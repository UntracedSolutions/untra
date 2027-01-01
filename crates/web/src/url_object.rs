//! `URL` (URL Standard §6.1, Blink `url.cc`) поверх `untra_url` (`KURL` и `UrlUtils`
//! Chrome 157): разбор, сеттеры (недопустимое значение молча игнорируется), один объект
//! `searchParams`, связанный с URL в обе стороны.

use crate::search_params::UrlSearchParams;
use untra_bindings::{DomTypes, URLMethods};
use untra_js::{Error, Fallible, Gc, GcCell, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_url::{Url as Kurl, url_utils};

#[derive(Trace)]
pub struct Url {
    wrapper: WrapperSlot,
    /// `URL::url_`: всегда валидный.
    #[no_trace]
    url: GcCell<Kurl>,
    /// `searchParams` ([SameObject]); создаётся при первом чтении.
    params: Member<UrlSearchParams>,
}

impl Wrappable for Url {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "URL"
    }
}

/// `KURL(base)`: база задана, но не разобралась — `Err`.
fn base_url(base: Option<&str>) -> Result<Kurl, ()> {
    match base {
        None => Ok(Kurl::null()),
        Some(b) => {
            let b = Kurl::parse(b);
            if b.is_valid() { Ok(b) } else { Err(()) }
        }
    }
}

/// `URL::parse`/`canParse`: `KURL(base_url, input)`, `None` — база или URL не разобрались.
fn parse_with_base(input: &str, base: Option<&str>) -> Option<Kurl> {
    let u = Kurl::join(&base_url(base).ok()?, input);
    u.is_valid().then_some(u)
}

impl Url {
    fn new<'s>(cx: &mut Scope<'s, '_>, url: Kurl) -> Gc<'s, Url> {
        Gc::new(
            cx,
            Url {
                wrapper: WrapperSlot::new(),
                url: GcCell::new(url),
                params: Member::empty(),
            },
        )
    }

    /// `URLSearchParams::RunUpdateSteps` → `UrlUtils::SetSearchInternal(toString())`:
    /// пустой запрос — `SetQuery(String())`; список не пересчитывается.
    pub(crate) fn set_query_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, query: &str) {
        Url::edit(this, cx, |u| url_utils::set_search(u, query));
    }

    fn get<'s, T>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&Kurl) -> T) -> T {
        this.url.with(cx, |u| f(u))
    }

    /// `UrlUtils::set*`: `Some` — `SetURL`.
    fn edit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&Kurl) -> Option<Kurl>) {
        this.url.with(cx, |u| {
            if let Some(k) = f(u) {
                *u = k;
            }
        });
    }

    /// `URL::UpdateSearchParams`: список связанного `searchParams` — из `query`.
    fn update_search_params<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, query: &str) {
        if let Some(p) = this.params.get(cx) {
            UrlSearchParams::reset(p, cx, query);
        }
    }

    /// `Url().Query().ToString()`: нет запроса — пустая строка.
    fn query<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, |u| u.query().unwrap_or_default().to_owned())
    }
}

/// Объект, кроме `Blob`, которому `createObjectURL` выдаёт URL (`MediaSource`): запись о нём
/// ведёт крейт объекта (Blink `URLRegistry`).
pub trait ObjectUrlSource: Sized + Trace + 'static {
    /// Регистрирует объект под `url` происхождения `origin`; `false` — глобальный объект таких
    /// URL не выдаёт (воркер), и `createObjectURL` возвращает пустую строку.
    fn register_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, url: &str, origin: &str) -> bool;
    /// Отзывает `url` (происхождение уже проверено).
    fn revoke_url(url: &str);
}

impl<D> URLMethods<D> for Url
where
    D: DomTypes<URL = Url, URLSearchParams = UrlSearchParams, Blob = crate::Blob>,
    D::MediaSource: ObjectUrlSource,
{
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        url: String,
        base: Option<String>,
    ) -> Fallible<Gc<'s, Self>> {
        let Ok(base) = base_url(base.as_deref()) else {
            return Err(Error::Type("Invalid base URL".into()));
        };
        let u = Kurl::join(&base, &url);
        if !u.is_valid() {
            return Err(Error::Type("Invalid URL".into()));
        }
        Ok(Url::new(cx, u))
    }

    fn parse<'s>(
        cx: &mut Scope<'s, '_>,
        url: String,
        base: Option<String>,
    ) -> Option<Gc<'s, D::URL>> {
        parse_with_base(&url, base.as_deref()).map(|p| Url::new(cx, p))
    }

    fn can_parse<'s>(_cx: &mut Scope<'s, '_>, url: String, base: Option<String>) -> bool {
        parse_with_base(&url, base.as_deref()).is_some()
    }

    /// File API `createObjectURL`: `blob:<origin документа>/<uuid>`.
    fn create_object_url<'s>(cx: &mut Scope<'s, '_>, blob: Gc<'s, D::Blob>) -> Fallible<String> {
        let origin = crate::fetch::security_origin(cx);
        Ok(crate::blob_url::register(&origin, blob.content(), blob.content_type().to_string()))
    }

    /// `URLMediaSource::createObjectURL`.
    fn create_object_url_2<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, D::MediaSource>) -> String {
        let origin = crate::fetch::security_origin(cx);
        let url = crate::blob_url::new_url(&origin);
        let registered = D::MediaSource::register_url(source, cx, &url, &origin);
        if registered { url } else { String::new() }
    }

    fn revoke_object_url<'s>(cx: &mut Scope<'s, '_>, url: String) {
        let origin = crate::fetch::security_origin(cx);
        if crate::blob_url::revoke(&origin, &url) {
            D::MediaSource::revoke_url(&url);
        }
    }

    fn href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, |u| url_utils::href(u, ""))
    }

    /// `URL::setHref`: `KURL(value)`, невалидный — `TypeError`; список — из нового запроса.
    fn set_href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let u = Kurl::parse(&value);
        if !u.is_valid() {
            return Err(Error::Type("Invalid URL".into()));
        }
        Url::edit(this, cx, |_| Some(u));
        let q = Url::query(this, cx);
        Url::update_search_params(this, cx, &q);
        Ok(())
    }

    fn origin<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::origin)
    }

    fn protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::protocol)
    }

    fn set_protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_protocol(u, &value));
    }

    fn username<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::username)
    }

    fn set_username<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_username(u, &value));
    }

    fn password<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::password)
    }

    fn set_password<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_password(u, &value));
    }

    fn host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::host)
    }

    fn set_host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_host(u, &value));
    }

    fn hostname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::hostname)
    }

    fn set_hostname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_hostname(u, &value));
    }

    fn port<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::port)
    }

    fn set_port<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_port(u, &value));
    }

    fn pathname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::pathname)
    }

    fn set_pathname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_pathname(u, &value));
    }

    fn search<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::search)
    }

    /// `URL::setSearch`: список связанного `searchParams` — из самого значения
    /// (без ведущего `?`), а не из канонизированного запроса, как у Blink.
    fn set_search<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_search(u, &value));
        Url::update_search_params(this, cx, value.strip_prefix('?').unwrap_or(&value));
    }

    fn search_params<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, D::URLSearchParams> {
        if let Some(p) = this.params.get(cx) {
            return p;
        }
        let q = Url::query(this, cx);
        let p = UrlSearchParams::for_url(cx, this, &q);
        this.params.set(cx, Some(p));
        p
    }

    fn hash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, url_utils::hash)
    }

    fn set_hash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Url::edit(this, cx, |u| url_utils::set_hash(u, &value));
    }

    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Url::get(this, cx, |u| url_utils::href(u, ""))
    }
}
