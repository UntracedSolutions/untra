//! Окно просмотра для человека (`untra mcp --handoff`): страница со снимком вкладки и вводом по WebSocket CDP.
//! Человек сам проходит проверку на сайте; крейт её не решает и не обходит. Доступ — по случайному токену из ОС.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("handoff.html");

struct Tab {
    token: String,
    done: bool,
}

/// Вкладки, которым нужен человек: токен окна и признак «Готово».
#[derive(Default)]
pub struct Handoff {
    tabs: Mutex<BTreeMap<String, Tab>>,
    cv: Condvar,
}

/// 128 бит из ОС, шестнадцатеричной строкой. Это токен доступа, не отпечаток.
fn random_token() -> io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

impl Handoff {
    pub fn new() -> Handoff {
        Handoff::default()
    }

    /// Вкладке нужен человек: новый токен (прежний теряет силу); возвращает его.
    pub fn open(&self, target: &str) -> io::Result<String> {
        let token = random_token()?;
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).insert(target.to_string(), Tab { token: token.clone(), done: false });
        Ok(token)
    }

    /// Ждёт «Готово» не дольше `timeout`. `true` — нажато (окно закрыто, токен недействителен); `false` — срок вышел
    /// или окна нет (окно остаётся, пока не нажато «Готово» или не открыто заново).
    pub fn wait(&self, target: &str, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match tabs.get(target) {
                None => return false,
                Some(t) if t.done => {
                    tabs.remove(target);
                    return true;
                }
                Some(_) => {}
            }
            let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { return false };
            tabs = self.cv.wait_timeout(tabs, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Токен подходит к открытой вкладке (сравнение за постоянное время).
    pub(crate) fn allows(&self, target: &str, token: &str) -> bool {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).get(target).is_some_and(|t| !t.done && same(&t.token, token))
    }

    /// «Готово» от человека; `false` — токен не подошёл.
    pub(crate) fn finish(&self, target: &str, token: &str) -> bool {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        match tabs.get_mut(target) {
            Some(t) if !t.done && same(&t.token, token) => {
                t.done = true;
                self.cv.notify_all();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn page(&self, target: &str, token: &str) -> String {
        PAGE.replace("{{TARGET}}", &js_str(target)).replace("{{TOKEN}}", &js_str(token))
    }
}

/// Содержимое JS-строки в `<script>`: всё, кроме букв, цифр, `-` и `_`, — `\xNN`/`\uNNNN` (ни `<`, ни кавычек, ни `&`).
fn js_str(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            o.push(c);
        } else {
            let mut b = [0u16; 2];
            for u in c.encode_utf16(&mut b) {
                o.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    o
}

/// Значение параметра `t` строки запроса.
pub(crate) fn token_of(query: &str) -> &str {
    query.split('&').find_map(|c| c.strip_prefix("t=")).unwrap_or("")
}

/// Декодер base64 (стандартный алфавит) для `data` ответа `Page.captureScreenshot`.
pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'\r' | b'\n' => continue,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_escapes_target_and_token() {
        let h = Handoff::new();
        let p = h.page("a<\"'&\\</script>{{TOKEN}}", "t\"'<&");
        let (head, _) = p.split_once("const T = ").unwrap();
        assert!(!head.contains("</script>x"));
        let line = p.lines().find(|l| l.starts_with("const T = ")).unwrap();
        for bad in ['<', '>', '&', '\'', '{', '}'] {
            assert!(!line.contains(bad), "{bad} в {line}");
        }
        assert_eq!(line.matches('"').count(), 4, "{line}");
        assert!(line.contains("\\u003c") && line.contains("\\u0022"));
        assert_eq!(p.matches("</script>").count(), PAGE.matches("</script>").count());
    }

    #[test]
    fn token_lifecycle() {
        let h = Handoff::new();
        assert!(!h.allows("a", "x"));
        let t = h.open("a").unwrap();
        assert_eq!(t.len(), 32);
        assert!(h.allows("a", &t) && !h.allows("a", "x") && !h.allows("b", &t));
        assert!(!h.wait("a", Duration::from_millis(20)));
        assert!(!h.finish("a", "bad"));
        assert!(h.finish("a", &t));
        assert!(!h.allows("a", &t));
        assert!(h.wait("a", Duration::from_millis(20)));
        assert!(!h.wait("a", Duration::from_millis(5)), "окно закрыто после ожидания");
        let t2 = h.open("a").unwrap();
        assert_ne!(t, t2);
    }

    #[test]
    fn base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert!(base64_decode("a*b").is_none());
    }

    #[test]
    fn query_token() {
        assert_eq!(token_of("n=3&t=abc"), "abc");
        assert_eq!(token_of(""), "");
    }
}
