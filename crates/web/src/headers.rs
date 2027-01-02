//! `Headers` (Fetch Standard §5.2): список заголовков, проверка имён и значений,
//! итерация «sort and combine». Охранник (`guard`) — внутреннее состояние: у
//! `new Headers()` — `none`, `Request` и `Response` держат свои `Headers` с
//! охранниками `request`, `request-no-cors`, `response`, `immutable`.

use untra_bindings::{DomTypes, HeadersMethods, RecordStringStringOrSequenceSequenceString};
use untra_js::{Error, Fallible, Gc, GcCell, Scope, Trace, Wrappable, WrapperSlot};

/// Fetch «header guard».
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Guard {
    #[default]
    None,
    Immutable,
    Request,
    RequestNoCors,
    Response,
}

#[derive(Trace)]
pub struct Headers {
    wrapper: WrapperSlot,
    /// Fetch «header list»: имена в написании страницы, у одноимённых — первого; порядок добавления.
    #[no_trace]
    list: GcCell<Vec<(String, String)>>,
    #[no_trace]
    guard: GcCell<Guard>,
}

impl Wrappable for Headers {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Headers"
    }
}

impl Headers {
    pub fn new<'s>(cx: &mut Scope<'s, '_>, guard: Guard) -> Gc<'s, Headers> {
        Gc::new(
            cx,
            Headers { wrapper: WrapperSlot::new(), list: GcCell::new(Vec::new()), guard: GcCell::new(guard) },
        )
    }

    /// Новые `Headers` с охранником `guard` и списком `pairs` (уже проверенные пары,
    /// как после `Headers::fill`): каждая пара — `append` с охранником.
    pub fn with_pairs<'s>(
        cx: &mut Scope<'s, '_>,
        guard: Guard,
        pairs: Vec<(String, String)>,
    ) -> Fallible<Gc<'s, Headers>> {
        let h = Headers::new(cx, guard);
        for (n, v) in pairs {
            let (n, v) = check_pair(&n, &v)?;
            if guard.accepts(&n, &v) {
                h.list.with(cx, |l| append_pair(l, n, v));
            }
        }
        Ok(h)
    }

    /// Новые `Headers` из пар сети: пара с недопустимым именем или значением отбрасывается,
    /// охранник не применяется (список уже у ответа), затем ставится `guard`.
    pub fn from_network<'s>(cx: &mut Scope<'s, '_>, guard: Guard, pairs: Vec<(String, String)>) -> Gc<'s, Headers> {
        let mut list = Vec::new();
        for (n, v) in pairs.iter().filter_map(|(n, v)| check_pair(n, v).ok()) {
            append_pair(&mut list, n, v);
        }
        Gc::new(cx, Headers { wrapper: WrapperSlot::new(), list: GcCell::new(list), guard: GcCell::new(guard) })
    }

    /// Fetch «header list» как есть: имена в написании страницы, порядок добавления, `set-cookie` отдельно.
    pub fn list(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Vec<(String, String)> {
        this.list.with(cx, |l| l.clone())
    }

    /// Значение заголовка `name` (без учёта регистра): одноимённые через `, `.
    pub fn get_value(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str) -> Option<String> {
        this.list.with(cx, |l| {
            let values: Vec<&str> = l.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect();
            (!values.is_empty()).then(|| values.join(", "))
        })
    }

    /// Fetch «append» без проверки охранника: добавляет пару, если заголовка с таким
    /// именем нет (значение по умолчанию, например `Content-Type` тела).
    pub fn append_if_absent(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str, value: &str) {
        this.list.with(cx, |l| {
            if !l.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                l.push((name.to_string(), value.to_string()));
            }
        });
    }

    /// Копия: тот же список и охранник, новый объект (`Request.clone`, `Response.clone`).
    pub fn duplicate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Headers> {
        let (list, guard) = (this.list.with(cx, |l| l.clone()), this.guard.get(cx));
        Gc::new(cx, Headers { wrapper: WrapperSlot::new(), list: GcCell::new(list), guard: GcCell::new(guard) })
    }

    /// Изменяющий вызов: охранник `immutable` — `TypeError`.
    fn writable(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Fallible<()> {
        if this.guard.get(cx) == Guard::Immutable {
            return Err(Error::Type("Headers are immutable".into()));
        }
        Ok(())
    }

    /// Охранник принимает пару (иначе вызов молча ничего не меняет).
    fn accepted(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str, value: &str) -> bool {
        this.guard.get(cx).accepts(name, value)
    }
}

/// Заголовки, запрещённые в запросе (Chrome 157: `new Request(url).headers.append(…)` —
/// молча не добавляются; список снят `./x chrome`). Имена с `proxy-` и `sec-` — тоже.
const FORBIDDEN_REQUEST: &[&str] = &[
    "accept-charset", "accept-encoding", "access-control-request-headers", "access-control-request-method",
    "connection", "content-length", "cookie", "cookie2", "date", "dnt", "expect", "host", "keep-alive", "origin",
    "referer", "set-cookie", "te", "trailer", "transfer-encoding", "upgrade", "user-agent", "via",
];

/// Fetch «forbidden request-header»: имя из списка или с префиксом; значение
/// `x-http-method(-override)`, `x-method-override` — метод CONNECT, TRACE или TRACK. `name` — строчными.
fn forbidden_request(name: &str, value: &str) -> bool {
    if FORBIDDEN_REQUEST.contains(&name) || name.starts_with("proxy-") || name.starts_with("sec-") {
        return true;
    }
    matches!(name, "x-http-method" | "x-http-method-override" | "x-method-override")
        && value.split(',').any(|m| {
            let m = m.trim_matches(|c| matches!(c, '\t' | ' '));
            ["connect", "trace", "track"].iter().any(|f| m.eq_ignore_ascii_case(f))
        })
}

/// Fetch «CORS-unsafe request-header byte».
fn cors_unsafe_byte(b: u8) -> bool {
    (b < 0x20 && b != b'\t') || b"\"():<>?@[\\]{}".contains(&b) || b == 0x7f
}

/// Fetch «no-CORS-safelisted request-header»: `accept`, `accept-language`,
/// `content-language`, `content-type` с допустимым значением (не длиннее 128 байт). `name` — строчными.
fn no_cors_safelisted(name: &str, value: &str) -> bool {
    if value.chars().count() > 128 {
        return false;
    }
    match name {
        "accept" => !value.bytes().any(cors_unsafe_byte),
        "accept-language" | "content-language" => {
            value.bytes().all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b))
        }
        "content-type" => {
            if value.bytes().any(cors_unsafe_byte) {
                return false;
            }
            let essence = value.split(';').next().unwrap_or("").trim_matches(|c| matches!(c, '\t' | ' '));
            ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"]
                .iter()
                .any(|t| essence.eq_ignore_ascii_case(t))
        }
        _ => false,
    }
}

impl Guard {
    /// Fetch «append» шаги 3–5 (после проверки `immutable`): пара принимается охранником.
    /// Имя — в любом регистре.
    fn accepts(self, name: &str, value: &str) -> bool {
        let name = name.to_ascii_lowercase();
        match self {
            Guard::None | Guard::Immutable => true,
            Guard::Request => !forbidden_request(&name, value),
            Guard::RequestNoCors => no_cors_safelisted(&name, value),
            Guard::Response => !matches!(name.as_str(), "set-cookie" | "set-cookie2"),
        }
    }
}

/// Fetch «header name»: токен RFC 9110.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
        })
}

/// Fetch «normalize»: без HTTP-пробелов по краям.
fn normalize(value: &str) -> &str {
    value.trim_matches(|c| matches!(c, '\t' | '\n' | '\r' | ' '))
}

fn valid_value(value: &str) -> bool {
    !value.contains(['\0', '\r', '\n'])
}

fn check_name(name: &str) -> Fallible<()> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(Error::Type("Invalid name".into()))
    }
}

fn check_pair(name: &str, value: &str) -> Fallible<(String, String)> {
    check_name(name)?;
    let value = normalize(value);
    if !valid_value(value) {
        return Err(Error::Type("Invalid value".into()));
    }
    Ok((name.to_string(), value.to_string()))
}

/// Fetch «append» к списку: имя берёт написание уже имеющегося (`FetchHeaderList::Append`,
/// `fetch_header_list.cc:26-43`).
fn append_pair(list: &mut Vec<(String, String)>, name: String, value: String) {
    let name = list.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)).map_or(name, |(n, _)| n.clone());
    list.push((name, value));
}

/// Fetch «sort and combine»: по строчному имени (байтово), одноимённые через `, `, `set-cookie` отдельно.
fn sorted_combined(list: &[(String, String)]) -> Vec<(String, String)> {
    let mut names: Vec<String> = list.iter().map(|(n, _)| n.to_ascii_lowercase()).collect();
    names.sort_unstable();
    names.dedup();
    let mut out = Vec::new();
    for name in names {
        let values = list.iter().filter(|(n, _)| n.eq_ignore_ascii_case(&name)).map(|(_, v)| v.as_str());
        if name == "set-cookie" {
            out.extend(values.map(|v| (name.clone(), v.to_string())));
        } else {
            let value = values.collect::<Vec<_>>().join(", ");
            out.push((name, value));
        }
    }
    out
}

/// `HeadersInit` как список пар: последовательность не из пар — `Invalid value` (Chrome 157).
pub(crate) fn init_pairs(init: Option<RecordStringStringOrSequenceSequenceString>) -> Fallible<Vec<(String, String)>> {
    match init {
        None => Ok(Vec::new()),
        Some(RecordStringStringOrSequenceSequenceString::RecordStringString(r)) => Ok(r),
        Some(RecordStringStringOrSequenceSequenceString::SequenceSequenceString(seq)) => seq
            .into_iter()
            .map(|p| match <[String; 2]>::try_from(p) {
                Ok([n, v]) => Ok((n, v)),
                Err(_) => Err(Error::Type("Invalid value".into())),
            })
            .collect(),
    }
}

impl<D: DomTypes> HeadersMethods<D> for Headers {
    /// Fetch «fill»: последовательность пар (не пара — `Invalid value`, как Chrome 157)
    /// или запись; каждая — `append`.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: Option<RecordStringStringOrSequenceSequenceString>) -> Fallible<Gc<'s, Self>> {
        let pairs = init_pairs(init)?;
        Headers::with_pairs(cx, Guard::None, pairs)
    }

    fn append<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) -> Fallible<()> {
        let pair = check_pair(&name, &value)?;
        Headers::writable(this, cx)?;
        // Fetch «append» шаг 4: у `request-no-cors` значение проверяется вместе с уже
        // добавленными (`temporaryValue`).
        let checked = if this.guard.get(cx) == Guard::RequestNoCors {
            let old = this.list.with(cx, |l| {
                let v: Vec<&str> = l
                    .iter()
                    .filter(|(n, _)| n.eq_ignore_ascii_case(&pair.0))
                    .map(|(_, v)| v.as_str())
                    .collect();
                (!v.is_empty()).then(|| v.join(", "))
            });
            old.map_or_else(|| pair.1.clone(), |o| format!("{o}, {}", pair.1))
        } else {
            pair.1.clone()
        };
        if Headers::accepted(this, cx, &pair.0, &checked) {
            this.list.with(cx, |l| append_pair(l, pair.0, pair.1));
        }
        Ok(())
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<()> {
        check_name(&key)?;
        Headers::writable(this, cx)?;
        // Fetch «delete» шаг 4: у `request-no-cors` — только имена из списка (и привилегированное
        // `range`), значение не проверяется.
        let allowed = if this.guard.get(cx) == Guard::RequestNoCors {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "accept" | "accept-language" | "content-language" | "content-type" | "range"
            )
        } else {
            Headers::accepted(this, cx, &key, "")
        };
        if allowed {
            this.list.with(cx, |l| l.retain(|(n, _)| !n.eq_ignore_ascii_case(&key)));
        }
        Ok(())
    }

    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<Option<String>> {
        check_name(&key)?;
        Ok(this.list.with(cx, |l| {
            let values: Vec<&str> = l.iter().filter(|(n, _)| n.eq_ignore_ascii_case(&key)).map(|(_, v)| v.as_str()).collect();
            (!values.is_empty()).then(|| values.join(", "))
        }))
    }

    fn get_set_cookie<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.list.with(cx, |l| l.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v.clone()).collect())
    }

    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<bool> {
        check_name(&key)?;
        Ok(this.list.with(cx, |l| l.iter().any(|(n, _)| n.eq_ignore_ascii_case(&key))))
    }

    /// Первое вхождение получает значение на своём месте и сохраняет написание имени
    /// (`fetch_header_list.cc:45-59`), остальные удаляются.
    fn set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String, value: String) -> Fallible<()> {
        let (name, value) = check_pair(&key, &value)?;
        Headers::writable(this, cx)?;
        if !Headers::accepted(this, cx, &name, &value) {
            return Ok(());
        }
        this.list.with(cx, |l| {
            if let Some(first) = l.iter().position(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                l[first].1 = value;
                let mut i = 0;
                l.retain(|(n, _)| {
                    i += 1;
                    i - 1 == first || !n.eq_ignore_ascii_case(&name)
                });
            } else {
                l.push((name, value));
            }
        });
        Ok(())
    }

    fn iter_pair<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<(String, String)> {
        this.list.with(cx, |l| sorted_combined(l).into_iter().nth(index as usize))
    }
}
