#![forbid(unsafe_code)]
//! Клиентские подсказки и политика разрешений (ADR 120): `getHighEntropyValues` под
//! `ch-ua-high-entropy-values` (Blink `AllowedToCollectHighEntropyValues`), продвижение
//! объявленной возможности `ch-*` окна в контейнерную политику `iframe`
//! (`UpdateIFrameContainerPolicyWithDelegationSupportForClientHints`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Загрузчик: на `/` — `body` с заголовками `headers`, на прочее — пустой документ.
struct Doc {
    headers: Vec<(String, String)>,
    body: &'static str,
}

impl ResourceLoader for Doc {
    fn start(&self, request: Request, reply: Reply) {
        let top = request.url.path() == "/";
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: if top { self.headers.clone() } else { Vec::new() },
            body: if top { self.body.as_bytes().to_vec() } else { b"<!doctype html><p>".to_vec() },
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

fn run(headers: &[(&str, &str)], body: &'static str) -> String {
    eval(headers, body, "result")
}

/// Значение `expr` (промис — по исполнении) после загрузки.
fn eval(headers: &[(&str, &str)], body: &'static str, expr: &str) -> String {
    let headers = headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("профиль");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(Doc { headers, body })),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse("https://a.test/").expect("URL теста"), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p.evaluate(expr).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Ключи результата `getHighEntropyValues` у окна и у кадра с `allow`.
const HIGH: &str = "<!doctype html><body><script>
function keys(w) { return w.navigator.userAgentData.getHighEntropyValues(['architecture', 'bitness'])
  .then(function (v) { return Object.keys(v).join(','); }); }
var f = document.createElement('iframe');
f.setAttribute('allow', \"ch-ua-high-entropy-values 'none'\");
document.body.appendChild(f);

</script></body>";

#[test]
fn high_entropy_values_follow_policy() {
    let pp = [("permissions-policy", "ch-ua-high-entropy-values=()")];
    assert_eq!(eval(&[], HIGH, "keys(window)"), "architecture,bitness,brands,mobile,platform");
    assert_eq!(eval(&[], HIGH, "keys(f.contentWindow)"), "brands,mobile,platform");
    assert_eq!(eval(&pp, HIGH, "keys(window)"), "brands,mobile,platform");
    assert_eq!(eval(&pp, HIGH, "keys(f.contentWindow)"), "brands,mobile,platform");
}

/// `allowsFeature('ch-ua-arch')` кадра чужого происхождения.
const FRAME: &str = "<!doctype html><body><iframe src='https://b.test/f'></iframe><script>
var result = String(document.querySelector('iframe').featurePolicy.allowsFeature('ch-ua-arch'));
</script></body>";

#[test]
fn declared_hint_feature_reaches_iframe() {
    assert_eq!(run(&[], FRAME), "false");
    assert_eq!(run(&[("permissions-policy", "ch-ua-arch=(self \"https://b.test\")")], FRAME), "true");
    assert_eq!(run(&[("permissions-policy", "ch-ua-arch=(self)")], FRAME), "false");
}

/// Документ с `<meta http-equiv="delegate-ch" content="">` и скриптом `$js`, после которого
/// создаётся кадр `https://b.test`: `result` — его `allowsFeature('ch-ua-arch')`.
macro_rules! injected {
    ($js:literal) => {
        concat!(
            "<!doctype html><head><meta http-equiv='delegate-ch' content=''></head><body><script>",
            $js,
            "var f = document.createElement('iframe'); f.src = 'https://b.test/f'; document.body.appendChild(f);
var result = String(f.featurePolicy.allowsFeature('ch-ua-arch'));
</script></body>"
        )
    };
}

/// `<meta http-equiv="delegate-ch">` верхнего уровня (Blink `HTMLMetaElement::is_sync_parser_`,
/// WPT `client-hints/meta-equiv-delegate-ch-injection.https.html`): в силе только `meta`
/// разборщика; вставленная скриптом, через `document.write` и правка `content` — нет.
#[test]
fn delegate_ch_meta_only_from_parser() {
    const PARSED: &str = "<!doctype html><head><meta http-equiv='Delegate-CH' content='sec-ch-ua-arch https://b.test'></head>
<body><iframe src='https://b.test/f'></iframe><script>
var result = String(document.querySelector('iframe').featurePolicy.allowsFeature('ch-ua-arch'));
</script></body>";
    assert_eq!(run(&[], PARSED), "true");
    // Без `<script`, `<link`, `<img` сканер предзагрузки не идёт: только путь разборщика.
    let bare = "<!doctype html><meta http-equiv='delegate-ch' content='sec-ch-ua-arch https://b.test'><iframe src='https://b.test/f'></iframe>";
    let allows = "String(document.querySelector('iframe').featurePolicy.allowsFeature('ch-ua-arch'))";
    assert_eq!(eval(&[], bare, allows), "true");
    assert_eq!(run(&[], injected!("")), "false");
    let attr = injected!("document.querySelector('meta').setAttribute('content', 'sec-ch-ua-arch https://b.test');");
    assert_eq!(run(&[], attr), "false");
    let inner = injected!("document.head.innerHTML += \"<meta http-equiv='delegate-ch' content='sec-ch-ua-arch https://b.test'>\";");
    assert_eq!(run(&[], inner), "false");
    let write = injected!("document.write(\"<meta http-equiv='delegate-ch' content='sec-ch-ua-arch https://b.test'>\");");
    assert_eq!(run(&[], write), "false");
}

/// Загрузчик, записывающий политику подсказок каждого запроса: `(путь, есть ли политика)`.
struct Seen(std::sync::Mutex<Vec<(String, bool)>>);

impl ResourceLoader for Seen {
    fn start(&self, request: Request, reply: Reply) {
        let top = request.url.path() == "/";
        self.0.lock().expect("замок").push((request.url.path().to_owned(), request.client_hints.is_some()));
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![],
            body: if top {
                b"<!doctype html><body><video src=/v.webm></video><audio src=/a.ogg></audio><img src=/i.png>".to_vec()
            } else {
                Vec::new()
            },
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

/// Медиа (`<audio>`/`<video>`) идёт через ту же политику подсказок, что и изображение:
/// `WebAssociatedURLLoaderImpl::LoadAsynchronously` → `ThreadableLoader` кадра →
/// `FrameFetchContext::AddClientHintsIfNecessary` (`frame_fetch_context.cc:1001`).
#[test]
fn media_requests_carry_hints_policy() {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("профиль");
    let seen = Arc::new(Seen(Default::default()));
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        loader: Some(seen.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse("https://a.test/").expect("URL теста"), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    let seen = seen.0.lock().expect("замок");
    for path in ["/v.webm", "/a.ogg", "/i.png"] {
        assert!(seen.iter().any(|(p, h)| p == path && *h), "{path}: политики нет: {seen:?}");
    }
}
