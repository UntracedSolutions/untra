//! Разбор третьего аргумента `window.open` (Blink `GetWindowFeaturesFromString`,
//! `core/page/create_window.cc`; HTML «tokenize the features argument»).

use crate::hints::int_loose;

/// Blink `WebWindowFeatures` — то, что решает вызов: связь с открывателем, реферер и вид окна.
/// Место и размер (`left`, `top`, `width`, `height` и их синонимы) не хранятся: потребителя нет
/// (`SPEC.md`, долги); на вид окна они влияют как любое имя.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowFeatures {
    /// Без `opener`, вызов возвращает `null`; `noreferrer` его включает.
    pub(crate) noopener: bool,
    pub(crate) noreferrer: bool,
    /// `is_popup`: `popup`, а без него — выключена хотя бы одна часть окна браузера.
    is_popup: bool,
    resizable: bool,
}

impl Default for WindowFeatures {
    fn default() -> Self {
        WindowFeatures { noopener: false, noreferrer: false, is_popup: false, resizable: true }
    }
}

/// Blink `IsWindowFeaturesSeparator` (U+000B — не разделитель).
fn is_separator(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'=' | b',' | b'\x0c')
}

/// Значение имени: пустое, `yes`, `true` — да; иначе число в начале (`StringToInt`, `Loose`) не 0;
/// не число и переполнение — нет.
fn enabled(value: &str) -> bool {
    matches!(value, "" | "yes" | "true") || int_loose(value).is_some_and(|n| n != 0)
}

/// Пары «имя, значение» в порядке строки `s`; без значения — пустое.
fn tokens(s: &str) -> Vec<(&str, &str)> {
    let b = s.as_bytes();
    // Первое с `i` место, где `stop`, или конец строки.
    let skip = |i: usize, stop: &dyn Fn(u8) -> bool| b[i..].iter().position(|c| stop(*c)).map_or(b.len(), |n| i + n);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let key = skip(i, &|c| !is_separator(c));
        let key_end = skip(key, &is_separator);
        // После имени — до `=`, но не дальше запятой и следующего имени.
        i = skip(key_end, &|c| c == b'=' || c == b',' || !is_separator(c));
        let value = match b.get(i) {
            Some(c) if is_separator(*c) => skip(i, &|c| c == b',' || !is_separator(c)),
            _ => i,
        };
        let value_end = if value > i { skip(value, &is_separator) } else { value };
        i = value_end;
        if key < key_end {
            out.push((&s[key..key_end], &s[value..value_end]));
        }
    }
    out
}

impl WindowFeatures {
    /// Имена за флагами Chrome 157 (`runtime_enabled_features.json5`): `opener`
    /// (`RelOpenerBcgDependencyHint`, experimental) и `alwaysontop` (`WindowOpenAlwaysOnTop`, test)
    /// выключены — обычные неизвестные имена; `attributionsrc` (`WindowOpenAttributionSrc`, stable)
    /// вид окна не меняет.
    pub(crate) fn parse(features: &str) -> WindowFeatures {
        let mut f = WindowFeatures::default();
        let lower = features.to_ascii_lowercase();
        // Части окна браузера: до первого имени, кроме связи с открывателем, — все есть.
        let (mut ui, mut menu_bar, mut status_bar, mut tool_bar, mut scrollbars) = (true, true, true, true, true);
        let mut popup = None;
        for (key, value) in tokens(&lower) {
            let value = enabled(value);
            if ui && !matches!(key, "noopener" | "noreferrer" | "attributionsrc") {
                (ui, menu_bar, status_bar, tool_bar, scrollbars) = (false, false, false, false, false);
            }
            match key {
                "popup" => popup = Some(value),
                "menubar" => menu_bar = value,
                "toolbar" | "location" => tool_bar |= value,
                "status" => status_bar = value,
                "scrollbars" => scrollbars = value,
                "resizable" => f.resizable = value,
                "noopener" => f.noopener = value,
                "noreferrer" => f.noreferrer = value,
                _ => {}
            }
        }
        f.is_popup = popup.unwrap_or(!(tool_bar && menu_bar && scrollbars && status_bar && f.resizable));
        f.noopener |= f.noreferrer;
        f
    }

    /// Всплывающее окно, а не вкладка (Blink `NavigationPolicyForCreateWindow`, `as_popup`):
    /// `resizable=0` — и при `popup=0`.
    pub(crate) fn opens_popup(self) -> bool {
        self.is_popup || !self.resizable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Таблицы `window_features_test.cc` Chromium 157.0.8103.78: `NoOpener` и `NoReferrer` (в ней
    /// тест сверяет только `noreferrer`; здесь — оба столбца).
    #[test]
    fn blink_opener_tables() {
        for (s, noopener) in [
            ("", false),
            ("something", false),
            ("something, something", false),
            ("notnoopener", false),
            ("noopener", true),
            ("something, noopener", true),
            ("noopener, something", true),
            ("NoOpEnEr", true),
        ] {
            assert_eq!(WindowFeatures::parse(s).noopener, noopener, "{s:?}");
        }
        for (s, noopener, noreferrer) in [
            ("", false, false),
            ("something", false, false),
            ("something, something", false, false),
            ("notreferrer", false, false),
            ("noreferrer", true, true),
            ("something, noreferrer", true, true),
            ("noreferrer, something", true, true),
            ("NoReFeRrEr", true, true),
            ("noreferrer, noopener=0", true, true),
            ("noreferrer=0, noreferrer=1", true, true),
            ("noreferrer=1, noreferrer=0", false, false),
            ("noreferrer=1, noreferrer=0, noopener=1", true, false),
            ("something, noreferrer=1, noreferrer=0", false, false),
            ("noopener=1, noreferrer=1, noreferrer=0", true, false),
            ("noopener=0, noreferrer=1, noreferrer=0", false, false),
        ] {
            let f = WindowFeatures::parse(s);
            assert_eq!((f.noopener, f.noreferrer), (noopener, noreferrer), "{s:?}");
        }
    }

    /// Разбиение на имена и значения — циклы `GetWindowFeaturesFromString`, чтением.
    #[test]
    fn tokenization() {
        let cases: &[(&str, &[(&str, &str)])] = &[
            ("", &[]),
            (" ,=\t\n\r\x0c", &[]),
            ("a", &[("a", "")]),
            ("a=1,b=2", &[("a", "1"), ("b", "2")]),
            ("a = 1 b", &[("a", "1"), ("b", "")]),
            ("a==1", &[("a", "1")]),
            ("a= ,b", &[("a", ""), ("b", "")]),
            ("a ,=1", &[("a", ""), ("1", "")]),
            ("=a=1", &[("a", "1")]),
            ("a=1=2", &[("a", "1"), ("2", "")]),
            ("a\x0bb=1", &[("a\x0bb", "1")]),
            ("ключ=да, b", &[("ключ", "да"), ("b", "")]),
        ];
        for (s, want) in cases {
            assert_eq!(tokens(s), *want, "{s:?}");
        }
    }

    /// Значения: WPT `window-open-windowfeatures-values.html`; последние шесть — чтение
    /// `string_to_number.cc` (пробел U+000B и знак в начале, пределы `int`).
    #[test]
    fn values() {
        for (v, want) in [
            ("", true),
            ("yes", true),
            ("true", true),
            ("foo", false),
            ("0", false),
            ("00", false),
            ("1", true),
            ("99999", true),
            ("-1", true),
            ("1foo", true),
            ("0foo", false),
            ("'1'", false),
            ("\"yes\"", false),
            ("\x0b1", true),
            ("+1", true),
            ("2147483647", true),
            ("2147483648", false),
            ("-2147483648", true),
            ("-2147483649", false),
        ] {
            assert_eq!(enabled(v), want, "{v:?}");
        }
    }

    /// Вид окна. Строки с `=yes` — правило WPT `window-open-popup-behavior.html`, кроме строки без
    /// `resizable`: по правилу WPT это всплывающее окно, у Blink — вкладка (`resizable` по умолчанию
    /// истинно и первым именем не сбрасывается; перебор WPT с шагом 7 её не задевает). Остальное —
    /// чтение `GetWindowFeaturesFromString` и `NavigationPolicyForCreateWindow`.
    #[test]
    fn popup() {
        for (s, want) in [
            ("", false),
            ("noopener", false),
            ("noopener,noreferrer", false),
            ("attributionsrc=x", false),
            ("location=yes", true),
            ("location=yes,menubar=yes,resizable=yes,scrollbars=yes,status=yes", false),
            ("toolbar=yes,menubar=yes,resizable=yes,scrollbars=yes,status=yes", false),
            ("menubar=yes,resizable=yes,scrollbars=yes,status=yes", true),
            ("toolbar=yes,resizable=yes,scrollbars=yes,status=yes", true),
            ("toolbar=yes,menubar=yes,scrollbars=yes,status=yes", false),
            ("toolbar=yes,menubar=yes,resizable=yes,status=yes", true),
            ("toolbar=yes,menubar=yes,resizable=yes,scrollbars=yes", true),
            ("toolbar=yes,location=no,menubar,scrollbars,status", false),
            ("popup", true),
            ("popup=0", false),
            ("popup=0,width=400", false),
            ("popup=0,resizable=0", true),
            ("popup,popup=0", false),
            ("width=400,height=300", true),
            ("something", true),
            ("opener", true),
            ("alwaysontop", true),
        ] {
            assert_eq!(WindowFeatures::parse(s).opens_popup(), want, "{s:?}");
        }
    }
}
