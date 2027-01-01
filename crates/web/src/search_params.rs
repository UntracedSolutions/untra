//! `URLSearchParams` (URL Standard §6.2): список пар «имя — значение»,
//! `application/x-www-form-urlencoded`, связь с `URL` в обе стороны.

use crate::url_object::Url;
use untra_bindings::{DomTypes, RecordStringStringOrSequenceSequenceStringOrString, URLSearchParamsMethods};
use untra_js::{Error, Fallible, Gc, GcCell, Member, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct UrlSearchParams {
    wrapper: WrapperSlot,
    /// URL Standard «list».
    #[no_trace]
    list: GcCell<Vec<(String, String)>>,
    /// URL Standard «URL object»: пусто — объект создан конструктором.
    url: Member<Url>,
}

impl Wrappable for UrlSearchParams {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "URLSearchParams"
    }
}

/// «application/x-www-form-urlencoded parser».
pub(crate) fn parse(input: &str) -> Vec<(String, String)> {
    ::url::form_urlencoded::parse(input.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// «application/x-www-form-urlencoded serializer».
fn serialize(list: &[(String, String)]) -> String {
    ::url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(list)
        .finish()
}

impl UrlSearchParams {
    /// Объект, связанный с `url`, со списком из его запроса.
    pub(crate) fn for_url<'s>(cx: &mut Scope<'s, '_>, url: Gc<'s, Url>, query: &str) -> Gc<'s, UrlSearchParams> {
        let p = Gc::new(
            cx,
            UrlSearchParams {
                wrapper: WrapperSlot::new(),
                list: GcCell::new(parse(query)),
                url: Member::empty(),
            },
        );
        p.url.set(cx, Some(url));
        p
    }

    /// «application/x-www-form-urlencoded serializer» списка (тело запроса и ответа).
    pub(crate) fn encoded(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> String {
        this.list.with(cx, |l| serialize(l))
    }

    /// URL Standard «list» ← разбор строки запроса (сеттеры `search`, `href`).
    pub(crate) fn reset(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, query: &str) {
        let list = parse(query);
        this.list.set(cx, list);
    }

    /// URL Standard «update steps» (Blink `RunUpdateSteps`): запрос URL — сериализация
    /// списка, пустая — `null`.
    fn update<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(url) = this.url.get(cx) else { return };
        let text = this.list.with(cx, |l| serialize(l));
        Url::set_query_text(url, cx, &text);
    }
}

impl<D: DomTypes> URLSearchParamsMethods<D> for UrlSearchParams {
    /// URL Standard «new URLSearchParams(init)»: строка (ведущий `?` снимается) —
    /// разбор; последовательность пар (не пара — `TypeError` с текстом Blink, в нём
    /// уже есть префикс конструктора: Chrome 157 даёт его дважды); запись — пары по
    /// порядку.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: RecordStringStringOrSequenceSequenceStringOrString) -> Fallible<Gc<'s, Self>> {
        use RecordStringStringOrSequenceSequenceStringOrString as Init;
        let list = match init {
            Init::String(s) => parse(s.strip_prefix('?').unwrap_or(&s)),
            Init::RecordStringString(r) => r,
            Init::SequenceSequenceString(seq) => seq
                .into_iter()
                .map(|p| match <[String; 2]>::try_from(p) {
                    Ok([n, v]) => Ok((n, v)),
                    Err(_) => Err(Error::Type(
                        "Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements".into(),
                    )),
                })
                .collect::<Fallible<_>>()?,
        };
        Ok(Gc::new(cx, UrlSearchParams { wrapper: WrapperSlot::new(), list: GcCell::new(list), url: Member::empty() }))
    }

    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.list.with(cx, |l| u32::try_from(l.len()).unwrap_or(u32::MAX))
    }

    fn append<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) {
        this.list.with(cx, |l| l.push((name, value)));
        Self::update(this, cx);
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: Option<String>) {
        this.list.with(cx, |l| l.retain(|(n, v)| !(*n == name && value.as_ref().is_none_or(|x| x == v))));
        Self::update(this, cx);
    }

    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        this.list.with(cx, |l| l.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()))
    }

    fn get_all<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Vec<String> {
        this.list.with(cx, |l| l.iter().filter(|(n, _)| *n == name).map(|(_, v)| v.clone()).collect())
    }

    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: Option<String>) -> bool {
        this.list
            .with(cx, |l| l.iter().any(|(n, v)| *n == name && value.as_ref().is_none_or(|x| x == v)))
    }

    fn set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) {
        this.list.with(cx, |l| {
            if let Some(first) = l.iter().position(|(n, _)| *n == name) {
                l[first].1 = value;
                let mut i = 0;
                l.retain(|(n, _)| {
                    i += 1;
                    i - 1 == first || *n != name
                });
            } else {
                l.push((name, value));
            }
        });
        Self::update(this, cx);
    }

    /// Устойчивая сортировка по кодовым единицам UTF-16 имени.
    fn sort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.list.with(cx, |l| l.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16())));
        Self::update(this, cx);
    }

    fn iter_pair<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<(String, String)> {
        this.list.with(cx, |l| l.get(index as usize).cloned())
    }

    /// `stringifier`: сериализация списка.
    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.list.with(cx, |l| serialize(l))
    }
}
