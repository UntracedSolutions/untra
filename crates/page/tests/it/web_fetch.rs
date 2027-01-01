//! `Response`, `Request` и `Headers` с охранниками (Fetch Standard): конструкторы, проверки `init`,
//! тексты ошибок, миксин Body (чтение тела — промисами), `clone`, `redirect`, `error`.
//! Ожидания — значения Chrome 157, снятые `./x chrome` тем же выражением (промис — после `await`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Исход выражения как у сценария сверки: значение строкой (промис — после ожидания) или `Имя: сообщение`.
fn outcome(p: &mut Page, expr: &str) -> String {
    let src = format!(
        "globalThis.__r = undefined; (async () => {{ try {{ let v = (0, eval)({}); if (v && typeof v.then === 'function') v = await v; globalThis.__r = String(v); }} catch (e) {{ globalThis.__r = e.name + ': ' + e.message; }} }})(); 0",
        quote(expr)
    );
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"));
    idle(p);
    p.evaluate("globalThis.__r").unwrap_or_else(|e| format!("ошибка: {e}"))
}

const CASES: &[(&str, &str)] = &[
    (r#"(r=new Response('abc',{status:404,statusText:'Nope',headers:{'X-A':'b'}}),[r.status,r.statusText,r.ok,[...r.headers].join()].join('|'))"#, r#"404|Nope|false|content-type,text/plain;charset=UTF-8,x-a,b"#),
    (r#"new Response('a',{status:99})"#, r#"RangeError: Failed to construct 'Response': The status provided (99) is outside the range [200, 599]."#),
    (r#"new Response('a',{status:600})"#, r#"RangeError: Failed to construct 'Response': The status provided (600) is outside the range [200, 599]."#),
    (r#"new Response('a',{status:200.7}).status"#, r#"200"#),
    (r#"new Response('a',{status:'201'}).status"#, r#"201"#),
    (r#"new Response('a',{status:-1})"#, r#"RangeError: Failed to construct 'Response': The status provided (65535) is outside the range [200, 599]."#),
    (r#"new Response('a',{status:NaN})"#, r#"RangeError: Failed to construct 'Response': The status provided (0) is outside the range [200, 599]."#),
    (r#"new Response('a',{status:undefined}).status"#, r#"200"#),
    (r#"new Response('a',{status:null})"#, r#"RangeError: Failed to construct 'Response': The status provided (0) is outside the range [200, 599]."#),
    (r#"new Response('a',{status:204})"#, r#"TypeError: Failed to construct 'Response': Response with null body status cannot have body"#),
    (r#"new Response(null,{status:204}).status"#, r#"204"#),
    (r#"new Response(undefined,{status:204}).status"#, r#"204"#),
    (r#"new Response('',{status:204})"#, r#"TypeError: Failed to construct 'Response': Response with null body status cannot have body"#),
    (r#"new Response('a',{status:205})"#, r#"TypeError: Failed to construct 'Response': Response with null body status cannot have body"#),
    (r#"new Response('a',{status:304})"#, r#"TypeError: Failed to construct 'Response': Response with null body status cannot have body"#),
    (r#"new Response(null,{status:101})"#, r#"RangeError: Failed to construct 'Response': The status provided (101) is outside the range [200, 599]."#),
    (r#"new Response(null,{status:200,statusText:'a\nb'})"#, r#"TypeError: Failed to construct 'Response': Invalid statusText"#),
    (r#"new Response(null,{statusText:'é'}).statusText"#, r#"é"#),
    (r#"new Response(null,{statusText:'Ā'})"#, r#"TypeError: Failed to construct 'Response': Failed to read the 'statusText' property from 'ResponseInit': String contains non ISO-8859-1 code point."#),
    (r#"new Response(null,{statusText:'\t x'}).statusText"#, r#"	 x"#),
    (r#"new Response(null,{statusText:'a\x00'})"#, r#"TypeError: Failed to construct 'Response': Invalid statusText"#),
    (r#"new Response(null,{statusText:5}).statusText"#, r#"5"#),
    (r#"new Response(null,{statusText:null}).statusText"#, r#"null"#),
    (r#"new Response(null,5)"#, r#"TypeError: Failed to construct 'Response': The provided value is not of type 'ResponseInit'."#),
    (r#"new Response(null,'x')"#, r#"TypeError: Failed to construct 'Response': The provided value is not of type 'ResponseInit'."#),
    (r#"new Response(null,null).status"#, r#"200"#),
    (r#"new Response(null,undefined).status"#, r#"200"#),
    (r#"(r=new Response(new ArrayBuffer(2)),String(r.headers.get('content-type')))"#, r#"null"#),
    (r#"(r=new Response(5),r.headers.get('content-type'))"#, r#"text/plain;charset=UTF-8"#),
    (r#"(r=new Response({}),r.headers.get('content-type'))"#, r#"text/plain;charset=UTF-8"#),
    (r#"(r=new Response(true),r.headers.get('content-type'))"#, r#"text/plain;charset=UTF-8"#),
    (r#"(r=new Response('x'),r.headers.append('a','b'),r.headers.get('a'))"#, r#"b"#),
    (r#"(r=new Response('x'),r.headers.delete('content-type'),r.headers.has('content-type'))"#, r#"false"#),
    (r#"(r=new Response('x'),r.headers===r.headers)"#, r#"true"#),
    (r#"Object.prototype.toString.call(new Response())"#, r#"[object Response]"#),
    (r#"Response.prototype.constructor===Response"#, r#"true"#),
    (r#"(r=Response.redirect('http://example.com/x',301),[r.status,r.statusText,r.ok,r.type,r.headers.get('location'),[...r.headers].join()].join('|'))"#, r#"301||false|default|http://example.com/x|location,http://example.com/x"#),
    (r#"Response.redirect('http://example.com/x').status"#, r#"302"#),
    (r#"Response.redirect('http://a.com/x',307).status"#, r#"307"#),
    (r#"Response.redirect('http://a.com/x',308).status"#, r#"308"#),
    (r#"Response.redirect('http://a.com/x',303).status"#, r#"303"#),
    (r#"Response.redirect('http://a.com/x',302.5)"#, r#"[object Response]"#),
    (r#"Response.redirect('http://a.com/x',65838).status"#, r#"302"#),
    (r#"Response.redirect()"#, r#"TypeError: Failed to execute 'redirect' on 'Response': 1 argument required, but only 0 present."#),
    (r#"Response.redirect('http://a.com/ x y').headers.get('location')"#, r#"http://a.com/%20x%20y"#),
    (r#"Response.redirect('http://a.com/é').headers.get('location')"#, r#"http://a.com/%C3%A9"#),
    (r#"Response.redirect('http://a.com/x').headers.append('a','b')"#, r#"TypeError: Failed to execute 'append' on 'Headers': Headers are immutable"#),
    (r#"Response.redirect('a:b').status"#, r#"302"#),
    (r#"Response.redirect('http://a.com/x').url"#, r#""#),
    (r#"Response.redirect('http://a.com/x').redirected"#, r#"false"#),
    (r#"Response.redirect('http://a.com/x').type"#, r#"default"#),
    (r#"(r=new Response('abc'),r.text(),r.text())"#, r#"TypeError: Failed to execute 'text' on 'Response': body stream already read"#),
    (r#"(r=new Response('abc'),r.text(),r.arrayBuffer())"#, r#"TypeError: Failed to execute 'arrayBuffer' on 'Response': body stream already read"#),
    (r#"(r=new Response('abc'),r.text().then(()=>r.text()).catch(e=>e.name+': '+e.message))"#, r#"TypeError: Failed to execute 'text' on 'Response': body stream already read"#),
    (r#"(r=new Response(),r.text(),r.text())"#, r#""#),
    (r#"(r=new Response('abc'),r.clone().text())"#, r#"abc"#),
    (r#"(r=new Response('abc'),r.text(),r.clone())"#, r#"TypeError: Failed to execute 'clone' on 'Response': Response body is already used"#),
    (r#"(r=new Response('abc',{status:201,statusText:'x'}),c=r.clone(),[c.status,c.statusText,c.type,c.url,c.redirected].join())"#, r#"201,x,default,,false"#),
    (r#"(r=new Response('é'),r.arrayBuffer().then(b=>b.byteLength+' '+(b instanceof ArrayBuffer)))"#, r#"2 true"#),
    (r#"(r=new Response('é'),r.bytes().then(b=>b.length+' '+(b instanceof Uint8Array)))"#, r#"2 true"#),
    (r#"(r=new Response('é'),r.blob().then(b=>b.type))"#, r#"text/plain;charset=utf-8"#),
    (r#"(r=new Response(new Uint8Array([0xef,0xbb,0xbf,0x61,0xff])),r.text().then(t=>JSON.stringify(t)))"#, r#""a�""#),
    (r#"(r=new Response(new Uint8Array([1,2,3,4,5]).subarray(1,3)),r.bytes().then(b=>b.join()))"#, r#"2,3"#),
    (r#"(r=new Response(new DataView(new ArrayBuffer(3))),r.bytes().then(b=>b.length))"#, r#"3"#),
    (r#"(a=new Uint8Array([1,2]),r=new Response(a),a[0]=9,r.bytes().then(b=>b.join()))"#, r#"1,2"#),
    (r#"(r=new Response('a=1'),r.formData())"#, r#"TypeError: Failed to fetch"#),
    (r#"(r=new Response(),r.formData())"#, r#"TypeError: Invalid MIME type"#),
    (r#"Response.prototype.text.call({})"#, r#"TypeError: Failed to execute 'text' on 'Response': Illegal invocation"#),
    (r#"Response.prototype.text.length"#, r#"0"#),
    (r#"Object.getOwnPropertyDescriptor(Response.prototype,'bodyUsed').get.call({})"#, r#"TypeError: Illegal invocation"#),
    (r#"Response.prototype.clone.call({})"#, r#"TypeError: Illegal invocation"#),
    (r#"Response.prototype.ok"#, r#"TypeError: Illegal invocation"#),
    (r#"new Request('http://a.com').url"#, r#"http://a.com/"#),
    (r#"new Request()"#, r#"TypeError: Failed to construct 'Request': 1 argument required, but only 0 present."#),
    (r#"new Request({toString(){return 'http://b.com/'}}).url"#, r#"http://b.com/"#),
    (r#"new Request('http://u:p@a.com/')"#, r#"TypeError: Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: http://u:p@a.com/"#),
    (r#"new Request('http://:p@a.com/')"#, r#"TypeError: Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: http://:p@a.com/"#),
    (r#"new Request('http://u@a.com/')"#, r#"TypeError: Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: http://u@a.com/"#),
    (r#"new Request('a:b').url"#, r#"a:b"#),
    (r#"new Request('data:text/plain,x').url"#, r#"data:text/plain,x"#),
    (r#"new Request('blob:http://a.com/x').url"#, r#"blob:http://a.com/x"#),
    (r#"new Request('javascript:1').url"#, r#"javascript:1"#),
    (r#"new Request('file:///a').url"#, r#"file:///a"#),
    (r#"new Request('about:blank').url"#, r#"about:blank"#),
    (r#"new Request('ftp://a.com/').url"#, r#"ftp://a.com/"#),
    (r#"new Request('http://a.com/#frag').url"#, r#"http://a.com/#frag"#),
    (r#"new Request('http://a.com/\ud800').url"#, r#"http://a.com/%EF%BF%BD"#),
    (r#"(a=new Request('http://a.com/x'),b=new Request(a),[a===b,b.url,b.method,b.mode,b.credentials,b.cache,b.redirect,b.referrer,b.bodyUsed].join())"#, r#"false,http://a.com/x,GET,cors,same-origin,default,follow,about:client,false"#),
    (r#"Object.prototype.toString.call(new Request('http://a.com/'))"#, r#"[object Request]"#),
    (r#"Request.length"#, r#"1"#),
    (r#"Request.prototype.clone.call({})"#, r#"TypeError: Illegal invocation"#),
    (r#"Request.prototype.text.call({})"#, r#"TypeError: Failed to execute 'text' on 'Request': Illegal invocation"#),
    (r#"Request.prototype.text.length"#, r#"0"#),
    (r#"(a=new Request('http://a.com/x'),a.text())"#, r#""#),
    (r#"(a=new Request('http://a.com/x'),a.text(),a.bodyUsed)"#, r#"false"#),
    (r#"(a=new Request('http://a.com/x'),a.text(),a.text())"#, r#""#),
    (r#"(a=new Request('http://a.com/x'),a.clone().text())"#, r#""#),
    (r#"(a=new Request('http://a.com/x'),a.formData())"#, r#"TypeError: Invalid MIME type"#),
    (r#"(a=new Request('http://a.com/x'),a.arrayBuffer().then(b=>b.byteLength))"#, r#"0"#),
    (r#"(a=new Request('http://a.com/x'),a.blob().then(b=>b.size+JSON.stringify(b.type)))"#, r#"0"""#),
    (r#"(a=new Request('http://a.com/x'),a.headers.append('x-a','b'),a.headers.append('host','b'),[...a.headers].join())"#, r#"x-a,b"#),
    (r#"(a=new Request('http://a.com/x'),a.headers===a.headers)"#, r#"true"#),
    (r#"(a=new Request('http://a.com/x'),a.headers.constructor===Headers)"#, r#"true"#),
    (r#"(a=new Request('http://a.com/x'),Object.getOwnPropertyDescriptor(Request.prototype,'url').get.call({}))"#, r#"TypeError: Illegal invocation"#),
    (r#"(a=new Request('http://a.com/x'),a.url='z',a.url)"#, r#"http://a.com/x"#),
    (r#"(h=new Headers(),h.append('host','x'),h.has('host'))"#, r#"true"#),
    (r#"(h=new Headers([['set-cookie','a'],['Set-Cookie','b']]),h.getSetCookie().join())"#, r#"a,b"#),
    (r#"(h=new Headers([['set-cookie','a'],['Set-Cookie','b']]),[...h].join('|'))"#, r#"set-cookie,a|set-cookie,b"#),
    (r#"(h=new Headers([['set-cookie','a'],['x','b'],['Set-Cookie','b']]),[...h].join('|'))"#, r#"set-cookie,a|set-cookie,b|x,b"#),
    (r#"(h=new Headers(),h.getSetCookie())"#, r#""#),
    (r#"Headers.prototype.getSetCookie.length"#, r#"0"#),
    (r#"(a=new Request('http://a.com/',{method:'POST',body:'x'}),b=new Request(a),[a.bodyUsed,b.bodyUsed,b.method,b.headers.get('content-type')].join())"#, r#"true,false,POST,text/plain;charset=UTF-8"#),
    (r#"(a=new Request('http://a.com/',{method:'POST',body:'x'}),a.text(),new Request(a))"#, r#"TypeError: Failed to construct 'Request': Cannot construct a Request with a Request object that has already been used."#),
    (r#"(a=new Request('http://a.com/',{method:'POST',body:'x'}),a.text(),a.clone())"#, r#"TypeError: Failed to execute 'clone' on 'Request': Request body is already used"#),
    (r#"(a=new Request('http://a.com/',{method:'POST',body:'x'}),a.text().then(t=>t))"#, r#"x"#),
    (r#"(a=new Request('http://a.com/',{method:'post'}),a.method)"#, r#"POST"#),
    (r#"(a=new Request('http://a.com/',{method:'patch'}),a.method)"#, r#"patch"#),
    (r#"(a=new Request('http://a.com/',{method:'Delete'}),a.method)"#, r#"DELETE"#),
    (r#"(a=new Request('http://a.com/',{method:'foo'}),a.method)"#, r#"foo"#),
    (r#"(a=new Request('http://a.com/',{method:'CONNECT'}))"#, r#"TypeError: Failed to construct 'Request': 'CONNECT' HTTP method is unsupported."#),
    (r#"(a=new Request('http://a.com/',{method:'trace'}))"#, r#"TypeError: Failed to construct 'Request': 'trace' HTTP method is unsupported."#),
    (r#"(a=new Request('http://a.com/',{method:'TrAcK'}))"#, r#"TypeError: Failed to construct 'Request': 'TrAcK' HTTP method is unsupported."#),
    (r#"(a=new Request('http://a.com/',{method:'a b'}))"#, r#"TypeError: Failed to construct 'Request': 'a b' is not a valid HTTP method."#),
    (r#"(a=new Request('http://a.com/',{method:''}))"#, r#"TypeError: Failed to construct 'Request': '' is not a valid HTTP method."#),
    (r#"(a=new Request('http://a.com/',{method:'get',body:'x'}))"#, r#"TypeError: Failed to construct 'Request': Request with GET/HEAD method cannot have body."#),
    (r#"(a=new Request('http://a.com/',{body:'x'}))"#, r#"TypeError: Failed to construct 'Request': Request with GET/HEAD method cannot have body."#),
    (r#"(a=new Request('http://a.com/',{method:'HEAD',body:'x'}))"#, r#"TypeError: Failed to construct 'Request': Request with GET/HEAD method cannot have body."#),
    (r#"(a=new Request('http://a.com/',{body:null}),a.method)"#, r#"GET"#),
    (r#"(a=new Request('http://a.com/',{body:undefined}),a.method)"#, r#"GET"#),
    (r#"(a=new Request('http://a.com/',{mode:'navigate'}))"#, r#"TypeError: Failed to construct 'Request': Cannot construct a Request with a RequestInit whose mode member is set as 'navigate'."#),
    (r#"(a=new Request('http://a.com/',{mode:'foo'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'mode' property from 'RequestInit': The provided value 'foo' is not a valid enum value of type RequestMode."#),
    (r#"(a=new Request('http://a.com/',{mode:'no-cors',method:'PUT'}))"#, r#"TypeError: Failed to construct 'Request': 'PUT' is unsupported in no-cors mode."#),
    (r#"(a=new Request('http://a.com/',{mode:'no-cors',method:'POST'}),a.mode)"#, r#"no-cors"#),
    (r#"(a=new Request('http://a.com/',{mode:'same-origin'}),a.mode)"#, r#"same-origin"#),
    (r#"(a=new Request('http://a.com/',{cache:'only-if-cached'}))"#, r#"TypeError: Failed to construct 'Request': 'only-if-cached' can be set only with 'same-origin' mode"#),
    (r#"(a=new Request('http://a.com/',{cache:'only-if-cached',mode:'same-origin'}),a.cache)"#, r#"only-if-cached"#),
    (r#"(a=new Request('http://a.com/',{cache:'only-if-cached',mode:'no-cors'}))"#, r#"TypeError: Failed to construct 'Request': 'only-if-cached' can be set only with 'same-origin' mode"#),
    (r#"(a=new Request('http://a.com/',{cache:'no-store',credentials:'include',redirect:'manual',integrity:'sha256-x',keepalive:true,referrerPolicy:'origin'}),[a.cache,a.credentials,a.redirect,a.integrity,a.keepalive,a.referrerPolicy].join())"#, r#"no-store,include,manual,sha256-x,true,origin"#),
    (r#"(a=new Request('http://a.com/',{referrer:'http://a.com/x'}),a.referrer)"#, r#"about:client"#),
    (r#"(a=new Request('http://a.com/',{referrer:''}),JSON.stringify(a.referrer))"#, r#""""#),
    (r#"(a=new Request('http://a.com/',{referrer:'about:client'}),a.referrer)"#, r#"about:client"#),
    (r#"(a=new Request('http://a.com/',{referrer:'http://b.com/'}),a.referrer)"#, r#"about:client"#),
    (r#"(a=new Request('http://a.com/',{referrer:'http://['}))"#, r#"TypeError: Failed to construct 'Request': Referrer 'http://[' is not a valid URL."#),
    (r#"(a=new Request('http://a.com/',{referrer:'about:blank'}),a.referrer)"#, r#"about:client"#),
    (r#"(a=new Request('http://a.com/',{headers:{'content-type':'a/b'},body:'x',method:'POST'}),a.headers.get('content-type'))"#, r#"a/b"#),
    (r#"(a=new Request('http://a.com/',{body:'x',method:'POST'}),a.headers.get('content-type'))"#, r#"text/plain;charset=UTF-8"#),
    (r#"(a=new Request('http://a.com/',{body:new Uint8Array(2),method:'POST'}),String(a.headers.get('content-type')))"#, r#"null"#),
    (r#"(a=new Request('http://a.com/',{body:'é',method:'POST'}),a.arrayBuffer().then(b=>b.byteLength))"#, r#"2"#),
    (r#"(a=new Request('http://a.com/',{keepalive:true,body:'x',method:'POST'}),a.keepalive)"#, r#"true"#),
    (r#"(a=new Request('http://a.com/',{duplex:'half'}),a.duplex)"#, r#"half"#),
    (r#"(a=new Request('http://a.com/',{duplex:'full'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'duplex' property from 'RequestInit': The provided value 'full' is not a valid enum value of type RequestDuplex."#),
    (r#"(a=new Request('http://a.com/',{integrity:5}),a.integrity)"#, r#"5"#),
    (r#"(a=new Request('http://a.com/',{headers:{'a':'b'}}),[...a.headers].join())"#, r#"a,b"#),
    (r#"(a=new Request('http://a.com/',{headers:new Headers({'a':'b'})}),[...a.headers].join())"#, r#"a,b"#),
    (r#"(a=new Request(new Request('http://a.com/',{headers:{'a':'b'}}),{headers:{'c':'d'}}),[...a.headers].join())"#, r#"c,d"#),
    (r#"(a=new Request(new Request('http://a.com/',{headers:{'a':'b'}})),[...a.headers].join())"#, r#"a,b"#),
    (r#"(a=new Request('http://a.com/',5))"#, r#"TypeError: Failed to construct 'Request': The provided value is not of type 'RequestInit'."#),
    (r#"(a=new Request('http://a.com/','x'))"#, r#"TypeError: Failed to construct 'Request': The provided value is not of type 'RequestInit'."#),
    (r#"(a=new Request('http://a.com/',null),a.method)"#, r#"GET"#),
    (r#"(a=new Request('http://a.com/',{signal:5}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'signal' property from 'RequestInit': Failed to convert value to 'AbortSignal'."#),
    (r#"(a=new Request('http://a.com/',{body:new URLSearchParams('a=1'),method:'POST'}),a.headers.get('content-type'))"#, r#"application/x-www-form-urlencoded;charset=UTF-8"#),
    (r#"(a=new Request('http://a.com/',{body:new Blob(['x'],{type:'t/x'}),method:'POST'}),a.headers.get('content-type'))"#, r#"t/x"#),
    (r#"(a=new Request('http://a.com/',{priority:'high'}),a.method)"#, r#"GET"#),
    (r#"(a=new Request('http://a.com/',{priority:'foo'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'priority' property from 'RequestInit': The provided value 'foo' is not a valid enum value of type FetchPriority."#),
    (r#"(a=new Request('http://a.com/',{body:'x',method:'POST',keepalive:true}),a.bodyUsed)"#, r#"false"#),
    (r#"(a=new Request('http://a.com/',{referrerPolicy:'foo'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'referrerPolicy' property from 'RequestInit': The provided value 'foo' is not a valid enum value of type ReferrerPolicy."#),
    (r#"(a=new Request('http://a.com/',{credentials:'foo'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'credentials' property from 'RequestInit': The provided value 'foo' is not a valid enum value of type RequestCredentials."#),
    (r#"(a=new Request('http://a.com/',{cache:'foo'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'cache' property from 'RequestInit': The provided value 'foo' is not a valid enum value of type RequestCache."#),
    (r#"(a=new Request('http://a.com/',{redirect:'foo'}))"#, r#"TypeError: Failed to construct 'Request': Failed to read the 'redirect' property from 'RequestInit': The provided value 'foo' is not a valid enum value of type RequestRedirect."#),
    (r#"(a=new Request('http://a.com/',{method:'POST',body:'x'}),a.clone().text())"#, r#"x"#),
    (r#"(a=new Request('http://a.com/',{method:'POST',body:'x'}),b=a.clone(),[a.bodyUsed,b.bodyUsed].join())"#, r#"false,false"#),
    (r#"(a=new Request('http://a.com/',{method:'PUT',body:'x'}),a.formData())"#, r#"TypeError: Failed to fetch"#),
    (r#"(a=new Request('http://a.com/',{method:'PUT',body:new URLSearchParams('q=1'),headers:{}}),a.formData().then(f=>f.get('q')))"#, r#"1"#),
    (r#"(r=Response.json({a:1,b:[true,null]}),r.text().then(t=>t+'|'+r.headers.get('content-type')+'|'+r.status))"#, r#"{"a":1,"b":[true,null]}|application/json|200"#),
    (r#"Response.json(undefined)"#, r#"TypeError: Failed to execute 'json' on 'Response': The data is not JSON serializable"#),
    (r#"Response.json(()=>1)"#, r#"TypeError: Failed to execute 'json' on 'Response': The data is not JSON serializable"#),
    (r#"Response.json(Symbol())"#, r#"TypeError: Failed to execute 'json' on 'Response': The data is not JSON serializable"#),
    (r#"Response.json(1n)"#, r#"TypeError: Failed to execute 'json' on 'Response': Do not know how to serialize a BigInt"#),
    (r#"(a={},a.a=a,Response.json(a))"#, r#"TypeError: Failed to execute 'json' on 'Response': Converting circular structure to JSON
    --> starting at object with constructor 'Object'
    --- property 'a' closes the circle"#),
    (r#"Response.json({toJSON(){throw new RangeError('q')}})"#, r#"RangeError: q"#),
    (r#"Response.json('x',{status:201,statusText:'c',headers:{'content-type':'a/b'})"#, r#"SyntaxError: Unexpected token ')'"#),
    (r#"(r=Response.json('x',{status:201,statusText:'c'}),[r.status,r.statusText].join())"#, r#"201,c"#),
    (r#"Response.json(1,{status:204})"#, r#"TypeError: Failed to execute 'json' on 'Response': Response with null body status cannot have body"#),
    (r#"Response.json(1,{status:99})"#, r#"RangeError: Failed to execute 'json' on 'Response': The status provided (99) is outside the range [200, 599]."#),
    (r#"Response.json(1,{headers:{'x':'y'}}).headers.get('content-type')"#, r#"application/json"#),
    (r#"Response.json()"#, r#"TypeError: Failed to execute 'json' on 'Response': 1 argument required, but only 0 present."#),
    (r#"Response.length"#, r#"0"#),
    (r#"Response.json.length"#, r#"1"#),
    (r#"Response.error().type"#, r#"error"#),
    (r#"(r=Response.error(),Object.getOwnPropertyNames(r).length)"#, r#"0"#),
    (r#"new Response(new Blob(['x'],{type:'T/Y'})).headers.get('content-type')"#, r#"t/y"#),
    (r#"new Response(new Blob(['x'])).headers.get('content-type')"#, r#"null"#),
    (r#"new Response(new File(['x'],'f',{type:'a/b'})).headers.get('content-type')"#, r#"a/b"#),
    (r#"new Response(new URLSearchParams('a=1')).headers.get('content-type')"#, r#"application/x-www-form-urlencoded;charset=UTF-8"#),
    (r#"new Response(new URLSearchParams('a=1&b=%20')).text()"#, r#"a=1&b=+"#),
    (r#"new Response(new Blob(['xy'])).text()"#, r#"xy"#),
    (r#"new Response(new FormData()).headers.get('content-type').replace(/[A-Za-z0-9]{16}$/,'X')"#, r#"multipart/form-data; boundary=----WebKitFormBoundaryX"#),
    (r#"(f=new FormData(),f.append('a','1'),new Response(f).text().then(t=>JSON.stringify(t.replace(/WebKitFormBoundary[A-Za-z0-9]{16}/g,'B'))))"#, r#""------B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n------B--\r\n""#),
    (r#"new Response(new Uint8Array([104,105]).buffer).text()"#, r#"hi"#),
    (r#"new Response(new Uint16Array([0x6968])).text()"#, r#"hi"#),
    (r#"new Response(new DataView(new ArrayBuffer(2))).headers.get('content-type')"#, r#"null"#),
    (r#"new Response(Symbol())"#, r#"TypeError: Failed to construct 'Response': Cannot convert a Symbol value to a string"#),
    (r#"new Response({toString(){throw new RangeError('boom')}})"#, r#"RangeError: boom"#),
    (r#"new Response({toString(){return 'ts'}}).text()"#, r#"ts"#),
    (r#"new Response(5).text()"#, r#"5"#),
    (r#"new Response([1,2]).text()"#, r#"1,2"#),
    (r#"new Response(new Response('q')).text()"#, r#"[object Response]"#),
    (r#"new Response(null).text()"#, r#""#),
    (r#"new Response(undefined).headers.get('content-type')"#, r#"null"#),
    (r#"new Response(Object.create(Blob.prototype))"#, r#"[object Response]"#),
    (r#"Response.json({toJSON(){throw new TypeError('q')}})"#, r#"TypeError: q"#),
    (r#"Response.json({toJSON(){throw new Error('q')}})"#, r#"Error: q"#),
    (r#"Response.json({toJSON(){throw 5}})"#, r#"undefined: undefined"#),
    (r#"Response.json({get a(){throw new TypeError('g')}})"#, r#"TypeError: g"#),
    (r#"Response.json({toJSON(){throw new SyntaxError('s')}})"#, r#"SyntaxError: s"#),
    (r#"Request.prototype.json.call({})"#, r#"TypeError: Failed to execute 'json' on 'Request': Illegal invocation"#),
    (r#"new Request('http://a.com/').json()"#, r#"SyntaxError: Unexpected end of input"#),
    (r#"String(new Request('/x').url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/x"#),
    (r#"String(new Request('').url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/"#),
    (r#"String(new Request('x').url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/x"#),
    (r#"String(new Request('?q#f').url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/?q#f"#),
    (r#"String(new Request('//b.com/p').url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://b.com/p"#),
    (r#"String(new Request(null).url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/null"#),
    (r#"String(new Request({}).url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/[object%20Object]"#),
    (r#"String(new Request(5).url).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/5"#),
    (r#"String(Response.redirect('/x').headers.get('location')).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/x"#),
    (r#"String(Response.redirect('::').headers.get('location')).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/::"#),
    (r#"String(Response.redirect('').headers.get('location')).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/"#),
    (r#"String(Response.redirect('?a').headers.get('location')).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/?a"#),
    (r#"String(new Request('http://a.com/',{referrer:'/x'}).referrer).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/x"#),
    (r#"String(new Request('http://a.com/',{referrer:'http://a.com/x'}).referrer).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"about:client"#),
    (r#"String(new Request('http://a.com/',{referrer:location.origin+'/y'}).referrer).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/y"#),
    (r#"String(new Request('/x',{referrer:'?q'}).referrer).replace(/127\.0\.0\.1:\d+/g,'H')"#, r#"http://H/?q"#),
    (r#"String(Response.error().type)"#, r#"error"#),
    (r#"(r=Response.error(),[r.status,r.statusText,r.ok,r.type,r.url,r.redirected].join('|'))"#, r#"0||false|error||false"#),
    (r#"Response.error().headers.append('a','b')"#, r#"TypeError: Failed to execute 'append' on 'Headers': Headers are immutable"#),
    (r#"Response.error.length"#, r#"0"#),
    (r#"Response.error().text()"#, r#""#),
    (r#"new Response('{"a":1}').json().then(v=>JSON.stringify(v))"#, r#"{"a":1}"#),
    (r#"new Response('{').json()"#, r#"SyntaxError: Failed to execute 'json' on 'Response': Expected property name or '}' in JSON at position 1 (line 1 column 2)"#),
    (r#"new Response('').json()"#, r#"SyntaxError: Failed to execute 'json' on 'Response': Unexpected end of JSON input"#),
    (r#"new Response().json()"#, r#"SyntaxError: Unexpected end of input"#),
    (r#"new Response('abc').json()"#, r#"SyntaxError: Failed to execute 'json' on 'Response': Unexpected token 'a', "abc" is not valid JSON"#),
    (r#"new Response('[1,').json()"#, r#"SyntaxError: Failed to execute 'json' on 'Response': Unexpected end of JSON input"#),
    (r#"new Response('{"a":1,"a":2}').json().then(v=>JSON.stringify(v))"#, r#"{"a":2}"#),
    (r#"new Response('﻿1').json().then(v=>typeof v)"#, r#"number"#),
    (r#"(r=new Response('{"a":1}'),r.json(),r.bodyUsed)"#, r#"true"#),
    (r#"(r=new Response('1'),r.text(),r.json())"#, r#"TypeError: Failed to execute 'json' on 'Response': body stream already read"#),
    (r#"(r=new Response(),r.json(),r.bodyUsed)"#, r#"false"#),
    (r#"Response.json({a:1}).json().then(v=>JSON.stringify(v))"#, r#"{"a":1}"#),
    (r#"Response.prototype.json.call({})"#, r#"TypeError: Failed to execute 'json' on 'Response': Illegal invocation"#),
    (r#"Response.prototype.json.length"#, r#"0"#),
];

#[test]
fn matches_chrome() {
    let mut p = load();
    let mut bad = Vec::new();
    for (expr, want) in CASES {
        let got = outcome(&mut p, expr);
        if got != *want {
            bad.push(format!("{expr}\n  Chrome: {want}\n  у нас:  {got}"));
        }
    }
    assert!(bad.is_empty(), "{} из {} расходятся:\n{}", bad.len(), CASES.len(), bad.join("\n"));
}

/// Порядок промисов чтения (Chrome 157, `./x chrome`): пустое тело — сразу, до микрозадачи,
/// непустое — задачей, до таймера 0 мс, поставленного позже.
#[test]
fn read_order_matches_chrome() {
    let mut p = load();
    p.evaluate(
        "globalThis.l = []; new Response('abc').text().then(v => l.push('text' + v));
         new Response('').arrayBuffer().then(v => l.push('ab' + v.byteLength));
         new Response('x').bytes().then(v => l.push('bytes' + v.length));
         new Response().text().then(() => l.push('nobody'));
         setTimeout(() => l.push('t0'), 0); setTimeout(() => l.push('t1'), 1);
         Promise.resolve().then(() => l.push('micro')); 0",
    )
    .expect("сценарий");
    idle(&mut p);
    assert_eq!(p.evaluate("l.join()").expect("исход"), "nobody,micro,textabc,ab0,bytes1,t0,t1");
}
