#![forbid(unsafe_code)]
//! `ImageBitmapRenderingContext` (Blink `modules/canvas/imagebitmap`): `getContext('bitmaprenderer')`,
//! `transferFromImageBitmap` (отсоединение, `null` — прозрачный кадр размера холста,
//! `InvalidStateError` на отсоединённом), кадр как исходник `drawImage`/`toDataURL`.

use std::sync::Arc;
use untra_page::{Evaluated, LoadOptions, Page};

fn run(script: &str) -> String {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка");
    match p.evaluate_json(script, true).expect("сценарий") {
        Evaluated::Json(j) => j,
        other => panic!("не JSON: {other:?}"),
    }
}

#[test]
fn context_mode_and_canvas_backlink() {
    let out = run(
        r#"(()=>{
const c=document.createElement('canvas');
const r=c.getContext('bitmaprenderer');
const again=c.getContext('bitmaprenderer');
const two=c.getContext('2d');
const d=document.createElement('canvas'); d.getContext('2d');
return JSON.stringify({ok:r!==null, name:Object.prototype.toString.call(r), same:r===again, back:r.canvas===c,
 twoNull:two===null, after2d:d.getContext('bitmaprenderer')===null, opts:document.createElement('canvas').getContext('bitmaprenderer',{alpha:false})!==null,
 empty:c.toDataURL()==='data:,'});
})()"#,
    );
    assert_eq!(
        out,
        r#""{\"ok\":true,\"name\":\"[object ImageBitmapRenderingContext]\",\"same\":true,\"back\":true,\"twoNull\":true,\"after2d\":true,\"opts\":true,\"empty\":true}""#
    );
}

#[test]
fn transfer_shows_bitmap_pixels_and_detaches() {
    let out = run(
        r#"(async()=>{
const src=document.createElement('canvas'); src.width=4; src.height=3;
const s=src.getContext('2d'); s.fillStyle='#ff0000'; s.fillRect(0,0,4,3); s.fillStyle='#0000ff'; s.fillRect(2,0,2,3);
const bm=await createImageBitmap(src);
const before=[bm.width,bm.height];
const c=document.createElement('canvas'); c.width=10; c.height=6;
const r=c.getContext('bitmaprenderer');
r.transferFromImageBitmap(bm);
const after=[bm.width,bm.height];
let err='';
try{ r.transferFromImageBitmap(bm); }catch(e){ err=e.name+':'+(e instanceof DOMException); }
const dst=document.createElement('canvas'); dst.width=4; dst.height=3;
const d=dst.getContext('2d'); d.drawImage(c,0,0);
const px=(x)=>Array.from(d.getImageData(x,1,1,1).data).join(',');
const png=c.toDataURL().startsWith('data:image/png;base64,');
return JSON.stringify({before,after,err,left:px(0),right:px(3),png});
})()"#,
    );
    assert_eq!(
        out,
        r#""{\"before\":[4,3],\"after\":[0,0],\"err\":\"InvalidStateError:true\",\"left\":\"255,0,0,255\",\"right\":\"0,0,255,255\",\"png\":true}""#
    );
}

#[test]
fn null_transfer_is_transparent_frame_of_canvas_size() {
    let out = run(
        r#"(async()=>{
const src=document.createElement('canvas'); src.width=2; src.height=2;
const s=src.getContext('2d'); s.fillStyle='#00ff00'; s.fillRect(0,0,2,2);
const bm=await createImageBitmap(src);
const c=document.createElement('canvas'); c.width=10; c.height=6;
const r=c.getContext('bitmaprenderer');
r.transferFromImageBitmap(bm);
r.transferFromImageBitmap(null);
const dst=document.createElement('canvas'); dst.width=10; dst.height=6;
const d=dst.getContext('2d'); d.fillStyle='#808080'; d.fillRect(0,0,10,6);
d.drawImage(c,0,0);
const a=Array.from(d.getImageData(0,0,1,1).data).join(',');
const b=Array.from(d.getImageData(9,5,1,1).data).join(',');
const png=c.toDataURL();
return JSON.stringify({a,b,png:png.startsWith('data:image/png;base64,'),closed:bm.width});
})()"#,
    );
    assert_eq!(out, r#""{\"a\":\"128,128,128,255\",\"b\":\"128,128,128,255\",\"png\":true,\"closed\":0}""#);
}

#[test]
fn draw_image_canvas_crop_and_scale() {
    let out = run(
        r#"(()=>{
const src=document.createElement('canvas'); src.width=4; src.height=4;
const s=src.getContext('2d'); s.fillStyle='#ff0000'; s.fillRect(0,0,4,4); s.fillStyle='#00ff00'; s.fillRect(2,2,2,2);
const d=document.createElement('canvas'); d.width=8; d.height=8; const x=d.getContext('2d');
x.drawImage(src,2,2,2,2,0,0,8,8);
const p=(a,b)=>Array.from(x.getImageData(a,b,1,1).data).join(',');
let zero='';
try{ const z=document.createElement('canvas'); z.width=0; x.drawImage(z,0,0); }catch(e){ zero=e.name; }
return JSON.stringify({c:p(4,4),corner:p(0,7),zero});
})()"#,
    );
    assert_eq!(out, r#""{\"c\":\"0,255,0,255\",\"corner\":\"0,255,0,255\",\"zero\":\"InvalidStateError\"}""#);
}

#[test]
fn create_image_bitmap_from_image_data_with_crop() {
    let out = run(
        r#"(async()=>{
const id=new ImageData(new Uint8ClampedArray([1,2,3,255, 4,5,6,255]),2,1);
const bm=await createImageBitmap(id,1,0,1,1);
const c=document.createElement('canvas'); c.width=1; c.height=1; const r=c.getContext('bitmaprenderer');
r.transferFromImageBitmap(bm);
const d=document.createElement('canvas'); d.width=1; d.height=1; const x=d.getContext('2d'); x.drawImage(c,0,0);
let range='';
try{ await createImageBitmap(id,0,0,0,1); }catch(e){ range=e.name; }
return JSON.stringify({size:[bm.width,bm.height],px:Array.from(x.getImageData(0,0,1,1).data).join(','),range});
})()"#,
    );
    assert_eq!(out, r#""{\"size\":[0,0],\"px\":\"4,5,6,255\",\"range\":\"RangeError\"}""#);
}

#[test]
fn create_image_bitmap_of_unfed_bitmaprenderer_canvas_is_transparent_canvas_size() {
    let out = run(
        r#"(async()=>{
const c=document.createElement('canvas'); c.width=10; c.height=7; c.getContext('bitmaprenderer');
const bm=await createImageBitmap(c);
const d=document.createElement('canvas'); d.width=10; d.height=7; const x=d.getContext('2d'); x.drawImage(c,0,0);
return JSON.stringify({size:[bm.width,bm.height],px:Array.from(x.getImageData(5,5,1,1).data).join(',')});
})()"#,
    );
    assert_eq!(out, r#""{\"size\":[10,7],\"px\":\"0,0,0,0\"}""#);
}

#[test]
fn zero_size_canvas_any_context_and_null_on_empty_keeps_frame() {
    let out = run(
        r#"(async()=>{
const e=(f)=>{try{f();return ''}catch(x){return x.name}};
const z=document.createElement('canvas'); z.width=0; z.getContext('bitmaprenderer');
const d=document.createElement('canvas').getContext('2d');
const dz=e(()=>d.drawImage(z,0,0));
let cz=''; try{ await createImageBitmap(z); }catch(x){ cz=x.name; }
const src=document.createElement('canvas'); src.width=2; src.height=2; src.getContext('2d').fillRect(0,0,2,2);
const c=document.createElement('canvas'); c.width=2; c.height=2; const r=c.getContext('bitmaprenderer');
r.transferFromImageBitmap(await createImageBitmap(src));
c.width=0; r.transferFromImageBitmap(null);
c.width=2; 
const url=z.toDataURL();
let img='';
try{ await createImageBitmap(new Image()); }catch(x){ img=x.name+':'+x.message; }
return JSON.stringify({dz,cz,url,img,kept:c.toDataURL().startsWith('data:image/png')});
})()"#,
    );
    assert_eq!(
        out,
        r#""{\"dz\":\"InvalidStateError\",\"cz\":\"InvalidStateError\",\"url\":\"data:,\",\"img\":\"InvalidStateError:Failed to execute 'createImageBitmap' on 'Window': The image source is not usable.\",\"kept\":true}""#
    );
}
