//! Web Animations (`dom/src/animation/`, ADR 134): `Element.animate`, `Animation`,
//! `KeyframeEffect`, `DocumentTimeline` на виртуальных часах. Сценарии и ответы сняты с Chrome
//! for Testing 157 (`--headless`, страница `about:blank`); кадры — 60 Гц, как в замере.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

fn load(body: &str) -> Page {
    load_with(body, LoadOptions::DEFAULT)
}

fn load_with(body: &str, opts: LoadOptions) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..opts
    };
    let html = format!("<!DOCTYPE html><body>{body}");
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const TARGET: &str = r#"<div id=t style="float:left;opacity:0.25"></div>"#;

const PRELUDE: &str = "var t = document.getElementById('t');
    var E = f => { try { const v = f(); return v === undefined ? 'undefined' : v } catch (e) { return e.name + ': ' + e.message } };
    var cs = p => getComputedStyle(t).getPropertyValue(p);";

/// Каждый сценарий — в своей странице; расхождения — все сразу.
fn check(cases: &[(&str, &str, &str)]) {
    let mut wrong = Vec::new();
    for (name, body, want) in cases {
        let mut page = load(TARGET);
        let got = ev(&mut page, &format!("(async () => {{ {PRELUDE}\n{body} }})().then(JSON.stringify)"));
        if got != *want {
            wrong.push(format!("{name}:\n  есть  {got}\n  нужно {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}


/// Объекты, значения и ошибки — как у Chrome 157.
#[test]
fn model_matches_chrome() {
    check(&[
        (
            "iface",
            r##"const a=t.animate([{opacity:0},{opacity:1}],1000);
             return [a instanceof EventTarget,String(a),String(a.effect),String(a.timeline),a.timeline===document.timeline,a.playState,a.pending,a.startTime,a.currentTime,a.playbackRate,a.id,a.replaceState,a.onfinish,typeof a.addEventListener,a.effect.target===t,a.effect.composite]"##,
            r##"[true,"[object Animation]","[object KeyframeEffect]","[object DocumentTimeline]",true,"running",true,null,0,1,"","active",null,"function",true,"replace"]"##,
        ),
        (
            "listener",
            r##"const a=t.animate(null,1000);
             let n=0;
             const f=e=>{n++;};a.addEventListener('finish',f);a.dispatchEvent(new Event('finish'));a.removeEventListener('finish',f);a.dispatchEvent(new Event('finish'));
             return n"##,
            r##"1"##,
        ),
        (
            "errors",
            r##"const k=[{opacity:0},{opacity:1}];
             return [E(()=>t.animate()),E(()=>t.animate(1)),E(()=>t.animate([1])),E(()=>t.animate(k,{duration:-1})),E(()=>t.animate(k,-1)),E(()=>t.animate(k,NaN)),E(()=>t.animate(k,{duration:'x'})),E(()=>t.animate(k,{iterations:-1})),E(()=>t.animate(k,{iterationStart:-1})),E(()=>t.animate(k,{delay:NaN})),E(()=>t.animate(k,{easing:''})),E(()=>t.animate(k,{easing:'zz'})),E(()=>t.animate(k,{easing:'ease, ease'})),E(()=>t.animate(k,{easing:'inherit'})),E(()=>t.animate(k,{fill:'z'})),E(()=>t.animate(k,{direction:'z'})),E(()=>t.animate(k,{composite:'z'})),E(()=>t.animate([{offset:0.6},{offset:0.2}])),E(()=>t.animate([{offset:2}])),E(()=>t.animate([{offset:'a'}])),E(()=>t.animate([{easing:'q'}])),E(()=>t.animate({opacity:[0,1],offset:[0.5,0.2]})),E(()=>t.animate({opacity:[0,1],offset:[0,2]})),E(()=>t.animate({opacity:1,easing:['ease','q']})),E(()=>t.animate([{composite:'z'}]))]"##,
            r##"["TypeError: Failed to execute 'animate' on 'Element': 1 argument required, but only 0 present.","TypeError: Failed to execute 'animate' on 'Element': parameter 1 is not of type 'object'.","TypeError: Failed to execute 'animate' on 'Element': Keyframes must be objects, or null or undefined","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': iterationCount must be non-negative","TypeError: Failed to execute 'animate' on 'Element': iterationStart must be non-negative","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Easing may not be the empty string","TypeError: Failed to execute 'animate' on 'Element': 'zz' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': Easing may not be set to a list of values","TypeError: Failed to execute 'animate' on 'Element': 'inherit' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'fill' property from 'EffectTiming': The provided value 'z' is not a valid enum value of type FillMode.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'direction' property from 'EffectTiming': The provided value 'z' is not a valid enum value of type PlaybackDirection.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'composite' property from 'KeyframeEffectOptions': The provided value 'z' is not a valid enum value of type CompositeOperation.","TypeError: Failed to execute 'animate' on 'Element': Offsets must be monotonically non-decreasing.","TypeError: Failed to execute 'animate' on 'Element': Offsets must be null or in the range [0,1].","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': 'q' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': Offsets must be monotonically non-decreasing.","TypeError: Failed to execute 'animate' on 'Element': Offsets must be null or in the range [0,1].","TypeError: Failed to execute 'animate' on 'Element': 'q' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'composite' property from 'BaseKeyframe': The provided value 'z' is not a valid enum value of type CompositeOperationOrAuto."]"##,
        ),
        (
            "errors2",
            r##"const a=t.animate(null,{duration:1000,iterations:Infinity});
             const b=t.animate(null,1000);b.cancel();
             const c=t.animate(null,1000);c.playbackRate=0;
             return [E(()=>a.finish()),E(()=>c.finish()),E(()=>{a.currentTime=null}),E(()=>{b.currentTime=null}),E(()=>{a.currentTime='x'}),E(()=>{a.playbackRate=NaN}),E(()=>{a.startTime='x'}),E(()=>{const d=t.animate(null,{duration:1000,iterations:Infinity});d.cancel();d.playbackRate=-1;d.play()})]"##,
            r##"["InvalidStateError: Failed to execute 'finish' on 'Animation': Cannot finish Animation with an infinite target effect end.","InvalidStateError: Failed to execute 'finish' on 'Animation': Cannot finish Animation with a playbackRate of 0.","TypeError: Failed to set the 'currentTime' property on 'Animation': currentTime may not be changed from resolved to unresolved","undefined","TypeError: Failed to set the 'currentTime' property on 'Animation': The provided double value is non-finite.","TypeError: Failed to set the 'playbackRate' property on 'Animation': The provided double value is non-finite.","TypeError: Failed to set the 'startTime' property on 'Animation': The provided double value is non-finite.","InvalidStateError: Failed to execute 'play' on 'Animation': Cannot play reversed Animation with infinite target effect end."]"##,
        ),
        (
            "states",
            r##"const a=t.animate([{opacity:0},{opacity:1}],1000);
             const r=[];
             const s=n=>r.push([n,a.playState,a.pending,a.currentTime===null?null:+a.currentTime.toFixed(6),a.startTime===null]);s('new');a.pause();s('pause');a.currentTime=300;s('seek');a.play();s('play');a.pause();a.currentTime=1500;s('beyond');a.cancel();s('cancel');a.pause();s('pause-idle');a.cancel();a.currentTime=5;s('seek-idle');a.finish();s('finish');a.playbackRate=2;s('rate');a.currentTime=100;s('seek-run');a.startTime=null;s('start-null');
             return r"##,
            r##"[["new","running",true,0,true],["pause","paused",true,0,true],["seek","paused",false,300,true],["play","running",true,300,true],["beyond","paused",false,1500,true],["cancel","idle",false,null,true],["pause-idle","paused",true,0,true],["seek-idle","paused",false,5,true],["finish","finished",false,1000,false],["rate","finished",false,1000,false],["seek-run","running",false,100,false],["start-null","paused",false,100,true]]"##,
        ),
        (
            "list",
            r##"document.getAnimations().forEach(x=>x.cancel());
             const a=t.animate(null,1000),b=t.animate({opacity:1},{duration:1000}),c=t.animate(null,{duration:0}),d=t.animate(null,{duration:0,fill:'forwards'}),e=t.animate(null,{duration:1000,delay:500});
             const ix=l=>l.map(x=>[a,b,c,d,e].indexOf(x));
             const r=[ix(t.getAnimations()),ix(document.getAnimations()),ix(document.body.getAnimations()),ix(document.body.getAnimations({subtree:true}))];a.cancel();b.finish();r.push(ix(t.getAnimations()));a.play();r.push(ix(t.getAnimations()));t.remove();r.push(ix(document.getAnimations()),ix(t.getAnimations()));
             return r"##,
            r##"[[0,1,3,4],[0,1,3,4],[],[0,1,3,4],[3,4],[0,3,4],[],[]]"##,
        ),
        (
            "names",
            r##"const r={};
             for(const p of ['float','cssFloat','css-float','Opacity','font-size','fontSize','cssOffset','offset','webkitTransform','WebkitTransform','display','direction','writingMode','animationName','transitionDuration','willChange','contain','zoom','visibility']){let n=0;
             const o={};Object.defineProperty(o,p,{enumerable:true,get(){n++;
             return 'initial'}});E(()=>t.animate([o],1000).cancel());r[p]=n}return r"##,
            r##"{"float":0,"cssFloat":1,"css-float":0,"Opacity":0,"font-size":0,"fontSize":1,"cssOffset":1,"offset":1,"webkitTransform":0,"WebkitTransform":0,"display":1,"direction":0,"writingMode":0,"animationName":0,"transitionDuration":0,"willChange":0,"contain":0,"zoom":1,"visibility":1}"##,
        ),
        (
            "detached",
            r##"const n=document.createElement('div');
             const a=n.animate([{opacity:0},{opacity:1}],1000);
             return [String(a),a.playState,n.getAnimations().length,document.getAnimations().includes(a)]"##,
            r##"["[object Animation]","running",0,false]"##,
        ),
        (
            "timing",
            r##"const a=t.animate(null,{delay:10,endDelay:20,fill:'both',iterations:2.5,iterationStart:0.5,duration:100,direction:'alternate',easing:'ease-in',id:'q',composite:'add'});
             const g=a.effect.getTiming();
             const r=[a.id,g,a.effect.composite];a.pause();r.push([0,10,60,110,259,260,280].map(x=>{a.currentTime=x;
             const c=a.effect.getComputedTiming();
             return [x,c.progress,c.currentIteration,c.localTime,c.endTime,c.activeDuration]}));
             return r"##,
            r##"["q",{"delay":10,"direction":"alternate","duration":100,"easing":"ease-in","endDelay":20,"fill":"both","iterationStart":0.5,"iterations":2.5},"add",[[0,0.31535673426536154,0,0,280,250],[10,0.31535673426536154,0,10,280,250],[60,1,1,60,280,250],[110,0.31535673426536154,1,110,280,250],[259,0.9830902920063463,2,259,280,250],[260,1,2,260,280,250],[280,1,2,280,280,250]]]"##,
        ),
        (
            "timing0",
            r##"return [t.animate(null).effect.getTiming(),Object.keys(t.animate(null).effect.getComputedTiming()),t.animate(null).effect.getComputedTiming()]"##,
            r##"[{"delay":0,"direction":"normal","duration":"auto","easing":"linear","endDelay":0,"fill":"auto","iterationStart":0,"iterations":1},["delay","direction","duration","easing","endDelay","fill","iterationStart","iterations","activeDuration","currentIteration","endTime","localTime","progress"],{"delay":0,"direction":"normal","duration":0,"easing":"linear","endDelay":0,"fill":"none","iterationStart":0,"iterations":1,"activeDuration":0,"currentIteration":null,"endTime":0,"localTime":0,"progress":null}]"##,
        ),
        (
            "ctor",
            r##"await new Promise(r=>setTimeout(r,200));
             const e=new AnimationPlaybackEvent('finish',{currentTime:5,timelineTime:7});
             const f=new AnimationPlaybackEvent('x');
             const k=new KeyframeEffect(t,[{opacity:0},{opacity:1}],{duration:1000,fill:'both'});
             const a=new Animation(k);
             const r=[e.currentTime,e.timelineTime,f.currentTime,f.timelineTime,a.playState,a.currentTime,a.timeline===document.timeline,k.getKeyframes(),k.pseudoElement,k.composite];a.play();r.push(a.playState,a.pending);a.cancel();
             const n=new Animation();r.push(n.effect,n.playState);
             const z=new Animation(k,null);r.push(z.timeline);z.play();r.push(z.playState,z.pending,z.currentTime);z.cancel();
             const dt=new DocumentTimeline({originTime:100});r.push(+(document.timeline.currentTime-dt.currentTime).toFixed(6));
             return r"##,
            r##"[5,7,null,null,"idle",null,true,[{"offset":null,"easing":"linear","composite":"auto","opacity":"0","computedOffset":0},{"offset":null,"easing":"linear","composite":"auto","opacity":"1","computedOffset":1}],null,"replace","running",true,null,"idle",null,"running",true,0,100]"##,
        ),
        (
            "kf",
            r##"const g=(k,o)=>t.animate(k,o||1000).effect.getKeyframes();
             const r=[g({opacity:[0,1],marginLeft:'5px'}),g([{margin:'1px',easing:'ease-in'},{offset:0.3,composite:'add','--q':'2'},{}]),g({opacity:[0,0.5,1],offset:[0,0.2],easing:['ease','linear'],composite:['add']}),g(null),g([{opacity:1,color:'bogus',width:'var(--z)'}])];t.getAnimations().forEach(a=>a.cancel());
             return r"##,
            r##"[[{"offset":null,"easing":"linear","composite":"auto","opacity":"0","computedOffset":0},{"offset":null,"easing":"linear","composite":"auto","opacity":"1","marginLeft":"5px","computedOffset":1}],[{"offset":null,"easing":"ease-in","composite":"auto","margin":"1px","computedOffset":0},{"offset":0.3,"easing":"linear","composite":"add","--q":"2","computedOffset":0.3},{"offset":null,"easing":"linear","composite":"auto","computedOffset":1}],[{"offset":0,"easing":"ease","composite":"add","opacity":"0","computedOffset":0},{"offset":0.2,"easing":"linear","composite":"add","opacity":"0.5","computedOffset":0.2},{"offset":null,"easing":"ease","composite":"add","opacity":"1","computedOffset":1}],[],[{"offset":null,"easing":"linear","composite":"auto","width":"var(--z)","opacity":"1","computedOffset":1}]]"##,
        ),
        (
            "thenable",
            r##"const a=t.animate(null,{duration:1000});a.effect=null;
             const L=[a.playState,a.currentTime];a.onfinish=()=>L.push('f');
             await a.finished;L.push(a.playState,a.currentTime);
             const k=new KeyframeEffect(t,{opacity:[0,1]},1000);
             const b=new Animation(k);b.currentTime=500;L.push(cs('opacity'),b.playState);
             const c=new Animation(k);L.push(b.effect,c.effect===k);k.target=null;L.push(cs('opacity'),k.target);k.setKeyframes({opacity:0.5});k.composite='add';L.push(k.getKeyframes().length,k.composite);k.updateTiming({duration:5,fill:'both'});L.push(k.getTiming().duration);
             const m=new KeyframeEffect(k);L.push(m.getTiming().fill,m.composite,m.target);
             return L"##,
            r##"["finished",0,"finished",0,"0.5","paused",null,true,"0.25",null,1,"add",5,"both","add",null]"##,
        ),
        (
            "errors3",
            r##"const k=new KeyframeEffect(null,null);
             return [E(()=>k.updateTiming({duration:-1})),E(()=>k.updateTiming({duration:'auto'})),E(()=>k.updateTiming({easing:'q'})),E(()=>new KeyframeEffect(t,null,-5)),E(()=>k.setKeyframes([1])),E(()=>new Animation(1)),E(()=>new Animation(k,1)),E(()=>{const a=new Animation(null,null);a.play();a.reverse()}),E(()=>{const a=new Animation(k,null);a.reverse()}),E(()=>{const a=new Animation(k);a.updatePlaybackRate(NaN)}),E(()=>new AnimationEffect()),E(()=>new AnimationTimeline()),E(()=>{k.pseudoElement='x'}),E(()=>{k.pseudoElement='::before'}),E(()=>k.pseudoElement),E(()=>{k.pseudoElement=':after'}),E(()=>k.pseudoElement),E(()=>t.animate([{opacity:0}],{pseudoElement:'q'})),E(()=>t.animate({opacity:[0,1]},{duration:1000,iterations:Infinity,id:5}).id),E(()=>{const a=t.animate(null,{duration:1000,iterations:Infinity});a.reverse()})]"##,
            r##"["TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': duration must be non-negative or auto","undefined","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': 'q' is not a valid value for easing","TypeError: Failed to construct 'KeyframeEffect': duration must be non-negative or auto","TypeError: Failed to execute 'setKeyframes' on 'KeyframeEffect': Keyframes must be objects, or null or undefined","TypeError: Failed to construct 'Animation': parameter 1 is not of type 'AnimationEffect'.","TypeError: Failed to construct 'Animation': parameter 2 is not of type 'AnimationTimeline'.","InvalidStateError: Failed to execute 'reverse' on 'Animation': Cannot reverse an animation with no active timeline","InvalidStateError: Failed to execute 'reverse' on 'Animation': Cannot reverse an animation with no active timeline","TypeError: Failed to execute 'updatePlaybackRate' on 'Animation': The provided double value is non-finite.","TypeError: Failed to construct 'AnimationEffect': Illegal constructor","TypeError: Failed to construct 'AnimationTimeline': Illegal constructor","SyntaxError: Failed to set the 'pseudoElement' property on 'KeyframeEffect': x is a syntactically invalid pseudo-element","undefined","::before","undefined","::after","SyntaxError: Failed to execute 'animate' on 'Element': q is a syntactically invalid pseudo-element","5","InvalidStateError: Failed to execute 'reverse' on 'Animation': Cannot play reversed Animation with infinite target effect end."]"##,
        ),
        (
            "kforder",
            r##"const r=[];
             for(const o of [{width:'1px',height:'2px',color:'red'},{opacity:'1',marginLeft:'1px',width:'2px',color:'red',transform:'none'},{top:'1px',left:'2px',right:'3px',bottom:'4px',width:'5px',height:'6px',opacity:'0',zIndex:'7',margin:'8px',paddingTop:'9px'}])for(const f of [1,0]){const a=t.animate(f?[o]:o,10);r.push(Object.keys(a.effect.getKeyframes()[0]).slice(3).join());a.cancel()}return r"##,
            r##"["width,color,height,computedOffset","width,color,height,computedOffset","width,transform,marginLeft,color,opacity,computedOffset","width,transform,marginLeft,color,opacity,computedOffset","right,margin,paddingTop,opacity,top,width,bottom,height,left,zIndex,computedOffset","right,margin,paddingTop,opacity,top,width,bottom,height,left,zIndex,computedOffset"]"##,
        ),
    ]);
}

/// Выборка эффекта в `getComputedStyle` и `commitStyles`.
#[test]
fn effect_matches_chrome() {
    check(&[
        (
            "flip",
            r##"const r={};
             for(const e of [-0.3,0,0.3,0.5,0.6,1,1.5]){const b=(e<0||e>1);
             const a=t.animate([{offset:0,float:'x',cssFloat:'left'},{offset:1,cssFloat:'right'}],{fill:'forwards',duration:100000,easing:e===0?'steps(1, end)':e===1?'steps(1, start)':'cubic-bezier(0, '+(8*e-1)/6+', 1, '+(8*e-1)/6+')'});a.pause();a.currentTime=50000;r[e]=[cs('float'),a.effect.getComputedTiming().progress,a.playState,a.pending];a.cancel();}r.base=cs('float');
             return r"##,
            r##"{"0":["left",0,"paused",false],"1":["right",1,"paused",false],"-0.3":["left",-0.29999999999999993,"paused",false],"0.3":["left",0.3,"paused",false],"0.5":["right",0.5,"paused",false],"0.6":["right",0.6,"paused",false],"1.5":["right",1.5,"paused",false],"base":"left"}"##,
        ),
        (
            "opacity",
            r##"const r={};
             for(const e of ['linear','cubic-bezier(0, 1.5, 1, 1.5)','ease','steps(3, jump-none)','linear(0, 0.2 30%, 1)']){const a=t.animate([{opacity:0},{opacity:1}],{duration:1000,fill:'both',easing:e});a.pause();r[e]=[100,400,900].map(x=>{a.currentTime=x;
             return [cs('opacity'),a.effect.getComputedTiming().progress]});a.cancel();}return r"##,
            r##"{"linear":[["0.1",0.1],["0.4",0.4],["0.9",0.9]],"cubic-bezier(0, 1.5, 1, 1.5)":[["0.716087",0.7160874313642089],["1",1.1859018944839088],["1",1.2286871143677485]],"ease":[["0.0947963",0.09479630571576989],["0.68254",0.6825405059782211],["0.994316",0.9943164774961483]],"steps(3, jump-none)":[["0",0],["0.5",0.5],["1",1]],"linear(0, 0.2 30%, 1)":[["0.0666667",0.06666666666666668],["0.314286",0.31428571428571433],["0.885714",0.8857142857142859]]}"##,
        ),
        (
            "single",
            r##"const a=t.animate({opacity:0.75},{duration:1000,fill:'both'});a.pause();a.currentTime=500;
             const x=cs('opacity');a.currentTime=1000;
             const y=cs('opacity');
             const z=[t.style.opacity,t.getAttribute('style')];a.cancel();
             return [x,y,z,cs('opacity')]"##,
            r##"["0.5","0.75",["0.25","float:left;opacity:0.25"],"0.25"]"##,
        ),
        (
            "forwards",
            r##"const a=t.animate([{opacity:0},{opacity:1}],{duration:1000,fill:'forwards'});a.finish();
             const r=[cs('opacity'),a.playState,a.currentTime,a.pending];a.effect;
             const b=t.animate([{opacity:0},{opacity:0.5}],1000);b.finish();r.push(cs('opacity'),b.playState);a.cancel();b.cancel();
             return r"##,
            r##"["1","finished",1000,false,"1","finished"]"##,
        ),
        (
            "composite",
            r##"const r=[];
             for(const c of ['replace','add','accumulate']){const a=t.animate([{opacity:0.1},{opacity:0.3}],{duration:1000,composite:c});a.pause();a.currentTime=500;r.push(cs('opacity'));a.cancel();}return r"##,
            r##"["0.2","0.45","0.45"]"##,
        ),
        (
            "custom",
            r##"const a=t.animate([{'--x':'1px'},{'--x':'2px'}],1000);a.pause();a.currentTime=499;
             const x=cs('--x');a.currentTime=500;
             const y=cs('--x');a.cancel();
             return [x,y,cs('--x')]"##,
            r##"["1px","2px",""]"##,
        ),
        (
            "font",
            r##"const a=t.animate([{font:'italic 10px serif'},{font:'italic 20px serif'}],1000);a.pause();a.currentTime=500;
             const r=[cs('font-size'),cs('font-style'),cs('font-family')];a.cancel();
             return r"##,
            r##"["15px","italic","serif"]"##,
        ),
        (
            "pseudo",
            r##"const s=document.createElement('style');s.textContent='#t::before{content:"x";opacity:.5}';document.head.append(s);
             const a=t.animate([{opacity:0},{opacity:0.2}],{duration:1000,pseudoElement:'::before'});a.pause();a.currentTime=500;
             const r=[getComputedStyle(t,'::before').opacity,cs('opacity'),t.getAnimations().length,t.getAnimations({subtree:true}).length,a.effect.pseudoElement];a.cancel();s.remove();
             return r"##,
            r##"["0.1","0.25",0,1,"::before"]"##,
        ),
        (
            "important",
            r##"const s=document.createElement('style');s.textContent='#t{opacity:0.9 !important}';document.head.append(s);
             const a=t.animate([{opacity:0},{opacity:0.2}],{duration:1000});a.pause();a.currentTime=500;
             const r=[cs('opacity')];a.cancel();s.remove();
             return r"##,
            r##"["0.9"]"##,
        ),
        (
            "commit",
            r##"const a=t.animate([{opacity:0,marginLeft:'0px'},{opacity:0.5,marginLeft:'10px'}],{duration:1000,fill:'forwards'});a.pause();a.currentTime=500;a.commitStyles();a.cancel();
             const r=[t.getAttribute('style')];
             const d=document.createElement('i');
             const b=d.animate({opacity:[0,1]},1000);r.push(E(()=>b.commitStyles()),E(()=>new Animation().commitStyles()));t.setAttribute('style','float:left;opacity:0.25');
             return r"##,
            r##"["float: left; opacity: 0.25; margin-left: 5px;","InvalidStateError: Failed to execute 'commitStyles' on 'Animation': Target element is not rendered.","NoModificationAllowedError: Failed to execute 'commitStyles' on 'Animation': Animation not associated with a styled element"]"##,
        ),
        (
            "commitrecords",
            r##"const R=[];
             const o=new MutationObserver(l=>l.forEach(m=>R.push([m.type,m.attributeName,m.oldValue])));o.observe(t,{attributes:true,attributeOldValue:true});
             const before=t.getAttribute('style');
             const a=t.animate({width:['10px','20px'],opacity:[0,0.5],marginLeft:['0px','10px'],color:['red','blue'],transform:['translateX(10px)','translateX(10px)']},{duration:1000,fill:'both'});a.pause();a.currentTime=500;a.commitStyles();
             const S=[t.getAttribute('style')];
             await 0;S.push(R.splice(0));a.commitStyles();
             await 0;S.push(R.splice(0));a.cancel();t.setAttribute('style',before);
             await 0;o.disconnect();
             return S"##,
            r##"["float: left; opacity: 0.25; width: 15px; transform: translateX(10px); margin-left: 5px; color: rgb(128, 0, 128);",[["attributes","style","float:left;opacity:0.25"]],[]]"##,
        ),
        (
            "commitorder",
            r##"const before=t.getAttribute('style');
             const S=[];
             for(const k of [{height:'5px',width:'6px'},{zIndex:'3',color:'red',display:'block'},{paddingTop:'1px',marginTop:'2px',top:'3px',left:'4px'},{margin:'1px 2px 3px 4px'}]){t.setAttribute('style','');
             const a=t.animate(k,{duration:1000,fill:'both'});a.pause();a.currentTime=1000;a.commitStyles();S.push(t.getAttribute('style'));a.cancel()}t.setAttribute('style',before);
             return S"##,
            r##"["width: 6px; height: 5px;","color: rgb(255, 0, 0); display: block; z-index: 3;","left: 4px; margin-top: 2px; padding-top: 1px; top: 3px;","margin: 1px 2px 3px 4px;"]"##,
        ),
        (
            "commitreactions",
            r##"const L=[];customElements.define('x-c',class extends HTMLElement{static observedAttributes=['style'];attributeChangedCallback(n,o,v){L.push([n,o,v])}});
             const x=document.createElement('x-c');x.setAttribute('style','display: block;');document.body.append(x);L.length=0;
             const a=x.animate({opacity:[0,0.5],width:['10px','20px']},{duration:1000,fill:'both'});a.pause();a.currentTime=1000;a.commitStyles();L.push('after');a.commitStyles();a.cancel();x.remove();
             return L"##,
            r##"[["style","display: block;","display: block; width: 20px; opacity: 0.5;"],"after",["style","display: block; width: 20px; opacity: 0.5;","display: block; width: 20px; opacity: 0.5;"]]"##,
        ),
    ]);
}

/// Кадры из объектов страницы: ловушки прокси, итераторы, порядок чтения и ошибки.
#[test]
fn input_matches_chrome() {
    check(&[
        (
            "proxykeys",
            r##"const L=[];
             const boom=n=>new Proxy({opacity:'0.5'},{[n]:()=>{L.push(n);throw new RangeError(n)}});
             const r=[];
             for(const n of ['ownKeys','getOwnPropertyDescriptor','get']){r.push(E(()=>{t.animate([boom(n)],10).cancel()}));r.push(E(()=>{t.animate(boom(n),10).cancel()}))}r.push(L);
             return r"##,
            r##"["RangeError: ownKeys","RangeError: ownKeys","RangeError: getOwnPropertyDescriptor","RangeError: getOwnPropertyDescriptor","RangeError: get","RangeError: get",["ownKeys","ownKeys","getOwnPropertyDescriptor","getOwnPropertyDescriptor","get","get"]]"##,
        ),
        (
            "proxylog",
            r##"const L=[];
             const p=()=>new Proxy({opacity:'0.5',color:'red',bogus:1,offset:0},{get:(o,k)=>{L.push('get '+String(k));
             return o[k]},ownKeys:o=>{L.push('keys');
             return Reflect.ownKeys(o)},getOwnPropertyDescriptor:(o,k)=>{L.push('desc '+String(k));
             return Reflect.getOwnPropertyDescriptor(o,k)}});t.animate([p()],10).cancel();L.push('|');t.animate(p(),10).cancel();
             return L"##,
            r##"["get composite","get easing","get offset","keys","desc opacity","desc color","desc bogus","desc offset","get color","get opacity","|","get Symbol(Symbol.iterator)","get composite","get easing","get offset","keys","desc opacity","desc color","desc bogus","desc offset","get color","get opacity"]"##,
        ),
        (
            "enumerable",
            r##"const k={color:'red'};Object.defineProperty(k,'opacity',{value:'0.5'});k[Symbol('width')]='1px';
             const a=t.animate([k],10);
             const r=a.effect.getKeyframes();a.cancel();
             return r"##,
            r##"[{"offset":null,"easing":"linear","composite":"auto","color":"red","computedOffset":1}]"##,
        ),
        (
            "iterclose",
            r##"const L=[];
             const it=f=>({[Symbol.iterator]:()=>{let i=0;
             return{next:()=>{L.push('next '+i);
             return f(i++)},return:()=>{L.push('return');
             return{}}}}});
             const r=[E(()=>t.animate(it(i=>{if(i===1)throw new RangeError('mid');
             return{value:{opacity:0},done:false}}),10)),E(()=>t.animate(it(i=>({value:i===1?5:{opacity:0},done:i>3})),10)),E(()=>t.animate(it(i=>({value:i===1?{get opacity(){throw new RangeError('frame')}}:{opacity:0},done:i>3})),10)),E(()=>t.animate({opacity:it(i=>({value:i===1?Symbol():'0',done:i>3}))},10))];r.push(L);
             return r"##,
            r##"["RangeError: mid","TypeError: Failed to execute 'animate' on 'Element': Keyframes must be objects, or null or undefined","RangeError: frame","TypeError: Failed to execute 'animate' on 'Element': Cannot convert a Symbol value to a string",["next 0","next 1","next 0","next 1","next 0","next 1","next 0","next 1"]]"##,
        ),
        (
            "iterorder",
            r##"const L=[];
             let i=0;
             const iter={get next(){L.push('read next');
             return()=>({get done(){L.push('done');
             return i++>0},get value(){L.push('value');
             return{opacity:0}}})}};
             const a=t.animate({get[Symbol.iterator](){L.push('read iterator');
             return()=>iter}},10);L.push(a.effect.getKeyframes().length);a.cancel();
             return L"##,
            r##"["read iterator","read next","value","done","value","done",1]"##,
        ),
        (
            "iterbad",
            r##"const S=Symbol.iterator;
             return[E(()=>t.animate({[S]:5},10)),E(()=>t.animate({[S]:()=>5},10)),E(()=>t.animate({[S]:()=>({})},10)),E(()=>t.animate({[S]:()=>({next:()=>5})},10)),E(()=>{const a=t.animate({[S]:null,opacity:[0,1]},10);
             const n=a.effect.getKeyframes().length;a.cancel();
             return n})]"##,
            r##"["TypeError: Failed to execute 'animate' on 'Element': @@iterator must be a callable.","TypeError: Failed to execute 'animate' on 'Element': Iterator object must be an object.","TypeError: Failed to execute 'animate' on 'Element': Expected next() function on iterator.","TypeError: Failed to execute 'animate' on 'Element': Expected iterator.next() to return an Object.",2]"##,
        ),
        (
            "arrayindex",
            r##"const v=['0','1'];v[Symbol.iterator]=()=>{throw new RangeError('iterator used')};
             const r=[E(()=>{const a=t.animate({opacity:v},10);
             const n=a.effect.getKeyframes().length;a.cancel();
             return n})];
             const f=[{opacity:0},{opacity:1}];f[Symbol.iterator]=()=>{throw new RangeError('iterator used')};r.push(E(()=>t.animate(f,10)));
             return r"##,
            r##"[2,"RangeError: iterator used"]"##,
        ),
        (
            "iterremove",
            r##"const d=document.createElement('div');document.body.append(d);
             const a=d.animate({[Symbol.iterator]:function*(){d.remove();yield{opacity:0};yield{opacity:1}}},10);
             const r=[a.playState,a.effect.target===d,a.effect.getKeyframes().length,d.getAnimations().length];a.cancel();
             return r"##,
            r##"["running",true,2,0]"##,
        ),
        (
            "symbols",
            r##"const s=Symbol('x');const k=(o,f)=>E(()=>{t.animate(f?[o]:o,10).cancel()});const r=[];
             for(const n of ['opacity','easing','composite','offset'])for(const f of [1,0])r.push(k({[n]:s},f));r.push(k({opacity:[s]},0),k({easing:[s],opacity:1},0));return r"##,
            r##"["TypeError: Failed to execute 'animate' on 'Element': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'easing' property from 'BaseKeyframe': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'easing' property from 'BasePropertyIndexedKeyframe': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'composite' property from 'BaseKeyframe': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'composite' property from 'BasePropertyIndexedKeyframe': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'offset' property from 'BaseKeyframe': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'offset' property from 'BasePropertyIndexedKeyframe': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Cannot convert a Symbol value to a string","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'easing' property from 'BasePropertyIndexedKeyframe': Cannot convert a Symbol value to a string"]"##,
        ),
    ]);
}

/// Анимация идёт и завершается сама: промисы, события, порядок среди задач и кадров.
#[test]
fn playback_matches_chrome() {
    check(&[
        (
            "promises",
            r##"const a=t.animate(null,1000);
             const L=[];
             const rp=a.ready,fp=a.finished;L.push(rp===a.ready,fp===a.finished);rp.then(()=>L.push('ready'));fp.then(v=>L.push('fin',v===a));a.finish();L.push('sync');
             await null;
             await null;L.push(rp===a.ready);
             const b=t.animate(null,1000);
             const br=b.ready,bf=b.finished;br.catch(e=>L.push('r',e.name,e.message,e.code));bf.catch(e=>L.push('f',e.name,e.message));b.cancel();L.push(br===b.ready,bf===b.finished);
             await null;
             await null;
             const c=t.animate(null,1000);c.pause();
             const cr=c.ready;cr.then(()=>L.push('cready'));c.currentTime=10;L.push('c-sync');
             await null;
             await null;L.push(await Promise.race([b.ready.then(v=>v===b),new Promise(r=>setTimeout(r,50,'late'))]));
             return L"##,
            r##"[true,true,"sync","ready","fin",true,true,false,false,"r","AbortError","The user aborted a request.",20,"f","AbortError","The user aborted a request.","c-sync","cready","late"]"##,
        ),
        (
            "cancelorder",
            r##"const L=[];
             const a=t.animate([{opacity:0},{opacity:1}],1000);
             await a.ready;a.finished.catch(e=>L.push('rej '+e.name));a.oncancel=e=>L.push(['oncancel',e.currentTime,typeof e.timelineTime,e.constructor.name]);requestAnimationFrame(()=>L.push('raf'));a.cancel();L.push('sync '+a.playState);Promise.resolve().then(()=>L.push('micro'));setTimeout(()=>L.push('t0'),0);
             await new Promise(r=>setTimeout(r,60));
             return L"##,
            r##"["sync idle","rej AbortError","micro","t0",["oncancel",null,"number","AnimationPlaybackEvent"],"raf"]"##,
        ),
        (
            "finishorder",
            r##"const L=[];
             const a=t.animate([{opacity:0},{opacity:1}],1000);a.finished.then(()=>L.push('finished'));a.ready.then(()=>L.push('ready'));a.onfinish=e=>L.push(['onfinish',e.currentTime]);requestAnimationFrame(()=>L.push('raf'));a.finish();L.push('sync');Promise.resolve().then(()=>L.push('micro'));
             await new Promise(r=>setTimeout(r,60));
             return L"##,
            r##"["sync","ready","finished","micro",["onfinish",1000],"raf"]"##,
        ),
        (
            "two",
            r##"const L=[];
             const a=t.animate(null,{duration:30,id:'a'}),b=t.animate(null,{duration:20,id:'b'}),c=t.animate(null,{duration:30,id:'c'});
             for(const x of [c,a,b]){x.finished.then(()=>L.push('p'+x.id));x.onfinish=e=>L.push('e'+x.id)}await new Promise(r=>setTimeout(r,150));
             return L"##,
            r##"["pa","pb","pc","ea","eb","ec"]"##,
        ),
        (
            "late",
            r##"const a=t.animate(null,10);
             await a.finished;
             await new Promise(r=>setTimeout(r,50));
             let n=0;a.onfinish=()=>n++;
             await new Promise(r=>setTimeout(r,50));
             const r=[n];a.play();
             await a.finished;
             await new Promise(r=>setTimeout(r,50));r.push(n);
             return r"##,
            r##"[0,1]"##,
        ),
        (
            "zero",
            r##"const L=[];
             const a=t.animate(null);L.push(a.playState,a.pending,a.currentTime);a.onfinish=e=>L.push(['f',e.currentTime]);a.ready.then(()=>L.push('ready'));a.finished.then(()=>L.push('finished'));requestAnimationFrame(()=>L.push('raf'));
             await new Promise(r=>setTimeout(r,60));
             return L"##,
            r##"["finished",true,0,"ready","finished",["f",0],"raf"]"##,
        ),
        (
            "detached",
            r##"const L=[];
             const d=document.createElement('i');
             const a=d.animate([{opacity:0},{opacity:1}],30);a.onfinish=()=>L.push('f');
             await new Promise(r=>setTimeout(r,120));L.push(a.playState,a.currentTime);
             return L"##,
            r##"["f","finished",30]"##,
        ),
        (
            "removed",
            r##"const L=[];
             const d=document.createElement('i');document.body.append(d);
             const a=d.animate([{opacity:0},{opacity:1}],60);
             await a.ready;d.remove();a.onfinish=()=>L.push('f');L.push(a.playState,document.getAnimations().length);
             await new Promise(r=>setTimeout(r,150));L.push(a.playState);
             return L"##,
            r##"["running",0,"f","finished"]"##,
        ),
        (
            "reverse",
            r##"const L=[];
             const a=t.animate([{opacity:0},{opacity:1}],60);a.reverse();L.push(a.playbackRate,a.currentTime,a.pending,a.playState);
             await a.ready;L.push(a.playbackRate);a.onfinish=e=>L.push(['f',e.currentTime]);
             await a.finished;L.push(a.currentTime,a.playState);
             await new Promise(r=>setTimeout(r,30));
             return L"##,
            r##"[1,60,true,"running",-1,0,"finished",["f",0]]"##,
        ),
        (
            "upd",
            r##"const L=[];
             const a=t.animate([{opacity:0},{opacity:1}],1000);
             await a.ready;a.updatePlaybackRate(2);L.push(a.playbackRate,a.pending,a.playState);
             await a.ready;L.push(a.playbackRate);a.pause();L.push(a.pending,a.playState,a.startTime===null);
             await a.ready;L.push(a.pending,a.startTime,a.currentTime>=0);a.cancel();
             return L"##,
            r##"[1,true,"running",2,true,"paused",false,false,null,true]"##,
        ),
        (
            "replace",
            r##"const a=t.animate([{opacity:0},{opacity:1}],{duration:10,fill:'forwards'});
             await a.finished;
             const b=t.animate([{opacity:0},{opacity:0.5}],{duration:10,fill:'forwards'});
             const L=[];a.onremove=e=>L.push('remove '+e.constructor.name);
             await b.finished;
             await new Promise(r=>setTimeout(r,60));L.push(a.replaceState,b.replaceState,t.getAnimations().length,cs('opacity'));a.cancel();b.cancel();
             return L"##,
            r##"["remove AnimationPlaybackEvent","removed","active",1,"0.5"]"##,
        ),
        (
            "bodynull",
            r##"const L=[];
             const a=t.animate([{opacity:0},{opacity:1}],{duration:20,iterations:0});a.onfinish=()=>L.push('f');
             await a.finished;
             await new Promise(r=>setTimeout(r,40));L.push(a.currentTime,a.playState);
             const b=t.animate(null,{duration:50,delay:30,endDelay:-40});
             await b.finished;L.push(b.currentTime);
             return L"##,
            r##"["f",0,"finished",40]"##,
        ),
        (
            "readyreset",
            r##"const r=[];const w=p=>Promise.race([p.then(()=>'ok',e=>e.name),new Promise(f=>setTimeout(f,50,'wait'))]);
             const a=t.animate(null,1000);a.cancel();r.push(await w(a.ready));const b=t.animate(null,1000);b.ready;b.finished;b.cancel();r.push(await w(b.ready));b.play();r.push(await w(b.ready));b.finish();r.push(await w(b.finished));b.play();r.push(await w(b.finished));b.finish();r.push(await w(b.finished));b.cancel();return r"##,
            r##"["ok","wait","ok","ok","wait","ok"]"##,
        ),
    ]);
}

/// Концы промежутка, смещения текстом, отсоединённый эффект, присваивания — как у Chrome 157.
#[test]
fn edges_match_chrome() {
    check(&[
        (
            "commitend",
            r##"const k=[{opacity:0},{opacity:1}],s0=t.getAttribute('style'),S=[];
             const run=f=>{const a=t.animate(k,1000);f(a);a.commitStyles();S.push(t.getAttribute('style'));a.cancel();t.setAttribute('style',s0)};
             run(a=>a.finish());
             run(a=>{a.pause();a.currentTime=1000});
             run(a=>{a.pause();a.currentTime=1000;cs('opacity')});
             run(a=>{a.playbackRate=-1;a.finish()});
             run(a=>{a.pause();a.currentTime=0;a.playbackRate=-1});
             run(a=>{a.pause();a.currentTime=1001});
             run(a=>{a.pause();a.currentTime=-1});
             const b=t.animate(k,1000);b.finish();b.commitStyles();const c=b.effect.getComputedTiming();S.push([cs('opacity'),c.progress,c.localTime]);b.cancel();t.setAttribute('style',s0);
             const d=t.animate(k,1000);d.finish();const e=t.animate({opacity:[0.5,0.5]},{duration:1000,fill:'both'});d.commitStyles();S.push(t.getAttribute('style'));e.commitStyles();S.push(t.getAttribute('style'));
             return S"##,
            r##"["float: left; opacity: 1;","float: left; opacity: 1;","float: left; opacity: 1;","float: left; opacity: 0;","float: left; opacity: 0;","float:left;opacity:0.25","float:left;opacity:0.25",["1",null,1000],"float: left; opacity: 1;","float: left; opacity: 0.5;"]"##,
        ),
        (
            "offsettext",
            r##"const r=[];
             for(const o of ['0.1','33.3%',' 0.7 ','1e-1','.30000000000000004','12.345678901%','calc(0.5)','calc(1/3)','calc(10% + 20%)','min(0.2, 0.4)','calc(infinity)','110%','-0.1','inherit','calc(1px)','calc(0.5) 1','50% 50%','0.1px'])
               r.push(E(()=>{const a=t.animate([{opacity:0,offset:0},{opacity:1,offset:o},{opacity:0,offset:1}],10);const v=a.effect.getKeyframes().map(k=>k.offset);a.cancel();return v}),E(()=>{const a=t.animate({opacity:[0,1,0],offset:[0,o]},10);const v=a.effect.getKeyframes().map(k=>k.offset);a.cancel();return v}));
             return r"##,
            r##"[[0,0.1,1],[0,0.1,null],[0,0.33299999999999996,1],[0,0.33299999999999996,null],[0,0.7,1],[0,0.7,null],[0,0.1,1],[0,0.1,null],[0,0.30000000000000004,1],[0,0.30000000000000004,null],[0,0.12345678901,1],[0,0.12345678901,null],[0,0.5,1],[0,0.5,null],[0,0.3333333333333333,1],[0,0.3333333333333333,null],[0,0.3,1],[0,0.3,null],[0,0.2,1],[0,0.2,null],"TypeError: Failed to execute 'animate' on 'Element': Offsets must be monotonically non-decreasing.","TypeError: Failed to execute 'animate' on 'Element': Offsets must be null or in the range [0,1].","TypeError: Failed to execute 'animate' on 'Element': Offsets must be monotonically non-decreasing.","TypeError: Failed to execute 'animate' on 'Element': Offsets must be null or in the range [0,1].","TypeError: Failed to execute 'animate' on 'Element': Offsets must be monotonically non-decreasing.","TypeError: Failed to execute 'animate' on 'Element': Offsets must be monotonically non-decreasing.","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to execute 'animate' on 'Element': timeline offset must be of the form [timeline-range-name] <percentage>"]"##,
        ),
        (
            "offsetsample",
            r##"const a=t.animate([{opacity:0,offset:'0.1'},{opacity:1,offset:'33.3%'},{opacity:0}],1000);a.pause();const r=[];for(const x of [0,50,100,200,333,500]){a.currentTime=x;r.push(cs('opacity'),a.effect.getComputedTiming().progress)}return r"##,
            r##"["0.25",0,"0.125",0.05,"0",0.1,"0.429185",0.2,"1",0.333,"0.749625",0.5]"##,
        ),
        (
            "detachedtiming",
            r##"const r=[];const g=e=>{const c=e.getComputedTiming();r.push([c.localTime,c.progress,c.currentIteration])};
             for(const [x,o] of [[300,{duration:1000}],[100,{duration:1000,delay:500}],[2000,{duration:1000,fill:'both'}]]){
               const a=t.animate([{opacity:0},{opacity:1}],o),e=a.effect;a.pause();a.currentTime=x;g(e);a.effect=null;g(e);e.updateTiming({duration:500});g(e);
               const b=new Animation(e);g(e);b.currentTime=x;g(e);a.cancel();b.cancel();g(e)}
             const n=new KeyframeEffect(t,{opacity:[0,1]},1000);g(n);n.updateTiming({duration:10});g(n);
             return r"##,
            r##"[[300,0.3,0],[300,0.3,0],[300,0.3,0],[null,null,null],[300,0.6,0],[null,null,null],[100,null,null],[100,null,null],[100,null,null],[null,null,null],[100,null,null],[null,null,null],[2000,1,0],[2000,1,0],[2000,1,0],[null,null,null],[2000,1,0],[null,null,null],[null,null,null],[null,null,null]]"##,
        ),
        (
            "setters",
            r##"const L=[],k={opacity:[0,1]};
             const s=a=>L.push([a.playState,a.pending,a.startTime===null,a.currentTime===null?null:Math.round(a.currentTime),a.playbackRate,cs('opacity')]);
             let a=t.animate(k,1000);a.pause();a.currentTime=400;s(a);
             a.timeline=null;s(a);a.currentTime=600;s(a);a.startTime=10;s(a);a.startTime=null;s(a);a.currentTime=700;a.timeline=document.timeline;s(a);a.cancel();
             a=t.animate(k,1000);await a.ready;a.timeline=null;s(a);a.timeline=document.timeline;s(a);a.cancel();s(a);
             a=t.animate(k,1000);a.timeline=null;s(a);a.startTime=0;s(a);a.startTime=null;s(a);a.play();s(a);a.cancel();
             a=t.animate(k,1000);const D=document.timeline.currentTime;a.startTime=D-300;s(a);a.startTime=D-2000;s(a);a.startTime=null;s(a);a.startTime=D-500;a.playbackRate=2;s(a);a.playbackRate=-1;s(a);a.playbackRate=0;s(a);a.startTime=D;s(a);a.startTime=null;s(a);a.cancel();
             a=t.animate(k,1000);a.pause();a.currentTime=1500;s(a);a.playbackRate=-1;s(a);a.updatePlaybackRate(0.5);s(a);a.cancel();
             a=t.animate(k,1000);a.startTime=D-1500;s(a);a.updatePlaybackRate(0.5);s(a);a.updatePlaybackRate(0);s(a);a.updatePlaybackRate(-2);s(a);a.cancel();
             a=t.animate(k,1000);a.updatePlaybackRate(3);s(a);a.startTime=D-100;s(a);a.updatePlaybackRate(-1);s(a);a.currentTime=200;s(a);a.cancel();
             return L"##,
            r##"[["paused",false,true,400,1,"0.4"],["paused",false,true,400,1,"0.4"],["paused",false,true,600,1,"0.6"],["running",false,false,null,1,"0.25"],["idle",false,true,null,1,"0.25"],["paused",false,true,700,1,"0.7"],["running",false,false,null,1,"0.25"],["running",false,false,0,1,"0"],["idle",false,true,null,1,"0.25"],["running",true,true,0,1,"0"],["running",false,false,null,1,"0.25"],["idle",false,true,null,1,"0.25"],["running",true,true,0,1,"0"],["running",false,false,300,1,"0.3"],["finished",false,false,2000,1,"0.25"],["paused",false,true,2000,1,"0.25"],["running",false,false,500,2,"0.5"],["running",false,false,500,-1,"0.5"],["running",false,false,500,0,"0.5"],["running",false,false,500,0,"0.5"],["paused",false,true,500,0,"0.5"],["paused",false,true,1500,1,"0.25"],["paused",false,true,1500,-1,"0.25"],["paused",false,true,1500,0.5,"0.25"],["finished",false,false,1500,1,"0.25"],["finished",false,false,1500,0.5,"0.25"],["running",false,false,1500,0,"0.25"],["running",true,true,1500,0,"0.25"],["running",true,true,0,1,"0"],["running",false,false,300,3,"0.3"],["running",true,false,300,3,"0.3"],["running",true,false,200,3,"0.2"]]"##,
        ),
        (
            "seteffect",
            r##"const L=[],k={opacity:[0,1]};
             const s=a=>L.push([a.playState,a.pending,a.currentTime===null?null:Math.round(a.currentTime),a.effect===null,cs('opacity')]);
             const a=t.animate(k,{duration:1000,fill:'both'}),b=t.animate({opacity:[0.5,0.7]},{duration:100,fill:'both'});
             a.pause();a.currentTime=400;b.pause();b.currentTime=50;s(a);s(b);
             const ea=a.effect,eb=b.effect;b.effect=ea;s(a);s(b);b.effect=ea;s(b);a.effect=eb;s(a);s(b);b.effect=null;s(b);a.effect=null;s(a);
             a.effect=new KeyframeEffect(t,k,{duration:200,fill:'both'});s(a);
             const c=new Animation(null);s(c);c.currentTime=5;s(c);c.effect=new KeyframeEffect(t,{opacity:[1,0]},10);s(c);
             const d=t.animate(k,1000);d.finish();const f1=d.finished;d.effect=new KeyframeEffect(t,k,5000);s(d);L.push(f1===d.finished);d.effect=null;s(d);
             return L"##,
            r##"[["paused",false,400,false,"0.6"],["paused",false,50,false,"0.6"],["paused",false,400,true,"0.05"],["paused",false,50,false,"0.05"],["paused",false,50,false,"0.05"],["paused",false,400,false,"0.05"],["paused",false,50,false,"0.05"],["paused",false,50,true,"0.7"],["paused",false,400,true,"0.25"],["paused",false,400,false,"1"],["idle",false,null,true,"1"],["paused",false,5,true,"1"],["paused",false,5,false,"0.5"],["running",false,1000,false,"0.2"],false,["finished",false,1000,true,"0.5"]]"##,
        ),
        (
            "persisted",
            r##"const L=[],k={opacity:[0,1]},o={duration:10,fill:'both'};
             const a=t.animate(k,o),b=t.animate({opacity:[0,0.5]},o);a.onremove=e=>L.push(['remove',e.currentTime]);
             await Promise.all([a.finished,b.finished]);await new Promise(r=>setTimeout(r,60));
             const s=()=>L.push([a.replaceState,b.replaceState,a.playState,cs('opacity'),t.getAnimations().length]);
             s();b.cancel();s();a.persist();s();a.persist();s();
             const c=t.animate({opacity:[0,0.2]},o);await c.finished;await new Promise(r=>setTimeout(r,60));s();a.commitStyles();L.push(t.getAttribute('style'));
             const d=t.animate({opacity:[0,0.6]},o),e=t.animate({opacity:[0,0.9]},o);await e.finished;await new Promise(r=>setTimeout(r,60));L.push(d.replaceState);d.commitStyles();L.push(t.getAttribute('style'));
             return L"##,
            r##"[["remove",10],["removed","active","finished","0.5",1],["removed","active","finished","0.25",0],["persisted","active","finished","1",1],["persisted","active","finished","1",1],["persisted","active","finished","0.2",2],"float: left; opacity: 1;","removed","float: left; opacity: 0.6;"]"##,
        ),
        (
            "crossdocument",
            r##"const f=document.createElement('iframe');document.body.append(f);const d=f.contentDocument,x=d.createElement('div');d.body.append(x);
             const v=()=>f.contentWindow.getComputedStyle(x).opacity,r=[v()];
             const a=new Animation(new KeyframeEffect(x,{opacity:[0,1]},{duration:1000,fill:'both'}));a.pause();r.push(v());a.currentTime=500;r.push(v());a.currentTime=700;r.push(v());
             r.push(a.effect.getComputedTiming().progress,document.getAnimations().length,d.getAnimations().length);a.cancel();r.push(v());
             return r"##,
            r##"["1","0","0.5","0.7",0.7,0,1,"1"]"##,
        ),
        (
            "timingerrors",
            r##"const a=t.animate(null,100),e=a.effect,r=[];
             for(const o of [{duration:-1},{duration:NaN},{duration:'x'},{duration:''},{duration:Infinity},{iterations:-1},{iterations:NaN},{iterationStart:-1},{iterationStart:NaN},{iterationStart:Infinity},{delay:NaN},{delay:Infinity},{delay:'x'},{endDelay:-Infinity},{fill:'x'},{direction:'x'},{easing:''},{easing:'x'},{easing:'linear, ease'},{easing:'inherit'},{iterationStart:-1,iterations:-1,duration:-1,easing:'x'},{iterations:-1,duration:-1},{duration:-1,easing:'x'}])
               r.push(E(()=>e.updateTiming(o)),E(()=>{new KeyframeEffect(t,null,o)}),E(()=>{t.animate(null,o).cancel()}));
             r.push(JSON.stringify(e.getTiming()));
             return r"##,
            r##"["TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': duration must be non-negative or auto","TypeError: Failed to construct 'KeyframeEffect': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': duration must be non-negative or auto","TypeError: Failed to construct 'KeyframeEffect': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': duration must be non-negative or auto","TypeError: Failed to construct 'KeyframeEffect': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': duration must be non-negative or auto","TypeError: Failed to construct 'KeyframeEffect': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","undefined","undefined","undefined","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': iterationCount must be non-negative","TypeError: Failed to construct 'KeyframeEffect': iterationCount must be non-negative","TypeError: Failed to execute 'animate' on 'Element': iterationCount must be non-negative","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': iterationCount must be non-negative","TypeError: Failed to construct 'KeyframeEffect': iterationCount must be non-negative","TypeError: Failed to execute 'animate' on 'Element': iterationCount must be non-negative","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': iterationStart must be non-negative","TypeError: Failed to construct 'KeyframeEffect': iterationStart must be non-negative","TypeError: Failed to execute 'animate' on 'Element': iterationStart must be non-negative","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'iterationStart' property from 'OptionalEffectTiming': The provided double value is non-finite.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'iterationStart' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'iterationStart' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'iterationStart' property from 'OptionalEffectTiming': The provided double value is non-finite.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'iterationStart' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'iterationStart' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'delay' property from 'OptionalEffectTiming': The provided double value is non-finite.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'delay' property from 'OptionalEffectTiming': The provided double value is non-finite.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'delay' property from 'OptionalEffectTiming': The provided double value is non-finite.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'delay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'endDelay' property from 'OptionalEffectTiming': The provided double value is non-finite.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'endDelay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'endDelay' property from 'EffectTiming': The provided double value is non-finite.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'fill' property from 'OptionalEffectTiming': The provided value 'x' is not a valid enum value of type FillMode.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'fill' property from 'EffectTiming': The provided value 'x' is not a valid enum value of type FillMode.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'fill' property from 'EffectTiming': The provided value 'x' is not a valid enum value of type FillMode.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Failed to read the 'direction' property from 'OptionalEffectTiming': The provided value 'x' is not a valid enum value of type PlaybackDirection.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'direction' property from 'EffectTiming': The provided value 'x' is not a valid enum value of type PlaybackDirection.","TypeError: Failed to execute 'animate' on 'Element': Failed to read the 'direction' property from 'EffectTiming': The provided value 'x' is not a valid enum value of type PlaybackDirection.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Easing may not be the empty string","TypeError: Failed to construct 'KeyframeEffect': Easing may not be the empty string","TypeError: Failed to execute 'animate' on 'Element': Easing may not be the empty string","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': 'x' is not a valid value for easing","TypeError: Failed to construct 'KeyframeEffect': 'x' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': 'x' is not a valid value for easing","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Easing may not be set to a list of values","TypeError: Failed to construct 'KeyframeEffect': Easing may not be set to a list of values","TypeError: Failed to execute 'animate' on 'Element': Easing may not be set to a list of values","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': 'inherit' is not a valid value for easing","TypeError: Failed to construct 'KeyframeEffect': 'inherit' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': 'inherit' is not a valid value for easing","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': iterationStart must be non-negative","TypeError: Failed to construct 'KeyframeEffect': iterationStart must be non-negative","TypeError: Failed to execute 'animate' on 'Element': iterationStart must be non-negative","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': iterationCount must be non-negative","TypeError: Failed to construct 'KeyframeEffect': iterationCount must be non-negative","TypeError: Failed to execute 'animate' on 'Element': iterationCount must be non-negative","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': duration must be non-negative or auto","TypeError: Failed to construct 'KeyframeEffect': duration must be non-negative or auto","TypeError: Failed to execute 'animate' on 'Element': duration must be non-negative or auto","{\"delay\":0,\"direction\":\"normal\",\"duration\":null,\"easing\":\"linear\",\"endDelay\":0,\"fill\":\"auto\",\"iterationStart\":0,\"iterations\":1}"]"##,
        ),
    ]);
}

/// Ход без вмешательства: `ready` до кадра со стартом, `finished` раньше событий, событие — до
/// колбэков кадра; времена события — конец эффекта и время таймлайна.
#[test]
fn natural_finish_order() {
    let mut page = load(TARGET);
    let out = ev(
        &mut page,
        "(async () => {
            const L = [];
            const a = t.animate([{marginLeft: '0px'}, {marginLeft: '10px'}], 40);
            L.push([a.pending, a.startTime, a.currentTime]);
            a.ready.then(() => L.push('ready ' + a.pending));
            a.finished.then(() => L.push('finished ' + a.playState + ' ' + a.currentTime));
            const done = new Promise(r => a.onfinish = e => {
                L.push([e.constructor.name, e.type, e.currentTime, e.timelineTime - a.startTime >= 40,
                    e.timelineTime === document.timeline.currentTime, e.bubbles, e.cancelable, e.isTrusted, e.target === a]);
                Promise.resolve().then(() => L.push('micro'));
                r();
            });
            a.addEventListener('finish', () => L.push('listener'));
            (function f() {
                requestAnimationFrame(() => { if (a.playState === 'finished') L.push('raf'); else f(); });
            })();
            await done;
            await new Promise(r => setTimeout(r, 40));
            return JSON.stringify(L);
        })()",
    );
    assert_eq!(
        out,
        r#"[[true,null,0],"ready false","finished finished 40",["AnimationPlaybackEvent","finish",40,true,true,false,false,true,true],"micro","listener","raf"]"#
    );
}

/// Анимация, заведённая в колбэке кадра, стартует в нём же: в следующем кадре её время — период.
#[test]
fn started_in_frame_runs_from_it() {
    let mut page = load(TARGET);
    let out = ev(
        &mut page,
        "new Promise(r => requestAnimationFrame(() => {
            const a = t.animate([{marginLeft: '0px'}, {marginLeft: '10px'}], 1000);
            requestAnimationFrame(() => r([a.pending, a.currentTime > 10 && a.currentTime < 20,
                Math.abs(a.startTime + a.currentTime - document.timeline.currentTime) < 1e-6].join()));
        }))",
    );
    assert_eq!(out, "false,true,true");
}

/// Внутри задачи время таймлайна не идёт, между задачами — идёт и без кадров скрипта.
#[test]
fn clock_stands_within_a_task() {
    let mut page = load(TARGET);
    let out = ev(
        &mut page,
        "(async () => {
            const a = t.animate([{opacity: 0}, {opacity: 1}], 1000);
            await a.ready;
            await new Promise(r => setTimeout(r, 105));
            const s = () => [document.timeline.currentTime, a.currentTime, getComputedStyle(t).opacity].join();
            const x = s();
            const same = x === s() && x === await Promise.resolve().then(s);
            await new Promise(r => setTimeout(r, 100));
            return [same, x !== s(), a.currentTime >= 180 && a.currentTime <= 220,
                Math.abs(parseFloat(getComputedStyle(t).opacity) - a.currentTime / 1000) < 1e-5].join();
        })()",
    );
    assert_eq!(out, "true,true,true,true");
}

/// Часы кадров — общие у страницы: задача, чьё окно снято до её конца, их не останавливает.
#[test]
fn clock_survives_removed_frame() {
    let mut page = load(&format!("{TARGET}<iframe id=f></iframe>"));
    let out = ev(
        &mut page,
        "(async () => {
            const a = t.animate([{opacity: 0}, {opacity: 1}], {duration: 1000, iterations: Infinity});
            await a.ready;
            await new Promise(r => setTimeout(r, 50));
            f.contentDocument.timeline.currentTime;
            f.remove();
            const x = a.currentTime, y = document.timeline.currentTime;
            await new Promise(r => setTimeout(r, 200));
            return [a.currentTime - x > 150, document.timeline.currentTime - y > 150, a.playState].join();
        })()",
    );
    assert_eq!(out, "true,true,running");
}

/// Вход, прерванный сторожем после чтения таймлайна, часы не останавливает.
#[test]
fn clock_survives_interrupted_script() {
    let opts = LoadOptions { script_timeout: Some(Duration::from_millis(500)), ..LoadOptions::DEFAULT };
    let mut page = load_with(TARGET, opts);
    ev(&mut page, "var a = t.animate([{opacity: 0}, {opacity: 1}], {duration: 1000, iterations: Infinity}); 0");
    assert!(page.evaluate("document.timeline.currentTime; for (;;);").is_err());
    let out = ev(
        &mut page,
        "(async () => {
            const x = document.timeline.currentTime;
            await new Promise(r => setTimeout(r, 200));
            return document.timeline.currentTime - x > 150;
        })()",
    );
    assert_eq!(out, "true");
}

const LIMITS: RunLimits = RunLimits { max_tasks: 2000, max_time: Duration::from_secs(20) };

/// Страница с конечной анимацией доходит до простоя, и анимация к нему завершена.
#[test]
fn finite_animation_reaches_idle() {
    let mut page = load(TARGET);
    ev(
        &mut page,
        "globalThis.n = 0; globalThis.a = t.animate([{marginLeft: '0px'}, {marginLeft: '10px'}], 500);
         a.onfinish = () => n++;
         globalThis.b = t.animate([{opacity: 0}, {opacity: 1}], {duration: 700, iterations: 3});
         b.onfinish = () => n++; 0",
    );
    assert_eq!(page.run_until_idle(LIMITS), RunOutcome::Idle);
    assert_eq!(ev(&mut page, "[n, a.playState, b.playState].join()"), "2,finished,finished");
}

/// Бесконечная анимация цикл не держит, а её значение и время идут.
#[test]
fn infinite_animation_does_not_hold_idle() {
    let mut page = load(TARGET);
    ev(
        &mut page,
        "globalThis.a = t.animate([{marginLeft: '0px'}, {marginLeft: '10px'}], {duration: 1000, iterations: Infinity}); 0",
    );
    assert_eq!(page.run_until_idle(RunLimits { max_tasks: 50, ..LIMITS }), RunOutcome::Idle);
    let out = ev(
        &mut page,
        "(async () => {
            const m = () => parseFloat(getComputedStyle(t).marginLeft), x = m(), c = a.currentTime;
            await new Promise(r => setTimeout(r, 300));
            return [a.playState, a.pending, m() !== x, a.currentTime - c > 250].join();
        })()",
    );
    assert_eq!(out, "running,false,true,true");
}

/// Без анимаций кадров нет: страница, прочитавшая часы таймлайна и `getAnimations`, сразу проста.
#[test]
fn no_frames_without_animations() {
    let mut page = load(TARGET);
    assert_eq!(page.run_until_idle(LIMITS), RunOutcome::Idle);
    ev(&mut page, "document.timeline.currentTime; t.getAnimations().length + document.getAnimations().length");
    let limits = RunLimits { max_tasks: 2, ..LIMITS };
    assert_eq!(page.run_until_idle(limits), RunOutcome::Idle);
}

/// Файлы WPT на `interpolation-testcommon.js`, вариант «Web Animations»: доля вне [0, 1] у
/// функции времени эффекта, пауза и перемотка до первого кадра.
#[test]
fn interpolation_outside_unit_range() {
    let mut page = load(TARGET);
    let out = ev(
        &mut page,
        "[-0.5, 0, 0.25, 1, 1.5].map(at => {
            const easing = at === 0 ? 'steps(1, end)' : at === 1 ? 'steps(1, start)'
                : 'cubic-bezier(0, ' + (8 * at - 1) / 6 + ', 1, ' + (8 * at - 1) / 6 + ')';
            const a = t.animate([{offset: 0, composite: 'replace', width: '100px'}, {offset: 1, composite: 'replace', width: '200px'}],
                {fill: 'forwards', duration: 100000, easing});
            a.pause();
            a.currentTime = 50000;
            const w = Math.round(parseFloat(getComputedStyle(t).width));
            a.cancel();
            return w;
        }).join()",
    );
    assert_eq!(out, "50,100,125,200,250");
}

/// Анимированная ширина — в раскладке и у наблюдателя размеров.
#[test]
fn layout_follows_animation() {
    let mut page = load("<div id=t style='width:10px;height:5px'></div>");
    let out = ev(
        &mut page,
        "(async () => {
            const seen = [];
            new ResizeObserver(e => seen.push(e[0].contentRect.width)).observe(t);
            await new Promise(r => setTimeout(r, 50));
            const a = t.animate([{width: '100px'}, {width: '200px'}], {duration: 60, fill: 'forwards'});
            await a.finished;
            await new Promise(r => setTimeout(r, 40));
            return [seen[0], seen.at(-1), seen.length > 3, t.offsetWidth].join();
        })()",
    );
    assert_eq!(out, "10,200,true,200");
}

/// `CSSNumericValue` в задержках, длительности, времени анимации, событии и смещениях кадров. Смещения с именем
/// диапазона (`rangeName: 'cover'`) не реализованы и сюда не входят.
#[test]
fn numeric_values_match_chrome() {
    check(&[
        (
            "delay",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             return [U(50, 'percent'), U(10, 'ms'), U(1, 'number'), CSS.percent(10).add(CSS.percent(5))].flatMap(v => ['delay', 'endDelay'].map(p => E(() => { const e = new KeyframeEffect(t, K, {duration: 100, [p]: v}); return [e.getTiming()[p], e.getComputedTiming().endTime] })))"##,
            r##"[[0,100],[0,100],"TypeError: Failed to construct 'KeyframeEffect': Delay must be a finite double or percentage for animation delay.","TypeError: Failed to construct 'KeyframeEffect': Delay must be a finite double or percentage for animation delay.","TypeError: Failed to construct 'KeyframeEffect': Delay must be a finite double or percentage for animation delay.","TypeError: Failed to construct 'KeyframeEffect': Delay must be a finite double or percentage for animation delay.",[0,100],[0,100]]"##,
        ),
        (
            "partial",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const e = new KeyframeEffect(t, K, {duration: 100, delay: 20, endDelay: 30}); const r = E(() => e.updateTiming({delay: U(1, 'ms'), endDelay: 40, duration: 500, fill: 'both'})); const g = e.getTiming(); return [r, g.delay, g.endDelay, g.duration, g.fill]"##,
            r##"["TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Delay must be a finite double or percentage for animation delay.",0,40,500,"both"]"##,
        ),
        (
            "duration",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const e = new KeyframeEffect(t, K, 100); return [E(() => e.updateTiming({duration: U(5, 'ms'), easing: 'bad'})), E(() => e.updateTiming({duration: U(5, 'ms'), iterations: -1})), E(() => e.updateTiming({delay: U(5, 'ms'), easing: 'bad'})), E(() => t.animate(K, {duration: U(5, 's')})), E(() => t.animate(K, U(5, 'ms')).effect.getTiming().duration), e.getTiming().duration]"##,
            r##"["TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': Setting duration using CSSNumericValue is not supported.","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': iterationCount must be non-negative","TypeError: Failed to execute 'updateTiming' on 'AnimationEffect': 'bad' is not a valid value for easing","TypeError: Failed to execute 'animate' on 'Element': Setting duration using CSSNumericValue is not supported.","auto",100]"##,
        ),
        (
            "event",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const u = U(5, 'px'), e = new AnimationPlaybackEvent('x', {currentTime: u, timelineTime: 7}); const same = e.currentTime === u; u.value = 9; return [same, e.currentTime.value, e.timelineTime, new AnimationPlaybackEvent('x').currentTime, E(() => new AnimationPlaybackEvent('x', {currentTime: 'a'}))]"##,
            r##"[true,9,7,null,"TypeError: Failed to construct 'AnimationPlaybackEvent': Failed to read the 'currentTime' property from 'AnimationPlaybackEventInit': The provided double value is non-finite."]"##,
        ),
        (
            "offsets",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const f = o => E(() => new KeyframeEffect(t, [{opacity: 0}, {opacity: 0.5, offset: o}, {opacity: 1}], 100).getKeyframes().map(k => [k.offset, k.computedOffset])), g = o => E(() => new KeyframeEffect(t, {opacity: [0, 0.5, 1], offset: o}, 100).getKeyframes().map(k => k.offset));
               const p = CSS.percent(50); return [f({offset: p}), f({rangeName: 'none', offset: p}), f({offset: CSS.percent(10).add(CSS.percent(15))}), f({offset: new CSSMathMax(CSS.percent(10), CSS.percent(30))}), f({offset: CSS.percent(10).add(CSS.px(1))}), f({offset: CSS.px(5)}), f({offset: CSS.number(0.5)}), f({offset: CSS.percent(150)}), f({offset: 0.5}), f({offset: null}), f({rangeName: 'cover'}), f({rangeName: 'bad', offset: p}), f({}), g({offset: p}), g([0, {offset: p}, 1]), g({offset: CSS.px(5)}), g({offset: 1}), g({rangeName: 'bad'})]"##,
            r##"[[[null,0],[0.5,0.5],[null,1]],[[null,0],[0.5,0.5],[null,1]],[[null,0],[0.25,0.25],[null,1]],[[null,0],[0.3,0.3],[null,1]],"TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': Offsets must be null or in the range [0,1].","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'offset' property from 'BaseKeyframe': Failed to read the 'offset' property from 'TimelineRangeOffset': Failed to convert value to 'CSSNumericValue'.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'offset' property from 'BaseKeyframe': Failed to read the 'offset' property from 'TimelineRangeOffset': Failed to convert value to 'CSSNumericValue'.","TypeError: Failed to construct 'KeyframeEffect': timeline offset must be a range offset pair.  Missing the offset.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'offset' property from 'BaseKeyframe': Failed to read the 'rangeName' property from 'TimelineRangeOffset': The provided value 'bad' is not a valid enum value of type TimelineRange.","TypeError: Failed to construct 'KeyframeEffect': timeline offset must be a range offset pair.  Missing the offset.",[0.5,null,null],[0,0.5,1],"TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'offset' property from 'BasePropertyIndexedKeyframe': Failed to read the 'offset' property from 'TimelineRangeOffset': Failed to convert value to 'CSSNumericValue'.","TypeError: Failed to construct 'KeyframeEffect': Failed to read the 'offset' property from 'BasePropertyIndexedKeyframe': Failed to read the 'rangeName' property from 'TimelineRangeOffset': The provided value 'bad' is not a valid enum value of type TimelineRange."]"##,
        ),
        (
            "times",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const a = t.animate(K, 1000); a.pause(); const set = (p, v) => [E(() => { a[p] = v }), a[p]];
  return ['currentTime', 'startTime'].map(p => [U(200, 'number'), U(300, 'ms'), U(0.4, 's'), CSS.ms(100).add(CSS.s(0.5)), new CSSMathProduct(2, CSS.ms(50)), U(50, 'percent'), U(5, 'px'), CSS.number(1).add(CSS.number(2)), null].map(v => set(p, v)))"##,
            r##"[[["undefined",200],["undefined",300],["undefined",400],["undefined",600],["undefined",100],["TypeError: Failed to set the 'currentTime' property on 'Animation': Invalid currentTime. CSSNumericValue must be either a number or a time value for time based animations.",100],["TypeError: Failed to set the 'currentTime' property on 'Animation': Invalid currentTime. CSSNumericValue must be either a number or a time value for time based animations.",100],["undefined",3],["TypeError: Failed to set the 'currentTime' property on 'Animation': currentTime may not be changed from resolved to unresolved",3]],[["undefined",200],["undefined",300],["undefined",400],["undefined",600],["undefined",100],["TypeError: Failed to set the 'startTime' property on 'Animation': Invalid startTime. CSSNumericValue must be either a number or a time value for time based animations.",100],["TypeError: Failed to set the 'startTime' property on 'Animation': Invalid startTime. CSSNumericValue must be either a number or a time value for time based animations.",100],["undefined",3],["undefined",null]]]"##,
        ),
        (
            "many",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const f = o => E(() => new KeyframeEffect(t, {opacity: [0, 1], offset: o}, 100).getKeyframes().map(k => k.offset)), g = (a, b) => E(() => new KeyframeEffect(t, [{opacity: 0, offset: a}, {opacity: 1, offset: b}], 100).getKeyframes().map(k => k.offset)), x = {offset: CSS.px(5)}; return [f([x, {}]), f([{}, x]), f(['bad', x]), f([x, 'bad']), g(x, {}), g({}, x), f([x, 0.5])]"##,
            r##"["TypeError: Failed to construct 'KeyframeEffect': timeline offset must be a range offset pair.  Missing the offset.","TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': timeline offset must be of the form [timeline-range-name] <percentage>","TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset","TypeError: Failed to construct 'KeyframeEffect': timeline offset must be a range offset pair.  Missing the offset.","TypeError: Failed to construct 'KeyframeEffect': CSSNumericValue must be a percentage, resolvable at parse time, for a keyframe offset"]"##,
        ),
        (
            "order",
            r##"var U = (v, u) => new CSSUnitValue(v, u), K = {opacity: [0, 1]};
             const log = [], p = CSS.percent(20), o = {get rangeName() { log.push('rangeName'); return 'none' }, get offset() { log.push('offset'); return p }}; const r = E(() => new KeyframeEffect(t, [{opacity: 0, offset: o}, {opacity: 1, get offset() { p.value = 40; return null }}], 100).getKeyframes().map(k => k.computedOffset)); return [log, r]"##,
            r##"[["offset","rangeName"],[0.4,1]]"##,
        ),
    ]);
}
