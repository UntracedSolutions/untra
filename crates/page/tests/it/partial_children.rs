//! Правки детей большого контейнера: прежние поддеревья остаются со своей раскладкой, а
//! геометрия и снимок — как после полной ([`super::check`]).

use super::check;

const MK: &str = "window.mk = (t, x, s) => { const e = document.createElement(t); e.textContent = x; if (s) e.style.cssText = s; return e; }; \
    window.B = document.body";

/// Дети `body` рядом со списками, счётчиками, плавающими и таблицей: вставка первым, средним и
/// последним, снятие, перенос, несколько правок сразу.
#[test]
fn body_children_edits() {
    check(
        "p { margin: 10px 0; background: #ddd } p:first-child { padding-top: 5px } p:last-child { padding-bottom: 7px } \
         h2 { counter-increment: h } h2::before { content: counter(h) '. ' } \
         #f { float: left; width: 80px; height: 90px; background: silver } #clear { clear: left; background: pink } \
         #r { position: relative } #abs { position: absolute; right: 5px; bottom: 5px; width: 30px; height: 10px; background: red }",
        "<p id=p1>one</p><h2 id=h1>head</h2><ul id=u><li>a<li>b</ul><div id=f></div><p id=p2>two <b id=b>bold</b> three</p>\
         <ol id=o start=4><li>c<li>d</ol><div id=clear>clear</div><table id=t><tr><td>x<td>y</table>\
         <div id=r><p id=in>inside</p><div id=abs></div></div><p id=p3>last</p>",
        &format!("{MK}; window.F = f"),
        &[
            "B.append(mk('span', 'x'))",
            "B.lastChild.remove()",
            "B.append(mk('p', 'end'))",
            "B.append('text')",
            "B.append(mk('i', 'inline'), mk('div', 'block'))",
            "B.lastChild.remove(); B.lastChild.remove()",
            "B.prepend(mk('p', 'first'))",
            "B.prepend('text first')",
            "B.firstChild.remove(); B.firstChild.remove()",
            "B.insertBefore(mk('div', 'float', 'float: left; width: 50px; height: 70px; background: lime'), p2)",
            "p2.previousSibling.remove()",
            "B.insertBefore(mk('span', 'between'), o)",
            "B.insertBefore(mk('div', '', 'margin: 30px 0'), clear)",
            "f.remove()",
            "B.prepend(F)",
            "B.insertBefore(p3, u)",
            "B.append(p1)",
            "r.prepend(mk('div', 'pushed', 'height: 25px'))",
            "B.append(abs)",
            "r.append(abs)",
            "B.append(mk('p', 'tail')); B.prepend(mk('p', 'head')); B.insertBefore(mk('b', 'mid'), r); document.getElementById('in').remove()",
            "b.replaceWith('plain')",
            "t.remove()",
        ],
        &[],
    );
}

/// Номера пунктов и счётчики после места правки — новые, нетронутые списки рядом — прежние.
#[test]
fn numbering_after_children_edits() {
    check(
        "ol { list-style-position: inside } h2 { counter-increment: h } h2::before { content: counters(h, '.') ' ' } \
         .reset { counter-reset: h 7 } .n::before { content: counter(list-item) ' ' } q { quotes: '<' '>' '((' '))' }",
        "<h2>A</h2><ol id=o><li id=l1>a<li id=l2>b<li id=l3>c</ol><h2>B</h2><ol id=z reversed><li>x<li id=l4>y</ol>\
         <p id=p>say <q id=q1>one</q> and <q>two</q></p><h2 id=h3>C</h2>",
        MK,
        &[
            "o.prepend(mk('li', 'new'))",
            "o.append(mk('li', 'tail'))",
            "l2.remove()",
            "B.append(mk('span', 'x'))",
            "o.start = 98",
            "l3.value = 5",
            "z.append(mk('li', 'more longer'))",
            "z.reversed = false; z.start = 9",
            "B.prepend(mk('h2', 'zero'))",
            "B.insertBefore(Object.assign(mk('div', 'reset'), { className: 'reset' }), z)",
            "q1.before(mk('q', 'before'))",
            "q1.append(mk('q', 'nested'))",
            "o.append(l4)",
            "B.append(mk('div', 'x'), o)",
            "o.remove()",
        ],
        &[],
    );
}

/// Пустой список вышел из `div`: порядок боксов прежний, а пункт рядом продолжает уже его счёт.
#[test]
fn moved_list_renumbers_following_item() {
    check(
        "ol, li { list-style-position: inside } .n::before { content: counter(list-item) ' ' }",
        "<div id=w><ol id=o start=50></ol></div><li id=l>x</li><li class=n>y</li><p>end</p>",
        MK,
        &["w.after(o)", "w.append(o)", "B.append(mk('p', 'tail'))", "l.before(o)"],
        &[],
    );
}
