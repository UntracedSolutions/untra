#![forbid(unsafe_code)]
//! CSSOM таблиц стилей как в Chrome 157 (Blink `CSSStyleSheet`, `StyleSheetList`, `CSSRuleList`,
//! `CSSRule`; ожидания — WPT `css/cssom` и `web_tests`): `document.styleSheets`, `link.sheet`,
//! `style.sheet`, `insertRule`/`deleteRule` меняют расчётный стиль, чужая таблица без CORS —
//! `SecurityError`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let body = match request.url.path() {
            "/a.css" => "p { margin-top: 7px }",
            _ => "",
        };
        let url = request.url.clone();
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), "text/css".into())],
            body: body.as_bytes().to_vec(),
            url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

fn page(head: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(Arc::new(Server)),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head>{head}</head><body><p>x</p></body></html>");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};const mt=()=>getComputedStyle(document.querySelector('p')).marginTop;";

fn check(p: &mut Page, body: &str, want: &[&str]) {
    let got = p.evaluate(&format!("{PRELUDE}{body};out.join('\\n')")).expect("сценарий");
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

#[test]
fn style_sheet_list_and_rules() {
    let mut p = page("<style id=s title=t>p { margin-top: 2px } @media screen { p { color: red } }</style><link rel=stylesheet href=/a.css>");
    check(
        &mut p,
        r#"const s=document.styleSheets;
t('list',()=>[s.length,s===document.styleSheets,String(s),s[0]===document.getElementById('s').sheet,s.s===s[0],s.item(5)]);
const sh=s[0];
t('sheet',()=>[String(sh),sh.type,sh.href,sh.title,sh.ownerNode.id,sh.parentStyleSheet,sh.ownerRule,sh.disabled]);
t('link',()=>[s[1].href,s[1].ownerNode.tagName,s[1].cssRules[0].cssText]);
t('rules',()=>[sh.cssRules===sh.rules,sh.cssRules.length,sh.cssRules[0]===sh.cssRules.item(0),String(sh.cssRules[0]),sh.cssRules[0].type,sh.cssRules[0].selectorText,sh.cssRules[0].parentStyleSheet===sh,sh.cssRules[0].parentRule]);
t('media',()=>[sh.cssRules[1].cssText,sh.cssRules[1].conditionText,sh.cssRules[1].cssRules[0].parentRule===sh.cssRules[1],sh.cssRules[1].cssRules[0].parentStyleSheet===sh]);
t('margin',()=>mt());
t('insert',()=>{const r0=sh.cssRules[0];const i=sh.insertRule('p { margin-top: 11px }',2);return [i,sh.cssRules.length,sh.cssRules[0]===r0,mt()]});
t('delete',()=>{const r=sh.cssRules[2];sh.deleteRule(2);return [sh.cssRules.length,r.parentStyleSheet,r.cssText,mt()]});
t('add',()=>[sh.addRule('p','margin-top: 13px'),sh.cssRules[2].cssText,mt()]);
t('remove',()=>{sh.removeRule(2);return mt()});
t('disabled',()=>{sh.disabled=true;const a=mt();sh.disabled=false;return [a,mt()]});
t('index',()=>sh.insertRule('p{}',9));
t('syntax',()=>sh.insertRule('p{} q{}'));
t('order',()=>sh.insertRule('@import url(x.css);',1));
t('replaceSync',()=>sh.replaceSync('p{}'));"#,
        &[
            "list: [2,true,\"[object StyleSheetList]\",true,true,null]",
            "sheet: [\"[object CSSStyleSheet]\",\"text/css\",null,\"t\",\"s\",null,null,false]",
            "link: [\"https://a.test/a.css\",\"LINK\",\"p { margin-top: 7px; }\"]",
            "rules: [true,2,true,\"[object CSSStyleRule]\",1,\"p\",true,null]",
            "media: [\"@media screen {\\n  p { color: red; }\\n}\",\"screen\",true,true]",
            "margin: \"7px\"",
            "insert: [2,3,true,\"7px\"]",
            "delete: [2,null,\"p { margin-top: 11px; }\",\"7px\"]",
            "add: [-1,\"p { margin-top: 13px; }\",\"7px\"]",
            "remove: \"7px\"",
            "disabled: [\"7px\",\"7px\"]",
            "index: !IndexSizeError|Failed to execute 'insertRule' on 'CSSStyleSheet': The index provided (9) is larger than the maximum index (2).",
            "syntax: !SyntaxError|Failed to execute 'insertRule' on 'CSSStyleSheet': Failed to parse the rule 'p{} q{}'.",
            "order: !HierarchyRequestError|Failed to execute 'insertRule' on 'CSSStyleSheet': Failed to insert the rule.",
            "replaceSync: !NotAllowedError|Failed to execute 'replaceSync' on 'CSSStyleSheet': Can't call replaceSync on non-constructed CSSStyleSheets.",
        ],
    );
}

/// Изменение через CSSOM пересчитывает стиль: правило в последней таблице, выключение таблицы.
#[test]
fn cssom_changes_computed_style() {
    let mut p = page("<style>p { margin-top: 2px }</style>");
    check(
        &mut p,
        r#"const sh=document.styleSheets[0];
t('before',()=>mt());
t('insert',()=>{sh.insertRule('p { margin-top: 5px }',1);return mt()});
t('delete',()=>{sh.deleteRule(1);return mt()});
t('disabled',()=>{sh.disabled=true;return mt()});
t('enabled',()=>{sh.disabled=false;return mt()});
t('removed',()=>{const st=sh.ownerNode;st.remove();return [st.sheet,document.styleSheets.length,mt()]})"#,
        &[
            "before: \"2px\"",
            "insert: \"5px\"",
            "delete: \"2px\"",
            "disabled: \"16px\"",
            "enabled: \"2px\"",
            "removed: [null,0,\"16px\"]",
        ],
    );
}

/// Таблица другого происхождения без CORS: правила недоступны (Blink `CanAccessRules`). У геттера
/// `cssRules` сверяется только имя: префикс Chrome `Failed to read the 'cssRules' property…`
/// генератор привязок геттерам не добавляет (долг `bindings`).
#[test]
fn cross_origin_sheet_rules_throw() {
    let mut p = page("<link rel=stylesheet href=https://b.test/a.css>");
    check(
        &mut p,
        r#"const sh=document.styleSheets[0];
t('href',()=>sh.href);
t('rules',()=>{try{sh.cssRules}catch(e){return e.name}});
t('insert',()=>sh.insertRule('p{}'));
t('delete',()=>sh.deleteRule(0));
t('margin',()=>mt())"#,
        &[
            "href: \"https://b.test/a.css\"",
            "rules: \"SecurityError\"",
            "insert: !SecurityError|Failed to execute 'insertRule' on 'CSSStyleSheet': Cannot access StyleSheet to insertRule",
            "delete: !SecurityError|Failed to execute 'deleteRule' on 'CSSStyleSheet': Cannot access StyleSheet to deleteRule",
            "margin: \"7px\"",
        ],
    );
}

/// Проба `@font-face` Modernizr: `<style>` через `innerHTML`, затем `sheet.cssRules[0].cssText`;
/// `style` правил (`CSSStyleRule.style`, `CSSFontFaceRule.style`) пишет в таблицу.
#[test]
fn font_face_rule_and_rule_style() {
    let mut p = page("");
    check(
        &mut p,
        r#"const d=document.createElement('div');
d.innerHTML='<style id="smodernizr">@font-face {font-family:"font";src:url("https://")}</style>';
document.head.appendChild(d);
const sh=document.getElementById('smodernizr').sheet;
const ff=sh.cssRules[0];
t('ff',()=>[String(ff),ff.type,ff.cssText]);
t('ffStyle',()=>[ff.style===ff.style,ff.style.parentRule===ff,ff.style.length,ff.style.getPropertyValue('src'),ff.style.getPropertyValue('font-family')]);
t('ffSet',()=>{ff.style.setProperty('font-display','swap');ff.style.removeProperty('src');return ff.cssText});
const s2=document.createElement('style');document.head.appendChild(s2);
const sh2=s2.sheet;sh2.insertRule('p { margin-top: 3px }');
t('style',()=>[mt(),sh2.cssRules[0].style.marginTop]);
t('styleSet',()=>{const st=sh2.cssRules[0].style;st.marginTop='9px';return [sh2.cssRules[0].cssText,mt()]});
t('detached',()=>{const r=sh2.cssRules[0];sh2.deleteRule(0);r.style.color='red';return [r.cssText,mt()]})"#,
        &[
            "ff: [\"[object CSSFontFaceRule]\",5,\"@font-face { font-family: font; src: url(\\\"https://\\\"); }\"]",
            "ffStyle: [true,true,2,\"url(\\\"https://\\\")\",\"font\"]",
            "ffSet: \"@font-face { font-family: font; font-display: swap; }\"",
            "style: [\"3px\",\"3px\"]",
            "styleSet: [\"p { margin-top: 9px; }\",\"9px\"]",
            "detached: [\"p { margin-top: 9px; color: red; }\",\"16px\"]",
        ],
    );
}

/// Две пустые `<style>` с одним текстом (emotion): `insertRule` в одну не меняет другую;
/// `selectorText=` меняет правило, неверный список — нет.
#[test]
fn equal_empty_sheets_do_not_share_rules() {
    let mut p = page("<style id=a></style><style id=b></style>");
    check(
        &mut p,
        r#"const a=document.getElementById('a').sheet,b=document.getElementById('b').sheet;
a.insertRule('p { margin-top: 4px }');
t('a',()=>[a.cssRules.length,b.cssRules.length,mt()]);
b.insertRule('p { margin-top: 6px }');
b.insertRule('q { color: red }');
t('b',()=>[a.cssRules.length,b.cssRules.length,mt()]);
t('sel',()=>{const r=b.cssRules[1];r.selectorText='q, b';const x=mt();r.selectorText='p {';return [r.selectorText,b.cssRules[1].cssText,x]})"#,
        &["a: [1,0,\"4px\"]", "b: [1,2,\"6px\"]", "sel: [\"q, b\",\"q, b { margin-top: 6px; }\",\"4px\"]"],
    );
}
