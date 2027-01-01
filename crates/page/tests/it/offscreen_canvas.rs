#![forbid(unsafe_code)]
//! `OffscreenCanvas` и `OffscreenCanvasRenderingContext2D` (Blink `core/offscreencanvas`,
//! `modules/canvas/offscreencanvas2d`) в окне и в выделенном воркере: размеры, режим контекста,
//! `transferToImageBitmap`, `convertToBlob`, источник картинки; пиксели и метрики текста — как у
//! `HTMLCanvasElement` того же профиля.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn page() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL")),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка")
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Тело асинхронной функции в окне и в Blob-воркере: результаты обоих (строки).
fn both(p: &mut Page, body: &str) -> [String; 2] {
    let f = format!("(async()=>{{ try {{ {body} }} catch(e) {{ return 'исключение '+e.name+': '+e.message; }} }})()");
    ev(p, &format!("window.out='нет'; {f}.then(v=>{{ out=String(v); }}); 0"));
    idle(p);
    let window = ev(p, "out");
    // Литерал Rust с `\n`, `\"` и `\\` — он же литерал JS.
    let src = format!("{:?}", format!("{f}.then(v=>postMessage(String(v)));"));
    ev(
        p,
        &format!(
            "window.out='нет'; {{ const w=new Worker(URL.createObjectURL(new Blob([{src}],{{type:'text/javascript'}})));
             w.onmessage=e=>{{ out=e.data; w.terminate(); }}; w.onerror=e=>{{ out='ошибка '+e.message; }}; }} 0"
        ),
    );
    idle(p);
    [window, ev(p, "out")]
}

#[track_caller]
fn check(body: &str, want: &str) {
    let mut p = page();
    let got = both(&mut p, body);
    assert_eq!(got, [want.to_string(), want.to_string()], "[окно, воркер]; {:?}", p.errors().messages);
}

/// Помощник сценариев: ошибка вызова как `имя: текст`.
const ERR: &str = "const err=async f=>{ try{ await f(); return 'нет'; }catch(e){ return e.name+': '+e.message; } };";

#[test]
fn constructor_and_sizes() {
    check(
        "const c=new OffscreenCanvas(20,10); const r=[Object.prototype.toString.call(c), c instanceof EventTarget, c.width, c.height];
         c.width=7; c.height=0; r.push(c.width,c.height);
         for(const f of [()=>new OffscreenCanvas(5), ()=>new OffscreenCanvas(-1,1), ()=>{ c.width=NaN; }]) try{ f(); r.push('нет'); }catch(e){ r.push(e.name); }
         return r.join();",
        "[object OffscreenCanvas],true,20,10,7,0,TypeError,TypeError,TypeError",
    );
}

#[test]
fn context_modes() {
    check(
        "const c=new OffscreenCanvas(4,4); const x=c.getContext('2d',{willReadFrequently:true});
         const d=new OffscreenCanvas(4,4); const b=d.getContext('bitmaprenderer');
         let bad=''; try{ c.getContext('нет'); }catch(e){ bad=e.name; }
         return [Object.prototype.toString.call(x), x===c.getContext('2d'), x.canvas===c, c.getContext('bitmaprenderer'),
           x.getContextAttributes().willReadFrequently, x.isContextLost(), typeof x.drawFocusIfNeeded,
           Object.prototype.toString.call(b), b===d.getContext('bitmaprenderer'), b.canvas===d, d.getContext('2d'), bad].join();",
        "[object OffscreenCanvasRenderingContext2D],true,true,,true,false,undefined,\
         [object ImageBitmapRenderingContext],true,true,,TypeError",
    );
}

/// Методы одного интерфейса не принимают объект другого, хотя тип Rust у них общий.
#[test]
fn interfaces_are_distinct() {
    let mut p = page();
    let got = ev(
        &mut p,
        "(()=>{ const o=new OffscreenCanvas(4,4), x=o.getContext('2d');
         const e=document.createElement('canvas'), y=e.getContext('2d');
         const t=f=>{ try{ f(); return 'нет'; }catch(e){ return e.name; } };
         const get=(C,n)=>Object.getOwnPropertyDescriptor(C.prototype,n).get;
         return [x instanceof CanvasRenderingContext2D, y instanceof OffscreenCanvasRenderingContext2D,
           t(()=>CanvasRenderingContext2D.prototype.fillRect.call(x,0,0,1,1)),
           t(()=>OffscreenCanvasRenderingContext2D.prototype.fillRect.call(y,0,0,1,1)),
           t(()=>get(CanvasRenderingContext2D,'canvas').call(x)),
           t(()=>get(OffscreenCanvasRenderingContext2D,'canvas').call(y)),
           t(()=>get(OffscreenCanvas,'width').call(new EventTarget()))].join(); })()",
    );
    assert_eq!(got, "false,false,TypeError,TypeError,TypeError,TypeError,TypeError");
}

#[test]
fn setting_size_resets_context() {
    check(
        "const c=new OffscreenCanvas(4,4), x=c.getContext('2d'); x.fillStyle='#ff0000'; x.fillRect(0,0,4,4);
         const a=x.getImageData(0,0,1,1).data.join('/'); c.width=4;
         return [a, x.getImageData(0,0,1,1).data.join('/'), x.fillStyle].join();",
        "255/0/0/255,0/0/0/0,#000000",
    );
}

#[test]
fn current_color_is_black() {
    check(
        "const x=new OffscreenCanvas(1,1).getContext('2d'); x.fillStyle='#ff0000'; x.fillStyle='currentcolor'; return x.fillStyle;",
        "#000000",
    );
}

#[test]
fn events_and_handlers() {
    check(
        "const c=new OffscreenCanvas(1,1), log=[]; const h=e=>log.push('on:'+(e.target===c)); c.oncontextlost=h;
         c.addEventListener('contextlost',e=>log.push(e.type)); c.dispatchEvent(new Event('contextlost'));
         return [log.join('/'), c.oncontextlost===h, c.oncontextrestored].join();",
        "on:true/contextlost,true,",
    );
}

#[test]
fn transfer_to_image_bitmap_keeps_state_and_clears_pixels() {
    check(
        &format!(
            "{ERR} const none=await err(()=>new OffscreenCanvas(2,2).transferToImageBitmap());
             const z=new OffscreenCanvas(0,2); z.getContext('2d'); const zero=await err(()=>z.transferToImageBitmap());
             const c=new OffscreenCanvas(4,2), x=c.getContext('2d'); x.fillStyle='#00ff00'; x.fillRect(0,0,4,2);
             x.beginPath(); x.rect(0,0,1,1); x.clip(); x.globalAlpha=0.5; x.translate(1,0);
             const b=c.transferToImageBitmap();
             const d=new OffscreenCanvas(4,2).getContext('2d'); d.drawImage(b,0,0);
             return [none, zero, b.width, b.height, d.getImageData(3,1,1,1).data.join('/'),
               x.getImageData(0,0,4,2).data.every(v=>v===0), x.fillStyle, x.globalAlpha].join('|');"
        ),
        "InvalidStateError: Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': \
         Cannot transfer an ImageBitmap from an OffscreenCanvas with no context|\
         UnknownError: Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': ImageBitmap construction failed|\
         4|2|0/255/0/255|true|#00ff00|0.5",
    );
}

#[test]
fn bitmaprenderer_on_offscreen_canvas() {
    check(
        "const s=new OffscreenCanvas(3,2), x=s.getContext('2d'); x.fillStyle='#0000ff'; x.fillRect(0,0,3,2);
         const c=new OffscreenCanvas(8,8), r=c.getContext('bitmaprenderer'); r.transferFromImageBitmap(s.transferToImageBitmap());
         const px=b=>{ const d=new OffscreenCanvas(3,2).getContext('2d'); d.drawImage(b,0,0); return d.getImageData(2,1,1,1).data.join('/'); };
         const a=c.transferToImageBitmap(), b=c.transferToImageBitmap();
         return [a.width,a.height,px(a),b.width,b.height,px(b)].join();",
        "3,2,0/0/255/255,3,2,0/0/0/0",
    );
}

#[test]
fn convert_to_blob() {
    check(
        &format!(
            "{ERR} const zero=await err(()=>new OffscreenCanvas(0,2).convertToBlob());
             const none=await err(()=>new OffscreenCanvas(2,2).convertToBlob());
             const c=new OffscreenCanvas(2,2); c.getContext('2d').fillRect(0,0,2,2);
             const p=c.convertToBlob(); const b=await p; const u=new Uint8Array(await b.arrayBuffer());
             return [zero, none, p instanceof Promise, b instanceof Blob, b.type, b.size===u.length, Array.from(u.slice(0,4)).join('/')].join('|');"
        ),
        "IndexSizeError: Failed to execute 'convertToBlob' on 'OffscreenCanvas': The size of the OffscreenCanvas is zero.|\
         InvalidStateError: Failed to execute 'convertToBlob' on 'OffscreenCanvas': The OffscreenCanvas has no rendering context.|\
         true|true|image/png|true|137/80/78/71",
    );
}

#[test]
fn image_source() {
    check(
        &format!(
            "{ERR} const d=new OffscreenCanvas(2,2).getContext('2d'); const c=new OffscreenCanvas(2,2);
             d.drawImage(c,0,0); const blank=d.getImageData(0,0,1,1).data.join('/');
             const none=(await err(()=>createImageBitmap(c)));
             const x=c.getContext('2d'); x.fillStyle='#ff0000'; x.fillRect(0,0,2,2); d.drawImage(c,0,0);
             const b=await createImageBitmap(c);
             const zero=await err(()=>d.drawImage(new OffscreenCanvas(0,1),0,0));
             return [blank, none.split(':')[0], d.getImageData(1,1,1,1).data.join('/'), b.width, zero].join('|');"
        ),
        "0/0/0/0|InvalidStateError|255/0/0/255|2|InvalidStateError: Failed to execute 'drawImage' on \
         'OffscreenCanvasRenderingContext2D': The image argument is an OffscreenCanvas element with a width or height of 0.",
    );
}

/// Рисование и текст: тот же растр и те же шрифты, что у элемента, и в потоке воркера.
#[test]
fn drawing_and_text_match_html_canvas() {
    const DRAW: &str = "x.fillStyle='#f60'; x.fillRect(5,1,62,20); x.fillStyle='#069'; x.textBaseline='alphabetic';
        x.font='11pt Arial'; x.fillText('Cwm fjordbank glyphs vext quiz',2,15); x.strokeStyle='rgba(10,90,200,0.4)';
        x.lineWidth=2.5; x.beginPath(); x.arc(60,20,13,0,5); x.stroke(); const m=x.measureText('Cwm fjordbank');
        const px=x.getImageData(0,0,120,40).data; let h=0; for(const v of px) h=(h*31+v)>>>0;
        return [h, px.some(v=>v!==0), m.width, m.actualBoundingBoxAscent, m.fontBoundingBoxDescent].join();";
    let mut p = page();
    let want = ev(
        &mut p,
        &format!("(()=>{{ const c=document.createElement('canvas'); c.width=120; c.height=40; const x=c.getContext('2d'); {DRAW} }})()"),
    );
    assert!(want.contains(",true,"), "{want}");
    let got = both(&mut p, &format!("const x=new OffscreenCanvas(120,40).getContext('2d'); {DRAW}"));
    assert_eq!(got, [want.clone(), want], "[окно, воркер]; {:?}", p.errors().messages);
}

/// Проверка поддержки эмодзи (`wp-emoji-loader`): те же вызовы, что у загрузчика WordPress.
#[test]
fn emoji_support_probe() {
    check(
        "const c=new OffscreenCanvas(300,150), x=c.getContext('2d',{willReadFrequently:true});
         x.textBaseline='top'; x.font='600 32px Arial';
         const same=(a,b)=>{ const g=t=>{ x.clearRect(0,0,c.width,c.height); x.fillText(t,0,0);
             return new Uint32Array(x.getImageData(0,0,c.width,c.height).data); };
           const p=g(a), q=g(b); return p.every((v,i)=>v===q[i]); };
         return [same('A','A'), same('A','B')].join();",
        "true,false",
    );
}

/// Холсты больше пределов Blink: память не выделяется, исходы — как у CfT 157 (`drawImage` ничего не
/// рисует, `createImageBitmap` отклоняется). Наложение `copy` отличает «нет кадра» от прозрачного кадра.
const HUGE: &str = "const out=[]; const px=d=>d.getImageData(1,1,1,1).data.join('/');
    const name=async f=>{ try{ const b=await f(); return b.width+'x'+b.height; }catch(e){ return e.name+': '+e.message.replace(/^.*?': /,''); } };
    const row=async c=>{ const d=new OffscreenCanvas(4,4).getContext('2d'); d.fillStyle='#ff0000'; d.fillRect(0,0,4,4);
      d.globalCompositeOperation='copy'; d.drawImage(c,0,0); out.push([px(d), await name(()=>createImageBitmap(c))].join('|')); };";
const NONE: &str = "255/0/0/255|InvalidStateError: The ImageBitmap could not be allocated.";

#[test]
fn oversized_offscreen_canvas_as_source() {
    check(
        &format!(
            "{HUGE} for(const [w,h] of [[200000,200000],[65535,65535],[70000,1]]) for(const t of ['','2d','bitmaprenderer']){{
               const c=new OffscreenCanvas(w,h); const x=t&&c.getContext(t); if(t==='bitmaprenderer') x.transferFromImageBitmap(null); await row(c);
               if(t) out.push(await name(()=>c.transferToImageBitmap())); }}
             return out.join('\\n');"
        ),
        &{
            let lost = "UnknownError: ImageBitmap construction failed";
            let clear = "0/0/0/0";
            let big = [NONE, NONE, lost, NONE, lost].join("\n");
            // 70000×1: растр Skia без контекста и у bitmaprenderer есть, у контекста 2D сторона вне предела.
            let long = format!(
                "{clear}|InvalidStateError: The ImageBitmap could not be allocated.\n{NONE}\n{lost}\n{clear}|70000x1\n70000x1"
            );
            [big.clone(), big, long].join("\n")
        },
    );
}

#[test]
fn oversized_crop() {
    check(
        &format!(
            "{HUGE} const c=new OffscreenCanvas(2,2), x=c.getContext('2d'); x.fillStyle='#0000ff'; x.fillRect(0,0,2,2);
             for(const [w,h] of [[200000,200000],[65535,65535],[-2147483648,-2147483648],[70000,1]]) out.push(await name(()=>createImageBitmap(c,0,0,w,h)));
             const b=await createImageBitmap(c,-1,-1,3,2), d=new OffscreenCanvas(3,2).getContext('2d'); d.drawImage(b,0,0);
             out.push(Array.from({{length:6}},(_,i)=>d.getImageData(i%3,i/3|0,1,1).data.join('/')).join());
             return out.join('\\n');"
        ),
        "InvalidStateError: The ImageBitmap could not be allocated.\n\
         InvalidStateError: The ImageBitmap could not be allocated.\n\
         InvalidStateError: The ImageBitmap could not be allocated.\n\
         70000x1\n\
         0/0/0/0,0/0/0/0,0/0/0/0,0/0/0/0,0/0/255/255,0/0/255/255",
    );
}

#[test]
fn oversized_canvas_element_as_source() {
    let mut p = page();
    ev(
        &mut p,
        &format!(
            "window.out='нет'; (async()=>{{ {HUGE} for(const [w,h] of [[200000,200000],[65535,65535],[70000,1]]) for(const t of ['','2d','bitmaprenderer']){{
               const c=document.createElement('canvas'); c.width=w; c.height=h; const x=t&&c.getContext(t);
               if(t==='bitmaprenderer') x.transferFromImageBitmap(null); else out.push(c.toDataURL()); await row(c); }}
             return out.join('\\n'); }})().then(v=>{{ window.out=v; }},e=>{{ window.out=String(e); }}); 0"
        ),
    );
    idle(&mut p);
    let big = ["data:,", NONE, "data:,", NONE, NONE].join("\n");
    let long = ["data:,", NONE, "data:,", NONE, "0/0/0/0|70000x1"].join("\n");
    assert_eq!(ev(&mut p, "out"), [big.clone(), big, long].join("\n"), "{:?}", p.errors().messages);
}
