//! Кэш имён формы: посторонние мутации его не сбрасывают, а всё, от чего зависит состав полей, —
//! сбрасывает (Blink `ListedElements`, `UpdateIdNameCache`).
#![forbid(unsafe_code)]

use untra_dom::{form_name_steps_for_testing, form_walks_for_testing};
use untra_page::{LoadOptions, Page};

/// Каждая строка: имя прочитано до мутации (кэш собран), затем мутация и чтение снова.
#[test]
fn names_follow_every_relevant_mutation() {
    let html = "<!DOCTYPE html><body><div id=t></div><form id=f><input name=a><p></p></form><form id=g></form><div id=h></div><script>\
        var R = []; const $ = i => document.getElementById(i), f = $('f'), g = $('g'), p = f.querySelector('p');\
        const el = (n, a) => { const e = document.createElement(n); for (const k in a) e.setAttribute(k, a[k]); return e; };\
        const see = (k, o, n, m) => { const was = o[n]; m(); R.push(k + ':' + (was ? 1 : 0) + (o[n] ? 1 : 0)); };\
        const b = el('input', {name: 'b'});\
        see('insert', f, 'b', () => p.append(b));\
        see('rename', f, 'c', () => { b.name = 'c'; });\
        see('id', f, 'd', () => { b.id = 'd'; });\
        see('remove', f, 'a', () => f.querySelector('input').remove());\
        see('image type', f, 'elements', () => {}); const n = f.elements.length; b.type = 'image'; R.push('type:' + n + f.elements.length); b.type = 'text';\
        const deep = el('div'); let c = deep; for (let i = 0; i < 100; i++) { const d = el('div'); c.append(d); c = d; } c.append(el('input', {name: 'deep'}));\
        see('deep', f, 'deep', () => p.append(deep)); see('deep removed', f.elements, 'deep', () => deep.remove());\
        const w = el('input', {name: 'w'}); $('h').append(w);\
        see('form attr', g, 'w', () => w.setAttribute('form', 'g'));\
        see('owner id', g.elements, 'w', () => { g.id = 'g2'; }); see('owner id back', g, 'w', () => { g.id = 'g'; });\
        const first = el('div', {}); $('t').append(first);\
        see('earlier id', g.elements, 'w', () => { first.id = 'g'; }); see('earlier removed', g, 'w', () => first.remove());\
        see('earlier inserted', g.elements, 'w', () => $('t').append(first)); first.remove();\
        see('img', f, 'pic', () => f.append(el('img', {name: 'pic'})));\
        const x = el('x-face', {name: 'face'}); f.append(x);\
        see('upgrade', f, 'face', () => customElements.define('x-face', class extends HTMLElement { static formAssociated = true; }));\
        </script>";
    let mut p = Page::load_with(html.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    assert_eq!(
        p.evaluate("R.join()").expect("итоги"),
        "insert:01,rename:01,id:01,remove:10,image type:11,type:10,deep:01,deep removed:10,form attr:01,owner id:10,\
         owner id back:01,earlier id:10,earlier removed:01,earlier inserted:10,img:01,upgrade:01"
    );
}

/// Форма, чьё дерево уже обойдено, видит поле вне неё, как только у того появился атрибут `form`.
#[test]
fn field_outside_joins_after_the_first_read() {
    for join in [
        "const w = document.createElement('input'); w.name = 'w'; w.setAttribute('form', 'g'); h.append(w)",
        "h.innerHTML = '<p><input name=w form=g></p>'",
        "h.firstChild.setAttribute('form', 'g')",
    ] {
        let html = format!(
            "<!DOCTYPE html><body><form id=g><input name=a></form><div id=h><input name=w></div><script>\
             const g = document.getElementById('g'), h = document.getElementById('h'), R = [];\
             R.push(!!g.w, !!g.a); g.append(document.createElement('input')); R.push(!!g.w, !!g.a); {join};\
             R.push(!!g.w, !!g.a);</script>"
        );
        let mut p = Page::load_with(html.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
        assert_eq!(p.evaluate("R.join()").expect("итоги"), "false,true,false,true,true,true", "{join}");
        drop(p);
    }
}

/// Второй тег `<body>` дописывает `id` уже стоящему: `body` раньше формы, и поле теряет владельца.
#[test]
fn merged_body_id_takes_the_owner() {
    let html = "<!DOCTYPE html><body><form id=g></form><input name=w form=g>\
        <script>const g = document.querySelector('form'), R = [!!g.w, g.length]</script>\
        <body id=g><script>R.push(document.body.id, !!g.w, g.length)</script>";
    let mut p = Page::load_with(html.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    assert_eq!(p.evaluate("R.join()").expect("итоги"), "true,1,g,false,0");
}

const LISTS: &str = "<!DOCTYPE html><body><div id=t><input name=early form=g></div><form id=g><input name=a><p id=p></p></form>\
    <form id=other></form><div id=h><input name=late form=g><input name=own></div><i id=far></i><script>\
    const $ = i => document.getElementById(i), g = $('g'), el = (n, a) => Object.assign(document.createElement('input'), {name: n, ...a});\
    const byOwner = f => [...document.querySelectorAll('input')].filter(e => e.form === f && e.type !== 'image').map(e => e.name).join();\
    const listed = f => [...f.elements].map(e => e.name).join();</script>";

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Чтение имён и полей без изменения полей дерево не обходит; смена поля внутри формы ведёт к обходу
/// одной формы и тогда, когда у неё есть поля снаружи (атрибут `form`).
#[test]
fn reads_do_not_walk_the_document() {
    let mut p = Page::load_with(LISTS.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    let mut spent = |src: &str, want: &str| {
        let before = form_walks_for_testing();
        assert_eq!(ev(&mut p, src), want, "{src}");
        let after = form_walks_for_testing();
        [after[0] - before[0], after[1] - before[1]]
    };
    assert_eq!(spent("listed(g)", "early,a,late"), [1, 0], "первое чтение");
    let read = "{ let k = 0; for (let i = 0; i < 50; i++) if (g.late && g.elements.early && !g.none && !g.elements.none && g.elements.length === 3 && g[1]) k++; k }";
    assert_eq!(spent(read, "50"), [0, 0], "повторное чтение");
    let foreign = "for (let i = 0; i < 20; i++) { const d = document.createElement('div'); d.id = 'x' + i; $('far').append(d); d.title = i; d.id = 'y' + i; if (!g.late) throw i } 'ok'";
    assert_eq!(spent(foreign, "ok"), [0, 0], "посторонние элементы");
    let swap = "for (let i = 0; i < 20; i++) { $('p').replaceChildren(el('n' + i, {id: 'k' + i})); if (!g['n' + i] || !g.late || !g.elements.early) throw i } listed(g)";
    assert_eq!(spent(swap, "early,a,n19,late"), [0, 20], "смена поля внутри формы");
    assert_eq!(spent("$('h').append(el('z')); listed(g)", "early,a,n19,late"), [0, 1], "поле вне формы без атрибута form");
    assert_eq!(spent("g.id = 'q'; listed(g)", "a,n19"), [1, 0], "ушёл id формы");
}

/// После любой правки `form.elements` — те же поля и в том же порядке, что по владельцу каждого поля.
#[test]
fn outside_fields_follow_every_mutation() {
    let mut p = Page::load_with(LISTS.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    let steps = [
        ("$('p').append(el('b'))", "early,a,b,late"),
        ("$('h').append($('t').firstChild)", "a,b,late,early"),
        ("$('t').append($('h').firstChild)", "late,a,b,early"),
        ("$('p').append(el('c'))", "late,a,b,c,early"),
        ("document.body.append(g)", "late,early,a,b,c"),
        ("$('p').firstChild.remove()", "late,early,a,c"),
        ("$('t').before(g)", "a,c,late,early"),
        ("g.elements.late.type = 'image'", "a,c,early"),
        ("$('p').append(el('d'))", "a,c,d,early"),
        ("$('t').firstChild.type = 'text'", "a,c,d,late,early"),
        ("$('t').firstChild.setAttribute('form', 'other')", "a,c,d,early"),
        ("$('t').firstChild.setAttribute('form', 'g')", "a,c,d,late,early"),
        ("$('p').firstChild.setAttribute('form', 'other')", "a,d,late,early"),
        ("$('p').append(el('e'))", "a,d,e,late,early"),
        ("$('p').firstChild.removeAttribute('form')", "a,c,d,e,late,early"),
        ("$('t').firstChild.removeAttribute('form')", "a,c,d,e,early"),
        ("document.body.prepend(el('thief', {id: 'g'}))", "a,c,d,e"),
        ("$('p').lastChild.remove()", "a,c,d"),
        ("document.body.firstChild.remove()", "a,c,d,early"),
        ("g.id = 'q'", "a,c,d"),
        ("$('p').append(el('f'))", "a,c,d,f"),
        ("$('far').id = 'g'; $('g').id = ''; g.id = 'g'", "a,c,d,f,early"),
        ("$('h').remove()", "a,c,d,f"),
        ("g.after(h0 = el('back')); h0.setAttribute('form', 'g')", "a,c,d,f,back"),
        ("g.remove()", "a,c,d,f"),
        ("document.body.append(g)", "back,a,c,d,f"),
    ];
    for (step, want) in steps {
        // Имя читается раньше списка: оба пути — по одним и тем же полям.
        let got = ev(&mut p, &format!("{step}; g.a.name + ':' + listed(g) + '|' + (g.isConnected ? byOwner(g) : listed(g)) + '|' + (listed($('other')) === byOwner($('other')))"));
        assert_eq!(got, format!("a:{want}|{want}|true"), "{step}");
    }
}

/// Вставка и снятие форм с полями по `form=` дерево не обходят и тогда, когда у такого поля есть
/// прошлое имя; прежний владелец ищется обходом только при повторном `id`.
#[test]
fn inserted_forms_do_not_walk_the_document() {
    let mut p = Page::load_with(LISTS.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    let fill = "for (let i = 0; i < 2000; i++) $('far').append(document.createElement('b')); $('nope'); g.late.name";
    assert_eq!(ev(&mut p, fill), "late");
    let mut spent = |src: &str, want: &str| {
        let before = (form_walks_for_testing()[2], untra_dom::id_steps_for_testing()[0]);
        assert_eq!(ev(&mut p, src), want, "{src}");
        (form_walks_for_testing()[2] - before.0, untra_dom::id_steps_for_testing()[0] - before.1)
    };
    let rows = "for (let i = 0; i < 100; i++) { const r = document.createElement('p'), f = document.createElement('form'), e = el('o'); \
        f.id = 'f' + i; e.setAttribute('form', f.id); r.className = 'row'; r.append(f, e); document.body.prepend(r); } \
        [...document.querySelectorAll('.row')].filter(r => r.firstChild.o === r.lastChild).length";
    assert_eq!(spent(rows, "100"), (0, 0), "вставка");
    assert_eq!(spent("for (const r of document.querySelectorAll('.row')) r.remove(); g.late.name", "late"), (0, 0), "снятие");
    let steal = "document.body.prepend(el('thief', {id: 'g'})); String(g.late)";
    assert!(spent(steal, "undefined").0 > 0, "повторный id: прежний владелец найден обходом");
}

/// Поле с прошлым именем получило атрибут `form` позже: форма забывает его, когда атрибут начинает
/// действовать. Отдельно от `form_owners.html`: там за полями по `form=` уже следят из-за других форм.
#[test]
fn past_name_follows_a_later_form_attribute() {
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", LoadOptions::DEFAULT).expect("загрузка");
    let src = "const a = document.createElement('form'), k = document.createElement('input'); k.name = 'w'; a.append(k); a.w; k.name = 'x'; \
        k.setAttribute('form', 'zz'); const kept = a.w === k; document.body.append(a); k.removeAttribute('form'); [kept, a.w === undefined, a.x === k].join()";
    assert_eq!(ev(&mut p, src), "true,true,true");
}

/// Владелец по `form=` через `referenceTarget`, вложенные формы, `form=""`, перенос формы и поля между
/// документами, прошлые имена полей вне формы: ожидания — вывод Chrome for Testing 157 Linux.
#[test]
fn owners_by_id_match_chrome() {
    matches_chrome(include_bytes!("form_owners.html"), include_str!("form_owners.txt"));
}

/// Смена `referenceTarget` меняет владельцев полей, но не сбрасывает прочитанные элементы и имена
/// `form.elements`: ожидания — вывод Chrome for Testing 157 Linux.
#[test]
fn retargeted_lists_match_chrome() {
    matches_chrome(include_bytes!("form_retarget.html"), include_str!("form_retarget.txt"));
}

/// Вынесено из `form_retarget.html`: `form[0]`, когда `length` уже 1, а прочитанные элементы пусты.
#[test]
fn retargeted_form_index_matches_chrome() {
    matches_chrome(include_bytes!("form_retarget_index.html"), include_str!("form_retarget_index.txt"));
}

/// Внутренняя тень текстового поля, созданная записью `value` или раскладкой после
/// смены `referenceTarget`.
#[test]
fn retargeted_value_write_matches_chrome() {
    matches_chrome(include_bytes!("form_retarget_value.html"), include_str!("form_retarget_value.txt"));
}

/// Запись пустого `value` и сброс формы у поля без внутренней тени, по всем типам: значение, которого не
/// задавали ни записью, ни атрибутом, — не пустая строка, и тень создаётся. Ожидания — съёмка Chrome
/// 157.0.8103.78 Windows (tmp-d/s2-3012/empty-win.txt).
#[test]
fn retargeted_empty_value_matches_chrome() {
    matches_chrome(include_bytes!("form_retarget_empty.html"), include_str!("form_retarget_empty.txt"));
}

/// Показ `popover` и диалога обновляет стиль документа до выбора фокуса, и новое поле получает внутреннюю
/// тень. Ожидания — съёмка Chrome 157.0.8103.78 Windows (tmp-d/s2-3012/bump-win.txt).
#[test]
fn popover_show_creates_field_shadows() {
    matches_chrome(include_bytes!("form_retarget_popover.html"), include_str!("form_retarget_popover.txt"));
}

/// Элемент, связанный с формой, определён после смены `referenceTarget` посторонней тени: заново
/// читаются списки только его формы-владельца и `fieldset`-предков (Blink `ElementInternals::DidUpgrade`).
/// Ожидания — съёмка Chrome 157.0.8103.78 Windows (tmp-d/s2-3012/upgrade-win.txt).
#[test]
fn retargeted_upgrade_matches_chrome() {
    matches_chrome(include_bytes!("form_retarget_upgrade.html"), include_str!("form_retarget_upgrade.txt"));
}

/// Сдвиг версии без правки детей и атрибутов (тень, состояние элемента, слот, определение класса) рядом со
/// сменой `referenceTarget` прочитанных списков не сбрасывает, а вставка и `id` — сбрасывают. Ожидания —
/// съёмка Chrome 157.0.8103.78 Windows (tmp-d/s2-3012/bump-win.txt).
#[test]
fn retargeted_bump_matches_chrome() {
    matches_chrome(include_bytes!("form_retarget_bump.html"), include_str!("form_retarget_bump.txt"));
}

/// Имя прочитано из устаревшего кэша, когда поле уже ушло к другой форме: у прежней формы оно остаётся, а
/// после возврата поля (цель, атрибут `form`, вставка, `id` хозяина) забывается с его уходом. Ожидания —
/// съёмка Chrome 157.0.8103.78 Windows (tmp-d/s2-3012/bump-win.txt).
#[test]
fn stale_past_name_matches_chrome() {
    matches_chrome(include_bytes!("form_retarget_past.html"), include_str!("form_retarget_past.txt"));
}

/// Запись `files` у поля без внутренней тени создаёт её, даже когда файлы прежние, и прочитанные списки
/// сбрасываются. Ожидания — съёмка Chrome 157.0.8103.78 Windows (tmp-d/s2-3012/files-win.txt).
#[test]
fn files_write_creates_the_field_shadow() {
    matches_chrome(include_bytes!("form_retarget_files.html"), include_str!("form_retarget_files.txt"));
}

/// Поле с именем из устаревшего кэша вернулось к форме в отсоединённом дереве, со снятием её самой или с
/// уходом соперника по `id` — и форма забывает имя, когда поле уходит. Ожидания — съёмка Chrome
/// 157.0.8103.78 Windows (tmp-d/s2-3012/stray-win.txt).
#[test]
fn stale_past_name_returns_match_chrome() {
    matches_chrome(include_bytes!("form_retarget_stray.html"), include_str!("form_retarget_stray.txt"));
}

/// Соперник по `id` и поле с именем из устаревшего кэша уходят одной очисткой родителя: дети снимаются по
/// одному, и форма успевает вернуть и потерять поле. Ожидания — съёмка Chrome 157.0.8103.78 Windows
/// (tmp-d/s2-3012/cleared-win.txt).
#[test]
fn stale_past_name_is_forgotten_by_clearing_like_chrome() {
    matches_chrome(include_bytes!("form_retarget_cleared.html"), include_str!("form_retarget_cleared.txt"));
}

/// Десятки имён у одной формы: повторы, `id` против `name`, прошлые имена и постоянство списков. Ожидания —
/// съёмка Chrome 157.0.8103.78 Windows (tmp-d/s2-3012/many-win.txt).
#[test]
fn many_names_match_chrome() {
    matches_chrome(include_bytes!("form_names_many.html"), include_str!("form_names_many.txt"));
}

/// Чтение имени, прошлого имени и списка одноимённых стоит одинаково при любом числе прочитанных имён.
#[test]
fn name_reads_do_not_scan_the_read_names() {
    let steps = |n: usize| {
        let mut p = Page::load_with(LISTS.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
        let fill = format!("for (let i = 0; i < {n}; i++) $('p').append(el('n' + i), el('w' + i), el('w' + i)); g.length");
        assert_eq!(ev(&mut p, &fill), (3 * n + 3).to_string());
        let mut spent = |src: &str| {
            let before = form_name_steps_for_testing();
            assert_eq!(ev(&mut p, &format!("{{ let k = 0; for (let i = 0; i < {n}; i++) if ({src}) k++; k }}")), n.to_string(), "{src}");
            form_name_steps_for_testing() - before
        };
        let first = [spent("g['n' + i].name === 'n' + i"), spent("g['w' + i].length === 2")];
        let again = [spent("g['n' + i].name === 'n' + i"), spent("g['w' + i] === g.elements['w' + i]")];
        spent("g['n' + i].name = 'm' + i");
        [first, again, [spent("g['n' + i].name === 'm' + i"), spent("!g['none' + i]")]].concat()
    };
    let (few, many) = (steps(100), steps(400));
    for (i, (a, b)) in few.iter().zip(&many).enumerate() {
        assert!(*b <= 4 * 400 && *b <= 5 * a, "чтение {i}: {few:?} на 100 имён, {many:?} на 400");
    }
}

/// Место забытого имени занимает следующее: снятие поля не перебирает имена, забытые раньше.
#[test]
fn freed_name_slots_are_reused() {
    let mut p = Page::load_with(LISTS.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
    let rounds = "{ let k = 0; for (let r = 0; r < 50; r++) { for (let i = 0; i < 10; i++) $('p').append(el('r' + r + '_' + i)); \
        for (let i = 0; i < 10; i++) if (g['r' + r + '_' + i]) k++; $('p').textContent = '' } k }";
    assert_eq!(ev(&mut p, rounds), "500");
    assert_eq!(ev(&mut p, "$('p').append(el('last')); g.last.name"), "last");
    let before = form_name_steps_for_testing();
    assert_eq!(ev(&mut p, "$('p').textContent = ''; String(g.last)"), "undefined");
    let steps = form_name_steps_for_testing() - before;
    assert!(steps <= 30, "шагов при снятии: {steps}");
}

/// Строки `R` страницы `html` — те же, что в `want`. Без профиля у страницы нет раскладки, а она создаёт
/// внутренние тени полей.
fn matches_chrome(html: &[u8], want: &str) {
    let opts = LoadOptions { profile: Some(std::sync::Arc::new(crate::shadow_style::profile())), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html, opts).expect("загрузка");
    let got = ev(&mut p, "R.join('\\n')");
    let want = want.trim_end();
    let bad: Vec<String> =
        got.lines().zip(want.lines()).filter(|(g, w)| g != w).map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}")).collect();
    assert!(bad.is_empty() && got.lines().count() == want.lines().count(), "расхождения:\n{}", bad.join("\n"));
}
