//! XPath (`document.evaluate`) на странице сверки ADR 081: 90 проверок — узлы в порядке
//! документа и без него, первый узел, скаляры, функции, ошибки разбора, устаревание
//! итератора. Ожидания сняты с Chrome 157 на той же странице (итог встроенного сценария —
//! глобальный `R`). Глубина выражения не ограничена, как у Blink (стек его
//! разборщика — в куче): разбор и вычисление на стеке теста (2 МБ) без рекурсии.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const PAGE: &str = r####"<!DOCTYPE html>
<html><head><title>x</title></head>
<body>
<div id="a" class="k" data-x="1"><p id="p1">one <b>bold</b></p><p id="p2" lang="en">two</p><!--c--><span>3</span></div>
<ul id="u"><li>4</li><li>5</li><li>6.5</li></ul>
<svg xmlns="http://www.w3.org/2000/svg"><circle r="2"/></svg>
<script>
function names(r) {
  var out = [];
  for (var i = 0; i < r.snapshotLength; i++) {
    var n = r.snapshotItem(i);
    out.push(n.nodeType === 2 ? '@' + n.name : n.nodeName + (n.id ? '#' + n.id : ''));
  }
  return out.join(',');
}
var R = {};
var exprs = [
  '//p', '//*[@id]', '//p | //li', '//li[2]', '(//li)[last()]', '//div/@*', '//@id | //p',
  '//p/ancestor::*', '//b/preceding::*', '//p[1]/following::*', '//li/preceding-sibling::li',
  '//div//text()', '//comment()', 'id("p2 p1")', '//*[local-name()="circle"]', '//svg:circle',
  '//li[. > 4]', '//*[@lang][1]/..', '/descendant-or-self::node()[self::li][position() < 3]',
  '//p | //p/b | //div', '//@*[. = "1"] | //li[1]',
];
var ns = function (p) { return p === 'svg' ? 'http://www.w3.org/2000/svg' : null; };
for (var i = 0; i < exprs.length; i++) {
  try {
    R[exprs[i] + ' O'] = names(document.evaluate(exprs[i], document, ns, 7, null));
    var u = document.evaluate(exprs[i], document, ns, 6, null);
    R[exprs[i] + ' U'] = names(u);
    var f = document.evaluate(exprs[i], document, ns, 9, null).singleNodeValue;
    R[exprs[i] + ' F'] = f && f.nodeName;
  } catch (e) { R[exprs[i]] = 'E:' + e.name; }
}
var scal = ['count(//li)', 'sum(//li)', 'string(//p)', 'name(//@*[1])', 'concat(//li[1], "-", //li[3])',
  'number("  12 ")', '1 div 3', 'round(-0.5)', 'string(1e21)', 'translate("abc", "ab", "B")',
  '//li = 5', '//li != //p', 'boolean(//nope)', 'substring("12345", 1.5, 2.6)', 'normalize-space("  a  b ")',
  'string-length(//b)', 'lang("en")', '//p[lang("en")]', 'starts-with(//p, "one")', '0 div 0', '-1 div 0'];
for (var j = 0; j < scal.length; j++) {
  try { var r = document.evaluate(scal[j], document, null, 0, null);
    R[scal[j]] = r.resultType + ':' + (r.resultType === 1 ? r.numberValue : r.resultType === 2 ? r.stringValue : r.resultType === 3 ? r.booleanValue : names(document.evaluate(scal[j], document, null, 7, null)));
  } catch (e) { R[scal[j]] = 'E:' + e.name; }
}
var bad = ['//', 'a/', 'foo()', '//x:y', '1 +'];
for (var k = 0; k < bad.length; k++) {
  try { document.evaluate(bad[k], document, null, 0, null); R['bad ' + bad[k]] = 'ok'; } catch (e) { R['bad ' + bad[k]] = e.name; }
}
var it = document.evaluate('//li', document, null, 5, null);
it.iterateNext(); document.body.appendChild(document.createElement('i'));
try { it.iterateNext(); R.iter = 'no'; } catch (e) { R.iter = e.name; }
document.title = JSON.stringify(R);
</script>
</body></html>"####;

const WANT: [&str; 90] = [
    "(//li)[last()] F => LI",
    "(//li)[last()] O => LI",
    "(//li)[last()] U => LI",
    "-1 div 0 => 1:-Infinity",
    "//*[@id] F => DIV",
    "//*[@id] O => DIV#a,P#p1,P#p2,UL#u",
    "//*[@id] U => DIV#a,P#p1,P#p2,UL#u",
    "//*[@lang][1]/.. F => DIV",
    "//*[@lang][1]/.. O => DIV#a",
    "//*[@lang][1]/.. U => DIV#a",
    "//*[local-name()=\"circle\"] F => circle",
    "//*[local-name()=\"circle\"] O => circle",
    "//*[local-name()=\"circle\"] U => circle",
    "//@*[. = \"1\"] | //li[1] F => data-x",
    "//@*[. = \"1\"] | //li[1] O => @data-x,LI",
    "//@*[. = \"1\"] | //li[1] U => @data-x,LI",
    "//@id | //p F => id",
    "//@id | //p O => @id,P#p1,@id,P#p2,@id,@id",
    "//@id | //p U => @id,@id,@id,@id,P#p1,P#p2",
    "//b/preceding::* F => HEAD",
    "//b/preceding::* O => HEAD,TITLE",
    "//b/preceding::* U => TITLE,HEAD",
    "//comment() F => #comment",
    "//comment() O => #comment",
    "//comment() U => #comment",
    "//div//text() F => #text",
    "//div//text() O => #text,#text,#text,#text",
    "//div//text() U => #text,#text,#text,#text",
    "//div/@* F => id",
    "//div/@* O => @id,@class,@data-x",
    "//div/@* U => @id,@class,@data-x",
    "//li != //p => 3:true",
    "//li = 5 => 3:true",
    "//li/preceding-sibling::li F => LI",
    "//li/preceding-sibling::li O => LI,LI",
    "//li/preceding-sibling::li U => LI,LI",
    "//li[. > 4] F => LI",
    "//li[. > 4] O => LI,LI",
    "//li[. > 4] U => LI,LI",
    "//li[2] F => LI",
    "//li[2] O => LI",
    "//li[2] U => LI",
    "//p F => P",
    "//p O => P#p1,P#p2",
    "//p U => P#p1,P#p2",
    "//p | //li F => P",
    "//p | //li O => P#p1,P#p2,LI,LI,LI",
    "//p | //li U => P#p1,P#p2,LI,LI,LI",
    "//p | //p/b | //div F => DIV",
    "//p | //p/b | //div O => DIV#a,P#p1,B,P#p2",
    "//p | //p/b | //div U => P#p1,P#p2,B,DIV#a",
    "//p/ancestor::* F => HTML",
    "//p/ancestor::* O => HTML,BODY,DIV#a",
    "//p/ancestor::* U => DIV#a,BODY,HTML",
    "//p[1]/following::* F => P",
    "//p[1]/following::* O => P#p2,SPAN,UL#u,LI,LI,LI,svg,circle,SCRIPT",
    "//p[1]/following::* U => P#p2,SPAN,UL#u,LI,LI,LI,svg,circle,SCRIPT",
    "//p[lang(\"en\")] => 4:",
    "//svg:circle F => circle",
    "//svg:circle O => circle",
    "//svg:circle U => circle",
    "/descendant-or-self::node()[self::li][position() < 3] F => LI",
    "/descendant-or-self::node()[self::li][position() < 3] O => LI,LI",
    "/descendant-or-self::node()[self::li][position() < 3] U => LI,LI",
    "0 div 0 => 1:NaN",
    "1 div 3 => 1:0.3333333333333333",
    "bad // => SyntaxError",
    "bad //x:y => NamespaceError",
    "bad 1 + => SyntaxError",
    "bad a/ => SyntaxError",
    "bad foo() => SyntaxError",
    "boolean(//nope) => 3:false",
    "concat(//li[1], \"-\", //li[3]) => 2:4-6.5",
    "count(//li) => 1:3",
    "id(\"p2 p1\") F => P",
    "id(\"p2 p1\") O => P#p1,P#p2",
    "id(\"p2 p1\") U => P#p2,P#p1",
    "iter => InvalidStateError",
    "lang(\"en\") => 3:false",
    "name(//@*[1]) => 2:id",
    "normalize-space(\"  a  b \") => 2:a b",
    "number(\"  12 \") => 1:12",
    "round(-0.5) => 1:0",
    "starts-with(//p, \"one\") => 3:true",
    "string(//p) => 2:one bold",
    "string(1e21) => E:SyntaxError",
    "string-length(//b) => 1:4",
    "substring(\"12345\", 1.5, 2.6) => 2:234",
    "sum(//li) => 1:15.5",
    "translate(\"abc\", \"ab\", \"B\") => 2:Bc",
];

#[test]
fn xpath_matches_chrome() {
    let mut p = Page::load_with(PAGE.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    let out = p
        .evaluate("(() => Object.keys(R).sort().map(k => k + ' => ' + R[k]).join('\\n'))()")
        .expect("итог");
    let got: Vec<&str> = out.lines().collect();
    for (g, w) in got.iter().zip(WANT) {
        assert_eq!(*g, w);
    }
    assert_eq!(got.len(), WANT.len());
}

const DEEP: &str = r####"(() => { const out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name) } };
const d = document; const N = 5000;
const num = s => d.evaluate(s, d, null, 1, null).numberValue;
t('parens', () => num('('.repeat(N) + '1' + ')'.repeat(N)));
t('minus', () => num('-'.repeat(N) + '1') + ',' + num('-'.repeat(N + 1) + '1'));
t('not', () => d.evaluate('not('.repeat(N) + 'true()' + ')'.repeat(N), d, null, 3, null).booleanValue);
t('unclosed', () => num('('.repeat(N) + '1' + ')'.repeat(N - 1)));
const top = d.createElement('div'); let cur = top;
for (let i = 0; i < N; i++) { const e = d.createElement('div'); cur.appendChild(e); cur = e; }
d.body.appendChild(top);
const preds = k => 'count(/html/body/div' + '[div'.repeat(k) + ']'.repeat(k) + ')';
t('preds', () => num(preds(N)) + ',' + num(preds(N + 1)));
t('expression', () => { const x = d.createExpression('('.repeat(N) + '//div' + ')'.repeat(N)); return x.evaluate(d, 6, null).snapshotLength; });
return out.join('\n') })()"####;

#[test]
fn deep_expressions() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(DEEP).expect("сценарий");
    assert_eq!(
        out,
        "parens: 1\nminus: 1,-1\nnot: true\nunclosed: !SyntaxError\npreds: 1,0\nexpression: 5001"
    );
}
