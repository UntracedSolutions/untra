//! Кэш живого `NodeList` (`collections.rs`, Blink `CollectionIndexCache`): обход вперёд и
//! назад, произвольный доступ и сброс после изменения дерева; `getElementsByName`.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

#[test]
fn live_node_list_cache() {
    let mut p = Page::load_with(b"<!DOCTYPE html><div id=p></div><i name=a></i>", LoadOptions::DEFAULT).expect("загрузка");
    let got = p
        .evaluate(
            "const p = document.getElementById('p'); const l = p.childNodes; const r = [];
             for (let i = 0; i < 5; i++) { const s = document.createElement('b'); s.id = 'n' + i; p.appendChild(s); }
             r.push(l.length, l[3].id, l[1].id, l[4].id, l[0].id, l[5]);
             p.removeChild(l[1]); r.push(l.length, l[1].id, l[3].id);
             p.insertBefore(document.createTextNode('t'), l[0]); r.push(l.length, l[0].nodeName, l[4].id, l.item(9));
             const back = []; for (let i = l.length - 1; i >= 0; i--) back.push(l[i].nodeName); r.push(back.join(''));
             const by = document.getElementsByName('a'); r.push(by.length);
             const x = document.createElement('i'); x.setAttribute('name', 'a'); document.body.appendChild(x);
             r.push(by.length, by[1] === x); r.join()",
        )
        .expect("сценарий");
    assert_eq!(got, "5,n3,n1,n4,n0,,4,n2,n4,5,#text,n4,,BBBB#text,1,2,true");
}
