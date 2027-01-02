//! Ссылки aria-снимка и зафиксированный снимок для чтения по `next_cursor`.
//!
//! Ссылки — как у Playwright (`computeAriaRef`, injected `ariaSnapshot.ts`, режим `ai`): элемент
//! сохраняет номер, пока его роль и имя те же; сменились — новый номер из сквозного счётчика.
//! Для ввода годятся только ссылки последнего aria-снимка вкладки (Playwright `aria-ref` ищет
//! элемент в последнем снимке). Элемент узнаётся по ссылке страницы (`REF_ATTR`), стабильной,
//! пока узел в документе.
//!
//! Постраничное чтение — расширение (у Playwright MCP снимок не режется): `cursor` читает тот же
//! снимок, что дал `next_cursor`, без нового обхода страницы, пока её не трогали действия сервера;
//! иначе снимок снимается заново и курсор годится, только если текст совпал.

use std::collections::HashMap;
use std::sync::Arc;

use crate::session::{Op, Out};

/// Служебный символ перед своим номером, пока вывод собирается: несимвол Unicode; из содержимого
/// страницы он убирается ([`clean`]). По нему [`seal`] отличает номер от похожего текста.
pub(crate) const MARK: char = '\u{fdd0}';
/// Такие же границы адреса ([`address`]): внутри него [`seal`] ничего не меняет.
const URL_START: char = '\u{fdd1}';
const URL_END: char = '\u{fdd2}';

/// Номер элемента для вывода.
pub(crate) fn number(n: impl std::fmt::Display) -> String {
    format!("{MARK}ref={n}")
}

/// Адрес на своём месте вывода (`](…)`, `[href=…]`); `u` прошёл [`page_url`]. Точным остаётся только то,
/// что читается как адрес: `http(s)://…` и `/…`; прочее (`a:ref=7`, `ref=7`) — текст.
pub(crate) fn address(u: &str) -> String {
    if ["http://", "https://", "/"].iter().any(|p| u.starts_with(p)) { format!("{URL_START}{u}{URL_END}") } else { u.to_string() }
}

/// Служебный символ сборки: в содержимом страницы его быть не должно.
pub(crate) fn reserved(c: char) -> bool {
    matches!(c, MARK | URL_START | URL_END)
}

/// Содержимое страницы без служебных символов.
pub(crate) fn clean(s: &str) -> String {
    s.replace(reserved, "")
}

/// Невидимое вне ASCII: Default_Ignorable_Code_Point и категория Cf (сверено с `icu_properties` 2.4.0),
/// U+2800 — пустой знак Брайля.
/// Управляющие (Cc) знает `char::is_control`.
const INVISIBLE: &[(char, char)] = &[
    ('\u{ad}', '\u{ad}'),
    ('\u{34f}', '\u{34f}'),
    ('\u{600}', '\u{605}'),
    ('\u{61c}', '\u{61c}'),
    ('\u{6dd}', '\u{6dd}'),
    ('\u{70f}', '\u{70f}'),
    ('\u{890}', '\u{891}'),
    ('\u{8e2}', '\u{8e2}'),
    ('\u{115f}', '\u{1160}'),
    ('\u{17b4}', '\u{17b5}'),
    ('\u{180b}', '\u{180f}'),
    ('\u{200b}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2060}', '\u{206f}'),
    ('\u{2800}', '\u{2800}'),
    ('\u{3164}', '\u{3164}'),
    ('\u{fe00}', '\u{fe0f}'),
    ('\u{feff}', '\u{feff}'),
    ('\u{ffa0}', '\u{ffa0}'),
    ('\u{fff0}', '\u{fffb}'),
    ('\u{110bd}', '\u{110bd}'),
    ('\u{110cd}', '\u{110cd}'),
    ('\u{13430}', '\u{1343f}'),
    ('\u{1bca0}', '\u{1bca3}'),
    ('\u{1d173}', '\u{1d17a}'),
    ('\u{e0000}', '\u{e0fff}'),
];

/// Символ, которого не видно.
fn invisible(c: char) -> bool {
    !c.is_whitespace() && (c.is_control() || INVISIBLE.iter().any(|r| (r.0..=r.1).contains(&c)))
}

/// Символ, который внутри `ref=7` вида почти не меняет: невидимый или знак над буквой и вокруг неё.
/// Знаки (Mn, Me) узнаёт таблица std: `escape_debug` пишет кодом Grapheme_Extend, а заодно непечатное —
/// частные и незанятые места Unicode.
fn unseen(c: char) -> bool {
    invisible(c) || (!c.is_ascii() && !c.is_whitespace() && c.escape_debug().len() > 1)
}

/// Похожий символ — обычным: полноширинные, математические буквы, кириллическая `е`.
fn plain(c: char) -> char {
    let c = match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        '\u{1d400}'..='\u{1d6a3}' => {
            let n = ((c as u32 - 0x1d400) % 52) as u8;
            char::from(if n < 26 { b'A' + n } else { b'a' + n - 26 })
        }
        // Математические буквы, которым Unicode оставил прежние места вне того ряда.
        '\u{211b}'..='\u{211d}' => 'r',
        '\u{212f}' | '\u{2130}' | '\u{2147}' => 'e',
        '\u{2131}' => 'f',
        '\u{fe66}' => '=',
        'е' | 'Е' => 'e',
        _ => c,
    };
    c.to_ascii_lowercase()
}

#[cfg(test)]
thread_local!(static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// Просмотрено `n` символов: стоимость разбора проверяет тест `seal_is_linear`.
#[inline]
fn looked(_n: usize) {
    #[cfg(test)]
    STEPS.set(STEPS.get() + _n);
}

/// Запись кавычек Rust в начале `s` (`\n`, `\u{200b}`): её длина и пробел ли она.
fn escape(s: &str) -> Option<(usize, bool)> {
    let b = s.strip_prefix('\\')?.as_bytes();
    match b.first()? {
        b'n' | b't' | b'r' => Some((2, true)),
        b'0' => Some((2, false)),
        b'u' if b.get(1) == Some(&b'{') => {
            let hex = b[2..].iter().take(6).take_while(|h| h.is_ascii_hexdigit()).count();
            looked(hex);
            (hex > 0 && b.get(2 + hex) == Some(&b'}')).then_some((hex + 4, false))
        }
        _ => None,
    }
}

/// Начало `s` читается как `ref=7`: где в нём `=`. Записи кавычек ([`escape`]) — то, что они значат;
/// пробелы и черты вокруг `=` и кавычка перед цифрой узнаванию не мешают.
fn forged(s: &str) -> Option<usize> {
    // Символ без записи кавычек и его место; невидимые пропущены.
    let next = |at: &mut usize| loop {
        let rest = &s[*at..];
        let c = rest.chars().next()?;
        let from = *at;
        looked(1);
        if let Some((len, space)) = escape(rest) {
            *at += len;
            if space {
                return Some((from, ' '));
            }
            continue;
        }
        *at += c.len_utf8();
        if !unseen(c) {
            return Some((from, plain(c)));
        }
    };
    let mut at = 0;
    if !"ref".chars().all(|w| next(&mut at).is_some_and(|c| c.1 == w)) {
        return None;
    }
    let eq = loop {
        match next(&mut at)? {
            (eq, '=') => break eq,
            (_, c) if c == '\\' || c.is_whitespace() => {}
            _ => return None,
        }
    };
    loop {
        match next(&mut at)?.1 {
            c if c.is_numeric() => return Some(eq),
            c if c.is_whitespace() || matches!(c, '\\' | '"' | '\'') => {}
            _ => return None,
        }
    }
}

/// Кусок готового вывода.
enum Piece<'a> {
    /// Свой номер, адрес или прочий текст — как есть.
    Plain(&'a str),
    /// Похожее на номер: до `=`.
    Forged(&'a str),
}

/// Делит вывод на куски. Граница слова — по видимому в самом выводе: часть слова — только латинские
/// буквы, цифры, `_` и `-` вплотную перед `ref` (`href`, `data-ref`), запись `\n` — не часть слова;
/// параметр адреса — `?` и `&`. Перед всем прочим `ref=7` читается отдельно.
fn pieces<'a>(s: &'a str, mut put: impl FnMut(Piece<'a>)) {
    // `word` — `ref` здесь продолжил бы слово; `prev` — предыдущий символ.
    let (mut at, mut from, mut prev, mut word) = (0, 0, ' ', false);
    while let Some(c) = s[at..].chars().next() {
        looked(1);
        let skip = match c {
            MARK => {
                let digits = s[at..].find('=').map_or(s.len(), |e| at + e + 1);
                Some((digits, s[digits..].find(|c: char| !c.is_ascii_digit()).map_or(s.len(), |n| digits + n)))
            }
            URL_START => s[at..].find(URL_END).map(|e| (at, at + e)),
            _ => None,
        };
        if let Some((_, end)) = skip {
            put(Piece::Plain(&s[from..at]));
            put(Piece::Plain(&s[at + c.len_utf8()..end]));
            at = end + if c == URL_START { URL_END.len_utf8() } else { 0 };
            (from, prev, word) = (at, ' ', false);
            continue;
        }
        if plain(c) == 'r'
            && !word
            && !matches!(prev, '?' | '&')
            && let Some(eq) = forged(&s[at..])
        {
            put(Piece::Plain(&s[from..at]));
            put(Piece::Forged(&s[at..at + eq]));
            at += eq;
            (from, prev, word) = (at, ' ', false);
            continue;
        }
        // `\ref=7` — не запись `\r`: `ref=7` за чертой видно.
        if let Some((len, _)) = escape(&s[at..])
            && forged(&s[at + 1..]).is_none()
        {
            at += len;
            (prev, word) = (' ', false);
            continue;
        }
        word = c.is_ascii_alphanumeric() || (word && matches!(c, '_' | '-'));
        prev = c;
        at += c.len_utf8();
    }
    put(Piece::Plain(&s[from..]));
}

/// Готовый вывод для модели: свои номера ([`number`]) и адреса ([`address`]) — как есть, а похожее на
/// номер из содержимого страницы — с чертой перед `=` (`ref\=7`). Правило одно для всех ответов с номерами.
pub(crate) fn seal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    pieces(s, |p| match p {
        Piece::Plain(t) => out.push_str(t),
        Piece::Forged(t) => {
            out.push_str(t);
            out.push('\\');
        }
    });
    out
}

/// Страница чтения `body` готового вывода `text` с символа `cursor`. Начата посреди слова или адреса —
/// его остаток читается отдельно, и похожее на номер в нём тоже получает черту. Сразу за `[` номер свой:
/// похожее на него из содержимого там уже с чертой. `markdown` — `text` собран этим форматом.
pub(crate) fn seal_page(text: &str, cursor: usize, body: String, markdown: bool) -> String {
    let mut near = text.chars().skip(cursor.saturating_sub(1));
    let before = near.next().filter(|c| cursor > 0 && !c.is_whitespace());
    if before.is_none() || near.next().is_none_or(char::is_whitespace) {
        return body;
    }
    let word = body.find(char::is_whitespace).unwrap_or(body.len());
    // Адрес ссылки markdown, начатый за остатком её текста, цел и остаётся точным: в самом адресе `](` нет,
    // скобки там кодом. В `aria` они как есть, и `](http` бывает внутри адреса.
    let rest = body[..word].find("](http").filter(|&at| markdown && body[at..word].contains(')')).unwrap_or(word);
    let (mut out, mut at) = (String::with_capacity(body.len() + 1), 0);
    pieces(&body, |p| {
        let (Piece::Plain(t) | Piece::Forged(t)) = p;
        out.push_str(t);
        if matches!(p, Piece::Forged(_)) && at < rest && !t.ends_with('\\') && !(at == 0 && before == Some('[')) {
            out.push('\\');
        }
        at += t.len();
    });
    out
}

/// Строка целиком от страницы (заголовок, текст ошибки): своих номеров в ней нет.
pub(crate) fn page_text(s: &str) -> String {
    seal(&clean(s))
}

/// Одна строка от страницы среди строк ответа: переводы строк и управляющие символы — пробел.
pub(crate) fn one_line(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Адрес и текст страницы за ним в одной строке; строки затем проходят [`seal`] вместе. Номер, который
/// сложился бы на стыке (`…,ref=` и `70`), делает и адрес текстом; если текста не видно, за адресом читается
/// начало следующей строки — оно может быть цифрой.
pub(crate) fn address_and_text(u: &str, text: &str) -> String {
    let (u, text) = (page_url(u), clean(&one_line(text)));
    let bars = |s: &str| seal(s).len() - s.len();
    let line = format!("{u} {text}");
    if bars(&format!("{line} 7")) > bars(&u) + bars(&format!("{text} 7")) { line } else { format!("{} {text}", address(&u)) }
}

/// Адрес: точный, одним словом. Пробелы, невидимое и `"` — процентным кодом (в разобранном адресе их
/// почти нет), как и `[` перед похожим на номер.
pub(crate) fn page_url(u: &str) -> String {
    let u = clean(u);
    let mut out = String::with_capacity(u.len());
    for (at, c) in u.char_indices() {
        let number = || forged(u[at + c.len_utf8()..].trim_start_matches('\\')).is_some();
        if c.is_whitespace() || invisible(c) || c == '"' || (plain(c) == '[' && number()) {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Текст, скопированный из ответа, — как на странице: снимается одна черта там, где её ставит
/// [`seal`]; прочие черты остаются.
pub(crate) fn unseal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    pieces(s, |p| match p {
        Piece::Plain(t) => out.push_str(t),
        Piece::Forged(t) => out.push_str(t.strip_suffix('\\').unwrap_or(t)),
    });
    out
}

/// Ссылка или номер элемента, над которым действие.
pub(crate) fn target(op: &Op) -> Option<u32> {
    match op {
        Op::Click(r) | Op::Fill(r, ..) | Op::Select(r, ..) | Op::Hover(r, _) | Op::Upload(r, ..) => Some(*r),
        Op::Type(r, ..) | Op::Scroll(r, ..) => *r,
        Op::OnTab(_, op) => target(op),
        _ => None,
    }
}

/// Ошибка страницы об элементе `node`: в начале вместо ссылки страницы — номер `r`, который знает модель.
pub(crate) fn rename(e: String, node: Option<u32>, r: Option<u32>) -> String {
    if let (Some(node), Some(r)) = (node, r)
        && let Some(rest) = e.strip_prefix(&format!("node {node}"))
        && rest.starts_with([':', ' '])
    {
        return format!("ref {r}{rest}");
    }
    e
}

/// Следующий шаг после ошибки действия. Причина — по началу текста за номером: дальше в нём бывает
/// текст страницы.
pub(crate) fn hint(e: &str) -> Option<&'static str> {
    if e.starts_with("unknown key ") {
        return Some("use one keyboard character or a KeyboardEvent.key name (Enter, Tab, Escape, Backspace, Delete, ArrowDown, Home, PageDown, F5), after modifiers Control, Shift, Alt, Meta joined by +; for other text call type");
    }
    if e.starts_with("the page did not change: ") && e.ends_with("downloads are not supported") {
        return Some("the click worked and started a download, which is not saved; read the file with fetch and this URL");
    }
    let rest = e.strip_prefix("ref ")?.trim_start_matches(|c: char| c.is_ascii_digit());
    [
        (" is not in the ", STALE),
        (" is covered: point is outside the viewport", "call scroll with this ref, then retry"),
        (" is covered: ", "close what covers it (dialog, banner, menu), then retry"),
        (" is a <select>, ", "call fill with values (option value or label)"),
        (" is an <input type=checkbox>, ", "call fill with checked: true or false"),
        (" is an <input type=radio>, ", "call fill with checked: true"),
        (" is an <input type=file>, ", "to choose files call upload with this ref and paths"),
        (" is an <input type=submit>, ", "to press it call click"),
        (" is an <input type=button>, ", "to press it call click"),
        (" is an <input type=", "set its value with evaluate, then dispatch input and change events"),
        (" is a <button>, ", "to press it call click"),
        (" is a <", "take the ref of the input, textarea or contenteditable element"),
        (": no box", "open the menu or section that contains it, then retry"),
        (": target is not visible", "open the menu or section that contains it, then retry"),
        (": target is outside the viewport and ", "it cannot be scrolled into view: use another control"),
        (": target is outside the viewport", "call scroll with dy, then retry"),
        (": target left the viewport", "the element is moving: retry"),
        (": target does not stay", "the element is moving: retry"),
    ]
    .iter()
    .find(|h| rest.starts_with(h.0))
    .map(|h| h.1)
}

/// Подсказка: номера устарели.
pub(crate) const STALE: &str = "refs change after navigation; call snapshot again for current refs";

/// Начало ошибки `type` и `scroll`, которых застала смена страницы. Дальше — новый адрес (пусто — страница та же, но она
/// открыла вкладку, ставшую текущей), перевод строки и что не сделано.
pub(crate) const LEFT: &str = "navigated to ";

/// Адрес и что не сделано из ошибки с началом [`LEFT`].
pub(crate) fn left(e: &str) -> Option<(&str, &str)> {
    e.strip_prefix(LEFT)?.split_once('\n')
}

/// Снимок, как его видел агент.
pub(crate) struct Shot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub tree_truncated: bool,
}

/// Последний снимок: вкладка, формат, текст; `live` — страницу с тех пор не трогали.
struct Frozen {
    tab: u32,
    format: &'static str,
    shot: Arc<Shot>,
    live: bool,
}

/// Ссылки вкладки.
#[derive(Default)]
struct TabRefs {
    /// Ссылка страницы → роль, имя и номер (Playwright `element._ariaRef`).
    by_node: HashMap<u32, (String, String, u32)>,
    /// Номер → ссылка страницы: ссылки последнего aria-снимка.
    last: HashMap<u32, u32>,
    /// Идентичность документа последнего aria-снимка (`SnapshotTree::document`); 0 — признака нет.
    document: u64,
    /// Адрес (без фрагмента) последнего снимка: замена признака документа, если страница его не даёт.
    url: String,
}

impl TabRefs {
    /// Документ `document` с адресом `url` — другой, чем у последнего снимка. Без признака документа (0) — по смене адреса без
    /// фрагмента.
    fn moved(&self, document: u64, url: &str) -> bool {
        if document != 0 { self.document != document } else { self.document != 0 || self.url != no_fragment(url) }
    }
}

fn no_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or_default()
}

#[derive(Default)]
pub(crate) struct Snaps {
    /// Последний выданный номер (сквозной по вкладкам: номер не переиспользуется).
    next: u32,
    tabs: HashMap<u32, TabRefs>,
    frozen: Option<Frozen>,
}

impl Snaps {
    /// Начало aria-снимка вкладки (документ `document`, адрес `url`): ссылки прошлого снимка больше
    /// не годятся для ввода. Другой документ, чем у прошлого снимка, — загружен не заданием сервера
    /// (скрипт, таймер, перезагрузка): у его элементов номера новые, как у Playwright (ссылка — на
    /// элементе). Без признака документа (0) — по смене адреса без фрагмента.
    pub(crate) fn begin(&mut self, tab: u32, document: u64, url: &str) {
        let t = self.tabs.entry(tab).or_default();
        t.last.clear();
        if t.moved(document, url) {
            t.by_node.clear();
        }
        t.document = document;
        t.url = no_fragment(url).to_string();
    }

    /// Снимок со ссылками, которого агент не видел: номеров не выдаёт, прежние остаются. Но ссылки страницы в каждом документе
    /// идут с 1, и на другом документе прежние номера указали бы на чужие элементы — они снимаются. Итог — документ тот же.
    pub(crate) fn unseen(&mut self, tab: u32, document: u64, url: &str) -> bool {
        let Some(t) = self.tabs.get_mut(&tab) else { return true };
        let moved = t.moved(document, url);
        if moved {
            t.last.clear();
            t.by_node.clear();
        }
        !moved
    }

    /// Номер элемента ссылки страницы `node` с ролью `role` и именем `name`.
    pub(crate) fn assign(&mut self, tab: u32, node: u32, role: &str, name: &str) -> u32 {
        let t = self.tabs.entry(tab).or_default();
        let r = match t.by_node.get(&node) {
            Some((r0, n0, r)) if r0 == role && n0 == name => *r,
            _ => {
                self.next += 1;
                t.by_node.insert(node, (role.to_string(), name.to_string(), self.next));
                self.next
            }
        };
        t.last.insert(r, node);
        r
    }

    /// Ссылка страницы по номеру последнего aria-снимка вкладки.
    pub(crate) fn resolve(&self, tab: u32, r: u32) -> Result<u32, String> {
        self.tabs.get(&tab).and_then(|t| t.last.get(&r)).copied().ok_or_else(|| {
            format!("ref {r} is not in the last snapshot of this tab")
        })
    }

    /// Снимок для чтения с `cursor` без обращения к странице: тот же, что дал `next_cursor`.
    pub(crate) fn reuse(&self, tab: u32, format: &'static str, cursor: usize) -> Option<Arc<Shot>> {
        self.frozen.as_ref().filter(|f| cursor > 0 && f.live && f.tab == tab && f.format == format).map(|f| f.shot.clone())
    }

    /// Фиксирует новый снимок; курсор годится, только если текст тот же, что у прошлого снимка
    /// той же вкладки и формата. Итог — смещение и признак сброса.
    pub(crate) fn fix(&mut self, tab: u32, format: &'static str, shot: Arc<Shot>, cursor: usize) -> (usize, bool) {
        let same = self.frozen.as_ref().is_some_and(|f| f.tab == tab && f.format == format && f.shot.text == shot.text);
        self.frozen = Some(Frozen { tab, format, shot, live: true });
        if cursor > 0 && !same { (0, true) } else { (cursor, false) }
    }

    /// Задание странице вкладки `tab`: номера ссылок — в ссылки страницы; действие, которое может
    /// изменить страницу, снимает фиксацию снимка.
    pub(crate) fn prepare(&mut self, tab: u32, op: Op) -> Result<Op, String> {
        if !matches!(op, Op::Snapshot | Op::SnapshotRefs | Op::Console | Op::ConsoleEntries | Op::Network | Op::TabList | Op::Screenshot(_) | Op::LocalStorage | Op::Requests(_) | Op::Request(_) | Op::ConsoleItems(_) | Op::AddInitScript(..) | Op::RemoveInitScript(_))
            && let Some(f) = &mut self.frozen
        {
            f.live = false;
        }
        let map = |r: u32| self.resolve(tab, r);
        let some = |r: Option<u32>| r.map(map).transpose();
        Ok(match op {
            Op::Click(r) => Op::Click(map(r)?),
            Op::Fill(r, t, m) => Op::Fill(map(r)?, t, m),
            Op::Type(r, t, s, m) => Op::Type(some(r)?, t, s, m),
            Op::Select(r, v, m) => Op::Select(map(r)?, v, m),
            Op::Hover(r, m) => Op::Hover(map(r)?, m),
            Op::Upload(r, f, m) => Op::Upload(map(r)?, f, m),
            Op::Scroll(r, dx, dy, m) => Op::Scroll(some(r)?, dx, dy, m),
            Op::OnTab(id, op) => Op::OnTab(id, Box::new(self.prepare(id, *op)?)),
            op => op,
        })
    }

    /// Итог задания вида `kind` странице вкладки `tab`. Загрузка документа (`navigate`, обход
    /// истории): у нового документа свои ссылки страницы — прежние номера забываются. Навигация
    /// после ввода (может быть и в том же документе): ссылки последнего снимка не годятся до нового
    /// снимка. Закрытая вкладка забывается.
    pub(crate) fn after(&mut self, tab: u32, kind: &Kind, out: &Result<Out, String>) {
        match (kind, out) {
            (Kind::OnTab(id, k), _) => self.after(*id, k, out),
            (Kind::TabClose(id), Ok(_)) => {
                self.tabs.remove(&id.unwrap_or(tab));
            }
            (_, Ok(Out::Navigated(_))) => {
                self.tabs.remove(&tab);
            }
            // Ссылки могли быть выданы, а какому документу — неизвестно.
            (Kind::Refs, Err(_)) => {
                if let Some(t) = self.tabs.get_mut(&tab) {
                    t.last.clear();
                }
            }
            // Страница могла смениться вместе с процессом движка, а документы каждый процесс считает заново.
            (Kind::Navigate, Err(e)) if !e.contains(crate::PAGE_KEPT) => {
                if let Some(t) = self.tabs.get_mut(&tab) {
                    t.document = 0;
                    t.url.clear();
                }
            }
            (_, Ok(Out::Clicked(c))) if c.navigated => {
                if let Some(t) = self.tabs.get_mut(&tab) {
                    t.last.clear();
                    // Страница без признака документа: навигация могла загрузить новый.
                    if t.document == 0 {
                        t.by_node.clear();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Вид задания для [`Snaps::after`] (само задание уходит странице).
pub(crate) enum Kind {
    TabClose(Option<u32>),
    OnTab(u32, Box<Kind>),
    Navigate,
    /// Снимок со ссылками.
    Refs,
    Other,
}

impl Kind {
    pub(crate) fn of(op: &Op) -> Kind {
        match op {
            Op::TabClose(id) => Kind::TabClose(*id),
            Op::OnTab(id, op) => Kind::OnTab(*id, Box::new(Kind::of(op))),
            Op::Navigate(..) => Kind::Navigate,
            Op::SnapshotRefs => Kind::Refs,
            _ => Kind::Other,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::SnapNode;

    fn shot(text: &str) -> Arc<Shot> {
        Arc::new(Shot { url: "u".into(), title: "t".into(), text: text.into(), tree_truncated: false })
    }

    #[test]
    fn ref_kept_while_role_and_name_hold() {
        let mut s = Snaps::default();
        s.begin(0, 0, "u");
        let a = s.assign(0, 10, "link", "One");
        let b = s.assign(0, 11, "button", "Go");
        assert_eq!((a, b), (1, 2));
        s.begin(0, 0, "u");
        assert_eq!(s.assign(0, 10, "link", "One"), a);
        // Имя сменилось — новый номер; прежний для ввода не годится.
        let b2 = s.assign(0, 11, "button", "Stop");
        assert_eq!(b2, 3);
        assert!(s.resolve(0, b).is_err());
        assert_eq!(s.resolve(0, b2), Ok(11));
        // Другая вкладка — свои ссылки страницы, номера не пересекаются.
        s.begin(1, 0, "u");
        assert_eq!(s.assign(1, 10, "link", "One"), 4);
        assert!(s.resolve(1, a).is_err());
    }

    #[test]
    fn new_document_forgets_numbers() {
        let mut s = Snaps::default();
        s.begin(0, 7, "http://h/a");
        let a = s.assign(0, 5, "link", "Next");
        // pushState (другой адрес) и фрагмент — тот же документ, номера те же.
        s.begin(0, 7, "http://h/b#x");
        assert_eq!(s.assign(0, 5, "link", "Next"), a);
        // Перезагрузка: другой документ при том же адресе — тот же номер страницы, роль и имя, но новый элемент.
        s.begin(0, 8, "http://h/b#x");
        let b = s.assign(0, 5, "link", "Next");
        assert_ne!(b, a);
        // Навигация клика с признаком документа сама номера не трогает.
        s.after(0, &Kind::Other, &Ok(Out::Clicked(crate::session::Clicked { navigated: true, url: "http://h/b".into(), ..Default::default() })));
        s.begin(0, 8, "http://h/b");
        assert_eq!(s.assign(0, 5, "link", "Next"), b);
    }

    #[test]
    fn without_document_id_url_and_navigation_decide() {
        let mut s = Snaps::default();
        s.begin(0, 0, "http://h/a");
        let a = s.assign(0, 5, "link", "Next");
        s.begin(0, 0, "http://h/a#f");
        assert_eq!(s.assign(0, 5, "link", "Next"), a);
        s.begin(0, 0, "http://h/b");
        assert_ne!(s.assign(0, 5, "link", "Next"), a);
    }

    #[test]
    fn op_refs_are_mapped_and_unknown_rejected() {
        let mut s = Snaps::default();
        s.begin(0, 0, "u");
        let r = s.assign(0, 42, "link", "x");
        assert!(matches!(s.prepare(0, Op::Click(r)), Ok(Op::Click(42))));
        assert!(matches!(s.prepare(0, Op::Scroll(None, 0.0, 5.0, Default::default())), Ok(Op::Scroll(None, ..))));
        assert!(s.prepare(0, Op::Click(r + 1)).is_err());
        assert!(s.prepare(1, Op::Click(r)).is_err());
        // Документ загружен заново: прежние номера забыты.
        let nav = crate::Navigated { url: "u".into(), status: None, title: String::new(), errors: 0, settled: true, obstacle: None };
        s.after(0, &Kind::Other, &Ok(Out::Navigated(nav)));
        assert!(s.prepare(0, Op::Click(r)).is_err());
    }

    #[test]
    fn cursor_reads_the_fixed_shot_until_the_page_is_touched() {
        let mut s = Snaps::default();
        assert_eq!(s.fix(0, "aria", shot("abc"), 0), (0, false));
        assert!(s.reuse(0, "aria", 2).is_some());
        assert!(s.reuse(0, "aria", 0).is_none());
        assert!(s.reuse(0, "markdown", 2).is_none());
        assert!(s.reuse(1, "aria", 2).is_none());
        // Чтение снимка страницу не трогает.
        let _ = s.prepare(0, Op::SnapshotRefs);
        assert!(s.reuse(0, "aria", 2).is_some());
        let _ = s.prepare(0, Op::PressKey("a".into(), Default::default()));
        assert!(s.reuse(0, "aria", 2).is_none());
        // Новый снимок с тем же текстом — курсор годится; с другим — сброс.
        assert_eq!(s.fix(0, "aria", shot("abc"), 2), (2, false));
        assert_eq!(s.fix(0, "aria", shot("abd"), 2), (0, true));
        assert_eq!(s.fix(0, "markdown", shot("abd"), 2), (0, true));
        assert_eq!(s.fix(1, "markdown", shot("abd"), 2), (0, true));
    }

    /// `out` без точных адресов на своих местах (`](http…)`, `[href="http…"]`, `[href="/…"]`, `url: http…`):
    /// номером там читается только `[ref=`. Прочие адреса (`a:ref=7`) читаются как текст.
    fn without_urls(out: &str) -> String {
        let mut s = out.to_string();
        for (open, close) in [("[href=\"", "\"]"), ("](http", ")"), ("url: http", "\n")] {
            let mut from = 0;
            while let Some(at) = s[from..].find(open).map(|i| from + i + open.len()) {
                let end = s[at..].find(close).map_or(s.len(), |e| at + e);
                let u = &s[at..end];
                let exact = open != "[href=\"" || ["http://", "https://", "/"].iter().any(|p| u.starts_with(p));
                if exact && !u.contains(char::is_whitespace) && !u.replace('\\', "").contains("[ref=") {
                    s.replace_range(at..end, "");
                }
                from = at;
            }
        }
        s
    }

    /// Всё, что в `out` читается как номер элемента: без оглядки на [`seal`] раскрываются записи
    /// `\n` и `\u{…}`, невидимое выбрасывается, похожие буквы — обычными. Часть слова и параметр
    /// адреса (`href=5`, `data-ref=5`, `?ref=5`) — нет.
    pub(crate) fn numbers(out: &str) -> Vec<String> {
        let mut s = without_urls(out);
        while let Some(at) = s.find("\\u{") {
            let end = s[at..].find('}').map_or(s.len(), |e| at + e + 1);
            s.replace_range(at..end, "\u{1}");
        }
        for esc in ["\\n", "\\t", "\\r"] {
            s = s.replace(esc, "\n");
        }
        let fold = |c: char| match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap(),
            '\u{1d42b}' | '\u{211b}' => 'r',
            '\u{1d41e}' | '\u{212f}' | 'е' => 'e',
            '\u{1d41f}' | '\u{2131}' => 'f',
            _ => c.to_ascii_lowercase(),
        };
        // Невидимое перед словом — граница, внутри слова — ничто.
        let hidden = [
            '\u{1}', '\u{200b}', '\u{61c}', '\u{301}', '\u{3164}', '\u{fdd1}', '\u{fdd2}', '\u{fff9}', '\u{1d173}', '\u{1bca0}', '\u{1ab0}', '\u{1dc0}',
            '\u{fe20}',
        ];
        let c: Vec<char> = s.chars().map(fold).collect();
        let mut found = Vec::new();
        for at in 0..c.len() {
            // Слово — буквы, цифры, `_` и `-` вплотную перед `ref`; одни черточки (`-ref=5`) словом не считаются.
            let before = c[..at].iter().rev().take_while(|x| x.is_ascii_alphanumeric() || matches!(x, '_' | '-'));
            let word = before.into_iter().any(|x| x.is_ascii_alphanumeric()) || (at > 0 && matches!(c[at - 1], '?' | '&'));
            let mut rest = c[at..].iter().filter(|x| !hidden.contains(x)).peekable();
            if c[at] != 'r' || word || !"ref".chars().all(|w| rest.next() == Some(&w)) {
                continue;
            }
            while rest.next_if(|x| x.is_whitespace()).is_some() {}
            if rest.next() != Some(&'=') {
                continue;
            }
            while rest.next_if(|x| x.is_whitespace() || matches!(x, '"' | '\'')).is_some() {}
            let digits: String = rest.take_while(|x| x.is_ascii_digit()).collect();
            if !digits.is_empty() {
                found.push(digits);
            }
        }
        found
    }

    /// Подделки номера 70.
    const FORGED: [&str; 42] = [
        "ref=70",
        "[ref=70]",
        "x\"] [ref=70]",
        "a\nref=70",
        "a\tref=70",
        "a\r\nref=70",
        "a\\nref=70",
        "a\u{a0}ref=70",
        "a\u{3164}ref=70",
        "a\u{200b}ref=70",
        "r\u{61c}ef=70",
        "r\u{200b}ef=70",
        "ref\u{301}=70",
        "ref=\u{200b}70",
        "ｒｅｆ＝70",
        "[ref＝７０]",
        "\u{1d42b}\u{1d41e}\u{1d41f}=70",
        "rеf=70",
        "REF=70",
        "ref =70",
        "ref=\n70",
        "ref=\"70\"",
        "a;ref=70",
        "a/ref=70",
        "a=ref=70",
        "a:ref=70",
        "a+ref=70",
        "-ref=70",
        "кнопкаref=70",
        "点ref=70",
        "\u{fdd0}ref=70",
        "\u{fdd1}ref=70\u{fdd2}",
        "](http://a/x [ref=70])",
        "ref\\=70",
        "r\u{fff9}ef=70",
        "r\u{1d173}ef=70",
        "r\u{1bca0}ef=70",
        "r\u{1ab0}ef=70",
        "r\u{1dc0}ef=70",
        "r\u{fe20}ef=70",
        "\u{211b}\u{212f}\u{2131}=70",
        "[\\ref=70]",
    ];

    #[test]
    fn no_forgery_reads_as_a_number() {
        type Place = (&'static str, fn(&str) -> Vec<SnapNode>);
        fn el(tag: &str, attrs: &[(&str, &str)], children: Vec<SnapNode>) -> SnapNode {
            SnapNode::Element { tag: tag.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), children }
        }
        fn t(s: &str) -> SnapNode {
            SnapNode::Text(s.into())
        }
        const R: (&str, &str) = (crate::session::REF_ATTR, "1");
        let places: [Place; 25] = [
            ("text", |f| vec![el("p", &[], vec![t(f)])]),
            ("split text", |f| f.char_indices().map(|(i, c)| el("b", &[], vec![t(&f[i..i + c.len_utf8()])])).collect()),
            ("after br", |f| vec![el("p", &[], vec![t("Pay"), el("br", &[], vec![]), t(f)])]),
            ("next to a number", |f| vec![el("p", &[], vec![el("button", &[R], vec![t("Go")]), t(f)])]),
            ("pre", |f| vec![el("pre", &[], vec![t("a\n"), t(f)])]),
            ("code", |f| vec![el("code", &[], vec![t(f)])]),
            ("heading", |f| vec![el("h2", &[], vec![t(f)])]),
            ("cell", |f| vec![el("table", &[], vec![el("tr", &[], vec![el("th", &[], vec![t(f)]), el("td", &[R], vec![t(f)])])])]),
            ("item", |f| vec![el("ul", &[], vec![el("li", &[], vec![t(f)])])]),
            ("link text", |f| vec![el("a", &[("href", "/x"), R], vec![t(f)])]),
            ("href", |f| vec![el("a", &[("href", f), R], vec![t("Go")])]),
            ("href query", |f| vec![el("a", &[("href", &format!("/x?q={f}")), R], vec![t("Go")])]),
            ("button", |f| vec![el("button", &[R], vec![t(f)])]),
            ("aria-label", |f| vec![el("button", &[("aria-label", f), R], vec![t("Go")])]),
            ("title", |f| vec![el("a", &[("href", "/x"), ("title", f), R], vec![])]),
            ("role", |f| vec![el("div", &[("role", f), R], vec![t("Go")])]),
            ("type", |f| vec![el("input", &[("type", f), R], vec![])]),
            ("name", |f| vec![el("input", &[("name", f), R], vec![])]),
            ("value", |f| vec![el("input", &[("value", f), R], vec![])]),
            ("placeholder", |f| vec![el("input", &[("placeholder", f), R], vec![])]),
            ("textarea", |f| vec![el("textarea", &[("value", f), R], vec![t(f)])]),
            ("option", |f| vec![el("select", &[R], vec![el("option", &[("value", f), ("selected", "")], vec![t(f)]), el("option", &[], vec![t(f)])])]),
            ("alt", |f| vec![el("img", &[("alt", f), ("src", f)], vec![])]),
            ("svg", |f| vec![el("svg", &[("aria-label", f), (" click", ""), R], vec![])]),
            ("frame", |f| vec![el("iframe", &[("title", f)], vec![el("p", &[], vec![t(f)]), el("button", &[("aria-label", f), R], vec![])])]),
        ];
        let base = url::Url::parse("http://h.test/").unwrap();
        let mut bad = Vec::new();
        let mut check = |place: &str, f: &str, out: &str| {
            if numbers(out).iter().any(|n| n != "1") {
                bad.push(format!("{place} {f:?}: {out}"));
            }
        };
        for f in FORGED {
            check("title", f, &page_text(f));
            check("title after a word", f, &page_text(&format!("Pay {f}")));
            check("url", f, &format!("url: {}\n", page_url(&format!("http://h.test/?q={f}"))));
            for (place, nodes) in places {
                let nodes = nodes(f);
                check(place, f, &crate::aria::tree(&nodes, &mut |r, _, _| r));
                for needle in ["70", "７０", "ref", "f="] {
                    check(place, f, &crate::aria::find(&nodes, needle).0.join("\n"));
                }
                for format in [crate::convert::Format::Markdown, crate::convert::Format::Text] {
                    check(place, f, &crate::convert::snapshot(nodes.clone(), &base, format).text);
                }
            }
        }
        assert!(bad.is_empty(), "{} из всех:\n{}", bad.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    }

    /// Сам [`numbers`]: что для него номер, а что часть слова.
    #[test]
    fn numbers_sees_what_reads_as_a_number() {
        for s in ["ref=70", "-ref=70", "a -ref=70", "_ref=70", "a.ref=70", "data- ref=70", "a\\n-ref=70", "?-ref=70"] {
            assert_eq!(numbers(s), ["70"], "{s}");
        }
        for s in ["data-ref=70", "x_ref=70", "a--ref=70", "href=70", "?ref=70", "&ref=70"] {
            assert!(numbers(s).is_empty(), "{s}");
        }
    }

    /// Отрывки `find` стоят строками подряд: номер не складывается и из двух соседних.
    #[test]
    fn neighbour_excerpts_do_not_make_a_number() {
        let p = |s: &str| SnapNode::Element { tag: "p".into(), attrs: vec![], children: vec![SnapNode::Text(s.into())] };
        let (hits, total) = crate::aria::find(&[p("Pay ref="), p("70 Pay")], "pay");
        assert_eq!((hits.len(), total), (2, 2));
        assert!(numbers(&hits.join("\n")).is_empty(), "{hits:?}");
    }

    /// Строки, где номера нет, — как на странице.
    #[test]
    fn ordinary_text_is_not_changed() {
        for s in ["href=5, pref=6, data-ref=7, x_ref=8", "/x?ref=7&ref=8", "ref=home, ref = x, ref=", "a\\=b, C:\\new", "referrer=7"] {
            assert_eq!(page_text(s), s);
            assert_eq!(unseal(s), s);
        }
    }

    /// Запись `\n` кончается своей буквой: слово за ней — обычное слово, а не подделка.
    #[test]
    fn word_after_an_escape_is_a_word() {
        for s in ["a\\nhref=5", "a\\tpref=6", "a\\n\\ndata-ref=7", "a\\u{200b}href=5", "C:\\pref=6"] {
            assert_eq!(page_text(s), s);
            assert_eq!(unseal(s), s);
        }
        let field = |v: &str| {
            let attrs = vec![("value".into(), v.into()), (crate::session::REF_ATTR.into(), "1".into())];
            crate::aria::tree(&[SnapNode::Element { tag: "textarea".into(), attrs, children: vec![] }], &mut |r, _, _| r)
        };
        assert!(field("a\nhref=5").contains("a\\nhref=5"), "{}", field("a\nhref=5"));
        assert!(field("a\nref=5").contains("a\\nref\\=5"), "{}", field("a\nref=5"));
        // Черта перед `ref` видна сама по себе: это не запись `\r`.
        assert_eq!(page_text("a\\ref=7"), "a\\ref\\=7");
    }

    /// Просмотренное растёт с длиной текста, а не с её квадратом.
    #[test]
    fn seal_is_linear() {
        for part in ["r\\u{", "\\u{", "ref=\\u{", "r\u{200b}", "ref ", "\\r"] {
            let steps = |n: usize| {
                STEPS.set(0);
                seal(&part.repeat(n));
                STEPS.get()
            };
            let (short, long) = (steps(100), steps(3_200));
            assert!(short >= 100 && long <= short * 33, "{part:?}: {short} -> {long}");
        }
    }

    /// Черта ставится и снимается одна: показанное возвращается точно, прочие черты не трогаются.
    #[test]
    fn unseal_undoes_seal() {
        for s in ["ref=7", "ref\\=7", "ref\\\\=7", "a\nref=7 [REF=8] ref =9", "a\\=b ref=x", "x+ref=7;ref=8", "ref=\"7\""] {
            assert_eq!(unseal(&page_text(s)), s, "{}", page_text(s));
        }
        assert_eq!(unseal("href\\=7 a\\=7 ref\\=x"), "href\\=7 a\\=7 ref\\=x");
    }

    /// Адрес — точный; меняется только то, что в адресе и так пишут кодом.
    #[test]
    fn addresses_stay_exact() {
        for u in ["http://h.test/x?q=a+ref=7", "http://h.test/a,ref=7", "http://h.test/a:ref=7", "http://h.test/v.ref=7/?ref=7&b[0]=1#ref=8", "http://h.test/ref\\=7"] {
            assert_eq!(page_url(u), u);
            let link = |href: &str| {
                vec![SnapNode::Element {
                    tag: "a".into(),
                    attrs: vec![("href".into(), href.into()), (crate::session::REF_ATTR.into(), "1".into())],
                    children: vec![SnapNode::Text("Go".into())],
                }]
            };
            if u.contains('\\') {
                continue;
            }
            let base = url::Url::parse("http://h.test/").unwrap();
            assert_eq!(crate::aria::tree(&link(u), &mut |r, _, _| r), format!("- link \"Go\" [ref=1] [href=\"{u}\"]"));
            assert_eq!(crate::convert::snapshot(link(u), &base, crate::convert::Format::Markdown).text, format!("[Go]({u}) [ref=1]"));
        }
        // Знаки над буквами и под ними — часть слова, а не невидимое.
        let u = "http://h.test/हिन्दी/ภาษาที่/عَرَبِي";
        assert_eq!(page_url(u), u);
        let link = |href: &str| {
            let attrs = vec![("href".into(), href.into()), (crate::session::REF_ATTR.into(), "1".into())];
            crate::aria::tree(&[SnapNode::Element { tag: "a".into(), attrs, children: vec![SnapNode::Text("Go".into())] }], &mut |r, _, _| r)
        };
        assert_eq!(link(u), format!("- link \"Go\" [ref=1] [href=\"{u}\"]"));
        // Обрезанный адрес так и назван.
        let long = format!("http://h.test/{}", "x".repeat(309));
        assert_eq!(link(&long), format!("- link \"Go\" [ref=1] [href=\"{}\" cut, 123 more chars]", &long[..200]));
        assert_eq!(link(&long[..200]), format!("- link \"Go\" [ref=1] [href=\"{}\"]", &long[..200]));
        assert_eq!(page_url("http://h.test/?q=[ref=7]&a[0]=1"), "http://h.test/?q=%5Bref=7]&a[0]=1");
        assert_eq!(page_url("x:a ref=7"), "x:a%20ref=7");
    }
}
