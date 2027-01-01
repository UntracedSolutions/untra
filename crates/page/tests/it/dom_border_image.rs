//! `border-image` из JS: сокращение в таблице и в атрибуте `style`, часть после `border` в
//! атрибуте (блок пишет её сокращением, стиль считается по тексту атрибута).

use std::sync::Arc;

use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

const HTML: &str = r#"<!DOCTYPE html><style>#sheet { border-image: url("data:,a") 30 / 7px / 2px round }</style>
<div id=sheet></div><div id=attr style='border-image: url("data:,a") 30 / 7px / 2px round'></div>
<div id=js></div><div id=parts></div><div id=bordered style="border: 5px solid red"></div><div id=plain></div>"#;

const SCRIPT: &str = r#"(() => {
const el = id => document.getElementById(id);
const parts = ['source', 'slice', 'width', 'outset', 'repeat'].map(p => 'border-image-' + p);
const computed = id => parts.map(p => getComputedStyle(el(id)).getPropertyValue(p)).join(' | ');
const value = 'url("data:,a") 30 / 7px / 2px round', url = 'url("data:,a")', bad = [];
const same = (name, got, want) => { if (got !== want) bad.push(name + ': ' + got + ' вместо ' + want); };
['url("data:,a")', '30', '7px', '2px', 'round'].forEach((v, i) => el('parts').style.setProperty(parts[i], v));
el('js').style.borderImage = value;
same('supports', CSS.supports('border-image', value), true);
for (const id of ['sheet', 'attr', 'js']) same(id, computed(id), computed('parts'));
for (const id of ['bordered', 'plain']) el(id).style.setProperty('border-image-source', url);
same('источник', getComputedStyle(el('plain')).borderImageSource, url);
same('после border', computed('bordered'), computed('plain'));
const text = el('bordered').getAttribute('style');
same('атрибут', text.includes(url), true);
el('bordered').setAttribute('style', text);
same('атрибут заново', computed('bordered'), computed('plain'));
same('style', el('bordered').style.borderImageSource, url);
return bad.join('\n');
})()"#;

/// Страница съёмки: значения на `t`, сочетания на `u` с таблицей `s`.
const CAPTURE: &str = r#"<!DOCTYPE html><html><head><style id=s></style></head><body>
<div id=t style="font-size:20px;color:rgb(1,2,3);--x:30 round;--w:7px"></div><div id=u></div>"#;

const CASES: &str = r#"rows => rows.map(([p, v]) => {
const t = document.getElementById('t');
const parts = /^(border-image|-webkit-mask-box-image)$/.test(p) ? ['', '-source', '-slice', '-width', '-outset', '-repeat'] : [''];
const all = d => parts.map(x => d.getPropertyValue(p + x));
t.style.setProperty(p, v);
const out = [p, v, CSS.supports(p, v) ? 1 : 0, ...all(t.style), ...all(getComputedStyle(t))];
t.style.removeProperty(p);
return out.join('\t');
}).join('\n')"#;

const SCENES: &str = r#"rows => rows.map(([where, base, p, v]) => {
const u = document.getElementById('u'), s = document.getElementById('s');
const props = ['border-image', 'border-image-source', 'border-image-slice', 'border-image-width', 'border-image-outset', 'border-image-repeat', '-webkit-border-image', 'border-top-width', 'border-left-width', '-webkit-mask-box-image', '-webkit-mask-box-image-source'];
u.removeAttribute('style'); s.textContent = '';
if (where === 'attr') u.setAttribute('style', base); else s.textContent = '#u {' + base + '}';
const before = getComputedStyle(u).borderImageSource;
u.style.setProperty(p, v);
const attr = u.getAttribute('style'), cs = () => props.map(n => getComputedStyle(u).getPropertyValue(n));
const first = cs();
if (attr !== null) { u.removeAttribute('style'); u.setAttribute('style', attr); }
return [where, base, p, v, before, attr, ...first].join('\t') + (cs().join() === first.join() ? '' : ' иначе после переустановки');
}).join('\n')"#;

fn load(html: &str) -> Page {
    // Без профиля у документа нет вычисленных стилей: `getComputedStyle` отдаёт пустые строки.
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

#[test]
fn border_image_reaches_computed_style() {
    assert_eq!(load(HTML).evaluate(SCRIPT).expect("сценарий"), "");
}

/// Те же сценарии, что в съёмке Chrome 157.0.8103.78 (CfT Linux), строка в строку:
/// `crates/css/tests/fixtures/border_image.tsv` и `border_image_scenes.tsv`.
#[test]
fn border_image_matches_chrome() {
    let mut p = load(CAPTURE);
    let mut bad = Vec::new();
    for (script, rows) in [
        (CASES, include_str!("../../../css/tests/fixtures/border_image.tsv")),
        (SCENES, include_str!("../../../css/tests/fixtures/border_image_scenes.tsv")),
    ] {
        let run = format!("({script})({rows:?}.trimEnd().split('\\n').map(r => r.split('\\t')))");
        let got = p.evaluate(&run).expect("сценарий");
        assert_eq!(got.lines().count(), rows.lines().count());
        bad.extend(got.lines().zip(rows.lines()).filter(|(g, w)| g != w).map(|(g, w)| format!("есть {g}\nнадо {w}")));
    }
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}
