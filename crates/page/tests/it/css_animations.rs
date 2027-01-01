#![forbid(unsafe_code)]
//! Исполнение CSS Animations: правка `@keyframes` через CSSOM меняет вычисленный стиль идущей
//! анимации (Blink `css_animations.cc`). Сценарии — дословно из `cssom_keyframes.rs`, где
//! сняты ожидания Chrome for Testing 157; здесь сверяются только строки вычисленного стиля.

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};
use untra_profile::Profile;

const HTML: &str = "<!DOCTYPE html><html><head><style>@keyframes k{from{opacity:0}50%{opacity:.5}to{opacity:1}} @-webkit-keyframes w{0%{color:red}} @keyframes \"q r\"{to{opacity:1}} @media all{@keyframes m{to{opacity:1}}}</style><style>#a{animation:k 10s linear -5s paused both}</style></head><body><p id=a>x</p></body></html>";

fn page() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        profile: Some(std::sync::Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};const sh=document.styleSheets[0],R=sh.cssRules,K=R[0],W=R[1],Q=R[2],M=R[3].cssRules[0],op=()=>getComputedStyle(document.getElementById('a')).opacity;";

fn check(body: &str, want: &[&str]) {
    let mut p = page();
    let got = p.evaluate(&format!("{PRELUDE}{body};out.join('\\n')")).expect("сценарий");
    let got: Vec<&str> =
        got.lines().filter(|l| l.starts_with("computed: ") || l.starts_with("prio: ")).collect();
    assert_eq!(got, want);
}

const S_NAME: &str = r#"t('set',()=>{K.name='kk';return [K.name,K.cssText]});
t('quoted',()=>{K.name='a b';return [K.name,K.cssText]});
t('empty',()=>{K.name='';return [K.name,K.cssText]});
t('digits',()=>{K.name='1x';return [K.name,K.cssText]});
t('none',()=>{K.name='none';return [K.name,K.cssText]});
t('prefixed',()=>{W.name='ww';return [W.name,W.cssText]});
t('rules',()=>[R[0]===K,R.length,K.length]);
t('computed',()=>{K.name='k';return op()})"#;

const S_APPEND: &str = r#"t('append',()=>{K.appendRule('25% {opacity:.25}');return [K.length,K[3].keyText,K[3].cssText,K.cssRules.length]});
t('bad',()=>{K.appendRule('bad');K.appendRule('foo {color:red}');K.appendRule('');K.appendRule('50% {opacity:1} 60% {opacity:1}');K.appendRule('@media all{}');return K.length});
t('multi',()=>{K.appendRule('10%, 20% {opacity:.1}');return [K.length,K[4].keyText]});
t('range',()=>{K.appendRule('150% {opacity:.1}');K.appendRule('-1% {opacity:.1}');K.appendRule('from, to {}');return [K.length,K[5].keyText,K[5].cssText]});
t('decls',()=>{K.appendRule('90% {opacity:.9; color:red; animation-duration:3s; animation-timing-function:linear; bogus:1}');return [K[6].cssText,K[6].style.length]});
t('number',()=>{K.appendRule('33.333% {opacity:.3}');K.appendRule('1e1% {opacity:.1}');return [K[7].keyText,K[8].keyText]});
t('text',()=>K.cssText);
t('arg',()=>K.appendRule());
t('prefixed',()=>{W.appendRule('to{color:blue}');return [W.length,W.cssText]});
t('nested',()=>{M.appendRule('from{opacity:0}');return [M.length,R[3].cssText]});
t('old',()=>{const o=K[0];K.appendRule('99% {opacity:.99}');return [K[0]===o,K.length]});
t('computed',()=>{K.appendRule('50% {opacity:.8}');return op()})"#;

const S_FIND: &str = r#"t('find',()=>[K.findRule('50%')===K[1],K.findRule('0%')===K[0],K.findRule('from')===K[0],K.findRule('to')===K[2],K.findRule('100%')===K[2]]);
t('miss',()=>[K.findRule('bad'),K.findRule('25%'),K.findRule(''),K.findRule('50')]);
t('arg',()=>K.findRule());
t('last',()=>{K.appendRule('50% {opacity:.9}');return [K.findRule('50%')===K[3],K.findRule('50%').style.opacity,K.length]});
t('list',()=>{K.appendRule('10%, 20% {opacity:.1}');return [K.findRule('10%, 20%')===K[4],K.findRule('10%'),K.findRule('20%, 10%')]});
t('space',()=>[K.findRule(' 50% ')===K[3],K.findRule('50 %')]);
t('delete',()=>{const o=K.findRule('50%'),first=K[1],st=o.style;K.deleteRule('50%');return [K.length,K[1]===first,K[3]===o,o.parentRule,o.parentStyleSheet,o.keyText,o.cssText,o.style===st,st.opacity,K.findRule('50%')===first,K.cssRules.length,o.type]});
t('deleted',()=>{const o=K.findRule('50%');K.deleteRule('50%');o.keyText='60%';o.style.opacity='.1';return [o.cssText,K.length,K.findRule('60%'),K.cssText.includes('60%')]});
t('after',()=>Array.from(K.cssRules,x=>x.keyText).join());
t('miss',()=>{K.deleteRule('77%');K.deleteRule('bad');K.deleteRule('');return K.length});
t('from',()=>{const o=K[0];K.deleteRule('from');return [o.parentRule,o.keyText,K.length,K[0].keyText]});
t('all',()=>{K.deleteRule('100%');K.deleteRule('50%');K.deleteRule('10%, 20%');return [K.length,K.cssRules.length,K.cssText,K[0]]});
t('arg',()=>K.deleteRule());
t('detached',()=>{const o=W[0];W.deleteRule('0%');o.keyText='5%';o.style.opacity='.5';return [o.keyText,o.cssText,W.length,o.parentRule]});
t('computed',()=>op())"#;

const S_KEYTEXT: &str = r#"const k=K[1];
t('set',()=>{k.keyText='30%';return [k.keyText,k.cssText,K.cssText]});
t('from',()=>{k.keyText='from';return k.keyText});
t('to',()=>{k.keyText='to';return k.keyText});
t('multi',()=>{k.keyText='from, 50%,to';return k.keyText});
t('dup',()=>{k.keyText='10%, 10%';return k.keyText});
t('space',()=>{k.keyText='  40% ';return k.keyText});
t('decimal',()=>{k.keyText='12.5%';return k.keyText});
t('bad',()=>{k.keyText='bad';return k.keyText});
t('range',()=>{k.keyText='101%';return k.keyText});
t('neg',()=>{k.keyText='-1%';return k.keyText});
t('empty',()=>{k.keyText='';return k.keyText});
t('comma',()=>{k.keyText='10%,';return k.keyText});
t('num',()=>{k.keyText='10';return k.keyText});
t('upper',()=>{k.keyText='FROM';return k.keyText});
t('after',()=>[k.keyText,K[1]===k,K.length]);
t('detached',()=>{K.deleteRule('0%');k.keyText='5%';return [k.keyText,k.parentRule,K.length,K.cssText]});
t('computed',()=>{K[0].keyText='25%';return op()})"#;

const S_STYLE: &str = r#"const st=K[1].style;
t('type',()=>[String(st),st.constructor.name,st.parentRule===K[1],st.length,st.opacity]);
t('set',()=>{st.opacity='.7';return [st.opacity,K[1].cssText,K.cssText]});
t('prop',()=>{st.setProperty('color','blue');return [st.length,st.getPropertyValue('color'),K[1].cssText]});
t('cssText',()=>{st.cssText='opacity:.2;color:red';return [st.cssText,st.length,K[1].cssText]});
t('forward',()=>{K[1].style='opacity:.4';return K[1].cssText});
t('anim',()=>{st.cssText='animation-duration:2s;animation-timing-function:ease-in;animation-name:foo;opacity:.3;transition:none';return [st.cssText,st.length,K[1].cssText]});
t('anim-set',()=>{st.cssText='';st.setProperty('animation-name','foo');return [st.cssText,st.length,K[1].cssText]});
t('anim-x',()=>{st.animationName='foo';return [st.cssText,st.length,K[1].cssText]});
t('color-imp',()=>{st.setProperty('color','red','important');return [st.cssText,st.getPropertyPriority('color'),K[1].cssText]});
t('var-imp',()=>{st.setProperty('--x','1','important');return [st.cssText,st.getPropertyPriority('--x'),st.length]});
t('remove',()=>{st.removeProperty('opacity');return [st.cssText,K[1].cssText]});
t('invalid',()=>{st.opacity='bad';st.setProperty('nope','1');return st.cssText});
t('important',()=>{st.setProperty('opacity','.5','important');return [st.cssText,st.getPropertyPriority('opacity')]});
t('computed',()=>{st.cssText='opacity:.2';return op()});
t('prio',()=>{st.cssText='opacity:.6 !important';return [st.cssText,K[1].cssText,op()]});
t('webkit',()=>{W[0].style.cssText='-webkit-transform:none;color:red';return W[0].cssText})"#;

#[test]
fn keyframes_name_affects_running_animation() {
    check(S_NAME, &["computed: \"0.5\""]);
}

#[test]
fn keyframes_append_affects_running_animation() {
    check(S_APPEND, &["computed: \"0.8\""]);
}

#[test]
fn keyframes_find_affects_running_animation() {
    check(S_FIND, &["computed: \"1\""]);
}

#[test]
fn keyframes_keytext_affects_running_animation() {
    check(S_KEYTEXT, &["computed: \"0.333333\""]);
}

#[test]
fn keyframes_style_affects_running_animation() {
    check(S_STYLE, &["computed: \"0.2\"", "prio: [\"\",\"50% { }\",\"0.5\"]"]);
}

// ---------- события, объекты и кадры ----------
//
// Сценарии сняты с Chrome for Testing 157.0.8103.78, два захода с одним ответом. Время отмены
// зависит от частоты экрана: сверяется только то, что оно больше нуля (`t`).

const STYLE: &str = r#"@keyframes a{from{opacity:0}to{opacity:1}} @keyframes b{to{width:50px}}
@keyframes dup{to{opacity:.1}} @keyframes dup{from{opacity:.4}to{opacity:.4}}
@keyframes m{0%{opacity:0;animation-timing-function:step-end}50%{opacity:.5}50%{width:5px}to{opacity:1;animation-composition:add}}
.x::before{content:"p";animation:a 40ms}
.y::before{content:"p";animation:a 10s,b 10s}
"#;

const REC: &str = r#"const log=[],fr=()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))),wait=ms=>new Promise(r=>setTimeout(r,ms));
let ev=[];for(const n of ['animationstart','animationiteration','animationend','animationcancel'])addEventListener(n,e=>ev.push([e.type,e.target.id,e.animationName,e.type=='animationcancel'&&e.elapsedTime>0?'t':+e.elapsedTime.toFixed(3),e.pseudoElement,e.bubbles,e.cancelable,e.composed,e.isTrusted,e.animation===undefined?'undef':e.animation&&e.animation.constructor.name].join('|')));
const mk=(id,s)=>{const d=document.createElement('div');d.id=id;d.style.cssText=s;t.append(d);return d};
const rec=async(n,f)=>{try{const r=await f();log.push(n+': '+JSON.stringify(r)+(ev.length?' EV '+ev.join(' ; '):''))}catch(e){log.push(n+': ERR '+e)}ev=[];t.replaceChildren();await fr();ev=[]};
const cs=(d,p='opacity')=>getComputedStyle(d)[p];
"#;

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    // Кадры — 60 Гц, как в замере (у примера 165).
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        profile: Some(std::sync::Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(30) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

/// Сценарии `(имя, тело, ответ Chrome)` на одной странице.
fn record(cases: &[(&str, &str, &str)]) {
    let calls: String = cases.iter().map(|(n, body, _)| format!("await rec('{n}',{body});\n")).collect();
    let mut p = load(&format!(
        "<!DOCTYPE html><meta charset=utf-8><style>{STYLE}</style><body><div id=t></div><pre id=out></pre><script>{REC}onload=async()=>{{{calls}document.title='done'}};</script>"
    ));
    assert_eq!(p.evaluate("document.title").as_deref(), Ok("done"));
    let got = p.evaluate("log.join('\\n')").expect("журнал");
    let want: Vec<String> = cases.iter().map(|(n, _, want)| format!("{n}: {want}")).collect();
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

/// События фаз: начало, итерация, конец, нулевая длительность, отрицательная задержка, псевдоэлемент, порядок целей.
#[test]
fn events_follow_phases() {
    record(&[
        (
            "simple",
            r#"async()=>{mk('e','animation:a 40ms');await wait(300)}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationend|e|a|0.04||true|true|false|true|CSSAnimation"#,
        ),
        (
            "iter",
            r#"async()=>{mk('e','animation:a 200ms 3');await wait(1000)}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationiteration|e|a|0.2||true|true|false|true|CSSAnimation ; animationiteration|e|a|0.4||true|true|false|true|CSSAnimation ; animationend|e|a|0.6||true|true|false|true|CSSAnimation"#,
        ),
        (
            "zero",
            r#"async()=>{mk('e','animation:a 0s');await wait(200)}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationend|e|a|0||true|true|false|true|CSSAnimation"#,
        ),
        (
            "zerodelay",
            r#"async()=>{mk('e','animation:a 100ms -50ms 1 both');await wait(300)}"#,
            r#"undefined EV animationstart|e|a|0.05||true|true|false|true|CSSAnimation ; animationend|e|a|0.1||true|true|false|true|CSSAnimation"#,
        ),
        (
            "pseudo",
            r#"async()=>{const d=mk('e','');d.className='x';const g=d.getAnimations({subtree:true});const r=g.map(x=>[x.animationName,x.effect.pseudoElement,x.effect.target.id]);await wait(300);return r}"#,
            r#"[["a","::before","e"]] EV animationstart|e|a|0|::before|true|true|false|true|CSSAnimation ; animationend|e|a|0.04|::before|true|true|false|true|CSSAnimation"#,
        ),
        (
            "multi",
            r#"async()=>{mk('e1','animation:a 40ms,b 40ms');mk('e2','animation:b 40ms');await wait(300)}"#,
            r#"undefined EV animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationstart|e1|b|0||true|true|false|true|CSSAnimation ; animationstart|e2|b|0||true|true|false|true|CSSAnimation ; animationend|e1|a|0.04||true|true|false|true|CSSAnimation ; animationend|e1|b|0.04||true|true|false|true|CSSAnimation ; animationend|e2|b|0.04||true|true|false|true|CSSAnimation"#,
        ),
    ]);
}

/// Отмена: имя снято, `display: none`, узел удалён (событие до окна не доходит), `cancel()` скрипта.
#[test]
fn events_follow_cancel() {
    record(&[
        (
            "cancelname",
            r#"async()=>{const d=mk('e','animation:a 10s');await fr();d.style.animationName='none';await fr();await fr()}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationcancel|e|a|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "cancelnone",
            r#"async()=>{const d=mk('e','animation:a 10s');await fr();d.style.display='none';await fr();await fr();return document.getAnimations().length}"#,
            r#"0 EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationcancel|e|a|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "cancelremove",
            r#"async()=>{const d=mk('e','animation:a 10s');await fr();d.remove();await fr();await fr()}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation"#,
        ),
        (
            "canceljs",
            r#"async()=>{const d=mk('e','animation:a 10s');await fr();const x=d.getAnimations()[0];x.cancel();await fr();await fr();return [x.playState,d.getAnimations().length]}"#,
            r#"["idle",0] EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationcancel|e|a|t||true|true|false|true|CSSAnimation"#,
        ),
    ]);
}

/// Несколько отмен: без бокса и вне документа — по дереву, сменой `animation-name` и таблицы — с конца
/// списка имён (Blink `CSSAnimations::Cancel` и `MaybeApplyPendingUpdate`).
#[test]
fn cancel_order() {
    record(&[
        (
            "two",
            r#"async()=>{const d=mk('e','animation:a 10s,b 10s');await fr();d.style.display='none';await fr();await fr()}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationstart|e|b|0||true|true|false|true|CSSAnimation ; animationcancel|e|a|t||true|true|false|true|CSSAnimation ; animationcancel|e|b|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "siblings",
            r#"async()=>{const d=mk('e1','animation:a 10s'),q=mk('e2','animation:b 10s');await fr();d.style.display=q.style.display='none';await fr();await fr()}"#,
            r#"undefined EV animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationstart|e2|b|0||true|true|false|true|CSSAnimation ; animationcancel|e1|a|t||true|true|false|true|CSSAnimation ; animationcancel|e2|b|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "child",
            r#"async()=>{const d=mk('e','animation:a 10s'),c=mk('c','animation:b 10s');d.append(c);await fr();await fr();ev=[];d.style.display='none';await fr();await fr()}"#,
            r#"undefined EV animationcancel|e|a|t||true|true|false|true|CSSAnimation ; animationcancel|c|b|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "childpseudo",
            r#"async()=>{const d=mk('e','animation:a 10s'),c=mk('c','animation:b 10s');d.className=c.className='y';d.append(c);await fr();await fr();ev=[];d.style.display='none';await fr();await fr()}"#,
            r#"undefined EV animationcancel|e|a|t||true|true|false|true|CSSAnimation ; animationcancel|e|a|t|::before|true|true|false|true|CSSAnimation ; animationcancel|e|b|t|::before|true|true|false|true|CSSAnimation ; animationcancel|c|b|t||true|true|false|true|CSSAnimation ; animationcancel|c|a|t|::before|true|true|false|true|CSSAnimation ; animationcancel|c|b|t|::before|true|true|false|true|CSSAnimation"#,
        ),
        (
            "removed",
            r#"async()=>{const d=mk('e','animation:a 10s'),c=mk('c','animation:b 10s');d.className=c.className='y';d.append(c);await fr();await fr();ev=[];d.addEventListener('animationcancel',e=>ev.push([e.target.id,e.animationName,e.pseudoElement].join('|')));d.remove();await fr();await fr()}"#,
            r#"undefined EV e|a|::before ; e|b|::before ; e|a| ; c|a|::before ; c|b|::before ; c|b|"#,
        ),
        (
            "name",
            r#"async()=>{const d=mk('e','animation:a 10s,b 10s');await fr();d.style.animationName='none';await fr();await fr()}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationstart|e|b|0||true|true|false|true|CSSAnimation ; animationcancel|e|b|t||true|true|false|true|CSSAnimation ; animationcancel|e|a|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "rename",
            r#"async()=>{const d=mk('e','animation:a 10s,b 10s');await fr();d.style.animationName='dup';await fr();await fr()}"#,
            r#"undefined EV animationstart|e|a|0||true|true|false|true|CSSAnimation ; animationstart|e|b|0||true|true|false|true|CSSAnimation ; animationcancel|e|b|t||true|true|false|true|CSSAnimation ; animationcancel|e|a|t||true|true|false|true|CSSAnimation ; animationstart|e|dup|0||true|true|false|true|CSSAnimation"#,
        ),
        (
            "mixed",
            r#"async()=>{const d=mk('e1','animation:a 10s,b 10s'),q=mk('e2','animation:a 10s,b 10s');await fr();ev=[];d.style.animationName='none';q.style.display='none';await fr();await fr()}"#,
            r#"undefined EV animationcancel|e2|a|t||true|true|false|true|CSSAnimation ; animationcancel|e2|b|t||true|true|false|true|CSSAnimation ; animationcancel|e1|b|t||true|true|false|true|CSSAnimation ; animationcancel|e1|a|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "sheet",
            r#"async()=>{const s=document.createElement('style');s.textContent='@keyframes z1{to{top:1px}}@keyframes z2{to{left:1px}}';t.append(s);const d=mk('e','animation:z1 10s,z2 10s');await fr();ev=[];s.remove();await fr();await fr()}"#,
            r#"undefined EV animationcancel|e|z2|t||true|true|false|true|CSSAnimation ; animationcancel|e|z1|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "pseudogone",
            r#"async()=>{const d=mk('e','animation:a 10s');d.className='y';await fr();ev=[];d.className='';await fr();await fr()}"#,
            r#"undefined EV animationcancel|e|a|t|::before|true|true|false|true|CSSAnimation ; animationcancel|e|b|t|::before|true|true|false|true|CSSAnimation"#,
        ),
    ]);
}

/// `play()` скрипта после отмены: без бокса хозяин остаётся (события и место по дереву), после смены
/// `animation-name` — нет; у снятого псевдоэлемента событий нет.
#[test]
fn play_after_cancel() {
    record(&[
        (
            "playnone",
            r#"async()=>{const d=mk('e1','animation:a 50ms'),q=mk('e2','animation:b 10s');await fr();const x=d.getAnimations()[0];d.style.display='none';await fr();const n=document.getAnimations().map(g=>g.effect.target.id);x.play();const m=document.getAnimations().map(g=>g.effect.target.id);await wait(200);return [n,m,x.playState]}"#,
            r#"[["e2"],["e1","e2"],"finished"] EV animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationstart|e2|b|0||true|true|false|true|CSSAnimation ; animationcancel|e1|a|t||true|true|false|true|CSSAnimation ; animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationend|e1|a|0.05||true|true|false|true|CSSAnimation"#,
        ),
        (
            "playname",
            r#"async()=>{const d=mk('e1','animation:a 50ms'),q=mk('e2','animation:b 10s');await fr();const x=d.getAnimations()[0];d.style.animationName='none';await fr();x.play();const m=document.getAnimations().map(g=>g.effect.target.id);await wait(200);return [m,x.playState]}"#,
            r#"[["e2","e1"],"finished"] EV animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationstart|e2|b|0||true|true|false|true|CSSAnimation ; animationcancel|e1|a|t||true|true|false|true|CSSAnimation"#,
        ),
        (
            "playremoved",
            r#"async()=>{const d=mk('e1','animation:a 50ms'),q=mk('e2','animation:b 10s');await fr();const x=d.getAnimations()[0];d.remove();await fr();t.prepend(d);x.play();const m=document.getAnimations().map(g=>g.effect.target.id+(g===x));await wait(200);return [m,x.playState]}"#,
            r#"[["e1true","e1false","e2false"],"finished"] EV animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationstart|e2|b|0||true|true|false|true|CSSAnimation ; animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationstart|e1|a|0||true|true|false|true|CSSAnimation ; animationend|e1|a|0.05||true|true|false|true|CSSAnimation ; animationend|e1|a|0.05||true|true|false|true|CSSAnimation"#,
        ),
        (
            "playpseudo",
            r#"async()=>{const d=mk('e1','');d.className='y';const q=mk('e2','animation:b 10s');await fr();const x=d.getAnimations({subtree:true})[0];d.style.display='none';await fr();ev=[];x.play();const m=document.getAnimations().map(g=>g.effect.target.id+g.animationName);await fr();await fr();return [m,x.playState]}"#,
            r#"[["e1a","e2b"],"running"]"#,
        ),
    ]);
}

/// Чтения стиля после смены `class`: `@keyframes` есть, анимаций нет — смотрится только сам элемент, один
/// раз; предки проверены кадром загрузки.
#[test]
fn style_reads_check_ancestors_once() {
    use untra_dom::animation_visit_count_for_testing as visits;
    let mut p = load("<!DOCTYPE html><style>@keyframes a{to{opacity:0}}</style><body><div><div><p id=p>x</p></div></div>");
    let before = visits();
    let read = "p.className='q';let s=0;for(let i=0;i<100;i++)s+=+getComputedStyle(p).opacity;s";
    assert_eq!(p.evaluate(read).as_deref(), Ok("100"));
    assert_eq!(visits() - before, 1);
}

/// Страница без анимаций с телом `body` и таблицей `css`; `change` — правка после загрузки. Стили
/// она не читает: анимацию начинает кадр. Ответ — цели `animationstart` по порядку.
fn started(css: &str, body: &str, change: &str) -> String {
    let mut p = load(&format!(
        "<!DOCTYPE html><meta charset=utf-8><style>{css}</style><body>{body}<script>const log=[],on=r=>r.addEventListener('animationstart',e=>log.push(e.target.id+e.pseudoElement)),$=i=>document.getElementById(i);on(document);</script>"
    ));
    assert_eq!(p.evaluate("log.join()").as_deref(), Ok(""), "до правки: {body}");
    p.evaluate(&format!("setTimeout(()=>{{{change}}},50);0")).expect("правка");
    let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(30) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.evaluate("log.join()").expect("журнал")
}

/// Первая анимация страницы начинается обычным кадром, без чтения стиля скриптом, где бы ни появился
/// `animation-name`.
#[test]
fn first_animation_starts_in_frame() {
    const K: &str = "@keyframes a{to{opacity:0}}";
    const P: &str = "<div id=w><p id=p>x</p><p id=q>y</p></div>";
    let on = |rule: &str| format!("{K}{rule}");
    let run = "animation:a 20ms";
    let typed = format!("{P}<style type=text/plain>{}</style>", on(&format!("#p{{{run}}}")));
    let cases: &[(&str, String, &str, String, &str)] = &[
        ("class", on(&format!(".r{{{run}}}")), P, "$('p').className='r'".into(), "p"),
        ("id", on(&format!("#z{{{run}}}")), P, "$('p').id='z'".into(), "z"),
        ("style", K.into(), P, format!("$('p').style.cssText='{run}'"), "p"),
        ("ancestor", on(&format!(".r p{{{run}}}")), P, "$('w').className='r'".into(), "p,q"),
        ("sibling", on(&format!(".r+p{{{run}}}")), P, "$('p').className='r'".into(), "q"),
        ("inherit", on("p{animation:inherit}"), P, format!("$('w').style.cssText='{run}'"), "w,p,q"),
        ("has", on(&format!("#w:has(.r){{{run}}}")), P, "$('p').className='r'".into(), "w"),
        ("insert", on(&format!(".r{{{run}}}")), P, "const n=document.createElement('i');n.id='n';n.className='r';$('p').before(n)".into(), "n"),
        ("empty", on(&format!("#p:empty{{{run}}}")), P, "$('p').firstChild.data=''".into(), "p"),
        ("before", on(&format!(".r::before{{content:'';{run}}}")), P, "$('p').className='r'".into(), "p::before"),
        ("after", on(&format!(".r::after{{content:'';{run}}}")), P, "$('p').className='r'".into(), "p::after"),
        ("shown", on(&format!(".h{{display:none}}#q{{{run}}}")), "<div id=w class=h><p><b id=q>y</b></p></div>", "$('w').className=''".into(), "q"),
        ("sheet", ".r{color:red}".into(), P, format!("const s=document.createElement('style');s.textContent='{K}#p{{{run}}}';document.head.append(s)"), "p"),
        ("keyframes", format!("#p{{{run}}}"), P, format!("const s=document.createElement('style');s.textContent='{K}';document.head.append(s)"), "p"),
        ("svg", format!("#p{{{run}}}"), P, format!("const s=document.createElementNS('http://www.w3.org/2000/svg','style');s.textContent='{K}';document.body.append(s)"), "p"),
        ("svg upper", format!("#p{{{run}}}"), P, format!("const s=document.createElementNS('http://www.w3.org/2000/svg','style');s.textContent='{}';document.body.append(s)", K.to_uppercase().replace("A{", "a{")), "p"),
        ("svg escaped", format!("#p{{{run}}}"), P, format!("const s=document.createElementNS('http://www.w3.org/2000/svg','style');s.textContent='{}';document.body.append(s)", K.replace("@k", "@\\\\6b ")), "p"),
        ("text", format!("#p{{{run}}}"), P, format!("document.querySelector('style').firstChild.data+='{K}'"), "p"),
        ("type", ".r{color:red}".into(), &typed, "document.querySelector('style[type]').type=''".into(), "p"),
        ("grouped", format!("#p{{{run}}}"), P, format!("document.styleSheets[0].insertRule('@media all{{{K}}}')"), "p"),
        ("replaced", ".r{color:red}".into(), P, format!("const s=new CSSStyleSheet;document.adoptedStyleSheets=[s];setTimeout(()=>s.replaceSync('{K}#p{{{run}}}'),50)"), "p"),
        ("host", ".r{color:red}".into(), P, format!("const h=document.createElement('div'),r=h.attachShadow({{mode:'open'}}),s=new CSSStyleSheet;on(r);s.replaceSync('{K}#s{{{run}}}');r.adoptedStyleSheets=[s];r.innerHTML='<b id=s>x</b>';document.body.append(h)"), "s"),
        ("insertRule", format!("#p{{{run}}}"), P, format!("document.styleSheets[0].insertRule('{K}')"), "p"),
        ("adopted", ".r{color:red}".into(), P, format!("const s=new CSSStyleSheet;s.replaceSync('{K}#p{{{run}}}');document.adoptedStyleSheets=[s]"), "p"),
        ("shadow", K.into(), P, format!("const r=$('w').attachShadow({{mode:'open'}});on(r);r.innerHTML='<style>{K}.r{{{run}}}</style><b id=s>x</b>';setTimeout(()=>r.getElementById('s').className='r',50)"), "s"),
        ("focus", on(&format!("#b:focus+p{{{run}}}")), "<button id=b></button><p id=p>x</p>", "$('b').focus()".into(), "p"),
        ("popover", on(&format!("#p:popover-open{{{run}}}")), "<p id=p popover>x</p>", "$('p').showPopover()".into(), "p"),
        ("checked", on(&format!("#b:checked+p{{{run}}}")), "<input type=checkbox id=b><p id=p>x</p>", "$('b').checked=true".into(), "p"),
        ("value", on(&format!("#b:not(:placeholder-shown)+p{{{run}}}")), "<input placeholder=z id=b><p id=p>x</p>", "$('b').value='y'".into(), "p"),
        ("target", on(&format!("#p:target{{{run}}}")), P, "location.hash='p'".into(), "p"),
        ("registerProperty", on("#p{animation-name:var(--n);animation-duration:20ms}"), P, "CSS.registerProperty({name:'--n',syntax:'<custom-ident>',inherits:true,initialValue:'a'})".into(), "p"),
        ("disabled", on(&format!("#p{{{run}}}")).replace(K, &format!("{K}/**/")), "<script>document.styleSheets[0].disabled=true</script><p id=p>x</p>", "document.styleSheets[0].disabled=false".into(), "p"),
    ];
    let got: Vec<String> =
        cases.iter().map(|(n, css, body, change, _)| format!("{n}: {}", started(css, body, change))).collect();
    let want: Vec<String> = cases.iter().map(|(n, .., want)| format!("{n}: {want}")).collect();
    assert_eq!(got, want);
}

/// То же, когда анимацию вводит соседняя таблица: её вставка, снятие, `media`, `disabled` и атрибуты,
/// от которых зависит её участие; `@keyframes` — в ней же или в другой таблице.
#[test]
fn neighbour_sheet_starts_animation_in_frame() {
    const K: &str = "@keyframes a{to{opacity:0}}";
    const RUN: &str = "#p{animation:a 20ms}";
    let all = format!("{K}{RUN}");
    let url = format!("data:text/css,{}", all.replace('#', "%23").replace(' ', "%20"));
    let link = |attrs: &str| format!("<p id=p>x</p><link id=n href='{url}' {attrs}>");
    let style = |attrs: &str, css: &str| format!("<p id=p>x</p><style id=n {attrs}>{css}</style>");
    let svg = |attrs: &str| format!("<p id=p>x</p><svg><style id=n {attrs}>{all}</style></svg>");
    let add = |css: &str| format!("const s=document.createElement('style');s.textContent='{css}';document.head.append(s)");
    let cases: &[(&str, &str, String, String)] = &[
        ("insert", K, "<p id=p>x</p>".into(), add(RUN)),
        ("remove", &all, style("", "#p{animation:none!important}"), "$('n').remove()".into()),
        ("media", K, style("media=print", RUN), "$('n').media='all'".into()),
        ("media keyframes", RUN, style("media=print", K), "$('n').media='all'".into()),
        ("disabled", &all, style("", "#p{animation:none!important}"), "$('n').sheet.disabled=true".into()),
        ("late keyframes", RUN, "<p id=p>x</p>".into(), add(K)),
        ("svg media", "", svg("media=print"), "$('n').setAttribute('media','all')".into()),
        ("svg type", "", svg("type=text/plain"), "$('n').removeAttribute('type')".into()),
        ("style title", "", format!("<style title=x>i{{color:red}}</style>{}", style("title=y", &all)), "$('n').title='x'".into()),
        ("link insert", "", "<p id=p>x</p>".into(), format!("const l=document.createElement('link');l.rel='stylesheet';l.href='{url}';document.head.append(l)")),
        ("link media", "", link("rel=stylesheet media=print"), "$('n').media='all'".into()),
        ("link type", "", link("rel=stylesheet type=text/plain"), "$('n').type='text/css'".into()),
        ("link rel", "", link("rel=x"), "$('n').rel='stylesheet'".into()),
        ("link href", "", link("rel=stylesheet").replace(&url, "data:text/css,"), format!("$('n').href='{url}'")),
        ("link disabled", "", link("rel=stylesheet disabled"), "$('n').disabled=false".into()),
        ("link title", "", format!("<link rel=stylesheet title=x href='data:text/css,'>{}", link("rel=stylesheet title=y")), "$('n').title='x'".into()),
    ];
    let got: Vec<String> = cases.iter().map(|(n, css, body, change)| format!("{n}: {}", started(css, body, change))).collect();
    let want: Vec<String> = cases.iter().map(|(n, ..)| format!("{n}: p")).collect();
    assert_eq!(got, want);
}

/// Идущую анимацию смена соседней таблицы не перезапускает, а снятие её правила отменяет в кадре.
#[test]
fn neighbour_sheet_changes_keep_running_animation() {
    let mut p = load(
        "<!DOCTYPE html><style>@keyframes a{to{opacity:0}}</style><style id=r media=print>#p{animation:a 1e6s}</style><style id=n>i{color:red}</style><body><p id=p>x</p><script>const log=[],fr=()=>new Promise(requestAnimationFrame);for(const t of ['animationstart','animationcancel'])document.addEventListener(t,e=>log.push(t))</script>",
    );
    let mut step = |js: &str| {
        p.evaluate(&format!("(async()=>{{{js};await fr();await fr();window.out=log.join()}})();0")).expect("шаг");
        // Идущая анимация простоя не даёт: хватит нескольких кадров.
        p.run_until_idle(RunLimits { max_tasks: 200, max_time: Duration::from_secs(5) });
        let same = p.evaluate("p.getAnimations()[0]===window.x&&x.playState").expect("анимация");
        format!("{} {same}", p.evaluate("out").expect("журнал"))
    };
    for js in [
        "r.media='';x=p.getAnimations()[0]",
        "n.media='print'",
        "n.media=''",
        "n.sheet.disabled=true",
        "n.sheet.disabled=false",
        "n.remove()",
        "document.head.prepend(n)",
        "n.textContent='@keyframes b{to{color:red}}'",
        "r.media='all'",
    ] {
        assert_eq!(step(js), "animationstart running", "{js}");
    }
    for (js, off) in [("r.media='print'", true), ("r.media=''", false)] {
        let want = if off { "animationstart,animationcancel" } else { "animationstart,animationcancel,animationstart" };
        assert_eq!(step(js), format!("{want} false"), "{js}");
    }
}

/// Пока `@keyframes` нет, посторонний атрибут `style` и `link` его текст не разбирает, а влияющий —
/// только если в тексте может быть `@keyframes` или `@import`.
#[test]
fn source_attributes_parse_only_when_needed() {
    use untra_dom::sheet_parse_count_for_testing as parses;
    let mut p = load("<!DOCTYPE html><style>p{color:red}</style><link rel=stylesheet href='data:text/css,i{color:red}'><body><p>x</p>");
    let mut spent = |js: &str| {
        let before = parses();
        p.evaluate(&format!("{js};0")).expect("правка");
        parses() - before
    };
    assert_eq!(spent("const [h,l]=document.querySelectorAll('style,link'),svg=t=>{const s=document.createElementNS('http://www.w3.org/2000/svg','style');s.textContent=t;return s},a=svg('p{content:\"\\\\e900\"}@media all{p{margin:0}}'),b=svg('@import \"data:text/css,\";');document.body.append(a)"), 0);
    assert_eq!(spent("document.body.append(b)"), 1);
    for n in ["data-x", "class", "id", "nonce"] {
        assert_eq!(spent(&format!("for(const e of [h,l,a,b])e.setAttribute('{n}','1')")), 0, "{n}");
    }
    for n in ["media", "title", "type"] {
        assert_eq!(spent(&format!("a.setAttribute('{n}','{}')", if n == "type" { "text/css" } else { "all" })), 0, "{n}");
    }
    assert_eq!(spent("b.setAttribute('media','all')"), 1);
    assert_eq!(spent("for(const e of [h,l]){e.sheet.insertRule('b{margin:0}');for(const n of ['data-x','media','title'])e.setAttribute(n,'')}"), 0);
}

/// Спокойная страница: каждая правка `steps` — сама по себе, без таймера и чтения стиля, за ней — работа
/// до простоя. Ответ — цели `animationstart` и сдвиг часов за последнюю правку: без кадра их нет.
fn quiet(css: &str, body: &str, steps: &[&str]) -> (String, bool) {
    let mut p = load(&format!(
        "<!DOCTYPE html><meta charset=utf-8><style>{css}</style><body>{body}<script>const log=[],$=i=>document.getElementById(i);document.addEventListener('animationstart',e=>log.push(e.target.id))</script>"
    ));
    let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(30) };
    let mut last = String::new();
    for js in steps {
        assert_eq!(p.evaluate("log.join()").as_deref(), Ok(""), "до правки: {js}");
        last = p.evaluate("performance.now()").expect("часы");
        p.evaluate(&format!("{js};0")).expect("правка");
        assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    }
    (p.evaluate("log.join()").expect("журнал"), p.evaluate("performance.now()").expect("часы") != last)
}

/// Состояние элемента, которое меняет только стиль: `CustomStateSet`, `referenceTarget`.
/// Без `@keyframes` кадр тоже есть: состояние — в правиле (ADR 142).
#[test]
fn element_state_starts_animation_in_frame() {
    const HOST: &str = "<x-a id=p></x-a><script>class A extends HTMLElement{constructor(){super();this.i=this.attachInternals();this.attachShadow({mode:'open'}).innerHTML='<style>@keyframes b{to{opacity:0}}:host(:state(host)){animation:b 20ms}</style><form id=f></form>'}};customElements.define('x-a',A);const s=document.getElementById('p').i.states;s.add('old')</script>";
    // Цель `referenceTarget` — форма: `radio` уходит из группы с отмеченным.
    const FORM: &str = "<div id=h></div><input type=radio name=n checked><input type=radio name=n id=p form=h><script>document.getElementById('h').attachShadow({mode:'open'}).innerHTML='<form id=f></form>'</script>";
    let cases: &[(&str, &str, &str, &str)] = &[
        ("add", "#p:state(open)", HOST, "s.add('open')"),
        ("add host", "i", HOST, "s.add('host')"),
        ("delete", "#p:not(:state(old))", HOST, "s.delete('old')"),
        ("clear", "#p:not(:state(old))", HOST, "s.clear()"),
        ("reference target", "#p:indeterminate", FORM, "$('h').shadowRoot.referenceTarget='f'"),
    ];
    let mut got = Vec::new();
    for (n, sel, body, js) in cases {
        let run = |keyframes: &str, body: &str| quiet(&format!("{keyframes}{sel}{{animation:a 20ms}}"), body, &[js]);
        let (log, _) = run("@keyframes a{to{opacity:0}}", body);
        let (_, frame) = run("", &body.replace("@keyframes b{to{opacity:0}}", ""));
        got.push(format!("{n}: {log} {frame}"));
    }
    let want: Vec<String> = cases.iter().map(|(n, ..)| format!("{n}: p true")).collect();
    assert_eq!(got, want);
}

/// Повторный тег `body` у разборщика дописывает атрибуты элементу: `document.write` на спокойной странице.
#[test]
fn merged_body_attributes_start_animation_in_frame() {
    let open = "document.open();document.write(`<!DOCTYPE html><style>@keyframes a{to{opacity:0}}.go p{animation:a 20ms}</style><body><p id=p>x</p><script>document.addEventListener('animationstart',e=>log.push(e.target.id))<\\/script>`)";
    let (log, _) = quiet("", "", &[open, "document.write('<body class=go>')"]);
    assert_eq!(log, "p");
}

/// Атрибут вводит в набор таблицу, изменённую через CSSOM: смотрится её содержимое, а не исходный текст
/// или ответ. Смена набора таблиц — кадр и без анимаций (ADR 142).
#[test]
fn edited_sheet_enters_by_attribute() {
    const EDIT: &str = "const t=$('n').sheet;t.insertRule('@keyframes a{to{opacity:0}}');t.insertRule('#p{animation:a 20ms}')";
    const DROP: &str = "const t=$('n').sheet;while(t.cssRules.length)t.deleteRule(0)";
    let link = "<p id=p>x</p><link id=n rel=stylesheet media=print href='data:text/css,'>";
    let full = "<p id=p>x</p><style id=n media=print>@keyframes a{to{opacity:0}}#p{animation:a 20ms}</style>";
    let cases: &[(&str, &str, &str, &str, &str, bool)] = &[
        ("style media", "<p id=p>x</p><style id=n media=print></style>", EDIT, "$('n').media='all'", "p", true),
        ("style title", "<style title=x>i{color:red}</style><p id=p>x</p><style id=n title=y></style>", EDIT, "$('n').title='x'", "p", true),
        ("link media", link, EDIT, "$('n').media='all'", "p", true),
        ("emptied", full, DROP, "$('n').media='all'", "", true),
        ("other attribute", full, EDIT, "$('n').className='x'", "", false),
    ];
    let mut got = Vec::new();
    for (n, body, edit, change, ..) in cases {
        let r = quiet("", body, &[edit, change]);
        got.push(format!("{n}: {r:?}"));
    }
    let want: Vec<String> = cases.iter().map(|(n, .., log, frame)| format!("{n}: {:?}", (log, frame))).collect();
    assert_eq!(got, want);
}

/// Чтения соседей подряд, до первого кадра: правка общего предка между ними не теряется, хотя цепочка
/// предков проверена соседним чтением.
#[test]
fn ancestor_change_between_sibling_reads() {
    for change in ["w.className='r'", "p.className='x';w.className='r'", "w.className='r';p.className='x'", "u.className='r';p.className='x'", "w.className='i'"] {
        let mut p = load(&format!(
            "<!DOCTYPE html><style>@keyframes a{{from,to{{opacity:.5}}}}.r p,.i{{animation:a 10s}}.i p{{animation:inherit}}</style><body><div id=u><div id=w><p id=p>x</p><p id=q>y</p></div></div><script>const o=e=>getComputedStyle(e).opacity,l=[o(p),o(q),o(p)];{change};l.push(o(q),o(p))</script>"
        ));
        assert_eq!(p.evaluate("l.join()").as_deref(), Ok("1,1,1,0.5,0.5"), "{change}");
    }
}

/// Регистрация свойства меняет `var()` в `animation-name`: старт виден и чтению стиля, до кадра.
#[test]
fn registered_property_starts_animation_on_read() {
    let mut p = load("<!DOCTYPE html><style>@keyframes a{from,to{opacity:.5}}p{animation-name:var(--n);animation-duration:10s}</style><body><p id=p>x</p>");
    p.evaluate("const fr=()=>new Promise(requestAnimationFrame);fr().then(fr)").expect("кадр");
    let read = "const s=getComputedStyle(p),o=s.opacity;CSS.registerProperty({name:'--n',syntax:'<custom-ident>',inherits:true,initialValue:'a'});[o,s.opacity,s.animationName,p.getAnimations().length].join()";
    assert_eq!(p.evaluate(read).as_deref(), Ok("1,0.5,a,1"));
}

/// То же при смене среды медиа-запросов: признак и размер окна.
#[test]
fn media_change_starts_animation_in_frame() {
    let page = |query: &str| {
        load(&format!(
            "<!DOCTYPE html><style>@keyframes a{{to{{opacity:0}}}}@media ({query}){{#p{{animation:a 20ms}}}}</style><body><p id=p>x</p><script>const log=[];document.addEventListener('animationstart',e=>log.push(e.target.id))</script>"
        ))
    };
    let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(30) };
    let mut p = page("prefers-reduced-motion:reduce");
    assert_eq!(p.evaluate("log.join()").as_deref(), Ok(""));
    p.set_emulated_media("", vec![("prefers-reduced-motion".into(), "reduce".into())]);
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    assert_eq!(p.evaluate("log.join()").as_deref(), Ok("p"));
    drop(p);
    let mut p = page("max-width:500px");
    assert_eq!(p.evaluate("log.join()").as_deref(), Ok(""));
    let m = untra_page::DeviceMetrics { width: 400, height: 600, device_scale_factor: 1.0, ..Default::default() };
    p.set_device_metrics_override(m).expect("размер окна");
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    assert_eq!(p.evaluate("log.join()").as_deref(), Ok("p"));
}

/// Печать в PDF: анимацию, которой правила печати не касаются, она не перезапускает и событий не даёт;
/// отменённая правилами печати после неё начинается заново. Медиа-запросы сверки — по той же области
/// листа, что у раскладки (область 741.33 × 981.33 до целых вверх не округляется). Дальше кадры документ целиком не обходят. Ответы
/// Chrome: события до и после печати, прежний ли объект, прежнее ли начало, состояние.
#[test]
fn printing_keeps_animations() {
    use untra_dom::animation_visit_count_for_testing as visits;
    let list = "<i>y</i>".repeat(500);
    let cases = [
        ("#p{animation:a 100s}", "start | true true running"),
        ("#p{animation:a 100s -50s linear paused}", "start | true true paused"),
        ("#p{animation:a 20ms both}", "start end | true true finished"),
        ("#p::before{content:'z';animation:a 100s}", "start | true true running"),
        ("@media screen{@keyframes b{to{opacity:0}}}#p{animation:b 100s}", "start | cancel start false false idle"),
        ("#p{animation:a 100s}@media print{#p{animation:none}}", "start | cancel start false false idle"),
        ("#p{animation:a 100s}@media print{#p{display:none}}", "start | cancel start false false idle"),
        ("@media print{#p{animation:a 100s}}", "| true false -"),
        ("@media print{@keyframes a{to{opacity:.5}}}#p{animation:a 100s}", "start | true true running"),
        ("#p{animation:a 100s}@media print and (width:742px){#p{animation:none}}", "start | true true running"),
        ("#p{animation:a 100s}@media print and (height:982px){#p{animation:none}}", "start | true true running"),
        ("#p{animation:b 100s}@media not all and (width:742px){@keyframes b{to{opacity:0}}}", "start | true true running"),
        ("#p{animation:a 100s}@media print{#p{animation-duration:50s}}", "start | true true running"),
    ];
    let mut got = Vec::new();
    for (css, _) in cases {
        let mut p = load(&format!(
            "<!DOCTYPE html><style>@keyframes a{{to{{opacity:0}}}}</style><body><p id=p>x</p>{list}<script>const log=[];for(const n of ['animationstart','animationcancel','animationend'])document.addEventListener(n,e=>log.push(n.slice(9)))</script>"
        ));
        // Идущая анимация заказывает кадры без конца: простоя страница не достигает.
        let run = |p: &mut Page, js: &str| {
            p.evaluate(js).expect("шаг");
            p.run_until_idle(RunLimits { max_tasks: 100_000, max_time: Duration::from_millis(200) });
        };
        run(&mut p, &format!("document.styleSheets[0].ownerNode.append({css:?});0"));
        run(&mut p, "log.push('|');var x=document.getAnimations()[0],st=x&&x.startTime;0");
        p.print_to_pdf(untra_page::PrintParams::default()).expect("печать");
        run(&mut p, "0");
        let end = "log.join(' ')+' '+(x===document.getAnimations()[0])+' '+(!!x&&x.startTime===st)+' '+(x?x.playState:'-')";
        let state = p.evaluate(end).expect("итог");
        let before = visits();
        run(&mut p, "0");
        got.push((css, state, visits() - before));
    }
    let want: Vec<_> = cases.iter().map(|(css, want)| (*css, want.to_string(), 0)).collect();
    assert_eq!(got, want);
}

/// Пока анимаций нет, `@keyframes` и правило с `animation-name` не заставляют обходить документ:
/// смотрят только элементы со сменившимся стилем.
#[test]
fn idle_keyframes_visit_changed_only() {
    use untra_dom::animation_visit_count_for_testing as visits;
    let list = "<p>x</p>".repeat(500);
    let mut p = load(&format!(
        "<!DOCTYPE html><style>@keyframes a{{to{{opacity:0}}}}.never{{animation:a 1s}}.q{{color:red}}</style><body>{list}"
    ));
    p.evaluate("const l=document.querySelectorAll('p'),fr=()=>new Promise(requestAnimationFrame);fr().then(fr)").expect("кадр");
    let mut spent = |js: &str| {
        let before = visits();
        p.evaluate(js).expect("правка");
        let lim = RunLimits { max_tasks: 100_000, max_time: Duration::from_secs(30) };
        assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
        visits() - before
    };
    spent("l[0].className='q';fr()");
    assert!(spent("(async()=>{for(let i=0;i<20;i++){l[i].textContent='y'+i;await fr()}})()") <= 40);
    assert!(spent("for(let i=0;i<100;i++){l[i].className='q';getComputedStyle(l[i]).color}") <= 200);
}

/// Чтение стиля при идущей анимации и `@container` в таблице: вне контейнера размера правка структуры
/// раскладки не требует, внутри — требует (Blink `ElementLayoutUpgrade::ShouldUpgrade`).
#[test]
fn style_read_outside_container_needs_no_layout() {
    use untra_dom::layout_count_for_testing as layouts;
    let mut p = load(
        "<!DOCTYPE html><style>@keyframes a{to{left:9px}}.on #run{animation:a 1000s}#c{container-type:inline-size}@container (min-width:1px){.in{color:red}}</style><body><div id=run>x</div><div id=c><p class=in id=in>x</p></div><div id=o><p id=out>x</p></div>",
    );
    assert_eq!(p.evaluate("document.body.className='on';document.getAnimations().length").as_deref(), Ok("1"));
    let mut spent = |id: &str| {
        let before = layouts();
        let js = format!("{{let e=document.getElementById('{id}'),s=0;for(let i=0;i<10;i++){{e.parentNode.append(document.createElement('i'));s+=+getComputedStyle(e).opacity}}s}}");
        assert_eq!(p.evaluate(&js).as_deref(), Ok("10"));
        layouts() - before
    };
    assert_eq!(spent("out"), 0, "вне контейнера");
    assert_eq!(spent("in"), 10, "внутри контейнера");
}

/// `animation-name` из правила `@container` верен в чтении сразу после правки, сменившей размер
/// контейнера: у потомка, у `::before` самого контейнера и у элемента, перенесённого в контейнер.
#[test]
fn container_rule_animation_on_read() {
    let mut p = load(
        "<!DOCTYPE html><style>@keyframes a{from{opacity:.5}to{opacity:.5}}@keyframes m{to{left:9px}}.on #run{animation:m 1000s}\
         #c{container-type:inline-size;width:100px}#c::before{content:'-'}@container (min-width:200px){.k{animation:a 1000s}#c::before{animation:a 1000s}}</style>\
         <body><div id=run>x</div><div id=c><p id=k class=k>x</p></div><p id=o class=k>x</p>\
         <script>const g=(e,p)=>{const s=getComputedStyle(e,p);return s.animationName+' '+s.opacity}</script>",
    );
    let mut step = |js: &str| p.evaluate(js).expect("сценарий");
    assert_eq!(step("document.body.className='on';document.getAnimations().length"), "1");
    assert_eq!(step("[g(k),g(c,'::before'),g(o)].join()"), "none 1,none 1,none 1");
    assert_eq!(step("c.style.width='300px';g(k)"), "a 0.5");
    assert_eq!(step("c.style.width='100px';g(k)"), "none 1");
    assert_eq!(step("c.style.width='300px';g(c,'::before')"), "a 0.5");
    assert_eq!(step("c.style.width='100px';g(c,'::before')"), "none 1");
    assert_eq!(step("c.style.width='300px';c.append(o);g(o)"), "a 0.5");
    assert_eq!(step("document.body.append(o);g(o)"), "none 1");
}

/// Класс и размер контейнера сменились вместе, а `animation-name` прежний: чтение стиля сверяет
/// анимации уже по новым размерам, и идущая анимация остаётся той же.
#[test]
fn container_resize_on_read_keeps_animation() {
    let mut p = load(
        "<!DOCTYPE html><style>@keyframes a{from{opacity:.5}to{opacity:.5}}#c{container-type:inline-size;width:100px}\
         .o{animation:a 1000s}@container (min-width:200px){.k{animation:a 1000s}}</style><body><div id=c><p id=k>x</p></div>",
    );
    let js = "k.className='o';const x=k.getAnimations()[0];c.style.width='300px';k.className='k';const o=getComputedStyle(k).opacity;[o,x.playState,k.getAnimations().length,k.getAnimations()[0]===x].join()";
    assert_eq!(p.evaluate(js).as_deref(), Ok("0.5,running,1,true"));
}

/// Страница с идущей анимацией: кадр и правка смотрят только элементы со сменившимся стилем, а не
/// весь документ.
#[test]
fn running_animation_visits_changed_only() {
    use untra_dom::animation_visit_count_for_testing as visits;
    let list = "<p>x</p>".repeat(2000);
    let mut p = load(&format!(
        "<!DOCTYPE html><style>@keyframes a{{to{{left:9px}}}}#a{{animation:a 1000s}}.q{{color:red}}.b{{animation:a 500s}}p::before{{content:'-'}}</style><body>{list}<div id=t>x</div>"
    ));
    let mut spent = |js: &str| {
        let before = visits();
        p.evaluate(js).expect("правка");
        p.run_until_idle(RunLimits { max_tasks: 100_000, max_time: Duration::from_millis(500) });
        let n = visits() - before;
        (n, p.evaluate("document.getAnimations().map(x=>x.effect.target.id||x.effect.target.className).join()").expect("анимации"))
    };
    spent("const l=document.querySelectorAll('p'),fr=()=>new Promise(requestAnimationFrame);t.id='a';fr()");
    let (n, live) = spent("(async()=>{for(let i=0;i<10;i++){l[i].className='q';await fr()}})()");
    assert!(n <= 100, "кадры с правкой: {n}");
    assert_eq!(live, "a");
    let (n, live) = spent("l[1000].className='b';getComputedStyle(l[1000]).left");
    assert!(n <= 100, "вторая анимация: {n}");
    assert_eq!(live, "b,a");
    let (n, live) = spent("l[1000].className='';getComputedStyle(l[1000]).left");
    assert!(n <= 100, "снятая анимация: {n}");
    assert_eq!(live, "a");
}

/// `@container style()` именованного предка и `rem` доходят до потомков мимо элементов, чей стиль
/// прежний.
#[test]
fn running_animation_sees_distant_ancestors() {
    let mut p = load(
        "<!DOCTYPE html><style>@property --r{syntax:'<length>';inherits:false;initial-value:0px}@keyframes a{to{left:9px}}@keyframes m{from,to{margin-left:1rem}}\
         #w{container-name:n}@container n style(--r:1px){#c{animation:a 1000s}}.on #run{animation:m 1000s}body{font-size:16px}</style>\
         <body><i id=run>x</i><div id=w><div><div><p id=c>x</p></div></div></div>",
    );
    let mut live = |js: &str| {
        p.evaluate(js).expect("правка");
        p.run_until_idle(RunLimits { max_tasks: 100_000, max_time: Duration::from_millis(200) });
        p.evaluate("document.getAnimations().map(x=>x.effect.target.id).join()+' '+getComputedStyle(run).marginLeft").expect("анимации")
    };
    let steps = [
        ("document.body.className='on'", "run 16px"),
        ("w.style.setProperty('--r','1px')", "run,c 16px"),
        ("document.documentElement.style.fontSize='20px'", "run,c 20px"),
        ("w.style.setProperty('--r','2px')", "run 20px"),
    ];
    let got: Vec<_> = steps.iter().map(|(js, _)| (*js, live(js))).collect();
    let want: Vec<_> = steps.iter().map(|(js, w)| (*js, w.to_string())).collect();
    assert_eq!(got, want);
}

/// Рядом с идущей анимацией остальные начинаются и отменяются по памяти прохода: предок без бокса,
/// снятие и перенос узла, псевдоэлемент, таблица.
#[test]
fn running_animation_keeps_others_in_step() {
    let mut p = load(
        "<!DOCTYPE html><style>@keyframes a{to{left:9px}}\
         .on .a,.on .b::before{animation:a 1000s}.b::before{content:'-'}.off{display:none}</style>\
         <body><i id=run class=a>x</i><div id=w><div><p id=p class=a>x</p><p id=q class=b>y</p></div></div><div id=z class=off></div>",
    );
    let mut live = |js: &str| {
        p.evaluate(js).expect("правка");
        p.run_until_idle(RunLimits { max_tasks: 100_000, max_time: Duration::from_millis(200) });
        p.evaluate("document.getAnimations().map(x=>x.effect.target.id+(x.effect.pseudoElement||'')).join()").expect("анимации")
    };
    let steps = [
        ("document.body.className='on'", "run,p,q::before"),
        ("w.className='off'", "run"),
        ("w.className=''", "run,p,q::before"),
        ("q.className=''", "run,p"),
        ("q.className='b'", "run,p,q::before"),
        ("z.append(p)", "run,q::before"),
        ("w.append(p)", "run,q::before,p"),
        ("document.body.prepend(p)", "p,run,q::before"),
        ("window.gone=q;q.remove()", "p,run"),
        ("w.append(gone)", "p,run,q::before"),
        ("document.styleSheets[0].insertRule('#q::before{content:none!important}',4)", "p,run"),
    ];
    let got: Vec<_> = steps.iter().map(|(js, _)| (*js, live(js))).collect();
    let want: Vec<_> = steps.iter().map(|(js, w)| (*js, w.to_string())).collect();
    assert_eq!(got, want);
}

/// `CSSAnimation`: вид объекта, сохранение при смене тайминга, порядок `getAnimations()`.
#[test]
fn animation_objects() {
    record(&[
        (
            "obj",
            r#"async()=>{const d=mk('e','animation:a 10s 1s 2 alternate both paused ease-in');const x=d.getAnimations()[0];return [String(x),x.constructor.name,x.id,x.animationName,x.playState,x.pending,x.currentTime,x.startTime,x.effect.getTiming(),Object.getOwnPropertyNames(Object.getPrototypeOf(x))]}"#,
            r#"["[object CSSAnimation]","CSSAnimation","","a","paused",true,0,null,{"delay":1000,"direction":"alternate","duration":10000,"easing":"linear","endDelay":0,"fill":"both","iterationStart":0,"iterations":2},["animationName","constructor"]]"#,
        ),
        (
            "same",
            r#"async()=>{const d=mk('e','animation:a 10s');const x=d.getAnimations()[0];d.style.animationDuration='5s';const y=d.getAnimations()[0];return [x===y,x.effect.getTiming().duration]}"#,
            r#"[true,5000]"#,
        ),
        (
            "order",
            r#"async()=>{const d=mk('e','animation:a 10s,b 10s'),c=mk('c','animation:b 10s');const w=c.animate([],1e4);d.style.animationName='b,a';const l=x=>x.animationName||'waapi';return [document.getAnimations().map(x=>l(x)+'@'+x.effect.target.id),d.getAnimations().map(l)]}"#,
            r#"[["b@e","a@e","b@c","waapi@c"],["b","a"]]"#,
        ),
    ]);
}

/// Поиск `@keyframes`: последнее правило имени, появление и снятие таблицы, `var()` в имени, `!important` выше анимации.
#[test]
fn keyframes_lookup() {
    record(&[
        (
            "dupname",
            r#"async()=>{const d=mk('e','animation:dup 10s paused');return [cs(d),d.getAnimations().length]}"#,
            r#"["0.4",1]"#,
        ),
        (
            "missing",
            r#"async()=>{const d=mk('e','animation:nope 10s');const n=d.getAnimations().length;const s=document.createElement('style');s.textContent='@keyframes nope{from,to{opacity:.3}}';document.head.append(s);const r=[n,d.getAnimations().length,cs(d)];s.remove();r.push(d.getAnimations().length,cs(d));return r}"#,
            r#"[0,1,"0.3",0,"1"]"#,
        ),
        (
            "var",
            r#"async()=>{const d=mk('e','--n:dup;animation:var(--n) 10s paused');return [cs(d),d.getAnimations().length]}"#,
            r#"["0.4",1]"#,
        ),
        (
            "important",
            r#"async()=>{const d=mk('e','animation:dup 10s paused;opacity:.9!important');return cs(d)}"#,
            r#""0.9""#,
        ),
    ]);
}

/// Кадры: слияние по смещению и функции времени, нейтральные кадры с вычисленными значениями.
#[test]
fn computed_keyframes() {
    record(&[
        (
            "frames",
            r#"async()=>{const d=mk('e','animation:m 10s linear paused -2s;width:1px');return [d.getAnimations()[0].effect.getKeyframes(),cs(d),cs(d,'width')]}"#,
            r#"[[{"offset":0,"easing":"steps(1)","composite":"auto","opacity":"0","computedOffset":0},{"offset":0,"easing":"linear","composite":"replace","width":"1px","computedOffset":0},{"offset":0.5,"easing":"linear","composite":"auto","width":"5px","opacity":"0.5","computedOffset":0.5},{"offset":1,"easing":"linear","composite":"add","opacity":"1","computedOffset":1},{"offset":1,"easing":"linear","composite":"replace","width":"1px","computedOffset":1}],"0","1px"]"#,
        ),
    ]);
}

/// Правки скрипта сильнее `animation-*`: пауза, тайминг, кадры.
#[test]
fn script_overrides_css() {
    record(&[
        (
            "playstate",
            r#"async()=>{const d=mk('e','animation:a 10s paused');const x=d.getAnimations()[0];const r=[x.playState];x.play();r.push(x.playState);d.style.animationPlayState='running';r.push(x.playState);d.style.animationPlayState='paused';r.push(x.playState);return r}"#,
            r#"["paused","running","running","running"]"#,
        ),
        (
            "playstate2",
            r#"async()=>{const d=mk('e','animation:a 10s');const x=d.getAnimations()[0];const r=[x.playState];d.style.animationPlayState='paused';r.push(x.playState,x.pending);d.style.animationPlayState='running';r.push(x.playState,x.pending);return r}"#,
            r#"["running","paused",true,"running",true]"#,
        ),
        (
            "settiming",
            r#"async()=>{const d=mk('e','animation:a 10s');const x=d.getAnimations()[0];x.effect.updateTiming({duration:3000});d.style.animationDuration='7s';const r=[x.effect.getTiming().duration];d.style.animationIterationCount='4';r.push(x.effect.getTiming().duration,x.effect.getTiming().iterations);return r}"#,
            r#"[3000,3000,4]"#,
        ),
        (
            "setframes",
            r#"async()=>{const d=mk('e','animation:a 10s paused');const x=d.getAnimations()[0];x.effect.setKeyframes({opacity:[.7,.7]});const r=[cs(d)];d.style.animationDuration='7s';r.push(cs(d));return r}"#,
            r#"["0.7","0"]"#,
        ),
    ]);
}

/// Анимация цели из чужого документа (ответы того же Chrome): документ снимает только свои
/// заменённые анимации, а `getAnimations()` документа снятого кадра отдаёт его собственные.
#[test]
fn animations_of_two_documents() {
    let mut p = load(r#"<!DOCTYPE html><meta charset=utf-8><body><iframe id=f srcdoc="<!DOCTYPE html><div id=x>1</div>"></iframe><pre id=out></pre><script>
const log=[];const fr=()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)));
onload=async()=>{try{
 const w=f.contentWindow,d=f.contentDocument,x=d.getElementById('x');
 const ev=(n,a)=>a.onremove=()=>log.push('remove '+n);
 const B=x.animate([{opacity:0},{opacity:.3}],{duration:10,fill:'both'});ev('B',B);B.finish();await fr();
 const A=new Animation(new KeyframeEffect(x,[{opacity:0},{opacity:.8}],{duration:10,fill:'both'}));ev('A',A);A.play();A.finish();await fr();await fr();
 log.push('replace B='+B.replaceState+' A='+A.replaceState+' opacity='+w.getComputedStyle(x).opacity+' frame='+d.getAnimations().length+' parent='+document.getAnimations().length);
 const C=x.animate([{opacity:0},{opacity:.5}],{duration:10,fill:'both'});ev('C',C);C.finish();await fr();await fr();
 log.push('same-doc B='+B.replaceState+' A='+A.replaceState+' C='+C.replaceState+' opacity='+w.getComputedStyle(x).opacity);
 const P=x.animate([{width:'1px'},{width:'9px'}],1000);P.pause();P.currentTime=500;
 log.push('before remove n='+d.getAnimations().length);f.remove();
 let n;try{n=d.getAnimations().length}catch(e){n=e.name+': '+e.message}
 log.push('after remove n='+n+' P='+P.playState+' '+P.currentTime);
}catch(e){log.push('ERR '+e)}out.textContent=log.join('\n');document.title='done'};
</script>"#);
    let got = p.evaluate("log.join('\\n')").expect("журнал");
    let want = [
        "replace B=active A=active opacity=0.8 frame=2 parent=0",
        "remove B",
        "same-doc B=removed A=active C=active opacity=0.5",
        "before remove n=3",
        "after remove n=2 P=paused 500",
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

/// Псевдоэлементы и `display: none`, функция крайних кадров `getKeyframes()`,
/// `animation-timeline` и `timeline` скрипта, `ready` при смене `animation-play-state`. Ответы
/// Chrome for Testing 157.0.8103.78, два захода с одним ответом (`::backdrop` не вошёл: нет
/// `showModal`).
#[test]
fn pseudo_display_keyframes_timeline() {
    let mut p = load(PROBE);
    assert_eq!(p.evaluate("document.title").as_deref(), Ok("done"));
    let got = p.evaluate("L.join('\\n')").expect("журнал");
    assert_eq!(got.lines().collect::<Vec<_>>(), PROBE_WANT.lines().collect::<Vec<_>>());
}

const PROBE: &str = r#"<!DOCTYPE html><meta charset=utf-8><title>wait</title><style>
@keyframes o{from{opacity:.2}to{opacity:.8}}
@keyframes tonone{from{margin-left:100px;display:block}to{margin-left:200px;display:none}}
@keyframes toblock{from{display:block}to{display:block}}
@keyframes cnone{from{content:"a"}to{content:none}}
@keyframes cval{from{content:"a"}to{content:"b"}}
@keyframes m{from{margin-left:10px}to{margin-left:20px}}
@keyframes half{50%{opacity:.5}}
@keyframes cust{from{opacity:.1;--x:1px}to{opacity:1}}
@keyframes cust2{from{opacity:.1}to{opacity:1;--x:1px}}
@keyframes lin{from,to{animation-timing-function:linear}50%{left:10px}}
@keyframes part{from{left:1px;top:2px}to{left:3px}}
@keyframes parts{from{left:1px;top:2px;animation-timing-function:ease-in}to{left:3px;animation-timing-function:ease-in}}
@keyframes comp{from{left:1px;animation-composition:add}to{top:3px}}
.p::before{content:"x"} 
#a1.r::before{animation:o 10s linear paused}
#a2::before{content:"x"} #a2.r::before{animation:tonone 1s forwards}
#a3::before{content:"x"} #a3.r::before{animation:cnone 1s forwards}
#a4::before{animation:cval 1s linear paused}
#a5::before{content:"x";display:none} #a5.r::before{animation:toblock 1s linear paused}
#a6::before{content:"x"} #a6.r::before{animation:o 10s linear paused} #a6.n::before{content:none} #a6.d::before{display:none}
#e1{display:none} #e1.r{animation:toblock 1s linear paused}
#e2.r{animation:o 10s linear paused} #e2.n{display:none}
#e3.r{animation:tonone 1s forwards}
</style><body><div id=a1></div><div id=a2></div><div id=a3></div><div id=a4></div><div id=a5></div><div id=a6></div><div id=e1></div><div id=e2></div><div id=e3><b id=e3c></b></div><div id=t></div><script>
const L=[],log=L,t_=(n,f)=>{try{L.push(n+': '+JSON.stringify(f()))}catch(e){L.push(n+': !'+e.name+'|'+e.message)}};
const $=i=>document.getElementById(i),N=n=>n.getAnimations({subtree:true}).length,cs=(n,p)=>{const s=getComputedStyle(n,p);return [s.display,s.opacity,s.content,s.marginLeft]};
t_('before без content',()=>{$('a1').className='r';return [N($('a1')),cs($('a1'),'::before')]});
t_('before к none',()=>{const n=$('a2');n.className='r';const a=n.getAnimations({subtree:true});const r=[a.length,cs(n,'::before')];a[0].finish();return r.concat([N(n),cs(n,'::before'),a[0].playState])});
t_('before к content none',()=>{const n=$('a3');n.className='r';const a=n.getAnimations({subtree:true});const r=[a.length,cs(n,'::before')];a[0].finish();return r.concat([N(n),cs(n,'::before'),a[0].playState])});
t_('content только из кадров',()=>[N($('a4')),cs($('a4'),'::before')]);
t_('before база none',()=>{const n=$('a5');n.className='r';return [N(n),cs(n,'::before')]});
t_('before теряет content',()=>{const n=$('a6');n.className='r';const a=n.getAnimations({subtree:true})[0];n.className='r n';const r=[N(n),a.playState,cs(n,'::before')];n.className='r';r.push(N(n),n.getAnimations({subtree:true})[0]===a);return r});
t_('before база становится none',()=>{const n=$('a6');const a=n.getAnimations({subtree:true})[0];n.className='r d';const r=[N(n),a.playState,cs(n,'::before')];n.className='r';r.push(N(n),n.getAnimations({subtree:true})[0]===a);return r});
t_('элемент база none',()=>{const n=$('e1');n.className='r';return [N(n),cs(n)]});
t_('элемент становится none',()=>{const n=$('e2');n.className='r';const a=n.getAnimations()[0];n.className='r n';const r=[N(n),a.playState,cs(n)];n.className='r';r.push(N(n),n.getAnimations()[0]===a);return r});
t_('элемент к none',()=>{const n=$('e3');n.className='r';const c=$('e3c');c.style.animation='o 5s paused';const a=n.getAnimations()[0];const r=[N(n),cs(n)];a.finish();r.push(N(n),cs(n),a.playState,N(c));return r});
const T=$('t');T.style.position='relative';
const K=(v)=>{T.style.animation='none';getComputedStyle(T).opacity;T.style.animation=v;return T.getAnimations()[0].effect.getKeyframes()};
for(const v of ['half 5s','half 5s steps(2, start)','cust 5s','cust2 5s','lin 5s','lin 5s linear','part 5s','part 5s linear','parts 5s','comp 5s'])t_('кадры '+v,()=>K(v));
t_('кадры после смены функции',()=>{K('part 5s');T.style.animationTimingFunction='linear';return T.getAnimations()[0].effect.getKeyframes()});
const A=(v)=>{T.style.cssText='position:relative';getComputedStyle(T).opacity;T.style.animation=v;return T.getAnimations()[0]};
const S=a=>[a.timeline===document.timeline?'doc':String(a.timeline),a.playState,a.currentTime,a.startTime,a.pending,N(T)];
t_('timeline none сразу',()=>{const a=A('m 10s linear');return S(a)});
t_('none у ожидающей',()=>{const a=A('m 10s linear');T.style.animationTimeline='none';return [S(a),getComputedStyle(T).marginLeft]});
t_('none и назад',()=>{const a=A('m 10s linear');a.currentTime=5000;T.style.animationTimeline='none';const r=[S(a),getComputedStyle(T).marginLeft];T.style.animationTimeline='auto';r.push(S(a),getComputedStyle(T).marginLeft);return r});
t_('none у паузы',()=>{const a=A('m 10s linear paused');a.currentTime=5000;T.style.animationTimeline='none';const r=[S(a),getComputedStyle(T).marginLeft];T.style.animationTimeline='auto';r.push(S(a),getComputedStyle(T).marginLeft);return r});
t_('скрипт сильнее',()=>{const a=A('m 10s linear paused');a.timeline=null;T.style.animationTimeline='none';const r=[S(a)];T.style.animationTimeline='auto';r.push(S(a));T.style.animationDuration='20s';r.push(S(a));return r});
t_('скрипт вернул тот же',()=>{const a=A('m 10s linear paused');a.timeline=document.timeline;T.style.animationTimeline='none';return S(a)});
t_('новая с none',()=>{T.style.cssText='position:relative';getComputedStyle(T).opacity;T.style.animation='m 10s linear';T.style.animationTimeline='none';const a=T.getAnimations()[0];return a?S(a):[document.getAnimations().length,getComputedStyle(T).marginLeft]});
const pr=async()=>{
 const a=A('m 100s linear paused');const p0=a.ready;await p0;L.push('ready: '+JSON.stringify([a.ready===p0,a.pending]));
 T.style.animationPlayState='running';const p1=a.ready;L.push('ready running: '+JSON.stringify([p1===p0,a.pending,a.playState]));await p1;
 T.style.animationPlayState='paused';const p2=a.ready;L.push('ready paused: '+JSON.stringify([p2===p1,a.pending,a.playState]));
 a.pause();L.push('ready дважды: '+JSON.stringify([a.ready===p2]));
 T.style.animationTimeline='none';const p3=a.ready;L.push('ready timeline none: '+JSON.stringify([p3===p2,a.pending]));
};
pr().catch(e=>L.push('!'+e)).then(()=>{const p=document.createElement('pre');p.id='out';p.textContent=L.join('\n');document.body.append(p);document.title='done'});
</script>
"#;

const PROBE_WANT: &str = r#"before без content: [0,["inline","1","none","0px"]]
before к none: [1,["block","1","\"x\"","100px"],1,["none","1","\"x\"","200px"],"finished"]
before к content none: [1,["inline","1","\"a\"","0px"],0,["inline","1","\"x\"","0px"],"idle"]
content только из кадров: [0,["inline","1","none","0px"]]
before база none: [0,["none","1","\"x\"","0px"]]
before теряет content: [0,"idle",["inline","1","none","0px"],1,false]
before база становится none: [0,"idle",["none","1","\"x\"","0px"],1,false]
элемент база none: [0,["none","1","normal","0px"]]
элемент становится none: [0,"idle",["none","1","normal","0px"],1,false]
элемент к none: [2,["block","1","normal","100px"],1,["none","1","normal","200px"],"finished",0]
кадры half 5s: [{"offset":0,"easing":"ease","composite":"replace","opacity":"1","computedOffset":0},{"offset":0.5,"easing":"ease","composite":"auto","opacity":"0.5","computedOffset":0.5},{"offset":1,"easing":"ease","composite":"replace","opacity":"1","computedOffset":1}]
кадры half 5s steps(2, start): [{"offset":0,"easing":"steps(2, start)","composite":"replace","opacity":"1","computedOffset":0},{"offset":0.5,"easing":"steps(2, start)","composite":"auto","opacity":"0.5","computedOffset":0.5},{"offset":1,"easing":"steps(2, start)","composite":"replace","opacity":"1","computedOffset":1}]
кадры cust 5s: [{"offset":0,"easing":"ease","composite":"auto","opacity":"0.1","computedOffset":0},{"offset":1,"easing":"ease","composite":"auto","opacity":"1","computedOffset":1}]
кадры cust2 5s: [{"offset":0,"easing":"ease","composite":"auto","opacity":"0.1","computedOffset":0},{"offset":1,"easing":"ease","composite":"auto","opacity":"1","computedOffset":1}]
кадры lin 5s: [{"offset":0,"easing":"linear","composite":"auto","computedOffset":0},{"offset":0,"easing":"ease","composite":"replace","left":"auto","computedOffset":0},{"offset":0.5,"easing":"ease","composite":"auto","left":"10px","computedOffset":0.5},{"offset":1,"easing":"linear","composite":"auto","computedOffset":1},{"offset":1,"easing":"ease","composite":"replace","left":"auto","computedOffset":1}]
кадры lin 5s linear: [{"offset":0,"easing":"linear","composite":"auto","left":"auto","computedOffset":0},{"offset":0.5,"easing":"linear","composite":"auto","left":"10px","computedOffset":0.5},{"offset":1,"easing":"linear","composite":"auto","left":"auto","computedOffset":1}]
кадры part 5s: [{"offset":0,"easing":"ease","composite":"auto","top":"2px","left":"1px","computedOffset":0},{"offset":1,"easing":"ease","composite":"auto","top":"auto","left":"3px","computedOffset":1}]
кадры part 5s linear: [{"offset":0,"easing":"linear","composite":"auto","top":"2px","left":"1px","computedOffset":0},{"offset":1,"easing":"linear","composite":"auto","top":"auto","left":"3px","computedOffset":1}]
кадры parts 5s: [{"offset":0,"easing":"ease-in","composite":"auto","top":"2px","left":"1px","computedOffset":0},{"offset":1,"easing":"ease-in","composite":"auto","left":"3px","computedOffset":1},{"offset":1,"easing":"ease","composite":"replace","top":"auto","computedOffset":1}]
кадры comp 5s: [{"offset":0,"easing":"ease","composite":"add","left":"1px","computedOffset":0},{"offset":0,"easing":"ease","composite":"replace","top":"auto","computedOffset":0},{"offset":1,"easing":"ease","composite":"auto","left":"auto","top":"3px","computedOffset":1}]
кадры после смены функции: [{"offset":0,"easing":"linear","composite":"auto","top":"2px","left":"1px","computedOffset":0},{"offset":1,"easing":"linear","composite":"auto","top":"auto","left":"3px","computedOffset":1}]
timeline none сразу: ["doc","running",0,null,true,1]
none у ожидающей: [["doc","running",0,null,true,1],"10px"]
none и назад: [["doc","running",5000,null,true,1],"15px",["null","running",5000,null,true,1],"15px"]
none у паузы: [["doc","paused",5000,null,false,1],"15px",["null","paused",5000,null,false,1],"15px"]
скрипт сильнее: [["null","paused",0,null,true,1],["null","paused",0,null,true,1],["null","paused",0,null,true,1]]
скрипт вернул тот же: ["doc","paused",0,null,true,1]
новая с none: ["null","running",0,null,true,1]
ready: [true,false]
ready running: [false,true,"running"]
ready paused: [false,true,"paused"]
ready дважды: [true]
ready timeline none: [true,true]"#;
