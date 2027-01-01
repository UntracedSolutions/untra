//! Пути ключей (§2.10 «Key path»; Blink `idb_key_path.cc`) и извлечение ключа из значения
//! (§7.3 «Extract a key from a value using a key path», Blink `v8_binding_for_modules.cc`:
//! `CreateIDBKeyFromValue`, `CreateIDBKeyFromValueAndKeyPath`, `InjectV8KeyIntoV8Value`,
//! `CanInjectIDBKeyIntoScriptValue`). Алгоритмы — над трейтом [`KeyValue`] (значение JS глазами
//! IndexedDB); его реализация над V8 — в клее (нужны `IsArray`, `HasOwnProperty` фасада).

use super::ident_tables::{ID_PART, ID_START};
use super::key::{IdbKey, MAX_ARRAY_SIZE, MAX_DEPTH};

/// Путь ключа (`IDBKeyPath`): нет, строка или непустой массив строк.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum KeyPath {
    #[default]
    None,
    String(String),
    Array(Vec<String>),
}

impl KeyPath {
    /// Blink `IDBKeyPath::IsValid`: строка — пустая или идентификаторы через `.`; массив —
    /// непустой из таких строк.
    pub fn is_valid(&self) -> bool {
        match self {
            KeyPath::None => false,
            KeyPath::String(s) => is_valid_path(s),
            KeyPath::Array(a) => !a.is_empty() && a.iter().all(|s| is_valid_path(s)),
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, KeyPath::None)
    }

    /// Байты для хранения.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        let put = |out: &mut Vec<u8>, s: &str| {
            super::key::put_len(out, s.len());
            out.extend_from_slice(s.as_bytes());
        };
        match self {
            KeyPath::None => out.push(0),
            KeyPath::String(s) => {
                out.push(1);
                put(out, s);
            }
            KeyPath::Array(a) => {
                out.push(2);
                super::key::put_len(out, a.len());
                for s in a {
                    put(out, s);
                }
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<(KeyPath, &[u8])> {
        fn take(b: &[u8]) -> Option<(String, &[u8])> {
            let (n, rest) = super::key::take_len(b)?;
            Some((String::from_utf8(rest.get(..n)?.to_vec()).ok()?, &rest[n..]))
        }
        let (&tag, rest) = b.split_first()?;
        match tag {
            0 => Some((KeyPath::None, rest)),
            1 => take(rest).map(|(s, r)| (KeyPath::String(s), r)),
            2 => {
                let (n, mut rest) = super::key::take_len(rest)?;
                let mut a = Vec::with_capacity(n.min(rest.len()));
                for _ in 0..n {
                    let (s, r) = take(rest)?;
                    a.push(s);
                    rest = r;
                }
                Some((KeyPath::Array(a), rest))
            }
            _ => None,
        }
    }
}

/// `IDBIsValidKeyPath`: пустая строка или идентификаторы через `.`.
pub fn is_valid_path(s: &str) -> bool {
    s.is_empty() || s.split('.').all(is_identifier)
}

/// Blink `IsIdentifier`: по единицам UTF-16 (суррогат — категория `Cs`, не идентификатор);
/// начало — `L*`, `Nl`, `$`, `_`; дальше ещё `Mn`, `Mc`, `Nd`, `Pc`, ZWNJ, ZWJ. Таблицы —
/// [`super::ident_tables`] (генератор `crates/web/gen/idb_ident_tables.py`).
fn is_identifier(s: &str) -> bool {
    let mut units = s.encode_utf16();
    let Some(first) = units.next() else { return false };
    if !(first == u16::from(b'$') || first == u16::from(b'_') || in_table(&ID_START, first)) {
        return false;
    }
    units.all(|u| matches!(u, 0x24 | 0x5F | 0x200C | 0x200D) || in_table(&ID_PART, u))
}

fn in_table(t: &[(u16, u16)], u: u16) -> bool {
    let i = t.partition_point(|&(_, hi)| hi < u);
    t.get(i).is_some_and(|&(lo, _)| lo <= u)
}

/// Значение JS для алгоритмов IndexedDB (клей реализует над V8).
pub trait KeyValue: Sized + Clone {
    /// Исключение кода страницы (геттер, ловушка прокси) — пробрасывается как есть.
    type Error;
    fn shape(&self) -> Shape;
    /// `HasOwnProperty(O, P)`.
    fn has_own(&self, name: &str) -> Result<bool, Self::Error>;
    /// `Get(O, P)` (имя — строка или индекс массива).
    fn get(&self, name: &str) -> Result<Self, Self::Error>;
    /// Тот же объект (обнаружение цикла в ключе-массиве).
    fn same(&self, other: &Self) -> bool;
    /// `CreateDataProperty(O, P, value)` с новым обычным объектом; `None` — не создано.
    fn create_object_property(&self, name: &str) -> Result<Option<Self>, Self::Error>;
    /// `CreateDataProperty(O, P, key)` с ключом, переведённым в значение JS.
    fn create_key_property(&self, name: &str, key: &IdbKey) -> Result<bool, Self::Error>;
}

/// Вид значения для IndexedDB.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Number(f64),
    String(Vec<u16>),
    /// `Date` (значение времени, может быть `NaN`).
    Date(f64),
    /// `ArrayBuffer`/`SharedArrayBuffer`/представление: байты; `None` — буфер отсоединён
    /// (`view` — представление: текст ошибки другой).
    Buffer { bytes: Option<Vec<u8>>, view: bool },
    /// Массив (`IsArray`) и его `length`.
    Array(u32),
    /// `File` (он же `Blob`): неявные свойства.
    File { size: f64, type_: Vec<u16>, name: Vec<u16>, last_modified: f64 },
    Blob { size: f64, type_: Vec<u16> },
    /// Прочий объект.
    Object,
    /// Прочий примитив (`undefined`, `null`, `boolean`, `bigint`, `symbol`) и функции — как
    /// объект для путей, но не ключ.
    Other { object: bool },
}

impl Shape {
    fn is_object(&self) -> bool {
        !matches!(self, Shape::Number(_) | Shape::String(_) | Shape::Other { object: false })
    }
}

/// Отказ преобразования в ключ: `DataError` от отсоединённого буфера или исключение страницы.
#[derive(Debug)]
pub enum KeyError<E> {
    Dom(super::DomError),
    Thrown(E),
}

/// §7.1 «Convert a value to a key» (Blink `CreateIDBKeyFromValue`): `Ok(None)` — не ключ.
pub fn value_to_key<V: KeyValue>(v: &V) -> Result<Option<IdbKey>, KeyError<V::Error>> {
    Ok(raw_key(v)?.valid())
}

/// Ключ Blink с возможными недопустимыми членами массива: обход массива не останавливается на
/// недопустимом простом члене (геттеры следующих вызываются), `multiEntry` берёт допустимые.
#[derive(Debug)]
enum Raw {
    Key(IdbKey),
    Invalid,
    /// Массив, в котором (на любой глубине) есть недопустимый член.
    Array(Vec<Raw>),
}

impl Raw {
    fn valid(self) -> Option<IdbKey> {
        match self {
            Raw::Key(k) => Some(k),
            _ => None,
        }
    }

    fn array(items: Vec<Raw>) -> Raw {
        if items.iter().all(|r| matches!(r, Raw::Key(_))) {
            Raw::Key(IdbKey::Array(items.into_iter().filter_map(Raw::valid).collect()))
        } else {
            Raw::Array(items)
        }
    }

    /// Blink `IDBKey::ToMultiEntryArray`: допустимые члены, по порядку ключей, без повторов.
    /// Не массив — `Err(self)`.
    fn multi_entry(self) -> Result<Vec<IdbKey>, Raw> {
        let items = match self {
            Raw::Key(IdbKey::Array(a)) => a,
            Raw::Array(a) => a.into_iter().filter_map(Raw::valid).collect(),
            other => return Err(other),
        };
        let mut keys = items;
        keys.sort();
        keys.dedup();
        Ok(keys)
    }
}

fn raw_key<V: KeyValue>(v: &V) -> Result<Raw, KeyError<V::Error>> {
    let mut seen: Vec<V> = Vec::new();
    Ok(to_key(v, &mut seen)?.unwrap_or(Raw::Invalid))
}

fn simple_key(shape: Shape) -> Result<Option<IdbKey>, super::DomError> {
    Ok(match shape {
        Shape::Number(n) if !n.is_nan() => Some(IdbKey::Number(n)),
        Shape::String(s) => Some(IdbKey::String(s)),
        Shape::Date(d) if !d.is_nan() => Some(IdbKey::Date(d)),
        Shape::Buffer { bytes: Some(b), .. } => Some(IdbKey::Binary(b)),
        Shape::Buffer { bytes: None, view } => {
            return Err(super::DomError::data(if view {
                "The viewed ArrayBuffer is detached."
            } else {
                "The ArrayBuffer is detached."
            }));
        }
        _ => None,
    })
}

/// `Ok(None)` — обход прерван (нет собственного свойства, кольцо, глубина, размер): весь ключ
/// недопустим, как `return IDBKey::CreateInvalid()` Blink.
fn to_key<V: KeyValue>(v: &V, seen: &mut Vec<V>) -> Result<Option<Raw>, KeyError<V::Error>> {
    let len = match v.shape() {
        Shape::Array(n) => n as usize,
        other => return Ok(Some(simple_key(other).map_err(KeyError::Dom)?.map_or(Raw::Invalid, Raw::Key))),
    };
    // `seen` — массивы-предки (кольцо — не ключ), их число — глубина.
    if len > MAX_ARRAY_SIZE || seen.len() >= MAX_DEPTH || seen.iter().any(|s| s.same(v)) {
        return Ok(None);
    }
    seen.push(v.clone());
    let r = array_items(v, len, seen);
    seen.pop();
    r
}

fn array_items<V: KeyValue>(v: &V, len: usize, seen: &mut Vec<V>) -> Result<Option<Raw>, KeyError<V::Error>> {
    let mut keys = Vec::with_capacity(len.min(1024));
    for i in 0..len {
        let name = i.to_string();
        if !v.has_own(&name).map_err(KeyError::Thrown)? {
            return Ok(None);
        }
        let item = v.get(&name).map_err(KeyError::Thrown)?;
        match to_key(&item, seen)? {
            Some(k) => keys.push(k),
            None => return Ok(None),
        }
    }
    Ok(Some(Raw::array(keys)))
}

/// Промежуточное значение пути: значение JS или неявное свойство.
enum Step<V> {
    Js(V),
    Implicit(Shape),
}

/// Итог извлечения ключа по пути.
#[derive(Debug, PartialEq)]
pub enum Extracted {
    /// Путь не дал значения (`failure` спецификации).
    NoValue,
    /// Значение есть, но не ключ (`invalid`).
    Invalid,
    Key(IdbKey),
}

/// §7.3 «Extract a key from a value using a key path» (`KeyPath::None` — `NoValue`). Путь-массив
/// (Blink `CreateIDBKeyFromValueAndKeyPath`): все подпути вычисляются, любой без значения —
/// `NoValue`, иначе массив (с недопустимым членом — `Invalid`).
pub fn extract_key<V: KeyValue>(v: &V, path: &KeyPath) -> Result<Extracted, KeyError<V::Error>> {
    let raw = match path {
        KeyPath::None => None,
        KeyPath::String(p) => extract_raw(v, p)?,
        KeyPath::Array(paths) => {
            let mut keys = Vec::with_capacity(paths.len());
            for p in paths {
                match extract_raw(v, p)? {
                    Some(k) => keys.push(k),
                    None => return Ok(Extracted::NoValue),
                }
            }
            Some(Raw::array(keys))
        }
    };
    Ok(match raw.map(Raw::valid) {
        None => Extracted::NoValue,
        Some(None) => Extracted::Invalid,
        Some(Some(k)) => Extracted::Key(k),
    })
}

/// Ключ индекса для записи (`Op::Put`): готовый или составной с «дырами» на месте первичного
/// ключа, который сгенерирует брокер (Blink `IDBKey::CreateNone` в массиве).
#[derive(Clone, Debug, PartialEq)]
pub enum IndexKey {
    Key(IdbKey),
    /// Члены составного ключа; `None` — дыра (путь хранилища, ключ ещё не сгенерирован).
    Holes(Vec<Option<IdbKey>>),
}

/// Ключи индекса из значения (Blink `GenerateIndexKeysForValue` и
/// `CreateIDBKeyFromValueAndKeyPaths`): нет значения или недопустимый ключ — пусто; `multiEntry`
/// и массив — допустимые члены без повторов. Подпуть составного пути, равный строковому пути
/// хранилища и не давший значения, — дыра. Совпадение строковых путей индекса и хранилища при
/// генерируемом ключе дополняет брокер.
pub fn index_keys<V: KeyValue>(v: &V, store_path: &KeyPath, index_path: &KeyPath, multi_entry: bool) -> Result<Vec<IndexKey>, KeyError<V::Error>> {
    match index_path {
        KeyPath::None => Ok(Vec::new()),
        KeyPath::Array(paths) => {
            let mut items = Vec::with_capacity(paths.len());
            for p in paths {
                match extract_raw(v, p)? {
                    None if matches!(store_path, KeyPath::String(s) if s == p) => items.push(None),
                    None => return Ok(Vec::new()),
                    Some(r) => match r.valid() {
                        Some(k) => items.push(Some(k)),
                        None => return Ok(Vec::new()),
                    },
                }
            }
            Ok(vec![if items.iter().all(Option::is_some) {
                IndexKey::Key(IdbKey::Array(items.into_iter().flatten().collect()))
            } else {
                IndexKey::Holes(items)
            }])
        }
        KeyPath::String(p) => {
            let Some(raw) = extract_raw(v, p)? else { return Ok(Vec::new()) };
            let raw = if multi_entry {
                match raw.multi_entry() {
                    Ok(keys) => return Ok(keys.into_iter().map(IndexKey::Key).collect()),
                    Err(r) => r,
                }
            } else {
                raw
            };
            Ok(raw.valid().map(IndexKey::Key).into_iter().collect())
        }
    }
}

fn implicit(shape: &Shape, name: &str) -> Option<Shape> {
    Some(match (shape, name) {
        (Shape::String(s), "length") => Shape::Number(s.len() as f64),
        (Shape::Array(n), "length") => Shape::Number(f64::from(*n)),
        (Shape::Blob { size, .. } | Shape::File { size, .. }, "size") => Shape::Number(*size),
        (Shape::Blob { type_, .. } | Shape::File { type_, .. }, "type") => Shape::String(type_.clone()),
        (Shape::File { name, .. }, "name") => Shape::String(name.clone()),
        (Shape::File { last_modified, .. }, "lastModified") => Shape::Number(*last_modified),
        (Shape::File { last_modified, .. }, "lastModifiedDate") => Shape::Date(*last_modified),
        _ => return None,
    })
}

/// Значение по строковому пути: `None` — путь не дал значения.
fn extract_raw<V: KeyValue>(v: &V, path: &str) -> Result<Option<Raw>, KeyError<V::Error>> {
    let mut cur: Option<Step<V>> = None;
    if !path.is_empty() {
        for name in path.split('.') {
            let shape = match &cur {
                None => v.shape(),
                Some(Step::Js(x)) => x.shape(),
                Some(Step::Implicit(s)) => s.clone(),
            };
            if let Some(s) = implicit(&shape, name) {
                cur = Some(Step::Implicit(s));
                continue;
            }
            let obj = match &cur {
                None => v,
                Some(Step::Js(x)) if shape.is_object() => x,
                _ => return Ok(None),
            };
            if !shape.is_object() || !obj.has_own(name).map_err(KeyError::Thrown)? {
                return Ok(None);
            }
            cur = Some(Step::Js(obj.get(name).map_err(KeyError::Thrown)?));
        }
    }
    Ok(Some(match &cur {
        None => raw_key(v)?,
        Some(Step::Js(x)) => raw_key(x)?,
        Some(Step::Implicit(s)) => simple_key(s.clone()).map_err(KeyError::Dom)?.map_or(Raw::Invalid, Raw::Key),
    }))
}

/// §7.4 «Check that a key could be injected into a value» (Blink `CanInjectIDBKeyIntoScriptValue`).
pub fn can_inject<V: KeyValue>(v: &V, path: &str) -> Result<bool, V::Error> {
    if path.is_empty() || !v.shape().is_object() {
        return Ok(false);
    }
    let mut cur: Option<V> = None;
    for name in path.split('.') {
        let x = cur.as_ref().unwrap_or(v);
        let shape = x.shape();
        if implicit(&shape, name).is_some() || !shape.is_object() {
            return Ok(false);
        }
        if !x.has_own(name)? {
            return Ok(true);
        }
        cur = Some(x.get(name)?);
    }
    Ok(true)
}

/// §7.5 «Inject a key into a value using a key path» (Blink `InjectV8KeyIntoV8Value`):
/// `false` — не удалось (вызывающий проверил [`can_inject`] до записи).
pub fn inject_key<V: KeyValue>(v: &V, path: &str, key: &IdbKey) -> Result<bool, V::Error> {
    let names: Vec<&str> = path.split('.').collect();
    let Some((last, init)) = names.split_last() else { return Ok(false) };
    let mut cur: Option<V> = None;
    for name in init {
        let x = cur.as_ref().unwrap_or(v);
        if !x.shape().is_object() {
            return Ok(false);
        }
        let next = if x.has_own(name)? {
            x.get(name)?
        } else {
            match x.create_object_property(name)? {
                Some(o) => o,
                None => return Ok(false),
            }
        };
        cur = Some(next);
    }
    let x = cur.as_ref().unwrap_or(v);
    let shape = x.shape();
    if implicit(&shape, last).is_some() {
        return Ok(true);
    }
    if !shape.is_object() {
        return Ok(false);
    }
    x.create_key_property(last, key)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Модель значения JS для тестов.
    #[derive(Clone, Debug)]
    pub(crate) enum M {
        Prim(Shape),
        Obj(Rc<RefCell<(Shape, BTreeMap<String, M>)>>),
    }

    pub(crate) fn obj(props: &[(&str, M)]) -> M {
        M::Obj(Rc::new(RefCell::new((Shape::Object, props.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()))))
    }

    pub(crate) fn arr(items: &[M]) -> M {
        let props = items.iter().enumerate().map(|(i, v)| (i.to_string(), v.clone())).collect();
        M::Obj(Rc::new(RefCell::new((Shape::Array(items.len() as u32), props))))
    }

    pub(crate) fn num(n: f64) -> M {
        M::Prim(Shape::Number(n))
    }

    pub(crate) fn st(s: &str) -> M {
        M::Prim(Shape::String(utf16(s)))
    }

    impl KeyValue for M {
        type Error = ();
        fn shape(&self) -> Shape {
            match self {
                M::Prim(s) => s.clone(),
                M::Obj(o) => o.borrow().0.clone(),
            }
        }
        fn has_own(&self, name: &str) -> Result<bool, ()> {
            Ok(matches!(self, M::Obj(o) if o.borrow().1.contains_key(name)))
        }
        fn get(&self, name: &str) -> Result<M, ()> {
            match self {
                M::Obj(o) => Ok(o.borrow().1.get(name).cloned().unwrap_or(M::Prim(Shape::Other { object: false }))),
                M::Prim(_) => Err(()),
            }
        }
        fn same(&self, other: &M) -> bool {
            matches!((self, other), (M::Obj(a), M::Obj(b)) if Rc::ptr_eq(a, b))
        }
        fn create_object_property(&self, name: &str) -> Result<Option<M>, ()> {
            let M::Obj(o) = self else { return Ok(None) };
            let new = obj(&[]);
            o.borrow_mut().1.insert(name.into(), new.clone());
            Ok(Some(new))
        }
        fn create_key_property(&self, name: &str, key: &IdbKey) -> Result<bool, ()> {
            let M::Obj(o) = self else { return Ok(false) };
            let v = match key {
                IdbKey::Number(n) => num(*n),
                _ => M::Prim(Shape::Other { object: false }),
            };
            o.borrow_mut().1.insert(name.into(), v);
            Ok(true)
        }
    }

    #[test]
    fn valid_paths() {
        for p in ["", "a", "a.b", "$x._y", "é", "e\u{0301}", "x1", "a\u{200C}b"] {
            assert!(is_valid_path(p), "{p:?}");
        }
        for p in [".", "a.", ".a", "a..b", "1a", "a b", "a-b", "\u{10000}", "a\u{10000}", "\u{0301}", "\u{24B6}", "\u{0661}"] {
            assert!(!is_valid_path(p), "{p:?}");
        }
        assert!(is_valid_path("a\u{0661}"));
        // Общие категории, а не `Alphabetic`: Lm U+2E2F и Nl U+2160 — начало; Mn U+0F71 и Mc U+0903 —
        // только продолжение; Po U+00B7 — нигде.
        for p in ["\u{2E2F}", "\u{2160}", "a\u{0F71}", "a\u{0903}", "a\u{2040}"] {
            assert!(is_valid_path(p), "{p:?}");
        }
        for p in ["\u{0F71}", "\u{0903}", "a\u{00B7}", "\u{0345}"] {
            assert!(!is_valid_path(p), "{p:?}");
        }
        assert!(!KeyPath::Array(vec![]).is_valid());
        assert!(KeyPath::Array(vec!["".into(), "a.b".into()]).is_valid());
        assert!(!KeyPath::None.is_valid());
        let p = KeyPath::Array(vec!["a".into(), "b.c".into()]);
        let mut b = Vec::new();
        p.encode_into(&mut b);
        assert_eq!(KeyPath::decode(&b).unwrap().0, p);
    }

    #[test]
    fn convert_values() {
        assert_eq!(value_to_key(&num(1.0)).unwrap(), Some(IdbKey::Number(1.0)));
        assert_eq!(value_to_key(&num(f64::NAN)).unwrap(), None);
        assert_eq!(value_to_key(&M::Prim(Shape::Date(f64::NAN))).unwrap(), None);
        assert_eq!(value_to_key(&M::Prim(Shape::Other { object: false })).unwrap(), None);
        let a = arr(&[num(1.0), arr(&[st("x")])]);
        assert_eq!(
            value_to_key(&a).unwrap(),
            Some(IdbKey::Array(vec![IdbKey::Number(1.0), IdbKey::Array(vec![IdbKey::string("x")])]))
        );
        assert_eq!(value_to_key(&arr(&[num(1.0), obj(&[])])).unwrap(), None);
        // Дыра в массиве — не ключ.
        let holey = arr(&[num(1.0)]);
        if let M::Obj(o) = &holey {
            o.borrow_mut().0 = Shape::Array(2);
        }
        assert_eq!(value_to_key(&holey).unwrap(), None);
        // Кольцо — не ключ.
        let ring = arr(&[]);
        if let M::Obj(o) = &ring {
            let mut b = o.borrow_mut();
            b.0 = Shape::Array(1);
            b.1.insert("0".into(), ring.clone());
        }
        assert_eq!(value_to_key(&ring).unwrap(), None);
        let e = value_to_key(&M::Prim(Shape::Buffer { bytes: None, view: true })).unwrap_err();
        assert!(matches!(e, KeyError::Dom(d) if d.message == "The viewed ArrayBuffer is detached."));
    }

    #[test]
    fn index_keys_holes_and_multi_entry() {
        let s = |p: &str| KeyPath::String(p.into());
        let v = obj(&[("x", st("a")), ("tags", arr(&[st("b"), M::Prim(Shape::Other { object: true }), st("a"), st("b")])), ("bad", M::Prim(Shape::Other { object: false }))]);
        let compound = KeyPath::Array(vec!["id".into(), "x".into()]);
        // Путь хранилища `id` не дал значения — дыра под сгенерированный ключ.
        assert_eq!(index_keys(&v, &s("id"), &compound, false).unwrap(), vec![IndexKey::Holes(vec![None, Some(IdbKey::string("a"))])]);
        // Не путь хранилища — нет значения, нет ключей.
        assert_eq!(index_keys(&v, &KeyPath::None, &compound, false).unwrap(), vec![]);
        let with_id = obj(&[("id", num(4.0)), ("x", st("a"))]);
        assert_eq!(
            index_keys(&with_id, &s("id"), &compound, false).unwrap(),
            vec![IndexKey::Key(IdbKey::Array(vec![IdbKey::Number(4.0), IdbKey::string("a")]))]
        );
        assert_eq!(index_keys(&v, &s("id"), &KeyPath::Array(vec!["x".into(), "bad".into()]), false).unwrap(), vec![]);
        // multiEntry: допустимые члены по порядку, без повторов; без multiEntry массив с
        // недопустимым членом — не ключ.
        assert_eq!(index_keys(&v, &KeyPath::None, &s("tags"), true).unwrap(), vec![IndexKey::Key(IdbKey::string("a")), IndexKey::Key(IdbKey::string("b"))]);
        assert_eq!(index_keys(&v, &KeyPath::None, &s("tags"), false).unwrap(), vec![]);
        assert_eq!(index_keys(&v, &KeyPath::None, &s("x"), true).unwrap(), vec![IndexKey::Key(IdbKey::string("a"))]);
        assert_eq!(index_keys(&v, &KeyPath::None, &s("id"), false).unwrap(), vec![]);
        // Путь-массив: недопустимый член и подпуть без значения — нет значения важнее.
        assert_eq!(extract_key(&v, &KeyPath::Array(vec!["bad".into(), "nope".into()])).unwrap(), Extracted::NoValue);
        assert_eq!(extract_key(&v, &KeyPath::Array(vec!["bad".into(), "x".into()])).unwrap(), Extracted::Invalid);
    }

    #[test]
    fn extract_and_inject() {
        let v = obj(&[("a", obj(&[("b", num(2.0))])), ("s", st("abc")), ("arr", arr(&[num(1.0)]))]);
        let k = |p: &str| extract_key(&v, &KeyPath::String(p.into())).unwrap();
        assert_eq!(k("a.b"), Extracted::Key(IdbKey::Number(2.0)));
        assert_eq!(k("s.length"), Extracted::Key(IdbKey::Number(3.0)));
        assert_eq!(k("arr.length"), Extracted::Key(IdbKey::Number(1.0)));
        assert_eq!(k("a.c"), Extracted::NoValue);
        assert_eq!(k("s.x"), Extracted::NoValue);
        assert_eq!(k("a"), Extracted::Invalid);
        assert_eq!(extract_key(&st("hi"), &KeyPath::String(String::new())).unwrap(), Extracted::Key(IdbKey::string("hi")));
        assert_eq!(
            extract_key(&v, &KeyPath::Array(vec!["a.b".into(), "s".into()])).unwrap(),
            Extracted::Key(IdbKey::Array(vec![IdbKey::Number(2.0), IdbKey::string("abc")]))
        );
        let file = M::Prim(Shape::File { size: 3.0, type_: utf16("t"), name: utf16("n"), last_modified: 5.0 });
        assert_eq!(extract_key(&file, &KeyPath::String("lastModifiedDate".into())).unwrap(), Extracted::Key(IdbKey::Date(5.0)));
        assert_eq!(extract_key(&file, &KeyPath::String("name.length".into())).unwrap(), Extracted::Key(IdbKey::Number(1.0)));

        assert!(can_inject(&v, "x.y").unwrap());
        assert!(!can_inject(&v, "s.length").unwrap());
        assert!(!can_inject(&v, "a.b.c").unwrap());
        assert!(!can_inject(&num(1.0), "x").unwrap());
        assert!(inject_key(&v, "x.y", &IdbKey::Number(7.0)).unwrap());
        assert_eq!(extract_key(&v, &KeyPath::String("x.y".into())).unwrap(), Extracted::Key(IdbKey::Number(7.0)));
    }
}
