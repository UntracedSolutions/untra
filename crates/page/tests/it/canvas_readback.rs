#![forbid(unsafe_code)]
//! Откат ускоренного холста на CPU после чтений (Blink `BaseRenderingContext2D::getImageData`,
//! base_rendering_context_2d.cc:810-825): со 2-го `getImageData` при незаданном `willReadFrequently`
//! ускорение отключается до чтения; `willReadFrequently: true` — CPU с создания; `false` и
//! `desynchronized` — отката нет. Различие GPU и CPU видно в unpremul чтения от 64×64 по правилу
//! класса `readback_rcp_down_1ulp`.

use std::sync::Arc;
use untra_page::{Evaluated, LoadOptions, Page};
use untra_profile::types::{CanvasBackend, GpuClass};

fn class(rules: bool) -> GpuClass {
    GpuClass {
        name: "nvidia-graphite".into(),
        backend: CanvasBackend::Graphite,
        unorm_write_truncate_12: rules,
        blend_input_unorm8: rules,
        filter_fraction_8bit: rules,
        readback_rcp_down_1ulp: rules,
        msaa_resolve_half_down: rules,
    }
}

fn run(gpu: Option<GpuClass>, script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.gpu_class = gpu;
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка");
    match p.evaluate_json(script, true).expect("сценарий") {
        Evaluated::Json(j) => j,
        other => panic!("не JSON: {other:?}"),
    }
}

/// Холст 128×128 с полосами разной полупрозрачности; три чтения подряд целиком: [1==2, 2==3].
fn reads(attrs: &str) -> String {
    format!(
        r#"(()=>{{
const c=document.createElement('canvas'); c.width=128; c.height=128;
const x=c.getContext('2d'{attrs});
for(let i=0;i<128;i++){{ x.fillStyle='rgba(200,'+(i*2)+',90,'+((i+1)/129)+')'; x.fillRect(i,0,1,128); }}
const r=()=>Array.from(x.getImageData(0,0,128,128).data).join();
const a=r(), b=r(), d=r();
return JSON.stringify([a===b, b===d]);
}})()"#
    )
}

fn out(v: &str) -> String {
    format!("\"{}\"", v.replace('"', "\\\""))
}

#[test]
fn second_read_of_accelerated_canvas_differs_from_first() {
    // Первое чтение — unpremul шейдером Graphite, второе — уже CPU после отката; третье = второе.
    assert_eq!(run(Some(class(true)), &reads("")), out("[false,true]"));
    assert_eq!(run(Some(class(true)), &reads(",{willReadFrequently:undefined}")), out("[false,true]"));
}

#[test]
fn cpu_profile_reads_are_equal() {
    assert_eq!(run(None, &reads("")), out("[true,true]"));
}

#[test]
fn will_read_frequently_true_is_cpu_from_creation() {
    assert_eq!(run(Some(class(true)), &reads(",{willReadFrequently:true}")), out("[true,true]"));
}

#[test]
fn will_read_frequently_false_and_desynchronized_never_fall_back() {
    assert_eq!(run(Some(class(true)), &reads(",{willReadFrequently:false}")), out("[true,true]"));
    assert_eq!(run(Some(class(true)), &reads(",{desynchronized:true}")), out("[true,true]"));
}

/// Общие помощники сцен: фон непрозрачный, поэтому unpremul чтения GPU и CPU совпадают и
/// различаются только пиксели рисования (дизеринг градиента, края MSAA, правила класса).
const HELPERS: &str = r#"
const mk=(n,attrs)=>{const c=document.createElement('canvas');c.width=n;c.height=n;return [c,c.getContext('2d',attrs)];};
const draw=(x,n)=>{
 x.fillStyle='#fff'; x.fillRect(0,0,n,n);
 const g=x.createLinearGradient(0,0,n,n/3); g.addColorStop(0,'rgba(200,20,90,0.7)'); g.addColorStop(1,'rgba(10,160,220,0.4)');
 x.fillStyle=g; x.fillRect(0,0,n,n);
 x.beginPath(); x.arc(n/2,n/2,n/3,0,6.2832); x.fillStyle='rgba(30,200,60,0.5)'; x.fill();
 x.lineWidth=3; x.strokeStyle='rgba(0,0,0,0.6)'; x.stroke();
};
const rd=(x,n)=>Array.from(x.getImageData(0,0,n,n).data).join();
// Подложку создаёт рисование, не чтение: сначала рисунок (GPU), затем два чтения — откат на CPU.
const warm=x=>{x.fillRect(0,0,1,1); x.getImageData(0,0,1,1); x.getImageData(0,0,1,1);};
// Ускоренный холст: рисунок, 1 чтение, рисование, чтение (2-е — откат); GPU-рисование, чтение на CPU.
const gpuDrawn=n=>{const [c,x]=mk(n); x.fillRect(0,0,1,1); x.getImageData(0,0,1,1); draw(x,n); return rd(x,n);};
// Холст CPU с создания.
const cpuDrawn=n=>{const [c,x]=mk(n,{willReadFrequently:true}); draw(x,n); return rd(x,n);};
"#;

fn scene(body: &str) -> String {
    format!("(()=>{{{HELPERS}\n{body}\n}})()")
}

#[test]
fn drawing_before_fallback_is_finished_by_gpu_rules() {
    // Рисование после 1-го чтения ещё в открытом проходе Graphite: откат (2-е чтение) сначала
    // закрывает проход (`GetImage()` в `DropAndRecreateExistingBacking`), как чтение без отката.
    let s = scene(
        "const a=gpuDrawn(128); const [c,x]=mk(128); draw(x,128); const b=rd(x,128); \
         const w=cpuDrawn(128); return JSON.stringify([a===b, a!==w]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,true]"));
}

#[test]
fn resize_to_other_size_returns_to_gpu() {
    // После отката смена размера на другой: подложка заново и снова GPU; счётчик чтений остаётся,
    // поэтому рисование — GPU, а чтение — после отката (как `gpuDrawn`); не как CPU с создания.
    let s = scene(
        "const [c,x]=mk(128); warm(x); c.width=96; draw(x,96); const r=rd(x,96); \
         return JSON.stringify([r===gpuDrawn(96), r!==cpuDrawn(96)]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,true]"));
}

#[test]
fn reset_with_same_size_keeps_cpu() {
    // Тот же размер — подложка прежняя (html_canvas_element.cc:891), CPU остаётся: рисование CPU.
    let s = scene(
        "const [c,x]=mk(128); warm(x); c.width=128; draw(x,128); const r=rd(x,128); \
         return JSON.stringify([r===cpuDrawn(128), r!==gpuDrawn(128)]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,true]"));
}

#[test]
fn reads_before_any_drawing_are_not_counted() {
    // Подложки ещё нет, подсказка `kPreferCPU`: `Is2DCanvasAccelerated` ложно, чтения пустого
    // холста не считаются; рисование после них — GPU, 1-е чтение с подложкой откат не вызывает.
    let s = scene(
        "const [c,x]=mk(128); x.getImageData(0,0,1,1); x.getImageData(0,0,1,1); x.getImageData(0,0,1,1); \
         draw(x,128); const r=rd(x,128); return JSON.stringify([r===gpuDrawn(128), r!==cpuDrawn(128)]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,true]"));
}

#[test]
fn resize_before_drawing_keeps_hint_and_counts_reads() {
    // Одно чтение с подложкой, смена размера: подложки нет, подсказка GPU осталась, чтение
    // считается (2-е — откат снимает подсказку, подложки нет); рисование создаёт GPU-подложку.
    let s = scene(
        "const [c,x]=mk(128); x.fillRect(0,0,1,1); x.getImageData(0,0,1,1); c.width=96; \
         x.getImageData(0,0,1,1); draw(x,96); const r=rd(x,96); \
         return JSON.stringify([r===gpuDrawn(96), r!==cpuDrawn(96)]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,true]"));
}

#[test]
fn reads_after_fallback_and_resize_before_drawing_are_not_counted() {
    // После отката подсказка `kPreferCPU`; смена размера подложку сбрасывает, подсказка прежняя —
    // чтения пустого холста не считаются, рисование снова GPU (`InitializeBacking`).
    let s = scene(
        "const [c,x]=mk(128); warm(x); c.width=96; x.getImageData(0,0,1,1); x.getImageData(0,0,1,1); \
         draw(x,96); const r=rd(x,96); return JSON.stringify([r===gpuDrawn(96), r!==cpuDrawn(96)]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,true]"));
}

/// `fillRect` узором из картинки, которой нет на GPU, отключает ускорение до рисования
/// (canvas_2d_recorder_context.cc:1741): дальше холст рисует как CPU. Узор из ускоренного холста и нулевой
/// прямоугольник (`ValidateRectForCanvas`) — нет.
#[test]
fn fill_rect_with_cpu_pattern_falls_back() {
    let s = scene(
        "const look=(src,attrs,n=1)=>{const [c,x]=mk(128,attrs); x.fillStyle=x.createPattern(src,''); x.fillRect(0,0,n,n); draw(x,128); return rd(x,128);}; \
         const src=attrs=>{const [c,x]=mk(4,attrs); x.fillStyle='#fff'; x.fillRect(0,0,4,4); return c;}; \
         const cpu=src({willReadFrequently:true}), gpu=src(), w=look(cpu,{willReadFrequently:true}); \
         return JSON.stringify([look(cpu)===w, look(gpu)===w, look(cpu,undefined,0)===w]);",
    );
    assert_eq!(run(Some(class(true)), &s), out("[true,false,false]"));
}
