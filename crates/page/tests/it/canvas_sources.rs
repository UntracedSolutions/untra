#![forbid(unsafe_code)]
//! `createImageBitmap` со всеми источниками и опциями, `createPattern` и `CanvasPattern` — в окне и
//! в воркере. Ожидания — WPT `html/canvas` (их проходит Chrome 157) и Blink 157
//! (`image_bitmap_factories.cc`, `image_bitmap.cc`, `canvas_2d_recorder_context.cc`,
//! `canvas_pattern.cc`). Сервер и отметка чужой картинки — `canvas_origin_clean`.

use crate::canvas_origin_clean::{LIB, PNG_DATA, check_with};
use crate::webgl_triangle::angle;

/// JPEG 160×320 с ориентацией EXIF 6: после поворота — 320×160, плитки 80 пикселей, цифра канала 0, 1, 2 —
/// 0, 128, 255. Пиксель растра `(x, y)` виден в `(319 - y, x)` — определение ориентации 6 (EXIF 2.32, 4.6.4).
fn exif_jpeg() -> Vec<u8> {
    const TILES: [[[u8; 3]; 4]; 2] = [[[2, 0, 0], [0, 2, 0], [0, 0, 2], [0, 0, 0]], [[2, 1, 1], [1, 2, 1], [1, 1, 2], [1, 1, 1]]];
    let color = |(x, y): (usize, usize)| {
        let [r, g, b] = TILES[x / 80][(319 - y) / 80].map(|v| [0, 128, 255][usize::from(v)]);
        [r, g, b, 255]
    };
    let data = (0..320).flat_map(|y| (0..160).map(move |x| (x, y))).flat_map(color).collect();
    let jpeg = untra_gfx::encode_jpeg(&untra_gfx::Pixels::new(160, 320, data).expect("растр"), 100).expect("JPEG");
    // APP1: TIFF с одной записью 0x0112 (SHORT).
    let app1 = b"\xff\xe1\0\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    [&jpeg[..2], app1, &jpeg[2..]].concat()
}

/// PNG 20×20 из четырёх квадратов `colors` с профилем Display P3 (цвета SMPTE EG 432-1, приведённые к D50
/// по Брэдфорду; кривая — степень 2).
fn p3_png(colors: [[u8; 3]; 4]) -> Vec<u8> {
    let be = |v: &[u32]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let xyz = |v: [i32; 3]| [b"XYZ \0\0\0\0".to_vec(), be(&v.map(|v| v as u32))].concat();
    let curve = b"curv\0\0\0\0\0\0\0\x01\x02\0\0\0".to_vec();
    // Числа — s15Fixed16.
    let tags = [
        (b"wtpt", xyz([63190, 65536, 54061])),
        (b"rXYZ", xyz([33759, 15807, -69])),
        (b"gXYZ", xyz([19135, 45367, 2745])),
        (b"bXYZ", xyz([10296, 4363, 51385])),
        (b"rTRC", curve.clone()),
        (b"gTRC", curve.clone()),
        (b"bTRC", curve),
    ];
    let (mut table, mut body) = (be(&[tags.len() as u32]), Vec::new());
    for (name, data) in &tags {
        table.extend(*name);
        table.extend(be(&[(132 + 12 * tags.len() + body.len()) as u32, data.len() as u32]));
        body.extend(data);
    }
    // Заголовок ICC.1, 7.2: размер, версия 2.1, монитор, RGB → XYZ, `acsp`, освещение D50.
    let mut head = vec![0; 128];
    head[..4].copy_from_slice(&be(&[(128 + table.len() + body.len()) as u32]));
    head[8..12].copy_from_slice(&[2, 0x10, 0, 0]);
    head[12..24].copy_from_slice(b"mntrRGB XYZ ");
    head[36..40].copy_from_slice(b"acsp");
    head[68..80].copy_from_slice(&be(&[63190, 65536, 54061]));
    let icc = [head, table, body].concat();

    // zlib без сжатия (RFC 1950, 1951): один блок и Adler-32.
    let zlib = |d: &[u8]| {
        let len = d.len() as u16;
        let (a, b) = d.iter().fold((1, 0), |(a, b), v| ((a + u32::from(*v)) % 65521, (b + a + u32::from(*v)) % 65521));
        [&[0x78, 1, 1], &len.to_le_bytes()[..], &(!len).to_le_bytes(), d, &be(&[b << 16 | a])].concat()
    };
    let chunk = |name: &[u8; 4], d: &[u8]| {
        let named = [name, d].concat();
        let crc = !named.iter().fold(!0, |c, v| (0..8).fold(c ^ u32::from(*v), |c, _| c >> 1 ^ (0xedb8_8320 * (c & 1))));
        [be(&[d.len() as u32]), named, be(&[crc])].concat()
    };
    let rows: Vec<u8> = (0..20).flat_map(|y| std::iter::once(0).chain((0..20).flat_map(move |x| colors[y / 10 * 2 + x / 10]))).collect();
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        chunk(b"IHDR", &[be(&[20, 20]), vec![8, 2, 0, 0, 0]].concat()),
        chunk(b"iCCP", &[b"p3\0\0".to_vec(), zlib(&icc)].concat()),
        chunk(b"IDAT", &zlib(&rows)),
        chunk(b"IEND", &[]),
    ]
    .concat()
}

/// `pic()` — холст 4×2 `RRGG/BBWW`, `show(x)` — пиксели картинки или контекста буквами (`.` —
/// прозрачный), `bit(...)` — итог `createImageBitmap`, `why(f)` — ошибка без имени операции.
/// `soft(x, cols)` — размер и `~`, если пиксели — билинейное растягивание первых `cols` столбцов `pic()`
/// (`resizeQuality: 'low'` — `SkFilterMode::kLinear`, paint_flags.cc:178; отсчёты — в центрах пикселей, край
/// повторяется; допуск 2 — округление двух проходов), иначе сами пиксели.
const HELP: &str = r"
const pic=()=>{ const c=off(4,2); [['red',0,0],['lime',2,0],['blue',0,1],['white',2,1]].forEach(([s,x,y])=>{ c.fillStyle=s; c.fillRect(x,y,2,1); }); return c; };
const show=x=>{ let c=x; if(!x.getImageData){ c=off(x.width,x.height); c.drawImage(x,0,0); }
  const {width:w,height:h}=c.canvas, d=c.getImageData(0,0,w,h).data, names={'255,0,0,255':'R','0,255,0,255':'G','0,0,255,255':'B','255,255,255,255':'W','0,0,0,0':'.'};
  return Array.from({length:h},(_,y)=>Array.from({length:w},(_,x)=>names[d.slice((y*w+x)*4,(y*w+x)*4+4).join()]||'?').join('')).join('/'); };
const why=async f=>(await err(f)).replace(/Failed to execute .*?' on '\w+': /,'');
const bit=async(...a)=>show(await createImageBitmap(...a));
const blob=async c=>c.canvas.convertToBlob();
const soft=(x,cols=4)=>{ const {width:w,height:h}=x, c=off(w,h), [R,G,B,W]=[[255,0,0,255],[0,255,0,255],[0,0,255,255],[255,255,255,255]], src=[[R,R,G,G],[B,B,W,W]];
  c.drawImage(x,0,0); const d=c.getImageData(0,0,w,h).data;
  const at=(i,n,m)=>{ const u=Math.min(Math.max((i+.5)*m/n-.5,0),m-1), k=Math.min(Math.floor(u),m-2); return [k,u-k]; };
  const want=(x,y,i)=>{ const [a,s]=at(x,w,cols), [b,t]=at(y,h,2); return (src[b][a][i]*(1-s)+src[b][a+1][i]*s)*(1-t)+(src[b+1][a][i]*(1-s)+src[b+1][a+1][i]*s)*t; };
  return w+'x'+h+(d.every((v,i)=>Math.abs(v-want((i>>2)%w,Math.floor((i>>2)/w),i&3))<=2)?'~':'!'+[...d]); };
const dataUrl=b=>new Promise(ok=>{ const f=new FileReader(); f.onload=()=>ok(f.result); f.readAsDataURL(b); });
";

fn window(body: &str, want: &[&str]) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    check_with(untra_profile::load(text).expect("пример профиля"), &format!("{HELP} {body}"), want);
}

/// Одно и то же тело в окне и в Blob-воркере.
#[track_caller]
fn both(body: &str, want: &[&str]) {
    window(body, want);
    let src = format!(
        "(async()=>{{ {LIB} {HELP} const r=[]; try {{ {body} }} catch(e) {{ r.push('исключение '+e.name+': '+e.message); }} return r; }})().then(v=>postMessage(v));"
    );
    // Литерал Rust с `\n`, `\"` и `\\` — он же литерал JS.
    window(
        &format!(
            "const w=new Worker(URL.createObjectURL(new Blob([{src:?}])));
             r.push(...await new Promise((ok,no)=>{{ w.onmessage=e=>ok(e.data); w.onerror=e=>no(new Error(e.message)); }})); w.terminate();"
        ),
        want,
    );
}

// ---- createImageBitmap ----

/// Вырезка (отрицательная сторона — в другую сторону, вне картинки — прозрачно), отражение и размер
/// одинаковы у всех источников воркера.
#[test]
fn bitmap_sources() {
    let want = [
        "RRGG/BBWW", "RG/BW", "RG/BW", ".R", "..", "BBWW/RRGG", "BW/RG", "RRRRGGGG/RRRRGGGG/BBBBWWWW/BBBBWWWW", "3x2~", "8x4~", "4x4~",
    ];
    both(
        "const c=pic(), b=await blob(c);
         for (const s of [c.canvas, await createImageBitmap(c.canvas), c.getImageData(0,0,4,2), b, new File([b],'x.txt',{type:'text/html'})]) {
            const one=[await bit(s), await bit(s,1,0,2,2), await bit(s,3,2,-2,-2), await bit(s,-1,0,2,1), await bit(s,9,9,2,1), await bit(s,{imageOrientation:'flipY'}),
                await bit(s,1,0,2,2,{imageOrientation:'flipY'}), await bit(s,{resizeWidth:8,resizeHeight:4,resizeQuality:'pixelated'})];
            for (const [cols,...a] of [[4,{resizeWidth:3}],[4,{resizeHeight:4}],[2,0,0,2,2,{resizeHeight:4}]]) one.push(soft(await createImageBitmap(s,...a),cols));
            r.push(one.join(' '));
         }",
        &[want.join(" ").as_str(); 5],
    );
}

/// Источники окна: холст, `img` с растром и с SVG (его рисуют сразу в размер итога, а не растягивают —
/// у уменьшенного сверяется только размер).
#[test]
fn bitmap_window_sources() {
    let want = |last| ["RRGG/BBWW", "RG/BW", ".R", "..", "BBWW/RRGG", "RRRRGGGG/RRRRGGGG/BBBBWWWW/BBBBWWWW", last].join(" ");
    let (raster, svg) = (want("3x2~"), want("3x2"));
    window(
        "const c=cnv(4,2); c.drawImage(pic().canvas,0,0); const rect=(s,x,y)=>`<rect x='${x}' y='${y}' width='2' height='1' fill='${s}'/>`;
         const svg=`<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2' viewBox='0 0 4 2'>${rect('red',0,0)+rect('lime',2,0)+rect('blue',0,1)+rect('white',2,1)}</svg>`;
         for (const s of [c.canvas, await img(c.canvas.toDataURL()), await img('data:image/svg+xml,'+encodeURIComponent(svg))]) {
            const x=await createImageBitmap(s,{resizeWidth:3});
            r.push([await bit(s), await bit(s,1,0,2,2), await bit(s,-1,0,2,1), await bit(s,9,9,2,1), await bit(s,{imageOrientation:'flipY'}),
                await bit(s,{resizeWidth:8,resizeHeight:4,resizeQuality:'pixelated'}), r.length<2?soft(x):x.width+'x'+x.height].join(' '));
         }",
        &[&raster, &raster, &svg],
    );
}

/// Blob: тип не смотрится; пустой, не картинка, недочитанный и SVG — одна ошибка.
#[test]
fn bitmap_blob_errors() {
    const BAD: &str = "InvalidStateError: The source image could not be decoded.";
    both(
        "const b=await blob(pic()), t=s=>new Blob([s],{type:'image/png'});
         for (const s of [t(''), t('not an image'), b.slice(0,b.size>>1), b.slice(0,20), t(`<svg xmlns='http://www.w3.org/2000/svg' width='8' height='6'/>`)]) r.push(await err(()=>createImageBitmap(s)));
         r.push(await why(()=>createImageBitmap(t(''),0,0,0,1)), await why(()=>createImageBitmap(t(''),0,0,1,0)), await why(()=>createImageBitmap(t(''),{resizeWidth:0})));",
        &[
            BAD,
            BAD,
            BAD,
            BAD,
            BAD,
            "RangeError: The crop rect width is 0.",
            "RangeError: The crop rect height is 0.",
            "InvalidStateError: The options's resizeWidth or resizeHeight is 0.",
        ],
    );
}

/// Порядок проверок: прямоугольник, размер, пригодность источника. Ошибки — отклонения, а не
/// исключения, в том числе ошибки типов.
#[test]
fn bitmap_argument_errors() {
    both(
        "const c=pic(), closed=await createImageBitmap(c.canvas), gone=c.getImageData(0,0,1,1); closed.close(); structuredClone(gone.data.buffer,{transfer:[gone.data.buffer]});
         const call=(...a)=>createImageBitmap(...a);
         for (const a of [[closed,0,0,0,0],[closed,0,0,1,0],[closed,{resizeHeight:0}],[closed],[gone],[new OffscreenCanvas(0,1)],[new OffscreenCanvas(1,0)],[new OffscreenCanvas(1,1)]]) r.push(await why(()=>call(...a)));
         let sync='нет'; const kinds=[];
         try { for (const a of [[],[null],[{}],['x'],[c.canvas,0],[c.canvas,0,0,1],[c.canvas,{imageOrientation:'bad'}],[c.canvas,{resizeQuality:'best'}]]) { const p=call(...a); kinds.push(p.then(()=>'нет',e=>e.name)); } } catch(e) { sync=e.name; }
         r.push(sync, (await Promise.all(kinds)).join());",
        &[
            "RangeError: The crop rect width is 0.",
            "RangeError: The crop rect height is 0.",
            "InvalidStateError: The options's resizeWidth or resizeHeight is 0.",
            "InvalidStateError: The image source is not usable.",
            "InvalidStateError: The source data has been detached.",
            "InvalidStateError: The image source's width is 0.",
            "InvalidStateError: The image source's height is 0.",
            "InvalidStateError: The ImageBitmap could not be allocated.",
            "нет",
            "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError",
        ],
    );
}

/// WPT createImageBitmap-resolves-in-task.any.js: отказ виден до ближайшей микрозадачи, итог — нет;
/// Blob — после таймера чтения, то есть не раньше микрозадач.
#[test]
fn bitmap_promise_order() {
    both(
        "const c=pic(), b=await blob(c);
         for (const s of [c.canvas, c.getImageData(0,0,1,1), await createImageBitmap(c.canvas), b]) {
            const log=[], p=createImageBitmap(s).then(()=>log.push('итог')), q=createImageBitmap(s,0,0,0,1).catch(()=>log.push('отказ'));
            await Promise.resolve().then(()=>log.push('микрозадача')); await Promise.all([p,q]); r.push(log.join());
         }",
        &["отказ,микрозадача,итог"; 4],
    );
}

/// WPT createImageBitmap-premultiplyAlpha.html: допуск 2.
#[test]
fn bitmap_premultiply_alpha() {
    both(
        "const want=[64,128,255,128], c=off(4,4); c.fillStyle='rgba(64,128,255,'+128/255+')'; c.fillRect(0,0,4,4);
         const d=new ImageData(4,4); d.data.forEach((_,i)=>{ d.data[i]=want[i%4]; });
         for (const s of [c.canvas, d, await blob(c), await createImageBitmap(d,{premultiplyAlpha:'none'})])
            for (const premultiplyAlpha of ['none','premultiply','default'])
                for (const o of [{premultiplyAlpha},{premultiplyAlpha,imageOrientation:'flipY',resizeWidth:2,resizeHeight:2}]) {
                    const k=off(4,4); k.drawImage(await createImageBitmap(s,o),0,0);
                    const got=Array.from(k.getImageData(1,1,1,1).data); if(got.some((v,i)=>Math.abs(v-want[i])>2)) r.push(premultiplyAlpha+' '+got);
                }
         r.push('конец');",
        &["конец"],
    );
}

/// Поворот EXIF у `img` и Blob, `flipY`, вырезка, размер: случаи и ответы WPT
/// createImageBitmap-exif-orientation.html, картинка — своя.
#[test]
fn bitmap_exif() {
    exif_cases(&exif_jpeg());
}

fn exif_cases(file: &[u8]) {
    let want = [
        "320x160 200 020 002 000/211 121 112 111",
        "320x160 211 121 112 111/200 020 002 000",
        "160x160 020 002/121 112",
        "160x160 121 112/020 002",
        "160x80 200 020 002 000/211 121 112 111",
        "80x80 121 112/020 002",
        "80x40 121 112/020 002",
    ];
    window(
        &format!(
            "const b=new Blob([new Uint8Array({file:?})]), flip={{imageOrientation:'flipY'}};
             const near=v=>[0,128,255].findIndex(w=>Math.abs(v-w)<=1), at=(c,x,y)=>Array.from(c.getImageData(x,y,1,1).data).slice(0,3).map(near).join('');
             for (const s of [await img(await dataUrl(b)), b])
                for (const [cols,...a] of [[4],[4,flip],[2,80,0,160,160],[2,80,0,160,160,flip],[4,{{resizeWidth:160,resizeHeight:80}}],[2,80,0,160,160,{{...flip,resizeWidth:80,resizeHeight:80}}],[2,80,0,160,160,{{...flip,resizeWidth:80,resizeHeight:40}}]]) {{
                    const x=await createImageBitmap(s,...a), c=off(x.width,x.height), tw=x.width/cols, th=x.height/2; c.drawImage(x,0,0);
                    r.push(x.width+'x'+x.height+' '+[0,1].map(y=>Array.from({{length:cols}},(_,i)=>at(c,(i+.5)*tw,(y+.5)*th)).join(' ')).join('/'));
                }}"
        ),
        &[want, want].concat(),
    );
}

/// `ImageBitmap` помнит ориентацию источника, и несимметричная вырезка из него — как из самой картинки:
/// с противоположной стороны (Blink `ComputeSubsetParameters`, static_bitmap_image_transform.cc:111;
/// `TransformFromDefault` у ориентации 6 — не обратный поворот). Клон ориентацию сохраняет
/// (v8_script_value_serializer.cc:507). По исходнику Blink, в Chrome не сверено.
#[test]
fn bitmap_exif_repeated() {
    exif_repeated_cases(&exif_jpeg());
}

fn exif_repeated_cases(file: &[u8]) {
    let want = [
        "80x160 000/111",
        "80x160 000/111",
        "80x160 000/111",
        "80x160 111/000",
        "80x160 000/111",
        "320x160 211 121 112 111/200 020 002 000",
        "160x160 002 000/112 111",
        "80x160 000/111",
    ];
    window(
        &format!(
            "const b=new Blob([new Uint8Array({file:?})]), flip={{imageOrientation:'flipY'}}, left=[0,0,80,160];
             const near=v=>[0,128,255].findIndex(w=>Math.abs(v-w)<=1), at=(c,x,y)=>Array.from(c.getImageData(x,y,1,1).data).slice(0,3).map(near).join('');
             const see=x=>{{ const c=off(x.width,x.height), n=x.width/80; c.drawImage(x,0,0); r.push(x.width+'x'+x.height+' '+[40,120].map(y=>Array.from({{length:n}},(_,i)=>at(c,i*80+40,y)).join(' ')).join('/')); }};
             for (const s of [await img(await dataUrl(b)), b]) {{
                const one=await createImageBitmap(s), half=await createImageBitmap(s,0,0,160,160);
                see(await createImageBitmap(s,...left)); see(await createImageBitmap(one,...left)); see(await createImageBitmap(one,...left,{{premultiplyAlpha:'none'}}));
                see(await createImageBitmap(one,...left,flip)); see(await createImageBitmap(structuredClone(one),...left)); see(await createImageBitmap(one,flip));
                see(half); see(await createImageBitmap(half,...left));
             }}"
        ),
        &[want, want].concat(),
    );
}

/// `colorSpaceConversion` (WPT createImageBitmap-colorSpaceConversion.html, картинка — своя): `none` — числа
/// файла как есть, по умолчанию профиль применяется. Его цвета посчитаны по определениям: степень 2 →
/// линейный P3 → линейный sRGB (матрица из цветностей обоих пространств), обрезка до 0–1 → кривая
/// IEC 61966-2-1; второй квадрат — вне охвата sRGB.
#[test]
fn bitmap_color_space_conversion() {
    let file = [[200, 60, 60], [60, 200, 60], [60, 60, 200], [160, 120, 80]];
    color_cases(&p3_png(file), file, [[223, 50, 59], [0, 209, 28], [67, 67, 214], [176, 128, 81]], 2);
}

/// Середины четырёх квадратов `file` с `none` и по умолчанию.
fn color_cases(file: &[u8], none: [[u8; 3]; 4], default: [[u8; 3]; 4], tolerance: u8) {
    window(
        &format!(
            "const b=new Blob([new Uint8Array({file:?})]), colors={{none:{none:?},default:{default:?}}};
             for (const s of [await img(await dataUrl(b)), b]) for (const [colorSpaceConversion,want] of Object.entries(colors)) {{
                const x=await createImageBitmap(s,{{colorSpaceConversion}}), c=off(20,20); c.drawImage(x,0,0,20,20);
                const got=[[5,5],[15,5],[5,15],[15,15]].map(([x,y])=>[...c.getImageData(x,y,1,1).data]);
                r.push(got.every((p,i)=>[...want[i],255].every((v,k)=>Math.abs(v-p[k])<={tolerance}))||got.join(' '));
             }}"
        ),
        &["true", "true", "true", "true"],
    );
}

/// SVG без размеров — только с обеими сторонами; нулевой — ошибка; видео без данных непригодно.
#[test]
fn bitmap_element_errors() {
    window(
        "const svg=a=>img('data:image/svg+xml,'+encodeURIComponent(`<svg xmlns='http://www.w3.org/2000/svg' ${a}/>`)), bare=await img('/bare.svg');
         r.push(await bit(bare,{resizeWidth:2,resizeHeight:1}));
         for (const a of [[bare,{resizeWidth:2}],[await svg(`width='0' height='4'`)],[await svg(`width='4' height='0'`)],[document.createElement('video')],[document.createElement('canvas'),0,0,0,1]]) r.push(await why(()=>createImageBitmap(...a)));
         const c=document.createElement('canvas'); c.width=0; r.push(await why(()=>createImageBitmap(c)));",
        &[
            "RR",
            "InvalidStateError: The image element contains an SVG image without natural dimensions, and no resize options are specified.",
            "InvalidStateError: The image source's width is 0.",
            "InvalidStateError: The image source's height is 0.",
            "InvalidStateError: The image source is not usable.",
            "RangeError: The crop rect width is 0.",
            "InvalidStateError: The image source's width is 0.",
        ],
    );
}

// ---- createPattern ----

/// Интерфейс: имя, видимость, нет конструктора, длины методов.
#[test]
fn pattern_interface() {
    both(
        "const c=off(), p=c.createPattern(pic().canvas,'repeat'), d=Object.getOwnPropertyDescriptor(CanvasPattern.prototype,'setTransform');
         r.push(Object.prototype.toString.call(p), p instanceof CanvasPattern, c.createPattern.length, d.value.length, [d.enumerable,d.writable,d.configurable].join(),
            Object.getOwnPropertyNames(CanvasPattern.prototype).join(), (await err(()=>new CanvasPattern())), d.value.toString().replace(/\\s+/g,' '),
            await why(()=>d.value.call({})), String(p.setTransform()));",
        &[
            "[object CanvasPattern]",
            "true",
            "2",
            "0",
            "true,true,true",
            "setTransform,constructor",
            "TypeError: Failed to construct 'CanvasPattern': Illegal constructor",
            "function setTransform() { [native code] }",
            "TypeError: Illegal invocation",
            "undefined",
        ],
    );
}

/// Повтор: `''` и `null` — `repeat`; регистр, хвост, `undefined` — `SyntaxError` (WPT
/// 2d.pattern.repeat.*). Холст нулевой стороны отвергается до разбора повтора (Blink
/// `ToCanvasImageSource`, canvas_image_source_util.cc:65).
#[test]
fn pattern_arguments() {
    let bad = |t: &str| format!("SyntaxError: The provided type ('{t}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'.");
    let want = [bad("Repeat"), bad("repeat\\0"), bad("undefined"), bad("null"), bad("invalid")];
    let mut want: Vec<&str> = want.iter().map(String::as_str).collect();
    want.splice(0..0, ["true", "true", "true", "true", "true", "true"]);
    let zero = "InvalidStateError: The image argument is an OffscreenCanvas element with a width or height of 0.";
    want.extend([
        zero,
        zero,
        zero,
        zero,
        "TypeError,TypeError,TypeError,TypeError,TypeError",
        "InvalidStateError",
        "......",
    ]);
    both(
        "const c=off(3,2), s=pic().canvas, make=(a,b)=>c.createPattern(a,b);
         for (const t of ['',null,'repeat','no-repeat','repeat-x','repeat-y']) r.push(make(s,t) instanceof CanvasPattern);
         for (const t of ['Repeat','repeat\\0',undefined,'null','invalid']) r.push((await why(()=>make(s,t))).replace('\\0','\\\\0'));
         r.push(await why(()=>make(new OffscreenCanvas(0,1),'invalid')));
         for (const [w,h] of [[0,1],[1,0],[0,0]]) { const z=new OffscreenCanvas(w,h); z.getContext('2d'); r.push(await why(()=>make(z,''))); }
         const kinds=[]; for (const a of [[],[s],[null,''],[undefined,''],['x.png','']]) kinds.push((await err(()=>c.createPattern(...a))).split(':')[0]);
         const closed=await createImageBitmap(s); closed.close();
         r.push(kinds.join(), (await err(()=>make(closed,''))).split(':')[0]);
         c.fillStyle=make(new OffscreenCanvas(2,2),''); c.fillRect(0,0,3,2); r.push(show(c).replace('/',''));",
        &want,
    );
}

/// Заливка: повторы, сдвиг и матрица контекста, `setTransform`, альфа, снимок источника на момент
/// создания (WPT 2d.pattern.paint.*, 2d.pattern.modify.*, 2d.pattern.transform.*).
#[test]
fn pattern_painting() {
    both(
        "const fill=(t,f=()=>{},w=6,h=4)=>{ const c=off(w,h), p=c.createPattern(pic().canvas,t); c.imageSmoothingEnabled=false; c.fillStyle=p; f(c,p); c.fillRect(-20,-20,60,60); return show(c); };
         for (const t of ['repeat','no-repeat','repeat-x','repeat-y']) r.push(fill(t));
         r.push(fill('no-repeat',c=>c.translate(1,1)), fill('repeat',c=>c.translate(1,1)), fill('no-repeat',c=>c.scale(2,2),8,4));
         r.push(fill('no-repeat',(c,p)=>p.setTransform(new DOMMatrix([1,0,0,1,2,1]))), fill('no-repeat',(c,p)=>p.setTransform({a:2,d:2}),8,4));
         r.push(fill('no-repeat',(c,p)=>{ p.setTransform({e:3}); p.setTransform(); }), fill('no-repeat',(c,p)=>p.setTransform({a:Infinity})), fill('no-repeat',(c,p)=>p.setTransform({e:NaN,f:NaN})));
         const c=off(4,2), p=c.createPattern(pic().canvas,'');
         p.setTransform({e:NaN}); c.fillStyle=p; c.fillRect(0,0,4,2); r.push(show(c));
         r.push(await why(()=>p.setTransform({a:1,m11:2})));
         const s=pic(), q=c.createPattern(s.canvas,''); s.fillStyle='red'; s.fillRect(0,0,4,2); c.fillStyle=q; c.fillRect(0,0,4,2); r.push(show(c));
         for (const src of [await createImageBitmap(pic().canvas), pic().canvas]) { c.clearRect(0,0,4,2); c.fillStyle=c.createPattern(src,''); if(src.close) src.close(); c.fillRect(0,0,4,2); r.push(show(c)); }
         c.clearRect(0,0,4,2); c.globalAlpha=0; c.fillRect(0,0,4,2); r.push(show(c));",
        &[
            "RRGGRR/BBWWBB/RRGGRR/BBWWBB",
            "RRGG../BBWW../....../......",
            "RRGGRR/BBWWBB/....../......",
            "RRGG../BBWW../RRGG../BBWW..",
            "....../.RRGG./.BBWW./......",
            "WBBWWB/GRRGGR/WBBWWB/GRRGGR",
            "RRRRGGGG/RRRRGGGG/BBBBWWWW/BBBBWWWW",
            "....../..RRGG/..BBWW/......",
            "RRRRGGGG/RRRRGGGG/BBBBWWWW/BBBBWWWW",
            "RRGG../BBWW../....../......",
            // Масштаб — предел `f32` (`AffineTransform::ToSkMatrix`): обратная матрица есть, виден столбец 0.
            // По исходнику Blink, в Chrome не сверено.
            "RRRRRR/BBBBBB/....../......",
            // `NaN` — 0 (`ClampToWithNaNTo0`, affine_transform.h:198); в Chrome не сверено.
            "RRGG../BBWW../....../......",
            "RRGG/BBWW",
            "TypeError: Property mismatch on matrix initialization.",
            "RRGG/BBWW",
            "RRGG/BBWW",
            "RRGG/BBWW",
            "..../....",
        ],
    );
}

/// `fillStyle` и `strokeStyle` отдают тот же объект, `save`/`restore` и `reset` — прежний и чёрный;
/// `setTransform` после присвоения действует на следующее рисование.
#[test]
fn pattern_as_style() {
    both(
        "const c=off(4,2), p=c.createPattern(pic().canvas,'no-repeat'), g=c.createLinearGradient(0,0,1,1);
         c.fillStyle=p; c.strokeStyle=p; r.push(c.fillStyle===p, c.strokeStyle===p);
         c.save(); c.fillStyle=g; r.push(c.fillStyle===g); c.restore(); r.push(c.fillStyle===p);
         c.fillStyle='нет такого'; r.push(c.fillStyle===p);
         c.fillRect(0,0,4,1); p.setTransform({f:1}); c.fillRect(0,1,4,1); r.push(show(c));
         const other=off(4,2); p.setTransform(); other.fillStyle=p; other.fillRect(0,0,4,2); r.push(show(other));
         c.reset(); r.push(c.fillStyle, c.strokeStyle);",
        &["true", "true", "true", "true", "true", "RRGG/RRGG", "RRGG/BBWW", "#000000", "#000000"],
    );
}

/// Обводка и текст рисуются узором: цвета только из него, координаты — холста. Нулевой прямоугольник
/// до рисования не доходит (`ValidateRectForCanvas`, canvas_2d_recorder_context.cc:1724, 1787): `copy` холст
/// не очищает.
#[test]
fn pattern_stroke_and_text() {
    both(
        "const c=off(6,4), p=c.createPattern(pic().canvas,'repeat');
         c.strokeStyle=p; c.lineWidth=2; c.strokeRect(3,2,0,0); r.push(show(c)); c.strokeRect(1,1,4,2); r.push(show(c));
         c.globalCompositeOperation='copy'; c.lineJoin='round'; c.strokeRect(3,2,0,0); r.push(show(c)); c.fillRect(3,2,0,0); r.push(show(c));
         const colors=d=>{ const s=new Set(); for(let i=0;i<d.length;i+=4) if(d[i+3]===255) s.add(d.slice(i,i+3).join()); return [...s].sort().join(' '); };
         for (const m of ['fillText','strokeText']) { const t=off(80,40), h=off(80,2); h.fillStyle='red'; h.fillRect(0,0,80,1); h.fillStyle='blue'; h.fillRect(0,1,80,1);
            t.font='bold 36px Arial'; t.fillStyle=t.strokeStyle=t.createPattern(h.canvas,''); t.lineWidth=4; t[m]('HH',4,34); r.push(colors(t.getImageData(0,0,80,40).data)); }",
        &[
            "....../....../....../......",
            "RRGGRR/BBWWBB/RRGGRR/BBWWBB",
            "RRGGRR/BBWWBB/RRGGRR/BBWWBB",
            "RRGGRR/BBWWBB/RRGGRR/BBWWBB",
            "0,0,255 255,0,0",
            "0,0,255 255,0,0",
        ],
    );
}

/// `img`: не загружена, без `src`, нулевая — `null`; с ошибкой — исключение (WPT 2d.pattern.image.*);
/// SVG без размеров — размер холста; холст без контекста — прозрачный узор.
#[test]
fn pattern_image_states() {
    window(
        &format!(
            "const c=cnv(4,2), make=i=>c.createPattern(i,'repeat'), fill=i=>{{ c.clearRect(0,0,4,2); c.fillStyle=make(i); c.fillRect(0,0,4,2); return show(c); }};
             const bad=new Image(), e=ev(bad,'onerror','onload'); bad.src='/none.png'; await e;
             const wait=new Image(); wait.src='/i.png';
             r.push(make(wait), make(new Image()), await why(()=>make(bad)));
             for (const a of [`width='0' height='4'`,`width='4' height='0'`]) r.push(make(await img('data:image/svg+xml,'+encodeURIComponent(`<svg xmlns='http://www.w3.org/2000/svg' ${{a}}/>`))));
             const gone=await img('{PNG_DATA}'); gone.removeAttribute('src'); r.push(make(gone), make(document.createElement('video')) instanceof CanvasPattern);
             r.push(fill(await img('/i.svg')), fill(await img('/bare.svg')), fill(document.createElement('canvas')));
             c.clearRect(0,0,4,2); c.fillStyle=make(await img('{PNG_DATA}')); c.fillRect(0,0,4,2); r.push(px(c,3,1));
             const z=document.createElement('canvas'); z.width=0; r.push(await why(()=>make(z)));
             const u=document.createElement('canvas'); u.getContext('bitmaprenderer'); r.push(fill(u));"
        ),
        &[
            "",
            "",
            "InvalidStateError: Source image is in the 'broken' state.",
            "",
            "",
            "",
            "true",
            "RRRR/RRRR",
            "RRRR/RRRR",
            "..../....",
            "0,128,255,255",
            // canvas_image_source_util.cc:37.
            "InvalidStateError: The image argument is a canvas element with a width or height of 0.",
            "..../....",
        ],
    );
}

/// Узор из чужой картинки пачкает холст при присвоении стиля, а не при создании
/// (canvas_2d_recorder_context.cc:963, 1083); ответ с CORS — нет. Отметка идёт через холст и `ImageBitmap`.
#[test]
fn pattern_taint() {
    window(
        "const i=await img('https://b.test/i.png'), ok=await img('https://b.test/i.png',1), d=await dirty(), b=await createImageBitmap(i);
         for (const key of ['fillStyle','strokeStyle']) for (const s of [i,d.canvas,b,ok]) {
            const c=cnv(), o=off(), p=c.createPattern(s,''); const before=px(c); c[key]=p; o[key]=p; r.push([before,px(c),px(o)].join(' ')); }",
        &[
            "0,0,0,0 SecurityError SecurityError",
            "0,0,0,0 SecurityError SecurityError",
            "0,0,0,0 SecurityError SecurityError",
            "0,0,0,0 0,0,0,0 0,0,0,0",
            "0,0,0,0 SecurityError SecurityError",
            "0,0,0,0 SecurityError SecurityError",
            "0,0,0,0 SecurityError SecurityError",
            "0,0,0,0 0,0,0,0 0,0,0,0",
        ],
    );
}

/// Тело на профиле с картой (растр canvas — Graphite, WebGL есть). `scene` — холст WebGL 4×2, строки сверху
/// вниз `RRGG/BBWW`, и его контекст.
fn card(body: &str, want: &[&str]) {
    angle();
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref-nvidia-graphite.json");
    let scene = "const scene=()=>{ const c=document.createElement('canvas'); c.width=4; c.height=2; const g=c.getContext('webgl'); g.enable(g.SCISSOR_TEST);
          for (const [x,y,...k] of [[0,1,1,0,0],[2,1,0,1,0],[0,0,0,0,1],[2,0,1,1,1]]) { g.scissor(x,y,2,1); g.clearColor(...k,1); g.clear(g.COLOR_BUFFER_BIT); } return [c,g]; };
         const lost=()=>{ const [c,g]=scene(); g.getExtension('WEBGL_lose_context').loseContext(); return c; };";
    check_with(untra_profile::load(text).expect("пример профиля"), &format!("{HELP} {scene} {body}"), want);
}

/// Холст WebGL — источник `createImageBitmap` и `createPattern`: буфер рисования строками сверху вниз на момент
/// вызова; потерянный контекст — прозрачная картинка размера холста.
#[test]
fn webgl_canvas_sources() {
    card(
        "const tile=s=>{ const c=off(6,3); c.imageSmoothingEnabled=false; c.fillStyle=c.createPattern(s,''); c.fillRect(0,0,6,3); return show(c); };
         r.push(await bit(scene()[0]), await bit(scene()[0],1,0,2,2), await bit(scene()[0],{imageOrientation:'flipY'}), await bit(lost()));
         r.push(tile(scene()[0]), tile(await createImageBitmap(scene()[0])), tile(lost()));
         const [s,g]=scene(), c=off(4,2), p=c.createPattern(s,''), b=createImageBitmap(s);
         g.disable(g.SCISSOR_TEST); g.clearColor(1,0,0,1); g.clear(g.COLOR_BUFFER_BIT);
         c.imageSmoothingEnabled=false; c.fillStyle=p; c.fillRect(0,0,4,2); r.push(show(c), show(await b));",
        &[
            "RRGG/BBWW",
            "RG/BW",
            "BBWW/RRGG",
            "..../....",
            "RRGGRR/BBWWBB/RRGGRR",
            "RRGGRR/BBWWBB/RRGGRR",
            "....../....../......",
            "RRGG/BBWW",
            "RRGG/BBWW",
        ],
    );
}

/// `fillRect` узором, чья картинка не на GPU, отключает ускорение холста до рисования
/// (canvas_2d_recorder_context.cc:1741). Снимок живого контекста WebGL при композиции на GPU — текстура
/// (webgl_rendering_context_base.cc:2206), как у ускоренного холста 2D; прозрачная картинка потерянного и холст
/// `willReadFrequently` — нет. Заливка мимо холста пикселей не меняет; откат виден первым же чтением: unpremul
/// на CPU, а не шейдером карты (`canvas_readback`).
#[test]
fn pattern_keeps_acceleration() {
    card(
        "const size=128, read=x=>x.getImageData(0,0,size,size).data.join();
         const bars=()=>{ const x=cnv(size,size); for (let i=0;i<size;i++) { x.fillStyle=`rgba(200,${i*2},90,${(i+1)/129})`; x.fillRect(i,0,1,size); } return x; };
         const x=bars(), gpu=read(x), cpu=read(x); r.push(gpu!==cpu);
         const seen=s=>{ const x=bars(); x.fillStyle=x.createPattern(s,''); x.fillRect(500,500,1,1); const v=read(x); return v===gpu?'GPU':v===cpu?'CPU':'?'; };
         const plain=a=>{ const c=document.createElement('canvas'), x=c.getContext('2d',a); x.fillRect(0,0,1,1); return c; };
         r.push(seen(scene()[0]), seen(lost()), seen(plain()), seen(plain({willReadFrequently:true})));",
        &["true", "GPU", "CPU", "GPU", "CPU"],
    );
}
