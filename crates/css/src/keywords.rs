//! Ключевые слова значений (`CSSValueID`) из `css_value_keywords.json5`; таблица — генератор
//! `gen/keywords.rs`.

include!(concat!(env!("OUT_DIR"), "/keywords.rs"));

impl ValueId {
    pub const COUNT: usize = VALUE_COUNT;

    pub fn all() -> impl ExactSizeIterator<Item = ValueId> {
        VALUE_IDS.iter().copied()
    }

    /// `getValueName`: имя как в `css_value_keywords.json5` (`rotateX`).
    pub fn name(self) -> &'static str {
        let i = self as usize;
        let from = if i == 0 { 0 } else { VALUE_NAME_ENDS[i - 1] as usize };
        &VALUE_STR[from..VALUE_NAME_ENDS[i] as usize]
    }

    /// `CssValueKeywordID`: без учёта регистра ASCII.
    pub fn from_name(name: &str) -> Option<ValueId> {
        if name.len() > 64 {
            return None;
        }
        value_from_lower(&name.to_ascii_lowercase())
    }

    /// Слово с `mode` в json5 (`QuirksOrUASheet`): вне листа UA и режима совместимости запрещено.
    pub fn is_ua_or_quirks_only(self) -> bool {
        VALUE_UA_ONLY[self as usize]
    }

    /// Диапазон в порядке `CSSValueID` (как сравнения `id >= kA && id <= kB` в Blink).
    pub(crate) fn between(self, lo: ValueId, hi: ValueId) -> bool {
        (lo as u16..=hi as u16).contains(&(self as u16))
    }
}
