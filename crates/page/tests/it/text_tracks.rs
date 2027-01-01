//! Дорожки текста (`dom/src/text_track.rs`, `vtt.rs`; Blink 157 `core/html/track/`): живой
//! `textTracks`, режим по умолчанию, `addtrack`/`removetrack`/`change`, загрузка файла `<track>`
//! (назначение, режим запроса, отказы) и разбор WebVTT. Ожидания сняты в Chrome for Testing 157
//! на тех же страницах.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Tainting, Url};

const VTT: &str = "WEBVTT\n\na\n00:00.000 --> 00:01.000 line:1 size:50%\nhi\n\nb\n00:01.000 --> 00:02.000\nyo\n";
const C: &str = "\n\n00:00.000 --> 00:01.000\nx\n";

/// Файлы `/v/<имя>.vtt` — те же, что в съёмке.
fn vtt(name: &str) -> Option<String> {
    Some(match name {
        "crlf" => VTT.replace('\n', "\r\n"),
        "cr" => VTT.replace('\n', "\r"),
        "bom" => format!("\u{feff}{VTT}"),
        "nosig" => VTT[8..].to_owned(),
        "sigtext" => format!("WEBVTT some text{C}"),
        "sigbad" => format!("WEBVTTX{C}"),
        "header" => format!("WEBVTT\nKind: captions\nLanguage: en{C}"),
        "note" => "WEBVTT\n\nNOTE c1\nmore\n\n00:00.000 --> 00:01.000\nx\n\nNOTE\n\n00:01.000 --> 00:02.000\ny\n".into(),
        "style" => format!("WEBVTT\n\nSTYLE\n::cue{{color:red}}{C}"),
        "badtime" => "WEBVTT\n\n00:00 --> 00:01\na\n\n0:00.000 --> 00:01.000\nb\n\n00:61.000 --> 01:02.000\nc\n\n00:00.00 --> 00:01.000\nd\n\n00:02.000 --> 00:03.000\nok\n".into(),
        "order" => "WEBVTT\n\n00:05.000 --> 00:06.000\nl\n\n00:01.000 --> 00:09.000\ne\n\n00:03.000 --> 00:02.000\nrev\n".into(),
        "nohours" => "WEBVTT\n\n59:59.999 --> 60:00.000\nx\n\n10:00.500-->10:01.000\ny\n".into(),
        "hours" => "WEBVTT\n\n01:00:00.000 --> 100:00:00.000\nx\n\n1:00:00.000 --> 2:00:00.000\ny\n".into(),
        "short" => "WEBV".into(),
        "settings" => "WEBVTT\n\n00:00.000 --> 00:01.000 vertical:rl line:10% position:20% size:30% align:end\na\n\n00:00.000 --> 00:01.000 line:-1 align:left\nb\n\n00:00.000 --> 00:01.000 line:5,center position:40%,line-left align:center\nc\n".into(),
        "badsettings" => "WEBVTT\n\n00:00.000 --> 00:01.000 vertical:x line:101% position:-1% size:110% align:middle foo:bar\na\n\n00:00.000 --> 00:01.000 line:1.5 position:5 size: align\nb\n\n00:00.000 --> 00:01.000 line:1 line:2\tsize:10.5%\nc\n".into(),
        "tags" => "WEBVTT\n\n00:00.000 --> 00:01.000\n<b>x</b> <v Bob>hi</v> <00:00.500>z\nline2\n".into(),
        "entities" => "WEBVTT\n\n00:00.000 --> 00:01.000\n&amp; &lt; &nbsp;|\n".into(),
        "noblank" => "WEBVTT\n00:00.000 --> 00:01.000\nx\n".into(),
        "noend" => "WEBVTT\n\n00:00.000 --> 00:01.000\nx".into(),
        "region" => "WEBVTT\n\nREGION\nid:r1\nwidth:40%\nlines:3\nscroll:up\n\n00:00.000 --> 00:01.000 region:r1\nx\n".into(),
        "nul" => "WEBVTT\n\na\0b\n00:00.000 --> 00:01.000\nx\0y\n".into(),
        "dupid" => "WEBVTT\n\na\n00:00.000 --> 00:01.000\nx\n\na\n00:00.000 --> 00:01.000\ny\n".into(),
        "arrow" => "WEBVTT\n\n00:00.000 --> 00:01.000\nx\n00:02.000 --> 00:03.000\ny\n\nid --> x\n00:04.000 --> 00:05.000\nz\n".into(),
        "empty" => "WEBVTT".into(),
        "overflow" => {
            let big = "9".repeat(400);
            let settings = [
                format!("line:{big}"),
                format!("line:{big}-5"),
                format!("line:-{big}"),
                format!("line:{big}%"),
                format!("line:1{}", "0".repeat(308)),
                format!("size:{big}% position:{big}%"),
                format!("size:{big}5%"),
            ];
            settings.iter().fold("WEBVTT".to_owned(), |f, s| f + "\n\n00:00.000 --> 00:01.000 " + s + "\nx") + "\n"
        }
        _ => return None,
    })
}

/// Сервер съёмки: `https://a.test` — документ, `https://b.test` — чужое происхождение. Проверку
/// режима и CORS делает сеть (`untra-net`); здесь — её исход тем же текстом отказа.
#[derive(Default)]
struct Server {
    seen: Mutex<Vec<String>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (path, cross) = (request.url.path().to_owned(), request.url.host_str() != Some("a.test"));
        self.seen.lock().unwrap().push(format!("{}{path} {:?} {:?}", if cross { "X" } else { "" }, request.destination, request.mode));
        if path == "/redirx.vtt" {
            return reply.send(Err(LoadError("request blocked: same-origin mode, different origin: https://b.test/ok.vtt".into())));
        }
        if cross && path != "/cors.vtt" {
            return reply.send(Err(LoadError("request blocked: CORS check: no single Access-Control-Allow-Origin".into())));
        }
        let (status, ty, body) = match path.as_str() {
            "/404.vtt" => (404, "text/vtt", "no".to_owned()),
            "/bad.vtt" => (200, "text/vtt", "hello".to_owned()),
            "/type.vtt" => (200, "text/plain", VTT.to_owned()),
            p if p.starts_with("/v/") => (200, "text/vtt", vtt(&p[3..p.len() - 4]).unwrap_or_else(|| "нет такого".into())),
            p if p.ends_with(".vtt") => (200, "text/vtt", VTT.to_owned()),
            _ => (404, "text/plain", String::new()),
        };
        let redirects = if path == "/redir.vtt" { vec![request.url.clone()] } else { vec![] };
        let url = if path == "/redir.vtt" { request.url.join("/ok.vtt").unwrap() } else { request.url };
        reply.send(Ok(Response {
            status,
            status_text: if status == 404 { "Not Found".into() } else { "OK".into() },
            headers: vec![("content-type".into(), ty.into())],
            body: body.into_bytes(),
            url,
            redirects,
            tainting: if cross { Tainting::Cors } else { Tainting::Basic },
            nav: None,
        }));
    }
}

/// Помощники страницы — как в съёмке: `L` — журнал, `T` — безопасное чтение, `A` — дорожки
/// списка, `H` — события списка, `E` — `load`/`error` элемента.
const P: &str = r#"<!DOCTYPE html><meta charset=utf-8><script>const L=[];window.L=L;
const S=v=>v===undefined?'undefined':v===null?'null':typeof v==='string'?JSON.stringify(v):(typeof v==='object'||typeof v==='function')?Object.prototype.toString.call(v):String(v);
const T=(k,f)=>{try{L.push(k+'='+S(f()))}catch(e){L.push(k+'!'+e.name+': '+e.message)}};
const D=t=>t?[t.kind,t.label,t.language,t.id,t.mode].join(','):S(t);
const A=l=>[...Array(l.length)].map((_,i)=>l[i].label+':'+l[i].mode).join(' ');
const H=(l,n)=>{for(const x of ['addtrack','removetrack','change'])l.addEventListener(x,e=>L.push((n||'')+x+'('+[e.constructor.name,e.track?e.track.label:S(e.track),e.bubbles,e.cancelable,e.isTrusted,e.target===l].join(',')+')'))};
const E=(k,n)=>{for(const x of ['load','error'])k.addEventListener(x,e=>L.push((n||'')+x+'('+[e.constructor.name,e.bubbles,e.cancelable,k.readyState].join(',')+')'))};
const task=()=>new Promise(r=>{const c=new MessageChannel;c.port1.onmessage=r;c.port2.postMessage(0)});const wait=ms=>new Promise(r=>setTimeout(r,ms));
</script><body>"#;

/// Страница `html` (после помощников), затем скрипт `js` в async-функции; журнал и запросы.
fn case(html: &str, js: &str) -> (String, Vec<String>) {
    raw(&format!("{P}{html}<script>(async()=>{{try{{{js}}}catch(e){{L.push('THROW '+e.name+': '+e.message)}}}})()</script>"))
}

fn raw(page: &str) -> (String, Vec<String>) {
    let server = Arc::new(Server::default());
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        virtual_time: true,
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(page.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
    let log = p.evaluate("L.join('\\n')").unwrap_or_else(|e| format!("ошибка: {e}"));
    let seen = server.seen.lock().unwrap().iter().filter(|s| s.contains(".vtt")).cloned().collect();
    (log, seen)
}

/// Сообщения консоли безопасности.
fn security(page: &str) -> (String, Vec<String>) {
    console(page, "security")
}

/// Журнал страницы и тексты сообщений консоли источника `source`.
fn console(page: &str, source: &str) -> (String, Vec<String>) {
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").unwrap()),
        loader: Some(server.clone()),
        virtual_time: true,
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(page.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
    let log = p.evaluate("L.join('\\n')").unwrap_or_else(|e| format!("ошибка: {e}"));
    let console = p.console_log().into_iter().filter(|m| m.source == Some(source)).map(|m| m.text).collect();
    (log, console)
}

fn lines(s: &[&str]) -> String {
    s.join("\n")
}

#[test]
fn default_modes_follow_kind_and_default() {
    let (log, _) = case(
        "<video id=v><track label=A><track label=B default><track label=C default><track label=D kind=metadata default>\
         <track label=E kind=metadata><track label=F kind=chapters default><track label=G kind=descriptions default></video>",
        "L.push(A(v.textTracks));await wait(200);L.push(A(v.textTracks))",
    );
    let m = "A:disabled B:showing C:disabled D:hidden E:disabled F:showing G:showing";
    assert_eq!(log, lines(&[m, m]));
    let (log, _) = case(
        "<video id=v><track label=A kind=captions srclang=en><track label=B kind=subtitles srclang=fr></video>",
        "L.push(A(v.textTracks));await wait(200);L.push(A(v.textTracks))",
    );
    assert_eq!(log, lines(&["A:disabled B:disabled", "A:disabled B:disabled"]));
    let (log, _) = case("<video id=v><track label=A kind=metadata default></video>", "L.push(A(v.textTracks))");
    assert_eq!(log, "A:hidden");
}

#[test]
fn parser_inserted_tracks() {
    let (log, _) = raw(&format!(
        "{P}<video id=v><track id=t label=A kind=captions default><script>T('len',()=>v.textTracks.length);L.push(D(v.textTracks[0]));\
         H(v.textTracks);E(document.querySelector('track'))</script><track label=B kind=captions></video>\
         <script>L.push(A(v.textTracks));setTimeout(()=>L.push(A(v.textTracks)),200)</script>"
    ));
    assert_eq!(
        log,
        lines(&[
            "len=1",
            "captions,A,,t,disabled",
            "A:showing B:disabled",
            "addtrack(TrackEvent,A,false,false,true,true)",
            "addtrack(TrackEvent,B,false,false,true,true)",
            "change(Event,undefined,false,false,true,true)",
            "error(Event,false,false,3)",
            "A:showing B:disabled",
        ])
    );
}

#[test]
fn script_inserted_track_selected_in_task() {
    let (log, _) = case(
        "<video id=v></video>",
        "const l=v.textTracks;H(l);const k=document.createElement('track');k.label='A';k.default=true;E(k);T('track',()=>D(k.track));\
         L.push('before');v.append(k);T('len',()=>l.length);T('same',()=>l[0]===k.track);L.push(A(l));\
         Promise.resolve().then(()=>L.push('micro '+A(l)));await task();L.push('task '+A(l));await wait(200);L.push(A(l))",
    );
    assert_eq!(
        log,
        lines(&[
            "track=\"subtitles,A,,,disabled\"",
            "before",
            "len=1",
            "same=true",
            "A:disabled",
            "micro A:disabled",
            "addtrack(TrackEvent,A,false,false,true,true)",
            "task A:showing",
            "change(Event,undefined,false,false,true,true)",
            "error(Event,false,false,3)",
            "A:showing",
        ])
    );
}

#[test]
fn list_order_and_events() {
    let (log, _) = case(
        "<video id=v></video>",
        "const l=v.textTracks;H(l);v.addTextTrack('captions','x1','en');const m=n=>{const k=document.createElement('track');k.label=n;return k};\
         const a=m('A'),b=m('B'),c=m('C');v.append(a,c);v.insertBefore(b,c);v.addTextTrack('subtitles','x2');L.push(A(l));\
         v.insertBefore(c,a);L.push(A(l));a.remove();L.push(A(l));await wait(200);v.append(a);L.push(A(l));await wait(100)",
    );
    assert_eq!(
        log,
        lines(&[
            "A:disabled B:disabled C:disabled x1:hidden x2:hidden",
            "C:disabled A:disabled B:disabled x1:hidden x2:hidden",
            "C:disabled B:disabled x1:hidden x2:hidden",
            "addtrack(TrackEvent,x1,false,false,true,true)",
            "change(Event,undefined,false,false,true,true)",
            "addtrack(TrackEvent,A,false,false,true,true)",
            "addtrack(TrackEvent,C,false,false,true,true)",
            "addtrack(TrackEvent,B,false,false,true,true)",
            "addtrack(TrackEvent,x2,false,false,true,true)",
            "change(Event,undefined,false,false,true,true)",
            "removetrack(TrackEvent,C,false,false,true,true)",
            "addtrack(TrackEvent,C,false,false,true,true)",
            "removetrack(TrackEvent,A,false,false,true,true)",
            "C:disabled B:disabled A:disabled x1:hidden x2:hidden",
            "addtrack(TrackEvent,A,false,false,true,true)",
        ])
    );
}

#[test]
fn mode_change_events() {
    let (log, _) = case(
        "<video id=v><track id=t label=A></video>",
        "await wait(50);const l=v.textTracks;H(l);t.track.mode='hidden';t.track.mode='hidden';t.track.mode='showing';t.track.mode='bogus';\
         L.push(t.track.mode);await wait(100);t.track.mode='showing';L.push('again');await wait(100);const x=v.addTextTrack('captions','x');\
         x.mode='showing';await wait(100);l.onchange=e=>L.push('onchange');T('onchange',()=>typeof l.onchange);x.mode='disabled';await wait(100)",
    );
    let change = "change(Event,undefined,false,false,true,true)";
    assert_eq!(
        log,
        lines(&["showing", change, change, "again", "addtrack(TrackEvent,x,false,false,true,true)", change, change, "onchange=\"function\"", change, "onchange"])
    );
}

/// Файл того же происхождения: запрос `track` в режиме `same-origin`, `readyState` — `LOADING`
/// в задаче загрузки, cues — до `load`. С `crossorigin` — режим `cors`.
#[test]
fn track_file_loads() {
    let js = "E(t);T('rs',()=>t.readyState);T('cues',()=>t.track.cues&&t.track.cues.length);task().then(()=>T('rs task',()=>t.readyState));\
              await wait(700);T('rs end',()=>t.readyState);T('mode',()=>t.track.mode);T('cues',()=>t.track.cues&&[...Array(t.track.cues.length)]\
              .map((_,i)=>{const c=t.track.cues[i];return [c.id,c.startTime,c.endTime,c.line,c.size,c.text].join(',')}).join(';'))";
    let ok = |r: &str| lines(&["rs=0", "cues=0", "rs task=1", r, "rs end=2", "mode=\"showing\"", "cues=\"a,0,1,1,50,hi;b,1,2,auto,100,yo\""]);
    let load = "load(Event,false,false,2)";
    assert_eq!(case("<video id=v><track id=t label=A src=/ok.vtt default></video>", js), (ok(load), vec!["/ok.vtt Track SameOrigin".into()]));
    assert_eq!(case("<video id=v crossorigin><track id=t label=A src=/ok.vtt default></video>", js).1, vec!["/ok.vtt Track Cors".to_string()]);
    assert_eq!(case("<video id=v><track id=t label=A src=/type.vtt default></video>", js).0, ok(load));
    assert_eq!(case("<video id=v><track id=t label=A src=/redir.vtt default></video>", js).0, ok(load));
    let data = "data:text/vtt,WEBVTT%0A%0Aa%0A00%3A00.000%20--%3E%2000%3A01.000%20line%3A1%20size%3A50%25%0Ahi%0A%0Ab%0A00%3A01.000%20--%3E%2000%3A02.000%0Ayo%0A";
    assert_eq!(case(&format!("<video id=v><track id=t label=A src=\"{data}\" default></video>"), js), (ok(load), vec![]));
    let cors = case("<video id=v crossorigin><track id=t label=A src=https://b.test/cors.vtt default></video>", js);
    assert_eq!(cors, (ok(load), vec!["X/cors.vtt Track Cors".into()]));
    // Выключенная дорожка не грузится.
    let (log, seen) = case("<video id=v><track id=t label=A src=/ok.vtt></video>", js);
    assert_eq!((log.as_str(), seen.len()), (lines(&["rs=0", "cues=null", "rs task=0", "rs end=0", "mode=\"disabled\"", "cues=null"]).as_str(), 0));
}

/// Ошибка: статус 404, тело без подписи, нет `src`, неразобранный URL, чужое происхождение без
/// `crossorigin` и с ним без разрешения CORS.
#[test]
fn track_file_errors() {
    let js = "E(t);T('rs',()=>t.readyState);task().then(()=>T('rs task',()=>t.readyState));await wait(700);T('rs end',()=>t.readyState);\
              T('cues',()=>t.track.cues.length)";
    let failed = lines(&["rs=0", "rs task=1", "error(Event,false,false,3)", "rs end=3", "cues=0"]);
    for src in ["src=/404.vtt", "src=/bad.vtt", "src=\"http://[\"", "src=https://b.test/ok.vtt crossorigin", "src=https://b.test/cors.vtt"] {
        let (src, co) = src.split_once(" crossorigin").map_or((src, ""), |(s, _)| (s, "crossorigin"));
        let html = format!("<video id=v {co}><track id=t label=A {src} default></video>");
        assert_eq!(case(&html, js).0, failed, "{src}");
    }
    // Без `src` и с пустым: отказ раньше задачи загрузки.
    let early = lines(&["rs=0", "error(Event,false,false,3)", "rs task=3", "rs end=3", "cues=0"]);
    assert_eq!(case("<video id=v><track id=t label=A default></video>", js).0, early);
    assert_eq!(case("<video id=v><track id=t label=A src='' default></video>", js).0, early);
}

/// Режим `same-origin` к чужому адресу: запроса нет, сообщение Blink `PrintAccessDeniedMessage`;
/// на перенаправлении к чужому адресу — тоже.
#[test]
fn same_origin_mode_denial() {
    let page = |src: &str| format!("{P}<video id=v><track id=t src={src} default></video><script>E(t)</script>");
    let msg = |u: &str| format!("Unsafe attempt to load URL {u} from frame with URL https://a.test/. Domains, protocols and ports must match.\n");
    let (log, console) = security(&page("https://b.test/ok.vtt"));
    assert_eq!((log.as_str(), console), ("error(Event,false,false,3)", vec![msg("https://b.test/ok.vtt")]));
    let (log, console) = security(&page("javascript:1"));
    assert_eq!((log.as_str(), console), ("error(Event,false,false,3)", vec![msg("javascript:1")]));
    let (log, console) = security(&page("/redirx.vtt"));
    assert_eq!((log.as_str(), console), ("error(Event,false,false,3)", vec![msg("https://b.test/ok.vtt")]));
    let (_, seen) = case("<video id=v><track id=t src=https://b.test/ok.vtt default></video>", "await wait(100)");
    assert!(seen.is_empty(), "{seen:?}");
}

/// `blob:` своего происхождения — тело из хранилища без сети и записи Resource Timing, при любом
/// типе и с фрагментом; отозванный, неизвестный, чужой и не WebVTT — `error`.
#[test]
fn track_from_blob_url() {
    let setup = "const W='WEBVTT\\n\\n00:00.000 --> 00:01.000\\nhi\\n',k=document.createElement('track');k.default=true;E(k);\
                 const url=(b,t)=>URL.createObjectURL(new Blob([b],{type:t||''}));";
    let end = ";v.append(k);T('rs',()=>k.readyState);await wait(300);T('rs',()=>k.readyState);T('n',()=>k.track.cues.length);\
               T('entry',()=>performance.getEntriesByType('resource').filter(e=>!e.name.endsWith('favicon.ico')).map(e=>e.initiatorType+' '+e.name.slice(0,17)+' '+e.responseStatus).join())";
    let ok = lines(&["rs=0", "load(Event,false,false,2)", "rs=2", "n=1", "entry=\"\""]);
    let bad = lines(&["rs=0", "error(Event,false,false,3)", "rs=3", "n=0", "entry=\"\""]);
    let foreign = "blob:http://other.test/7d9f1e6c-6d1c-4b7e-9d0b-0d6f3b1f2a11";
    for (js, want) in [
        ("k.src=url(W,'text/vtt')", ok.clone()),
        ("k.src=url(W,'application/zip')", ok.clone()),
        ("k.src=url(W)+'#x'", ok.clone()),
        ("v.crossOrigin='anonymous';k.src=url(W)", ok.clone()),
        ("k.src=url('hello')", bad.clone()),
        ("k.src=url('')", bad.clone()),
        ("k.src=url(W)+'?x'", bad.clone()),
        ("const u=url(W);URL.revokeObjectURL(u);k.src=u", bad.clone()),
        ("const u=url(W);k.src=u;URL.revokeObjectURL(u)", bad.clone()),
    ] {
        assert_eq!(case("<video id=v></video>", &format!("{setup}{js}{end}")).0, want, "{js}");
    }
    // Чужой: в Chrome есть и запись Resource Timing (`track`, статус 0) — долг в `SPEC.md` dom.
    for co in ["", "v.crossOrigin='anonymous';"] {
        let log = case("<video id=v></video>", &format!("{setup}{co}k.src='{foreign}'{end}")).0;
        assert!(log.starts_with("rs=0\nerror(Event,false,false,3)\nrs=3\nn=0\n"), "{co}: {log}");
    }
    // Документ `iframe`, в том числе с непрозрачным происхождением.
    for (sandbox, src) in [("", "url(W)"), ("", "parent.PU"), ("f.sandbox='allow-scripts';", "url(W)")] {
        let frame = format!("{P}<video id=v></video><script>(async()=>{{{setup}k.src={src}{end};parent.postMessage(L,'*')}})()</script>");
        let frame = format!("{frame:?}").replace("</script", "<\\/script");
        let js = format!(
            "window.PU=URL.createObjectURL(new Blob(['WEBVTT\\n\\n00:00.000 --> 00:01.000\\nhi\\n']));const f=document.createElement('iframe');\
             {sandbox}f.srcdoc={frame};const m=new Promise(r=>onmessage=e=>r(e.data));document.body.append(f);L.push(...await m)"
        );
        assert_eq!(case("", &js).0, ok, "{sandbox}{src}");
    }
    let page = format!("{P}<video id=v><track id=t src={foreign} default></video><script>E(t)</script>");
    let (log, console) = console(&page, "javascript");
    assert_eq!((log.as_str(), console), ("error(Event,false,false,3)", vec![format!("Not allowed to load local resource: {foreign}")]));
}

/// Страница с `media-src 'none'` и дорожкой `/ok.vtt`.
fn csp_page() -> String {
    format!(
        "{}<video id=v><track id=t src=/ok.vtt default></video><script>\
         document.addEventListener('securitypolicyviolation',e=>L.push('csp '+e.effectiveDirective+' '+e.blockedURI));E(t);\
         setTimeout(()=>T('rs',()=>t.readyState),400)</script>",
        P.replace("<meta charset=utf-8>", "<meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"media-src 'none'\">")
    )
}

/// CSP `media-src`: запроса нет, `error`, сообщение консоли Blink.
#[test]
fn csp_media_src_blocks_track() {
    let (_, seen) = raw(&csp_page());
    assert!(seen.is_empty(), "{seen:?}");
    let (log, console) = security(&csp_page());
    let msg = "Loading media from  'https://a.test/ok.vtt' violates the following Content Security Policy directive: \"media-src 'none'\". The action has been blocked.";
    assert_eq!((log.as_str(), console), ("error(Event,false,false,3)\nrs=3", vec![msg.to_owned()]));
}

/// Событие `securitypolicyviolation` при отказе CSP (Chrome 157).
#[test]
#[ignore = "долг CSP (dom/SPEC.md): события securitypolicyviolation нет"]
fn csp_violation_event_for_track() {
    let (log, _) = raw(&csp_page());
    assert_eq!(log, lines(&["error(Event,false,false,3)", "csp media-src https://a.test/ok.vtt", "rs=3"]));
}

/// Смена `src`: прежние cues уходят, тот же адрес повторно не запрашивается; смена режима и
/// `crossOrigin` медиа загрузку не повторяют.
#[test]
fn src_and_mode_changes() {
    let (log, seen) = case(
        "<video id=v><track id=t label=A src=/ok.vtt default></video>",
        "E(t);await wait(300);T('n',()=>t.track.cues.length);const c=t.track.cues;t.src='/404.vtt';T('rs',()=>t.readyState);\
         T('n',()=>t.track.cues.length);await wait(300);T('n',()=>t.track.cues.length);T('same',()=>c===t.track.cues);t.src='/404.vtt';\
         T('rs',()=>t.readyState);await wait(200);T('rs',()=>t.readyState);t.src='/ok.vtt';await wait(300);T('n',()=>t.track.cues.length);\
         t.removeAttribute('src');T('rs',()=>t.readyState);await wait(200);T('rs',()=>t.readyState);T('n',()=>t.track.cues.length)",
    );
    let (load, error) = ("load(Event,false,false,2)", "error(Event,false,false,3)");
    assert_eq!(log, lines(&[load, "n=2", "rs=2", "n=2", error, "n=0", "same=true", "rs=3", "rs=3", load, "n=2", "rs=2", error, "rs=3", "n=0"]));
    assert_eq!(seen, ["/ok.vtt Track SameOrigin", "/404.vtt Track SameOrigin", "/ok.vtt Track SameOrigin"]);
    let (log, seen) = case(
        "<video id=v><track id=t label=A src=/ok.vtt></video>",
        "E(t);await wait(150);T('rs',()=>t.readyState);t.track.mode='hidden';T('rs',()=>t.readyState);await task();T('rs task',()=>t.readyState);\
         await wait(300);T('rs',()=>t.readyState);T('n',()=>t.track.cues.length);t.track.mode='disabled';T('rs',()=>t.readyState);\
         T('cues',()=>t.track.cues);t.track.mode='showing';await wait(200)",
    );
    assert_eq!(log, lines(&["rs=0", "rs=0", "rs task=1", load, "rs=2", "n=2", "rs=2", "cues=null"]));
    assert_eq!(seen.len(), 1);
    // Новый `src` посреди загрузки: прежняя — `error`, затем новая.
    let (log, _) = case(
        "<video id=v><track id=t label=A src=/ok.vtt default></video>",
        "E(t);await task();t.src='/v/note.vtt';await wait(700);T('rs',()=>t.readyState);T('n',()=>t.track.cues.length)",
    );
    assert_eq!(log, lines(&[error, load, "rs=2", "n=2"]));
}

/// Дорожка вне документа грузится, как только её родитель — медиа-элемент; `load` окна её не ждёт.
#[test]
fn load_outside_document_and_window_load() {
    let (log, seen) = case(
        "",
        "const k=document.createElement('track');E(k);k.src='/ok.vtt';k.track.mode='showing';await wait(150);L.push('detached '+k.readyState);\
         const v=document.createElement('video');v.append(k);T('rs',()=>k.readyState);await wait(200);T('rs',()=>k.readyState)",
    );
    assert_eq!(log, lines(&["detached 0", "rs=0", "load(Event,false,false,2)", "rs=2"]));
    assert_eq!(seen.len(), 1);
    let (log, _) = raw(&format!(
        "{P}<script>addEventListener('load',()=>L.push('window load'))</script><video id=v><track id=t src=/ok.vtt default></video><script>E(t)</script>"
    ));
    assert_eq!(log, lines(&["window load", "load(Event,false,false,2)"]));
    let (log, _) = case("<video id=v><track id=t src=/ok.vtt default></video>", "E(t);await wait(300);\
        T('entry',()=>performance.getEntriesByType('resource').filter(e=>e.name.endsWith('.vtt')).map(e=>e.initiatorType+' '+e.responseStatus).join())");
    assert_eq!(log, lines(&["load(Event,false,false,2)", "entry=\"track 200\""]));
}

/// Разбор WebVTT: поля cues после загрузки файла `/v/<имя>.vtt`.
#[test]
fn webvtt_parsing() {
    let js = "E(t);await wait(400);T('rs',()=>t.readyState);T('n',()=>t.track.cues.length);for(const c of t.track.cues||[])L.push(JSON.stringify(\
              [c.id,c.startTime,c.endTime,c.pauseOnExit,c.vertical,c.snapToLines,c.line,c.position,c.size,c.align,c.region&&c.region.id,c.text]))";
    let run = |n: &str| case(&format!("<video id=v><track id=t src=/v/{n}.vtt default></video>"), js).0;
    let (load, error) = ("load(Event,false,false,2)\nrs=2", "error(Event,false,false,3)\nrs=3\nn=0");
    let cue = |id: &str, s: &str, e: &str, text: &str| format!("[\"{id}\",{s},{e},false,\"\",true,\"auto\",\"auto\",100,\"center\",null,\"{text}\"]");
    let ab = "n=2\n[\"a\",0,1,false,\"\",true,1,\"auto\",50,\"center\",null,\"hi\"]\n[\"b\",1,2,false,\"\",true,\"auto\",\"auto\",100,\"center\",null,\"yo\"]";
    for n in ["crlf", "cr", "bom"] {
        assert_eq!(run(n), format!("{load}\n{ab}"), "{n}");
    }
    for n in ["nosig", "sigbad", "short"] {
        assert_eq!(run(n), error, "{n}");
    }
    for n in ["sigtext", "header", "style", "noblank", "noend", "region"] {
        assert_eq!(run(n), format!("{load}\nn=1\n{}", cue("", "0", "1", "x")), "{n}");
    }
    assert_eq!(run("empty"), format!("{load}\nn=0"));
    assert_eq!(run("note"), format!("{load}\nn=2\n{}\n{}", cue("", "0", "1", "x"), cue("", "1", "2", "y")));
    assert_eq!(run("badtime"), format!("{load}\nn=1\n{}", cue("", "2", "3", "ok")));
    assert_eq!(run("order"), format!("{load}\nn=3\n{}\n{}\n{}", cue("", "1", "9", "e"), cue("", "3", "2", "rev"), cue("", "5", "6", "l")));
    assert_eq!(run("nohours"), format!("{load}\nn=1\n{}", cue("", "600.5", "601", "y")));
    assert_eq!(run("hours"), format!("{load}\nn=2\n{}\n{}", cue("", "3600", "360000", "x"), cue("", "3600", "7200", "y")));
    assert_eq!(run("dupid"), format!("{load}\nn=2\n{}\n{}", cue("a", "0", "1", "x"), cue("a", "0", "1", "y")));
    assert_eq!(run("arrow"), format!("{load}\nn=3\n{}\n{}\n{}", cue("", "0", "1", "x"), cue("", "2", "3", "y"), cue("", "4", "5", "z")));
    assert_eq!(run("nul"), format!("{load}\nn=1\n{}", cue("a\u{fffd}b", "0", "1", "x\u{fffd}y")));
    assert_eq!(run("tags"), format!("{load}\nn=1\n{}", cue("", "0", "1", "<b>x</b> <v Bob>hi</v> <00:00.500>z\\nline2")));
    assert_eq!(run("entities"), format!("{load}\nn=1\n{}", cue("", "0", "1", "&amp; &lt; &nbsp;|")));
    assert_eq!(
        run("settings"),
        lines(&[
            load,
            "n=3",
            "[\"\",0,1,false,\"rl\",false,10,20,30,\"end\",null,\"a\"]",
            "[\"\",0,1,false,\"\",true,-1,\"auto\",100,\"left\",null,\"b\"]",
            "[\"\",0,1,false,\"\",true,5,40,100,\"center\",null,\"c\"]",
        ])
    );
    assert_eq!(
        run("badsettings"),
        lines(&[
            load,
            "n=3",
            &cue("", "0", "1", "a"),
            "[\"\",0,1,false,\"\",true,1.5,\"auto\",100,\"center\",null,\"b\"]",
            "[\"\",0,1,false,\"\",true,2,\"auto\",10.5,\"center\",null,\"c\"]",
        ])
    );
}

/// `F(вставка)`: режимы дорожек всех медиа сразу после `вставка(d)`, порядок их `change` и исход
/// загрузки.
const F: &str = "const F=async(f,r)=>{f();const q=[...(r?r():d).querySelectorAll('video,audio')];\
    q.forEach((x,i)=>x.textTracks.addEventListener('change',()=>L.push('change'+i)));const Z=()=>q.map(x=>A(x.textTracks)).join('|');L.push(Z());\
    await wait(300);L.push(Z()+' '+q.map(x=>[...x.children].filter(k=>k.localName==='track').map(k=>k.readyState)).join('|'))};";

/// Разбор фрагмента: медиа-элемент снят со стека открытых (Blink `FinishParsingChildren`) —
/// дорожка `default` включена до возврата и грузится; добавленная позже выбирается задачей.
#[test]
fn fragment_parsed_tracks() {
    let video = "<video><track label=A src=/a.vtt default></video>";
    let run = |js: &str| case("<div id=d></div>", &format!("{F}const m='{video}';{js}"));
    let track = "<track label=A src=/a.vtt default>";
    let ok = |first: &str| (lines(&[first, "change0", "A:showing 2"]), vec!["/a.vtt Track SameOrigin".to_string()]);
    for js in [
        "await F(()=>{d.innerHTML=m})",
        "await F(()=>{d.innerHTML='<p></p>';d.firstChild.outerHTML=m})",
        "await F(()=>d.insertAdjacentHTML('beforeend',m))",
        "await F(()=>d.append(document.createRange().createContextualFragment(m)))",
        "await F(()=>d.setHTMLUnsafe(m))",
        "let s;await F(()=>{s=d.attachShadow({mode:'open'});s.innerHTML=m},()=>s)",
        "await F(()=>{const t=document.createElement('template');t.innerHTML=m;d.append(t.content)})",
        "const e=document.createElement('div');await F(()=>{e.innerHTML=m},()=>e)",
        "await F(()=>d.append(new DOMParser().parseFromString(m,'text/html').body.firstChild))",
    ] {
        assert_eq!(run(js), ok("A:showing"), "{js}");
    }
    // Контекст — сам медиа-элемент, он не разбирается; копия содержимого `template` — тоже: выбор — задачей.
    for js in [
        "await F(()=>{const t=document.createElement('template');t.innerHTML=m;d.append(t.content.cloneNode(true))})".to_owned(),
        format!("await F(()=>{{d.innerHTML='<video></video>';d.firstChild.innerHTML='{track}'}})"),
        format!("await F(()=>{{d.innerHTML='<video></video>';d.firstChild.insertAdjacentHTML('beforeend','{track}')}})"),
    ] {
        assert_eq!(run(&js), ok("A:disabled"), "{js}");
    }
    let later = "const v=d.firstChild,k=document.createElement('track');k.label='B';k.default=true;";
    let (log, seen) = run(&format!(
        "d.innerHTML='<video></video>';{later}k.src='/b.vtt';v.append(k);L.push(A(v.textTracks));await task();L.push(A(v.textTracks));await wait(300);L.push(k.readyState)"
    ));
    assert_eq!((log.as_str(), seen), ("B:disabled\nB:showing\n2", vec!["/b.vtt Track SameOrigin".into()]));
    let (log, _) = run(&format!(
        "d.innerHTML=m;{later}k.kind='chapters';await wait(300);v.append(k);L.push(A(v.textTracks));await task();L.push(A(v.textTracks))"
    ));
    assert_eq!(log, "A:showing B:disabled\nA:showing B:showing");
}

/// Незакрытые и вложенные медиа-элементы во фрагменте и в документе: выбор — при снятии со стека
/// открытых, внутренний раньше внешнего.
#[test]
fn media_elements_popped_in_stack_order() {
    let (a, b) = ("<track label=A src=/a.vtt default>", "<track label=B src=/b.vtt default>");
    let (outer, inner) = (["change0", "change1"], ["change1", "change0"]);
    for (html, in_document, order) in [
        (format!("<video>{a}"), "A:disabled", &outer[..1]),
        (format!("<div><video>{a}</div><p>x</p>"), "A:showing", &outer[..1]),
        (format!("<video>{a}<audio>{b}</audio></video>"), "A:showing|B:showing", &inner[..]),
        (format!("<video>{a}<audio>{b}"), "A:disabled|B:disabled", &inner[..]),
        (format!("<div><video>{a}<audio>{b}</div><p>"), "A:showing|B:showing", &inner[..]),
        (format!("<video>{a}</video><audio>{b}"), "A:showing|B:disabled", &outer[..]),
        (format!("<video>{a}<p><audio>{b}</audio>"), "A:disabled|B:showing", &inner[..]),
    ] {
        let two = order.len() == 2;
        let (all, end) = if two { ("A:showing|B:showing", "A:showing|B:showing 2|2") } else { ("A:showing", "A:showing 2") };
        let files: Vec<String> =
            order.iter().map(|o| format!("/{}.vtt Track SameOrigin", if *o == "change0" { "a" } else { "b" })).collect();
        let want = |first: &str| (lines(&[&[first], order, &[end]].concat()), files.clone());
        assert_eq!(case("<div id=d></div>", &format!("{F}await F(()=>{{d.innerHTML='{html}'}})")), want(all), "innerHTML {html}");
        assert_eq!(case(&html, &format!("{F}await F(()=>{{}},()=>document)")), want(in_document), "документ {html}");
    }
}

/// `dispatchEvent` на cue выключенной дорожки: события нет, возврат — `true` (Blink
/// `kCanceledBeforeDispatch` — не отмена обработчиком).
#[test]
fn dispatch_on_cue_of_disabled_track() {
    let (log, _) = case(
        "",
        "const v=document.createElement('video'),t=v.addTextTrack('captions','x'),c=new VTTCue(0,1,'x');t.addCue(c);const g=[];\
         c.addEventListener('q',e=>{g.push('q');e.preventDefault()});const e=new Event('q',{cancelable:true});t.mode='disabled';\
         T('off',()=>c.dispatchEvent(e));L.push(g.join()+S(e.target)+e.defaultPrevented+e.eventPhase+e.isTrusted);T('off2',()=>c.dispatchEvent(e));\
         t.mode='hidden';T('on',()=>c.dispatchEvent(e));L.push(g.join()+S(e.target)+e.defaultPrevented);T('plain',()=>c.dispatchEvent(new Event('z')));\
         t.mode='disabled';T('prevented',()=>c.dispatchEvent(e));L.push(g.join());T('uninit',()=>c.dispatchEvent(document.createEvent('Event')));\
         T('track',()=>t.dispatchEvent(new Event('z')))",
    );
    assert_eq!(
        log,
        lines(&[
            "off=true",
            "nullfalse0false",
            "off2=true",
            "on=false",
            "q[object VTTCue]true",
            "plain=true",
            "prevented=true",
            "q",
            "uninit!InvalidStateError: Failed to execute 'dispatchEvent' on 'EventTarget': The event provided is uninitialized.",
            "track=true",
        ])
    );
}

/// Число настройки больше `double` — отказ (Blink `VTTScanner::ScanDouble`), положение — уже после цифр.
#[test]
fn webvtt_number_overflow() {
    let (log, _) = case(
        "<video id=v><track id=t src=/v/overflow.vtt default></video>",
        "E(t);await wait(400);for(const c of t.track.cues)L.push(JSON.stringify([c.snapToLines,c.line,c.position,c.size]))",
    );
    let auto = "[true,\"auto\",\"auto\",100]";
    assert_eq!(
        log,
        lines(&["load(Event,false,false,2)", auto, "[true,-5,\"auto\",100]", auto, auto, "[true,1e+308,\"auto\",100]", auto, auto])
    );
}

#[test]
fn cue_and_event_constructors() {
    let (log, _) = case(
        "",
        "const c=new VTTCue(1,2,'<b>x</b>');T('str',()=>c);for(const k of ['line','position','size','align','region','positionAlign','lineAlign'])T(k,()=>c[k]);\
         T('nan',()=>new VTTCue(NaN,2,''));T('ninf',()=>new VTTCue(0,-Infinity,''));T('html',()=>{const f=c.getCueAsHTML();return f.nodeType+':'+f.firstChild.nodeName+':'+f.textContent});\
         const W=(k,x)=>T(k+'<-'+S(x),()=>{c[k]=x;return c[k]});W('endTime',NaN);W('line','bogus');W('position',101);W('align','left');W('align','middle');W('track',1);\
         T('ev',()=>new TrackEvent('x').track);T('create',()=>document.createEvent('TrackEvent'))",
    );
    assert_eq!(
        log,
        lines(&[
            "str=[object VTTCue]",
            "line=\"auto\"",
            "position=\"auto\"",
            "size=100",
            "align=\"center\"",
            "region=undefined",
            "positionAlign=undefined",
            "lineAlign=undefined",
            "nan!TypeError: Failed to construct 'VTTCue': The provided double value is non-finite.",
            "ninf!TypeError: Failed to construct 'VTTCue': The endTime is infinite.",
            "html=\"11:B:x\"",
            "endTime<-NaN!TypeError: Failed to set the 'endTime' property on 'TextTrackCue': The endTime is not a number.",
            "line<-\"bogus\"!TypeError: Failed to set the 'line' property on 'VTTCue': The provided value 'bogus' is not a valid enum value of type AutoKeyword.",
            "position<-101!IndexSizeError: Failed to set the 'position' property on 'VTTCue': The value provided (101) is outside the range [0, 100].",
            "align<-\"left\"=\"left\"",
            "align<-\"middle\"=\"left\"",
            "track<-1=null",
            "ev=null",
            "create!NotSupportedError: Failed to execute 'createEvent' on 'Document': The provided event type ('TrackEvent') is invalid.",
        ])
    );
}

/// Текст ошибки объединения `(VideoTrack or AudioTrack or TextTrack)?` у `TrackEventInit.track`:
/// `AudioTrack` и `VideoTrack` вне среза (в Chrome 157 за флагом `AudioVideoTracks`), генератор
/// сводит объединение к `TextTrack?` и пишет `Failed to convert value to 'TextTrack'.` — долг
/// генератора привязок (`bindings/gen`, текст ошибки по членам IDL), не этого крейта.
#[test]
#[ignore = "долг bindings/gen: текст ошибки объединения с членами вне среза"]
fn track_event_init_union_error_text() {
    let (log, _) = case("", "T('bad',()=>new TrackEvent('x',{track:{}}))");
    assert_eq!(
        log,
        "bad!TypeError: Failed to construct 'TrackEvent': Failed to read the 'track' property from 'TrackEventInit': The provided value is not of type '(AudioTrack or TextTrack or VideoTrack)'."
    );
}
