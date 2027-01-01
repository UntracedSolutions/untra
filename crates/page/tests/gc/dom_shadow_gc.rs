//! Теневые деревья: хозяин и корень ссылаются друг на друга (`ShadowLinks`), слоты держат
//! ручные назначения и ожидающие `slotchange` (`SlotData`). Без ссылок страницы всё это
//! собирается; удержанный хозяин сохраняет свой корень.
#![forbid(unsafe_code)]

use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn shadow_host_and_root_are_collected() {
    let _serial = crate::serial();
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><div></div>", opts).expect("загрузка");
    p.run_until_idle(Default::default());
    p.collect_garbage_precise();
    let (nodes, links, slots) = (live_of("Node").0, live_of("ShadowLinks").0, live_of("SlotData").0);

    // Корни открытые, закрытые и с ручным назначением; хозяева в документе и вне его.
    assert_eq!(
        ev(
            &mut p,
            "for (let i = 0; i < 2000; i++) { \
               const h = document.createElement('div'); \
               const r = h.attachShadow({mode: i % 2 ? 'open' : 'closed', slotAssignment: i % 3 ? 'named' : 'manual'}); \
               r.innerHTML = '<slot name=a></slot><slot></slot><p>x</p>'; \
               h.innerHTML = '<span slot=a>a</span><b>b</b>'; \
               if (!(i % 3)) r.lastChild.previousSibling.assign(h.lastChild); \
               r.firstChild.assignedNodes(); \
               if (i % 4 === 0) { document.body.appendChild(h); h.remove(); } \
             } 0"
        ),
        "0"
    );
    p.run_until_idle(Default::default());
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert!(live_of("ShadowLinks").0 <= links + 2, "ShadowLinks: {} при базе {links}", live_of("ShadowLinks").0);
    assert!(live_of("SlotData").0 <= slots + 2, "SlotData: {} при базе {slots}", live_of("SlotData").0);
    assert!(live_of("Node").0 <= nodes + 20, "Node: {} при базе {nodes}", live_of("Node").0);

    // Удержанный хозяин держит корень (закрытый — тоже), корень — хозяина.
    ev(
        &mut p,
        "globalThis.h = document.createElement('div'); \
         globalThis.r = document.createElement('p').attachShadow({mode: 'closed'}); \
         h.attachShadow({mode: 'open'}).innerHTML = '<i>in</i>'; 0",
    );
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "[h.shadowRoot.innerHTML, h.shadowRoot.host === h, r.host.localName].join()"), "<i>in</i>,true,p");
}
