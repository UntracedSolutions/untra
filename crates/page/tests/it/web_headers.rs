//! Headers (Fetch Standard §5.2) и URLSearchParams.
//! Ожидания — значения Chrome 157, снятые `./x chrome` тем же выражением.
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
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    p
}

/// Строка JS в кавычках.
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

/// Исход выражения: значение строкой или `Имя: сообщение` исключения.
fn outcome(p: &mut Page, expr: &str) -> String {
    let src = format!(
        "(() => {{ try {{ return String((0, eval)({})); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()",
        quote(expr)
    );
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const CASES: &[(&str, &str)] = &[
    ("(h=new Headers(),h.append('B',' x \\n'),h.append('a','1'),h.append('A','2'),h.append('set-cookie','c1'),h.append('Set-Cookie','c2'),h.set('b','z'),JSON.stringify([...h])+h.get('a')+JSON.stringify(h.getSetCookie())+h.get('set-cookie'))", "[[\"a\",\"1, 2\"],[\"b\",\"z\"],[\"set-cookie\",\"c1\"],[\"set-cookie\",\"c2\"]]1, 2[\"c1\",\"c2\"]c1, c2"),
    ("(h=new Headers(),h.append('x-a','1'),h.append('x-b','2'),h.append('x-a','3'),h.set('X-A','9'),JSON.stringify([...h]))", "[[\"x-a\",\"9\"],[\"x-b\",\"2\"]]"),
    ("(h=new Headers(),h.append('b','1'),h.append('a','2'),h.append('b','3'),h.delete('A'),JSON.stringify([...h.entries()]))", "[[\"b\",\"1, 3\"]]"),
    ("(h=new Headers(),h.append('b','1'),h.append('a','2'),JSON.stringify([[...h.keys()],[...h.values()]]))", "[[\"a\",\"b\"],[\"2\",\"1\"]]"),
    ("(h=new Headers(),h.append('Content-Type','text/html'),h.get('content-type')+h.has('CONTENT-TYPE')+h.has('x'))", "text/htmltruefalse"),
    ("(h=new Headers(),h.get('x'))", "null"),
    ("(h=new Headers(),h.getSetCookie().length)", "0"),
    ("(h=new Headers(),h.append('x','  \\t a b \\t '),JSON.stringify(h.get('x')))", "\"a b\""),
    ("(h=new Headers(),h.append('x',''),JSON.stringify(h.get('x')))", "\"\""),
    ("(h=new Headers(),h.append('x','a'),h.append('x',''),h.append('x','b'),JSON.stringify(h.get('x')))", "\"a, , b\""),
    ("(h=new Headers(),h.append('x','é'),h.get('x').charCodeAt(0))", "233"),
    ("(h=new Headers(),h.append('é','x'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.append('a b','x'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.append('a','x\\0'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid value"),
    ("(h=new Headers(),h.append('a','x\\ny'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid value"),
    ("(h=new Headers(),h.append('a','x\\ry'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid value"),
    ("(h=new Headers(),h.append('a','Ā'))", "TypeError: Failed to execute 'append' on 'Headers': String contains non ISO-8859-1 code point."),
    ("(h=new Headers(),h.append('','x'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.append('a:b','x'))", "TypeError: Failed to execute 'append' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.append(\"!#$%&'*+-.^_`|~09azAZ\",'x'),[...h][0][0])", "!#$%&'*+-.^_`|~09azaz"),
    ("(h=new Headers(),h.append('a','x\\x7f\\x80\\xff'),h.get('a').length)", "4"),
    ("(h=new Headers(),h.append('a','x\\ty'),h.get('a'))", "x\u{9}y"),
    ("(h=new Headers(),h.get(''))", "TypeError: Failed to execute 'get' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.get('a b'))", "TypeError: Failed to execute 'get' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.has('a b'))", "TypeError: Failed to execute 'has' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.delete('a b'))", "TypeError: Failed to execute 'delete' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.set('a b','x'))", "TypeError: Failed to execute 'set' on 'Headers': Invalid name"),
    ("(h=new Headers(),h.set('a','x\\0'))", "TypeError: Failed to execute 'set' on 'Headers': Invalid value"),
    ("(h=new Headers(),h.append('a'))", "TypeError: Failed to execute 'append' on 'Headers': 2 arguments required, but only 1 present."),
    ("(h=new Headers(),h.append())", "TypeError: Failed to execute 'append' on 'Headers': 2 arguments required, but only 0 present."),
    ("(h=new Headers(),h.get())", "TypeError: Failed to execute 'get' on 'Headers': 1 argument required, but only 0 present."),
    ("(h=new Headers(),h.has())", "TypeError: Failed to execute 'has' on 'Headers': 1 argument required, but only 0 present."),
    ("(h=new Headers(),h.delete())", "TypeError: Failed to execute 'delete' on 'Headers': 1 argument required, but only 0 present."),
    ("(h=new Headers(),h.set('a'))", "TypeError: Failed to execute 'set' on 'Headers': 2 arguments required, but only 1 present."),
    ("(h=new Headers(),h.append(undefined,'x'),[...h][0][0])", "undefined"),
    ("(h=new Headers(),h.append(1,2),JSON.stringify([...h]))", "[[\"1\",\"2\"]]"),
    ("(h=new Headers(),h.append('a',null),h.get('a'))", "null"),
    ("(h=new Headers(),h.append('Set-Cookie','a=1; Path=/'),h.append('set-cookie','b=2'),h.append('x','y'),JSON.stringify([...h])+JSON.stringify(h.getSetCookie())+h.get('Set-Cookie'))", "[[\"set-cookie\",\"a=1; Path=/\"],[\"set-cookie\",\"b=2\"],[\"x\",\"y\"]][\"a=1; Path=/\",\"b=2\"]a=1; Path=/, b=2"),
    ("(h=new Headers(),h.append('z','1'),h.append('set-cookie','a'),h.append('a','1'),h.append('set-cookie','b'),JSON.stringify([...h]))", "[[\"a\",\"1\"],[\"set-cookie\",\"a\"],[\"set-cookie\",\"b\"],[\"z\",\"1\"]]"),
    ("(h=new Headers(),h.append('B','1'),h.append('a','1'),h.append('_','1'),h.append('-','1'),h.append('Z','1'),JSON.stringify([...h.keys()]))", "[\"-\",\"_\",\"a\",\"b\",\"z\"]"),
    ("(h=new Headers(),h.append('a','1'),h.append('b','2'),h.append('c','3'),r=[],h.forEach((v,k,o)=>{r.push(k+v);if(k=='a')h.delete('b')}),r.join())", "a1,c3"),
    ("(h=new Headers(),h.append('a','1'),h.append('c','3'),it=h.keys(),r=[it.next().value],h.append('b','2'),r.push(it.next().value),r.push(it.next().value),r.push(it.next().done),r.join())", "a,b,c,true"),
    ("(h=new Headers(),h.append('a','1'),it=h.entries(),it.next(),h.append('b','2'),JSON.stringify(it.next())+JSON.stringify(it.next()))", "{\"done\":false,\"value\":[\"b\",\"2\"]}{\"done\":true}"),
    ("(h=new Headers(),h.append('b','1'),h.append('c','1'),it=h.keys(),it.next(),h.delete('b'),JSON.stringify(it.next())+JSON.stringify(it.next()))", "{\"done\":true}{\"done\":true}"),
    ("(h=new Headers(),h.append('a','1'),h.forEach(1))", "TypeError: Failed to execute 'forEach' on 'Headers': parameter 1 is not of type 'Function'."),
    ("(h=new Headers(),h.forEach())", "TypeError: Failed to execute 'forEach' on 'Headers': 1 argument required, but only 0 present."),
    ("(h=new Headers(),h.append('a','1'),r=[],h.forEach(function(v,k,o){r.push(v,k,o===h,this.t)},{t:5}),r.join())", "1,a,true,5"),
    ("Object.prototype.toString.call(new Headers())", "[object Headers]"),
    ("Object.prototype.toString.call(new Headers().entries())", "[object Headers Iterator]"),
    ("Object.getOwnPropertyNames(Headers.prototype).join()", "append,delete,get,getSetCookie,has,set,entries,forEach,keys,values,constructor"),
    ("Headers.length + ',' + Headers.prototype.append.length+ ',' + Headers.prototype.get.length+ ',' + Headers.prototype.delete.length+ ',' + Headers.prototype.getSetCookie.length+ ',' + Headers.prototype.forEach.length", "0,2,1,1,0,1"),
    ("Headers.prototype[Symbol.iterator] === Headers.prototype.entries", "true"),
    ("Object.getPrototypeOf(new Headers().entries()) === Object.getPrototypeOf(new Headers().keys())", "true"),
    ("Object.prototype.toString.call(Object.getPrototypeOf(new Headers().entries()))", "[object Headers Iterator]"),
    ("Object.getOwnPropertyNames(Object.getPrototypeOf(new Headers().entries())).join()", "next"),
    ("Object.getPrototypeOf(Object.getPrototypeOf(new Headers().entries())) === Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()))", "true"),
    ("Headers.prototype.get.call({}, 'a')", "TypeError: Illegal invocation"),
    ("Headers.prototype.entries.call({})", "TypeError: Illegal invocation"),
    ("Headers.prototype.getSetCookie.call({})", "TypeError: Illegal invocation"),
    ("new Headers().entries().next.call({})", "TypeError: Illegal invocation"),
    ("(h=new Headers(),JSON.stringify(h.entries().next()))", "{\"done\":true}"),
    ("(it=new Headers().keys(),it[Symbol.iterator]()===it)", "true"),
    ("(h=new Headers(),Object.keys(h).length)", "0"),
    ("(a=new URLSearchParams(),Object.prototype.toString.call(a.keys())+Object.getPrototypeOf(a.keys())[Symbol.toStringTag])", "[object URLSearchParams Iterator]URLSearchParams Iterator"),
    ("Object.getPrototypeOf(new URL('http://a.com/?a=1').searchParams.entries()) === Object.getPrototypeOf(new URL('http://a.com/?a=1').searchParams.keys())", "true"),
    ("Object.getOwnPropertyNames(Object.getPrototypeOf(new URL('http://a.com/?a=1').searchParams.entries())).join()", "next"),
    ("URLSearchParams.length+','+URLSearchParams.prototype.append.length+','+URLSearchParams.prototype.delete.length+','+URLSearchParams.prototype.get.length+','+URLSearchParams.prototype.has.length+','+URLSearchParams.prototype.set.length+','+URLSearchParams.prototype.sort.length+','+URLSearchParams.prototype.forEach.length", "0,2,1,1,1,2,0,1"),
    ("URL.prototype.constructor === URL && webkitURL === URL", "true"),
    ("(p=new URLSearchParams(),p.size)", "0"),
    ("(p=new URLSearchParams(),p.append('a','1'),p.append('a','2'),p.set('a','3'),p.size+p.toString())", "1a=3"),
    ("(p=new URLSearchParams(),p.append('b','1'),p.append('a','2'),p.append('b','3'),p.set('b','9'),p.toString())", "b=9&a=2"),
    ("(p=new URLSearchParams(),p.set('x','1'),p.toString())", "x=1"),
    ("(p=new URLSearchParams(),p.append('x','a b+c&d=e%f'),p.toString())", "x=a+b%2Bc%26d%3De%25f"),
    ("(p=new URLSearchParams(),p.delete('x'),p.toString())", ""),
    ("(p=new URLSearchParams(),p.get('x'))", "null"),
    ("(p=new URLSearchParams(),p.has('x'))", "false"),
    ("(p=new URLSearchParams(),p.append('b','1'),p.append('a','2'),p.append('B','3'),p.append('a','0'),p.sort(),p.toString())", "B=3&a=2&a=0&b=1"),
    ("(p=new URLSearchParams(),p.append('\\u{1F600}','1'),p.append('\u{ffff}','2'),p.append('퟿','3'),p.sort(),p.toString())", "%ED%9F%BF=3&%F0%9F%98%80=1&%EF%BF%BF=2"),
    ("(p=new URLSearchParams(),p.append('a','1'),Object.keys(p).length+JSON.stringify(p)+String(p))", "0{}a=1"),
    ("(p=new URLSearchParams(),p.append('a','1'),p+'')", "a=1"),
    ("(p=new URLSearchParams(),p.toString===Object.prototype.toString)", "false"),
    ("(p=new URLSearchParams(),p.toString())", ""),
    ("(p=new URLSearchParams(),p.toString.call({}))", "TypeError: Illegal invocation"),
    ("(h=new Headers([['a','1'],['B','2']]),JSON.stringify([...h]))", "[[\"a\",\"1\"],[\"b\",\"2\"]]"),
    ("(h=new Headers({a:'1',B:'2'}),JSON.stringify([...h]))", "[[\"a\",\"1\"],[\"b\",\"2\"]]"),
    ("JSON.stringify([...new Headers(new Headers({x:'1'}))])", "[[\"x\",\"1\"]]"),
    ("new Headers([['a']])", "TypeError: Failed to construct 'Headers': Invalid value"),
    ("new Headers([['a','b','c']])", "TypeError: Failed to construct 'Headers': Invalid value"),
    ("new Headers('abc')", "TypeError: Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'."),
    ("new Headers(5)", "TypeError: Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'."),
    ("new Headers(null)", "TypeError: Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'."),
    ("JSON.stringify([...new Headers(undefined)])", "[]"),
    ("new Headers({[Symbol()]:1})", "TypeError: Failed to construct 'Headers': Cannot convert a Symbol value to a string"),
    ("new Headers({'aĀ':'1'})", "TypeError: Failed to construct 'Headers': String contains non ISO-8859-1 code point."),
    ("new Headers({a:'Ā'})", "TypeError: Failed to construct 'Headers': String contains non ISO-8859-1 code point."),
    ("new Headers([1])", "TypeError: Failed to construct 'Headers': The provided value cannot be converted to a sequence."),
    ("new Headers({[Symbol.iterator]:5})", "TypeError: Failed to construct 'Headers': @@iterator must be a callable."),
    ("JSON.stringify([...new Headers(function(){})])", "[]"),
    ("new Headers([['a','1'],{}])", "TypeError: Failed to construct 'Headers': The object must have a callable @@iterator property."),
    ("new Headers({a:{toString(){return 'x'}}}).get('a')", "x"),
    ("(log=[],new Headers(new Proxy({a:1,b:2},{ownKeys(t){log.push('keys');return Reflect.ownKeys(t)},getOwnPropertyDescriptor(t,k){log.push('gopd '+String(k));return Reflect.getOwnPropertyDescriptor(t,k)},get(t,k){log.push('get '+String(k));return t[k]}})),log.join())", "get Symbol(Symbol.iterator),keys,gopd a,get a,gopd b,get b"),
    ("new Headers({'a b':'1'})", "TypeError: Failed to construct 'Headers': Invalid name"),
    ("JSON.stringify(new Headers({a:' x '}).get('a'))", "\"x\""),
    ("JSON.stringify([...new Headers([['set-cookie','1'],['Set-Cookie','2'],['b','3']])])", "[[\"b\",\"3\"],[\"set-cookie\",\"1\"],[\"set-cookie\",\"2\"]]"),
    ("new URLSearchParams([['a','1'],['b','2']]).toString()", "a=1&b=2"),
    ("new URLSearchParams({a:'1',b:'2'}).toString()", "a=1&b=2"),
    ("new URLSearchParams('?a=1&b=2').toString()", "a=1&b=2"),
    ("new URLSearchParams('??a=1').toString()", "%3Fa=1"),
    ("new URLSearchParams([['a']]).toString()", "TypeError: Failed to construct 'URLSearchParams': Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements"),
    ("new URLSearchParams([['a','b','c']]).toString()", "TypeError: Failed to construct 'URLSearchParams': Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements"),
    ("new URLSearchParams(5).toString()", "5="),
    ("new URLSearchParams(null).toString()", "null="),
    ("new URLSearchParams({[Symbol()]:1}).toString()", "TypeError: Failed to construct 'URLSearchParams': Cannot convert a Symbol value to a string"),
    ("new URLSearchParams({'\\uD800':'1','�':'2'}).toString()", "%EF%BF%BD=2"),
    ("new URLSearchParams([1]).toString()", "TypeError: Failed to construct 'URLSearchParams': The provided value cannot be converted to a sequence."),
    ("new URLSearchParams({[Symbol.iterator]:5}).toString()", "TypeError: Failed to construct 'URLSearchParams': @@iterator must be a callable."),
    ("new URLSearchParams(function(){}).toString()", ""),
    ("new URLSearchParams(new URLSearchParams('x=1')).toString()", "x=1"),
    ("(o={},Object.defineProperty(o,'h',{value:'1',enumerable:false}),o.v=2,o[1]=3,new URLSearchParams(o).toString())", "1=3&v=2"),
    ("new URLSearchParams({get a(){throw new Error('boom')}}).toString()", "Error: boom"),
    ("new URLSearchParams([new Set(['a','b'])]).toString()", "a=b"),
    ("new URLSearchParams({a:undefined,b:null}).toString()", "a=undefined&b=null"),
    ("new URLSearchParams('a=b c&d=é').toString()", "a=b+c&d=%C3%A9"),
    ("String(new URLSearchParams('a=1'))", "a=1"),
    ("URLSearchParams.prototype.toString.call(new URL('http://a'))", "TypeError: Illegal invocation"),
    ("URLSearchParams.prototype.toString.length", "0"),
    ("new URLSearchParams('').size+new URLSearchParams().size", "0"),
    ("(u=new URL('http://h/?a=1'),p=new URLSearchParams(u.searchParams),p.append('b','2'),u.href+'|'+p)", "http://h/?a=1|a=1&b=2"),
    ("Object.getOwnPropertyNames(URLSearchParams.prototype).join()", "size,append,delete,get,getAll,has,set,sort,toString,entries,forEach,keys,values,constructor"),
    ("(log=[],new URLSearchParams(new Proxy([['a','1']],{get(t,k){log.push('get '+String(k));return t[k]}})),log.join())", "get Symbol(Symbol.iterator),get length,get 0,get length"),
];

#[test]
fn matches_chrome() {
    let mut p = load();
    let bad: Vec<String> = CASES
        .iter()
        .filter_map(|(expr, want)| {
            let got = outcome(&mut p, expr);
            (got != *want).then(|| format!("{expr}\n  получено: {got}\n  ожидалось: {want}"))
        })
        .collect();
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
