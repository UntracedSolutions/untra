#![forbid(unsafe_code)]
//! `img` как источник `drawImage` и `createImageBitmap` и отметка чужой картинки (Blink
//! `origin_clean_`): какие ответы пачкают холст, как отметка переходит между холстами,
//! `ImageBitmap` и `OffscreenCanvas`, что отказывает в чтении, что её снимает. Страница —
//! `https://a.test`, чужие ответы — `https://b.test`, ресурсы — из памяти.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader, Response, RunLimits, Tainting, Url};

/// PNG 4×2, сплошной `rgb(0, 128, 255)`.
const PNG: [u8; 72] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xf0, 0xca, 0xea, 0x34, 0x00, 0x00, 0x00, 0x0f, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x68, 0xf8, 0x8f, 0x40, 0xc8, 0x1c, 0x00, 0x93, 0xba, 0x0b, 0xf9, 0x11,
    0xd6, 0xb8, 0x28, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
pub(crate) const PNG_DATA: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAQAAAACCAIAAADwyuo0AAAAD0lEQVR4nGNgaPiPQMgcAJO6C/kR1rgoAAAAAElFTkSuQmCC";
/// 8×6, красный.
const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='6'><rect width='8' height='6' fill='red'/></svg>";
/// То же с пустым `foreignObject`.
const SVG_FO: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='6'><rect width='8' height='6' fill='red'/><g><foreignObject width='1' height='1'/></g></svg>";
/// Без собственных размеров.
const SVG_BARE: &str = "<svg xmlns='http://www.w3.org/2000/svg'><rect width='100%' height='100%' fill='red'/></svg>";
/// AVIF: распознаётся (`ftyp avif`), не декодируется.
const AVIF: &[u8] = b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf\0\0\0\0";

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let mut url = request.url.clone();
        let mut redirects = vec![];
        if let Some(to) = url.path().strip_prefix("/to-b") {
            let next = Url::parse(&format!("https://b.test{to}")).expect("URL");
            redirects.push(url.clone());
            url = next;
        }
        let (status, ty, body) = match url.path() {
            "/i.png" => (200, "image/png", PNG.to_vec()),
            "/i.svg" => (200, "image/svg+xml", SVG.into()),
            "/fo.svg" => (200, "image/svg+xml", SVG_FO.into()),
            "/bare.svg" => (200, "image/svg+xml", SVG_BARE.into()),
            "/i.avif" => (200, "image/avif", AVIF.to_vec()),
            _ => (404, "text/plain", Vec::new()),
        };
        // Как `untra_net`: другое происхождение — CORS или непрозрачный ответ по режиму запроса.
        let tainting = match (url.host_str() == Some("b.test"), request.mode) {
            (false, _) => Tainting::Basic,
            (true, RequestMode::NoCors) => Tainting::Opaque,
            (true, _) => Tainting::Cors,
        };
        reply.send(Ok(Response {
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url,
            redirects,
            status_text: String::new(),
            tainting,
            nav: None,
        }));
    }
}

/// Помощники сценариев: `img(src, cors)` — загруженная картинка, `cnv(w, h)` — холст и контекст,
/// `off(w, h)` — `OffscreenCanvas` и контекст, `err(f)` — ошибка вызова или `нет`, `px(ctx, x, y)` —
/// пиксель или ошибка чтения.
pub(crate) const LIB: &str = r"
const ev=(t,ok,no)=>new Promise((r,j)=>{ t[ok]=()=>r(t); t[no]=()=>j(new Error('загрузка')); });
const img=(src,cors)=>{ const i=new Image(); if(cors) i.crossOrigin='anonymous'; const p=ev(i,'onload','onerror'); i.src=src; return p; };
const cnv=(w=10,h=10)=>{ const c=document.createElement('canvas'); c.width=w; c.height=h; return c.getContext('2d'); };
const off=(w=10,h=10)=>new OffscreenCanvas(w,h).getContext('2d');
const err=async f=>{ try{ await f(); return 'нет'; }catch(e){ return e.name+': '+e.message; } };
const px=(c,x=0,y=0)=>{ try{ return Array.from(c.getImageData(x,y,1,1).data).join(); }catch(e){ return e.name; } };
const dirty=async()=>{ const c=cnv(); c.drawImage(await img('https://b.test/i.png'),0,0); return c; };
";

#[track_caller]
fn check(body: &str, want: &[&str]) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    check_with(untra_profile::load(text).expect("пример профиля"), body, want);
}

#[track_caller]
pub(crate) fn check_with(profile: untra_profile::Profile, body: &str, want: &[&str]) {
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(Server)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка");
    let src = format!(
        "window.out='нет ответа'; (async()=>{{ {LIB} const r=[]; try {{ {body} }} catch(e) {{ r.push('исключение '+e.name+': '+e.message); }} return r.join(' | '); }})().then(v=>{{ out=v; }}); 0"
    );
    p.evaluate(&src).expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    let got = p.evaluate("out").expect("итог");
    let got: Vec<&str> = got.trim_matches('"').split(" | ").collect();
    assert_eq!(got, want, "{:?}", p.errors().messages);
}

/// Своя картинка, `data:` и ответ с CORS читаются; чужая без CORS, в том числе через
/// перенаправление со своего адреса, пачкает холст и `ImageBitmap`.
#[test]
fn image_response_origin() {
    check(
        &format!(
            "for (const [s,cors] of [['/i.png'],['{PNG_DATA}'],['https://b.test/i.png',1],['/to-b/i.png',1],['https://b.test/i.png'],['/to-b/i.png']]) {{
                const i=await img(s,cors), a=cnv(), b=cnv();
                a.drawImage(i,1,1); b.drawImage(await createImageBitmap(i),1,1);
                r.push([px(a,1,1),px(b,1,1)].join(' '));
            }}"
        ),
        &[
            "0,128,255,255 0,128,255,255",
            "0,128,255,255 0,128,255,255",
            "0,128,255,255 0,128,255,255",
            "0,128,255,255 0,128,255,255",
            "SecurityError SecurityError",
            "SecurityError SecurityError",
        ],
    );
}

/// Ответы одного адреса с CORS и без него — разные записи: чистота одной не переходит на другую.
#[test]
fn same_url_with_and_without_cors() {
    check(
        "const u='https://b.test/i.png';
         for (const cors of [1,0,1,0]) { const c=cnv(); c.drawImage(await img(u,cors),0,0); r.push(px(c)); }",
        &["0,128,255,255", "SecurityError", "0,128,255,255", "SecurityError"],
    );
}

/// SVG с `foreignObject` пачкает (`SVGImage::HasSingleSecurityOrigin`), кроме `data:` в `drawImage`
/// (`WouldTaintCanvasOrigin`); у `createImageBitmap` исключения для `data:` нет. Вложенная `image`
/// с таким SVG — тоже.
#[test]
fn svg_foreign_object() {
    let data = |s: &str| format!("data:image/svg+xml,{}", s.replace('<', "%3C").replace('>', "%3E").replace('#', "%23"));
    let nested = data(SVG_FO).replace('%', "%25");
    let outer = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='6'><rect width='8' height='6' fill='red'/><image href=\"{nested}\" width='1' height='1'/></svg>"
    );
    check(
        &format!(
            "for (const s of ['/i.svg','https://b.test/i.svg','/fo.svg',{:?},{:?},{:?}]) {{
                const i=await img(s), a=cnv(), b=cnv();
                a.drawImage(i,0,0); b.drawImage(await createImageBitmap(i),0,0);
                r.push([px(a,7,5),px(b,7,5)].join(' '));
            }}",
            data(SVG),
            data(SVG_FO),
            data(&outer),
        ),
        &[
            "255,0,0,255 255,0,0,255",
            "SecurityError SecurityError",
            "SecurityError SecurityError",
            "255,0,0,255 255,0,0,255",
            "255,0,0,255 SecurityError",
            "255,0,0,255 SecurityError",
        ],
    );
}

/// Отказы чтения: тексты Blink; `getImageData` — раньше проверки нулевого размера, `convertToBlob` —
/// раньше проверки размера холста.
#[test]
fn reading_is_refused() {
    check(
        "const c=await dirty(), o=off(); o.drawImage(c.canvas,0,0);
         r.push(await err(()=>c.getImageData(0,0,1,1)), await err(()=>c.getImageData(0,0,0,0)), await err(()=>o.getImageData(0,0,1,1)));
         r.push(await err(()=>c.canvas.toDataURL()), await err(()=>c.canvas.toBlob(()=>{})), await err(()=>o.canvas.convertToBlob()));
         const clean=cnv(), co=off(); clean.fillRect(0,0,1,1); co.fillRect(0,0,1,1);
         r.push(await err(()=>clean.canvas.toDataURL()), await err(()=>co.canvas.convertToBlob()));",
        &[
            "SecurityError: Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The canvas has been tainted by cross-origin data.",
            "SecurityError: Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The canvas has been tainted by cross-origin data.",
            "SecurityError: Failed to execute 'getImageData' on 'OffscreenCanvasRenderingContext2D': The canvas has been tainted by cross-origin data.",
            "SecurityError: Failed to execute 'toDataURL' on 'HTMLCanvasElement': Tainted canvases may not be exported.",
            "SecurityError: Failed to execute 'toBlob' on 'HTMLCanvasElement': Tainted canvases may not be exported.",
            "SecurityError: Failed to execute 'convertToBlob' on 'OffscreenCanvas': A tainted OffscreenCanvas may not be exported.",
            "нет",
            "нет",
        ],
    );
}

/// `ImageBitmap` с чужой картинкой не клонируется ни одним путём; чистый — клонируется, в том числе
/// после отказа. Там, где отказа нет, пикселей в клоне тоже нет.
#[test]
fn bitmap_is_not_cloned() {
    check(
        "const b=await createImageBitmap(await img('https://b.test/i.png')), ok=await createImageBitmap(await img('/i.png'));
         const ch=new MessageChannel(), bc=new BroadcastChannel('x');
         const name=async f=>{ const e=await err(f); return e.replace(/^(\\w+): .*?(Non-origin.*)?$/,'$1 $2'); };
         r.push(await name(()=>structuredClone(b)), await name(()=>postMessage({a:[b]},'*')), await name(()=>ch.port1.postMessage(b)), await name(()=>bc.postMessage(b)));
         r.push(await name(()=>structuredClone(b,{transfer:[b]})).then(s=>s.split(' ')[0]));
         const c=cnv(); c.drawImage(structuredClone(ok),0,0); r.push(px(c));
         r.push(await err(()=>structuredClone({get x(){ try{ structuredClone(b); }catch(e){} return 1; }})));
         ok.close(); r.push((await err(()=>structuredClone(ok))).split(': ').pop());
         r.push(history.state);",
        &[
            "DataCloneError Non-origin-clean ImageBitmap cannot be cloned.",
            "DataCloneError Non-origin-clean ImageBitmap cannot be cloned.",
            "DataCloneError Non-origin-clean ImageBitmap cannot be cloned.",
            "DataCloneError Non-origin-clean ImageBitmap cannot be cloned.",
            "DataCloneError",
            "0,128,255,255",
            "нет",
            "An ImageBitmap is detached and could not be cloned.",
            "",
        ],
    );
}

/// `b` — чужой и `ok` — закрытый `ImageBitmap`, `why(f)` — имя ошибки и конец её текста.
const REFUSED: &str = "const b=await createImageBitmap(await img('https://b.test/i.png')), ok=await createImageBitmap(await img('/i.png')); ok.close();
    const why=async f=>{ const e=await err(f); return e.split(':')[0]+' '+(/detached|Non-origin-clean/.exec(e)||['?'])[0]; };";
const REFUSALS: [&str; 2] = ["DataCloneError Non-origin-clean", "DataCloneError detached"];

/// Запись прерывается на `ImageBitmap`: буфер списка переноса цел, следующий геттер не исполняется
/// и своей ошибкой отказ не подменяет (Blink `Serialize`: `FinalizeTransfer` — после записи).
#[test]
fn refused_bitmap_keeps_transfer_list() {
    let want: Vec<String> = (0..4).flat_map(|_| REFUSALS.map(|m| format!("{m} 8 0"))).collect();
    let want: Vec<&str> = want.iter().map(String::as_str).chain(["DataCloneError detached 8 0"]).collect();
    check(
        &format!(
            "{REFUSED}
             const w=new Worker(URL.createObjectURL(new Blob([`(async()=>{{
                const c=new OffscreenCanvas(2,2); c.getContext('2d'); const x=c.transferToImageBitmap(), buf=new ArrayBuffer(8); let n=0, m='нет'; x.close();
                try{{ postMessage({{x, get y(){{ n++; throw new Error('геттер'); }}, buf}},[buf]); }}
                catch(e){{ m=e.name+' '+(/detached/.exec(e.message)||['?'])[0]; }}
                postMessage(m+' '+buf.byteLength+' '+n); }})()`])));
             const answer=new Promise(r=>{{ w.onmessage=e=>r(e.data); }}), ch=new MessageChannel();
             for (const send of [(v,l)=>structuredClone(v,{{transfer:l}}), (v,l)=>postMessage(v,'*',l), (v,l)=>ch.port1.postMessage(v,l), (v,l)=>w.postMessage(v,l)])
                for (const x of [b,ok]) {{
                    const buf=new ArrayBuffer(8); let n=0;
                    const m=await why(()=>send({{x, get y(){{ n++; throw new Error('геттер'); }}, buf}},[buf]));
                    r.push(m+' '+buf.byteLength+' '+n);
                }}
             r.push(await answer);"
        ),
        &want,
    );
}

/// Клон для хранения и `performance` отказывают так же, как `structuredClone`.
#[test]
fn refused_bitmap_in_storage() {
    let want: Vec<&str> = (0..5).flat_map(|_| REFUSALS).chain(["true true 0"]).collect();
    check(
        &format!(
            "{REFUSED}
             const db=await new Promise((r,j)=>{{ const q=indexedDB.open('x',1); q.onupgradeneeded=()=>q.result.createObjectStore('s'); q.onsuccess=()=>r(q.result); q.onerror=j; }});
             const n=history.length;
             for (const f of [x=>history.pushState(x,''), x=>navigation.updateCurrentEntry({{state:x}}), x=>navigation.navigate('#x',{{state:x}}).committed,
                              x=>performance.mark('m',{{detail:x}}), x=>db.transaction('s','readwrite').objectStore('s').put(x,1)])
                for (const x of [b,ok]) r.push(await why(()=>f(x)));
             r.push([history.state===null, history.length===n, performance.getEntriesByName('m').length].join(' '));"
        ),
        &want,
    );
}

/// Отказ в геттере внешнего клона (`history.pushState`, `performance.mark`) остаётся в нём.
#[test]
fn nested_refusal_stays_inside() {
    check(
        &format!(
            "{REFUSED}
             for (const f of [()=>history.pushState(b,''), ()=>performance.mark('m',{{detail:ok}})]) {{
                const buf=new ArrayBuffer(8); let inner='нет';
                const c=structuredClone({{get x(){{ try{{ f(); }}catch(e){{ inner=e.name; }} return 5; }}, buf}},{{transfer:[buf]}});
                r.push([inner, c.x, c.buf.byteLength, buf.byteLength].join(' '));
             }}"
        ),
        &["DataCloneError 5 8 0", "DataCloneError 5 8 0"],
    );
}

/// Отметка идёт за пикселями: холст → холст, `OffscreenCanvas`, `ImageBitmap` (из каждого источника),
/// `transferToImageBitmap` (холст остаётся с отметкой), `bitmaprenderer`.
#[test]
fn mark_follows_pixels() {
    check(
        "const d=await dirty(), via=x=>{ const c=cnv(); c.drawImage(x,0,0); return px(c); };
         r.push(via(d.canvas));
         const o=off(); o.drawImage(d.canvas,0,0); r.push(via(o.canvas));
         const b=await createImageBitmap(d.canvas); r.push(via(b));
         r.push(via(await createImageBitmap(o.canvas)), via(await createImageBitmap(b)), via(await createImageBitmap(b,0,0,1,1)));
         const t=o.canvas.transferToImageBitmap(); r.push(via(t), px(o));
         const e=document.createElement('canvas'); e.getContext('bitmaprenderer').transferFromImageBitmap(t);
         r.push((await err(()=>e.toDataURL())).split(':')[0], via(e));
         const f=new OffscreenCanvas(4,4), fr=f.getContext('bitmaprenderer'); fr.transferFromImageBitmap(b);
         r.push((await err(()=>f.convertToBlob())).split(':')[0], via(f), via(f.transferToImageBitmap()), via(f.transferToImageBitmap()));",
        &[
            "SecurityError", "SecurityError", "SecurityError", "SecurityError", "SecurityError", "SecurityError",
            "SecurityError", "SecurityError", "SecurityError", "SecurityError", "SecurityError", "SecurityError",
            "SecurityError", "0,0,0,0",
        ],
    );
}

/// Снимает отметку присвоение размера холсту 2D, в том числе прежнего; `reset()`, `clearRect` и
/// размер холста `bitmaprenderer` — нет.
#[test]
fn mark_reset() {
    check(
        "const d=await dirty(); d.clearRect(0,0,10,10); r.push(px(d)); d.reset(); r.push(px(d));
         d.canvas.width=d.canvas.width; r.push(px(d));
         const o=off(); o.drawImage((await dirty()).canvas,0,0); o.reset(); r.push(px(o)); o.canvas.height=10; r.push(px(o));
         const c=document.createElement('canvas'), b=c.getContext('bitmaprenderer');
         b.transferFromImageBitmap(await createImageBitmap((await dirty()).canvas)); c.width=5; b.transferFromImageBitmap(null);
         r.push((await err(()=>c.toDataURL())).split(':')[0]);",
        &["SecurityError", "SecurityError", "0,0,0,0", "SecurityError", "0,0,0,0", "SecurityError"],
    );
}

/// Чужая картинка, которая не рисуется (пустые и нечисловые прямоугольники, исходный — мимо
/// картинки), холст не пачкает; нарисованная за краем холста — пачкает.
#[test]
fn mark_needs_drawing() {
    check(
        "const i=await img('https://b.test/i.png');
         for (const a of [[NaN,0],[0,0,0,5],[0,0,0,1,0,0,5,5],[9,9,1,1,0,0,5,5],[100,100]]) { const c=cnv(); c.drawImage(i,...a); r.push(px(c)); }",
        &["0,0,0,0", "0,0,0,0", "0,0,0,0", "0,0,0,0", "SecurityError"],
    );
}

/// Состояния `img`: загрузка идёт и пустой `src` — тихо, ошибка — «broken», но нечисловые координаты
/// раньше; у `createImageBitmap` — отклонения.
#[test]
fn element_states() {
    check(
        "const c=cnv(), bad=new Image(), e=ev(bad,'onerror','onload'); bad.src='/none.png'; await e;
         const wait=new Image(); wait.src='/i.png'; const empty=new Image();
         r.push(await err(()=>c.drawImage(wait,0,0)), await err(()=>c.drawImage(empty,0,0)), await err(()=>c.drawImage(bad,NaN,0)), await err(()=>c.drawImage(bad,0,0)));
         const tail=async(...a)=>(await err(()=>createImageBitmap(...a))).replace(/^.*?'Window': /,'');
         r.push(await tail(empty), await tail(bad), await tail(bad,0,0,0,1), await tail(await img('/bare.svg')));",
        &[
            "нет",
            "нет",
            "нет",
            "InvalidStateError: Failed to execute 'drawImage' on 'CanvasRenderingContext2D': The HTMLImageElement provided is in the 'broken' state.",
            "The image source is not usable.",
            "The HTMLImageElement provided is in the 'broken' state.",
            "The crop rect width is 0.",
            "The image element contains an SVG image without natural dimensions, and no resize options are specified.",
        ],
    );
}

/// Размер источника: пиксели картинки без плотности `srcset`; SVG без размеров — размер холста;
/// вырезка и растяжение.
#[test]
fn source_size() {
    check(
        "const i=new Image(), l=ev(i,'onload','onerror'); i.srcset='/i.png 2x'; await l;
         const c=cnv(); c.drawImage(i,0,0); r.push(i.naturalWidth, px(c,3,1), px(c,4,1), px(c,3,2));
         const s=cnv(20,12); s.drawImage(await img('/bare.svg'),0,0); r.push(px(s,19,11));
         const k=cnv(); k.drawImage(i,1,0,2,2,2,2,6,6); r.push(px(k,7,7), px(k,8,8), px(k,1,1));
         const b=await createImageBitmap(await img('/i.png'),2,0,4,2); r.push(b.width+'x'+b.height); const z=cnv(); z.drawImage(b,0,0); r.push(px(z,1,0), px(z,2,0));",
        &[
            "2", "0,128,255,255", "0,0,0,0", "0,0,0,0", "255,0,0,255", "0,128,255,255", "0,0,0,0", "0,0,0,0", "4x2",
            "0,128,255,255", "0,0,0,0",
        ],
    );
}

/// AVIF не декодируется (долг `dom/SPEC.md`): рисования нет, «broken» не бросается, чужой пачкает.
#[test]
fn undecodable_avif_still_marks() {
    check(
        "for (const s of ['/i.avif','https://b.test/i.avif']) { const c=cnv(); r.push(await err(async()=>c.drawImage(await img(s),0,0)), px(c)); }",
        &["нет", "0,0,0,0", "нет", "SecurityError"],
    );
}

/// Текстура WebGL из холста и `ImageBitmap` с чужими пикселями — `SecurityError` (Blink
/// `ValidateCanvasRenderingContextHost`, `ValidateImageBitmap`), у потерянного контекста — тихо;
/// чистый источник загружается.
#[test]
fn webgl_texture_source() {
    super::webgl_triangle::angle();
    check_with(
        super::webgl_triangle::swiftshader_profile(),
        "const own=cnv(); own.drawImage(await img('/i.png'),0,0);
         const bad=await dirty(), bmp=await createImageBitmap(await img('https://b.test/i.png'));
         const gl=document.createElement('canvas').getContext('webgl'); gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
         const tex=src=>err(()=>gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,src));
         const sub=src=>err(()=>gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,gl.RGBA,gl.UNSIGNED_BYTE,src));
         r.push(await tex(own.canvas), await tex(bad.canvas), await sub(bad.canvas), await tex(bmp), gl.getError());
         gl.getExtension('WEBGL_lose_context').loseContext(); r.push(await tex(bad.canvas));",
        &[
            "нет",
            "SecurityError: Failed to execute 'texImage2D' on 'WebGLRenderingContext': Tainted canvases may not be loaded.",
            "SecurityError: Failed to execute 'texSubImage2D' on 'WebGLRenderingContext': Tainted canvases may not be loaded.",
            "SecurityError: Failed to execute 'texImage2D' on 'WebGLRenderingContext': The ImageBitmap contains cross-origin data, and may not be loaded.",
            "0",
            "нет",
        ],
    );
}
