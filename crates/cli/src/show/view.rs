//! Что показывает окно `--show` в данный момент: чистая модель, время передаётся снаружи.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use untra_gfx::show::{RawFrame, Ring, RingButton, Scene};
use untra_page::{MouseButton, PointerKind, WatchState};

/// След мыши и кольцо клика гаснут за это время.
const TRAIL: Duration = Duration::from_millis(500);
const RING: Duration = Duration::from_millis(400);
/// Перерисовка — не чаще 30 раз в секунду.
const REDRAW: Duration = Duration::from_millis(33);
/// Просьба кадра страницы — не чаще 10 раз в секунду; после кадра отдых: 50 его цен для потока страницы и
/// 5 — для своего, но не дольше `REST_MAX`.
const ASK: Duration = Duration::from_millis(100);
const REST: u32 = 50;
const REST_RASTER: u32 = 5;
const REST_MAX: Duration = Duration::from_secs(2);
/// Страница изменилась, а кадра нет дольше — в заголовке сказано, сколько ему секунд.
const STALE: Duration = Duration::from_secs(2);
/// Кадра на просьбу нет столько — она повторяется, но об одной картинке не больше `TRIES` раз.
const ASK_AGAIN: Duration = Duration::from_secs(1);
const TRIES: u8 = 3;
/// Ничего не меняется: журнал страницы смотрят с таким шагом.
const IDLE: Duration = Duration::from_millis(100);
/// Окно не приняло пропорции страницы за это время — картинка растягивается на то, что есть. Столько же на экране
/// остаётся прошлая картинка, пока нет кадра другой вкладки или нового окна просмотра.
const FIT: Duration = Duration::from_millis(500);
/// Знаков в названии страницы и в адресе.
const TITLE_MAX: usize = 80;
const URL_MAX: usize = 120;
/// Дальше этого текст страницы не разбирается: в окно он не войдёт.
const PROSE_MAX: usize = 4096;

/// Показываемая вкладка и новое в её журнале.
pub(crate) struct Seen {
    pub id: u64,
    pub index: usize,
    pub count: usize,
    pub state: WatchState,
    pub shot: Option<Shot>,
}

/// Ответ страницы на просьбу кадра.
pub(crate) struct Shot {
    /// `None` — пикселей не вышло: прежняя картинка остаётся.
    pub image: Option<RawFrame>,
    /// Какая картинка страницы снята и для какой просьбы.
    pub generation: u64,
    pub max: (u32, u32),
    /// Время потока страницы и своё.
    pub cost: Duration,
    pub raster: Duration,
}

/// Место для картинки: физические пиксели и их число на точку 96 DPI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub size: (u32, u32),
    pub scale: f32,
}

/// Что сделать зрителю.
#[derive(Debug, PartialEq)]
pub(crate) struct Step {
    /// Дать окну эти пропорции: окно просмотра страницы, CSS px.
    pub aspect: Option<(u32, u32)>,
    /// Попросить у страницы кадр не больше этого размера.
    pub ask: Option<(u32, u32)>,
    pub draw: bool,
    /// Когда смотреть снова.
    pub wake: Duration,
}

pub(crate) struct View {
    tabs: HashMap<u64, Tab>,
    /// Показываемая вкладка: номер, место в ряду, всего.
    shown: Option<(u64, usize, usize)>,
    place: Place,
    misfit: Option<Misfit>,
    /// С какого времени нет кадра, подходящего показываемой вкладке.
    waiting: Option<Instant>,
    /// На экране есть кадр страницы.
    page_drawn: bool,
    /// Взято кадров у страниц.
    frames: u64,
    drawn: Option<Instant>,
    /// Картинка устарела.
    dirty: bool,
}

/// У окна не пропорции страницы.
#[derive(Clone, Copy)]
struct Misfit {
    since: Instant,
    /// Какие пропорции просили и у окна какого размера.
    asked: ((u32, u32), (u32, u32)),
}

#[derive(Default)]
struct Tab {
    state: WatchState,
    trail: VecDeque<(Instant, f32, f32)>,
    rings: Vec<(Instant, f32, f32, RingButton)>,
    /// Кадр и его номер: у каждого взятого кадра свой, вкладки номеров не делят. Есть только у показываемой вкладки.
    frame: Option<(u64, RawFrame)>,
    /// Когда взят `frame` и какая это картинка страницы.
    fresh: Option<(Instant, u64)>,
    /// Возраст кадра, показанный в заголовке.
    stale: Option<u64>,
    /// Ответ на последнюю просьбу: картинка страницы и предел размера.
    frame_of: Option<(u64, (u32, u32))>,
    /// Просьба без ответа: когда и какого размера.
    asked: Option<(Instant, (u32, u32))>,
    /// Сколько раз просили о картинке этого номера и размера.
    tries: (u64, (u32, u32), u8),
    /// Сколько раз вкладку скрывали с кадром: см. [`Tab::area`].
    hidden: u32,
    /// Раньше кадра не просить.
    rest_until: Option<Instant>,
}

/// Содержимое картинки; [`Drawn::scene`] — для `Painter`.
pub(crate) struct Drawn<'a> {
    page: Option<&'a (u64, RawFrame)>,
    scale: f32,
    viewport: (f32, f32),
    cursor: Option<(f32, f32)>,
    trail: Vec<(f32, f32, f32)>,
    rings: Vec<Ring>,
}

impl Drawn<'_> {
    pub fn scene(&self) -> Scene<'_> {
        Scene {
            page: self.page.map(|(_, f)| f),
            page_id: self.page.map_or(0, |(id, _)| *id),
            scale: self.scale,
            viewport: self.viewport,
            cursor: self.cursor,
            trail: &self.trail,
            rings: &self.rings,
        }
    }
}

impl View {
    pub fn new() -> View {
        View { tabs: HashMap::new(), shown: None, place: Place { size: (0, 0), scale: 1.0 }, misfit: None, waiting: None, page_drawn: false, frames: 0, drawn: None, dirty: true }
    }

    /// Последняя виденная запись журнала вкладки (для `Watch::state`).
    pub fn since(&self, id: u64) -> u64 {
        self.tabs.get(&id).map_or(0, |t| t.state.seq)
    }

    /// Закрытые вкладки забываются вместе с кадрами.
    pub fn retain(&mut self, open: impl Fn(u64) -> bool) {
        self.tabs.retain(|id, _| open(*id));
    }

    pub fn step(&mut self, now: Instant, place: Place, seen: Option<Seen>) -> Step {
        let size = place.size;
        let shown = seen.as_ref().map(|s| (s.id, s.index, s.count));
        self.dirty |= shown != self.shown || place != self.place;
        if shown.map(|s| s.0) != self.shown.map(|s| s.0) {
            self.waiting = None;
        }
        (self.shown, self.place) = (shown, place);
        for (_, t) in self.tabs.iter_mut().filter(|(id, _)| shown.is_none_or(|s| s.0 != **id)) {
            t.hide();
        }
        let (mut aspect, mut ask, mut wake, mut moving, mut hold) = (None, None, IDLE, false, false);
        let mut has_page = false;
        if size.0 == 0 || size.1 == 0 {
            // Окно свёрнуто: пропорций у него нет.
            (self.misfit, self.waiting) = (None, None);
        }
        if let Some(seen) = seen {
            let tab = self.tabs.entry(seen.id).or_default();
            self.dirty |= tab.take(seen.state);
            if let Some(shot) = seen.shot {
                self.frames += 1;
                self.dirty |= tab.show(now, shot, self.frames);
            }
            // Погасшее ещё раз перерисовывается: иначе последний след остался бы на картинке.
            moving = !tab.trail.is_empty() || !tab.rings.is_empty();
            self.dirty |= tab.fade(now);
            // Возраст растёт на глазах раз в секунду; ради него зритель чаще обычного не просыпается.
            tab.stale = tab.stale(now);
            if size.0 > 0 && size.1 > 0 {
                let viewport = tab.viewport();
                if viewport.is_none_or(|v| alike(v, size)) {
                    self.misfit = None;
                } else if let Some(v) = viewport {
                    let since = self.misfit.filter(|m| m.asked.0 == v).map_or(now, |m| m.since);
                    aspect = self.misfit.is_none_or(|m| m.asked != (v, size)).then_some(v);
                    self.misfit = Some(Misfit { since, asked: (v, size) });
                    hold = now < since + FIT;
                }
                if hold {
                    // Размер окна вот-вот сменится: просить кадр прежнего размера незачем.
                    wake = REDRAW;
                } else {
                    (ask, wake) = tab.ask(now, size);
                }
                has_page = tab.frame.is_some();
                let ready = match &tab.frame {
                    Some((_, f)) => viewport.is_none_or(|v| alike(v, (f.width, f.height))),
                    // Беречь на экране нечего — ждать незачем.
                    None => !self.page_drawn,
                };
                if ready {
                    self.waiting = None;
                } else {
                    let since = *self.waiting.get_or_insert(now);
                    // Срок вышел — курсор и след идут поверх того, что есть.
                    hold |= now < since + FIT;
                }
            }
        } else {
            (self.misfit, self.waiting) = (None, None);
        }
        if size.0 == 0 || size.1 == 0 {
            // Окно свёрнуто: рисовать некуда, страницу не беспокоить.
            return Step { aspect: None, ask: None, draw: false, wake: IDLE };
        }
        let mut draw = false;
        if (self.dirty || moving) && !hold {
            let left = self.drawn.map_or(Duration::ZERO, |t| (t + REDRAW).saturating_duration_since(now));
            if left.is_zero() {
                draw = true;
                self.dirty = false;
                self.drawn = Some(now);
                self.page_drawn = has_page;
                if moving {
                    wake = wake.min(REDRAW);
                }
            } else {
                wake = wake.min(left);
            }
        }
        Step { aspect, ask, draw, wake }
    }

    pub fn draw(&self, now: Instant) -> Drawn<'_> {
        let Some(t) = self.shown.and_then(|(id, ..)| self.tabs.get(&id)) else {
            return Drawn { page: None, scale: self.place.scale, viewport: (0.0, 0.0), cursor: None, trail: Vec::new(), rings: Vec::new() };
        };
        Drawn {
            page: t.frame.as_ref(),
            scale: self.place.scale,
            viewport: t.state.viewport,
            cursor: t.state.cursor,
            trail: t.trail.iter().map(|&(at, x, y)| (x, y, age(now, at, TRAIL))).collect(),
            rings: t.rings.iter().map(|&(at, x, y, button)| Ring { x, y, age: age(now, at, RING), button }).collect(),
        }
    }

    /// Пометки — впереди: узкое окно обрезает заголовок с конца.
    pub fn title(&self) -> String {
        let mut parts = vec!["Untra".to_string()];
        if let Some((id, index, count)) = self.shown {
            let tab = self.tabs.get(&id);
            if tab.is_some_and(|t| t.state.loading) {
                parts.push("загрузка…".into());
            }
            if let Some(s) = tab.and_then(|t| t.stale) {
                parts.push(format!("кадр {s} с назад"));
            }
            if count > 1 {
                parts.push(format!("вкладка {index} из {count}"));
            }
            if let Some(t) = tab {
                parts.push(prose(&t.state.title, TITLE_MAX));
                parts.push(address(&t.state.url));
            }
        }
        parts.retain(|p| !p.is_empty());
        parts.join(" — ")
    }
}

impl Tab {
    /// Окно просмотра в целых CSS px; страница ещё не назвала — `None`.
    fn viewport(&self) -> Option<(u32, u32)> {
        let (w, h) = self.state.viewport;
        let v = (w.round() as u32, h.round() as u32);
        (v.0 > 0 && v.1 > 0).then_some(v)
    }

    /// Новое в журнале; `true` — картинка окна от этого меняется.
    fn take(&mut self, state: WatchState) -> bool {
        let old = &self.state;
        let changed = !state.pointer.is_empty()
            || (old.cursor, old.viewport) != (state.cursor, state.viewport);
        for m in &state.pointer {
            self.trail.push_back((m.at, m.x, m.y));
            if let PointerKind::Down(b) = m.kind {
                let button = match b {
                    MouseButton::Left => RingButton::Left,
                    MouseButton::Right => RingButton::Right,
                    _ => RingButton::Other,
                };
                self.rings.push((m.at, m.x, m.y, button));
            }
        }
        self.state = state;
        changed
    }

    /// Кадр под номером `id`; `true` — картинка окна от этого меняется.
    fn show(&mut self, now: Instant, shot: Shot, id: u64) -> bool {
        // Пока снимали, окно могло сменить размер: тогда новая просьба ещё ждёт ответа.
        self.asked = self.asked.filter(|(_, size)| *size != shot.max);
        self.frame_of = Some((shot.generation, shot.max));
        let rest = shot.cost.saturating_mul(REST).max(shot.raster.saturating_mul(REST_RASTER)).min(REST_MAX);
        self.rest_until = self.rest_until.max(Some(now + rest));
        let Some(image) = shot.image else { return false };
        self.frame = Some((id, image));
        self.fresh = Some((now, shot.generation));
        true
    }

    /// Сколько секунд кадру, если страница с тех пор изменилась, а нового нет дольше `STALE`.
    fn stale(&self, now: Instant) -> Option<u64> {
        let (at, _) = self.fresh.filter(|f| f.1 != self.state.generation)?;
        let age = now.saturating_duration_since(at);
        (age >= STALE).then_some(age.as_secs())
    }

    /// Вкладку не показывают: кадр не хранится.
    fn hide(&mut self) {
        (self.frame, self.fresh) = (None, None);
        if self.frame_of.take().is_some() | self.asked.take().is_some() {
            self.hidden += 1;
        }
    }

    /// Предел кадра под место `area`. Ту же картинку того же размера страница второй раз не снимает, а кадр скрытой
    /// вкладки отпущен, поэтому после каждого скрытия предел иной — по стороне, которая размер кадра не ограничивает.
    fn area(&self, area: (u32, u32)) -> (u32, u32) {
        let (w, h) = self.state.viewport;
        if w * area.1 as f32 >= h * area.0 as f32 { (area.0, area.1 + self.hidden) } else { (area.0 + self.hidden, area.1) }
    }

    /// Убирает погасшее; `true` — что-то убрано.
    fn fade(&mut self, now: Instant) -> bool {
        let before = self.trail.len() + self.rings.len();
        self.trail.retain(|p| now.saturating_duration_since(p.0) < TRAIL);
        self.rings.retain(|r| now.saturating_duration_since(r.0) < RING);
        before != self.trail.len() + self.rings.len()
    }

    /// Просить ли кадр не больше `area` и когда смотреть снова.
    fn ask(&mut self, now: Instant, area: (u32, u32)) -> (Option<(u32, u32)>, Duration) {
        let area = self.area(area);
        let picture = self.state.generation;
        if self.frame_of == Some((picture, area)) {
            return (None, IDLE);
        }
        // Отказ из-за отдыха страницы попытки не тратит: срок известен, просьба повторится после него.
        if let Some(left) = self.state.resting.map(|t| t.saturating_duration_since(now)).filter(|l| !l.is_zero()) {
            self.tries.2 = 0;
            return (None, left.min(IDLE));
        }
        if let Some((at, size)) = self.asked
            && size == area
            && now < at + ASK_AGAIN
        {
            return (None, REDRAW);
        }
        let left = self.rest_until.map_or(Duration::ZERO, |t| t.saturating_duration_since(now));
        if !left.is_zero() {
            return (None, left.min(IDLE));
        }
        if (self.tries.0, self.tries.1) != (picture, area) {
            self.tries = (picture, area, 0);
        }
        if self.tries.2 == TRIES {
            return (None, IDLE);
        }
        self.tries.2 += 1;
        // Повтор после секунды молчания: страница занята, частый опрос ей не поможет.
        let again = self.asked.replace((now, area)).is_some_and(|(_, size)| size == area);
        self.rest_until = Some(now + ASK);
        (Some(area), if again { IDLE } else { REDRAW })
    }
}

/// Одни ли пропорции у двух размеров; каждая сторона могла быть округлена на пиксель.
fn alike(a: (u32, u32), b: (u32, u32)) -> bool {
    let area = |w: u32, h: u32| u64::from(w) * u64::from(h);
    area(a.0, b.1).abs_diff(area(b.0, a.1)) <= u64::from(a.0.max(a.1)) + u64::from(b.0.max(b.1))
}

fn age(now: Instant, at: Instant, life: Duration) -> f32 {
    (now.saturating_duration_since(at).as_secs_f32() / life.as_secs_f32()).min(1.0)
}

/// Адрес для показа: без имени и пароля, значений параметров и фрагмента; у `data:`, `javascript:` и прочих адресов
/// без иерархии — только схема. Не разобран — пусто.
fn address(url: &str) -> String {
    let Ok(mut u) = untra_page::Url::parse(url) else { return String::new() };
    if u.cannot_be_a_base() && u.scheme() != "about" {
        return format!("{}:", u.scheme());
    }
    if (!u.username().is_empty() || u.password().is_some()) && (u.set_username("").is_err() || u.set_password(None).is_err()) {
        return String::new();
    }
    clean(&hide_values(u.as_str()), URL_MAX)
}

/// `…?a=1&b#c` → `…?a=…&…#…`: от параметров остаются имена.
fn hide_values(url: &str) -> String {
    let (rest, fragment) = url.split_once('#').map_or((url, ""), |(r, f)| (r, f));
    let (path, query) = rest.split_once('?').map_or((rest, ""), |(p, q)| (p, q));
    let mut out = path.to_string();
    for (i, p) in query.split('&').filter(|p| !p.is_empty()).enumerate() {
        out.push(if i == 0 { '?' } else { '&' });
        if let Some((name, _)) = p.split_once('=') {
            out.push_str(name);
            out.push('=');
        }
        out.push('…');
    }
    if !fragment.is_empty() {
        out.push_str("#…");
    }
    out
}

/// Текст, в котором могут быть адреса: каждый показан как [`address`], остальное — как [`clean`].
fn prose(text: &str, max: usize) -> String {
    let text = clean(text, PROSE_MAX);
    let words: Vec<String> = text.split(' ').map(word).collect();
    clean(&words.join(" "), max)
}

fn word(w: &str) -> String {
    let scheme = |at: usize| w[..at].rfind(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c))).map_or(0, |i| i + w[i..].chars().next().map_or(1, char::len_utf8));
    let lower = w.to_ascii_lowercase();
    let end = |name: &str| lower.find(name).map(|at| at + name.len()).filter(|&end| end < w.len());
    let opaque = ["data:", "javascript:", "blob:"].into_iter().filter_map(end).min();
    match (w.find("://"), opaque) {
        (at, Some(end)) if at.is_none_or(|at| end <= at) => return w[..end].into(),
        (Some(at), _) => {
            let from = scheme(at);
            return format!("{}{}", &w[..from], address(&w[from..]));
        }
        _ => {}
    }
    // Адрес без схемы: так браузер подписывает страницу без заголовка.
    match w.find(['?', '#']) {
        Some(at) if w[at..].contains('=') || lower.contains("about:") => hide_values(w),
        _ => w.into(),
    }
}

/// Текст страницы в одну строку: без управляющих и невидимых знаков (они переставляют и прячут соседний текст),
/// не длиннее `max` знаков.
fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    for c in text.trim().chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        let hidden = matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}');
        if c.is_control() || hidden || (c == ' ' && out.ends_with(' ')) {
            continue;
        }
        if n == max {
            out.push('…');
            break;
        }
        out.push(c);
        n += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use untra_page::PointerMark;

    const SIZE: Place = Place { size: (800, 600), scale: 1.0 };

    fn place(w: u32, h: u32) -> Place {
        Place { size: (w, h), scale: 1.0 }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn state(generation: u64) -> WatchState {
        WatchState { generation, viewport: (800.0, 600.0), ..WatchState::default() }
    }

    fn seen(state: WatchState) -> Option<Seen> {
        Some(Seen { id: 1, index: 1, count: 1, state, shot: None })
    }

    fn with_frame(generation: u64, cost: Duration) -> Option<Seen> {
        shot(generation, (800, 600), cost, Duration::ZERO)
    }

    fn shot(generation: u64, max: (u32, u32), cost: Duration, raster: Duration) -> Option<Seen> {
        let image = Some(RawFrame { width: 800, height: 600, bgra: vec![0; 800 * 600 * 4] });
        Some(Seen { shot: Some(Shot { image, generation, max, cost, raster }), ..seen(state(generation)).unwrap() })
    }

    fn mark(at: Instant, kind: PointerKind) -> PointerMark {
        PointerMark { seq: 1, at, x: 40.0, y: 50.0, buttons: 0, kind }
    }

    #[test]
    fn a_still_page_is_asked_once_and_the_viewer_sleeps() {
        let (t, mut v) = (Instant::now(), View::new());
        assert_eq!(v.step(t, SIZE, seen(state(1))), Step { aspect: None, ask: Some((800, 600)), draw: true, wake: REDRAW });
        // Просьба висит: вторая не нужна, рисовать нечего.
        assert_eq!(v.step(t + ms(33), SIZE, seen(state(1))), Step { aspect: None, ask: None, draw: false, wake: REDRAW });
        assert!(v.step(t + ms(66), SIZE, with_frame(1, ms(2))).draw);
        for n in 1..50 {
            assert_eq!(v.step(t + ms(66 + 100 * n), SIZE, seen(state(1))), Step { aspect: None, ask: None, draw: false, wake: IDLE });
        }
    }

    #[test]
    fn frames_are_asked_ten_times_a_second_at_most() {
        let (t, mut v) = (Instant::now(), View::new());
        let mut asks = 0;
        // Картинка меняется каждую миллисекунду, ответ — сразу.
        let mut answer = false;
        for n in 0..1000 {
            let s = if answer { with_frame(n, ms(1)) } else { seen(state(n + 1)) };
            answer = v.step(t + ms(n), SIZE, s).ask.is_some();
            asks += usize::from(answer);
        }
        assert!((9..=10).contains(&asks), "{asks}");
    }

    #[test]
    fn a_costly_frame_buys_a_long_rest() {
        // Цена на потоке страницы и своя → раньше этого следующей просьбы нет.
        for (cost, raster, rest) in [(1, 0, 50), (10, 0, 500), (1, 40, 200), (278, 0, 2000), (1, 900, 2000)] {
            let (t, mut v) = (Instant::now(), View::new());
            assert!(v.step(t, SIZE, seen(state(1))).ask.is_some());
            v.step(t + ms(200), SIZE, shot(1, (800, 600), ms(cost), ms(raster)));
            assert_eq!(v.step(t + ms(199 + rest), SIZE, seen(state(2))).ask, None);
            assert_eq!(v.step(t + ms(200 + rest), SIZE, seen(state(2))).ask, Some((800, 600)));
        }
    }

    #[test]
    fn an_old_frame_of_a_changed_page_shows_its_age() {
        let (t, mut v) = (Instant::now(), View::new());
        v.step(t, SIZE, seen(state(1)));
        v.step(t + ms(100), SIZE, with_frame(1, ms(1)));
        // Страница не менялась: старый кадр верен.
        v.step(t + ms(9_000), SIZE, seen(state(1)));
        assert_eq!(v.title(), "Untra");
        v.step(t + ms(9_100), SIZE, with_frame(1, ms(1)));
        let mut other = View::new();
        let (mut now, mut then) = (t + ms(9_110), t + ms(9_110));
        let (mut draws, mut texts, mut wakes) = (0, Vec::new(), 0);
        while now < t + ms(13_600) {
            let step = v.step(now, SIZE, seen(state(2)));
            draws += u32::from(step.draw);
            wakes += 1;
            if texts.last() != Some(&v.title()) {
                texts.push(v.title());
            }
            now += step.wake;
        }
        while then < t + ms(13_600) {
            then += other.step(then, SIZE, seen(state(2))).wake;
            wakes -= 1;
        }
        assert!(wakes <= 3, "возраст кадра будит зрителя: лишних пробуждений {wakes}");
        assert_eq!(texts, ["Untra", "Untra — кадр 2 с назад", "Untra — кадр 3 с назад", "Untra — кадр 4 с назад"]);
        assert_eq!(draws, 0, "возраст — в заголовке, картинка прежняя");
        v.step(t + ms(14_000), SIZE, with_frame(2, ms(1)));
        assert_eq!(v.title(), "Untra");
    }

    #[test]
    fn a_frame_of_the_old_size_does_not_answer_the_new_request() {
        let (t, mut v) = (Instant::now(), View::new());
        let big = place(1000, 750);
        v.step(t, SIZE, seen(state(1)));
        assert_eq!(v.step(t + ms(100), big, seen(state(1))).ask, Some((1000, 750)));
        assert_eq!(v.step(t + ms(150), big, with_frame(1, ms(1))).ask, None, "новая просьба ещё ждёт");
        v.step(t + ms(300), big, shot(1, (1000, 750), ms(1), ms(1)));
        for n in 4..40 {
            assert_eq!(v.step(t + ms(100 * n), big, seen(state(1))).ask, None);
        }
    }

    #[test]
    fn a_new_size_asks_again_and_a_minimized_window_does_not() {
        let (t, mut v) = (Instant::now(), View::new());
        v.step(t, SIZE, seen(state(1)));
        v.step(t + ms(50), SIZE, with_frame(1, ms(1)));
        let big = v.step(t + ms(200), place(1000, 750), seen(state(1)));
        assert_eq!((big.ask, big.draw), (Some((1000, 750)), true));
        assert_eq!(v.step(t + ms(400), place(0, 0), seen(state(9))), Step { aspect: None, ask: None, draw: false, wake: IDLE });
    }

    #[test]
    fn a_new_screen_scale_draws_again() {
        let (t, mut v) = (Instant::now(), View::new());
        v.step(t, SIZE, seen(state(1)));
        v.step(t + ms(50), SIZE, with_frame(1, ms(1)));
        let step = v.step(t + ms(200), Place { scale: 1.5, ..SIZE }, seen(state(1)));
        assert!(step.draw);
        assert_eq!(v.draw(t).scene().scale, 1.5);
    }

    #[test]
    fn no_answer_repeats_the_request_a_few_times() {
        let (t, mut v) = (Instant::now(), View::new());
        let asks: Vec<u64> = (0..100).filter(|n| v.step(t + ms(100 * n), SIZE, seen(state(1))).ask.is_some()).collect();
        assert_eq!(asks, [0, 10, 20]);
        assert!(v.step(t + ms(10_000), SIZE, seen(state(2))).ask.is_some(), "новая картинка — новая просьба");
    }

    /// Правка сразу после дорогого съёма, дальше тишина: страница отдыхает дольше, чем длятся все повторы.
    #[test]
    fn a_resting_page_is_asked_again_after_its_rest() {
        let (t, mut v) = (Instant::now(), View::new());
        let rest = |n: u64| WatchState { resting: (n > 0 && n < 50).then(|| t + ms(5000)), ..state(1) };
        let asks: Vec<u64> = (0..100).filter(|n| v.step(t + ms(100 * n), SIZE, seen(rest(*n))).ask.is_some()).collect();
        assert_eq!(asks, [0, 50, 60, 70], "за время отдыха попытки не тратятся");
        // Срок прошёл, а страница на просьбу ещё не смотрела: он прежний и просьбе не мешает.
        let mut v = View::new();
        let old = |n: u64| seen(WatchState { resting: Some(t + ms(2000)), ..state(n) });
        assert_eq!(v.step(t, SIZE, old(1)).ask, None);
        assert!(v.step(t + ms(2000), SIZE, old(1)).ask.is_some());
    }

    /// Картинка пришла, пока страница отдыхает от съёма в 100 мс, и больше на странице ничего не происходит. Та же
    /// очередь просьб со стороны страницы — `image_arrived_in_the_rest_reaches_the_viewer_by_itself` в `page/src/watch.rs`.
    #[test]
    fn an_image_arrived_in_the_rest_is_asked_for_until_it_comes() {
        let (t, mut v) = (Instant::now(), View::new());
        assert!(v.step(t, SIZE, seen(state(1))).ask.is_some());
        v.step(t + ms(100), SIZE, with_frame(1, ms(100)));
        // До 5 с страница отвечает на просьбу сроком отдыха, позже — кадром.
        let (mut asks, mut resting, mut ready) = (Vec::new(), None, false);
        for n in (200..=20_000).step_by(100) {
            let look = if std::mem::take(&mut ready) { with_frame(2, ms(100)) } else { seen(WatchState { resting, ..state(2) }) };
            if v.step(t + ms(n), SIZE, look).ask.is_some() {
                asks.push(n);
                (resting, ready) = if n < 5000 { (Some(t + ms(5000)), false) } else { (None, true) };
            }
        }
        assert_eq!(asks, [2100, 5000]);
    }

    #[test]
    fn the_overlay_animates_thirty_times_a_second_and_then_stops() {
        let (t, mut v) = (Instant::now(), View::new());
        v.step(t, SIZE, seen(state(1)));
        v.step(t + ms(40), SIZE, with_frame(1, ms(1)));
        let t = t + ms(1000);
        let mut s = state(1);
        s.pointer = vec![mark(t, PointerKind::Move), mark(t, PointerKind::Down(MouseButton::Right))];
        s.cursor = Some((40.0, 50.0));
        let still = WatchState { pointer: Vec::new(), ..s.clone() };
        assert!(v.step(t, SIZE, seen(s)).draw);
        let d = v.draw(t + ms(200));
        assert_eq!(d.rings, [Ring { x: 40.0, y: 50.0, age: 0.5, button: RingButton::Right }]);
        assert_eq!(d.trail, [(40.0, 50.0, 0.4); 2], "только полученные точки");
        assert_eq!(d.cursor, Some((40.0, 50.0)));
        let (mut draws, mut last) = (0, 0);
        for n in 1..2000 {
            if v.step(t + ms(n), SIZE, seen(still.clone())).draw {
                (draws, last) = (draws + 1, n);
            }
        }
        assert!((15..=17).contains(&draws), "{draws}");
        assert!((500..540).contains(&last), "{last}");
        let d = v.draw(t + ms(2000));
        assert!(d.trail.is_empty() && d.rings.is_empty() && d.cursor.is_some());
    }

    #[test]
    fn only_the_shown_tab_keeps_its_frame() {
        let (t, mut v) = (Instant::now(), View::new());
        v.step(t, SIZE, seen(state(1)));
        v.step(t + ms(50), SIZE, with_frame(1, ms(1)));
        let first = v.draw(t).scene().page_id;
        let other = |s: Option<Seen>| Some(Seen { id: 2, index: 2, count: 2, ..s.unwrap() });
        // Кадра другой вкладки ещё нет: на экране прошлая картинка, но не дольше срока.
        assert!(!v.step(t + ms(200), SIZE, other(seen(state(1)))).draw);
        assert!(v.draw(t).page.is_none(), "чужой кадр не рисуется");
        assert!(v.tabs[&1].frame.is_none());
        v.step(t + ms(300), SIZE, other(with_frame(1, ms(1))));
        let second = v.draw(t).scene().page_id;
        assert_ne!(second, first, "номер картинки страницы тот же, кадр — другой вкладки");
        assert!(v.title().ends_with("вкладка 2 из 2"));
        // Картинка прежняя: повторную просьбу страница узнаёт по иному пределу, кадр от него тот же.
        assert_eq!(v.step(t + ms(400), SIZE, seen(state(1))).ask, Some((800, 601)));
        v.step(t + ms(450), SIZE, shot(1, (800, 601), ms(1), ms(1)));
        assert!(v.draw(t).scene().page_id > second);
        assert_eq!(v.step(t + ms(700), SIZE, seen(state(1))).ask, None);
        v.retain(|id| id == 2);
        assert_eq!(v.since(1), 0);
        assert!(v.draw(t).page.is_none());
        v.step(t + ms(800), SIZE, None);
        assert_eq!(v.title(), "Untra");
    }

    #[test]
    fn addresses_show_no_values() {
        for (url, shown) in [
            ("https://h.test/p?token=S3kr", "https://h.test/p?token=…"),
            ("https://h.test/p?a=1&password=S3kr&S3kr", "https://h.test/p?a=…&password=…&…"),
            ("https://h.test/?S3kr", "https://h.test/?…"),
            ("https://h.test/cb#access_token=S3kr&x=1", "https://h.test/cb#…"),
            ("https://h.test/cb?a=b?S3kr=S3kr#S3kr?S3kr", "https://h.test/cb?a=…#…"),
            ("https://user:S3kr@h.test:8443/p", "https://h.test:8443/p"),
            ("https://S3kr@h.test/", "https://h.test/"),
            ("data:text/html,S3kr", "data:"),
            ("javascript:S3kr()", "javascript:"),
            ("blob:https://h.test/S3kr", "blob:"),
            ("about:blank", "about:blank"),
            ("about:blank#S3kr", "about:blank#…"),
        ] {
            assert_eq!(address(url), shown, "{url}");
            assert_eq!(prose(&format!("вход {url} готов"), PROSE_MAX), format!("вход {shown} готов"));
            let mut v = View::new();
            let mut s = state(1);
            (s.url, s.title) = (url.into(), format!("«{url}"));
            v.step(Instant::now(), SIZE, seen(s));
            assert!(!v.title().contains("S3kr"), "{}", v.title());
        }
        assert_eq!(prose("h.test/cb?code=S3kr#S3kr", PROSE_MAX), "h.test/cb?code=…#…");
        assert_eq!(prose("Кто? Что: a=b, C# и data: всё", PROSE_MAX), "Кто? Что: a=b, C# и data: всё");
        assert_eq!(prose("to\u{200b}ken https://h.test/?to\u{200b}ken=S3kr", PROSE_MAX), "token https://h.test/?token=…");
    }

    #[test]
    fn the_title_hides_secrets_and_control_characters() {
        let mut v = View::new();
        let mut s = state(1);
        s.title = "Кот\n\u{202e}и\u{0}  пёс".into();
        s.url = "https://user:secret@site.test/a?b".into();
        s.loading = true;
        v.step(Instant::now(), SIZE, seen(s.clone()));
        assert_eq!(v.title(), "Untra — загрузка… — Кот и пёс — https://site.test/a?…");
        s.title = "я".repeat(5000);
        s.url = "не адрес user:secret@".into();
        v.step(Instant::now(), SIZE, Some(Seen { index: 2, count: 3, ..seen(s).unwrap() }));
        assert_eq!(v.title(), format!("Untra — загрузка… — вкладка 2 из 3 — {}…", "я".repeat(TITLE_MAX)));
    }

    /// Страница, у которой окно просмотра `w`×`h`.
    fn sized(generation: u64, w: u32, h: u32) -> WatchState {
        WatchState { viewport: (w as f32, h as f32), ..state(generation) }
    }

    fn framed(state: WatchState, w: u32, h: u32) -> Option<Seen> {
        let image = Some(RawFrame { width: w, height: h, bgra: vec![0; (w * h * 4) as usize] });
        let shot = Shot { image, generation: state.generation, max: (w, h), cost: ms(1), raster: ms(1) };
        Some(Seen { shot: Some(shot), ..seen(state).unwrap() })
    }

    #[test]
    fn a_new_viewport_reshapes_the_window_before_it_is_drawn() {
        let (t, mut v) = (Instant::now(), View::new());
        v.step(t, SIZE, seen(state(1)));
        assert!(v.step(t + ms(50), SIZE, with_frame(1, ms(1))).draw);
        let step = v.step(t + ms(200), SIZE, seen(sized(2, 390, 844)));
        assert_eq!(step, Step { aspect: Some((390, 844)), ask: None, draw: false, wake: REDRAW });
        // Просьба окну одна, пока оно не сменило размер.
        assert_eq!(v.step(t + ms(233), SIZE, seen(sized(2, 390, 844))), Step { aspect: None, ask: None, draw: false, wake: REDRAW });
        // Окно приняло; кадр ещё прежний и в чужие пропорции не идёт.
        let tall = place(800, 1731);
        let step = v.step(t + ms(266), tall, seen(sized(2, 390, 844)));
        assert_eq!((step.aspect, step.ask, step.draw), (None, Some((800, 1731)), false));
        assert!(!v.step(t + ms(699), tall, seen(sized(2, 390, 844))).draw);
        // Страница занята: дальше курсор и след живут поверх прошлого кадра.
        assert!(v.step(t + ms(700), tall, seen(sized(2, 390, 844))).draw);
        let mut s = sized(2, 390, 844);
        (s.cursor, s.pointer) = (Some((40.0, 50.0)), vec![mark(t + ms(900), PointerKind::Move)]);
        assert!(v.step(t + ms(900), tall, seen(s)).draw);
        let d = v.draw(t + ms(900));
        assert!(d.page.is_some() && d.cursor.is_some() && !d.trail.is_empty());
        assert!(v.step(t + ms(5_100), tall, framed(sized(2, 390, 844), 800, 1731)).draw);
        // Следующая смена ждёт заново.
        assert!(!v.step(t + ms(5_200), tall, seen(sized(3, 800, 600))).draw);
    }

    #[test]
    fn a_tab_without_a_frame_keeps_the_last_picture_for_a_while() {
        let tab = |id: u64, s: Option<Seen>| Some(Seen { id, index: id as usize, count: 2, ..s.unwrap() });
        let shown = |t: Instant| {
            let mut v = View::new();
            assert!(v.step(t, SIZE, tab(1, seen(state(1)))).draw, "первая картинка — сразу, беречь нечего");
            assert!(v.step(t + ms(50), SIZE, tab(1, with_frame(1, ms(1)))).draw);
            let step = v.step(t + ms(200), SIZE, tab(2, seen(state(1))));
            assert!(step.ask.is_some() && !step.draw);
            v
        };
        let t = Instant::now();
        let mut v = shown(t);
        assert!(v.step(t + ms(300), SIZE, tab(2, with_frame(1, ms(1)))).draw, "кадр пришёл — ждать нечего");
        let mut v = shown(t);
        assert!(!v.step(t + ms(699), SIZE, tab(2, seen(state(1)))).draw);
        assert!(v.step(t + ms(700), SIZE, tab(2, seen(state(1)))).draw, "срок вышел: чужая картинка не остаётся");
        assert!(v.draw(t).page.is_none());
        let mut v = shown(t);
        assert!(v.step(t + ms(300), SIZE, None).draw, "вкладок нет — прошлая картинка уходит сразу");
    }

    #[test]
    fn a_window_that_keeps_its_shape_still_gets_the_picture() {
        let (t, mut v) = (Instant::now(), View::new());
        let page = || sized(1, 390, 844);
        assert_eq!(v.step(t, SIZE, seen(page())).aspect, Some((390, 844)));
        // Другой размер, пропорции опять не те: просьба новая, срок прежний.
        let odd = place(700, 600);
        assert_eq!(v.step(t + ms(400), odd, seen(page())).aspect, Some((390, 844)));
        let step = v.step(t + ms(500), odd, seen(page()));
        assert_eq!((step.aspect, step.ask, step.draw), (None, Some((700, 600)), true));
        assert!(v.step(t + ms(600), odd, framed(page(), 277, 600)).draw);
        assert!(v.draw(t).page.is_some());
        // Свёрнутое окно начинает счёт заново.
        v.step(t + ms(700), place(0, 0), seen(page()));
        assert!(!v.step(t + ms(800), odd, seen(sized(1, 390, 844))).draw);
    }

    #[test]
    fn rounding_by_a_pixel_is_the_same_shape() {
        for (a, b) in [((1280, 720), (853, 480)), ((1280, 720), (854, 480)), ((390, 844), (277, 600)), ((1905, 971), (1000, 510)), ((1905, 971), (1000, 509))] {
            assert!(alike(a, b) && alike(b, a), "{a:?} {b:?}");
        }
        for (a, b) in [((1280, 720), (1280, 716)), ((1280, 720), (720, 1280)), ((1280, 720), (853, 484)), ((800, 600), (800, 640))] {
            assert!(!alike(a, b) && !alike(b, a), "{a:?} {b:?}");
        }
    }
}
