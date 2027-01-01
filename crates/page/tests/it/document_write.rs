#![forbid(unsafe_code)]
//! `document.write`/`writeln`/`open`/`close` и блокирующий разбор (ADR 034):
//! точка вставки, вложенные записи и скрипты, предел рекурсии, неявный
//! `open` после загрузки, события `open`/`close`, ошибки XML-документа,
//! документ без окна, предел глубины дерева. Ожидания сверены с Chrome 157.

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

fn page(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").unwrap()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join(' | ')").unwrap()
}

/// Запись встаёт в точку вставки сразу за скриптом; записанный скрипт
/// исполняется внутри `write`; `writeln` и несколько аргументов; запись из
/// записанного скрипта — перед хвостом внешней записи.
#[test]
fn insertion_point_and_nested() {
    let mut p = page(
        r#"<!DOCTYPE html><script>var log=[]</script><p id=a></p><script>document.write('<b id=w></b><script>log.push("n " + document.body.children.length + " " + !!document.getElementById("z"))<\/script>'); log.push('s ' + document.body.children.length); document.writeln('x'); document.write('y', 1, '<i id=i></i>'); log.push('i ' + !!document.getElementById('i'))</script><p id=z></p><script>document.write('<script>document.write("<u id=u></u>");document.writeln("v");log.push("inner " + !!document.getElementById("u"))<\/script>');log.push('outer ' + !!document.getElementById('u'))</script><script>log.push([...document.body.childNodes].map(n=>n.id||(n.nodeType==3?JSON.stringify(n.data):n.nodeName)).join())</script>"#,
    );
    assert_eq!(
        log(&mut p),
        r#"n 4 false | s 4 | i true | inner true | outer true | a,SCRIPT,w,SCRIPT,"x\ny1",i,z,SCRIPT,SCRIPT,u,"v\n",SCRIPT"#
    );
}

/// Предел вложенности записей (Blink — 21): 22-я запись игнорируется.
#[test]
fn write_recursion_limit() {
    let mut p = page(
        r#"<!DOCTYPE html><script>var log=[],c=0,m=0;function f(){c++;var d=c;document.write('<script>f()<\/script><b>'+d+'</b>');m=Math.max(m,document.getElementsByTagName('b').length)}f();log.push(c+' '+m+' '+document.getElementsByTagName('script').length)</script><p>end</p><script>log.push(document.getElementsByTagName('b').length+' '+document.body.lastElementChild.previousElementSibling.textContent)</script>"#,
    );
    assert_eq!(log(&mut p), "22 21 22 | 21 end");
}

/// `write` после загрузки — неявный `open`: прежнее дерево и слушатели
/// стёрты, документ без doctype в режиме quirks и остаётся «loading».
#[test]
fn implicit_open_after_load() {
    let mut p = page("<!DOCTYPE html><script>var log=[]</script><p>old</p>");
    p.evaluate(
        "setTimeout(() => { addEventListener('load', () => log.push('old load')); document.write('<p id=n>new</p>'); \
         log.push(document.readyState + ' ' + document.compatMode + ' ' + document.body.innerHTML) })",
    )
    .unwrap();
    idle(&mut p);
    p.evaluate("log.push('later ' + document.readyState)").unwrap();
    assert_eq!(log(&mut p), r#"loading BackCompat <p id="n">new</p> | later loading"#);
}

/// `open`/`close` после загрузки: «the end» нового разбора с `load` окна;
/// из слушателя `load` — без повторного `load`.
#[test]
fn open_close_events() {
    let go = "<!DOCTYPE html><script>var log=[];addEventListener('load',()=>log.push('old load'));\
              function go(){var d=document;d.open();addEventListener('load',()=>log.push('win load'));\
              d.addEventListener('DOMContentLoaded',()=>log.push('dcl'));log.push('after open '+d.readyState);\
              d.write('<p>n</p>');d.close();log.push('after close '+d.readyState+' '+d.compatMode)}</script>";
    let mut p = page(go);
    p.evaluate("log = []; setTimeout(go)").unwrap();
    idle(&mut p);
    assert_eq!(log(&mut p), "after open loading | dcl | win load | after close complete BackCompat");
    assert_eq!(p.evaluate("document.documentElement.outerHTML").unwrap(), "<html><head></head><body><p>n</p></body></html>");
    drop(p);

    let mut p = page(
        "<script>var log=[];addEventListener('load',function(){var d=document;d.open();\
         addEventListener('load',()=>log.push('win load'));log.push('after open '+d.readyState);d.write('<p>n</p>');d.close();\
         log.push('after close '+d.readyState);setTimeout(()=>log.push('later '+d.readyState),50)})</script>",
    );
    idle(&mut p);
    assert_eq!(log(&mut p), "after open loading | after close complete | later complete");
}

/// XML-документ — `InvalidStateError`; документ без окна: `write` открывает
/// его («loading», quirks), `close` завершает.
#[test]
fn xml_errors_and_windowless_document() {
    let mut p = page("<!DOCTYPE html>");
    let got = p
        .evaluate(
            "(()=>{const r=[];for(const f of ['write','writeln','open','close']){try{document.implementation.createDocument(null,'a')[f]('x');r.push(f+' ok')}catch(e){r.push(e.name+': '+e.message)}}\
             const d=document.implementation.createHTMLDocument('t');r.push(d.readyState);d.write('<p>q</p>');\
             r.push(d.readyState+' '+d.body.innerHTML+' '+d.compatMode);d.close();r.push(d.readyState);return r.join(' | ')})()",
        )
        .unwrap();
    assert_eq!(
        got,
        "InvalidStateError: Failed to execute 'write' on 'Document': Only HTML documents support write(). \
         | InvalidStateError: Failed to execute 'writeln' on 'Document': Only HTML documents support write(). \
         | InvalidStateError: Failed to execute 'open' on 'Document': Only HTML documents support open(). \
         | InvalidStateError: Failed to execute 'close' on 'Document': Only HTML documents support close(). \
         | complete | loading <p>q</p> BackCompat | complete"
    );
}

/// Предел глубины дерева разборщика (Blink — 512): глубже — к родителю.
#[test]
fn tree_depth_limit() {
    let mut p = page("<!DOCTYPE html>");
    let got = p
        .evaluate(
            "(()=>{const h='<div>'.repeat(600)+'<span>s</span>'+'</div>'.repeat(600);const d=new DOMParser().parseFromString(h,'text/html');\
             let n=d.body,k=0;while(n.firstElementChild&&n.firstElementChild.tagName=='DIV'){n=n.firstElementChild;k++}\
             const s=d.querySelector('span');let m=0,p=s;while(p.parentNode){p=p.parentNode;m++}\
             return k+' '+n.childElementCount+' '+[...n.children].map(e=>e.tagName).slice(-2)+' '+m+' '+s.childNodes.length+' '+s.parentNode.childElementCount})()",
        )
        .unwrap();
    assert_eq!(got, "511 0  513 1 91");
}
