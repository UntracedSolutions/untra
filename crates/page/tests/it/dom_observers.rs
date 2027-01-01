//! `IntersectionObserver` и `ResizeObserver` (Blink 157): разбор параметров конструктора,
//! первая запись, геометрия записей, порядок шага «update the rendering» (rAF → размеры →
//! пересечения задачей) и ошибка цикла наблюдателей размеров.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};

fn load(html: &str) -> Page {
    load_dpr(html, 1.0)
}

fn load_dpr(html: &str, dpr: f64) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    // Кадры идут только с частотой экрана (ADR 042).
    p.screen.refresh_rate = Some(60.0);
    p.screen.device_pixel_ratio = dpr;
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(p)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const BODY: &str = "<!DOCTYPE html><style>body{margin:0}</style><body>\
    <div id=a style='width:100px;height:50px;padding:3px 4px;border:2px solid'></div>\
    <div id=far style='position:absolute;top:5000px;width:10px;height:10px'></div>";

#[test]
fn intersection_observer_options() {
    let mut page = load(BODY);
    let out = ev(
        &mut page,
        "const cb = () => {};
        const io = new IntersectionObserver(cb, {rootMargin: '10px 5%', threshold: [1, 0.5, 0], delay: 120.7});
        const r = [io.rootMargin, io.scrollMargin, io.thresholds.join(), io.delay, io.trackVisibility, io.root];
        const err = (o) => { try { new IntersectionObserver(cb, o); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
        r.push(new IntersectionObserver(cb, {rootMargin: '1.5px 2px 3in', scrollMargin: '33.3%'}).rootMargin);
        r.push(new IntersectionObserver(cb, {scrollMargin: '33.3%'}).scrollMargin);
        r.push(err({rootMargin: '1px 1px 1px 1px 1px'}), err({rootMargin: '1em'}), err({scrollMargin: '0'}));
        r.push(err({threshold: 1.5}), err({trackVisibility: true, delay: 99}), err({trackVisibility: true, delay: 100, rootMargin: 'x'}));
        r.push(new IntersectionObserver(cb, {root: document}).root === document);
        r.join('|')",
    );
    assert_eq!(
        out,
        "10px 5% 10px 5%|0px 0px 0px 0px|0,0.5,1|120|false|\
         |1px 2px 288px 2px|33.3% 33.3% 33.3% 33.3%\
         |SyntaxError: Failed to construct 'IntersectionObserver': Extra text found at the end of rootMargin.\
         |SyntaxError: Failed to construct 'IntersectionObserver': rootMargin must be specified in absolute length units or percent.\
         |SyntaxError: Failed to construct 'IntersectionObserver': scrollMargin must be specified in absolute length units or percent.\
         |RangeError: Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1\
         |NotSupportedError: Failed to construct 'IntersectionObserver': To enable the 'trackVisibility' option, you must also use a 'delay' option with a value of at least 100. Visibility is more expensive to compute than the basic intersection; enabling this option may negatively affect your page's performance. Please make sure you *really* need visibility tracking before enabling the 'trackVisibility' option.\
         |SyntaxError: Failed to construct 'IntersectionObserver': rootMargin must be specified in absolute length units or percent.\
         |true"
    );
}

#[test]
fn intersection_first_entries() {
    let mut page = load(BODY);
    let out = ev(
        &mut page,
        "new Promise(done => {
            const io = new IntersectionObserver((entries, obs) => {
                const r = entries.map(e => [e.target.id, e.isIntersecting, e.intersectionRatio,
                    e.boundingClientRect.width, e.intersectionRect.height, e.rootBounds.width > 0,
                    e.time >= 0 && e.time === entries[0].time, obs === io, e.boundingClientRect === e.boundingClientRect].join());
                done(r.join('|'));
            });
            io.observe(a); io.observe(far); io.observe(a);
        })",
    );
    assert_eq!(out, "a,true,1,112,60,true,true,true,false|far,false,0,10,0,true,true,true,false");
}

#[test]
fn intersection_explicit_root_and_threshold() {
    let mut page = load(
        "<!DOCTYPE html><body style=margin:0>\
         <div id=s style='overflow:hidden;width:100px;height:100px'>\
         <div id=t style='margin-top:75px;width:100px;height:50px'></div></div>",
    );
    let out = ev(
        &mut page,
        "new Promise(done => {
            new IntersectionObserver(entries => {
                const e = entries[0];
                const b = e.rootBounds;
                done([e.isIntersecting, e.intersectionRatio, e.intersectionRect.y, e.intersectionRect.height,
                      b.x, b.y, b.width, b.height].join());
            }, {root: s, threshold: [0.4, 0.6]}).observe(t);
        })",
    );
    assert_eq!(out, "true,0.5,75,25,0,0,100,100");
}

#[test]
fn intersection_takerecords_and_disconnect() {
    let mut page = load(BODY);
    let out = ev(
        &mut page,
        "new Promise(done => {
            let calls2 = 0, calls3 = 0, taken;
            const io2 = new IntersectionObserver(() => calls2++);
            const io1 = new IntersectionObserver(() => {
                const r = io2.takeRecords();
                taken = [r.length, r[0].isIntersecting, r[0].target.id, io2.takeRecords().length].join(':');
            });
            const io3 = new IntersectionObserver(() => calls3++);
            io1.observe(a); io2.observe(a); io3.observe(a); io3.disconnect();
            setTimeout(() => done([taken, calls2, calls3].join()), 100);
        })",
    );
    assert_eq!(out, "1:true:a:0,0,0");
}

#[test]
fn resize_observer_entries() {
    // Плотность 2: пиксели устройства (`devicePixelContentBoxSize`) отличны от CSS.
    let mut page = load_dpr(BODY, 2.0);
    let out = ev(
        &mut page,
        "new Promise(done => {
            const out = [];
            const ro = new ResizeObserver((entries, obs) => {
                for (const e of entries) {
                    const c = e.contentRect, cb = e.contentBoxSize[0], bb = e.borderBoxSize[0];
                    out.push([e.target.id, c.x, c.y, c.width, c.height, cb.inlineSize, cb.blockSize,
                              bb.inlineSize, bb.blockSize, e.devicePixelContentBoxSize[0].inlineSize,
                              obs === ro, e.contentRect === e.contentRect].join());
                }
                if (out.length === 1) a.style.width = '120px';
                else done(out.join('|'));
            });
            ro.observe(a);
        })",
    );
    assert_eq!(out, "a,4,3,100,50,100,50,112,60,200,true,true|a,4,3,120,50,120,50,132,60,240,true,true");
}

#[test]
fn rendering_order_and_loop_error() {
    let mut page = load(BODY);
    let out = ev(
        &mut page,
        "new Promise(done => {
            const log = [];
            addEventListener('error', e => log.push('error:' + e.message + ':' + e.lineno + ':' + e.colno + ':' + (e.error === null)));
            new IntersectionObserver(() => log.push('io')).observe(a);
            let n = 0;
            new ResizeObserver(() => {
                log.push('ro');
                if (++n < 3) a.style.height = (50 + n) + 'px';
            }).observe(a);
            requestAnimationFrame(() => log.push('raf'));
            setTimeout(() => done(log.join()), 200);
        })",
    );
    assert_eq!(
        out,
        "raf,ro,error:ResizeObserver loop completed with undelivered notifications.:0:0:true,io,\
         ro,error:ResizeObserver loop completed with undelivered notifications.:0:0:true,ro"
    );
}

#[test]
fn resize_display_none_target() {
    let mut page = load(
        "<!DOCTYPE html><body><div id=n style=display:none></div>",
    );
    let out = ev(
        &mut page,
        "new Promise(done => {
            const out = [];
            new ResizeObserver(es => {
                for (const e of es) out.push(e.target.id + ':' + e.contentRect.width + ':' + e.borderBoxSize[0].inlineSize);
                done(out.join());
            }).observe(n);
        })",
    );
    assert_eq!(out, "n:0:0");
}

/// `loading=lazy`: изображение у окна грузится после кадра, далёкое (дальше поля 1250 px для
/// `4g` профиля) — только когда раскладка приблизит его к окну (Blink `LazyLoadMediaObserver`).
#[test]
fn lazy_image_waits_for_viewport() {
    const GIF: &str = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
    let mut page = load(&format!(
        "<!DOCTYPE html><style>body{{margin:0}}</style><body><script>var log = [];</script>\
         <img id=near loading=lazy onload=log.push(this.id) src='{GIF}'>\
         <img id=deep loading=lazy onload=log.push(this.id) style='position:absolute;top:9000px' src='{GIF}'>"
    ));
    let out = ev(
        &mut page,
        "new Promise(done => {
            const step = () => {
                if (!log.length) return setTimeout(step, 50);
                log.push('moved');
                deep.addEventListener('load', () => done(log.join()));
                deep.style.top = '100px';
            };
            step();
            setTimeout(() => done(log.join() + ',timeout'), 3000);
        })",
    );
    assert_eq!(out, "near,moved,deep");
}

#[test]
fn intersection_target_adopted_from_windowless_document() {
    let mut page = load(BODY);
    let out = ev(
        &mut page,
        "new Promise(done => {
            const d = document.implementation.createHTMLDocument('');
            const el = d.createElement('div');
            el.id = 'moved';
            el.style.height = '10px';
            d.body.append(el);
            const io = new IntersectionObserver(entries => {
                done(entries.map(e => [e.target.id, e.isIntersecting, e.target.ownerDocument === document].join()).join('|'));
            });
            io.observe(el);
            document.body.append(el);
        })",
    );
    assert_eq!(out, "moved,true,true");
}

/// `FrozenArray<T>` атрибутов наблюдателей, как Blink 157: `ResizeObserverEntry.*BoxSize` —
/// `Member<FrozenArray<…>>` записи, тот же замороженный массив при каждом чтении, у новой
/// записи — новый; `IntersectionObserver.thresholds` — из вектора, новый при каждом чтении.
#[test]
fn frozen_array_identity() {
    let mut page = load(BODY);
    let out = ev(
        &mut page,
        "new Promise(done => {
            const seen = [];
            const ro = new ResizeObserver(entries => {
                const e = entries[0];
                const same = ['contentBoxSize', 'borderBoxSize', 'devicePixelContentBoxSize']
                    .map(k => e[k] === e[k] && Object.isFrozen(e[k]) && Array.isArray(e[k])).join();
                seen.push([same, e.contentBoxSize]);
                if (seen.length === 1) a.style.width = '120px';
                else done([seen[0][0], seen[1][0], seen[0][1] !== seen[1][1]].join('|'));
            });
            ro.observe(a);
        })",
    );
    assert_eq!(out, "true,true,true|true,true,true|true");
    let io = "const io = new IntersectionObserver(() => {}, {threshold: [0.5, 0]}); \
        [io.thresholds !== io.thresholds, Object.isFrozen(io.thresholds), io.thresholds.join()].join('|')";
    assert_eq!(ev(&mut page, io), "true|true|0,0.5");
}
