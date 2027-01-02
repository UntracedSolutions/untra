//! Адрес как заголовок вкладки, пока своего у документа нет: `NavigationEntryImpl::GetTitleForDisplay`
//! (`content/browser/renderer_host/navigation_entry_impl.cc:653`). Долг: имя узла в punycode остаётся как есть
//! (`url_formatter` переводит в Unicode после проверки на подмену).

/// `blink::mojom::kMaxTitleChars`.
const MAX_CHARS: usize = 4096;

/// `FormatUrl` без `http://`, `https://`, учётных данных, `www.` и косой черты голого узла; `%20` — пробелом.
pub(super) fn display_title(url: &str) -> String {
    let Ok(u) = untra_page::Url::parse(url) else { return url.to_string() };
    let tail = |from: &str| -> String { split_parts(from).into_iter().map(unescape).collect() };
    let part = |mark: &str, p: Option<&str>| p.map(|p| format!("{mark}{p}")).unwrap_or_default();
    let rest = [u.path(), &part("?", u.query()), &part("#", u.fragment())].concat();
    if u.scheme() == "file" {
        // Имя файла вместе с запросом и фрагментом: косая черта ищется только до них, обёртки справа налево нет.
        let shown = tail(&rest);
        let path = &shown[..shown.find(['?', '#']).unwrap_or(shown.len())];
        return elide(shown[path.rfind('/').map_or(0, |i| i + 1)..].to_string());
    }
    let title = match u.host_str() {
        Some(host) => {
            let scheme = if matches!(u.scheme(), "http" | "https") { String::new() } else { format!("{}://", u.scheme()) };
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{scheme}{}{port}{}", trim_www(host), if rest == "/" { String::new() } else { tail(&rest) })
        }
        None => tail(u.as_str()),
    };
    elide(if title.chars().any(strong_rtl) { format!("\u{202A}{title}\u{202C}") } else { title })
}

/// `kFormatUrlOmitTrivialSubdomains`: `www.` — только перед регистрируемым доменом.
fn trim_www(host: &str) -> &str {
    let bare = host.strip_prefix("www.");
    bare.filter(|_| untra_net::registrable_domain(host).is_some_and(|d| d.len() < host.len())).unwrap_or(host)
}

/// Путь, запрос и фрагмент: снимаются с экранирования порознь.
fn split_parts(s: &str) -> Vec<&str> {
    let (rest, fragment) = s.split_at(s.find('#').unwrap_or(s.len()));
    let (path, query) = rest.split_at(rest.find('?').unwrap_or(rest.len()));
    vec![path, query, fragment]
}

/// `UnescapeAndDecodeUTF8URLComponent` с `UnescapeRule::SPACES` (`base/strings/escape.cc:388`): байты не UTF-8 оставляют
/// экранированной всю часть.
fn unescape(part: &str) -> String {
    let (b, mut out, mut i) = (part.as_bytes(), String::with_capacity(part.len()), 0);
    let byte = |i: usize| b.get(i..i + 3).filter(|s| s[0] == b'%' && s[1..].iter().all(u8::is_ascii_hexdigit)).and_then(|s| u8::from_str_radix(std::str::from_utf8(&s[1..]).ok()?, 16).ok());
    while i < b.len() {
        let Some(first) = byte(i) else {
            let c = part[i..].chars().next().unwrap_or_default();
            out.push(c);
            i += c.len_utf8().max(1);
            continue;
        };
        let len = match first {
            0..0x80 => 1,
            0xC0..0xE0 => 2,
            0xE0..0xF0 => 3,
            _ => 4,
        };
        let bytes: Vec<u8> = (0..len).map_while(|k| byte(i + 3 * k)).collect();
        let Some(c) = std::str::from_utf8(&bytes).ok().and_then(|s| s.chars().next()) else { return part.to_string() };
        if unescapes(c) {
            out.push(c);
        } else {
            out.push_str(&part[i..i + 3 * len]);
        }
        i += 3 * len;
    }
    out
}

/// `ShouldUnescapeCodePoint` (`escape.cc:253`).
fn unescapes(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || " \"-<>_~".contains(c);
    }
    !matches!(u32::from(c),
        0x85 | 0xA0 | 0xAD | 0x34F | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x8E2 | 0x115F | 0x1160 | 0x1680 | 0x17B4 | 0x17B5
        | 0x180B..=0x180E | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x206F | 0x2800 | 0x3000 | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF
        | 0xFFA0 | 0xFFF0..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x13438 | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0x1F50F
        | 0x1F510 | 0x1F512 | 0x1F513 | 0xE0000..=0xE0FFF)
}

/// Блоки письма справа налево (`StringContainsStrongRTLChars`), без арабских цифр.
fn strong_rtl(c: char) -> bool {
    matches!(u32::from(c), 0x5D0..=0x5F4 | 0x620..=0x64A | 0x66D..=0x66F | 0x671..=0x6D5 | 0x6FA..=0x8C9 | 0xFB1D..=0xFDFC | 0xFE70..=0xFEFC | 0x10800..=0x10FFF | 0x1E800..=0x1EEFF)
}

/// `gfx::ElideString`: середина длинного — многоточием; счёт в единицах UTF-16.
fn elide(s: String) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() <= MAX_CHARS {
        return s;
    }
    let right = (MAX_CHARS - 3) / 2;
    let left = right + (MAX_CHARS - 3) % 2;
    String::from_utf16_lossy(&units[..left]) + "..." + &String::from_utf16_lossy(&units[units.len() - right..])
}

#[cfg(test)]
mod tests {
    use super::display_title;

    #[test]
    fn address_reads_as_in_the_tab() {
        for (url, title) in [
            ("http://127.0.0.1:8080/", "127.0.0.1:8080"),
            ("https://user:pw@www.example.com/a%20b?c%2Fd#e", "example.com/a b?c%2Fd#e"),
            ("https://example.com/?q", "example.com/?q"),
            ("http://www.localhost/x", "www.localhost/x"),
            ("https://example.com/%D1%8F/%FF", "example.com/%D1%8F/%FF"),
            ("https://example.com/%D1%8F", "example.com/я"),
            ("https://example.com/%D7%90", "\u{202A}example.com/א\u{202C}"),
            ("file:///C:/dir/a%20b.html?x/y#z", "a b.html?x/y#z"),
            ("file:///C:/dir/%D7%90", "א"),
            ("about:blank", "about:blank"),
            ("data:text/html,a%20b", "data:text/html,a b"),
        ] {
            assert_eq!(display_title(url), title, "{url}");
        }
        let long = display_title(&format!("https://example.com/{}", "a".repeat(5000)));
        assert_eq!((long.len(), long.contains("a...a")), (4096, true));
    }
}
