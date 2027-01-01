//! ORB (Opaque Response Blocking) как в Chromium 157 (`services/network/public/cpp/orb/`):
//! решение «пропустить или заблокировать» непрозрачный (`no-cors` другого происхождения) ответ.
//! Что делать с заблокированным, решает вызывающий по назначению запроса
//! (`OpaqueResponseBlockingAnalyzer::ShouldHandleBlockedResponseAs`).

/// Значение первого заголовка `name` (регистр имени не важен).
fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// `X-Content-Type-Options: nosniff` (Fetch «determine nosniff»: первое значение списка).
pub fn nosniff(headers: &[(String, String)]) -> bool {
    header(headers, "x-content-type-options").is_some_and(|v| {
        v.split(',').next().is_some_and(|t| t.trim_matches([' ', '\t']).eq_ignore_ascii_case("nosniff"))
    })
}

/// Суть MIME-типа `Content-Type` в нижнем регистре (без параметров); нет — пусто.
fn essence(headers: &[(String, String)]) -> String {
    let t = header(headers, "content-type").unwrap_or_default();
    t.split(';').next().unwrap_or_default().trim_matches([' ', '\t']).to_ascii_lowercase()
}

/// ORB непрозрачного ответа как в Chromium 157 (`network::orb::OpaqueResponseBlockingAnalyzer`
/// `Init`, `Sniff`, `HandleEndOfSniffableResponseBody`): `true` — пропустить. Статус HTTP на
/// решение не влияет. По порядку: тип есть и безопасен (`text/css`, `image/svg+xml`, звук и
/// видео) — да; тип «никогда не нюхать» — нет; `nosniff` с HTML/JSON/XML или `text/plain` —
/// нет; `206` из середины ресурса — нет; тело — звук, видео или изображение — да; типа нет —
/// да; тело похоже на HTML, XML или JSON — нет; иначе (в том числе JavaScript) — да.
pub fn allows(status: u16, headers: &[(String, String)], body: &[u8]) -> bool {
    by_headers(status, headers).unwrap_or_else(|| media_signature(body) || essence(headers).is_empty() || !looks_html_xml_json(body))
}

/// Решение ORB по заголовкам до тела (Chromium `OpaqueResponseBlockingAnalyzer::Init`):
/// `Some(true)` — `kAllow`, `Some(false)` — `kBlock`, `None` — `kSniffMore` (решит начало тела).
pub fn by_headers(status: u16, headers: &[(String, String)]) -> Option<bool> {
    let mime = essence(headers);
    if !mime.is_empty() {
        if opaque_safelisted(&mime) {
            return Some(true);
        }
        match canonical(&mime) {
            Canonical::NeverSniffed => return Some(false),
            Canonical::Blocklisted if nosniff(headers) => return Some(false),
            _ => {}
        }
    }
    if range_middle_of_resource(status, headers) {
        return Some(false);
    }
    None
}

/// Chromium `IsOpaqueSafelistedMimeType`: `text/css`, `image/svg+xml`, звук и видео
/// (`IsAudioOrVideoMimeType`: `audio/*`, `video/*`, `application/ogg`, `application/dash+xml`,
/// `application/vnd.apple.mpegurl`, `text/vtt`).
fn opaque_safelisted(mime: &str) -> bool {
    matches!(
        mime,
        "text/css"
            | "image/svg+xml"
            | "application/ogg"
            | "application/dash+xml"
            | "application/vnd.apple.mpegurl"
            | "text/vtt"
    ) || mime.starts_with("audio/")
        || mime.starts_with("video/")
}

/// Класс типа для ORB (Chromium `orb::GetCanonicalMimeType`).
#[derive(PartialEq)]
enum Canonical {
    /// HTML, JSON, XML, `text/plain`: блок при `nosniff`.
    Blocklisted,
    NeverSniffed,
    Other,
}

/// Chromium `orb::GetCanonicalMimeType` (тип — в нижнем регистре).
fn canonical(mime: &str) -> Canonical {
    if matches!(mime, "image/svg+xml" | "application/dash+xml") {
        Canonical::Other
    } else if matches!(
        mime,
        "text/html" | "application/json" | "text/json" | "application/json+protobuf" | "application/xml" | "text/xml"
            | "text/plain"
    ) || mime.ends_with("+json")
        || mime.ends_with("+xml")
    {
        Canonical::Blocklisted
    } else if never_sniffed(mime) {
        Canonical::NeverSniffed
    } else {
        Canonical::Other
    }
}

/// Chromium `orb::IsNeverSniffedMimeType` (`orb_mimetypes.cc`): список, подстроки
/// `opendocument`, `protobuf`, `yaml` и суффикс `+proto`.
fn never_sniffed(mime: &str) -> bool {
    matches!(
        mime,
        "application/gzip"
            | "application/x-gzip"
            | "application/zip"
            | "text/event-stream"
            | "application/msexcel"
            | "application/mspowerpoint"
            | "application/msword"
            | "application/msword-template"
            | "application/pdf"
            | "application/vnd.ces-quickpoint"
            | "application/vnd.ces-quicksheet"
            | "application/vnd.ces-quickword"
            | "application/vnd.ms-excel"
            | "application/vnd.ms-excel.sheet.macroenabled.12"
            | "application/vnd.ms-powerpoint"
            | "application/vnd.ms-powerpoint.presentation.macroenabled.12"
            | "application/vnd.ms-word"
            | "application/vnd.ms-word.document.12"
            | "application/vnd.ms-word.document.macroenabled.12"
            | "application/vnd.msword"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            | "application/vnd.openxmlformats-officedocument.presentationml.template"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.template"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.template"
            | "application/vnd.presentation-openxml"
            | "application/vnd.presentation-openxmlm"
            | "application/vnd.spreadsheet-openxml"
            | "application/vnd.wordprocessing-openxml"
            | "text/csv"
            | "text/pdf"
            | "application/proto"
            | "application/rtf"
            | "application/x-7z-compressed"
            | "text/calendar"
            | "text/rtf"
            | "text/tab-separated-values"
            | "text/vcard"
            | "text/x-vcard"
            | "multipart/signed"
            | "multipart/byteranges"
    ) || ["opendocument", "protobuf", "yaml"].iter().any(|s| mime.contains(s))
        || mime.ends_with("+proto")
}

/// Chromium `IsRangeResponseWithMiddleOfResource`: ответ `206` с корректным `Content-Range`
/// (`HttpUtil::ParseContentRangeHeaderFor206`: `bytes first-last/length`, длина известна), первый
/// байт которого не нулевой.
fn range_middle_of_resource(status: u16, headers: &[(String, String)]) -> bool {
    if status != 206 {
        return false;
    }
    let Some(v) = header(headers, "content-range") else { return false };
    let Some((unit, spec)) = v.trim_matches([' ', '\t']).split_once(' ') else { return false };
    if !unit.trim_matches([' ', '\t']).eq_ignore_ascii_case("bytes") {
        return false;
    }
    let Some((first, rest)) = spec.split_once('-') else { return false };
    let Some((last, total)) = rest.split_once('/') else { return false };
    let (Ok(first), Ok(last)) = (first.trim_matches([' ', '\t']).parse::<u64>(), last.trim_matches([' ', '\t']).parse::<u64>()) else { return false };
    let Ok(total) = total.trim_matches([' ', '\t']).parse::<u64>() else { return false };
    first <= last && last < total && first > 0
}

/// MIME Sniffing «image type pattern»: PNG, JPEG, GIF, WebP, ICO/CUR, BMP, AVIF.
pub fn image_signature(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"\xff\xd8\xff")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || (b.starts_with(b"RIFF") && b.get(8..14) == Some(b"WEBPVP"))
        || b.starts_with(b"\x00\x00\x01\x00")
        || b.starts_with(b"\x00\x00\x02\x00")
        || b.starts_with(b"BM")
        || (b.get(4..8) == Some(b"ftyp") && matches!(b.get(8..12), Some(b"avif" | b"avis")))
}

/// MIME Sniffing: сигнатура изображения, звука или видео.
fn media_signature(b: &[u8]) -> bool {
    image_signature(b)
        || b.starts_with(b"\x1a\x45\xdf\xa3")
        || b.starts_with(b"OggS\0")
        || b.starts_with(b"MThd\0\0\0\x06")
        || b.starts_with(b"ID3")
        || b.starts_with(b"fLaC")
        || (b.starts_with(b"RIFF") && matches!(b.get(8..12), Some(b"WAVE" | b"AVI ")))
        || (b.starts_with(b"FORM") && b.get(8..12) == Some(b"AIFF"))
        || (b.get(4..8) == Some(b"ftyp") && b.len() >= 12)
        || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xe0 == 0xe0)
}

/// Сколько байт тела видит нюх (Chromium `net::kMaxBytesToSniff`, предел ставит `URLLoader`).
const MAX_BYTES_TO_SNIFF: usize = 1024;

/// Тело — HTML, XML или JSON (Chromium `OpaqueResponseBlockingAnalyzer::Sniff`): блокирует только
/// [`Sniffed::Yes`], неопределённость в конце тела — пропуск (`HandleEndOfSniffableResponseBody`).
fn looks_html_xml_json(b: &[u8]) -> bool {
    let b = &b[..b.len().min(MAX_BYTES_TO_SNIFF)];
    [sniff_html, sniff_xml, sniff_fetch_only].iter().any(|sniff| sniff(b) == Sniffed::Yes)
}

/// Chromium `orb::SniffingResult`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sniffed {
    No,
    /// Тело кончилось раньше, чем стало ясно.
    Maybe,
    Yes,
}

/// Chromium `AdvancePastUtf8Bom`.
fn skip_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b)
}

/// Chromium `MatchesSignature`: первая по порядку подпись, с которой начинается `b` (`Yes`) или
/// началом которой `b` является (`Maybe`). Что стоит за подписью, не важно.
fn matches_signature(b: &[u8], signatures: &[&[u8]], ignore_case: bool) -> Sniffed {
    for s in signatures {
        let n = s.len().min(b.len());
        let same = if ignore_case { b[..n].eq_ignore_ascii_case(&s[..n]) } else { b[..n] == s[..n] };
        if same {
            return if n == s.len() { Sniffed::Yes } else { Sniffed::Maybe };
        }
    }
    Sniffed::No
}

/// Chromium `MaybeSkipHtmlComment`: `b` за комментарием `<!-- … -->` и остатком его строки
/// (JavaScript `SingleLineHTMLCloseComment`), начиная с конца строки; `Err` — комментария нет
/// (`No`) или он не закончен (`Maybe`).
fn skip_html_comment(b: &[u8]) -> Result<&[u8], Sniffed> {
    match matches_signature(b, &[b"<!--"], false) {
        Sniffed::Yes => {}
        other => return Err(other),
    }
    let end = b[4..].windows(3).position(|w| w == b"-->").ok_or(Sniffed::Maybe)?;
    let rest = &b[4 + end + 3..];
    // LineTerminator: LF, CR, U+2028, U+2029.
    let eol = (0..rest.len())
        .find(|&i| {
            matches!(rest[i], b'\n' | b'\r')
                || rest[i..].starts_with("\u{2028}".as_bytes())
                || rest[i..].starts_with("\u{2029}".as_bytes())
        })
        .ok_or(Sniffed::Maybe)?;
    Ok(&rest[eol..])
}

/// Chromium `SniffForHTML`. `<!--` — не подпись: с него может начинаться и JavaScript, поэтому
/// комментарий пропускается, а смотрится то, что за ним. `<b` покрывает `<body>` и `<br>`.
fn sniff_html(b: &[u8]) -> Sniffed {
    const SIGNATURES: [&[u8]; 14] = [
        b"<!doctype html", b"<script", b"<html", b"<head", b"<iframe", b"<h1", b"<div", b"<font", b"<table", b"<a",
        b"<style", b"<title", b"<b", b"<p",
    ];
    let mut b = skip_bom(b);
    while !b.is_empty() {
        b = b.trim_ascii_start();
        match matches_signature(b, &SIGNATURES, true) {
            Sniffed::No => {}
            found => return found,
        }
        b = match skip_html_comment(b) {
            Ok(rest) => rest,
            Err(result) => return result,
        };
    }
    Sniffed::Maybe
}

/// Chromium `SniffForXML`.
fn sniff_xml(b: &[u8]) -> Sniffed {
    matches_signature(skip_bom(b).trim_ascii_start(), &[b"<?xml"], false)
}

/// Chromium `SniffForJSON`: `{`, строка в двойных кавычках, `:` — в JavaScript это ошибка
/// синтаксиса, а `{}` и списки — нет.
fn sniff_json(b: &[u8]) -> Sniffed {
    enum State {
        Start,
        LeftBrace,
        LeftQuote,
        Escape,
        RightQuote,
    }
    let mut state = State::Start;
    for &c in skip_bom(b) {
        // Пробелы пропускаются везде, кроме строки.
        if !matches!(state, State::LeftQuote | State::Escape) && c.is_ascii_whitespace() {
            continue;
        }
        state = match (state, c) {
            (State::Start, b'{') => State::LeftBrace,
            (State::LeftBrace, b'"') => State::LeftQuote,
            (State::LeftQuote, b'"') => State::RightQuote,
            (State::LeftQuote, b'\\') => State::Escape,
            (State::LeftQuote | State::Escape, _) => State::LeftQuote,
            (State::RightQuote, b':') => return Sniffed::Yes,
            _ => return Sniffed::No,
        };
    }
    Sniffed::Maybe
}

/// Chromium `SniffForFetchOnlyResource`: префикс, не дающий исполнить ответ как сценарий (пробелы
/// перед ним не пропускаются), или JSON. BOM снимается и здесь, и в [`sniff_json`], как в исходнике:
/// перед JSON их может быть два.
fn sniff_fetch_only(b: &[u8]) -> Sniffed {
    const PREFIXES: [&[u8]; 7] =
        [b")]}'", b"{}&&", b"{} &&", b"for(;;);", b"while(1);", b"for (;;);", b"while (1);"];
    let b = skip_bom(b);
    match matches_signature(b, &PREFIXES, false) {
        Sniffed::No => sniff_json(b),
        found => found,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Resp {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    fn orb_allows(r: &Resp) -> bool {
        allows(r.status, &r.headers, &r.body)
    }

    fn resp(ct: Option<&str>, nosniff: bool, body: &[u8]) -> Resp {
        let mut headers = Vec::new();
        if let Some(ct) = ct {
            headers.push(("Content-Type".to_string(), ct.to_string()));
        }
        if nosniff {
            headers.push(("X-Content-Type-Options".to_string(), "nosniff".to_string()));
        }
        Resp { status: 200, headers, body: body.to_vec() }
    }

    #[test]
    fn orb() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        assert!(orb_allows(&resp(Some("text/css"), true, png)));
        assert!(orb_allows(&resp(Some("image/png;blah"), true, png)));
        assert!(orb_allows(&resp(None, true, png)));
        assert!(!orb_allows(&resp(Some("text/HTML;x=y"), true, png)));
        assert!(!orb_allows(&resp(Some("application/blah+json"), true, png)));
        assert!(!orb_allows(&resp(Some("application/pdf"), false, png)));
        assert!(orb_allows(&resp(Some("text/html"), false, png)));
        assert!(!orb_allows(&resp(Some("text/plain"), false, b"  <!DOCTYPE html><p>")));
        // Тип изображения не решает: тело не HTML/XML/JSON — пропуск (ошибку даст декодер).
        assert!(orb_allows(&resp(Some("image/png"), false, b"not an image")));
        assert!(!orb_allows(&resp(Some("image/png"), false, b"<html><body>")));
        assert!(orb_allows(&resp(Some("text/plain"), false, b"var x = 1;")));
        // Звук и видео — безопасны без нюха; тип JavaScript нюхается.
        for t in ["audio/mpeg", "video/mp4", "application/ogg", "application/dash+xml", "application/vnd.apple.mpegurl", "text/vtt"] {
            assert!(orb_allows(&resp(Some(t), true, b"{\"a\": 1}")), "{t}");
        }
        assert!(!orb_allows(&resp(Some("application/javascript"), false, b"<!DOCTYPE html>")));
        assert!(orb_allows(&resp(Some("text/x-js"), false, b"f()")));
        // Без типа — пропуск до нюха HTML/XML/JSON.
        assert!(orb_allows(&resp(None, false, b"<!DOCTYPE html>")));
        // Список «никогда не нюхать» из `orb_mimetypes.cc`; JSON/XML проверяются раньше него.
        for t in ["text/pdf", "application/proto", "application/rtf", "application/x-7z-compressed", "text/calendar",
                  "text/tab-separated-values", "text/vcard", "application/vnd.oasis.opendocument.text",
                  "application/x-protobuffer", "application/x-yaml", "application/foo+proto"] {
            assert!(!orb_allows(&resp(Some(t), false, png)), "{t}");
        }
        assert!(orb_allows(&resp(Some("application/json+protobuf"), false, png)));
        assert!(!orb_allows(&resp(Some("application/json+protobuf"), true, png)));
    }

    /// Тела, по которым решает нюх (`orb_sniffers_unittest.cc` и случаи с сайтов): HTML-комментарий
    /// сам по себе не HTML (он допустим и в JavaScript), `{}` — тоже сценарий, блокирует только
    /// уверенное совпадение (`kYes`).
    #[test]
    fn orb_sniffed_bodies() {
        let long_comment = [b"<!--".as_slice(), &[b'x'; 1024], b"-->\n<html>"].concat();
        let long_key = [b"{\"".as_slice(), &[b'x'; 1024], b"\":1}"].concat();
        let cases: &[(&[u8], bool)] = &[
            // Комментарий и сценарий.
            (b"<!-- x -->\nwindow.a=1;", true),
            (b"\n  <!-- x\nwindow.a=1;", true),
            (b" <!-- c\n document.write(1);\n// -->\nwindow.open()", true),
            (b"<!--/*--><html><body><script type='text/javascript'><!--//*/\nvar blah = 123;\n//--></script></body></html>", true),
            (b"<!-- unterminated...", true),
            (b"<!-- blah --> <html> no newline yet", true),
            // Комментарий и HTML.
            (b" <!-- c -->\n<html><body>", false),
            (b"<!-- c -->\n<!-- c -->\n<html><body>", false),
            // За подписью может стоять что угодно; регистр не важен.
            (b"  \t\r\n    <HtMladfokadfkado", false),
            (b"<div\nclass=a>", false),
            (b"\xef\xbb\xbf<html><body>", false),
            // `<?xml` — с учётом регистра.
            (b" \t\r\n\x0c <?xml version=\"1.0\"?>", false),
            (b"<?XML version=\"1.0\"?>", true),
            // JSON: `{`, строка, `:`.
            (b"{}", true),
            (b"{\"a\"}", true),
            (b"{\"a\"", true),
            (b"{\":\"}", true),
            (b"{\"a\":1}", false),
            (b"\t\r\n { \"a\\\" \" \n: 1", false),
            (b"[]", true),
            (b"cb({\"a\":1})", true),
            (b"window.a=1;", true),
            // Защитные префиксы: BOM пропускается, пробелы — нет.
            (b")]}'\n1", false),
            (b"\xef\xbb\xbf)]}'\n1", false),
            // Второй BOM снимает только нюх JSON.
            (b"\xef\xbb\xbf\xef\xbb\xbf{\"a\":1}", false),
            (b"\xef\xbb\xbf\xef\xbb\xbf)]}'\n1", true),
            (b"\xef\xbb\xbf\xef\xbb\xbf<html>", true),
            (b"{}&&1", false),
            (b"{} &&1", false),
            (b"for(;;);1", false),
            (b"while(1);1", false),
            (b"for (;;);1", false),
            (b"while (1);1", false),
            (b" )]}'\n1", true),
            (b"while(1){}", true),
            // Смотрятся только первые 1024 байта.
            (&long_comment, true),
            (&long_key, true),
            (b"", true),
        ];
        for (ct, nosniff) in [
            ("application/javascript", false),
            ("application/javascript", true),
            ("text/plain", false),
            ("text/html", false),
            ("application/json", false),
            ("application/octet-stream", true),
        ] {
            let wrong: Vec<_> = cases
                .iter()
                .filter(|(body, allow)| orb_allows(&resp(Some(ct), nosniff, body)) != *allow)
                .map(|(body, _)| String::from_utf8_lossy(&body[..body.len().min(40)]))
                .collect();
            assert!(wrong.is_empty(), "{ct}, nosniff {nosniff}: {wrong:#?}");
        }
    }

    /// `OrbSnifferTest.SniffForHTML` из `orb_sniffers_unittest.cc`.
    #[test]
    fn orb_sniff_html() {
        use Sniffed::{Maybe, No, Yes};
        let cases: &[(&str, Sniffed)] = &[
            ("  \t\r\n    <HtMladfokadfkado", Yes),
            (" <!-- this is comment -->\n<html><body>", Yes),
            ("\t<html>", Yes),
            ("\n<html>", Yes),
            ("\x0c<html>", Yes),
            ("\r<html>", Yes),
            (" <html>", Yes),
            ("<!-- this is comment -->\n<!-- this is comment -->\n<html><body>", Yes),
            ("<!-- this is comment <!-- -->\n<script></script>", Yes),
            ("        var name=window.location;\nadfadf", No),
            (" <!-- this is comment\n document.write(1);\n// -->\nwindow.open()", No),
            (
                "<!--/*--><html><body><script type='text/javascript'><!--//*/\nvar blah = 123;\n//--></script></body></html>",
                No,
            ),
            ("<!-- -/* --><html>", Maybe),
            ("<!-- --/* --><html>", Maybe),
            ("<!-- -/* -->\n<html>", Yes),
            ("<!-- --/* -->\n<html>", Yes),
            ("<!----> <html>", Maybe),
            ("<!---->\n<html>", Yes),
            ("<!---->\r<html>", Yes),
            ("<!-- ---/-->\n<html><body>", Yes),
            ("<!---->\u{2028}<html>", No),
            ("<!---->\u{2029}<html>", No),
            ("<!-- -->\n<b>\rx", Yes),
            ("<!-- -->\r<b>\nx", Yes),
            ("<!-- -->\nx\r<b>", No),
            ("<!-- -->\rx\n<b>", No),
            ("<!-- -->\n<b>\u{2028}x", Yes),
            ("<!-- -->\u{2028}<b>\n<b>", No),
            ("", Maybe),
            ("<!", Maybe),
            ("<!-- unterminated...", Maybe),
            ("<!-- blah --> <html> no newline yet", Maybe),
            ("\u{feff}<html><body>", Yes),
        ];
        for (body, want) in cases {
            assert_eq!(sniff_html(body.as_bytes()), *want, "{body:?}");
        }
        // Байт 0xE2 без продолжения — не конец строки.
        for body in [b"<!-- --> \xe2 \n<b".as_slice(), b"<!-- --> \xe2\x80 \n<b", b"<!-- --> \x80 \n<b"] {
            assert_eq!(sniff_html(body), Yes, "{body:?}");
        }
        let commented = b"<!-- <html> <?xml> \n<html>-->\nx";
        assert_eq!(sniff_html(commented), No);
        for n in 0..commented.len() {
            assert_eq!(sniff_html(&commented[..n]), Maybe, "{n}");
        }
    }

    /// `OrbSnifferTest.SniffForXML`.
    #[test]
    fn orb_sniff_xml() {
        assert_eq!(sniff_xml(b"   \t \r \n \x0c    <?xml version=\"1.0\"?>\n <catalog"), Sniffed::Yes);
        assert_eq!(sniff_xml(b"        var name=window.location;\nadfadf"), Sniffed::No);
        assert_eq!(sniff_xml(b""), Sniffed::Maybe);
        assert_eq!(sniff_xml(b"\xef\xbb\xbf<?xml version=\"1.0\"?>\n <catalog"), Sniffed::Yes);
    }

    /// `OrbSnifferTest.SniffForJSON`.
    #[test]
    fn orb_sniff_json() {
        use Sniffed::{Maybe, No, Yes};
        let escaped = "{ \"key   \\\"  \"          \t\t\r\n:";
        let cases: &[(&str, Sniffed)] = &[
            ("\t\t\r\n   { \"name\" : \"chrome\", ", Yes),
            ("\t\t\r\n\x0c   { \"name\" :^^^^!!@#\x01\", ", Yes),
            (escaped, Yes),
            ("\t\t\r\n   { name : \"chrome\", ", No),
            ("\t\t\r\n   foo({ \"name\" : \"chrome\", ", No),
            (r#"{"" : 1}"#, Yes),
            ("{'' : 1}", No),
            (r#"{"\"" : 1}"#, Yes),
            (r#"{"\\\u000a" : 1}"#, Yes),
            (r#"{"\\\u00"#, Maybe),
            (r#"{"\"#, Maybe),
            (r#"{"\""#, Maybe),
            ("{\"\n\" : true}", Yes),
            ("{}", No),
            ("[true, false, 1, 2]", No),
            (r#"{":"}"#, No),
            ("\u{feff}   { \"name\" : \"chrome\", ", Yes),
        ];
        for (body, want) in cases {
            assert_eq!(sniff_json(body.as_bytes()), *want, "{body:?}");
        }
        for n in 0..escaped.len() {
            assert_eq!(sniff_json(&escaped.as_bytes()[..n]), Maybe, "{n}");
        }
    }

    #[test]
    fn nosniff_first_value() {
        let h = |v: &str| vec![("X-Content-Type-Options".to_string(), v.to_string())];
        assert!(nosniff(&h("NoSniff")));
        assert!(nosniff(&h(" nosniff , x")));
        assert!(!nosniff(&h("x, nosniff")));
        assert!(!nosniff(&[]));
    }

    #[test]
    fn orb_status_and_range() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        let with = |status: u16, range: Option<&str>| {
            let mut r = resp(Some("image/png"), false, png);
            r.status = status;
            if let Some(v) = range {
                r.headers.push(("Content-Range".into(), v.into()));
            }
            r
        };
        // Статус не важен (`ShouldIgnoreHTTPStatusCodeErrors` у изображений; ORB статус не смотрит).
        assert!(orb_allows(&with(404, None)));
        assert!(orb_allows(&with(500, None)));
        // `206` блокируется только из середины ресурса.
        assert!(orb_allows(&with(206, None)));
        assert!(orb_allows(&with(206, Some("bytes 0-9/100"))));
        assert!(!orb_allows(&with(206, Some("bytes 10-19/100"))));
        assert!(orb_allows(&with(206, Some("bytes 10-19/*"))));
        assert!(orb_allows(&with(206, Some("bytes 10-200/100"))));
        assert!(orb_allows(&with(200, Some("bytes 10-19/100"))));
    }
}
