//! Классификатор препятствия: только общие признаки ответа.

use crate::common;

use tokio::{io::AsyncWriteExt, net::TcpListener};
use untra_net::obstacle::{classify, classify_chain, parse_http_date, parse_retry_after, Kind};
use untra_net::{Client, FetchRequest};

const URL: &str = "https://example.test/page";

fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

fn kind(status: u16, headers: &[(&str, &str)], body: &str) -> Option<Kind> {
    classify(status, &h(headers), body.as_bytes(), URL).map(|o| o.kind)
}

#[test]
fn rate_limited_429_with_seconds() {
    let o = classify(429, &h(&[("Retry-After", "120")]), b"slow down", URL).unwrap();
    assert_eq!(
        (o.kind, o.retry_after_s, o.needs_human),
        (Kind::RateLimited, Some(120), false)
    );
    assert_eq!(o.status, 429);
    assert_eq!(o.url, URL);
}

#[test]
fn rate_limited_429_without_retry_after() {
    let o = classify(429, &[], b"", URL).unwrap();
    assert_eq!((o.kind, o.retry_after_s), (Kind::RateLimited, None));
}

#[test]
fn rate_limited_503_with_http_date() {
    let hs = h(&[
        ("retry-after", "Sun, 06 Nov 1994 08:50:37 GMT"),
        ("Date", "Sun, 06 Nov 1994 08:49:37 GMT"),
    ]);
    let o = classify(503, &hs, b"", URL).unwrap();
    assert_eq!((o.kind, o.retry_after_s), (Kind::RateLimited, Some(60)));
}

#[test]
fn http_503_without_retry_after_is_http_error() {
    assert_eq!(kind(503, &[], "maintenance"), Some(Kind::HttpError));
}

#[test]
fn http_errors() {
    for s in [401, 403, 407, 404, 410, 500, 502] {
        let o = classify(s, &[], b"<p>nope</p>", URL).unwrap();
        assert_eq!((o.kind, o.needs_human), (Kind::HttpError, false), "{s}");
    }
}

#[test]
fn retry_after_formats() {
    let now = parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap();
    assert_eq!(now, 784_111_777);
    assert_eq!(parse_retry_after("5", now), Some(5));
    assert_eq!(parse_retry_after(" 0 ", now), Some(0));
    assert_eq!(
        parse_retry_after("Sun, 06 Nov 1994 08:49:47 GMT", now),
        Some(10)
    );
    assert_eq!(
        parse_retry_after("Sunday, 06-Nov-94 08:49:57 GMT", now),
        Some(20)
    );
    assert_eq!(parse_retry_after("Sun Nov  6 08:50:07 1994", now), Some(30));
    assert_eq!(
        parse_retry_after("Sun, 06 Nov 1994 08:00:00 GMT", now),
        Some(0)
    );
    assert_eq!(parse_retry_after("soon", now), None);
    assert_eq!(parse_retry_after("-5", now), None);
    assert_eq!(parse_retry_after("", now), None);
}

#[test]
fn challenge_403_small_page_with_words() {
    let body = "<html><body><h1>Verify you are human</h1></body></html>";
    let o = classify(403, &[], body.as_bytes(), URL).unwrap();
    assert_eq!((o.kind, o.needs_human), (Kind::Challenge, true));
}

#[test]
fn challenge_429_and_503_with_words_beat_rate_limit() {
    let body = "<div id=box>Подтвердите, что вы человек</div>";
    assert_eq!(
        kind(429, &[("Retry-After", "3")], body),
        Some(Kind::Challenge)
    );
    assert_eq!(kind(503, &[], body), Some(Kind::Challenge));
}

#[test]
fn big_403_page_with_word_stays_http_error() {
    let body = format!("<p>{}</p><p>challenge</p>", "text ".repeat(300));
    assert_eq!(kind(403, &[], &body), Some(Kind::HttpError));
}

#[test]
fn challenge_meta_refresh_to_self() {
    for c in [
        "0",
        "1; url=/page",
        "0;URL='https://example.test/page#x'",
        "2; url=page",
    ] {
        let body = format!(
            "<html><head><meta http-equiv=\"Refresh\" content=\"{c}\"></head><body>wait</body></html>"
        );
        assert_eq!(kind(200, &[], &body), Some(Kind::Challenge), "{c}");
    }
}

#[test]
fn meta_refresh_elsewhere_or_big_page_is_not_obstacle() {
    let other = "<meta http-equiv=refresh content=\"0; url=/other\">hi";
    assert_eq!(kind(200, &[], other), None);
    let big = format!(
        "<meta http-equiv=refresh content=0><p>{}</p>",
        "word ".repeat(100)
    );
    assert_eq!(kind(200, &[], &big), None);
}

#[test]
fn captcha_suspected_form_and_iframe() {
    let f = "<form action=/v><div class=captcha></div><button>Go</button></form>";
    let o = classify(200, &[], f.as_bytes(), URL).unwrap();
    assert_eq!((o.kind, o.needs_human), (Kind::CaptchaSuspected, true));
    let i = "<iframe src=\"/x\" title=\"captcha\"></iframe>";
    assert_eq!(kind(200, &[], i), Some(Kind::CaptchaSuspected));
}

#[test]
fn words_without_form_are_not_suspected() {
    assert_eq!(kind(200, &[], "<p>About the captcha history</p>"), None);
}

#[test]
fn login_form_and_plain_pages_are_clean() {
    let login =
        "<form><input name=user><input type=password name=p><button>Sign in</button></form>";
    assert_eq!(kind(200, &[], login), None);
    assert_eq!(
        kind(200, &[], "<html><body><h1>Hello</h1></body></html>"),
        None
    );
    assert_eq!(kind(204, &[], ""), None);
    assert_eq!(kind(301, &[("Location", "/x")], ""), None);
}

#[test]
fn not_found_page_is_http_error_only() {
    let o = classify(404, &[], b"<h1>Not found</h1>", URL).unwrap();
    assert_eq!(o.kind, Kind::HttpError);
    assert_eq!(o.reason, "status 404");
}

#[test]
fn script_text_is_not_visible_text() {
    let body = "<script>var x='captcha'</script><form></form>";
    assert_eq!(kind(200, &[], body), None);
}

#[test]
fn redirect_loop_is_challenge() {
    let o = classify_chain(
        200,
        &[],
        b"ok",
        URL,
        &["https://example.test/a", "https://example.test/page#f"],
    )
    .unwrap();
    assert_eq!((o.kind, o.needs_human), (Kind::Challenge, true));
    assert!(classify_chain(200, &[], b"ok", URL, &["https://example.test/a"]).is_none());
}

#[test]
fn ordinary_word_challenge_is_not_suspected() {
    let body = "<iframe src=\"/w\" title=\"Weekly challenge\"></iframe><p>Weekly challenge</p>";
    assert_eq!(kind(200, &[], body), None);
    assert_eq!(
        kind(403, &[], "<p>Weekly challenge</p>"),
        Some(Kind::HttpError)
    );
}

/// Дата не по-английски или с годом вне разбора приходит в заголовке настоящего ответа: байты выше 0x7F
/// в строке занимают по два, разбор по ним не падает, срок — «не разобран».
#[tokio::test]
async fn odd_retry_after_of_a_real_response_is_unparsed() {
    let good = b"Sun, 06 Nov 1994 08:49:37 GMT";
    let odd = [
        &b"Mon, 05 \xff\xed\xe2 2026 10:00:00 GMT"[..],
        "Mon, 05 янв 2026 10:00:00 GMT".as_bytes(),
        b"Mon, 05 ao\xfbt 2026 10:00:00 GMT",
        "Mon, 05 août 2026 10:00:00 GMT".as_bytes(),
        b"Mon, 05 Jan 999999999999999999 10:00:00 GMT",
    ];
    // Дата в `Retry-After`; она же в `Date` рядом с обычным `Retry-After` (отсчёт — от часов, срок прошёл).
    for (retry, date, want) in odd.iter().flat_map(|o| [(*o, &good[..], None), (&good[..], *o, Some(0))]) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let mut answer = b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: ".to_vec();
        answer.extend_from_slice(retry);
        answer.extend_from_slice(b"\r\nDate: ");
        answer.extend_from_slice(date);
        answer.extend_from_slice(b"\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow");
        tokio::spawn(async move {
            let (mut tcp, _) = l.accept().await.unwrap();
            common::read_head(&mut tcp).await;
            tcp.write_all(&answer).await.unwrap();
        });
        let client = Client::builder(common::profile()).allow_private(true).build().unwrap();
        let r = client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
        let o = classify(r.status, &r.headers, &r.body, &r.url).unwrap();
        let shown = String::from_utf8_lossy(retry);
        assert_eq!((o.kind, o.retry_after_s), (Kind::RateLimited, want), "{shown}");
    }
}
