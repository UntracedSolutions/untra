//! Ключи IndexedDB (W3C IndexedDB 3 §2.11 «Keys»; Blink `idb_key.cc`) и диапазоны ключей
//! (§2.9 «Key range»; Blink `idb_key_range.cc`).

use std::cmp::Ordering;

use super::DomError;

/// `IndexedDBKey::kMaximumDepth` (вложенность ключа-массива; по памяти, файла нет в refs).
pub const MAX_DEPTH: usize = 2000;
/// `IndexedDBKey::kMaximumArraySize` (элементов в одном ключе-массиве; по памяти, файла нет в refs).
pub const MAX_ARRAY_SIZE: usize = 1_000_000;

/// Ключ. Порядок типов — «number < date < string < binary < array» (§2.11 «compare two keys»,
/// Blink `IDBKey::Compare` по обратному порядку `mojom::IDBKeyType`). Числа и даты — не `NaN`
/// (это обеспечивает преобразование значения в ключ); `-0` равен `+0`. Строка — единицы UTF-16
/// (сравнение по единицам, `CodeUnitCompare`), двоичный — байты (сравнение как беззнаковых).
#[derive(Clone, Debug)]
pub enum IdbKey {
    Number(f64),
    Date(f64),
    String(Vec<u16>),
    Binary(Vec<u8>),
    Array(Vec<IdbKey>),
}

impl IdbKey {
    /// Строковый ключ из строки Rust.
    pub fn string(s: &str) -> Self {
        IdbKey::String(s.encode_utf16().collect())
    }

    fn rank(&self) -> u8 {
        match self {
            IdbKey::Number(_) => 0,
            IdbKey::Date(_) => 1,
            IdbKey::String(_) => 2,
            IdbKey::Binary(_) => 3,
            IdbKey::Array(_) => 4,
        }
    }

    /// Байты ключа для хранения (тег и полезная нагрузка; порядок байт не равен порядку
    /// ключей — хранилище упорядочивает по [`Ord`]).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.push(self.rank());
        match self {
            IdbKey::Number(n) | IdbKey::Date(n) => out.extend(n.to_bits().to_le_bytes()),
            IdbKey::String(s) => {
                put_len(out, s.len());
                out.extend(s.iter().flat_map(|u| u.to_le_bytes()));
            }
            IdbKey::Binary(b) => {
                put_len(out, b.len());
                out.extend_from_slice(b);
            }
            IdbKey::Array(a) => {
                put_len(out, a.len());
                for k in a {
                    k.encode_into(out);
                }
            }
        }
    }

    /// Обратное [`IdbKey::encode`]: остаток после ключа; порча — `None`.
    pub fn decode(b: &[u8]) -> Option<(IdbKey, &[u8])> {
        Self::decode_depth(b, 0)
    }

    fn decode_depth(b: &[u8], depth: usize) -> Option<(IdbKey, &[u8])> {
        let (&tag, rest) = b.split_first()?;
        match tag {
            0 | 1 => {
                let (n, rest) = rest.split_first_chunk::<8>()?;
                let n = f64::from_bits(u64::from_le_bytes(*n));
                if n.is_nan() {
                    return None;
                }
                Some((if tag == 0 { IdbKey::Number(n) } else { IdbKey::Date(n) }, rest))
            }
            2 => {
                let (len, rest) = take_len(rest)?;
                let bytes = rest.get(..len.checked_mul(2)?)?;
                let s = bytes.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).collect();
                Some((IdbKey::String(s), &rest[len * 2..]))
            }
            3 => {
                let (len, rest) = take_len(rest)?;
                Some((IdbKey::Binary(rest.get(..len)?.to_vec()), &rest[len..]))
            }
            4 if depth < MAX_DEPTH => {
                let (len, mut rest) = take_len(rest)?;
                if len > MAX_ARRAY_SIZE {
                    return None;
                }
                let mut a = Vec::with_capacity(len.min(rest.len()));
                for _ in 0..len {
                    let (k, r) = Self::decode_depth(rest, depth + 1)?;
                    a.push(k);
                    rest = r;
                }
                Some((IdbKey::Array(a), rest))
            }
            _ => None,
        }
    }
}

pub(crate) fn put_len(out: &mut Vec<u8>, n: usize) {
    out.extend(u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

pub(crate) fn take_len(b: &[u8]) -> Option<(usize, &[u8])> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*n) as usize, rest))
}

impl Ord for IdbKey {
    fn cmp(&self, o: &Self) -> Ordering {
        match (self, o) {
            (IdbKey::Number(a), IdbKey::Number(b)) | (IdbKey::Date(a), IdbKey::Date(b)) => {
                a.partial_cmp(b).unwrap_or(Ordering::Equal)
            }
            (IdbKey::String(a), IdbKey::String(b)) => a.cmp(b),
            (IdbKey::Binary(a), IdbKey::Binary(b)) => a.cmp(b),
            (IdbKey::Array(a), IdbKey::Array(b)) => a.cmp(b),
            _ => self.rank().cmp(&o.rank()),
        }
    }
}

impl PartialOrd for IdbKey {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl PartialEq for IdbKey {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}

impl Eq for IdbKey {}

/// Диапазон ключей (`IDBKeyRange`): границы `None` — неограничен с этой стороны.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRange {
    pub lower: Option<IdbKey>,
    pub upper: Option<IdbKey>,
    pub lower_open: bool,
    pub upper_open: bool,
}

impl KeyRange {
    /// Все ключи (`null` вместо диапазона в `getAll`, `count`, `openCursor`).
    pub fn all() -> Self {
        KeyRange { lower: None, upper: None, lower_open: false, upper_open: false }
    }

    /// `IDBKeyRange.only(key)`: «only» — замкнутый диапазон из одного ключа.
    pub fn only(key: IdbKey) -> Self {
        KeyRange { lower: Some(key.clone()), upper: Some(key), lower_open: false, upper_open: false }
    }

    pub fn lower_bound(key: IdbKey, open: bool) -> Self {
        KeyRange { lower: Some(key), upper: None, lower_open: open, upper_open: true }
    }

    pub fn upper_bound(key: IdbKey, open: bool) -> Self {
        KeyRange { lower: None, upper: Some(key), lower_open: true, upper_open: open }
    }

    /// `IDBKeyRange.bound`: проверки и тексты Blink `IDBKeyRange::bound`.
    pub fn bound(lower: IdbKey, upper: IdbKey, lower_open: bool, upper_open: bool) -> Result<Self, DomError> {
        match lower.cmp(&upper) {
            Ordering::Greater => Err(DomError::data("The lower key is greater than the upper key.")),
            Ordering::Equal if lower_open || upper_open => {
                Err(DomError::data("The lower key and upper key are equal and one of the bounds is open."))
            }
            _ => Ok(KeyRange { lower: Some(lower), upper: Some(upper), lower_open, upper_open }),
        }
    }

    /// §2.9 «key is in a key range».
    pub fn includes(&self, key: &IdbKey) -> bool {
        let lower_ok = self.lower.as_ref().is_none_or(|l| match l.cmp(key) {
            Ordering::Less => true,
            Ordering::Equal => !self.lower_open,
            Ordering::Greater => false,
        });
        let upper_ok = self.upper.as_ref().is_none_or(|u| match u.cmp(key) {
            Ordering::Greater => true,
            Ordering::Equal => !self.upper_open,
            Ordering::Less => false,
        });
        lower_ok && upper_ok
    }

    /// Ключ за верхней границей (обход вперёд закончен).
    pub(crate) fn above(&self, key: &IdbKey) -> bool {
        self.upper.as_ref().is_some_and(|u| match key.cmp(u) {
            Ordering::Greater => true,
            Ordering::Equal => self.upper_open,
            Ordering::Less => false,
        })
    }

    /// Ключ под нижней границей (обход назад закончен).
    pub(crate) fn below(&self, key: &IdbKey) -> bool {
        self.lower.as_ref().is_some_and(|l| match key.cmp(l) {
            Ordering::Less => true,
            Ordering::Equal => self.lower_open,
            Ordering::Greater => false,
        })
    }

    /// Байты для хранения (запись `Delete` журнала).
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.lower_open) | (u8::from(self.upper_open) << 1) | (u8::from(self.lower.is_some()) << 2) | (u8::from(self.upper.is_some()) << 3));
        for k in [&self.lower, &self.upper].into_iter().flatten() {
            k.encode_into(out);
        }
    }

    pub fn decode(b: &[u8]) -> Option<(KeyRange, &[u8])> {
        let (&f, mut rest) = b.split_first()?;
        let mut take = |present: bool| -> Option<Option<IdbKey>> {
            if !present {
                return Some(None);
            }
            let (k, r) = IdbKey::decode(rest)?;
            rest = r;
            Some(Some(k))
        };
        let lower = take(f & 4 != 0)?;
        let upper = take(f & 8 != 0)?;
        Some((KeyRange { lower, upper, lower_open: f & 1 != 0, upper_open: f & 2 != 0 }, rest))
    }
}

/// `indexedDB.cmp(a, b)`: −1, 0, 1 (ключи уже проверены преобразованием, иначе
/// `DataError` [`super::NOT_VALID_KEY`] бросает вызывающий).
pub fn cmp(a: &IdbKey, b: &IdbKey) -> i16 {
    match a.cmp(b) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> IdbKey {
        IdbKey::string(x)
    }

    #[test]
    fn type_order() {
        let keys = [
            IdbKey::Number(f64::NEG_INFINITY),
            IdbKey::Number(-1.0),
            IdbKey::Number(0.0),
            IdbKey::Number(f64::INFINITY),
            IdbKey::Date(-1e3),
            IdbKey::Date(0.0),
            s(""),
            s("A"),
            s("a"),
            s("ab"),
            IdbKey::String(vec![0xD800]),
            IdbKey::String(vec![0xFFFF]),
            IdbKey::Binary(vec![]),
            IdbKey::Binary(vec![0x7F]),
            IdbKey::Binary(vec![0x80]),
            IdbKey::Array(vec![]),
            IdbKey::Array(vec![IdbKey::Number(5.0)]),
            IdbKey::Array(vec![s("a")]),
            IdbKey::Array(vec![s("a"), IdbKey::Number(0.0)]),
            IdbKey::Array(vec![IdbKey::Array(vec![])]),
        ];
        for (i, a) in keys.iter().enumerate() {
            for (j, b) in keys.iter().enumerate() {
                assert_eq!(a.cmp(b), i.cmp(&j), "{a:?} {b:?}");
            }
        }
        assert_eq!(IdbKey::Number(-0.0), IdbKey::Number(0.0));
        // Единицы UTF-16, а не скалярные значения: U+FFFF больше суррогатной пары U+10000.
        assert!(IdbKey::string("\u{FFFF}") > IdbKey::string("\u{10000}"));
    }

    #[test]
    fn encode_roundtrip() {
        let k = IdbKey::Array(vec![
            IdbKey::Number(-0.5),
            IdbKey::Date(1e12),
            IdbKey::String(vec![0xDC00, 65]),
            IdbKey::Binary(vec![0, 255]),
            IdbKey::Array(vec![]),
        ]);
        let b = k.encode();
        let (d, rest) = IdbKey::decode(&b).unwrap();
        assert!(rest.is_empty());
        assert_eq!(format!("{d:?}"), format!("{k:?}"));
        assert!(IdbKey::decode(&b[..b.len() - 1]).is_none());
        assert!(IdbKey::decode(&[9]).is_none());
        let r = KeyRange::bound(s("a"), s("b"), true, false).unwrap();
        let mut b = Vec::new();
        r.encode_into(&mut b);
        assert_eq!(KeyRange::decode(&b).unwrap().0, r);
    }

    #[test]
    fn ranges() {
        let r = KeyRange::bound(IdbKey::Number(1.0), IdbKey::Number(3.0), true, false).unwrap();
        assert!(!r.includes(&IdbKey::Number(1.0)));
        assert!(r.includes(&IdbKey::Number(2.0)));
        assert!(r.includes(&IdbKey::Number(3.0)));
        assert!(!r.includes(&s("a")));
        assert!(r.above(&IdbKey::Number(3.5)) && !r.above(&IdbKey::Number(3.0)));
        assert!(r.below(&IdbKey::Number(1.0)));
        let e = KeyRange::bound(IdbKey::Number(2.0), IdbKey::Number(1.0), false, false).unwrap_err();
        assert_eq!((e.name, e.message.as_str()), ("DataError", "The lower key is greater than the upper key."));
        let e = KeyRange::bound(IdbKey::Number(1.0), IdbKey::Number(1.0), false, true).unwrap_err();
        assert_eq!(e.message, "The lower key and upper key are equal and one of the bounds is open.");
        assert!(KeyRange::lower_bound(s("x"), false).includes(&IdbKey::Array(vec![])));
        assert!(!KeyRange::upper_bound(s("x"), true).includes(&s("x")));
        assert_eq!(cmp(&IdbKey::Number(1.0), &s("")), -1);
    }
}
