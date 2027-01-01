//! `DOMException` и `QuotaExceededError` (WebIDL §3.14): исключения платформы
//! (`Error::Dom` — построитель привязок, метод `create`) и конструкторы страницы.

use crate::Dom;
use untra_bindings::{DOMExceptionMethods, QuotaExceededErrorMethods, QuotaExceededErrorOptions};
use untra_js::{Fallible, Gc, Scope, Trace, Wrappable, WrapperSlot};

/// Имя производного интерфейса `QuotaExceededError` (WebIDL §3.14.2): исключение
/// платформы с этим именем — его объект, а не `DOMException`.
const QUOTA: &str = "QuotaExceededError";

#[derive(Trace)]
pub struct DomException {
    wrapper: WrapperSlot,
    #[no_trace]
    name: String,
    #[no_trace]
    message: String,
    /// `QuotaExceededError`: `quota` и `requested` (нет — `null`).
    #[no_trace]
    quota: Option<(Option<f64>, Option<f64>)>,
}

impl DomException {
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        name: String,
        message: String,
        quota: Option<(Option<f64>, Option<f64>)>,
    ) -> Gc<'s, DomException> {
        Gc::new(cx, DomException { wrapper: WrapperSlot::new(), name, message, quota })
    }
}

impl DomException {
    /// Текст консоли, как у Chrome 157 (`ErrorEvent.message` и консоль: `Uncaught …`):
    /// «имя: сообщение», пустая часть опускается (как `Error.prototype.toString`).
    pub fn console_text(&self) -> String {
        match (self.name.is_empty(), self.message.is_empty()) {
            (true, _) => self.message.clone(),
            (false, true) => self.name.clone(),
            (false, false) => format!("{}: {}", self.name, self.message),
        }
    }
}

/// HTML «serialization steps» `DOMException` (WebIDL §3.14.1, `[Serializable]`):
/// имя, сообщение и у `QuotaExceededError` — `quota`, `requested` (Chrome 157:
/// `stack` и собственные свойства не переносятся; `code` — по имени). Формат —
/// свой, в пределах процесса: длина и UTF-8 имени и сообщения, затем признак
/// `QuotaExceededError` и два необязательных числа.
fn serialize(e: &DomException) -> Vec<u8> {
    let mut v = Vec::new();
    for s in [&e.name, &e.message] {
        v.extend((s.len() as u64).to_le_bytes());
        v.extend(s.as_bytes());
    }
    if let Some((q, r)) = e.quota {
        v.push(1);
        for x in [q, r] {
            match x {
                Some(x) => {
                    v.push(1);
                    v.extend(x.to_le_bytes());
                }
                None => v.push(0),
            }
        }
    }
    v
}

/// «deserialization steps»: разбор данных [`serialize`]; иные — `None`.
fn deserialize<'s>(cx: &mut Scope<'s, '_>, mut d: &[u8]) -> Option<Gc<'s, DomException>> {
    fn take<'a>(d: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (a, b) = (d.get(..n)?, d.get(n..)?);
        *d = b;
        Some(a)
    }
    let mut text = || -> Option<String> {
        let n = u64::from_le_bytes(take(&mut d, 8)?.try_into().ok()?);
        String::from_utf8(take(&mut d, usize::try_from(n).ok()?)?.to_vec()).ok()
    };
    let (name, message) = (text()?, text()?);
    let quota = match take(&mut d, 1) {
        None => None,
        Some([1]) => {
            let mut num = || -> Option<Option<f64>> {
                match take(&mut d, 1)? {
                    [0] => Some(None),
                    [1] => Some(Some(f64::from_le_bytes(take(&mut d, 8)?.try_into().ok()?))),
                    _ => None,
                }
            };
            Some((num()?, num()?))
        }
        Some(_) => return None,
    };
    d.is_empty().then(|| DomException::new(cx, name, message, quota))
}

impl Wrappable for DomException {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.quota.is_some() { QUOTA } else { "DOMException" }
    }
}

/// WebIDL §3.14.1, таблица имён `DOMException`: устаревший код по имени (имя вне
/// таблицы — 0). `QuotaExceededError` — 22 (строка таблицы и производный интерфейс).
fn legacy_code(name: &str) -> u16 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

impl DOMExceptionMethods<Dom> for DomException {
    /// WebIDL §3.14.1 «new DOMException(message, name)».
    fn constructor<'s>(cx: &mut Scope<'s, '_>, message: String, name: String) -> Fallible<Gc<'s, Self>> {
        Ok(DomException::new(cx, name, message, None))
    }
    fn create<'s>(cx: &mut Scope<'s, '_>, name: &'static str, message: String) -> Gc<'s, Self> {
        let quota = (name == QUOTA).then_some((None, None));
        DomException::new(cx, name.to_string(), message, quota)
    }
    fn code<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        legacy_code(&this.name)
    }
    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.name.clone()
    }
    fn message<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.message.clone()
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<u8> {
        serialize(&this)
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        deserialize(cx, data)
    }
}

impl QuotaExceededErrorMethods<Dom> for DomException {
    /// WebIDL §3.14.2: имя `QuotaExceededError`; проверок `quota`/`requested`
    /// (отрицательное, `requested < quota`) Chrome 157 не делает — как он.
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        message: String,
        options: QuotaExceededErrorOptions,
    ) -> Fallible<Gc<'s, Self>> {
        let q = Some((options.quota, options.requested));
        Ok(DomException::new(cx, QUOTA.to_string(), message, q))
    }
    fn quota<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.quota.and_then(|q| q.0)
    }
    fn requested<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.quota.and_then(|q| q.1)
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<u8> {
        serialize(&this)
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        deserialize(cx, data)
    }
}
