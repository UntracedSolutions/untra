#![forbid(unsafe_code)]
//! `<style>.sheet` в документе без окна (Blink `StyleElement::Process`: достаточно подключённости):
//! `createHTMLDocument`, `DOMParser`, документ содержимого `template`. Ожидания сняты с Chrome for
//! Testing 157 по этим же сценариям.

use std::sync::Arc;
use std::time::{Duration, Instant};
use untra_page::{LoadOptions, Page, RunLimits, Url};

const PRELUDE: &str = "const S=s=>s?[s instanceof CSSStyleSheet,s.type,s.href,s.title,s.disabled,s.ownerNode&&s.ownerNode.localName,s.cssRules.length].join('|'):String(s);\
const parse=t=>new DOMParser().parseFromString(t,'text/html');const o=[];";

fn run(script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("профиль");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body style='margin:0'></body></html>", opts).expect("загрузка");
    p.evaluate(&format!("{{{PRELUDE}{script};o.join('\\n')}}")).expect("сценарий")
}

#[test]
fn scripted_style_has_sheet() {
    let docs = [
        "document.implementation.createHTMLDocument('x')",
        "document.createElement('template').content.ownerDocument",
        "document.implementation.createDocument(null,'r')",
        "parse('')",
    ];
    for doc in docs {
        let got = run(&format!(
            "const d={doc},s=d.createElementNS('http://www.w3.org/1999/xhtml','style');o.push(S(s.sheet));\
             (d.head||d.documentElement||d).appendChild(s);o.push(S(s.sheet),s.sheet===s.sheet,d.styleSheets.length,d.styleSheets[0]===s.sheet);\
             const t=s.sheet;o.push(t.insertRule('b{{color:blue}}',0),t.insertRule('@media print{{i{{top:0}}}}',1),t.cssRules[0].cssText,t.cssRules.length,s.textContent==='');\
             t.cssRules[0].style.color='green';o.push(t.cssRules[0].cssText);t.deleteRule(0);o.push(t.cssRules.length);\
             s.textContent='u{{}}v{{}}';o.push(s.sheet===t,t.ownerNode,S(s.sheet));\
             s.type='x';o.push(S(s.sheet));s.type='text/css';o.push(S(s.sheet));s.remove();o.push(S(s.sheet))"
        ));
        let want = "null\ntrue|text/css|||false|style|0\ntrue\n1\ntrue\n0\n1\nb { color: blue; }\n2\ntrue\nb { color: green; }\n1\n\
            false\n\ntrue|text/css|||false|style|2\nnull\ntrue|text/css|||false|style|2\nnull";
        assert_eq!(got, want, "{doc}");
    }
}

#[test]
fn parsed_style_has_sheet_and_link_has_none() {
    let got = run(
        "const d=parse('<style title=q media=print>a{color:red}</style><link rel=stylesheet href=\"data:text/css,a{}\">');\
         o.push(S(d.querySelector('style').sheet),S(d.querySelector('link').sheet),d.styleSheets.length);\
         const x=new DOMParser().parseFromString('<svg xmlns=\"http://www.w3.org/2000/svg\"><style>a{}</style></svg>','image/svg+xml');\
         o.push(S(x.styleSheets[0]),x.styleSheets.length);\
         const h=d.body.appendChild(d.createElement('div')).attachShadow({mode:'open'});h.innerHTML='<style>z{}</style>';\
         o.push(S(h.querySelector('style').sheet),h.styleSheets.length,d.styleSheets.length)",
    );
    let want = "true|text/css||q|false|style|1\nnull\n1\ntrue|text/css|||false|style|1\n1\ntrue|text/css|||false|style|1\n1\n1";
    assert_eq!(got, want);
}

/// Режим разбора — документа элемента, а не окна (здесь окно — без quirks).
#[test]
fn quirks_come_from_own_document() {
    let got = run(
        "for(const p of ['','<!DOCTYPE html>']){const s=parse(p+'<style>@import \"data:text/css,a{}\";a{letter-spacing:5}</style>').querySelector('style').sheet;\
         o.push(s.cssRules.length,s.cssRules[0].cssText,s.cssRules[1].cssText);s.disabled=true;o.push(s.disabled,s.ownerNode.sheet===s)}",
    );
    let import = "2\n@import url(\"data:text/css,a{}\");";
    assert_eq!(got, format!("{import}\na {{ letter-spacing: 5px; }}\ntrue\ntrue\n{import}\na {{ }}\ntrue\ntrue"));
}

/// Перенос между документами: таблица каждый раз новая, стиль окна меняет только таблица окна.
#[test]
fn move_between_documents() {
    let got = run(
        "const d=document.implementation.createHTMLDocument('x'),s=document.createElement('style'),c=getComputedStyle(document.body);\
         const p=()=>o.push(S(s.sheet),c.paddingTop+' '+c.paddingLeft,document.styleSheets.length);\
         s.textContent='body{padding-top:7px}';d.head.appendChild(s);const a=s.sheet;a.insertRule('body{padding-left:9px}',0);p();\
         document.head.appendChild(s);o.push(s.sheet===a,a.ownerNode);p();\
         const b=s.sheet;b.insertRule('body{padding-left:11px}',0);p();\
         d.body.appendChild(s);o.push(s.sheet===b,b.ownerNode);p();s.sheet.insertRule('body{padding-left:13px!important}',0);p()",
    );
    let want = "true|text/css|||false|style|2\n0px 0px\n0\nfalse\n\ntrue|text/css|||false|style|1\n7px 0px\n1\n\
        true|text/css|||false|style|2\n7px 11px\n1\nfalse\n\ntrue|text/css|||false|style|1\n0px 0px\n0\n\
        true|text/css|||false|style|2\n0px 0px\n0";
    assert_eq!(got, want);
}

/// Кадр снят: таблица есть у `<style>`, вставленного до снятия (и не прочитанного), а после правки
/// или вставки без контекста исполнения — нет.
#[test]
fn removed_frame_keeps_sheets_made_before() {
    let got = run(
        "const v=x=>x.sheet?'S'+x.sheet.cssRules.length:String(x.sheet);\
         const mk=d=>{const s=d.createElement('style');s.textContent='a{}b{}';return s};\
         const go=f=>{const i=document.body.appendChild(document.createElement('iframe')),d=i.contentDocument,s=mk(d);o.push(f(i,d,s).join())};\
         go((i,d,s)=>{d.head.append(s);i.remove();return[v(s),d.styleSheets.length,s.sheet===s.sheet,s.sheet.insertRule('q{}',0),v(s)]});\
         go((i,d,s)=>{d.head.append(s);const t=s.sheet;i.remove();return[v(s),s.sheet===t]});\
         go((i,d,s)=>{i.remove();d.head.append(s);return[v(s),d.styleSheets.length]});\
         go((i,d,s)=>{d.head.append(s);i.remove();s.textContent='c{}';return[v(s),d.styleSheets.length]});\
         go((i,d,s)=>{d.head.append(s);i.remove();s.type='x';const a=v(s);s.type='';return[a,v(s)]});\
         go((i,d,s)=>{const t=mk(d);d.head.append(s,t);i.remove();s.firstChild.data='c{}';t.append('q{}');return[v(s),v(t)]});\
         go((i,d,s)=>{const g=d.createElement('div');g.append(s);d.body.append(g);i.remove();const r=[v(s)];g.remove();r.push(v(s));d.body.append(g);r.push(v(s));document.body.append(g);r.push(v(s));g.remove();return r});\
         go((i,d,s)=>{const h=d.body.appendChild(d.createElement('div'));h.attachShadow({mode:'open'}).append(s);i.remove();\
           const g=d.createElement('div'),t=mk(d);g.attachShadow({mode:'open'}).append(t);d.body.append(g);return[v(s),v(t)]});\
         go((i,d,s)=>{const j=d.body.appendChild(d.createElement('iframe')),k=j.contentDocument,a=mk(k),b=mk(k);k.head.append(a);i.remove();k.head.append(b);return[v(a),v(b)]});\
         go((i,d,s)=>{const c=d.implementation.createHTMLDocument(''),a=mk(c),b=mk(c);c.head.append(a);i.remove();c.head.append(b);\
           const n=d.implementation.createHTMLDocument(''),e=mk(n);n.head.append(e);return[v(a),v(b),v(e)]})",
    );
    let want = "S2,1,true,0,S3\nS2,true\nnull,0\nnull,0\nnull,null\nnull,null\nS2,null,null,S2\nS2,null\nS2,null\nS2,S2,null";
    assert_eq!(got, want);
}

/// CSP окна-создателя и `<style>` документа без окна (Blink `ContentSecurityPolicy::AllowInline`):
/// политики — кадра `about:blank` с `<meta>`.
const CSP: &str = "const v=x=>x.sheet?'S':String(x.sheet);\
    const fr=(...p)=>{const i=document.body.appendChild(document.createElement('iframe'));for(const c of p){const m=i.contentDocument.createElement('meta');\
      m.httpEquiv='Content-Security-Policy';m.content=c;i.contentDocument.head.append(m)}return i};\
    const mk=(d,n,t)=>{const s=d.createElement('style');if(n)s.nonce=n;s.textContent=t===undefined?'b{}':t;return s};\
    const put=(d,...a)=>{const s=mk(d,...a);d.head.append(s);return v(s)};\
    const three=d=>[put(d),put(d,'ok'),put(d,'','a{}')].join();\
    const doc=i=>i.contentDocument.implementation.createHTMLDocument('');";

#[test]
fn creator_policy_decides_inline_style() {
    let got = run(&format!(
        "{CSP}for(const p of [[],[\"style-src 'self'\"],['style-src *'],[\"style-src 'none'\"],[\"default-src 'self'\"],[\"style-src-elem 'self'\"],\
           [\"style-src-attr 'none'\"],[\"script-src 'none'\"],[\"style-src 'unsafe-inline'\"],[\"default-src 'none'; style-src 'unsafe-inline'\"],\
           [\"style-src 'unsafe-inline'\",\"default-src 'self'\"],[\"style-src 'nonce-ok'\"],[\"style-src 'unsafe-inline' 'nonce-ok'\"],\
           [\"style-src 'sha256-X1RutGBrXCt9KkSaXMK7tHftWiRscFHOhxsS8tv8hBk='\"],[\"style-src 'unsafe-inline' 'sha256-X1RutGBrXCt9KkSaXMK7tHftWiRscFHOhxsS8tv8hBk='\"],[\"style-src 'sha384-m4Zcd9m9Kerya2aMKZ9CuL1yv7QLjdpmEo79GaQCk1uO2U4trsxWuyqSJsOzpOru'\"],\
           [\"style-src 'sha512-GjEFt1gdx685tkNd/X1oQ7P2hHQT9vza3JnltzPZh0ye7is9mQeIz1p1B6fPQhTe1/gM9I/bAXm8CL+qVGK9jw=='\"],\
           [\"style-src 'nonce-ok'\",\"style-src 'sha256-X1RutGBrXCt9KkSaXMK7tHftWiRscFHOhxsS8tv8hBk='\"]]){{\
           const d=doc(fr(...p));o.push(three(d)+' '+d.styleSheets.length)}}"
    ));
    let want = "S,S,S 3\nnull,null,null 0\nnull,null,null 0\nnull,null,null 0\nnull,null,null 0\nnull,null,null 0\nS,S,S 3\nS,S,S 3\nS,S,S 3\nS,S,S 3\nnull,null,null 0\nnull,S,null 1\nnull,S,null 1\nnull,null,S 1\nnull,null,S 1\nnull,null,S 1\nnull,null,S 1\nnull,null,null 0";
    assert_eq!(got, want);
}

/// Документ создателя: чужой `DOMParser`, вложенное создание, `template`, перенос между
/// документами, снятый кадр; у окна без политик ограничений нет.
#[test]
fn creator_policy_is_of_the_creating_window() {
    let got = run(&format!(
        "{CSP}const i=fr(\"style-src 'nonce-ok'\"),w=i.contentWindow,t='<style>b{{}}</style><style nonce=ok>b{{}}</style>';\
         const all=d=>[...d.querySelectorAll('style')].map(v).join();\
         o.push(all(new w.DOMParser().parseFromString(t,'text/html')),all(parse(t)));\
         const c=doc(i),m=document.implementation.createHTMLDocument('');\
         o.push(three(c.implementation.createHTMLDocument('')),three(m));\
         const x=c.createElement('template').content,s=mk(x.ownerDocument);x.ownerDocument.append(s);o.push(v(s));\
         const y=mk(m);m.head.append(y);const r=[v(y)];c.head.append(y);r.push(v(y));m.head.append(y);r.push(v(y));o.push(r.join());\
         const g=c.createElement('div');g.innerHTML=t;const a=all(g);c.body.append(g);o.push(a,all(g));\
         const h=c.body.appendChild(c.createElement('div')),z=mk(c);h.attachShadow({{mode:'open'}}).append(z);o.push(v(z));\
         const q=c.createElementNS('http://www.w3.org/2000/svg','style');q.textContent='b{{}}';c.body.append(q);o.push(c.styleSheets.length);\
         i.remove();o.push(three(c))"
    ));
    let want = "null,S\nS,S\nnull,S,null\nS,S,S\nnull\nS,null,S\nnull,null\nnull,S\nnull\n1\nnull,S,null";
    assert_eq!(got, want);
}

/// Решают `nonce`, текст и политики на момент вставки или правки, а не чтения `sheet`.
#[test]
fn creator_policy_applies_at_mutation() {
    let got = run(&format!(
        "{CSP}const i=fr(\"style-src 'nonce-ok'\"),c=doc(i),add=(...a)=>{{const s=mk(c,...a);c.head.append(s);return s}};\
         let s=add();s.nonce='ok';const r=[v(s)];s.media='print';r.push(v(s));s.firstChild.data='q{{}}';r.push(v(s));o.push(r.join());\
         s=add('ok');s.nonce='no';const l=[v(s)];s.append('q{{}}');l.push(v(s));s.nonce='ok';s.type='x';l.push(v(s));s.type='text/css';l.push(v(s));o.push(l.join());\
         s=add('ok');const t=s.sheet;s.nonce='no';s.textContent='q{{}}';o.push([v(s),t.ownerNode].join());\
         s=add('ok');s.nonce='no';s.remove();c.head.append(s);o.push(v(s));\
         const j=fr(),d=doc(j),a=mk(d),b=mk(d),e=mk(d);d.head.append(a,b);const f=v(a);const m=j.contentDocument.createElement('meta');\
         m.httpEquiv='Content-Security-Policy';m.content=\"style-src 'self'\";j.contentDocument.head.append(m);d.head.append(e);o.push([f,v(a),v(b),v(e)].join());\
         a.textContent='c{{}}';o.push(v(a));\
         const k=doc(fr(\"style-src 'sha256-X1RutGBrXCt9KkSaXMK7tHftWiRscFHOhxsS8tv8hBk='\")),n=mk(k,'','a{{}}');k.head.append(n);const p=[v(n)];n.append(' ');p.push(v(n));\
         n.lastChild.remove();p.push(v(n));n.firstChild.data='z{{}}';n.firstChild.data='a{{}}';p.push(v(n));n.firstChild.remove();p.push(v(n));o.push(p.join());\
         const u=doc(fr(\"style-src 'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU='\")),y=mk(u,'','a{{}}');u.head.append(y);const z=[v(y)];y.firstChild.remove();z.push(v(y));o.push(z.join())"
    ));
    let want = "null,null,S\nS,null,null,S\nnull,\nnull\nS,S,S,null\nnull\nS,null,S,S,null\nnull,S";
    assert_eq!(got, want);
}

/// Начальный документ кадра (с адресом `about:blank`) уходит, а окно остаётся (Blink
/// `ShouldReuseDOMWindow`): его таблицы и документы, созданные им, живут, новых таблиц он не
/// получает. Снятие другого кадра ответа не меняет.
#[test]
fn replaced_initial_document_keeps_sheets() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("профиль"))),
        url: Some(Url::parse("https://a.test/").unwrap()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><iframe id=i></iframe>", opts).expect("загрузка");
    p.evaluate(
        "var v=x=>x.sheet?'S':String(x.sheet),mk=d=>{const s=d.createElement('style');s.textContent='b{}';return s},\
         d=i.contentDocument,a=mk(d),b=mk(d),e=mk(d),g=mk(d),w=i.contentWindow;d.head.append(a,b,e);var bs=b.sheet,\
         c=d.implementation.createHTMLDocument(''),c1=mk(c),c2=mk(c),c3=mk(c);c.head.append(c1,c2);i.srcdoc='<p>';0",
    )
    .expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    let got = p
        .evaluate(
            "{const o=[i.contentWindow===w,i.contentDocument===d,d.defaultView,v(a),v(b),b.sheet===bs,d.styleSheets.length];\
             d.head.append(g);e.textContent='c{}';c2.textContent='c{}';c.head.append(c3);\
             const n=d.implementation.createHTMLDocument(''),n1=mk(n);n.head.append(n1);\
             o.push([g,e,c1,c2,c3,n1].map(v));document.body.appendChild(document.createElement('iframe')).remove();\
             o.push([a,b,g,e].map(v));String(o)}",
        )
        .expect("сценарий");
    assert_eq!(got, "true,false,,S,S,true,3,null,null,S,S,S,null,S,S,null,null");
}

/// Замер снятия и вставки поддерева из 20 000 элементов в документе с окном (печать, без порога)
/// после `setup`. Отметки — на потоке, порядок случаев влияет на кучу: каждый — своим процессом.
fn subtree_removal(setup: &str) {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    p.evaluate(setup).expect("подготовка");
    p.evaluate(
        "var r=document.createElement('div');for(let i=0;i<2000;i++){const d=document.createElement('div');\
         for(let j=0;j<9;j++)d.append(document.createElement('p'));r.append(d)}document.body.append(r);0",
    )
    .expect("дерево");
    let mut ms: Vec<f64> = (0..25)
        .map(|_| {
            let t = Instant::now();
            p.evaluate("for(let i=0;i<20;i++){r.remove();document.body.append(r)}0").expect("снятие");
            t.elapsed().as_secs_f64() * 1000. / 20.
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    eprintln!("мс: {:.3} {:.3}", ms[0], ms[12]);
}

#[test]
#[ignore = "замер"]
fn subtree_removal_plain() {
    subtree_removal("0");
}

#[test]
#[ignore = "замер"]
fn subtree_removal_csp() {
    subtree_removal(
        "{const m=document.createElement('meta');m.httpEquiv='Content-Security-Policy';m.content=\"style-src 'self'\";document.head.append(m)}0",
    );
}

#[test]
#[ignore = "замер"]
fn subtree_removal_lost_frame() {
    subtree_removal("document.body.appendChild(document.createElement('iframe')).remove();0");
}
