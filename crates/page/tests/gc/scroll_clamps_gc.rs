//! Прижатые прокрутки, ждущие обновления отрисовки (`dom/src/node_offsets.rs`): снятые узлы список
//! не растят и порядка событий оставшихся не меняют.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page};

const HTML: &str = "<!DOCTYPE html><style>.b{width:100px;height:50px;overflow:auto}.b>p{height:900px}</style><body><script>\
    var log=[],box=t=>{let b=document.createElement('div');b.className='b';b.append(document.createElement('p'));document.body.append(b);\
    b.scrollTop=300;if(t)b.addEventListener('scroll',()=>log.push(t));return b},clamp=b=>{b.firstChild.style.height='0';return b.scrollTop};</script>";

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn removed_clamps_leave_no_places() {
    let _serial = crate::serial();
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = Arc::new(untra_profile::load(text).expect("пример профиля"));
    let mut told = Vec::new();
    for (removed, live) in [(0, 3), (60, 4)] {
        let opts = LoadOptions { virtual_time: true, profile: Some(profile.clone()), ..LoadOptions::DEFAULT };
        let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
        p.run_until_idle(Default::default());
        ev(&mut p, &format!("var l=[1,2,3,4].map(box),x=Array.from({{length:{removed}}},()=>box(0));0"));
        p.run_until_idle(Default::default());
        p.collect_garbage_precise();
        p.collect_garbage_precise();
        let base = live_of("Place").0;
        // Кадра между прижатиями и снятием нет: оставшиеся ждут его всё это время, `l[3]` — с середины снятия.
        let done = ev(&mut p, "log.length=0;clamp(l[2]);clamp(l[0]);x.forEach((b,i)=>{clamp(b);if(i==30)clamp(l[3]);b.remove()});clamp(l[1]);x=0");
        assert_eq!(done, "0");
        p.collect_garbage_precise();
        p.collect_garbage_precise();
        let places = live_of("Place").0 - base;
        assert!((live..=2 * live + 17).contains(&places), "снято {removed}: мест {places}");
        p.run_until_idle(Default::default());
        told.push(ev(&mut p, "log.join()"));
    }
    assert_eq!(told, ["3,1,2", "3,1,4,2"]);
}
