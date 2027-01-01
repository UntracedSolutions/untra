//! Раскладки клавиатуры, для которых есть таблица: `KeyboardEvent.code` → символ без модификаторов, как в
//! `navigator.keyboard.getLayoutMap()`.

use serde_json::Value;

/// Имена `input.keyboard_layout`, допустимые в профиле.
pub const LAYOUTS: &[&str] = &["us"];

/// US QWERTY Windows (`KBDUS.DLL`): буквы, цифры и знаки — `ui/events/keycodes/dom_us_layout_data.h` Chromium 157.
/// `IntlBackslash` там `<`, у Windows `VK_OEM_102` раскладки US — `\`; `IntlYen` и `IntlRo` на US нет.
const US: &[(&str, &str)] = &[
    ("Backquote", "`"), ("Backslash", "\\"), ("BracketLeft", "["), ("BracketRight", "]"), ("Comma", ","),
    ("Digit0", "0"), ("Digit1", "1"), ("Digit2", "2"), ("Digit3", "3"), ("Digit4", "4"),
    ("Digit5", "5"), ("Digit6", "6"), ("Digit7", "7"), ("Digit8", "8"), ("Digit9", "9"),
    ("Equal", "="), ("IntlBackslash", "\\"),
    ("KeyA", "a"), ("KeyB", "b"), ("KeyC", "c"), ("KeyD", "d"), ("KeyE", "e"), ("KeyF", "f"), ("KeyG", "g"),
    ("KeyH", "h"), ("KeyI", "i"), ("KeyJ", "j"), ("KeyK", "k"), ("KeyL", "l"), ("KeyM", "m"), ("KeyN", "n"),
    ("KeyO", "o"), ("KeyP", "p"), ("KeyQ", "q"), ("KeyR", "r"), ("KeyS", "s"), ("KeyT", "t"), ("KeyU", "u"),
    ("KeyV", "v"), ("KeyW", "w"), ("KeyX", "x"), ("KeyY", "y"), ("KeyZ", "z"),
    ("Minus", "-"), ("Period", "."), ("Quote", "'"), ("Semicolon", ";"), ("Slash", "/"),
];

/// Имя раскладки снятой карты `getLayoutMap()`; `None` — карта не совпала целиком ни с одной таблицей.
pub(crate) fn layout_of(map: &Value) -> Option<&'static str> {
    let m = map.as_object()?;
    let same = m.len() == US.len() && US.iter().all(|(k, s)| m.get(*k).and_then(Value::as_str) == Some(*s));
    same.then_some("us")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_us_map_is_us() {
        let us: Value = US.iter().map(|(k, s)| (k.to_string(), Value::from(*s))).collect::<serde_json::Map<_, _>>().into();
        assert_eq!(layout_of(&us), Some("us"));
        // UK: `#` на Backslash, `'` на месте.
        let mut uk = us.clone();
        uk["Backslash"] = "#".into();
        assert_eq!(layout_of(&uk), None);
        let mut less = us.clone();
        less.as_object_mut().unwrap().remove("IntlBackslash");
        assert_eq!(layout_of(&less), None);
        let mut more = us;
        more["IntlYen"] = "\\".into();
        assert_eq!(layout_of(&more), None);
        assert_eq!(layout_of(&Value::Null), None);
    }
}
